# Vendored third-party code

## `tiny_http` 0.12.0

Source: crates.io `tiny_http` 0.12.0 (checksum
`389915df6413a2e74fb181895f933386023c71110878cd0825588928e64cdc82`), licensed MIT or
Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`). Its benches, examples and tests were not copied.
It is wired in through `[patch.crates-io]` in the workspace `Cargo.toml`.

**The only change** is in `src/util/task_pool.rs`, `TaskPool::spawn` (marked `NMM patch`).
The pool runs each accepted connection as one long-lived task. Upstream queues a new task
whenever `waiting_tasks > 0`. A thread that has been woken for an earlier task still counts as
waiting until it takes that task, so in a burst of new connections more tasks were queued than
there were threads to run them. A queued connection was then not read until another
connection closed: up to 30 s in the Phase 1.4 open-loop runs, and 4 of 8 burst connections in
`crates/nmm-cli/tests/http_conn_burst.rs`. The patched rule queues a task only while
`waiting_tasks > queue.len()` (both read under the queue lock), and otherwise starts a thread.

Remove this copy when an upstream release has the fix. Check with
`cargo test -p nmm-cli --test http_conn_burst`.
