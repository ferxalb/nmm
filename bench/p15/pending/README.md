# Pending, untested change (Phase 1.5)

`p15-outcome-headers.patch` gives every failed PUT an explicit `X-NMM-Outcome` (AUDIT F15-8):
- 413, the intake's queue-full and deadline 503s, and "shutting down" answer `rejected`;
- the canned connection-cap 503 in the vendored tiny_http answers `rejected`;
- a writer that drops its reply answers 500 `indeterminate` (it may have committed first),
  instead of a bare 503.

It was written while the Phase 1.5 timing campaign was running and was kept out of the tree so
that no build disturbed the timing runs. It is applied, built and tested after the campaign
(`git apply bench/p15/pending/p15-outcome-headers.patch`). This directory is removed in the
commit that applies it.
