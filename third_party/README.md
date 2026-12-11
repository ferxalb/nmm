# Vendored third-party code

## `tiny_http` 0.12.0

Source: crates.io `tiny_http` 0.12.0 (checksum
`389915df6413a2e74fb181895f933386023c71110878cd0825588928e64cdc82`), licensed MIT or
Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`). Its benches, examples and tests were not copied.
It is wired in through `[patch.crates-io]` in the workspace `Cargo.toml`.

NMM changes are marked `NMM patch` in the source. There are three.

**1. Phase 1.4: `src/util/task_pool.rs`, `TaskPool::spawn`.**
The pool runs each accepted connection as one long-lived task. Upstream queues a new task
whenever `waiting_tasks > 0`. A thread that has been woken for an earlier task still counts as
waiting until it takes that task, so in a burst of new connections more tasks were queued than
there were threads to run them. A queued connection was then not read until another
connection closed: up to 30 s in the Phase 1.4 open-loop runs, and 4 of 8 burst connections in
`crates/nmm-cli/tests/http_conn_burst.rs`. The patched rule queues a task only while
`waiting_tasks > queue.len()` (both read under the queue lock), and otherwise starts a thread.

**2. Phase 1.5 (R-11): `src/lib.rs` accept loop, `src/connection.rs`.**

- *Accept errors.* Upstream passed an `accept()` error to `Server::recv` and then ended the accept
  thread. One `EMFILE` during a connection flood therefore stopped the listener for good, and
  `nmm serve`'s intake, which ended on a `recv` error, stopped with it. The accept thread now
  counts the error, sleeps (5 ms doubling to 1 s, reset by the next successful accept) and keeps
  accepting. Errors are no longer passed to `recv`. Regression test:
  `crates/nmm-cli/tests/overload.rs::descriptor_exhaustion_does_not_stop_the_server` (fails on
  the Phase 1.4 baseline, `bench-results/p1.5/r11-emfile-on-baseline.txt`).
- *Connection limit.* `Server::from_listener_with_limits` takes `ConnLimits { max_connections,
  io_timeout }`. A connection accepted while `max_connections` are being served is handed to one
  rejection thread through a queue of 64. That thread writes a fixed `503 Service Unavailable`
  with `Retry-After: 1`, `X-NMM-Outcome: rejected` and `Connection: close`, shuts the write side, and drains up to 64 KiB for
  at most 250 ms before closing, so the client reads the answer rather than a reset. If the queue
  is full the connection is closed at once (`shed`). Without TLS only; with TLS an excess
  connection is shed.
- *Socket timeouts.* With `io_timeout`, every accepted socket gets that read and write timeout,
  so idle keep-alive connections, stalled request bodies and clients that stop reading are
  closed instead of holding a thread forever.
- *Accounting.* `Server::conn_stats()` returns active, peak, accepted, rejected, shed and
  accept-error counters; every accepted connection is counted once as accepted, rejected or
  shed. `Server::num_connections()` (upstream `unimplemented!()`) returns the active count.
- `from_listener` keeps upstream behaviour apart from the accept-error fix.

**3. Phase 1.5 (R-11): `src/util/refined_tcp_stream.rs`, `src/util/task_pool.rs`, `src/lib.rs`.**

Two more panics in the accept thread, which also left the process running but accepting nothing.

- *Socket split.* `RefinedTcpStream::new` split each accepted socket into read and write halves
  with `try_clone().unwrap()` (through `impl Clone for Stream`). A clone needs a second descriptor,
  so when `accept()` took the last free one the clone failed with `EMFILE` and the unwrap panicked
  the accept thread. Found while hardening the patch 2 test, which failed intermittently: each
  connection costs two descriptors, so the failure depended on the parity of the free count. The
  split is now fallible; on failure the socket is dropped and counted as an accept error with the
  same backoff. The regression test above now runs at limits 63 and 64 and fails 4 of 4 runs
  without this patch (`bench-results/p1.5/r11-clone-emfile-before-fix.txt`).
- *Thread start.* `TaskPool::add_thread` used `thread::spawn`, which panics when the OS refuses a
  thread, in the caller, which is the accept thread. It now uses `thread::Builder::spawn`; a
  refused thread drops its initial task (closing that one connection) and is logged. This came
  from reading the accept path for other panics, not from a reproduction: thread exhaustion
  is not reproducible as root in the test container, so there is no regression test for it.

Remaining `unwrap`s on the accept path are mutex-poison unwraps in `TaskPool` (a worker panicking
while holding the queue lock), which cannot happen because no code runs under that lock.

Remove this copy when an upstream release has all of these fixes. Check with
`cargo test -p nmm-cli --test http_conn_burst --test overload`.
