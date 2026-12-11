# NMM — Operational runbook (Phase 1.5)

For operators of `nmm serve` on a local store. Remote (S3/R2) stores have not been validated on
real infrastructure; their procedures are the same but untested (`PHASE1_CLOSURE.md`).

## 1. Start

```
ulimit -n 4096                       # ≥ max-connections + ~321 descriptors
NMM_STORE=/srv/nmm nmm serve --listen 127.0.0.1:7700 \
  --threads 8 --queue-depth 256 --deadline-ms 5000 \
  --max-connections 1024 --io-timeout-ms 30000 --write-timeout-ms 60000 \
  --maintenance-secs 10 --merge-every-commits 32 --merge-max-input-bytes 67108864 \
  --keep-manifests 16 --gc-grace-secs 1800 --gc-max-deletes 1000 --checkpoint-every 256 \
  --min-free-bytes 268435456 --max-store-bytes 0 2>> /var/log/nmm/serve.log
```

All of the above are the defaults. Put the log on a different filesystem from the store if you
can. A log write that fails (for example with ENOSPC) is dropped and does not affect the
server (Phase 1.5 fix), but the messages you need when the store's disk fills would then be lost. At startup the server logs a warning if the open-file
limit is too low for `--max-connections`. One store has one writer: a second `serve` or a
writing CLI command on the same store fails with "another writer holds the store lock".

Stop with SIGTERM or SIGINT. The server stops accepting, finishes in-flight requests, commits
queued writes and exits 0. SIGKILL is safe for durability: every acknowledged write survives
(`FAILURE_MODEL.md` §3). Restart; no repair step is needed.

## 2. What to watch (`GET /metrics`)

| Signal | Meaning | Action |
|---|---|---|
| `nmm_http_rejected_overload_total`, `nmm_http_rejected_deadline_total` rising | more offered load than capacity; clients get 503 + `Retry-After: 1` | expected under overload; add capacity or shed load upstream. Clients must honour `Retry-After` and use a retry budget. |
| `nmm_http_connections_rejected_total`, `nmm_http_connections_shed_total` rising | connection cap reached (shed = closed without a reply) | check for clients that open a connection per request or never close; raise `--max-connections` together with `ulimit -n` |
| `nmm_http_accept_errors_total` rising | descriptor or memory exhaustion at accept | raise `ulimit -n`; the server keeps running and backs off |
| `nmm_http_rejected_storage_total` rising | writes refused with 507 | §4 |
| `nmm_reconcile_pending` = 1 | a publication outcome is undecided; writes fail with 500 `indeterminate` until it is decided | §5 |
| `nmm_reconcile_unknown_total`, `nmm_reconcile_unproven_total` rising | ambiguous outcomes happened (I/O errors around publication) | inspect the backend's health (disk errors in `dmesg`, remote availability) |
| `nmm_maintenance_errors_total` rising | a maintenance step failed; the message is in the server log (`nmm: maintenance: …`) | read the log; merges are skipped when free space is short |
| `nmm_store_obsolete_bytes` growing for longer than `--gc-grace-secs` | reclamation is not keeping up or is blocked by pins | check `nmm_gc_deferred` (non-zero means GC is in 200 ms catch-up runs; raise `--gc-max-deletes` if it stays non-zero) and active pins. Under steady writes, obsolete bytes settle at about (grace + 2 × interval) × write rate (RESOURCE_MODEL.md §6). |
| `nmm_store_segments`, `nmm_store_manifest_bytes` growing without bound | merges are not running | check `nmm_merge_total` and the log |
| `nmm_index_seq` far behind `nmm_store_seq` | the indexer is behind; searches report `stale` | normal right after large ingests |

## 3. Write outcomes seen by clients

| Status | `X-NMM-Outcome` | Meaning | Client action |
|---|---|---|---|
| 200 | — | committed and durable | — |
| 503 | `rejected` | refused before any work: request queue full, queueing deadline, connection cap, shutting down | retry later (honour `Retry-After`) |
| 503 | `aborted` | not committed, never will be | retry later (honour `Retry-After`) |
| 409 | `aborted` | the writer lost its lock or lease | retry later; check for a second writer |
| 500 | `indeterminate` | may or may not be committed (unknown publication outcome, `--write-timeout-ms` exceeded, or the writer dropped the reply) | read the key back (`GET`, check `X-NMM-Version`/ETag) before retrying |
| 507 | `rejected` | refused by the storage budget, nothing done | free space (§4) |
| 507 | `aborted` | the filesystem returned ENOSPC during the commit; nothing published | free space (§4); back off before retrying |
| 413 | `rejected` | body larger than `--max-body` | — |

## 4. Disk pressure

1. `nmm_disk_free_bytes` below `--min-free-bytes`: writes get 507; reads, searches, GC and
   (if at least `--merge-max-input-bytes` is free) merges continue.
2. Reclaim: maintenance GC runs every `--maintenance-secs`. Superseded manifests beyond
   `--keep-manifests` go at once; merged-away and compacted segments go once unreferenced for
   longer than `--gc-grace-secs`. To reclaim now with the server **stopped** (no writer can be
   racing): `nmm gc --grace-secs 0 --keep-manifests 4`. With the server running, a CLI
   `nmm gc` must never use a grace below the 600 s default writer lease plus clock skew: it
   cannot see the server's lease, and an in-flight commit's segments would be deleted. (The
   server's own maintenance GC adapts the lease instead, item 5.)
3. Old versions: `nmm compact --keep-versions N [--prune-deleted]` (server stopped, or it fails
   on the writer lock), then GC.
4. A filesystem that returned ENOSPC inside a commit: the commit is reported 507 `aborted` (or
   500 `indeterminate` if the link happened); nothing partial is visible. No repair step. Once
   the grace period has passed, GC frees the inputs of earlier merges and writes are accepted
   again. Measured on a full 40 MiB filesystem: 0 acknowledged writes lost, 40/40 writes
   accepted after recovery (`bench-results/p1.5/disk/enospc-real.json`).
5. With the server running, a grace shorter than the default makes the server shorten its own
   writer lease to a third of the grace (a grace under 3 s is refused), so short-grace
   configurations are safe but abort transactions that take longer than the lease.

## 5. Indeterminate outcomes and reconciliation

The writer reconciles automatically: before every transaction (`begin`) and in every
maintenance run. A pending publication blocks new writes (500 `indeterminate`) until the store
can read `manifest/<seq>` and decide. On a local store this needs the filesystem to be readable
again. Nothing needs restarting. If the backend stays unreachable, restarting the server also
works: opening the store reads the authoritative state.

## 6. Maintenance by hand

| Command | When |
|---|---|
| `nmm merge [--dry-run]` | many small segments (`nmm stats`), server stopped |
| `nmm checkpoint` | slow opens on large stores |
| `nmm gc [--dry-run] [--max-deletes N]` | reclaim; see §4 for the grace rules |
| `nmm verify [--shallow]` | after hardware trouble; deep verify reads every frame |
| `nmm index --rebuild` | index corruption reported by search or `verify_checkpoints` |

## 7. Upgrades and downgrades

Phase 1.5 binaries read Phase 1.4 stores, and Phase 1.4 binaries read Phase 1.5 stores,
including merged ones (`FORMAT.md` §6). Stop the old server, start the new one on the same
store. Downgrading loses only the in-place reconciliation of R-5.

## 8. Fault injection

`NMM_FAULT` (environment) injects faults at named points for testing. Never set it in
production. It cannot be set over HTTP.
