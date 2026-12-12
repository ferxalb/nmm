# NMM — Phase 1 closure: final local hardening and verification report

- **Date:** 2026-12-12. **Branch:** `claude/gallant-mendel-mw99ku`. **Start:** `07b6cc9`, which
  reproduces the Phase 1.6 candidate `87ecf72` bit for bit (`ac1ace25…12ac`).
- **Plan, frozen before any production change:** [PHASE1_CLOSURE_PLAN.md](PHASE1_CLOSURE_PLAN.md),
  with amendments A1–A3. **Mandate:** [ADR-0002](adr/ADR-0002-phase1-closure-hardening.md),
  which amends ADR-0001 D5 only.
- **Final candidate:** the `crates/` tree of commit `e588f57`. Later closure commits change only
  docs, bench scripts and results. Binary sha256
  **`1f0da36638f242dd00d300932e86d419b33ce12a4412a70994ef585b43220428`** (rustc 1.99.0,
  `cargo build --release`, x86_64-unknown-linux-gnu, built at `/home/user/nmm`; release builds
  embed paths). Every result below was measured on this binary unless it names another one.
- **Comparison binaries:**
  - `nmm-base16` = Phase 1.4 `e8eeafa`, `f5ef4b1f…45ae`, rebuilt at `/home/user/nmm-base` and
    reproduced bit for bit;
  - `nmm-87ecf72` = the Phase 1.6 candidate, `ac1ace25…12ac`.
- **Host:** 4 vCPU, 15 GiB, Linux 6.18, ext4 (the Phase 1.6 host class).
- **Raw data:** `bench-results/phase1-closure/`. **Matrix:** `bench-results/phase1-closure/acceptance.json`
  (`bench/closure/acceptance.py`).

## 0. Verdicts (final)

Computed by `bench/closure/acceptance.py` from the result files into
`bench-results/phase1-closure/acceptance.json`, which is authoritative.

| # | Verdict | Status |
|---|---|---|
| 1 | **Local engineering closure** | **INCOMPLETE.** One preregistered closure check failed: the plan §3 guard, extended per A4 to 15 reps, gave write p99 vs `87ecf72` 1.060 [0.923, 1.113], above the 1.10 margin (CL-GUARD, §3). Root cause not identified (`perf/gwp99-guard15-analysis.md`). Every other item passed on the final binary, including every required contract gate and the 10,000-seed model |
| 2 | **Local core acceptance** (ACCEPTANCE_CONTRACT.md §1) | **NOT GO — PENDING EXTERNAL VALIDATION (B2).** Every required gate passes on the final binary: R5, R9, R11, R12, C-REG, V2–V5, V6′, G-WP99 vs Phase 1.4 (0.898 [0.794, 0.994]), G-FRESH and G-MAINT. B2 is not rerun locally (ADR-0001 D4) |
| 3 | **Phase 2 engineering readiness** | **NO-GO** until the CL-GUARD write-latency question is resolved by attribution (profiling, or an A/A run of `87ecf72` against itself) or by an owner decision. The P0 acknowledged-write loss is fixed and permanently covered |
| 4 | **Research Preview readiness** | **NOT READY** under the same condition. Correctness evidence alone would support a local, single-node, non-production preview on Linux x86_64 |
| 5 | **Production readiness** | **NO-GO**, pending V1 (24 h), real R2/S3, physical power loss, portability and B2 |

Remote durability: BLOCKED. Portability: PARTIAL (Linux x86_64 only). Historical results are
unchanged: the Phase 1.6 V6 FAIL and the local B2 FAIL.

The guard measures something that matters: is the defect fix free on the sequential write path?
With 15 reps the answer is "not shown". The point estimate is +6 % p99 and +2.6 % p50. This report
does not reclassify it.

## 1. Defects found and fixed

### D1 (P0): acknowledged-write loss after a failed PUT inside a group commit

**Symptom.** `nmm serve` stages every write of a batch (up to 4,096) into one transaction. A PUT
that failed after it began staging was answered with an error, and the batch still committed.
Later PUTs of the same batch could then be acknowledged with objects that reference chunks no
durable segment holds.

**Root cause.** A failed `put` left state behind in three places:
- the transaction's staged-chunk map (`pending`);
- its open segment writer (a half-written frame);
- its sealed-segment list (a segment sealed mid-PUT whose upload failed, together with the frames
  of earlier operations in it).

Later puts deduplicated against `pending`, and the commit mapped those entries to segment slots
that no durable segment occupies.

**Effects on `07b6cc9`, measured** (`bench-results/phase1-closure/d1/legacy-effects.txt`):
- the commit is acknowledged, then the read fails with `content hash mismatch`;
- the wrong catalog location spreads to a later transaction, whose new object is damaged as well;
- in-process deep verify reports 0 errors;
- the store no longer opens (`references missing chunk`);
- the old `nmm verify` names only the first affected object, with rc 1.

Over HTTP, an acknowledged 70 MiB PUT reads back 500
(`d1/creg-write_path-on-07b6cc9.txt`).

**Why it escaped.**
- The disk-pressure campaign never sealed a segment in the middle of a batch.
- The storage model never staged several operations around a failure in one transaction.
- Deep verify checked chunk contents, not catalog locations against footers.

**Fix** (ARCHITECTURE.md §17.1, invariant S-T1):
- `Txn` is poisoned by the first failure after staging began. It refuses every later operation
  and its own `commit` with `Aborted`.
- `Store::commit_group` is the batch API. A poisoned transaction is dropped, the failed operation
  is excluded and answered with its error, and the remaining operations are staged again in a
  fresh transaction. This replays the inputs and clones nothing. A successful group stages each
  operation exactly once.
- `serve` answers each operation on its own: Ok, `rejected` or `aborted` (503 + `Retry-After`).

**Regression tests** (each fails on `07b6cc9`, or with poisoning disabled as a mutation check):
- `store.rs::a_failed_put_poisons_its_transaction_instead_of_publishing_dangling_chunks`.
- `store.rs::group_commit_isolates_every_failed_operation_at_every_staging_fault_position`:
  - a 7-op batch with edits, a repeated chunk, a full duplicate, a 400 KB object and a delete;
  - every staging-fault position (EIO and ENOSPC), double, triple and spaced failures, and lost
    segment uploads;
  - checks bytes and deep verify live, after reopen, and after a recovery group;
  - asserts coverage of failures at the first, middle and last positions.
- `model.rs`: a permanent group-commit step (1–6 ops, overlapping and duplicate content,
  1–3 fault rules), checked live and after reopen.
- `write_path.rs::a_put_failing_inside_a_group_commit_aborts_alone_and_the_others_read_back_exactly`
  (HTTP, with a restart).

**Existing stores** (owner question, A1). A store written by a pre-closure binary that hit D1 does
not open; nothing on disk is silently wrong while the store keeps serving. Two changes
address detection:
- `nmm verify` now falls back to a read-only reference scan (`Store::scan_references`) and lists
  **every** affected object version (exit 2);
- deep verify cross-checks every retained chunk's catalog location against its segment footer
  (S-B2). This catches the in-memory state that the old in-process verify missed.

Test: `store.rs::reference_scan_lists_every_object_version_with_missing_chunks`.

Measured on a D1-damaged store: both affected versions were listed (`ns/b v1`: 59 of 148 chunks
missing; `ns/c v1`: 45 of 46 missing). On three healthy scale stores (172,299 versions, 12.97 GiB
each), built by `nmm-base16`, `87ecf72` and the candidate, the new deep verify reports **0 false
positives** (`accept/verify-*.txt`).

Limits:
- Detection is complete for versions in the newest manifest. Older manifests can be scanned
  only while they are retained.
- No salvage tool exists. Recovery means restoring from a backup or re-ingesting the listed
  objects. This is an open item.

### D2: HTTP `Range` semantics

Before the fix, `Range: bytes=-N` returned the first N+1 bytes with 206. Ranges starting past the end
returned 206 with an empty body, and 206 responses had no `Content-Range`.

Now RFC 9110 single-range semantics apply:
- suffix and open-ended ranges are supported;
- an unsatisfiable range gets 416 with `bytes */size`;
- every 206 carries `Content-Range`;
- multi-range and malformed headers get 200 with the full body.

Tests: `write_path.rs::range_requests_follow_rfc_9110` (fails on `07b6cc9`) and the unit test
`serve::tests::range_header_follows_rfc_9110_single_range_semantics`.

### D3: unbounded write queue after write timeouts

RESOURCE_MODEL.md promised at most one queued write per HTTP worker. After `--write-timeout-ms`, a
worker answered and moved on, but its job stayed queued, so a stalled writer accumulated bodies
without bound.

Now queued write jobs are counted until the writer takes them. Beyond `--threads` jobs, writes
get 503 `rejected` with `Retry-After: 1`. Two metrics expose this: `nmm_write_queue_depth` and
`nmm_http_rejected_write_queue_total`.

Test: `write_path.rs::timed_out_writes_keep_their_queue_slot_and_further_writes_get_503`. On
`07b6cc9` all 8 PUTs time out and stay queued; nothing is refused.

## 2. Methodology findings

| ID | Finding | Action |
|---|---|---|
| M1 | `churn_reps.sh` runs an extra `--reference` server after candidate reps only. The Phase 1.6 B2 candidate store was built immediately before rep 1, and reps reuse one store copy | `REFERENCE=cand|both|none`; the default stays the historical method. The external B2 protocol must choose before its first run (EXTERNAL_VALIDATION_HANDOFF.md §5) |
| M2 | `index.ckpt.*@40` was never reached (Phase 1.6 V2: 53/57) | `NMM_INDEX_CKPT_TAIL=min,max` (diagnostic); the closure SIGKILL set reaches all four (§4) |
| M3 | no kill during recovery itself, no compound faults | `bench/closure/sigkill_closure.py` sets `recovery` and `compound` (§4) |
| M4 | no group commit in which one PUT fails mid-object | the D1 tests and the model step (§1) |
| M5 | the pinned `source` corpus cannot be rebuilt with cargo 1.99 (A3) | the current-lockfile tree is used for both arms of every paired comparison; the other 7 corpora match their pins |

## 3. Performance, before and after (5 ABBA reps each; bootstrap 95 % CI, 10,000 resamples)

| Measurement | Denominator | Ratio [95 % CI] | Criterion | Result |
|---|---|---|---|---|
| **G-WP99** (official, contract §3): sequential 4 KiB PUT p99 | `nmm-base16` | **0.898 [0.794, 0.994]** | upper ≤ 1.10 | **PASS** |
| Closure guard (plan §3), stage 1: same workload, 5 reps | `87ecf72` | 0.933 [0.763, 1.113] | upper ≤ 1.10 | not passed (CI too wide) |
| **Closure guard, A4: all 15 reps** (stage 2 decided after stage 1) | `87ecf72` | **1.060 [0.923, 1.113]** | upper ≤ 1.10 | **FAIL** (p50 1.026, commits/s 0.975, bytes written unchanged; root cause not identified; `perf/gwp99-guard15-analysis.md`) |
| Group commit, 32 clients, 4 KiB, 30 s: PUT/s | `87ecf72` | 1.053 [1.015, 1.114] | lower ≥ 0.90 | PASS (3,232–3,370 vs 3,327–3,932 PUT/s) |
| Group commit: PUT p99 | `87ecf72` | 1.034 [0.889, 1.078] | upper ≤ 1.10 | PASS |
| Group commit: PUT p50 | `87ecf72` | 0.986 [0.910, 1.007] | upper ≤ 1.10 | PASS |
| Ingest wall time (trajs_extra, nebius5_11, source, then index) | `87ecf72` | 1.046 [0.964, 1.057] | upper ≤ 1.10 | PASS |
| Stored bytes (same workload) | `87ecf72` | segments +0.00003 %, manifests identical | ±0.1 % | PASS |
| Compression × dedup | `87ecf72` | 6.24× × 1.01× = 6.20×, identical | unchanged | PASS |
| **R9-3**: write bytes per acknowledged PUT, M1 mix, 300 s at 600 req/s | `nmm-base16` | **0.148 [0.142, 0.155]** | ≤ 0.20 | **PASS** |

The closure added no optimization. The success path of a group commit stages each operation
once, as before. One atomic increment and decrement per write was added for D3.

Files: `perf/*.jsonl`, `perf/*-pni.json`, `accept/r9-3*.json*`.

## 4. Correctness and failure campaigns on the final binary

See §8.

## 5. Real-data campaign (deterministic, pinned subsets)

Datasets (manifest = sha256 over sorted `path\tsize\tsha256` lines, `bench/p12/dataset_manifest.py`):

| Corpus | Files | Bytes | Manifest | Pin |
|---|---|---|---|---|
| trajectories | 13,340 | 871,666,461 | `266b31e4…` | match |
| swesmith_trajs | 3,013 | 369,834,847 | `035ac670…` | match |
| trajs_extra | 20,010 | 1,345,200,064 | `fd9e1929…` | match |
| scale/nebius5_11 | 46,686 | 3,126,568,357 | `e0c6c831…` | match |
| scale/swesmith1_7 | 21,087 | 2,564,437,420 | `30884100…` | match |
| scale/swezero | 20,000 | 2,094,582,996 | `28d7b27a…` | match |
| scale/swezero4_9 | 30,000 | 3,143,439,382 | `439d18b6…` | match |
| source | 18,163 | 461,348,149 | `24bffcf6…` | **differs** (M5) |
| LongMemEval-S cleaned | 1 | 277,383,467 | sha256 `d6f21ea9…` | match |

Downloaded shards: every sha256 matches `bench-results/p1.6/downloads.sha256`.

| Workload | Result |
|---|---|
| Scale store (8 namespaces, 172,299 versions, 12.97 GiB logical, 5.6 GB on disk), built by each binary | deep verify OK on all three; 2 min per build |
| V6′ hit identity, 1,200 queries | candidate = `87ecf72` = reference collector, on stores built by either binary: one capture hash `55ade10a…` (1,200/1,200 identical, 0 tie-only, 0 other) |
| LongMemEval (`nmm bench longmemeval`) | every recall and evidence-coverage field identical to `87ecf72`; citations **2,914/2,914** byte-exact; only timings and the in-process baseline's mean tokens at the budget edge differ (as in Phase 1.6) |
| V5: 4 writers + 4 searchers, 120 s, merges, GC, checkpoints | 0/280 hit lists differ from a fresh rebuild; 89,563 citations exact; 0/200 tokens missing; verify OK; 2,517 merges, 0 maintenance errors |
| R11-3 overload, scale store, capacity measured then 100/120/200/50 % open loop | PASS: every request accounted for; every 503 has `Retry-After`; recovery met. Capacity 1,856 req/s (`87ecf72` on its own store: 1,985 req/s; one closed-loop measurement each, not a gate) |
| R9-2 bounded obsolete bytes, 480 s at 100 PUT/s | obsolete max 48.0 MB vs bound 103.3 MB; no upward trend; 48,064 PUTs, 0 errors |
| G-FRESH, M1 mix, 5 candidate reps | p99 1.101 s in every rep (≤ 3.0 s), max 1.402 s (≤ 10 s). Rep 0: 7 store seqs committed in the last 0.9 s of load were indexed after the harness's 100 ms poller stopped, so their lag was not sampled. The drain check passed at about 300.4 s, which bounds their lag at about 1 s (`accept/r9-3.jsonl`) |
| G-MAINT, same runs | longest interval with eligible work and no merge 3.1 s (≤ 60 s); after drain: index lag 0, GC deferred 0, merge debt 0 |

## 6. Stability run (20 min, mixed load, final binary)

`bench/closure/stability.py --dur 1200`, seed 20261212. Load:
- 2 writers at 25 operations/s each: new, edit, copy, unchanged and delete operations on source
  code and trajectories (versioned documents);
- 2 readers doing full and ranged GETs;
- 2 searchers checking every citation with a ranged GET;
- a burst at 50 %: 128 search clients plus 16 unthrottled writers for 30 s.

Afterwards: drain, check every acknowledged version, deep verify, then an independent index
rebuild on a copy and an exact comparison.

| Check | Result |
|---|---|
| Acknowledged versions read back byte-exact | **42,093/42,093** (19,488 keys, 3,149 deletes) |
| Full and ranged GETs | 718,391 and 718,370, **0 mismatches** |
| Citations checked by ranged GET | **1,725,683, 0 bad** |
| Write and search errors, 503s | 0 (the burst was absorbed without refusals; refusal behaviour is covered by R11-3 and the D3 test) |
| Rebuilt index vs stressed store vs reference collector | identical captures `53f5ca80…`: 0 differing hit lists, 0 citation mismatches |
| Deep verify after the drain | clean |
| Cold / warm reopen | ready 0.101 s / 0.062 s; first 100 queries p99 30.9 ms / 11.2 ms |
| Latency over the run | PUT p50 5.3 ms, p99 25.4 ms; GET p99 6.5 ms; search p99 6.8 ms |
| Server totals | 2.61 GB logical written; 14.4 GB server write_bytes (5.5×, merges and index included); peak RSS 690 MiB; 757 CPU-s |

**Resource trend.** The planned check ("no upward trend in the second half") cannot be read off
the raw half maxima, because the burst at t = 600–630 s falls in the second half. Half maxima:
- descriptors 2,025 → 3,213;
- obsolete bytes 420 → 1,064 MB.

Both peaks are in the burst. A window rule was defined *after* seeing the series: the
pre-burst middle window (400–600 s) against the last window (1,000–1,200 s), with the R9-2
tolerance of 25 %. Under that rule (`stability/trend-analysis.json`):

| Metric | Ratio |
|---|---|
| RSS | 1.06 |
| descriptors | 0.90 |
| obsolete bytes | 1.03 |
| segments | 1.01 |
| store bytes | 1.20, while live data grew from seq 17.9k to 46.1k |

RSS was still rising at about 1.7 MiB/min at the end. A 20-minute run cannot show a plateau;
that belongs to V1 (24 h).

Note: the 10,000-seed model ran in parallel with the last part of this run (single-threaded
CPU), which adds load but changes no check.

## 7. R-23 diagnostic (no gate; B2 not rerun)

See `bench-results/phase1-closure/r23/fresh/ANALYSIS.md`.
- On the first serve of a CLI-built store, maintenance does nothing (refuted cause).
- On two fresh builds, the first churn run after build 1 read 824 MB from storage and had p95
  12.4 ms. The warm runs after it had 6.5–6.9 ms. After build 2, run 1 read nothing and was normal
  (6.9 ms). Runs with the page cache dropped: 9.3–11.5 ms.
- The tail therefore follows page-cache misses, not a fresh build as such. This matches the shape
  of the Phase 1.6 B2 candidate rep 1, but that run's I/O was not recorded. **The B2 FAIL stands.**
  The external protocol now requires a declared warm-up or cold condition (handoff §5).

## 8. Correctness campaign results (final binary `1f0da366…0428`)

| Campaign | Result |
|---|---|
| `cargo test --workspace --release` (crates/ identical to `e588f57`) | **117 passed, 0 failed** (`correctness/workspace-tests.txt`) |
| Storage model, 10,000 seeds, including the new group-commit step | **pass** (3,062 s): 48,012 group commits, 17,095 failed operations isolated and restaged, 10,224 groups committed with both failed and successful operations; 6,157 merges, 2,039 fault-stopped GC runs; checked live and after reopen |
| SIGKILL, standard set (`sigkill_points.py`, hits 1/3/40) | **53/57** pairs reached; **0 lost acknowledged writes**; 0 verify errors before and after GC; 0 missing searches; 25 ambiguous-but-durable. Unreached: the four `index.ckpt.*@40` pairs, as in Phase 1.6 |
| SIGKILL, closure set (`sigkill_closure.py --set all`, `NMM_INDEX_CKPT_TAIL=4096,65536`) | **39/39** kill phases reached: the 4 previously unreached `index.ckpt.*@40` cases, 12 kills **during recovery**, 9 **compound** EIO/ENOSPC-then-kill runs; **0 lost acknowledged writes**, all invariants hold |
| Disk pressure (`disk_runs.sh`): real ENOSPC on a 40 MiB tmpfs and 8 injected EIO/ENOSPC faults | **9/9** pass: 402 acknowledged, 1,138 refused and absent; 0 lost, 0 partial, 0 unexplained; verify clean before and after GC |
| D1 group-commit enumeration (`store.rs`) | every staging-fault position, multiple and spaced failures, lost uploads; bytes and deep verify checked live, after reopen and after recovery: pass |

Not run, and not substituted: V1 (24 h), physical power loss, real R2/S3, macOS and Windows,
and a local B2 rerun.

## 9. Rejected hypotheses and approaches

- **Per-operation savepoints for D1.** The earlier operations' frames in a segment whose upload
  failed are lost; a rollback cannot restore them (ARCHITECTURE.md §17.1).
- **Poison and fail the whole batch.** Safe, but one bad request fails up to 4,096 others (A1).
- **Maintenance on the first serve as the B2 tail cause.** Refuted for CLI-built stores.
- **"A fresh build alone causes the B2 tail."** Not supported: build 2 showed no tail. Storage
  reads do.
- **The D1 HTTP regression via a `stage_chunk` fault.** On the old code that path happened to
  produce correct data (wrong label only). The data-loss path needs a lost segment upload or a
  half-written frame, so the HTTP test uses a lost upload.
- **Whole-transaction cloning to isolate operations.** Not needed: replaying the inputs after a
  failure costs nothing on the success path, which the group benchmark confirms.

## 10. Risks

| ID | Risk | Status |
|---|---|---|
| R-26 (new) | Stores written by pre-closure binaries may hold D1 damage if a PUT failed mid-batch; such a store does not open | detection complete for the newest manifest (`nmm verify`); no salvage tool |
| R-23 | B2 tail | mechanism supported (page-cache misses), not established for the historical run; external |
| R-27 (new) | RSS still rising slowly (1.7 MiB/min) at the end of a 20-minute run | V1 (24 h) must show a plateau |
| R-18, R-19, R-22 | remote durability, power loss, V1 | unchanged; external |
| R-28 (new) | `source` corpus not reproducible from its pin | paired comparisons only; record the manifest hash |
| R-29 (new) | sequential write p99 +6 % [−8 %, +11 %] and p50 +2.6 % vs `87ecf72` (A4 guard FAIL); no code mechanism found | attribute by profiling or an A/A run before Phase 2; G-WP99 vs Phase 1.4 still passes |

## 11. Reproduction

```bash
cargo build --release && sha256sum target/release/nmm      # 1f0da366…0428 at /home/user/nmm
cargo test --workspace --release
NMM_MODEL_SEEDS=10000 cargo test -p nmm-core --release --test model -- --nocapture
python3 -I bench/p15/sigkill_points.py --bin CAND --out sigkill.json
python3 -I bench/closure/sigkill_closure.py --bin CAND --out closure.json --set all --env NMM_INDEX_CKPT_TAIL=4096,65536
bench/p16/disk_runs.sh CAND MOUNTDIR OUTDIR
R9_WORK=W bench/p15/r9_reps.sh nmm-base16 CAND gwp99.jsonl 5 6000 4096 12 && python3 bench/p15/pni.py gwp99.jsonl lat_p99_ms --stat median --margin-upper 1.10
GB_WORK=W bench/closure/group_reps.sh nmm-87ecf72 CAND group.jsonl 5 32 4096 30
bench/p15/ingest_reps.sh nmm-87ecf72 CAND W ingest.jsonl 5 && python3 bench/p15/pni.py ingest.jsonl total_wall_s --stat median --margin-upper 1.10
bench/closure/campaign.sh nmm-base16 nmm-87ecf72 CAND W        # scale stores, R9-3/G-FRESH/G-MAINT, R11-3, V6', V5, LME
python3 -I bench/p15/r9_bounded.py CAND STORE 480 100 4096 30 5 4
python3 -I bench/closure/stability.py --bin CAND --work W --out stability.json --dur 1200
bench/closure/r23_fresh.sh CAND STORE OUTDIR 2 4
python3 bench/closure/acceptance.py
```
