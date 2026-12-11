# NMM — Persistent-format contract (Phase 1.5)

This is the contract for every byte NMM keeps on a backend. It says which objects exist, which
are immutable, how each is versioned, what a binary does with a format it does not know, and
which combinations of binaries and stores are tested. `ARCHITECTURE.md` §2 has the layouts;
this document has the rules.

**Rule (INVARIANTS.md P-5): no undocumented persistent-format change.** A change to any object
below needs, in the same change: an entry in §5, a tested migration or a proof that none is
needed, the downgrade limits, and a cross-version test (`bench/p15/compat.py` or a successor).

## 1. Objects

| Key | Written by | Mutability | Version marker | Unknown version |
|---|---|---|---|---|
| `NMM-CONFIG.json` | `init`, `policy` | Replaced (tmp + rename) | `format` = 1, `features` list | Refuse to open if `format` differs or a listed feature is unknown |
| `seg/<id>.nseg` | commit, compaction, merge | **Immutable**; `id` is unique per write | header magic `NMMSEG\0\x01`, trailer magic `NMMSEGFT` | Corrupt (refused, never guessed) |
| records inside a segment | commit, compaction, merge | Immutable | tag byte 1–5 | Corrupt |
| `manifest/<seq:020>.json` | commit, compaction, merge | **Immutable**; created only with create-if-absent | `format` = 1 | Corrupt; readers fall back to the newest valid manifest with a warning |
| `ckpt/<seq:020>.nck` | `checkpoint`, maintenance | Immutable (create-if-absent) | magic `NMMCKPT1` | Ignored with a warning (derived; segment footers are scanned instead) |
| `gc/boundary-<seq>` | GC | Create-only | name only | n/a |
| `pin/<id>.json` | `pin_snapshot` | Created, deleted on expiry | JSON fields | Ignored if unparseable |
| index directory (`index/`) | indexer | Derived; rebuildable from the store | side checkpoint magic `NMMSIDE\x01`, `CKPT_VERSION` = 1; Tantivy meta | Rebuilt (`nmm index --rebuild`) |

A **published generation** is a manifest plus every object it references. Published
generations are never modified (INVARIANTS.md P-4): segments and manifests are immutable, and a
new generation is a new manifest. GC only deletes objects that no retained generation
references (§4).

## 2. Manifest fields

`format`, `seq`, `ts_ms`, `writer`, `segments[] {id, bytes, chunks, seq}`, then a second line
with the BLAKE3 of the first.

- **`op` (Phase 1.5, additive, optional).** The identity of the operation that published the
  manifest: `<writer_id>/<counter>/<random64>`. Omitted when empty. A writer whose
  create-if-absent of `manifest/<seq>` had an ambiguous result re-reads the key and compares
  `op` to decide whether its own operation won (R-5, `FAILURE_MODEL.md` §4).
  - *Why the format number stays 1:* the field is optional on read (`#[serde(default)]`), and the
    manifest decoder of every earlier binary ignores unknown fields (the struct has no
    `deny_unknown_fields`). Tested by
    `manifest::tests::manifest_with_op_decodes_under_the_phase_1_4_schema` and by the
    downgrade run of `bench/p15/compat.py`.
  - *Downgrade limit:* an earlier binary ignores `op`. If it then hits an ambiguous commit, it
    reconciles the Phase 1.4 way (it reports an error and must reopen).
- `segments[].seq` of a **merged segment** (Phase 1.5) is the highest `seq` of its inputs. Every
  record in a merged segment carries its own commit sequence (`orig_seq`, record tags 4 and 5,
  in use since Phase 1.2 compaction), so the catalog rebuilt from a merged store is identical to
  the one rebuilt from the unmerged store. Snapshot records carry their own `seq`.

## 3. Catalog semantics (what a reader rebuilds)

The catalog is rebuilt by applying the manifest's segments in order. A record's commit
sequence is its `orig_seq` if present, else the `seq` of the segment that holds it. Merge and
compaction preserve each record's sequence, version and timestamp, so `as_of_seq`, version
numbers and snapshot views are unchanged by maintenance (model test: merges interleaved with
every operation, 10,000 seeds; `bench-results/p1.5/model/`).

## 4. Reclamation contract

An object is deleted only if no **retained generation** references it. Retained generations
are:
1. the newest manifest;
2. every manifest named by an active pin;
3. every manifest that was current within the grace period (its successor was published less
   than `grace` ago);
4. the newest `keep_manifests` manifests.

A segment that no manifest references yet (a commit in flight) is deleted only once older than
`grace`. `grace` must exceed the writer lease (600 s) plus clock skew; the default is 1,800 s.
A manifest is deleted only below the GC boundary, which is written first, so a stale writer
cannot republish a deleted sequence number (SlateDB RFC 0026). Bounded GC (`max_deletes`)
deletes the oldest manifests first and sets the boundary to the highest one it actually
deleted.

## 5. Change log

| Phase | Object | Change | Migration | Downgrade |
|---|---|---|---|---|
| 1.6 | none | No object format changes. Readers changed: a catalog checkpoint is used for its longest prefix matching the manifest (was all-or-nothing); hit order among equal scores is by fragment hash (no index or schema change; ranking contract in ARCHITECTURE §16.7) | none | Phase 1.5 binaries read Phase 1.6 stores unchanged (same objects; `bench/p15/compat.py`) |
| 1.5 | manifest | optional `op` field | none (additive) | earlier binaries ignore it (tested) |
| 1.5 | segment | merged segments: records with `orig_seq`, `SegRef.seq` = max input seq | none (existing record tags) | earlier binaries read merged stores (tested, `bench/p15/compat.py`) |
| 1.3 | index | side-table checkpoint `frags.ckpt` v1 | derived; rebuilt on mismatch | earlier binaries rebuild the index |
| 1.2 | records | tags 4/5 (`orig_seq`), retention compaction | none | Phase 1.1 binaries cannot read compacted stores |
| 1.1 | config | `features: ["group-frames"]` for grouped zstd frames | opt-in per namespace | binaries without the feature refuse to open such a store |

## 6. Compatibility matrix (tested)

| Writer → reader | Result | Evidence |
|---|---|---|
| Phase 1.5 (with merges, checkpoint, GC) → Phase 1.4 (`nmm-base`, sha256 `409d14e9…`) | verify clean; identical listings (all versions), content, snapshot view; index rebuilt and searched | `bench-results/p1.5/compat/compat.json` (downgrade) |
| Phase 1.4 → Phase 1.5 | same checks | `compat.json` (upgrade_cand_reads) |
| Phase 1.4 → Phase 1.5 (merge + writes) → Phase 1.4 | same checks | `compat.json` (upgrade_then_base_reads) |

Not tested: binaries earlier than Phase 1.4; S3/R2 stores across versions (same objects and
codecs; no remote infrastructure was available).
