# NMM — Portability (Phase 1.4 addendum)

Host and evidence classes as below. Raw output: `bench-results/p1.4/portability.txt`.

| Target | Evidence | Result | Notes |
|---|---|---|---|
| x86_64-unknown-linux-gnu | **native** | full workspace suite passes; see PHASE1.4.md | The 2 `s3_real` tests return early without credentials, so they did not execute. |
| aarch64-unknown-linux-gnu | **emulated** (gcc-aarch64-linux-gnu 13, qemu-aarch64 8.2, `NMM_MODEL_SEEDS=16`, `NMM_INDEX_MODEL_SEEDS=4`) | **77 passed, 0 failed** | Includes the Phase 1.4 suites: `lifecycle` (checkpoint faults, foreign readers, budget admission), `regressions_p14` (writer lock), `model_index`. Functional evidence only. qemu-user says nothing about the memory ordering or performance of real hardware. |
| x86_64-pc-windows-gnu | **compiled** (mingw-w64 11.0.1; `cargo build --release --tests --workspace`, all 13 test executables) | not executed | Wine 9.0 (Ubuntu noble) aborts with `free(): invalid pointer` on a mingw hello-world, as in Phase 1.2. **Windows behaviour of checkpoint generations is untested.** The design no longer renames over mapped files (F3). Deleting a mapped generation fails on Windows, so GC leaves it for the next pass (`remove_file_any` clears read-only first). `WRITER.lock` uses `File::try_lock` (LockFileEx on Windows). |
| macOS (x86_64, aarch64) | not compiled | no Apple SDK or cross toolchain on the host | — |

Phase 1.4 platform-specific code: `fault.rs` uses `libc::kill(getpid(), SIGKILL)` on Unix and
`std::process::abort()` elsewhere. `remove_file_any` clears the read-only attribute before
deleting (Windows). The writer lock is `std::fs::File::try_lock`, which is portable.

---

# NMM — Portability (Phase 1.3)

Host: Linux 6.18 x86_64 (4 vCPU Xeon, AVX-512). Toolchain: rustc 1.99.0 (pinned). Script:
`bench/p13_portability.sh`. Raw output: `bench-results/p1.3/portability.txt`.

The table keeps four kinds of evidence apart: **native** (tests executed on real hardware of
that architecture), **emulated** (tests executed under user-mode emulation), **compiled**
(cross-compiled, not executed) and **not compiled**.

| Target | Evidence | Result | Notes |
|---|---|---|---|
| x86_64-unknown-linux-gnu | **native** | 64 passed, 0 failed | Includes the 2 `s3_real` tests, which **return early without credentials**: "passed" there means "skipped". |
| x86_64 Linux, pre-AVX CPU (`qemu-x86_64 -cpu Westmere`) | **emulated** | `init`, `put` (40 files), `search`, `verify` all OK | The release binary needs no AVX or AVX2. BLAKE3 picks its SIMD backend at runtime. No `-C target-cpu` or `target-feature` is set anywhere in the workspace. |
| aarch64-unknown-linux-gnu | **emulated** (cross gcc-aarch64-linux-gnu, `qemu-aarch64 -L /usr/aarch64-linux-gnu`), `NMM_MODEL_SEEDS=16` | 64 passed, 0 failed | The checkpoint mmap path runs under emulation too. Functional evidence only: qemu-user gives no evidence about real-hardware memory ordering or performance. |
| x86_64-pc-windows-gnu | **compiled** (mingw-w64; every test executable built) | not executed | Wine is not installed here, and Phase 1.2 found Wine 9 broken in this container. **Windows checkpoint behaviour is untested.** A rename over a mapped `frags.ckpt` is expected to fail on Windows. The code treats that as "checkpoint not written" and falls back to replay, but this was not executed. |
| aarch64-pc-windows-gnullvm | not compiled | `zstd-sys` build script needs an llvm-mingw C toolchain | — |
| x86_64-apple-darwin, aarch64-apple-darwin | not compiled | the `zstd-sys` and `aws-lc-sys` build scripts need the Apple SDK / a cross toolchain | — |

Phase 1.3 adds no platform-specific code. It adds `memmap2`, the version Tantivy already
links, which covers Unix and Windows. `sync_dir` is a no-op on non-Unix, matching `LocalBackend`.
`NMM_INDEX_NO_MMAP=1` turns mapping off on any platform.
