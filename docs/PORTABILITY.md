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
