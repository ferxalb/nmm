# Phase 1.4 benchmarks (2026-12-11)

Full method, binaries and verdicts: [PHASE1.4.md](PHASE1.4.md). Gates are preregistered in
[PHASE1.4_PLAN.md](PHASE1.4_PLAN.md). Raw data is in `bench-results/p1.4/` (compressed). Same
host as Phase 1.3 (below), with a cgroup v1 memory child group per server run.

| benchmark | harness | binary | headline [measured] | gate |
|---|---|---|---|---|
| B2 Phase 1.3 churn, 5 alternating reps, warm | `bench/p14/churn_reps.sh` | base `8b83da58`, cand `d90bba09` | p95 median 9.85 ms (cand) vs 9.99 ms (base). Candidate reps: 10.57 / 9.57 / 9.92 / 9.64 / 9.85 ms. VmHWM ≤ 234 MiB. Hit lists identical in all 10 runs. | **FAIL** (rep 1 > 10 ms) |
| B2 confirmatory on the final binary (after the gate) | `bench/p14/churn_reps.sh` | base `8b83da58`, final `74aac07b` | p95 median 9.90 ms (final) vs 9.94 ms (base); 2 of 5 reps above 10 ms for each binary; hit lists identical | not a gate (gate stays FAIL) |
| B2 cold (supplementary, M1) | same with `DROP_CACHES=1` | same | p95 10.98–13.85 ms (cand), 10.21–15.50 ms (base) | not a gate |
| B3 budget sweep, 60 cells | `bench/p14/sweep.py` | `cd3598eb` | 0 of 1,226 budget samples over limit. Real-namespace cells: 0 rejections, p95 8.6–46 ms. | PASS |
| B4 sustained churn, 1,500 s | `bench/p14/churn.py --duration 1500`, `b4_verdict.py` | `1c6a8203` | 340,692 queries. RSS +6.1 MiB from the 10–20 % window to the last 10 %. 0 budget samples over limit. | PASS |
| P1-B device characterization | `bench/p14/fio.sh`, `ioprobe.py` | — | fdatasync p50 about 90 µs; link or rename publication p50 0.2–0.3 ms; 4 KiB read about 45 µs cold, 1.2 µs warm; QD16 random read about 157k IOPS | characterization |
| P1-C open-loop load | `bench/p14/openloop_runs.sh` | `1c6a8203` (run 1), `74aac07b` (run 2) | Capacity 1,250 req/s. At 25–75 % load, p99 ≤ 32 ms. At 120–200 %, goodput 1,228–1,318 req/s. No 503 at any load. Run 1 exposed defect H1 (30 s stalls). | characterization |

Caveats:
- **Replica namespaces.** B3 cells above 2× the budget use hard-linked replica namespaces. Their
  latency measures the invisible-candidate search path (AUDIT O1, risk R-P1), not normal
  search.
- **B4 latency.** B4 shared the CPUs with two nice-19 jobs, so its latency (p95 20.4 ms) is
  context only.
- **Host drift.** The Phase 1.3 code measures p95 9.99 ms here, against 8.98 ms in the Phase 1.3
  session. Absolute thresholds near 10 ms are within host drift.

# Phase 1.3 benchmarks (2026-12-11)

**Environment.** 4 vCPU Xeon @ 2.3 GHz (AVX-512; no PMU), 15 GiB RAM, no swap, Linux 6.18,
`/dev/vda` ext4 (252 GB), no cgroup CPU quota exposed (`/sys/fs/cgroup/cpu.max` absent;
`bench-results/p1.3/validate/env.txt`), rustc 1.99.0, release profile (thin LTO,
codegen-units=1). Every measured executable is hashed next to its results:

| binary | sha256 | source |
|---|---|---|
| `nmm-base` | `ada6a1b742436f8321eedda3a6b0f32362506b2eac53f1ab61b48deb9190cb31` | `ae04bd3` (baseline) |
| `nmm-c1` | `e5e3eecd…8fa83` | first candidate (churn reps) |
| `nmm-c2` | `8056ad21…a7ac` | `0d725cb` (validation batch) |
| `nmm-c3` | `09d94260…d5fb` | `0d725cb` + K1 kernel (hot-path reps, K1 gate) |
| `nmm-c3-scalar` | `53a33a66…d78e` | same source with the scalar scan (K1 gate) |

The read path of c1, c2 and c3 is the same apart from K1, which was rejected because it made no
end-to-end difference. c2 adds E2 and the read-lock checkpoint write to the update path, which
these query benchmarks do not exercise.

**Store.** The Phase 1.2 scale store was rebuilt here with `nmm-base`
(`bench/p13_build_scale.sh`, `scale-build-base.jsonl`): 8 namespaces, 171,715 objects, 13.01 GiB
logical, 2.52 GiB physical, **5,529,677 fragments / 7,778,655 occurrences** (identical to
Phase 1.2). Corpora verified against the Phase 1.2 manifest hashes (`datasets-verify.txt`).
Page cache warm unless stated.

## B1. Exact Phase 1.2 churn workload (cache 2, 8 namespaces, 1,200 round-robin queries)

`bench/p13_churn_reps.sh` (= `bench/p12/cache_churn.py` × 5 alternating reps). Raw:
`bench-results/p1.3/churn/`, summary `churn/summary.json`.

| | baseline median (range) | Phase 1.3 median (range) | change |
|---|---:|---:|---:|
| churn p50 | 186.2 ms (179.0–195.1) | 4.28 ms (3.87–4.97) | 43× |
| **churn p95** | **395.9 ms (381.2–410.4)** | **8.98 ms (8.83–10.33)** | **44×, disjoint** |
| churn p99 | 445.5 ms | 14.7 ms | 30× |
| churn max | 511 ms | 20.5 ms | 25× |
| peak RSS under churn | 1,007 MiB | 241 MiB | −76 % |
| reference (cache 64) p95 | 4.79 ms | 4.58 ms | — |
| reference peak RSS | 1,662 MiB | 1,220 MiB | −27 % |
| differing hit lists (churn vs reference) | 0 × 5 | 0 × 5 | — |

The proposed targets were a ≥ 10× reduction and ≤ 20 ms p95 with a warm filesystem cache.
**Both are met.** The K1 gate reps (`k1-gate/`, same workload, a later session state) measured
churn p95 at 6.9–7.7 ms.

## B2. Partition open cost (`NMM_INDEX_PROFILE_OPEN=1`)

| namespace | side log | replay (Phase 1.2 path) | first open + migration | checkpoint open, warm | checkpoint open, **cold page cache** |
|---|---:|---:|---:|---:|---:|
| source | 10.9 MB | 63 ms | 134 ms | 1.3 ms | 8.4 ms |
| trajs | 11.4 MB | 66 ms | 136 ms | 1.4 ms | 8.2 ms |
| swesmith | 5.8 MB | 35 ms | 68 ms | 1.2 ms | 8.0 ms |
| trajs_extra | 17.7 MB | 107 ms | 243 ms | 2.1 ms | 12.9 ms |
| nebius5_11 | 42.0 MB | 378 ms | 804 ms | 3.5 ms | 14.7 ms |
| swesmith1_7 | 37.9 MB | 297 ms | 637 ms | 3.0 ms | 11.2 ms |
| swezero | 32.2 MB | 289 ms | 575 ms | 2.5 ms | 10.3 ms |
| swezero4_9 | 48.7 MB | 440 ms | 1,026 ms | 3.9 ms | 15.5 ms |

Tantivy open plus reader creation takes 0.5–1.0 ms warm and 6.3–10.5 ms cold, which is most of a cold open. Cold runs follow
`echo 3 > /proc/sys/vm/drop_caches`. Whole CLI `nmm search` cold vs warm wall time is in
`validate/cold-open.txt`: the CLI spends ~250 ms opening the store either way (AUDIT §5).

## B3. Working sets larger than the cache (`bench/p13_cache_dist.py`, 1,200 queries, seed 13)

Closed loop, one client. Each Phase 1.3 run is compared with a no-eviction reference run of the
same binary. Raw: `bench-results/p1.3/validate/dist-*.json`.

| distribution | cache | baseline p50 / p95 / p99 (ms) | Phase 1.3 p50 / p95 / p99 / p99.9 (ms) | P1.3 opens | P1.3 peak RSS | diff |
|---|---:|---|---|---:|---:|---:|
| sequential | 2 | 192.0 / 373.3 / 450.2 | 4.11 / 9.37 / 16.5 / 24.2 | 1,200 | 211 MiB (base 998) | 0 |
| sequential | 4 | — | 3.75 / 8.73 / 15.0 / 16.6 | 1,200 | 249 MiB | 0 |
| uniform | 2 | 70.9 / 362.6 / 436.0 | 3.66 / 9.72 / 16.0 / 20.2 | 903 | 225 MiB (base 1,170) | 0 |
| uniform | 4 | — | 2.68 / 8.80 / 14.1 / 19.3 | 592 | 280 MiB | 0 |
| zipf (s=1.1) | 2 | 54.7 / 358.3 / 419.0 | 2.35 / 7.31 / 10.1 / 23.4 | 670 | 218 MiB (base 874) | 0 |
| zipf | 4 | — | 1.47 / 7.14 / 10.5 / 17.5 | 332 | 286 MiB | 0 |
| bursty (runs 1–32) | 2 | 1.15 / 15.9 / 305.3 | 1.12 / 5.85 / 11.3 / 14.8 | 57 | 311 MiB (base 992) | 0 |
| bursty | 4 | — | 1.00 / 5.19 / 10.5 / 13.4 | 37 | 494 MiB | 0 |

Side-table **anonymous** memory of the cached partitions at the end of each run: 0.27–0.94 MB.
Mapped checkpoint bytes: 51–282 MB, which is file-backed and resident only where touched.
Baseline runs used `--no-ref` (1 run per distribution).

These are closed-loop latencies. An open-loop overload test (fixed arrival rate) was **not**
run in Phase 1.3. Phase 1.2's concurrency sweep showed pure queueing above 4 cores.

## B4. Hot path and ranking equivalence vs baseline (held-out seed 2, 300 queries/ns, 5 alternating reps)

`bench/p12/reps.sh nmm-base nmm-c3 …`, raw `bench-results/p1.3/heldout-reps/`, summary
`summary.txt`. **0 of 24,000 hit lists differ** (key, version, offset, len, score, text sha256,
also_in, ref). HTTP p95 medians in ms. An asterisk marks disjoint ranges.

| ns | refs base → P1.3 | text base → P1.3 |
|---|---|---|
| source | 0.84 → 0.74 | 1.19 → 1.18 |
| trajs | 1.98 → 1.84 * | 2.34 → 1.97 |
| swesmith | 1.71 → 1.77 | 2.11 → 2.12 |
| trajs_extra | 3.52 → 3.01 * | 3.63 → 3.21 |
| nebius5_11 | 5.88 → 5.16 * | 6.20 → 5.18 * |
| swesmith1_7 | 5.67 → 5.57 | 6.01 → 6.08 |
| swezero | 4.66 → 4.50 | 5.18 → 4.75 |
| swezero4_9 | 8.62 → 8.34 | 8.84 → 8.72 |

No namespace or mode regressed beyond variance. The improvements are consistent with contiguous
(CSR) occurrence lists replacing the per-fragment linked list (hypothesis, not isolated).
Cross-namespace (8 ns, 5.53M fragments, 1 rep, `validate/union-*.json`): refs p95 10.33 → 10.12 ms,
text 9.88 → 10.31 ms, **0/1,600 lists differ**. The ≤ 10 ms global p95 target is therefore at the
boundary: met for refs, missed by 0.3 ms for text, from a single rep.

## B5. Other

- Tests: 64/64 pass (native and aarch64 under qemu). Storage model: `NMM_MODEL_SEEDS=400` passes
  (101.8 s).
- Checkpoint parser fuzz: 100,000 seeded mutations, 56,344 structurally valid and fully walked,
  43,656 rejected, 0 panics (`fuzz-checkpoint.txt`).
- Index disk: +364 MB of checkpoints on a 2.72 GiB index (+13 %).

---

# NMM — Phase 1.2 Benchmarks

Host: 4-vCPU Intel Xeon @ 2.30 GHz (AVX-512, no hardware performance counters exposed), 15 GiB
RAM, Linux 6.18, single virtio disk, rustc 1.97.0, zstd 1.6.0. All binaries built here.
**Baseline (A)** = `0632def` (Phase 1.1) + the A6 arena fix (without it the baseline cannot
index on this host), sha256 `2179a6bd…`. **Candidate (B)** = Phase 1.2 branch (sha256 per JSON).
Phase 1.1 numbers were measured on a 2-vCPU host and are not directly comparable.

Principal claims use 5 independent repetitions with alternating A/B order; a gain is only
claimed when the min–max ranges do not overlap ("beyond variance"). Raw JSON for every run is
under `bench-results/p1.2/` (large per-query dumps as `.json.gz`).

## 1. Retrieval (Workstream C)

Held-out query set (seed 2, 500 queries per namespace, generated from the raw corpus files, never
used for tuning), k = 10, `nmm serve` over one keep-alive HTTP connection, warm (one full pass
first). "HTTP e2e" is client-measured; "engine" is the server's own `timings.total_us`. Text mode
delivers fragment text within an 8 KiB budget. Script: `bench/p12/reps.sh`, summaries by
`bench/p12/summarize_reps.py`.

**Phase 1.1 corpus store (4 ns, default policy)** — `bench-results/p1.2/heldout-p11/summary.json`

| ns | mode | metric | baseline median [min–max] | Phase 1.2 median [min–max] | speedup | beyond variance |
|---|---|---|---:|---:|---:|---|
| source | refs_only | HTTP e2e p50 | 43.918 [43.918–43.930] | 0.478 [0.472–0.501] | 91.78× | yes |
| source | refs_only | HTTP e2e p95 | 44.053 [44.019–44.086] | 0.906 [0.870–0.941] | 48.63× | yes |
| source | refs_only | HTTP e2e p99 | 47.929 [45.844–47.955] | 1.050 [0.976–1.156] | 45.67× | yes |
| source | refs_only | engine p50 | 0.450 [0.408–0.463] | 0.299 [0.291–0.300] | 1.51× | yes |
| source | refs_only | engine p95 | 0.863 [0.821–0.892] | 0.679 [0.650–0.729] | 1.27× | yes |
| source | refs_only | engine p99 | 1.081 [0.994–1.185] | 0.798 [0.785–0.908] | 1.35× | yes |
| source | text | HTTP e2e p50 | 43.873 [43.847–43.888] | 0.822 [0.795–0.842] | 53.38× | yes |
| source | text | HTTP e2e p95 | 44.017 [43.998–44.102] | 1.267 [1.221–1.488] | 34.74× | yes |
| source | text | HTTP e2e p99 | 47.874 [47.836–47.893] | 1.577 [1.425–2.071] | 30.37× | yes |
| source | text | engine p50 | 0.807 [0.783–0.872] | 0.586 [0.578–0.598] | 1.38× | yes |
| source | text | engine p95 | 1.428 [1.313–1.578] | 1.021 [0.995–1.096] | 1.4× | yes |
| source | text | engine p99 | 1.782 [1.634–2.208] | 1.256 [1.187–1.495] | 1.42× | yes |
| trajs | refs_only | HTTP e2e p50 | 43.914 [43.898–43.924] | 0.686 [0.633–0.718] | 64.02× | yes |
| trajs | refs_only | HTTP e2e p95 | 47.861 [45.014–47.872] | 2.125 [1.913–2.504] | 22.52× | yes |
| trajs | refs_only | HTTP e2e p99 | 47.991 [47.950–48.025] | 3.201 [2.918–3.755] | 14.99× | yes |
| trajs | refs_only | engine p50 | 0.624 [0.594–0.658] | 0.472 [0.437–0.509] | 1.32× | yes |
| trajs | refs_only | engine p95 | 3.078 [2.548–3.155] | 1.901 [1.661–2.076] | 1.62× | yes |
| trajs | refs_only | engine p99 | 5.001 [4.904–5.040] | 2.908 [2.706–2.978] | 1.72× | yes |
| trajs | text | HTTP e2e p50 | 43.888 [43.871–43.901] | 0.888 [0.858–0.987] | 49.44× | yes |
| trajs | text | HTTP e2e p95 | 47.849 [47.804–47.854] | 2.253 [2.083–2.429] | 21.23× | yes |
| trajs | text | HTTP e2e p99 | 47.975 [47.920–48.060] | 3.266 [3.139–3.492] | 14.69× | yes |
| trajs | text | engine p50 | 1.034 [0.962–1.068] | 0.684 [0.642–0.711] | 1.51× | yes |
| trajs | text | engine p95 | 3.821 [3.425–4.802] | 1.974 [1.788–2.111] | 1.94× | yes |
| trajs | text | engine p99 | 5.802 [5.350–6.456] | 3.053 [2.912–3.207] | 1.9× | yes |
| swesmith | refs_only | HTTP e2e p50 | 43.921 [43.897–43.931] | 0.679 [0.641–0.731] | 64.69× | yes |
| swesmith | refs_only | HTTP e2e p95 | 44.041 [44.031–44.130] | 1.834 [1.771–1.944] | 24.01× | yes |
| swesmith | refs_only | HTTP e2e p99 | 47.863 [44.158–47.940] | 2.538 [2.256–2.983] | 18.86× | yes |
| swesmith | refs_only | engine p50 | 0.606 [0.572–0.666] | 0.489 [0.473–0.512] | 1.24× | yes |
| swesmith | refs_only | engine p95 | 1.829 [1.762–1.884] | 1.650 [1.569–1.687] | 1.11× | yes |
| swesmith | refs_only | engine p99 | 2.466 [2.225–3.279] | 2.255 [2.048–2.525] | 1.09× | no (ranges overlap) |
| swesmith | text | HTTP e2e p50 | 43.884 [43.877–43.899] | 0.957 [0.933–1.112] | 45.88× | yes |
| swesmith | text | HTTP e2e p95 | 44.039 [44.007–44.070] | 2.243 [2.062–2.490] | 19.63× | yes |
| swesmith | text | HTTP e2e p99 | 47.902 [44.233–47.931] | 2.938 [2.583–4.077] | 16.31× | yes |
| swesmith | text | engine p50 | 0.977 [0.931–1.065] | 0.742 [0.728–0.790] | 1.32× | yes |
| swesmith | text | engine p95 | 2.239 [2.124–2.433] | 2.037 [1.764–2.070] | 1.1× | yes |
| swesmith | text | engine p99 | 2.960 [2.648–3.035] | 2.600 [2.339–2.623] | 1.14× | yes |
| trajs_extra | refs_only | HTTP e2e p50 | 43.923 [43.907–43.930] | 0.699 [0.661–0.740] | 62.81× | yes |
| trajs_extra | refs_only | HTTP e2e p95 | 47.890 [47.861–47.910] | 3.053 [2.648–3.455] | 15.69× | yes |
| trajs_extra | refs_only | HTTP e2e p99 | 48.826 [47.984–51.932] | 4.423 [4.091–4.577] | 11.04× | yes |
| trajs_extra | refs_only | engine p50 | 0.581 [0.555–0.616] | 0.466 [0.436–0.493] | 1.25× | yes |
| trajs_extra | refs_only | engine p95 | 3.589 [3.404–3.963] | 2.707 [2.458–3.142] | 1.33× | yes |
| trajs_extra | refs_only | engine p99 | 7.327 [7.061–7.643] | 3.859 [3.808–4.211] | 1.9× | yes |
| trajs_extra | text | HTTP e2e p50 | 43.896 [43.875–43.905] | 0.910 [0.870–0.958] | 48.23× | yes |
| trajs_extra | text | HTTP e2e p95 | 47.904 [47.855–47.923] | 3.415 [3.086–3.775] | 14.03× | yes |
| trajs_extra | text | HTTP e2e p99 | 51.914 [48.164–51.975] | 4.327 [4.285–7.036] | 12.0× | yes |
| trajs_extra | text | engine p50 | 0.899 [0.834–1.258] | 0.675 [0.662–0.694] | 1.33× | yes |
| trajs_extra | text | engine p95 | 4.489 [4.156–5.433] | 3.185 [2.793–3.478] | 1.41× | yes |
| trajs_extra | text | engine p99 | 8.542 [7.428–8.966] | 4.129 [3.917–6.056] | 2.07× | yes |

Hit-list equivalence: 0 differing of 40000 hit lists (every run of both binaries compared with baseline run 1).

**grouped trajs store (zstd-9, 4 MiB groups, 24.86×)** — `bench-results/p1.2/heldout-g4m/summary.json`

| ns | mode | metric | baseline median [min–max] | Phase 1.2 median [min–max] | speedup | beyond variance |
|---|---|---|---:|---:|---:|---|
| trajs | refs_only | HTTP e2e p50 | 43.917 [43.911–43.936] | 0.695 [0.607–0.710] | 63.17× | yes |
| trajs | refs_only | HTTP e2e p95 | 47.866 [47.860–47.891] | 2.542 [2.409–2.914] | 18.83× | yes |
| trajs | refs_only | HTTP e2e p99 | 51.755 [48.112–51.846] | 3.375 [3.270–3.836] | 15.33× | yes |
| trajs | refs_only | engine p50 | 0.552 [0.539–0.583] | 0.469 [0.430–0.477] | 1.18× | yes |
| trajs | refs_only | engine p95 | 3.707 [3.318–4.260] | 2.283 [2.201–2.567] | 1.62× | yes |
| trajs | refs_only | engine p99 | 6.598 [5.510–7.787] | 3.135 [3.080–3.455] | 2.1× | yes |
| trajs | text | HTTP e2e p50 | 43.978 [43.944–43.988] | 2.235 [2.162–2.462] | 19.68× | yes |
| trajs | text | HTTP e2e p95 | 51.839 [51.699–51.859] | 4.990 [4.972–5.403] | 10.39× | yes |
| trajs | text | HTTP e2e p99 | 51.983 [51.960–52.054] | 6.341 [5.823–7.391] | 8.2× | yes |
| trajs | text | engine p50 | 3.077 [3.041–3.129] | 1.973 [1.896–2.119] | 1.56× | yes |
| trajs | text | engine p95 | 7.813 [7.418–7.910] | 4.716 [4.660–5.028] | 1.66× | yes |
| trajs | text | engine p99 | 11.044 [10.823–11.330] | 6.024 [5.563–6.894] | 1.83× | yes |

Hit-list equivalence: 0 differing of 10000 hit lists (every run of both binaries compared with baseline run 1).


The HTTP e2e gain is dominated by the TCP_NODELAY fix (AUDIT N1: every baseline keep-alive
response waited ~40 ms for a delayed ACK). Engine gains come from the prefix-decoded verified
fetch, the cached visibility resolve and serial single-run reads.

**Targets.** ≤ 3 ms warm p95 on the Phase 1.1 corpus: met by engine and HTTP p95 for source,
trajs and swesmith; **not met** for trajs_extra (HTTP text p95 3.42 ms, engine 3.19 ms) or for the
grouped 24.86× store (text 4.99 ms HTTP), where the fetch must decode inside 4 MiB frames.
≤ 1 ms on a favorable small namespace: engine refs-only p95 0.68 ms on source (met); text
1.02 ms engine / 1.27 ms HTTP (not met).

### 1.1 NMM vs standalone Tantivy (in-process, 1,000 queries, seed 7)

Standalone Tantivy indexes the same fragments of the latest versions with stored text and no
fragment dedup, CAS, versions or verification (`bench search --standalone-tantivy`). Index disk
for NMM is the whole 4-namespace index; Tantivy's is one namespace.

| ns | unique fragments | occurrences | NMM text p50 / p95 / p99 (ms) | standalone Tantivy text p50 / p95 / p99 (ms) | p95 overhead (ms) | known-item NMM / Tantivy | index disk NMM / Tantivy (MB) |
|---|---:|---:|---|---|---:|---|---|
| source | 278,966 | 1,833,589 | 0.53 / 0.97 / 1.21 | 0.21 / 0.43 / 0.65 | 0.54 | 0.373 / 0.396 | 521.9 / 194.6 |
| swesmith | 172,930 | 1,833,589 | 0.66 / 1.77 / 2.26 | 0.34 / 1.29 / 1.86 | 0.49 | 0.334 / 0.437 | 521.9 / 239.0 |
| trajs | 266,989 | 1,833,589 | 0.62 / 2.20 / 3.03 | 0.46 / 2.10 / 3.19 | 0.10 | 0.117 / 0.163 | 521.9 / 539.8 |
| trajs_extra | 410,907 | 1,833,589 | 0.64 / 2.75 / 3.99 | 0.66 / 3.37 / 5.25 | -0.62 | 0.115 / 0.167 | 521.9 / 830.4 |

**Known-item quality with equal rules.** The Phase 1.1 metric counted a hit only if its primary
key was the query's source. Fragment dedup reports a shared fragment once, so the source may
hold it only as one of `also_in`, while Tantivy (one doc per key and fragment) can match through
any duplicate. With the same rule for both engines (a hit counts if the source object contains the
hit's bytes), refs-only k = 10:

| ns | NMM | standalone Tantivy |
|---|---:|---:|
| source | 0.434 | 0.423 |
| swesmith | 0.469 | 0.459 |
| trajs | 0.269 | 0.239 |
| trajs_extra | 0.265 | 0.247 |

With text under an 8 KiB budget NMM delivers fewer hits than the unbudgeted Tantivy baseline,
which explains the lower text-mode numbers (`bench-results/p1.2/search-occ-*.json`).

### 1.2 Concurrency (in-process, closed loop, candidate)

| ns | c=1 qps / p95 | c=4 qps / p95 | c=16 qps / p95 | c=64 qps / p95 |
|---|---|---|---|---|
| source | 1,793 / 1.02 ms | 5,871 / 0.92 ms | 6,507 / 9.05 ms | 6,043 / 12.8 ms |
| swesmith | 1,293 / 1.59 ms | 4,458 / 1.58 ms | 5,013 / 13.1 ms | 4,590 / 25.4 ms |
| trajs | 1,181 / 1.90 ms | 4,179 / 1.99 ms | 4,602 / 9.82 ms | 4,702 / 51.5 ms |
| trajs_extra | 1,230 / 2.19 ms | 3,823 / 2.60 ms | 4,462 / 14.6 ms | 4,401 / 48.4 ms |

Throughput saturates at 4 workers (= cores); beyond that, latency is queueing.

### 1.3 Cross-namespace search

`ns = "a,b,c"` ranks the union with BM25 statistics summed over the partitions (equivalent to one
index over the union) with an exact top-k merge; tested against a reference namespace holding
the union (`cross_namespace_search_is_global_bm25_over_the_union`).

### 1.4 LongMemEval (fragment-level BM25, no LLM)

Byte-exact citations: **2,914 / 2,914** (baseline and candidate). Evidence coverage at
1k/2k/4k/8k-token budgets 0.571 / 0.719 / 0.815 / 0.874 (identical to Phase 1.1). Index-build time
varied 10.8–18.7 s between runs of the *same* binary (writeback of ~540 MB per run); no
difference between binaries beyond that drift (`longmemeval-index-reps.txt`).

### 1.5 Scale: 5,529,677 unique real fragments

Store and lineage: PHASE1.2.md §4, `datasets.json`, `scale-build.jsonl`.

Single-namespace held-out evaluation on the 5.5M-fragment store (seed 2, 500 queries per
namespace, 5 alternating reps, `heldout-scale/`): **0 of 80,000 hit lists differ**.

| ns | baseline engine text p95 | Phase 1.2 engine text p95 | Phase 1.2 HTTP text p95 | Phase 1.2 HTTP text p99 | beyond variance (engine p95) |
|---|---:|---:|---:|---:|---|
| source | 1.27 | 0.88 | 1.16 | 1.39 | yes |
| trajs | 4.83 | 2.00 | 2.30 | 3.31 | yes |
| swesmith | 2.21 | 1.87 | 2.17 | 2.77 | yes |
| trajs_extra | 5.50 | 3.87 | 4.16 | 5.58 | yes |
| nebius5_11 | 7.74 | 7.09 | 7.29 | 10.94 | no |
| swesmith1_7 | 6.49 | 5.67 | 5.93 | 8.61 | no |
| swezero | 7.69 | 6.70 | 7.00 | 10.15 | yes |
| swezero4_9 | 12.15 | 9.48 | 9.79 | 16.67 | yes |

Cross-namespace query over all 8 namespaces (5,529,677 fragments, global BM25), 800 held-out
queries (100 per corpus), 3 alternating reps (`union-hc1/`):

| | p50 | p95 | p99 |
|---|---:|---:|---:|
| sequential partitions (before H-C1), HTTP text | 7.24 ms | 24.62 ms | 36.92 ms |
| parallel partitions (H-C1), HTTP text | 3.32 ms | **10.69 ms** | 16.32 ms |

Hit lists identical between the two (0 differing, every rep).

Targets: ≤ 20 ms p95 at scale is met at 5.5M fragments, single-namespace (largest namespace, 1.45M
fragments: 9.8 ms HTTP p95) and cross-namespace (10.7 ms HTTP p95). 10M fragments not measured.

### 1.6 Bounded partition cache under churn

`bench/p12/cache_churn.py`, 5.5M store, 1,200 refs-only queries round-robin over 8 namespaces
(`cache-churn.json`): cache of 2 partitions → p95 384.5 ms, peak RSS 1,023 MiB; default cache
(64) → p95 4.9 ms, peak RSS 1,489 MiB; **0 differing hit lists**. A miss costs a partition open
plus side-log replay.

## 2. Ingest and reconstruction (Workstream A)

`nmm bench ingest` (fresh store, **cold input**: input page cache dropped before timing; MB/s =
input bytes / (put + commit with fsync)); every run deep-verifies every frame and reconstructs
byte-for-byte. 5 alternating reps (`ingest-reps.json`).

| workload | A MB/s median [range] | B MB/s median [range] | B/A | beyond variance | ratio | RSS MiB A / B | verify / mismatches |
|---|---:|---:|---:|---|---:|---|---|
| `source_default` | 478 [458–493] | 470 [459–478] | 0.983 | no | 6.46× | 183 / 185 | 0 / 0 |
| `traj_default` | 621 [615–661] | 632 [615–686] | 1.018 | no | 6.15× | 157 / 158 | 0 / 0 |
| `traj_g4m_l9` | 511 [485–533] | 518 [501–531] | 1.013 | no | 24.86× | 183 / 187 | 0 / 0 |
| `swesmith_g4m_l9` | 284 [275–290] | 281 [274–298] | 0.990 | no | 7.23× | 177 / 183 | 0 / 0 |
| `history_versions` | 770 [712–817] | 795 [723–810] | 1.032 | no | 141.20× | 73 / 74 | 0 / 0 |
| `history_g4m_l9` | 748 [740–768] | 728 [716–770] | 0.973 | no | 166.53× | 80 / 81 | 0 / 0 |

No ingest change was accepted in Phase 1.2; the table is the regression check for the
correctness fixes (A3 adds a per-commit validation pass): none is measurable.

- Warm-input `nmm put` (source, 448.6 MB): 0.661 s wall → ~680 MB/s; 1.65 s CPU (2.5 of 4 cores).
  Phase profile: read 96 ms, chunk+hash 105, dedup 2, compress 245, append 57, records 23.
  `perf` (cpu-clock): zstd ~35 %, FastCDC 9 %, BLAKE3 4.5 %, entropy probe 2.4 %, kernel copy/IO ~12 %.
- **Small-file target ≥ 500 MB/s:** met with warm input (~680 MB/s), not met cold (470 MB/s).
- **Favorable target ≥ 1 GB/s:** fully deduplicated re-ingest under new keys, warm input:
  trajs 871.7 MB in 0.354 s = **2.46 GB/s**; source ~1.0 GB/s (`put-redundant.jsonl`).
- H-A1 (prefetch the next window while processing): rejected (`put-ha1.jsonl`).
- Cold reconstruction with verification (source): 3.7 GB/s; warm 4.1 GB/s.

## 3. Storage efficiency (Workstream B)

| corpus | Phase 1.1 claim | Phase 1.2 measured | note |
|---|---:|---:|---|
| trajs grouped 4 MiB zstd-9 | 24.86× | 24.86× | exact |
| trajs default | 6.15× | 6.15× | exact |
| history, 65 snapshots, default | 141.20× | 141.20× | exact |
| history grouped 4 MiB zstd-9 | 166.5× | 166.53× | exact |
| incremental prefix checkpoints | 36.06× | 36.06× | exact (`traj-incremental-*.json`) |
| swesmith grouped | 11.90× | 7.23× | layout-dependent; Phase 1.1 layout unrecorded (flat 11.76×, per-repo 11.96×) |

Experiments: H-B1 trained dictionaries (rejected, `dict-vs-group.json`); H-B2 cross-directory
grouping (rejected as default: +42 % ratio on swesmith but +180 % random-read p95,
`h-b2-cross-dir-groups.json`); B-C1 compaction level fix (accepted: compacted store 16.76 →
14.27 MiB vs 13.93 MiB fresh, `compaction-level.json`).

## 4. Durability and correctness (Workstream D)

- SIGKILL of `nmm serve` under concurrent PUTs, 15 rounds: **1,774 acknowledged writes, 0 lost**,
  0 verify errors. SIGKILL of bulk `nmm put`, 15 rounds: 15/15 atomic, 0 verify errors — every
  kill landed before commit (0 files visible), so this scenario only shows "no partial
  visibility"; commit-boundary interruption is covered by the fault-injection test.
- Randomized reference-model test: 400 seeds × 60 steps clean (baseline fails at seed 0).
- Compaction/GC interrupted at each of the first 64 mutating I/O operations and by ENOSPC: exact
  state and convergence on retry.
- Workspace tests: 57 passed, 0 failed (x86_64 Linux).

## 5. Footprint

| | baseline | candidate |
|---|---:|---:|
| stripped binary | 11.11 MB | 11.23 MB |
| idle `nmm serve` RSS | 7.2 MiB | 7.1 MiB |

Phase 1.1 reported 5.23 MiB idle RSS on its host; not reproduced here for either binary.

---

# NMM — Phase 1.1 Reproducible Benchmarks (`BENCHMARKS.md`)

> **Auto-generated** from raw JSON artifacts in `bench-results/p1.1/` by `python3 bench/report_p11.py`.

## 1. Environment, Provenance & Binary Audit

- **Commit SHA:** `4844e597d714a33af4834e538e023bf173917d7f`
- **Binary SHA-256 (`target/release/nmm`):** `3a894f493b10956cf8eb5e8de5288bed12213b46ec7c13ece5dd3248ee7ffe68`
- **Baseline Binary SHA-256 (`/tmp/nmm-p1-baseline` from `61e7abe`):** `30c45cde89d7459bb31bebd010b52db5b9ad272255aa7f389f3785ae8933028c`
- **Compiler:** `rustc 1.100.0 (0ef1bc386 2026-11-09)`
- **Host:** `Intel(R) Xeon(R) CPU @ 2.30GHz` (2 vCPU), `MemTotal:        8149968 kB`, Linux `6.18.65` (`x86_64`)
- **Binary Size:** 11.13 MB stripped (86.98 MB with debuginfo); dynamic deps: `libc`, `libm`, `libgcc_s` only
- **Dependencies:** 20 direct external crates (247 transitive)
- **CLI Startup (20 runs):** p50 = `3.889 ms`, p95 = `4.325 ms`
- **Idle Server RSS (`nmm serve`):** `5352 KiB` (`5.23 MiB`)
- **Validated Targets:** `x86_64-unknown-linux-gnu` (Unvalidated in this VM: `x86_64-apple-darwin, aarch64-apple-darwin, x86_64-pc-windows-msvc`)

## 2. Real Datasets & Hashes

| Dataset | Files | Logical Size | Manifest SHA-256 (prefix) |
|---|---:|---:|---|
| `longmemeval_s_cleaned.json` | 1 | 277.38 MB | `d6f21ea9d60a0d56...` |
| `swe_agent_parquet_0` | 1 | 89.18 MB | `5a395e8c7bb8ddc4...` |
| `swe_agent_parquet_1` | 1 | 94.80 MB | `fca106cce0f09891...` |
| `swesmith_parquet_0` | 1 | 248.85 MB | `ac76e9efe75978f8...` |
| `trajectories` | 13,340 | 871.67 MB | `6aee562a78e75fd5...` |
| `swesmith_trajs` | 3,013 | 369.83 MB | `6c6fe02c4091223f...` |
| `history` | 33,649 | 2063.37 MB | `2b4509499a7f95a2...` |
| `source` | 17,579 | 448.58 MB | `8d44e7864520b48e...` |

## 3. Primitive Micro-Benchmarks (2 vCPU Ceiling)

| Primitive | Throughput (MB/s) | Est. Cycles/Byte | Notes |
|---|---:|---:|---|
| `blake3_1thread_contiguous` | 2495.6 | 0.92 |  |
| `blake3_keyed_per_64KiB_chunk_1thread` | 2247.6 | 1.02 |  |
| `blake3_keyed_per_chunk_parallel` | 4323.8 | 0.53 |  |
| `blake3_rayon_contiguous` | 4865.8 | 0.47 |  |
| `fastcdc2020_avg16384_1thread` | 1630.1 | 1.41 | mean_chunk=20014 B |
| `fastcdc2020_avg65536_1thread` | 1640.3 | 1.40 | mean_chunk=81073 B |
| `fastcdc2020_avg65536_random_1thread` | 1631.5 | 1.41 | mean_chunk=81344 B |
| `fastcdc2020_avg8192_1thread` | 1600.8 | 1.44 | mean_chunk=9994 B |
| `zstd19_per_chunk_parallel_text` | 3.2 | 723.73 | ratio=5.09x |
| `zstd1_per_chunk_parallel_text` | 313.4 | 7.34 | ratio=3.91x |
| `zstd3_decompress_per_chunk_1thread_text` | 594.2 | 3.87 |  |
| `zstd3_decompress_per_chunk_parallel_text` | 1134.4 | 2.03 |  |
| `zstd3_per_chunk_parallel_text` | 287.8 | 7.99 | ratio=4.08x |
| `zstd3_random_parallel_probe_false` | 1061.8 | 2.17 |  |
| `zstd3_random_parallel_probe_true` | 1391.8 | 1.65 |  |
| `zstd9_per_chunk_parallel_text` | 42.2 | 54.47 | ratio=4.26x |

## 4. Ingestion Reproducibility (N=5 Independent Repetitions)

| Workload | Binary | Mean MB/s | Median MB/s | SD | Min–Max MB/s | Input/Physical | Peak RSS Med (MiB) | Random Read p95 (ms) | Verify / Mismatches |
|---|---|---:|---:|---:|---|---:|---:|---:|---|
| `traj_default` | Phase 1 (`61e7abe`) | 72.8 | 72.6 | 3.0 | 68.4–76.0 | **6.15×** | 155.7 | 0.80 | 0 / 0 |
| `traj_default` | Phase 1.1 (`4844e59`) | 75.0 | 70.2 | 12.6 | 68.4–97.4 | **6.15×** | 156.4 | 0.99 | 0 / 0 |
| `traj_g4m_l9` | Phase 1 (`61e7abe`) | 63.9 | 63.6 | 3.6 | 59.0–67.8 | **24.86×** | 181.7 | 2.01 | 0 / 0 |
| `traj_g4m_l9` | Phase 1.1 (`4844e59`) | 59.6 | 59.7 | 1.4 | 57.2–60.8 | **24.86×** | 178.0 | 2.12 | 0 / 0 |
| `history` | Phase 1 (`61e7abe`) | 92.9 | 93.6 | 2.5 | 89.0–95.7 | **141.20×** | 61.3 | 1.03 | 0 / 0 |
| `history` | Phase 1.1 (`4844e59`) | 93.1 | 92.0 | 4.4 | 89.1–99.4 | **141.20×** | 60.9 | 0.97 | 0 / 0 |
| `swesmith_g4m_l9` | Phase 1 (`61e7abe`) | 60.0 | 59.7 | 1.8 | 58.4–62.0 | **11.90×** | 141.5 | 4.03 | 0 / 0 |
| `swesmith_g4m_l9` | Phase 1.1 (`4844e59`) | 60.9 | 60.5 | 0.9 | 60.3–62.0 | **11.90×** | 144.3 | 3.98 | 0 / 0 |

## 5. Workstream A — Competitive Storage Evaluation

> **Methodology note:** All systems ingested identical real directories on the same host. Functional differences are explicit: Restic and BorgBackup include authenticated encryption (AES-256-CTR+Poly1305 / AES-256-CTR+HMAC); Git packfiles have no chunk-level encryption and require offline `git gc` delta-packing; `tar + zstd --long=27` has **no random access**; NMM provides content-addressed deduplication, keyed BLAKE3 integrity, atomic snapshots, and sub-millisecond random object reads.

### Dataset: `history` (33,649 files, 2063.37 MB)

| System / Config | Physical Size | Input/Physical Ratio | Ingest Throughput (MB/s) | Random Access | Encryption |
|---|---:|---:|---:|---|---|
| `nmm_default` | 14.61 MB | **141.20×** | 96.3 | Yes | No (keyed BLAKE3) |
| `nmm_grouped_4m_l9` | 12.39 MB | **166.53×** | 95.8 | Yes | No (keyed BLAKE3) |
| `git_packed` | 5.98 MB | **345.29×** | 99.8 | Yes (object/pack) | No |
| `restic_auto` | 19.33 MB | **106.75×** | 27.0 | Yes | Yes (AEAD) |
| `borg_zstd3` | 16.75 MB | **123.16×** | 32.4 | Yes | Yes (AEAD) |
| `tar_zstd3_long27` | 31.59 MB | **65.31×** | 419.4 | No (stream) | No |

### Dataset: `trajectories` (13,340 files, 871.67 MB)

| System / Config | Physical Size | Input/Physical Ratio | Ingest Throughput (MB/s) | Random Access | Encryption |
|---|---:|---:|---:|---|---|
| `nmm_default` | 141.63 MB | **6.15×** | 72.9 | Yes | No (keyed BLAKE3) |
| `nmm_grouped_4m_l9` | 35.07 MB | **24.86×** | 63.1 | Yes | No (keyed BLAKE3) |
| `restic_auto` | 136.34 MB | **6.39×** | 57.0 | Yes | Yes (AEAD) |
| `borg_zstd3` | 135.99 MB | **6.41×** | 72.4 | Yes | Yes (AEAD) |
| `borg_zstd9` | 124.92 MB | **6.98×** | 22.6 | Yes | Yes (AEAD) |
| `tar_zstd3_long27` | 35.32 MB | **24.68×** | 43.8 | No (stream) | No |

### Dataset: `source` (17,579 files, 448.58 MB)

| System / Config | Physical Size | Input/Physical Ratio | Ingest Throughput (MB/s) | Random Access | Encryption |
|---|---:|---:|---:|---|---|
| `nmm_default` | 69.46 MB | **6.46×** | 45.7 | Yes | No (keyed BLAKE3) |
| `nmm_grouped_4m_l9` | 51.18 MB | **8.76×** | 33.6 | Yes | No (keyed BLAKE3) |
| `restic_auto` | 72.52 MB | **6.19×** | 47.7 | Yes | Yes (AEAD) |
| `borg_zstd3` | 70.60 MB | **6.35×** | 45.1 | Yes | Yes (AEAD) |
| `tar_zstd3_long27` | 46.52 MB | **9.64×** | 33.8 | No (stream) | No |

## 6. Workstream B — Trajectory Compression Pareto Frontier

### 6.1 Completed Single-File Rollouts (Primary SWE-agent 871.7 MB vs Held-Out SWE-smith 369.8 MB)

| Strategy | SWE-agent Ratio | SWE-agent Size | SWE-smith Ratio (Held-Out) | SWE-smith Size | Random Access |
|---|---:|---:|---:|---:|---|
| `per_file_zstd3` | **6.55×** | 133.18 MB | **6.25×** | 59.18 MB | 1 file |
| `grouped_4m_zstd3` | **21.26×** | 41.00 MB | **9.60×** | 38.54 MB | <=4 MiB frame |
| `grouped_4m_zstd9` | **26.41×** | 33.01 MB | **12.15×** | 30.45 MB | <=4 MiB frame |
| `grouped_4m_zstd9_ldm` | **25.94×** | 33.60 MB | **11.92×** | 31.03 MB | <=4 MiB frame |
| `grouped_16m_zstd9_ldm` | **26.44×** | 32.97 MB | **12.71×** | 29.09 MB | <=16 MiB frame |
| `delta_depth1_sibling_zstd9` | **17.01×** | 51.24 MB | **8.99×** | 41.14 MB | 2 files (base+delta) |
| `event_dedup_grouped_4m_zstd3` | **20.17×** | 43.21 MB | **9.14×** | 40.47 MB | n/a |
| `event_dedup_grouped_4m_zstd9` | **24.08×** | 36.20 MB | **11.39×** | 32.46 MB | n/a |
| `event_dedup_grouped_4m_zstd9_ldm` | **23.62×** | 36.90 MB | **11.19×** | 33.04 MB | n/a |
| `event_dedup_grouped_16m_zstd9_ldm` | **23.62×** | 36.90 MB | **11.83×** | 31.27 MB | n/a |
| `whole_stream_zstd3_ldm` | **25.56×** | 34.10 MB | **10.90×** | 33.93 MB | none |
| `whole_stream_zstd9_ldm` | **30.60×** | 28.48 MB | **13.07×** | 28.30 MB | none |

### 6.2 Incremental Step-by-Step Checkpoints (80 Real SWE-agent Trajectories × 16 Steps = 1,253 Snapshots, 40.4 MB)

| Config | Physical Size | Input/Physical Ratio | Ingest (MB/s) | Random Read p95 (ms) | Verify / Mismatches |
|---|---:|---:|---:|---:|---|
| `per_snapshot_zstd3` (no cross-step dedup) | 7.59 MB | **5.32×** | 243.5 | n/a | 0 / 0 |
| NMM `cdc_64k_zstd3` | 7.22 MB | **5.67×** | 42.6 | 0.69 | 0 / 0 |
| NMM `cdc_grouped_4m_zstd9` | 1.14 MB | **36.06×** | 36.4 | 1.43 | 0 / 0 |

## 7. Workstream C — Extreme Multi-Namespace Retrieval (1.83M Real Fragment Occurrences)

Store contains 4 real namespaces (`source`, `swesmith`, `trajs`, `trajs_extra`): **53,942 real files (2.88 GB)**, **1,833,589 fragment occurrences**, **1,129,792 unique fragments** (zero synthetic duplication). Index build time: **60.2 s**.

### 7.1 Phase 1 Monolithic Index vs Phase 1.1 Per-Namespace Partitioned Index (Warm, 500 Queries/NS)

| Namespace | NS Fragments | Phase 1 Text p50 / p95 (ms) | Phase 1.1 Text p50 / p95 (ms) | Text p95 Speedup | Phase 1 Refs p95 (ms) | Phase 1.1 Refs p95 (ms) | Refs p95 Speedup |
|---|---:|---:|---:|---:|---:|---:|---:|
| `source` | 278,966 | 1.93 / 4.15 | **1.24 / 2.24** | **1.85×** | 3.12 | **1.10** | **2.85×** |
| `swesmith` | 172,930 | 3.23 / 6.33 | **1.52 / 3.45** | **1.84×** | 5.51 | **2.70** | **2.04×** |
| `trajs` | 266,989 | 4.93 / 11.99 | **1.45 / 5.08** | **2.36×** | 11.35 | **4.05** | **2.80×** |
| `extra` | 410,907 | 7.16 / 17.79 | **2.12 / 6.09** | **2.92×** | 16.99 | **5.38** | **3.16×** |

### 7.2 NMM vs SQLite FTS5 (Default & External-Content) vs Standalone Tantivy (Warm, With Text)

| Namespace | Engine | p50 (ms) | p95 (ms) | p99 (ms) | Disk Footprint | Known-Item@k | Speedup vs NMM |
|---|---|---:|---:|---:|---:|---:|---:|
| `source` | **NMM Phase 1.1** | 1.24 | **2.24** | 3.26 | 519.68 MB (all 4 NS) | 0.364 | 1.00× |
| `source` | Standalone Tantivy | 0.27 | 0.64 | 0.85 | 188.14 MB (1 NS) | 0.376 | 3.52× faster (no CAS) |
| `source` | SQLite FTS5 (default) | 19.77 | 104.65 | 184.74 | 496.55 MB (1 NS) | 0.372 | **46.7× slower** |
| `source` | SQLite FTS5 (ext-content) | 48.03 | 212.95 | 344.18 | 464.53 MB (1 NS) | 0.372 | **95.1× slower** |
| `swesmith` | **NMM Phase 1.1** | 1.52 | **3.45** | 4.78 | 519.68 MB (all 4 NS) | 0.320 | 1.00× |
| `swesmith` | Standalone Tantivy | 0.44 | 1.84 | 2.79 | 231.09 MB (1 NS) | 0.412 | 1.87× faster (no CAS) |
| `swesmith` | SQLite FTS5 (default) | 71.51 | 186.74 | 216.13 | 785.53 MB (1 NS) | 0.400 | **54.1× slower** |
| `swesmith` | SQLite FTS5 (ext-content) | 214.37 | 503.13 | 568.61 | 742.38 MB (1 NS) | 0.400 | **145.9× slower** |

### 7.3 Concurrency Sweep (1, 8, 32, 64, 128 Threads on 2 vCPUs)

| Namespace | Threads | QPS | p50 (ms) | p95 (ms) | p99 (ms) | Peak RSS (MiB) |
|---|---:|---:|---:|---:|---:|---:|
| `source` | 1 | 753 | 1.25 | 2.48 | 2.67 | 137.2 |
| `source` | 8 | 1340 | 1.47 | 14.92 | 29.89 | 140.6 |
| `source` | 32 | 1296 | 1.76 | 74.27 | 120.27 | 146.7 |
| `source` | 64 | 1245 | 1.67 | 146.49 | 170.29 | 151.4 |
| `source` | 128 | 1348 | 1.53 | 193.08 | 246.75 | 157.7 |
| `swesmith` | 1 | 557 | 1.56 | 3.71 | 4.90 | 108.3 |
| `swesmith` | 8 | 1099 | 1.90 | 19.26 | 26.08 | 111.5 |
| `swesmith` | 32 | 1102 | 2.05 | 67.73 | 89.00 | 118.4 |
| `swesmith` | 64 | 1081 | 1.86 | 140.78 | 185.43 | 122.7 |
| `swesmith` | 128 | 1080 | 1.79 | 243.68 | 297.61 | 130.3 |
| `trajs` | 1 | 506 | 1.51 | 5.99 | 7.80 | 143.5 |
| `trajs` | 8 | 1021 | 2.04 | 18.05 | 32.19 | 146.0 |
| `trajs` | 32 | 951 | 2.02 | 85.95 | 139.52 | 151.5 |
| `trajs` | 64 | 964 | 1.84 | 145.99 | 230.15 | 156.4 |
| `trajs` | 128 | 945 | 1.88 | 121.62 | 184.42 | 158.6 |
| `extra` | 1 | 395 | 1.92 | 5.98 | 10.02 | 191.1 |
| `extra` | 8 | 757 | 11.10 | 29.95 | 46.09 | 193.8 |
| `extra` | 32 | 704 | 24.07 | 119.13 | 190.51 | 199.3 |
| `extra` | 64 | 732 | 19.48 | 189.28 | 254.07 | 203.8 |
| `extra` | 128 | 713 | 6.83 | 308.68 | 462.39 | 210.8 |

## 8. LongMemEval (All 500 Real Questions, 470 Non-Abstention)

- **Citation Correctness:** **2,914 / 2,914 = 100.00% byte-exact** (0 mismatches)
- **Corpus:** 206,838 fragment occurrences (206,395 unique), mean haystack `124009` tokens

### 8.1 Session Recall & Query Latency

| System | Recall@1 (any) | Recall@3 (any) | Recall@5 (any) | Recall@10 (any) | Recall@5 (all) | p50 (ms) | p95 (ms) |
|---|---:|---:|---:|---:|---:|---:|---:|
| `nmm_fragments_bm25` | 0.843 | 0.930 | 0.953 | 0.972 | 0.817 | 1.74 | 2.05 |
| `baseline_fragment_bm25` | 0.862 | 0.940 | 0.962 | 0.977 | 0.826 | 0.58 | 2.06 |
| `baseline_session_bm25` | 0.874 | 0.943 | 0.962 | 0.977 | 0.836 | 0.66 | 3.21 |

### 8.2 Evidence Coverage Under Token Budgets

| System | 1,024 tokens | 2,048 tokens | 4,096 tokens | 8,192 tokens |
|---|---:|---:|---:|---:|
| `nmm_fragments` | 57.1% (998t) | 71.9% (2022t) | 81.5% (4070t) | 87.4% (8165t) |
| `baseline_fragments` | 55.6% (806t) | 72.2% (1847t) | 82.4% (3885t) | 88.0% (7981t) |
| `baseline_sessions_truncated` | 41.1% (1024t) | 50.5% (2048t) | 70.2% (4096t) | 85.3% (8186t) |


## Phase 1.5

Measured on the Phase 1.4 host; full method and CIs in [PHASE1.5.md](PHASE1.5.md). P-NI: 5
alternating reps, bootstrap 95 % CI (10,000 resamples, seed 15). Ratios are candidate / baseline.

| Measurement | Ratio [95 % CI] | Evidence |
|---|---|---|
| bytes written per acknowledged PUT, P1-C mix on the scale store (R9-3, threshold ≤ 0.2) | 0.789 [0.744, 0.865], FAIL | `bench-results/p1.5/r9/mix.jsonl` |
| bytes written, 6,000 sequential 4 KiB PUTs into an empty store | 0.106 [0.106, 0.107] | `r9/sustained.jsonl` |
| p99 PUT latency, same workload | **2.00 [1.85, 2.12] (regression)** | `r9/sustained.jsonl` |
| p50 PUT latency, same workload | 0.745 [0.68, 0.85] | `r9/sustained.jsonl` |
| churn search p95 (B2 workload, cache 2) | 0.983 [0.953, 1.077] | `b2/summary.jsonl` |
| ingest total wall time (pinned corpora) | 1.054 [0.936, 1.054] | `v6/ingest-pni.jsonl` |
| open-loop capacity (single calibration run) | 1,224.7 / 1,367.6 req/s = 0.90 | `r11/final`, `r11/base` |
