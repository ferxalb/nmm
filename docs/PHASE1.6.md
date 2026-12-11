# NMM Phase 1.6 — Deterministic Core & Bounded Maintenance

Plan, hypotheses, gates and amendments: [PHASE1.6_PLAN.md](PHASE1.6_PLAN.md) (frozen at
`e913de2` before any code change; amendments A1–A3 written before the arm each one changes).
Architecture: [ARCHITECTURE.md §16](ARCHITECTURE.md). Invariants: I-R1 (amended), S-M3, S-M4,
S-K1, S-C2 (amended) in [INVARIANTS.md](INVARIANTS.md). Machine-readable verdicts:
`bench-results/p1.6/acceptance.json`.

## 0. Provenance

| Item | Value |
|---|---|
| Phase 1.5 frozen candidate `90e446c` | not reachable after the Phase 1.5 squash; `7652be7` built at `/home/user/nmm` reproduces `nmm-final` `32671442…7632` bit for bit, so its tree is the frozen candidate |
| Phase 1.5 closure evidence `c111cac` | unreachable; its content is the `7652be7` tree (`bench-results/p1.5/`) |
| Baseline | Phase 1.4 `e8eeafa` built at `/home/user/nmm-base`: **`nmm-base16` = `f5ef4b1f…45ae`**. The Phase 1.5 baseline hash `409d14e9…` did not reproduce (release builds embed paths); the baseline is re-measured in every paired campaign |
| Datasets | 8/8 `manifest_sha256` equal to Phase 1.5 (`bench-results/p1.6/datasets-verify.txt`) |
| Measured candidate | `dea6414`, `nmm-cand` sha256 `dd36aa8b66bb3d30d6581a167083e34a2b2c9547f0668674588bee178bb99c6e`: every performance gate, R11-3, V5, V6, LongMemEval, the 10,000-seed model and SIGKILL ran on this binary |
| **Final candidate** | **`87ecf72`**, `nmm-cand2` sha256 **`ac1ace251ac32753126f043ef0b3858a6870837b6f3d1e9d37dadc8a906012ac`** (built at `/home/user/nmm`, `cargo build --release`, toolchain 1.99.0). It differs from `dea6414` only in `serve::run`: when `min(segment target, --merge-max-input-bytes)` < 2 × `small_bytes` (8 MiB), `small_bytes` is lowered to bound/2 instead of refusing to start. With default options (merge budget 1 GiB) that branch is not taken, so the measured gates carry over. The defect was found by the disk-pressure campaign, whose harness uses a 2 MiB budget. The gates that reach the change were rerun on `87ecf72` (protocol §5.4): disk pressure, overload tests, workspace tests and R9-2 |

## 1. Diagnostics (Workstream A), measured

All diagnostics: one 120 s run of the M1 primary workload (`bench/p16/mix_run.py`: the
`r9_mix.sh` window, P1-C mix, 600 req/s, 2 % PUTs, seed 500) on a fresh copy of `scale-base`.
Single runs; they select arms, they do not decide gates. Files in `bench-results/p1.6/diag/`.

### 1.1 Where the write bytes go (a1, Phase 1.5 behaviour plus counters)

`nmm-inst` (= Phase 1.5 + counters): 161,250 write_bytes per PUT (baseline 133,091). Attributed
104,073 B/PUT:

| category | B/PUT | share of attributed |
|---|---:|---:|
| catalog checkpoints (4 × ≈30 MB, every 256 commits) | 80,495 | 77.3 % |
| Tantivy commits (mostly `meta.json`/`.managed.json`) | 8,378 | 8.1 % |
| Tantivy merges | 7,289 | 7.0 % |
| manifests | 7,279 | 7.0 % |
| segments, index meta, side log, merges | 632 | 0.6 % |

The unattributed ≈57 KB/PUT is page-granular accounting of small files plus the filesystem
metadata blocks their creation, rename and deletion dirty (§1.4). **HA1 supported**
(checkpoints + Tantivy ≥ 60 %, manifests ≤ 15 %). The Phase 1.5 belief that index work
dominates is **refuted**.

### 1.2 Why the writer paused (a1)

Writer maintenance: 11.81 s over 47 runs, max 313 ms. Of that, `merge_install` 11.69 s
(full catalog rebuild `refresh_build` 10.0 s, checkpoint load 1.22 s, footer reads 0.47 s);
merge preparation 0.067 s; publication 0.032 s. PUT p99 300.6 ms, write-queue wait max 312 ms.
**HB1 confirmed** (post-publication reload 85 % ≥ 50 %).

### 1.3 V5 cause (d1, Phase 1.5 binary `nmm-final`)

`bench/p16/v5_diag.py` (the V5 load verbatim, then two independent fresh rebuilds, full
responses with unrounded scores, fragment ids and per-partition BM25 statistics):
73/280 lists differ; **every** difference is a tie at an identical f32 score (live vs rebuild 70,
rebuild vs rebuild 71). Zero population, statistics, visibility, score or truncation
differences. **HD1 supported.** HD2 (ULP drift across layouts) was not observed in V5, but the
determinism test found a 1-ULP difference between Block-Max WAND and the exhaustive scorer on a
3-term query; the collector therefore rescores (ARCHITECTURE §16.7). Custom BM25 statistics were
not written: the defaults do not cause the mismatch.

Canonical collector, same diagnostic (d2): **0/280** live vs rebuild and rebuild vs rebuild.

### 1.4 Syscall attribution (after C4 and C2)

`bench/p16/strace_attrib.py` (60 s, 711 PUTs, `diag/strace-c2.json`): syscall payload ≈10 KB/PUT,
touched file pages ≈29 KB/PUT, `write_bytes` ≈48 KB/PUT. The remainder follows the number of
files created and removed per commit (staging → rename, manifest tmp → link → unlink, Tantivy
segment files, GC unlinks), not the bytes. This motivated amendment A3 (C1).

## 2. Arms (Workstreams B and C), screened

| arm | change | write B/PUT | writer pause max | PUT p99 | freshness p99 | decision |
|---|---|---:|---:|---:|---:|---|
| a1 base | `nmm-base16` | 133,091 | — | 13.8 ms | — | reference |
| a1 inst | Phase 1.5 + counters | 161,250 | 313 ms | 300.6 ms | 0.30 s | reference |
| B | split-phase merge, slot-table install | 171,936 | **3.7 ms** | 11.5 ms | 0.30 s | **accepted** (84× shorter pauses; HB2 confirmed) |
| C4 | checkpoint by uncovered segments | 79,696 / 91,791 (2 runs) | 2.7 ms | 251 / 16.6 ms | 0.30 s | **accepted** (−47 to −54 %) |
| C2 | 1 s index batching | 47,813 | 3.9 ms | 9.4 ms | 1.10 s | **accepted** (−40 %) |
| C1 | update-sized index writers | 30,598 | 4.6 ms | 8.1 ms | 1.10 s | **accepted** (−36 %) |
| C3 | Tantivy merge-policy tuning | not screened | | | | **rejected a priori**: all Tantivy merge output is ≈0.7 KB/PUT after C1, below the 10 % screening threshold |

The C4 run-1 PUT tail (p99 251 ms, max 685 ms) coincided with a host-wide stall (load generator
send lag 368 ms, search p99.9 347 ms, one 274 ms commit fsync) while the writer's maintenance
maximum was 2.7 ms; run 2 shows p99 16.6 ms. Single runs on this host have that much tail noise,
which is why the gates use paired repetitions.

## 3. Acceptance

SEC3

## 4. Negative results and rejected approaches

- **Phase 1.5 belief "index commits dominate write amplification"** — refuted by a1 (catalog
  checkpoints 77 %).
- **C3 merge-policy tuning** — rejected without a screen (bound above).
- **Persistent index writers (preregistered C1)** — not screened (A3): writer persistence
  changes neither the number of commits nor segments per commit, so it cannot move write bytes.
- **Rebuilding the catalog after a merge off the writer thread** (an alternative to the slot
  table) — not pursued: the slot table removes the rebuild instead of moving it, and keeps
  S-C1's single install point.
- **Counting merge reservations against `--max-store-bytes`** — tried during B and reverted:
  it turned every in-flight merge into transient 507s near the budget
  (`writes_refused_for_space_are_accepted_again_once_maintenance_reclaims_it` failed 2/3).
  Reservations protect physical free space only.

## 5. Changes to tests

- `overload.rs::an_unwritable_log_does_not_stop_the_writer` now forces the merge error with
  `NMM_FAULT=store.merge.before_upload@n=err`. The Phase 1.5 version used an input limit no
  filesystem could satisfy; the planner-sized reservation no longer refuses it. The test also
  waits for the maintenance thread's error and checks a PUT afterwards.
- `model.rs` merge options are drawn from valid options only (invalid ones are refused by
  `plan_merge`, covered by unit tests), and a split-phase case was added.

## 6. Reproduction

```
cargo build --release                                     # candidate (dea6414)
bench/p16/r9_abba.sh BASE CAND /home/user/stores/scale-base WORK bench-results/p1.6/accept/r9-3.jsonl 5 300
python3 bench/p15/pni.py bench-results/p1.6/accept/r9-3.jsonl write_bytes_per_put --stat mean
bench/p16/campaign.sh BASE CAND WORK [build gwp99 b2 v6 r11 ingest v5 lme model sigkill disk overload]
python3 bench/p16/mix_run.py --bin BIN --src STORE --work W --label L --rep 0 --dur 120   # diagnostics
python3 bench/p16/v5_diag.py BIN WORK 120 4 4                                           # V5 diagnosis
cargo test --workspace --release
```
