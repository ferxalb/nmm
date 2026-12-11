# V1 endurance validation: external handoff (Phase 1.5)

> **Phase 1.6 update.** Use the Phase 1.6 final candidate (`87ecf72`, see
> [EXTERNAL_VALIDATION_HANDOFF.md](EXTERNAL_VALIDATION_HANDOFF.md)) instead of the Phase 1.5
> binary named below. V5 now measures 0/280 differences on the candidate, so the
> "known before the run" allowance in §1 no longer applies: every difference after the soak must
> be diagnosed (`bench/p16/v5_diag.py`). V1 remains DEFERRED — EXTERNAL VALIDATION REQUIRED.

Status in Phase 1.5: **DEFERRED — EXTERNAL VALIDATION REQUIRED** (PHASE1.5_PLAN.md amendment
M2). No soak, full or abbreviated, was run or counted in the Phase 1.5 session. This document
is the complete procedure for running V1 on dedicated, controlled infrastructure.

## 1. What V1 must show (frozen in PHASE1.5_PLAN.md before the phase started)

Over at least **24 h** of sustained mixed read/write load with automatic maintenance on:

| Criterion | Threshold | How the harness measures it |
|---|---|---|
| Acknowledged-write loss | 0 | sha256 of every PUT answered 200, read back after a restart |
| Obsolete storage | bounded (R9-2): obsolete bytes in the last third of the run ≤ 1.25 × the middle third's mean + 8 MiB | `nmm_store_obsolete_bytes` sampled every 30 s |
| Memory | RSS growth from the 10–20 % window to the last 10 % ≤ 64 MiB | `VmRSS` from `/proc/<pid>/status` every 30 s |
| Unexplained responses | 0 | search status ∉ {200, 503}, write status ∉ {200, 503, 507}, or a failed write without `X-NMM-Outcome` |
| Integrity | `nmm verify` (deep) clean after the run | exit code |
| Retrieval | 0 unexplained retrieval differences | after the soak, with the same binary, `bench/p15/v5_concurrent.py` (it builds its own store, runs concurrent load with maintenance, and compares hit lists with a fresh index rebuild). The soak harness itself does not compare hit lists. |

A run shorter than 24 h reports `NOT-A-V1-RESULT` and is not V1 evidence.

**Known before the run (PHASE1.5.md §4, V5; risk R-20):** on the final candidate,
`v5_concurrent.py` already reports hit-list differences between the served index and a fresh
rebuild (71 of 280 queries in Phase 1.5), and the baseline binary's own fresh builds of identical
input differ too. A V5 difference after the soak is therefore explained only if it is of the
same kind (a reordering below the top hits with every acknowledged token still found). Record
the count and the examples; do not count them as a V1 PASS of the retrieval criterion without
that comparison.

## 2. Inputs

- **Binary:** the frozen Phase 1.5 candidate (commit and sha256 in PHASE1.5.md §0). Build with
  `cargo build --release` using rustc 1.99.0 (`rust-toolchain.toml`) and check the hash.
- **Store:** the scale store (8 pinned corpora, 5.53 M fragments). Fetch the corpora with
  `bench/fetch-datasets.sh` and check them with `bench-results/p1.5/datasets-verify.txt`. Build
  the store as recorded in `bench-results/p1.5/scale/build-cand.jsonl` (`nmm put --no-index`
  per corpus, then `nmm index`). Serve a copy, never the original.
- **Host:** at least the Phase 1.5 host (4 vCPU, 15 GiB RAM, local ext4 SSD), with at least
  3× the store's size free on the store filesystem. Put the server log on a different
  filesystem. No other load on the host.

## 3. Configuration

Server: the defaults (`RUNBOOK.md` §1). Maintenance runs every 10 s, merges after 32 commits,
GC grace is 1,800 s, at most 1,000 GC deletions per run, the free-space reserve is 256 MiB, and
there are 1,024 connections. Open-file limit: `ulimit -n 4096`.

Load (soak.py defaults):
- 40 PUT/s of 4 KiB (2 writer threads, open loop, unique keys);
- 200 searches/s, refs-only, k = 10, over `source,trajs,swezero` and the soak namespace
  (4 threads).

At 40 PUT/s the store grows about 14 GiB per day before compression, so size the disk for it.

Resource limits for the server process: none beyond the server's own bounds (RESOURCE_MODEL.md
§6). If a cgroup is used, record its memory limit and report the cgroup peak next to VmHWM.

## 4. Running it

```
cp -a /path/to/scale-store /srv/soak-store
ulimit -n 4096
python3 -I bench/p15/soak.py ./target/release/nmm /srv/soak-store 86400 \
    --write-rate 40 --search-rate 200 --size 4096 --out soak-v1.json
python3 -I bench/p15/v5_concurrent.py ./target/release/nmm /srv/v5-after-soak 600 4 4 > v5-after-soak.json
```

The harness writes `soak-v1.json.partial` every 30 s, so a crashed run still leaves its
samples. Keep `soak-v1.json`, the `.partial` file, the server log (`<store>.serve.log`), the
binary's sha256 and `uname -a`, and add them to `bench-results/` with a HISTORY_TRACKER entry.

## 5. Interpreting it

- `status: PASS` requires every criterion in §1 over at least 24 h.
- Any acknowledged-write loss or verify error is a correctness FAIL. Stop and keep the store.
- An RSS or obsolete-bytes trend is a resource FAIL. Attach the samples.
- Until a PASS is recorded, Phase 1's production-readiness verdict stays NO-GO
  (PHASE1_CLOSURE.md).
