# NMM — Native kernels laboratory (Phase 1.3, Workstream C)

**Verdict: no new native code shipped.** One kernel candidate was evaluated through the full gate
and rejected. Native code already in the binary (BLAKE3 SIMD backends, the zstd C library) stays
as it was.

## 1. Measurement constraints

- No hardware performance counters: the VM exposes no PMU and `perf` is not installed. Cycles,
  instructions, IPC, branch misses and cache misses **could not be measured**. Every result below
  is wall-clock timing (medians over repeated runs) on a 4-vCPU Xeon @ 2.3 GHz with AVX-512
  F/BW/CD/DQ/VL/IFMA/VBMI, AVX2, BMI2 and SSE4.2.
- No profiler, so hotspots were located with the instrumentation built in this phase
  (`NMM_INDEX_PROFILE_OPEN`, `Timings` in search responses) and with targeted timing harnesses.

## 2. Where the time is (after Workstream B)

Exact Phase 1.2 churn workload (cache 2, 8 namespaces, every query a miss):

| component | measured | source |
|---|---|---|
| side-table load, Phase 1.2 (full replay) | 64–440 ms per open | `OpenProfile`, `NMM_INDEX_CKPT=0` |
| side-table load, Phase 1.3 (checkpoint), warm page cache | 0.4–3.0 ms | `OpenProfile` |
| of which `Base::open` validation (largest namespace, 1.45M fragments) | ~1.1 ms | `bench_checkpoint_open` (K1 harness) |
| Tantivy `open_in_dir` + reader | 0.5–1.0 ms warm, 3–10 ms cold | `OpenProfile` |
| whole request, churn p50 / p95 | 3.2–4.3 / 7.4–9.0 ms | `bench-results/p1.3/churn`, `k1-gate` |

After Workstream B the remaining miss cost is spread over Tantivy reader creation, first-touch
page faults, checkpoint validation and the query itself. No single computational loop dominates,
which is the precondition for a native kernel.

The existing native code covers the other hotspot candidates the brief lists:
- **Hashing:** BLAKE3 via the `blake3` crate, which carries SSE2/SSE4.1/AVX2/AVX-512 (and NEON)
  implementations with runtime detection and portable fallbacks. It is already the fastest
  available implementation. Re-implementing it is not justified.
- **Compression and decompression:** the zstd C library with reused per-thread contexts
  (`codec.rs`) and prefix decoding (`decompress_prefix`). Already native.
- **Chunking:** the FastCDC crate (Phase 0 E0: not a bottleneck).
- **Postings traversal and BM25:** inside Tantivy (bitpacked SIMD decoding, Block-Max WAND).
  Phase 1.2 measured NMM's overhead over standalone Tantivy at 0.10–0.54 ms p95.

## 3. K1 — monotonicity scan of checkpoint offsets (REJECTED)

**Hypothesis.** `Base::open` checks that the `n_frags + 1` CSR offsets are non-decreasing. The
check is an early-exit scalar loop with a bounds check per element, so LLVM cannot vectorize it.
A branch-free form that checks 64 elements at a time (one `bad |= y < x` accumulator per block)
can vectorize, and should cut that part of each miss by more than 20 %.

**Ladder.**
1. Portable scalar reference: early-exit loop (shipped).
2. Optimized portable Rust: blocked, branch-free (`bad |=`), on `u32::from_le_bytes` of byte
   slices. No `unsafe`, no alignment assumption, no target features. Kept in
   `bench-results/p1.3/k1-gate/side-with-k1-kernel.rs.txt`, with a differential test against the
   scalar reference: empty, short, block-boundary and unaligned inputs, with violations at every
   position for n ≤ 300 and 64 sampled positions for larger n.
3–5. Intrinsics, C, assembly: **not attempted**, because step 2 already failed the end-to-end gate.

**Results.**

| measurement | scalar | blocked | change |
|---|---:|---:|---:|
| isolated scan, 1.45M offsets (median of 41, 3 rounds) | 695–863 µs | 404–410 µs | **−50 %** (passes the ≥ 20 % hotspot gate) |
| whole `Base::open`, largest namespace | ≈ 1.5 ms (estimated) | 1.08–1.12 ms | ≈ −0.4 ms |
| churn p50, 5 alternating reps (medians) | 3.353 ms | 3.238 ms | −3.4 % |
| churn p95, 5 alternating reps (medians) | 7.428 ms (7.00–7.72) | 7.498 ms (6.88–7.59) | +0.9 %, ranges overlap |

Binaries: `nmm-c3-scalar` `53a33a66…` and `nmm-c3` `09d94260…`
(`bench-results/p1.3/k1-gate/binaries.sha256`, where `base` means the scalar variant). Hit lists
were identical in every rep.

**Decision: rejected.** The isolated gate passed (−50 %). The end-to-end gate (≥ 5 % on the
complete workload, outside variance) failed: the change in p95 is within noise and p50 improved by
3.4 %. The scan is ~5 % of a miss, so even eliminating it entirely could not clear the gate.
The simpler scalar loop was kept. The thresholds were fixed before measuring, as the brief
requires.

## 4. Policy for future kernels

- Runtime CPU-feature detection with `is_x86_feature_detected!` / `is_aarch64_feature_detected!`,
  a portable scalar fallback, and **no** global `-C target-cpu`/`target-feature` in release
  builds. `Cargo.toml` and `rust-toolchain.toml` set none, and the release binary runs on
  baseline x86-64.
- Foreign code (C/C++/asm) sits behind a narrow `extern "C"` boundary that takes `(ptr, len)`
  pairs only. It never owns buffers, transaction state or format semantics. It is tested
  differentially against the scalar reference and under ASan/UBSan (available here: gcc, clang).
- Acceptance gate: ≥ 20 % on the isolated hotspot **and** ≥ 5 % on a relevant complete workload,
  outside measured variance, with five alternating reps.
