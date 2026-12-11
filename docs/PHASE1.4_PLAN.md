# NMM — Phase 1.4 plan: core consolidation and deterministic stability (preregistered)

Written **before** any production code was modified in this phase. Gates and thresholds below
are frozen. If a gate turns out to be ill-posed, the original text stays here and the change is
recorded as a dated amendment at the end with the reason. Thresholds are never moved after a
measurement is seen.

## 1. Frozen baseline

| Item | Value |
|---|---|
| Baseline commit | `435526823b5110e519b3a9b4382c73771324f505` (= `origin/main`, Phase 1.3 merged as PR #4) |
| Verified as final Phase 1.3 commit | `git log origin/main -1` = the Phase 1.3 merge; branch `claude/gifted-einstein-hze4ul` starts there |
| Baseline executable | pristine worktree `/home/user/nmm-base`, `cargo build --release --locked`, copied to `nmm-base`; sha256 `8b83da589111092078a853dbf7b750c1463b44ba637bb6a125740fb991877c0c` |
| Build configuration | `[profile.release]` opt-level 3, thin LTO, codegen-units 1, panic=unwind, no target-cpu flags (portable x86-64 baseline) |
| Compiler | rustc 1.99.0 (`b940084d7` 2026-09-28), cargo 1.99.0 |
| Host | 4 vCPU Intel Xeon @ 2.30 GHz (AVX-512), 15 GiB RAM, no swap, Linux 6.18.44, ext4 on `/dev/vda` (virtio). cgroup **v1** memory controller writable (`/sys/fs/cgroup/memory`). No `perf`, `perf_event_paranoid=2`, no PMU (same as Phase 1.3). `fio` not installed (to be attempted). valgrind and strace present. |
| Datasets | 28/28 pinned downloads match `bench-results/p1.2/datasets.json`; 8/8 corpus manifest hashes match (`bench-results/p1.4/datasets-verify.txt`) |
| Credentials | No authorized S3/R2 credentials or isolated bucket were provided. None will be searched for or used. |

## 2. Preregistered hypotheses

- **H1 (P0-A).** The Phase 1.3 checkpoint lifecycle has at least one defect in the following
  cases: concurrent multi-process use (a read-only process sharing the index directory),
  replacement on Windows, or crash leftovers. The documented invariants I-IX2 and I-IX3 overstate
  the guarantee for external mutation, because `mmap` truncation is UB per the memmap2 contract.
  *Test:* audit every case, and write a regression test for each confirmed defect. The test must
  fail on `4355268`.
- **H2 (P0-B).** A byte-weighted budget (heap + mapped bytes, charged until the last holder
  drops) can replace the count-only LRU without moving churn p95 or peak RSS beyond the gates in
  §3. The budget must stay strict: its admission rejects an open rather than exceeding the budget.
- **H3 (P0-C).** Existing tests do not exercise the production synchronization in the partition
  cache under every interleaving. A Loom model of the extracted cache logic finds no violation of
  one-instance-per-namespace or budget conservation. A finding becomes a defect with a
  regression test.
- **H4 (P1-C).** The HTTP write path holds an unbounded queue (`mpsc::channel`). Under overload,
  writes accumulate without bound instead of being rejected.
- **H5 (P1-D).** Global p95 at about 10M unique fragments is ≤ 20 ms with unchanged ranking.

## 3. Acceptance gates (frozen)

Status values: PASS / FAIL / BLOCKED / NOT-RUN. Machine-readable copy:
`bench-results/p1.4/acceptance.json`.

### P0-A: checkpoint safety
- **A1.** Every `unsafe` block is listed with its preconditions and the mechanism that enforces
  each one (`docs/INVARIANTS.md`, `docs/CONCURRENCY.md`).
- **A2.** Each claimed invariant has a test, or is explicitly marked qualified or unenforced.
  The invariants are: published generations are immutable; mappings never see truncation by NMM;
  readers own their generation; publication is atomic; identity is bound to the log; corruption,
  staleness and incompatibility fail safe; a failed checkpoint never harms the log; concurrent
  open, evict, publish and delete are safe.
- **A3.** Fault tests cover checkpoint creation: ENOSPC or a write error, fsync failure, rename
  failure, and a crash before or after rename. The committed log and the search results must stay
  intact in every case.
- **A4.** Recovery from a corrupt checkpoint is bounded. At most one full replay happens per
  corrupt generation in a writer process. Memory used by replay is bounded by a constant buffer
  rather than by the log size.
- **A5.** Any confirmed memory-safety or data-corruption defect without a fix plus regression
  test makes this gate **FAIL**.

### P0-B: resource governance
- **B1.** Byte budgets are enforced for cached partitions (heap and mapped bytes are accounted
  separately, pinned instances charged until their last release). Other components are accounted
  as follows:
  - index writer arena, by reservation;
  - side-log replay buffer, bounded;
  - write queue, bounded;
  - open partitions (file descriptors), capped by count.

  A test shows an over-budget open is rejected and a released one is admitted.
- **B2.** On the reproduced Phase 1.3 churn workload (`bench/p12/cache_churn.py`, cache 2,
  8 ns × 150 queries) with 5 alternating base/candidate reps:
  - every candidate rep has p95 ≤ 10 ms;
  - every candidate rep has peak RSS ≤ 256 MiB;
  - 0 hit lists differ.
- **B3.** Budget sweep: 64/128/256/512 MiB × working sets at 2×/4×/8× capacity, with uniform,
  Zipf, sequential, bursty and adversarial access, on real corpora.
  - Each cell reports p50/p95/p99, peak charged bytes, rejections and RSS.
  - **0** samples with charged bytes > budget, except as reported rejections.
  - Infeasible cells are reported as infeasible, not hidden.
- **B4.** Sustained churn (≥ 20 min): RSS over the last 10 % of samples ≤ RSS over the 10–20 %
  window + 16 MiB (no unexplained growth).
- **B5.** cgroup-level peak memory is reported for B2. cgroup v1 `memory.max_usage_in_bytes` is
  used where available, and it is reported alongside process RSS.

### P0-C: deterministic correctness laboratory
- **C1.** The reference-model test runs ≥ 10,000 seeds and passes. It extends the model to
  index updates and checkpoint/eviction, and to injected faults at commit boundaries.
- **C2.** Loom models pass with preemption bound 3. They cover cache single-flight plus revive,
  generation ownership (charge release on last drop), and budget reservation conservation. They
  run against the production cache module, not a copy.
- **C3.** Miri passes on the pure-Rust parsers and the ownership-sensitive modules that are
  compatible with it (enc, manifest/segment/record decoding, side checkpoint parser on heap bytes,
  budget, cache). Incompatible modules are listed.
- **C4.** cargo-fuzz targets exist for checkpoints, manifests, segments, side logs, codecs and
  range handling. Each runs for ≥ 30 min. Corpora, execution counts and crashes are recorded,
  and every crash is fixed with a regression test.
- **C5.** ASan and TSan run on the supported test subset (x86_64 Linux, nightly,
  `-Zbuild-std`). Reports are triaged. UBSan: only applicable to C code; only the bundled C
  libraries (zstd, SQLite) exist, and this is reported as such.
- **C6.** Real-process SIGKILL tests run at instrumented commit boundaries: store commit and index
  update/checkpoint. After each kill there must be 0 lost acknowledged writes, and the store and
  index must reopen and verify.

### P1 (pursued after P0; NOT-RUN is acceptable only if stated)
- **P1-A.** Cohesive extraction of at least the cache/budget lifecycle out of `nmm-index/lib.rs`.
  `store.rs` decomposition is done only where it is independently testable. No format change.
- **P1-B.** Device characterization (fio or equivalent). Profiling, using what the host
  permits. Native code only under the 20 % isolated / 5 % end-to-end rule.
- **P1-C.** Open-loop generator. Runs at 25–120 % of measured capacity and concurrency
  1/8/32/64/128. Report rejections and recovery.
- **P1-D.** Exact 5.53M reproduction. 10M unique fragments: global p95 ≤ 20 ms.
- **P1-E.** Emulator tests. Real cloud is BLOCKED without credentials. Portability reported per
  target.

### Phase verdict rule
GO only if all P0 gates PASS, no critical defect is open, and the principal Phase 1.3 results are
preserved: churn p95 ≤ 10 ms, RSS ≤ 256 MiB, 0 hit-list differences, and warm retrieval within
variance. Otherwise PARTIAL or NO-GO.

## 4. Experimental rules applied
- Use ≥ 5 alternating base/candidate reps for every principal performance claim, on the same
  store, corpus, configuration and host.
- Record the binary sha256 for every run. Never benchmark a binary older than the source it
  claims to measure: rebuild, then hash.
- Build experiment variants from copies, never by reverting the working tree (lesson S5-E09).
- Commit raw artifacts compressed (`.json.gz`/`.tar.zst`) from their first commit.

## 5. Execution order
1. Freeze and reproduce: baseline tests, dataset hashes, scale-store rebuild with `nmm-base`
   (fragment count 5,529,677), baseline churn.
2. P0-A audit, then fixes and regression tests (each regression test proven to fail on the
   baseline).
3. P0-B budget module and cache integration; B1 tests.
4. P0-C: Loom (on the extracted cache), model seeds, Miri, fuzz targets (long runs in the
   background), sanitizers, SIGKILL harness.
5. Gates B2–B5 on the scale store.
6. P1-C open-loop harness, then P1-B device characterization, then P1-D scale. Other P1 items
   are done as time permits.
7. Documentation, acceptance matrix, risk register, history tracker.

## 6. Known blockers (at plan time)
- **Real R2/S3:** BLOCKED. There are no authorized credentials or bucket.
- **Hardware counters:** BLOCKED. There is no PMU, and `perf` is unavailable. Wall-clock or
  instrumentation results will not be presented as counter evidence.
- **macOS and Windows execution:** BLOCKED. There is no host. Cross-compilation only, as far as
  the C SDKs allow.
- **ARM64:** emulated only (qemu-user), if it is installable.
- **60-minute soak:** feasible within the session only if the other work leaves time. Otherwise
  a shorter soak is run and labelled as such.
- **Competitive engines:** Lucene, Restic, Borg and Xet are not installed. Each is NOT-RUN unless
  it can be installed from a package registry.

## Amendments

These were recorded during execution. None changes a threshold. Each says when it was made
relative to the measurements it concerns.

- **M1, B2 method (after the first B2 run).** The first B2 run dropped the page cache before
  every run (`DROP_CACHES=1`). Phase 1.3 measured with a warm page cache, so that run is not the
  "reproduced Phase 1.3 workload". The gate is evaluated on the warm run
  (`bench-results/p1.4/b2/`). The cold run is kept and reported as supplementary
  (`bench-results/p1.4/b2-cold/`). The thresholds are unchanged.
- **M2, B2 stores (before any B2 run).** The candidate's index writer garbage-collects the
  legacy `frags.ckpt` that the baseline needs. Each binary therefore gets its own copy of the
  scale store. The candidate copy's legacy checkpoints were renamed to generation names (format
  unchanged), and segments are shared by hard link.
- **M3, B3 working sets (before the first sweep; latency caveat found after it).** The eight real
  partitions charge about 349 MiB in total. Working sets up to 8 × 512 MiB therefore use
  hard-linked replicas of the real partitions under new namespace names (`bench/p14/sweep.py`).
  The first sweep showed that replica namespaces have no keys in the store. Every candidate is
  then invisible, and the search loop scans until exhaustion. Latency in cells that contain
  replicas therefore measures that path and is not representative. B3's pass criterion (charged
  bytes never above the budget), rejections, peaks and RSS are unaffected. Representative latency
  under budget pressure comes from the cells without replicas.
- **M4, backpressure (after the exploratory sweep).** The exploratory sweep with immediate
  rejection gave 7–83 % 503s. A bounded admission wait (default 100 ms) was added, as P0-B's
  "backpressure" requirement asks. The gate sweep runs the shipped default, and the
  immediate-rejection results are kept (`b3-exploratory-nowait/`).
- **M5, B4 statistic (fixed before the B4 run).** "RSS over a window" is evaluated as the
  **maximum** sampled RSS in that window. The verdict is PASS iff max(last 10 %) ≤
  max(10–20 %) + 16 MiB. Means are reported as well. The workload is the B2 workload (8
  namespaces, round-robin, cache 2), looped for 25 minutes by 2 clients, with RSS sampled every
  5 s.
