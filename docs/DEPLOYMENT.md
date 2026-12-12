# NMM — Native Deployment (Phase 0)

Status: **single-node Linux, local NVMe storage**. The object-storage (R2/S3) durable tier is
designed (ARCHITECTURE.md §6) but **not implemented or tested** in Phase 0.

## Build

Build the Rust 2024 workspace with Rust and Cargo 1.99.0, pinned in
[rust-toolchain.toml](../rust-toolchain.toml). The build compiles zstd and SQLite from vendored sources.

```bash
cargo build --release            # → target/release/nmm (single static-ish binary, glibc)
cargo test --release             # unit, property, fault-injection, corruption tests
python3 bench/crash_test.py      # SIGKILL durability test (needs the release binary)
```

Portability: the code uses `std` file APIs, `pread` (`FileExt::read_exact_at` on Unix,
`seek_read` on Windows), `File::try_lock` (std ≥ 1.89) and `posix_fadvise` only inside benchmarks.
Directory fsync is a no-op on non-Unix platforms (flagged: Windows durability semantics need a
dedicated review). macOS (Intel / Apple Silicon) and Windows builds have **not been tested** in
this phase. BLAKE3 and zstd select SIMD at runtime (AVX2/AVX-512 on x86, NEON on Apple Silicon).

## Run

```bash
export NMM_STORE=/var/lib/nmm/store
nmm init                                    # creates config (0600, holds the tenant key), manifest 0
nmm serve --listen 127.0.0.1:7700 --threads 16
```

Endpoints:

| method | path | notes |
| --- | --- | --- |
| GET | `/healthz` | liveness: process up |
| GET | `/readyz` | readiness: store open; reports `seq` |
| GET | `/metrics` | Prometheus text: requests, errors, commits, latency sums, bytes in/out, `nmm_store_seq`, `nmm_index_seq` (lag = difference), logical/physical bytes |
| GET | `/v1/stats` | JSON store + index statistics |
| PUT | `/v1/objects/{ns}/{key}` | body = content; answered after durable commit (group-committed with concurrent writes); idempotent for identical content. A PUT that fails inside a group commit is answered alone (`X-NMM-Outcome: aborted` → 503 + `Retry-After`, `rejected` → 4xx); the other writes of the group commit (ARCHITECTURE.md §17.1). More than `--threads` queued writes → 503 `rejected` with `Retry-After: 1`, including writes whose client already timed out |
| GET/HEAD | `/v1/objects/{ns}/{key}[?version=N]` | single `Range` per RFC 9110: `bytes=a-b`, `bytes=a-`, `bytes=-n` → 206 with `Content-Range`; unsatisfiable → 416 with `Content-Range: bytes */size`; multi-range or malformed → 200 full body; `Accept-Ranges: bytes`; `ETag` = object root; `X-NMM-Version` |
| DELETE | `/v1/objects/{ns}/{key}` | tombstone (history retained) |
| GET | `/v1/search?ns=&q=&k=&budget_tokens=&exact=1&prefix=&as_of_seq=&refs_only=1` | JSON hits with `nmm://` references, `index_seq`/`store_seq`/`stale`, timings |
| GET | `/v1/ls?ns=&prefix=` | metadata listing |

Keys containing `/` must be percent-encoded in the path segment (`%2F`) or sent as-is after the
namespace (the router takes the remainder of the path as the key).

**No authentication or TLS in Phase 0.** Bind to localhost or a private interface and put a
reverse proxy (mTLS / token auth) in front. One store = one tenant; run one process per tenant.

## Operations

- **Graceful shutdown:** SIGTERM/SIGINT → stop accepting → drain in-flight → commit queued
  writes → final index catch-up → exit 0 (verified in smoke test).
- **Crash recovery:** none needed beyond restart. Readers open the newest valid manifest;
  staged temp files are deleted when the writer opens; orphan segments are reported by
  `nmm verify` and are safe to delete (no manifest references them).
- **Integrity:** `nmm verify` (deep: decodes and re-hashes every chunk, checks every object root)
  exits 2 on any error — run it on a schedule. `--shallow` checks footers/roots only. Deep
  verify also checks that every chunk's catalog location is in that segment's footer. If the
  store does not open, `nmm verify` runs a read-only reference scan and lists every object
  version with missing chunks (`DANGLING: ns/key vN …`). Stores written by binaries before the
  Phase 1 closure can contain such versions if a PUT failed inside a group commit (defect D1,
  PHASE1_CLOSURE.md §0).
- **Index:** derived. `nmm index --rebuild` reconstructs it; deleting `$NMM_STORE/index` is safe.
- **Backups (Phase 0):** stop the writer or snapshot the filesystem; copy `NMM-CONFIG.json`,
  `manifest/`, `seg/`. Segments are immutable so `rsync` of `seg/` then `manifest/` (in that order)
  produces a consistent copy even while running.
- **Capacity planning (measured, see BENCHMARKS.md):** RAM ≈ 100–150 B per unique chunk plus
  ≈ 60–100 B per indexed fragment; disk = physical bytes from `nmm stats` + index (~see E4/E5).

## Target topology for Phase 1 (designed, not built)

```table
              ┌──────────── Linux VM ────────────┐
 clients ───► │ nmm serve                         │
              │  ├─ memory: catalog, chunk map    │
              │  ├─ NVMe: segment cache, footers, │ ──► R2/S3 bucket (durable truth)
              │  │        index, manifest cache   │     seg/*, manifest/*, NMM-CONFIG.json
              └───────────────────────────────────┘
```

Write ack = segments uploaded (PUT, multipart > 64 MiB) **then** `manifest/<seq+1>` created with
`If-None-Match: *`. Reads served from NVMe cache with ranged GETs on miss. Prerequisites before
building it: verify R2/S3 conditional-PUT semantics and list-after-write consistency against the
real services; measure PUT latency for group commit sizing; implement manifest checkpoints (R1/R2).

## Phase 1.1 Operational Updates

- **Binary & footprint (`x86_64-unknown-linux-gnu`):** `11.13 MB` stripped (`86.98 MB` with debuginfo), dynamic deps limited to `libc`, `libm`, `libgcc_s`; CLI startup `3.89 ms` p50; idle `nmm serve` RSS `5.23 MiB`. macOS and Windows native builds remain untested in this environment.
- **Per-namespace index cache:** Set `NMM_INDEX_CACHE_NS` (default `64`) to cap open namespace Tantivy partitions in RAM under multi-tenant/multi-namespace workloads. Deleting `$NMM_STORE/index` and running `nmm index --rebuild` cleanly migrates format-v1 indexes to format-v2.
- **Compaction & GC:**

  ```bash
  nmm compact --keep-versions 3 --prune-deleted --dry-run   # preview version/chunk reclamation
  nmm compact --keep-versions 3 --prune-deleted             # rewrite sparse segments, preserving named snapshots & active pins
  nmm checkpoint                                            # persist catalog checkpoint for O(1) open
  nmm gc --grace-secs 3600                                  # reclaim unreferenced segments older than grace window
  ```
  
- **Remote S3/R2 status:** `S3Backend` (`s3.rs`) is implemented and spec-hardened (streaming multipart, `If-None-Match: *`, `x-amz-meta-write-id`, R2 vs AWS `409` handling) and verified against an in-process fault-injecting emulator (`tests/s3_emulated.rs`). **Real Cloudflare R2 / AWS S3 integration (`tests/s3_real.rs`) remains UNVERIFIED** until executed against a dedicated test bucket with authorized credentials.

## Phase 1.2 Operational Updates

- **Upgrade:** no on-disk format change; Phase 1.1 stores open unchanged and Phase 1.2 stores are
  readable by Phase 1.1 binaries. Upgrade strongly recommended: Phase 1.1 compaction could resurrect
  deleted keys and reuse version numbers, a commit concurrent with in-process compaction could leave
  the store unopenable, GC could delete segments under readers within the grace window, and
  indexing failed on hosts with more than 2 cores (AUDIT.md).
- **HTTP latency:** `nmm serve` now sets `TCP_NODELAY`; keep-alive clients no longer see a ~40 ms
  delayed-ACK stall per response.
- **Cross-namespace search:** `GET /v1/search?ns=a,b,c&q=…` (and `nmm search a,b,c …`) ranks the
  union with global BM25; each hit carries `ns`. Partitions are searched in parallel.
- **`NMM_INDEX_CACHE_NS`:** size it to the working set of namespaces. A miss reopens the partition
  and replays its side log (~0.4 s per miss on a 1.45M-fragment namespace); results are unaffected.
- **Compaction / GC:** `compact --prune-deleted` keeps the tombstone of a deleted key (versions stay
  monotonic). GC grace now counts from the moment a manifest was superseded, so space from
  compaction is reclaimed up to one grace period later. Compaction re-encodes partially-live groups
  at the namespace's zstd level.
- **Footprint (rustc 1.97, x86_64 Linux):** 11.23 MB stripped; idle `nmm serve` RSS 7.1 MiB on this
  host. Index build at 4.08M fragments: 63.9 s, 1.31 GB peak RSS; index on disk ≈ 21 % of logical.
- **Platforms:** x86_64 Linux tested natively; aarch64 Linux tested under qemu-user; Windows
  compiles (not executed); macOS not built. Real S3/R2 still UNVERIFIED.
