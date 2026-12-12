# NMM — Phase 1.6 plan: deterministic core and bounded maintenance

Frozen **before any production code change and before any measurement of a Phase 1.6 binary**
(session 8, 2026-12-11). Amendments are appended as M1, M2, … with the reason and the time,
always before the run they govern. A threshold is never changed after its result is seen.
Outcome: [PHASE1.6.md](PHASE1.6.md). Machine-readable verdicts:
`bench-results/p1.6/acceptance.json`.

## 0. Starting point and provenance

| item | value |
|---|---|
| branch | `claude/great-johnson-h7499s` |
| starting tree | `7652be7` = `origin/main` (Phase 1.5 squash-merged as PR #6) |
| frozen Phase 1.5 candidate | `90e446c` (not reachable after the squash). **Verified equal**: `cargo build --release` of `7652be7` in `/home/user/nmm` reproduces `nmm-final` bit for bit, sha256 `32671442c6a120299b019d981099e02350651453f6eceea445fa1a5e166e7632`. |
| Phase 1.5 closure evidence (`c111cac`) | not reachable after the squash; its content is the `7652be7` tree (`docs/`, `bench-results/p1.5/`), which this phase does not modify except to append. |
| historical baseline | `e8eeafa` (Phase 1.4). The recorded binary `409d14e9…0c25` was **not reproduced**: building `e8eeafa` here gives `f5ef4b1f…45ae` (in `/home/user/nmm-base`) and `fff3ff2e…9717` (in `/home/user/nmm`). The profile embeds debuginfo and source paths, and the Phase 1.5 build path is not recorded. Baseline in every Phase 1.6 comparison: **`nmm-base16`** = `f5ef4b1fab91b15d2c56f1b68b46342a139b7db4509a3708d36aebac030245ae`, built from `e8eeafa` at `/home/user/nmm-base`. Every comparison re-measures it in the same alternating campaign; no Phase 1.5 baseline number is reused as a denominator. |
| Phase 1.5 binary | **`nmm-final`** (`32671442…`) is the reference for "no regression versus Phase 1.5". |
| corpora | refetched from the pinned URLs; 8/8 `manifest_sha256` equal the Phase 1.5 record (`bench-results/p1.6/datasets-verify.txt`) |
| host | 4 vCPU, 15 GiB, Linux 6.18, ext4 on a virtual disk, rustc 1.99.0. No S3/R2 credentials, no Windows or macOS host, no physical power cuts, no PMU. |

## 1. What is believed and what is not

Phase 1.5 left three failed gates (R9-3, R11-3/V4, V5) with partly established causes. These
are **not** taken as facts here:

| Phase 1.5 statement | Status entering 1.6 |
|---|---|
| "Most of the rest [of R9-3's bytes] is the per-commit index update" | **[modelled]**, never measured per file. Competing explanation found by reading the code: the catalog checkpoint (`Store::checkpoint`) concatenates every segment footer and is written every 256 commits in `serve`; on the scale store it is catalog-sized. |
| "The inline merges cause periodic latency spikes" | **[measured] correlation** (12 merges ↔ 7 slow seconds), never timed per phase. Competing explanation found by reading the code: after a merge publishes, `refresh()` sees a non-prefix segment list and performs a **full catalog reload**; the newest catalog checkpoint is unusable after any later merge (`load_checkpoint` requires an exact prefix, risk R-21), so the reload re-reads every footer. |
| "The index's output depends on how it was built" (V5) | Mechanism not isolated. Reading Tantivy 0.27: `TopDocs` breaks score ties by ascending `DocAddress` (`top_score_collector.rs:503`), and its pruning threshold drops documents whose score is **at or below** the threshold (`weight.rs:57`), so which equal-score documents survive a limit depends on segment layout. Separately, a multi-term BM25 score is a float sum whose order may follow the scorers' positions, so a 3+ term score could differ in the last ULP across layouts (2-term sums cannot, addition being commutative). Neither is established for V5's 71 differences. |

## 2. Hypotheses (written before measuring)

- **HA1 (write attribution).** In the M1 mix on `nmm-final`, the bytes written per acknowledged PUT
  split into store segments, manifests, catalog checkpoints, merge outputs, index side log, side
  checkpoints, index `meta.json`, Tantivy segment files (by component) and Tantivy merges. Prediction:
  catalog checkpoints **plus** Tantivy (commit + merge) account for ≥ 60 % of attributed bytes, and
  manifests for ≤ 15 %. Which of the two dominates is the open question; no prediction is made.
- **HB1 (merge stall).** On the scale store, the time the writer thread spends in one commit-count
  merge is dominated (≥ 50 %) by the post-publication catalog reload, not by reading inputs and
  writing the output.
- **HB2 (split phase).** Preparing a merge on another thread and publishing it on the writer thread
  with an in-memory catalog installation (no reload) reduces the writer-thread pause per merge by
  ≥ 10× and removes the per-merge latency spikes that fail R11-3's recovery criterion.
- **HC1 (index commits).** Index write bytes are proportional to the number of Tantivy commits
  (fixed per-commit file cost, plus merges of the resulting small segments), so bounded batching of
  index commits cuts them roughly in proportion, at a bounded freshness cost.
- **HD1 (ties).** Every V5 hit-list difference is an equal-score tie resolved differently: the
  live and rebuilt hit lists hold the same per-fragment scores (identical f32 bits) and differ
  only in which equal-score fragments are listed or in their order.
- **HD2 (score drift).** For queries of 3 or more distinct terms, the same fragment can receive
  scores differing in the last bits between two segment layouts of the same documents.

## 3. Workstreams and design constraints

### A — causal instrumentation (before any behaviour change)

1. Write-byte counters by category in the store (segments by origin: commit, merge, compaction;
   manifests; catalog checkpoints; pins; GC boundary) and in the index (side log, side checkpoints,
   `meta.json`, Tantivy files by extension and by whether a Tantivy merge thread wrote them),
   exposed in `/metrics` as `nmm_io_write_bytes_total{cat=…}`, file counts and fsyncs. Counters are
   logical bytes passed to `write`; `/proc/<pid>/io` `write_bytes` stays the gate statistic and the
   unattributed remainder is reported.
2. Merge phase timers: planning, input read + output write (preparation), upload, publication,
   refresh/catalog installation, and the time queued writes waited behind maintenance on the
   writer thread. Refresh split into manifest load, checkpoint load, footer reads, state build and
   installation.
3. V5 diagnostics: full hit lists (no rounding, f32 bits of every score, fragment hash, key,
   version, offset, partition document counts and BM25 statistics) from the live index and the
   rebuilt one, classified as TIE, SCORE, POPULATION, VISIBILITY or TRUNCATION.

Instrumentation adds counters only; it must not change any output, ordering or durability step.

### B — split-phase maintenance

- An immutable **merge plan** names its base manifest seq and, per group, the exact input
  `SegRef`s. Preparation (read inputs, write output, upload) runs on the maintenance thread,
  bounded by `max_input_bytes`, with a disk reservation (output bytes) that write admission
  honours.
- **Publication** stays on the writer thread, the single publication authority, through
  `Store::publish` (R-5 reconciliation unchanged). At publication the plan is validated against
  the *current* manifest: every group's inputs must still appear contiguously and unchanged.
  If so, the groups are replaced in the current segment list (rebase across appended commits);
  if not, the plan is stale and its outputs are left for GC.
- **Rebase proof obligation:** state and prove, in ARCHITECTURE.md, that replacing a contiguous run
  `R` by its merged output in `P ++ R ++ S` yields the same catalog for every `P` and `S`, so
  appended commits do not invalidate a plan. Rebase is enabled only with that argument written and
  tested (model test with merges prepared concurrently with commits).
- **Input lifetime:** inputs are referenced by the base manifest; GC keeps every manifest current
  within the grace period; preparation and publication must finish within the writer lease
  (< grace / 3), or publication refuses. Same argument as commits (S-G1 1.5).
- **Catalog installation** without a full reload: remap chunk locations of the replaced run.
  Timed separately (A.2) and moved off the writer thread only if it measures > 10 ms on the scale
  store.
- **Scheduler:** merge preparation is triggered by debt (the planner finds work) and by the
  commit count, runs on the maintenance thread, never blocks a group commit; a prepared merge is
  published after at most one group commit (bounded wait, no starvation). Debt metrics:
  eligible merge bytes, GC deferred items, index lag.
- **Planner bound:** remove the exception that lets the first group exceed `max_input_bytes`.
  New rule: no group's input exceeds `min(max_input_bytes, segment_target)`; options with
  `max_input_bytes < 2 × small_bytes` are refused, so a pair of small segments always fits and
  progress stays guaranteed. Unit test asserts the bound for every plan.

### C — write amplification (each arm measured alone, then combined)

| Arm | Change | Preserved |
|---|---|---|
| C1 | persistent, memory-budgeted Tantivy writer per partition (no per-update writer creation; no `wait_merging_threads` on the update path) | side log fsynced before the Tantivy commit; payload `{seq, log_len}`; I-L2 discard on failure; writer budget |
| C2 | bounded index commit batching: the indexer commits when the oldest unindexed commit is ≥ W old (W ≤ 1 s) or ≥ N versions are pending | freshness bound reported (gate G-FRESH) |
| C3 | Tantivy merge-policy tuning (LogMergePolicy parameters) | search latency P-NI (B2) |
| C4 | redundant work: no index `meta.json` write when no partition changed; catalog checkpoints by cost (written when uncovered footer bytes exceed a fraction of the checkpoint) and usable after merges (longest valid prefix) | checkpoint validation (I-IX3 analogue for the catalog), fsyncs unchanged for every write that is kept |

Never: remove an fsync, defer unbounded work past the end of a benchmark, or change on-disk formats.
An arm is accepted only if its end-to-end effect on the M1 statistic is measured.

### D — deterministic retrieval

- **Canonical reference collector** (exhaustive, no pruning): all matching documents of a
  partition with their scores; order = score descending, then the fragment's 128-bit BLAKE3 hash
  ascending (the stable logical identity of a fragment within a namespace); multi-namespace:
  score, namespace, fragment hash.
- **Optimized collector:** Block-Max WAND kept, with the pruning threshold set to the largest
  float strictly below the current k-th score, so documents *equal* to the boundary score are never
  pruned; ties ordered by fragment hash. Validated against the reference collector (property test
  over random corpora, layouts, thread counts and namespace orders).
- Custom BM25 statistics only if diagnostics show SCORE differences caused by statistics.
- If HD2 holds, scores are made layout-independent (canonical summation order) only if the V5 or
  LongMemEval diagnostics show it changes a hit list.
- **Compatibility contract:** no index schema or on-disk format change is planned (fragment
  hashes are already in the side table). The ranking change is a semantic change of tie order:
  documented in INVARIANTS (I-R1) and FORMAT §5 with the rule that results are equal across builds.

## 4. Gates

Status values as in Phase 1.5: PASS, FAIL, BLOCKED, NOT-RUN, PARTIAL, DEFERRED. A FAIL is never
reclassified.

### 4.1 Historical gates (immutable; criteria copied from PHASE1.5_PLAN.md)

| ID | Criterion (unchanged) | Measurement |
|---|---|---|
| R9-3 | Physical write bytes per acknowledged PUT, M1 primary workload: candidate/baseline **ratio of means ≤ 0.20**, upper 95 % bootstrap bound reported | `bench/p15/r9_mix.sh nmm-base16 CAND scale-base …` 5 ABBA reps, 300 s, 600 req/s, P1-C mix, seeds 500 + rep; `pni.py … write_bytes_per_put --stat mean` |
| R11-3 / V4 | accounting of every offered request; at 200 %: 503s observed, goodput ≥ 0.9 × capacity, queueing ≤ deadline; recovery: every second from the 10th of the 50 % phase has p99 ≤ 2 × the phase's steady p99 and no 503 | `bench/p15/overload_runs.sh` + `r11_verdict.py`, capacity measured per binary, on a copy of a scale store built by that binary |
| V5 | no error other than 503; hit lists after quiescence equal a fresh rebuild (key, version, ref, offset, len, score rounded to 4 places) | `bench/p15/v5_concurrent.py CAND … 120 4 4` unchanged |
| V6 | historical clauses reported unchanged (§4.3) | as Phase 1.5 |

**Validity condition for R9-3 (not a threshold change).** The brief forbids deferring unbounded
work beyond the end of a benchmark. The candidate's R9-3 result counts only if, in the same runs,
the bytes written during a post-load drain (until index lag is 0, GC deferred is 0 and the merge
planner finds no work, capped at 120 s) **plus** the load-phase bytes, per acknowledged PUT, also
satisfy ratio ≤ 0.20 against the baseline's same quantity. If the primary passes and this fails,
R9-3 is reported FAIL with the reason.

### 4.2 Proposed additional gates (preregistered now)

| ID | Criterion | Measurement |
|---|---|---|
| G-WP99 | Write p99 non-inferiority versus the Phase 1.4 baseline: sequential 4 KiB PUT p99, ratio of medians over reps, **upper 95 % CI ≤ 1.10** | `bench/p15/r9_reps.sh nmm-base16 CAND … 5 6000 4096 12` (the Phase 1.5 secondary workload, which measured ×2.00), `pni.py … lat_p99_ms --stat median --margin-upper 1.10` |
| G-FRESH | Bounded indexing freshness under the M1 mix: for every store seq, the time from its first observation (`nmm_store_seq` ≥ s) to `nmm_index_seq` ≥ s, sampled every 100 ms: **p99 ≤ 3.0 s and max ≤ 10 s** over all 5 candidate reps | metrics poller added to the R9-3 runs (observation only) |
| G-MAINT | Sustained maintenance progress: in every R9-3 candidate run, (a) during load, no interval longer than 60 s in which the planner reports eligible work and no merge publishes; (b) after the drain (≤ 120 s), index lag 0, GC deferred 0, and live segments ≤ the planner's bound | debt metrics, same poller |

### 4.3 V6

The historical criterion is reported **unchanged**: hit lists identical to the baseline binary
(sha256 of hit lists), citations byte-exact, compression ratio and stored bytes identical,
ingest time P-NI. A change of tie order (Workstream D) is expected to make the hit-list clause
differ from the baseline on tied documents; that is reported as it falls.

**Proposed V6′ (for owner approval; evaluated and reported separately, never substituted for V6):**
(i) *canonical logical identity*: the candidate's hit lists on every pinned workload equal those
of the canonical reference collector on the same index, and equal across two independent fresh
builds; versus the baseline binary on the same store, every difference is a reordering among
equal scores (same score multiset); (ii) *storage budget*: stored bytes within ±0.1 % of the
baseline (Phase 1.5 measured run-to-run variation of 2.2 KB in 794 MB) plus documented
per-manifest additions.

### 4.4 Preserved gates (must still pass on the final candidate)

R5-1..3, R9-1, R9-2, R9-4/V3, R11-1, R11-2, R11-4, R12-1, R12-2, C-REG, V2. Rerun on the frozen
final candidate: 10,000-seed store model, targeted SIGKILL campaign (`sigkill_points.py`),
disk-pressure suite (`disk_pressure.py`, 9 runs), overload tests (`overload.rs`), V5, V6,
LongMemEval (recall equal to Phase 1.5, citations byte-exact), pinned retrieval and ingest
regressions (`bench/p14/churn_reps.sh` B2, `ingest_reps.sh`).

V1 stays **DEFERRED — EXTERNAL VALIDATION REQUIRED**. No 24 h run and no shortened substitute.

## 5. Experiment protocol and stopping rules

1. **Diagnostics first, short.** Attribution: one 120 s M1-mix run per binary (`nmm-base16`,
   `nmm-final`, then each arm). Merge timing: the same runs. V5 diagnostics: one V5 run.
2. **Arm screening.** An arm proceeds only if one diagnostic run shows ≥ 10 % fewer write bytes
   per PUT than the arm before it (or, for B, ≥ 10× shorter writer pauses) with no new error.
   Otherwise it is recorded as rejected with its number.
3. **Final candidate.** One commit is frozen; its binary hash is recorded; then the 5-rep ABBA
   measurements (R9-3, G-WP99, B2, ingest), R11-3, V5, LongMemEval, then the correctness
   campaigns. CPU-heavy correctness campaigns never run concurrently with a performance run.
4. **No chasing.** Each acceptance measurement runs once on the frozen candidate. If a gate
   fails, it is reported FAIL; a new candidate is frozen only to fix a correctness defect found
   by the campaign, and then every gate affected is rerun on it.
5. **Out of scope:** product features, distributed architecture, storage-engine replacement,
   native kernels, format changes without a tested migration, the 24 h endurance run.

## 6. Verdicts

As Phase 1.5 §3: local core stability is GO only if every P0 gate and V2–V6 pass (V6 as
historically written). Remote durability, portability and production readiness are reported
separately; production readiness is NO-GO while any external validation is outstanding.

## Amendments

All amendments below were written before the first measurement of the arm they change. None
changes a gate, a threshold or the verdict rule.

- **A1 (C4, implementation, 2026-12-11).** The checkpoint trigger is "≥ `checkpoint_every`
  manifest segments not covered by the newest checkpoint's longest valid prefix" instead of
  "uncovered footer bytes exceed a fraction of the checkpoint". Reason: the quantity a
  checkpoint bounds is the number of footer reads on reopen, which the Phase 1.5 rule bounded
  at `checkpoint_every` (one segment per commit, no merges); the segment count keeps exactly that
  bound and needs no footer-size bookkeeping. `NMM_CKPT_POLICY=commits` restores the old rule as
  the arm's control. The meta.json part of C4 is folded into C2 (fewer updates, fewer metas).
- **A2 (C2, implementation).** Time window only (W = 1000 ms, `NMM_INDEX_BATCH_MS`, capped at
  1 s); the "≥ N versions pending" trigger is not implemented because the per-update input is
  already bounded by the indexer's 128 MiB batch loop.
- **A3 (C1, before its screen).** Syscall attribution (`bench/p16/strace_attrib.py`,
  `diag/strace-c2.json`) shows the remaining bytes are dominated by file churn, not payload:
  Tantivy writes one segment (~7 files) per indexing thread that receives documents, and the
  update path uses 8 threads for every update. C1 is screened as *update-sized writers*: one
  indexing thread (and one arena reservation) for updates under 8 MiB of input, `threads`
  otherwise. Writer persistence across updates is not screened: it changes neither the number
  of commits nor the number of segments per commit, so it cannot move write bytes; it would only
  change writer creation cost (not on the critical path since B/C2).
