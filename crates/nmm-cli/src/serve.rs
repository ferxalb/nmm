//! `nmm serve`: HTTP/1.1 API over one store.
//!
//! - Writes go through a single writer thread that drains every queued request into one
//!   transaction (group commit): N concurrent PUTs cost one manifest publish. A PUT is answered
//!   only after its commit is durable.
//! - Reads and searches run concurrently on worker threads.
//! - A background thread keeps the derived index caught up; every search response reports
//!   `index_seq` vs `store_seq`.
//! - SIGTERM/SIGINT: stop accepting, finish in-flight requests, commit queued writes, exit 0.
//! - Bounded admission (Phase 1.4, P1-C): one intake thread moves requests from the HTTP
//!   listener into a bounded queue of `queue_depth` entries and answers 503 at once when the
//!   queue is full. A worker answers 503 without doing the work when a request waited longer
//!   than `deadline`. An index budget refusal (`Error::Busy`) is also a 503. Every 503 carries
//!   `Retry-After: 1`. The listener's own queue is drained continuously by intake, so the
//!   server holds at most `queue_depth` waiting requests plus one per worker.
//! - Connection limits (Phase 1.5, R-11): at most `max_connections` connections are served at
//!   once (one thread and one descriptor each); a connection beyond that is answered with a
//!   fixed 503 + `Retry-After: 1` and closed by the listener itself. Every read or write on a
//!   served socket is bounded by `io_timeout`, so idle keep-alive connections, stalled bodies
//!   and clients that stop reading are closed. Accept errors such as EMFILE no longer stop the
//!   listener (patched `third_party/tiny_http`). A PUT waits at most `write_timeout` for its
//!   group commit; past that the answer is 500 with `X-NMM-Outcome: indeterminate`.
//! - Write outcomes (Phase 1.5, R-5): a failed commit is answered 503 + `Retry-After` with
//!   `X-NMM-Outcome: aborted` when nothing was published (retrying is safe), and 500 with
//!   `X-NMM-Outcome: indeterminate` when the outcome could not be decided; the writer
//!   reconciles before its next transaction, without a restart.
//! - Storage budget (Phase 1.5, R-9): writes are refused with 507 while the filesystem has less
//!   than `min_free_bytes` free (plus the batch) or the store would exceed `max_store_bytes`.
//! - Maintenance (Phase 1.5, R-9; split-phase since Phase 1.6): the maintenance thread plans a
//!   bounded merge of adjacent small segments, reserves disk room for its output, prepares it
//!   concurrently with commits, and hands it to the writer, which only validates it against the
//!   current manifest, publishes it and installs it without a catalog rebuild. A step runs every
//!   `interval`, after every `merge_every_commits` commits, and again within 100 ms while merge
//!   debt remains, so the live segment count (and with it the size of every manifest) stays
//!   bounded however fast commits arrive, and no write waits behind segment building. The same
//!   thread then writes a catalog checkpoint when due, runs bounded GC and measures the store
//!   footprint.

use crate::anyhow_lite::{msg, Result};
use nmm_core::store::{Selector, Store};
use nmm_core::{GcOptions, MergeOptions};
use nmm_index::{Index, Query};
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// `eprintln!` for the server's threads. `eprintln!` panics when the write to stderr fails, for
/// example with ENOSPC when stderr is a log file on a full disk. In the writer thread that panic
/// dropped every pending reply and ended all writes until a restart (Phase 1.5, found by the
/// disk-pressure run). A log line that cannot be written is dropped instead.
macro_rules! elog {
    ($($t:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($t)*);
    }};
}
use tiny_http::{Header, Method, Request, Response, Server};

enum WriteOp {
    Put { ns: String, key: String, body: Vec<u8>, meta: Vec<(String, String)> },
    Delete { ns: String, key: String },
}

/// A write's answer: the JSON body, or a status code with an outcome label and a message.
type Reply = std::result::Result<serde_json::Value, WriteErr>;

struct WriteErr {
    code: u16,
    /// `aborted` (nothing published: safe to retry), `indeterminate` (may or may not be
    /// published), or `rejected` (refused before any work).
    outcome: &'static str,
    msg: String,
}

struct WriteReq {
    op: WriteOp,
    bytes: u64,
    reply: Sender<Reply>,
    /// When the request was handed to the writer (Phase 1.6: queue-wait attribution).
    enq: Instant,
}

enum Job {
    Write(WriteReq),
    /// Phase 1.6 (split-phase merge): publish a merge prepared on the maintenance thread. The
    /// writer only validates, rebases, publishes and installs it; it never builds segments.
    Publish(nmm_core::PreparedMerge, Sender<std::result::Result<nmm_core::MergeReport, String>>),
}

/// Storage admission (Phase 1.5, R-9).
struct Budget {
    dir: std::path::PathBuf,
    min_free_bytes: u64,
    max_store_bytes: u64,
    /// Footprint measured by maintenance plus segment bytes committed since.
    est_total: AtomicU64,
    /// Bytes reserved by a merge in preparation (Phase 1.6): its output is written before its
    /// inputs can be reclaimed, so the free-space check treats them as already used. The logical
    /// `max_store_bytes` budget is unchanged (as in Phase 1.5, it counts committed bytes).
    reserved: AtomicU64,
}

impl Budget {
    fn refuse(&self, incoming: u64) -> Option<String> {
        if self.min_free_bytes > 0 {
            if let Some(free) = free_bytes(&self.dir) {
                let free = free.saturating_sub(self.reserved.load(Ordering::Relaxed));
                if free < self.min_free_bytes.saturating_add(incoming) {
                    return Some(format!("insufficient storage: {free} bytes free, {} reserved, {incoming} requested", self.min_free_bytes));
                }
            }
        }
        if self.max_store_bytes > 0 {
            let t = self.est_total.load(Ordering::Relaxed);
            if t.saturating_add(incoming) > self.max_store_bytes {
                return Some(format!("insufficient storage: store holds {t} bytes, budget {} bytes, {incoming} requested", self.max_store_bytes));
            }
        }
        None
    }
}

/// Free bytes available to an unprivileged writer on the filesystem holding `p`.
#[cfg(unix)]
fn free_bytes(p: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(p.as_os_str().as_bytes()).ok()?;
    let mut v = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY (U6): `c` is a NUL-terminated path that outlives the call; `v` is a writable
    // `statvfs` of the size libc declares, and is read only after the call reported success.
    let rc = unsafe { libc::statvfs(c.as_ptr(), v.as_mut_ptr()) };
    if rc != 0 {
        return None;
    }
    // SAFETY: statvfs returned 0, so it initialised `v`.
    let v = unsafe { v.assume_init() };
    Some((v.f_bavail as u64).saturating_mul(v.f_frsize as u64))
}

#[cfg(not(unix))]
fn free_bytes(_p: &Path) -> Option<u64> {
    None
}

/// Maintenance settings (Phase 1.5, R-9).
#[derive(Clone)]
pub struct Maintenance {
    /// Time between runs; zero disables maintenance.
    pub interval: Duration,
    pub merge: MergeOptions,
    pub gc: GcOptions,
    /// Write a catalog checkpoint once this many manifest segments are not covered by the
    /// newest one (Phase 1.6; 0 = never).
    pub checkpoint_every: u64,
    /// Also merge after this many commits (0 = only in timed runs). Phase 1.6: the merge is
    /// prepared on the maintenance thread and only published on the writer.
    pub merge_every_commits: u64,
    pub min_free_bytes: u64,
    pub max_store_bytes: u64,
}

#[derive(Default)]
struct MaintMetrics {
    runs: AtomicU64,
    errors: AtomicU64,
    merges: AtomicU64,
    merged_segments: AtomicU64,
    merge_in_bytes: AtomicU64,
    merge_out_bytes: AtomicU64,
    checkpoints: AtomicU64,
    gc_manifests: AtomicU64,
    gc_segments: AtomicU64,
    gc_checkpoints: AtomicU64,
    gc_deferred: AtomicU64,
    last_run_us: AtomicU64,
    total_bytes: AtomicU64,
    live_bytes: AtomicU64,
    obsolete_bytes: AtomicU64,
    manifests: AtomicU64,
    manifest_bytes: AtomicU64,
    segment_files: AtomicU64,
    /// Phase 1.6 (Workstream A): time writes waited for the writer, and the writer's pauses for
    /// maintenance work (reconcile + merge on the writer thread).
    write_wait_us: AtomicU64,
    write_wait_max_us: AtomicU64,
    write_waits: AtomicU64,
    writer_maint_us: AtomicU64,
    writer_maint_max_us: AtomicU64,
    writer_maint_runs: AtomicU64,
    /// Planner debt: groups and input bytes an unbounded plan would merge now.
    merge_debt_groups: AtomicU64,
    merge_debt_bytes: AtomicU64,
    /// Commits since the last merge step (Phase 1.6 scheduler trigger).
    commits_since_merge: AtomicU64,
    merge_stale_groups: AtomicU64,
    merge_prepare_us: AtomicU64,
    merge_prepare_max_us: AtomicU64,
    merge_skipped_space: AtomicU64,
}

#[derive(Default)]
struct Metrics {
    requests: AtomicU64,
    errors: AtomicU64,
    puts: AtomicU64,
    gets: AtomicU64,
    searches: AtomicU64,
    search_us: AtomicU64,
    get_us: AtomicU64,
    bytes_in: AtomicU64,
    bytes_out: AtomicU64,
    rejected_overload: AtomicU64,
    rejected_deadline: AtomicU64,
    rejected_busy: AtomicU64,
    rejected_write_queue: AtomicU64,
    write_timeouts: AtomicU64,
    queue_depth: AtomicU64,
    queue_peak: AtomicU64,
}

struct Ctx {
    commits: Arc<AtomicU64>,
    commit_us: Arc<AtomicU64>,
    store: Arc<Store>,
    index: Arc<Index>,
    writes: Sender<Job>,
    m: Metrics,
    mm: Arc<MaintMetrics>,
    budget: Arc<Budget>,
    rejected_storage: Arc<AtomicU64>,
    server: Arc<Server>,
    max_body: u64,
    write_timeout: Duration,
    started: Instant,
    /// Write jobs handed to the writer and not yet taken into a batch (Phase 1 closure, D3).
    write_queued: Arc<AtomicU64>,
    /// Most write jobs that may wait for the writer: the HTTP worker count. A PUT that timed out
    /// leaves its job queued, so without this bound a stalled writer would accumulate one body
    /// per retry.
    write_queue_max: u64,
}

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                match u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16) {
                    Ok(v) => {
                        out.push(v);
                        i += 2;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A `Range` request header resolved against an object of known size (RFC 9110 §14.1.2).
#[derive(Debug, PartialEq, Eq)]
enum ByteRange {
    /// Serve the whole object with 200: no usable single byte range (multiple ranges, another
    /// unit, malformed syntax; RFC 9110 lets a server ignore such a header).
    Full,
    /// Serve `len` > 0 bytes at `off` with 206.
    Part(u64, u64),
    /// 416: a well-formed range that selects no byte of the object.
    Unsatisfiable,
}

/// Phase 1 closure (D2). Before it, `bytes=-N` (the last N bytes) returned the *first* N bytes
/// with 206, and a range starting at or past the end returned an empty 206.
fn parse_range(h: &str, size: u64) -> ByteRange {
    let Some(spec) = h.trim().strip_prefix("bytes=") else { return ByteRange::Full };
    let spec = spec.trim();
    if spec.contains(',') {
        return ByteRange::Full;
    }
    let Some((a, b)) = spec.split_once('-') else { return ByteRange::Full };
    let (a, b) = (a.trim(), b.trim());
    let digits = |x: &str| !x.is_empty() && x.bytes().all(|c| c.is_ascii_digit());
    if a.is_empty() {
        // Suffix range: the last `n` bytes.
        let Some(n) = digits(b).then(|| b.parse::<u64>().ok()).flatten() else { return ByteRange::Full };
        if n == 0 || size == 0 {
            return ByteRange::Unsatisfiable;
        }
        let n = n.min(size);
        return ByteRange::Part(size - n, n);
    }
    let Some(first) = digits(a).then(|| a.parse::<u64>().ok()).flatten() else { return ByteRange::Full };
    let last = if b.is_empty() {
        u64::MAX
    } else {
        match digits(b).then(|| b.parse::<u64>().ok()).flatten() {
            Some(l) if l >= first => l,
            _ => return ByteRange::Full,
        }
    };
    if first >= size {
        return ByteRange::Unsatisfiable;
    }
    ByteRange::Part(first, last.min(size - 1) - first + 1)
}

fn parse_url(url: &str) -> (String, Vec<(String, String)>) {
    let (p, q) = url.split_once('?').unwrap_or((url, ""));
    let params = q.split('&').filter(|x| !x.is_empty()).map(|kv| {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        (pct_decode(k), pct_decode(v))
    }).collect();
    (p.to_string(), params)
}

fn param<'a>(ps: &'a [(String, String)], k: &str) -> Option<&'a str> {
    ps.iter().find(|(a, _)| a == k).map(|(_, v)| v.as_str())
}

fn json_resp(code: u16, v: &serde_json::Value) -> Response<std::io::Cursor<Vec<u8>>> {
    let r = Response::from_data(serde_json::to_vec(v).unwrap())
        .with_status_code(code)
        .with_header(Header::from_bytes("Content-Type", "application/json").unwrap());
    if code == 503 { r.with_header(Header::from_bytes("Retry-After", "1").unwrap()) } else { r }
}

fn err_code(e: &nmm_core::Error) -> u16 {
    match e {
        nmm_core::Error::NotFound(_) => 404,
        nmm_core::Error::Invalid(_) => 400,
        nmm_core::Error::Conflict(_) => 409,
        nmm_core::Error::Limit(_) => 413,
        e if is_no_space(e) => 507,
        _ => 500,
    }
}

/// ENOSPC (or an injected `StorageFull`) before anything was published: answered 507, like the
/// storage budget, so that clients back off instead of retrying at once.
fn is_no_space(e: &nmm_core::Error) -> bool {
    matches!(e, nmm_core::Error::Io(io) if io.kind() == std::io::ErrorKind::StorageFull)
}

/// Map a failed commit to its HTTP answer (Phase 1.5, R-5). `Txn::commit` returns `Ok` only for
/// a published, durable commit; `Indeterminate` when the outcome is unknown; every other error
/// means nothing was published.
fn commit_err(e: &nmm_core::Error) -> WriteErr {
    let (code, outcome) = match e {
        nmm_core::Error::Indeterminate(_) => (500, "indeterminate"),
        nmm_core::Error::Conflict(_) => (409, "aborted"),
        e if is_no_space(e) => (507, "aborted"),
        _ => (503, "aborted"),
    };
    WriteErr { code, outcome, msg: format!("commit failed: {e}") }
}

fn write_err_resp(e: &WriteErr) -> tiny_http::ResponseBox {
    json_resp(e.code, &serde_json::json!({"error": e.msg, "outcome": e.outcome}))
        .with_header(Header::from_bytes("X-NMM-Outcome", e.outcome).unwrap())
        .boxed()
}

/// Bind the HTTP listener with `TCP_NODELAY` (Phase 1.2). tiny_http writes response headers and a
/// body larger than its 1 KiB buffer as two separate writes; with Nagle enabled the second write
/// waits for the client's delayed ACK, adding ~40 ms to every keep-alive response over 1 KiB (all
/// search responses). Accepted sockets inherit TCP_NODELAY from the listening socket on Linux and
/// the BSDs/macOS; elsewhere this degrades to the previous behaviour.
fn bind_nodelay(listen: &str, conn: tiny_http::ConnLimits) -> Result<Server> {
    let l = std::net::TcpListener::bind(listen).map_err(|e| msg(format!("bind {listen}: {e}")))?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let one: libc::c_int = 1;
        // SAFETY: valid fd owned by `l`; option value is a c_int of the declared size.
        let rc = unsafe {
            libc::setsockopt(l.as_raw_fd(), libc::IPPROTO_TCP, libc::TCP_NODELAY, &one as *const _ as *const libc::c_void,
                std::mem::size_of::<libc::c_int>() as libc::socklen_t)
        };
        if rc != 0 {
            elog!("nmm serve: warning: TCP_NODELAY not set: {}", std::io::Error::last_os_error());
        }
    }
    Server::from_listener_with_limits(l, None, conn).map_err(|e| msg(format!("bind {listen}: {e}")))
}

struct WriterCtx {
    write_queued: Arc<AtomicU64>,
    commits: Arc<AtomicU64>,
    commit_us: Arc<AtomicU64>,
    budget: Arc<Budget>,
    rejected_storage: Arc<AtomicU64>,
    mm: Arc<MaintMetrics>,
}

/// `NMM_TRACE_MAINT=1`: one JSON line per merge step on stderr (Phase 1.6).
fn trace_maint() -> bool {
    static T: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::env::var_os("NMM_TRACE_MAINT").is_some_and(|v| v == "1"))
}

/// Writer side of a merge: reconcile, then validate, rebase, publish and install. Bounded: no
/// segment is built here, and installation does not rebuild the catalog.
fn publish_on_writer(store: &Store, p: nmm_core::PreparedMerge, w: &WriterCtx) -> nmm_core::Result<nmm_core::MergeReport> {
    let t0 = Instant::now();
    let r = store.publish_merge(p);
    let us = t0.elapsed().as_micros() as u64;
    w.mm.writer_maint_us.fetch_add(us, Ordering::Relaxed);
    w.mm.writer_maint_max_us.fetch_max(us, Ordering::Relaxed);
    w.mm.writer_maint_runs.fetch_add(1, Ordering::Relaxed);
    if let Ok(r) = &r {
        let mm = &w.mm;
        mm.merges.fetch_add(r.groups, Ordering::Relaxed);
        mm.merged_segments.fetch_add(r.segments_before - r.segments_after, Ordering::Relaxed);
        mm.merge_in_bytes.fetch_add(r.input_bytes, Ordering::Relaxed);
        mm.merge_out_bytes.fetch_add(r.output_bytes, Ordering::Relaxed);
        mm.merge_stale_groups.fetch_add(r.stale_groups, Ordering::Relaxed);
        w.budget.est_total.fetch_add(r.output_bytes, Ordering::Relaxed);
    }
    if trace_maint() {
        let (g, b, st) = r.as_ref().map(|r| (r.groups, r.input_bytes, r.stale_groups)).unwrap_or((0, 0, 0));
        elog!("{{\"ev\":\"writer_publish\",\"t_ms\":{},\"us\":{us},\"groups\":{g},\"input_bytes\":{b},\"stale\":{st},\"ok\":{}}}", nmm_core::store::now_ms(), r.is_ok());
    }
    r
}

/// `NMM_CKPT_POLICY=commits`: the Phase 1.5 checkpoint cadence (diagnostic arm control only).
fn ckpt_by_commits() -> bool {
    static T: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::env::var_os("NMM_CKPT_POLICY").is_some_and(|v| v == "commits"))
}

/// One bounded merge step on the calling (maintenance) thread: plan on the in-memory manifest,
/// reserve room for the output, prepare it concurrently with commits, then hand it to the writer
/// for publication. Returns whether merge debt remains after the step.
fn merge_step(ctx: &Ctx, o: &MergeOptions) -> std::result::Result<bool, String> {
    let mm = &ctx.mm;
    mm.commits_since_merge.store(0, Ordering::Relaxed);
    let plan = ctx.store.plan_merge(o).map_err(|e| e.to_string())?;
    let need = plan.input_bytes();
    let mut published = None;
    if !plan.groups.is_empty() {
        // Room for the output (at most the input) beyond the admission reserve and any other
        // reservation; reserved until the output is published.
        let b = &ctx.budget;
        if let Some(f) = free_bytes(&b.dir) {
            let avail = f.saturating_sub(b.reserved.load(Ordering::Relaxed)).saturating_sub(b.min_free_bytes);
            if avail < need {
                mm.merge_skipped_space.fetch_add(1, Ordering::Relaxed);
                return Err(format!("merge skipped: {avail} bytes available beyond the reserve, {need} needed"));
            }
        }
        b.reserved.fetch_add(need, Ordering::Relaxed);
        let res = (|| {
            let t0 = Instant::now();
            let prepared = ctx.store.prepare_merge(plan).map_err(|e| e.to_string())?;
            let us = t0.elapsed().as_micros() as u64;
            mm.merge_prepare_us.fetch_add(us, Ordering::Relaxed);
            mm.merge_prepare_max_us.fetch_max(us, Ordering::Relaxed);
            let (tx, rx) = mpsc::channel();
            ctx.writes.send(Job::Publish(prepared, tx)).map_err(|_| "writer unavailable".to_string())?;
            rx.recv().map_err(|_| "writer unavailable".to_string())?
        })();
        b.reserved.fetch_sub(need, Ordering::Relaxed);
        published = Some(res?);
    }
    let (dg, db) = ctx.store.merge_debt(o);
    mm.merge_debt_groups.store(dg, Ordering::Relaxed);
    mm.merge_debt_bytes.store(db, Ordering::Relaxed);
    // Debt remains and the step made progress: the scheduler runs the next step soon.
    Ok(dg > 0 && published.is_some_and(|r| r.groups > 0))
}

fn writer_loop(store: Arc<Store>, rx: Receiver<Job>, w: WriterCtx) {
    // Blocks for the first job, then drains whatever else is queued: group commit. Merge
    // publications run after the batch, on this thread, so that no other thread changes store
    // state; each is bounded (no segment building, no catalog rebuild).
    let mut batch: Vec<WriteReq> = Vec::new();
    let mut publish: Vec<(nmm_core::PreparedMerge, Sender<std::result::Result<nmm_core::MergeReport, String>>)> = Vec::new();
    while let Ok(first) = rx.recv() {
        batch.clear();
        publish.clear();
        let mut next = Some(first);
        while let Some(j) = next.take() {
            match j {
                Job::Write(r) => {
                    w.write_queued.fetch_sub(1, Ordering::Relaxed);
                    batch.push(r)
                }
                Job::Publish(p, t) => publish.push((p, t)),
            }
            if batch.len() < 4096 {
                next = rx.try_recv().ok();
            }
        }
        if !batch.is_empty() {
            let now = Instant::now();
            for r in &batch {
                let us = now.duration_since(r.enq).as_micros() as u64;
                w.mm.write_wait_us.fetch_add(us, Ordering::Relaxed);
                w.mm.write_wait_max_us.fetch_max(us, Ordering::Relaxed);
            }
            w.mm.write_waits.fetch_add(batch.len() as u64, Ordering::Relaxed);
            commit_batch(&store, &mut batch, &w.commits, &w.commit_us, &w.budget, &w.rejected_storage);
            w.mm.commits_since_merge.fetch_add(1, Ordering::Relaxed);
        }
        for (p, t) in publish.drain(..) {
            let _ = t.send(publish_on_writer(&store, p, &w).map_err(|e| e.to_string()));
        }
        if batch.capacity() > 64 {
            batch = Vec::new();
        }
        if publish.capacity() > 16 {
            publish = Vec::new();
        }
    }
}

fn commit_batch(store: &Store, batch: &mut Vec<WriteReq>, m: &AtomicU64, commit_us: &AtomicU64, budget: &Budget, rejected_storage: &AtomicU64) {
    let incoming: u64 = batch.iter().map(|r| r.bytes).sum();
    if let Some(why) = budget.refuse(incoming) {
        rejected_storage.fetch_add(batch.len() as u64, Ordering::Relaxed);
        for r in batch.drain(..) {
            let _ = r.reply.send(Err(WriteErr { code: 507, outcome: "rejected", msg: why.clone() }));
        }
        return;
    }
    let t0 = Instant::now();
    // Phase 1 closure (D1, S-T1): per-operation isolation. A PUT that fails after staging began
    // is excluded and the rest of the batch is staged again in a fresh transaction, so no
    // acknowledged object can reference another request's lost staging. Bounded: each retry
    // removes at least one request, and at most 4 transactions are started per batch.
    let ops: Vec<nmm_core::GroupOp> = batch
        .iter_mut()
        .map(|r| match &mut r.op {
            WriteOp::Put { ns, key, body, meta } => nmm_core::GroupOp::Put { ns, key, data: body, meta: std::mem::take(meta) },
            WriteOp::Delete { ns, key } => nmm_core::GroupOp::Delete { ns, key },
        })
        .collect();
    let g = store.commit_group(&ops, 4);
    drop(ops);
    commit_us.fetch_add(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
    m.fetch_add(g.attempts as u64, Ordering::Relaxed);
    let n = batch.len();
    if let Ok(c) = &g.commit {
        budget.est_total.fetch_add(c.segment_bytes, Ordering::Relaxed);
    }
    for (r, res) in batch.drain(..).zip(g.ops) {
        let (ns, key) = match r.op {
            WriteOp::Put { ns, key, .. } | WriteOp::Delete { ns, key } => (ns, key),
        };
        let reply = match (res, &g.commit) {
            (Err(e), _) => Err(op_err(&e)),
            (Ok(_), Err(e)) => Err(commit_err(e)),
            (Ok(v), Ok(c)) => {
                let mut j = match v {
                    nmm_core::GroupOk::Put(st) => serde_json::json!({"ns": ns, "key": key, "put": st}),
                    nmm_core::GroupOk::Deleted(v) => serde_json::json!({"ns": ns, "key": key, "deleted_version": v}),
                };
                j["seq"] = c.seq.into();
                j["group_size"] = n.into();
                Ok(j)
            }
        };
        let _ = r.reply.send(reply);
    }
}

/// A single operation's error inside a group commit: never published. Refusals before any work
/// keep their status and the `rejected` label; failures after staging began are `aborted`
/// (nothing published, safe to retry), with 507 for ENOSPC.
fn op_err(e: &nmm_core::Error) -> WriteErr {
    match e {
        nmm_core::Error::Invalid(_) | nmm_core::Error::NotFound(_) => WriteErr { code: err_code(e), outcome: "rejected", msg: e.to_string() },
        _ => commit_err(e),
    }
}

fn handle(ctx: &Ctx, mut req: Request) -> std::io::Result<()> {
    let (path, ps) = parse_url(req.url());
    let method = req.method().clone();
    let segs: Vec<&str> = path.trim_start_matches('/').splitn(4, '/').collect();
    let resp = match (&method, segs.as_slice()) {
        (Method::Get, ["healthz"]) => Response::from_string("ok").boxed(),
        (Method::Get, ["readyz"]) => Response::from_string(format!("ready seq={}", ctx.store.seq())).boxed(),
        (Method::Get, ["metrics", "lite"]) => Response::from_string(lite_metrics(ctx)).boxed(),
        (Method::Get, ["metrics"]) => {
            let st = ctx.store.stats().ok();
            let m = &ctx.m;
            let g = |a: &AtomicU64| a.load(Ordering::Relaxed);
            let mut s = String::new();
            s += &format!("nmm_uptime_seconds {}\n", ctx.started.elapsed().as_secs());
            s += &format!("nmm_requests_total {}\nnmm_request_errors_total {}\n", g(&m.requests), g(&m.errors));
            s += &format!("nmm_put_total {}\nnmm_get_total {}\nnmm_search_total {}\n", g(&m.puts), g(&m.gets), g(&m.searches));
            s += &format!("nmm_commits_total {}\nnmm_commit_seconds_sum {}\n", g(&ctx.commits), g(&ctx.commit_us) as f64 / 1e6);
            s += &format!("nmm_search_seconds_sum {}\nnmm_get_seconds_sum {}\n", g(&m.search_us) as f64 / 1e6, g(&m.get_us) as f64 / 1e6);
            s += &format!("nmm_bytes_in_total {}\nnmm_bytes_out_total {}\n", g(&m.bytes_in), g(&m.bytes_out));
            s += &format!("nmm_store_seq {}\nnmm_index_seq {}\n", ctx.store.seq(), ctx.index.indexed_seq());
            let c = ctx.index.cache_stats();
            s += &format!(
                "nmm_index_cache_open_partitions {}\nnmm_index_cache_hits_total {}\nnmm_index_cache_misses_total {}\nnmm_index_cache_evictions_total {}\nnmm_index_partition_opens_total {}\nnmm_index_partition_open_seconds_sum {}\nnmm_index_side_heap_bytes {}\nnmm_index_side_mapped_bytes {}\n",
                c.open_partitions, c.hits, c.misses, c.evictions, c.opens, c.open_ms_total / 1e3, c.side_heap_bytes, c.side_mapped_bytes
            );
            s += &format!(
                "nmm_index_cache_budget_bytes {}\nnmm_index_cache_charged_bytes {}\nnmm_index_cache_charged_peak_bytes {}\nnmm_index_cache_rejected_opens_total {}\nnmm_index_writer_budget_bytes {}\nnmm_index_writer_charged_peak_bytes {}\n",
                c.cache_budget.limit, c.cache_budget.used, c.cache_budget.peak, c.rejected_opens, c.writer_budget.limit, c.writer_budget.peak
            );
            s += &format!(
                "nmm_http_queue_depth {}\nnmm_http_queue_peak {}\nnmm_http_rejected_overload_total {}\nnmm_http_rejected_deadline_total {}\nnmm_http_rejected_busy_total {}\nnmm_write_queue_depth {}\nnmm_http_rejected_write_queue_total {}\n",
                g(&m.queue_depth), g(&m.queue_peak), g(&m.rejected_overload), g(&m.rejected_deadline), g(&m.rejected_busy), g(&ctx.write_queued), g(&m.rejected_write_queue)
            );
            let cs = ctx.server.conn_stats();
            s += &format!(
                "nmm_http_connections_active {}\nnmm_http_connections_peak {}\nnmm_http_connections_accepted_total {}\nnmm_http_connections_rejected_total {}\nnmm_http_connections_shed_total {}\nnmm_http_accept_errors_total {}\nnmm_http_rejected_storage_total {}\nnmm_http_write_timeouts_total {}\n",
                cs.active, cs.peak, cs.accepted, cs.rejected, cs.shed, cs.accept_errors, g(&ctx.rejected_storage), g(&m.write_timeouts)
            );
            let r = ctx.store.reconcile_stats();
            s += &format!(
                "nmm_reconcile_ambiguous_total {}\nnmm_reconcile_committed_total {}\nnmm_reconcile_aborted_total {}\nnmm_reconcile_unproven_total {}\nnmm_reconcile_unknown_total {}\nnmm_reconcile_redrives_total {}\nnmm_reconcile_pending {}\n",
                r.ambiguous, r.committed, r.aborted, r.unproven, r.unknown, r.redrives, u8::from(r.pending_seq.is_some())
            );
            let mm = &ctx.mm;
            s += &format!(
                "nmm_maintenance_runs_total {}\nnmm_maintenance_errors_total {}\nnmm_maintenance_last_run_seconds {}\nnmm_merge_total {}\nnmm_merge_segments_removed_total {}\nnmm_merge_input_bytes_total {}\nnmm_merge_output_bytes_total {}\nnmm_checkpoints_total {}\nnmm_gc_manifests_deleted_total {}\nnmm_gc_segments_deleted_total {}\nnmm_gc_checkpoints_deleted_total {}\nnmm_gc_deferred {}\n",
                g(&mm.runs), g(&mm.errors), g(&mm.last_run_us) as f64 / 1e6, g(&mm.merges), g(&mm.merged_segments), g(&mm.merge_in_bytes), g(&mm.merge_out_bytes),
                g(&mm.checkpoints), g(&mm.gc_manifests), g(&mm.gc_segments), g(&mm.gc_checkpoints), g(&mm.gc_deferred)
            );
            s += &format!(
                "nmm_store_total_bytes {}\nnmm_store_live_bytes {}\nnmm_store_obsolete_bytes {}\nnmm_store_manifests {}\nnmm_store_manifest_bytes {}\nnmm_store_segment_files {}\nnmm_store_segments {}\nnmm_disk_free_bytes {}\n",
                g(&mm.total_bytes), g(&mm.live_bytes), g(&mm.obsolete_bytes), g(&mm.manifests), g(&mm.manifest_bytes), g(&mm.segment_files),
                st.as_ref().map(|s| s.segments).unwrap_or(0), free_bytes(&ctx.budget.dir).unwrap_or(0)
            );
            if let Some(st) = st {
                s += &format!("nmm_logical_bytes {}\nnmm_physical_bytes {}\nnmm_objects {}\n", st.logical_bytes_all_versions, st.physical_bytes, st.objects);
            }
            s += &lite_metrics(ctx);
            Response::from_string(s).boxed()
        }
        (Method::Get, ["v1", "stats"]) => match ctx.store.stats() {
            Ok(st) => json_resp(200, &serde_json::json!({"store": st, "index": {"seq": ctx.index.indexed_seq(), "fragments": ctx.index.fragments(), "cache": ctx.index.cache_stats()}})).boxed(),
            Err(e) => json_resp(500, &serde_json::json!({"error": e.to_string()})).boxed(),
        },
        (Method::Get, ["v1", "search"]) => {
            let t0 = Instant::now();
            ctx.m.searches.fetch_add(1, Ordering::Relaxed);
            let (Some(ns), Some(qs)) = (param(&ps, "ns"), param(&ps, "q")) else {
                return req.respond(json_resp(400, &serde_json::json!({"error": "ns and q required"})));
            };
            let mut q = Query::new(ns, qs);
            q.k = param(&ps, "k").and_then(|v| v.parse().ok()).unwrap_or(10).min(1000);
            q.budget_bytes = param(&ps, "budget_bytes").and_then(|v| v.parse().ok())
                .or(param(&ps, "budget_tokens").and_then(|v| v.parse::<usize>().ok()).map(|t| t * 4)).unwrap_or(0);
            q.exact = param(&ps, "exact").is_some_and(|v| v == "1" || v == "true");
            q.prefix = param(&ps, "prefix").map(String::from);
            q.fetch = param(&ps, "refs_only").is_none();
            // Phase 1.6 diagnostics: `debug=1` attaches partition statistics; `collector=reference|legacy`
            // selects the unpruned reference or the Phase 1.5 collector (default canonical).
            q.debug = param(&ps, "debug").is_some_and(|v| v == "1");
            q.max_hits_per_key = param(&ps, "max_per_key").and_then(|v| v.parse().ok()).filter(|&n| n > 0);
            q.collector = match param(&ps, "collector") {
                Some("reference") => nmm_index::Collector::Reference,
                Some("legacy") => nmm_index::Collector::Legacy,
                _ => nmm_index::Collector::Canonical,
            };
            if let Some(v) = param(&ps, "as_of_seq").and_then(|v| v.parse().ok()) {
                q.sel = Selector::AsOfSeq(v);
            }
            let r = ctx.index.search(&ctx.store, &q);
            ctx.m.search_us.fetch_add(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
            match r {
                Ok(r) => json_resp(200, &serde_json::to_value(&r).unwrap()).boxed(),
                    Err(e @ nmm_index::Error::Busy(_)) => {
                    ctx.m.rejected_busy.fetch_add(1, Ordering::Relaxed);
                    json_resp(503, &serde_json::json!({"error": e.to_string()})).boxed()
                }
                Err(e) => json_resp(500, &serde_json::json!({"error": e.to_string()})).boxed(),
            }
        }
        (Method::Get, ["v1", "ls"]) => {
            let ns = param(&ps, "ns").unwrap_or("");
            let items: Vec<_> = ctx.store.list(ns, param(&ps, "prefix").unwrap_or(""), Selector::Latest).iter()
                .map(|o| serde_json::json!({"key": o.key, "version": o.version, "size": o.size, "ts_ms": o.ts_ms, "root": o.root.to_hex()})).collect();
            json_resp(200, &serde_json::json!({"ns": ns, "objects": items})).boxed()
        }
        (m, ["v1", "objects", ns, key]) => {
            let ns = pct_decode(ns);
            let key = pct_decode(key);
            match *m {
                Method::Get | Method::Head => {
                    let t0 = Instant::now();
                    ctx.m.gets.fetch_add(1, Ordering::Relaxed);
                    let sel = param(&ps, "version").and_then(|v| v.parse().ok()).map(Selector::Version).unwrap_or(Selector::Latest);
                    match ctx.store.head(&ns, &key, sel) {
                        Err(e) => json_resp(err_code(&e), &serde_json::json!({"error": e.to_string()})).boxed(),
                        Ok(o) => {
                            let range = req.headers().iter().find(|h| h.field.equiv("Range")).map(|h| h.value.as_str().to_string());
                            let (code, off, len) = match range.as_deref().map(|r| parse_range(r, o.size)) {
                                None | Some(ByteRange::Full) => (200, 0, o.size),
                                Some(ByteRange::Part(off, len)) => (206, off, len),
                                Some(ByteRange::Unsatisfiable) => {
                                    ctx.m.errors.fetch_add(1, Ordering::Relaxed);
                                    return req.respond(
                                        json_resp(416, &serde_json::json!({"error": "range not satisfiable", "size": o.size}))
                                            .with_header(Header::from_bytes("Content-Range", format!("bytes */{}", o.size)).unwrap()),
                                    );
                                }
                            };
                            let body = if *m == Method::Head { Ok(Vec::new()) } else { ctx.store.read_range(&o, off, len) };
                            ctx.m.get_us.fetch_add(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
                            match body {
                                Ok(b) => {
                                    ctx.m.bytes_out.fetch_add(b.len() as u64, Ordering::Relaxed);
                                    let r = Response::from_data(b).with_status_code(code)
                                        .with_header(Header::from_bytes("ETag", format!("\"{}\"", o.root.to_hex())).unwrap())
                                        .with_header(Header::from_bytes("X-NMM-Version", o.version.to_string()).unwrap())
                                        .with_header(Header::from_bytes("Accept-Ranges", "bytes").unwrap());
                                    if code == 206 {
                                        r.with_header(Header::from_bytes("Content-Range", format!("bytes {}-{}/{}", off, off + len - 1, o.size)).unwrap()).boxed()
                                    } else {
                                        r.boxed()
                                    }
                                }
                                Err(e) => json_resp(err_code(&e), &serde_json::json!({"error": e.to_string()})).boxed(),
                            }
                        }
                    }
                }
                Method::Put | Method::Delete => {
                    let op = if *m == Method::Put {
                        ctx.m.puts.fetch_add(1, Ordering::Relaxed);
                        if req.body_length().map(|l| l as u64 > ctx.max_body).unwrap_or(false) {
                            return req.respond(write_err_resp(&WriteErr { code: 413, outcome: "rejected", msg: "body too large".into() }));
                        }
                        let hint = req.body_length().unwrap_or(0).min(1 << 20).min(ctx.max_body as usize);
                        let mut body = Vec::with_capacity(hint);
                        let n = req.as_reader().take(ctx.max_body + 1).read_to_end(&mut body)?;
                        if n as u64 > ctx.max_body {
                            return req.respond(write_err_resp(&WriteErr { code: 413, outcome: "rejected", msg: "body too large".into() }));
                        }
                        ctx.m.bytes_in.fetch_add(n as u64, Ordering::Relaxed);
                        let meta = req.headers().iter().find(|h| h.field.equiv("Content-Type"))
                            .map(|h| vec![("content-type".to_string(), h.value.as_str().to_string())]).unwrap_or_default();
                        WriteOp::Put { ns, key, body, meta }
                    } else {
                        WriteOp::Delete { ns, key }
                    };
                    let bytes = match &op {
                        WriteOp::Put { body, .. } => body.len() as u64,
                        WriteOp::Delete { .. } => 0,
                    };
                    let (tx, rx) = mpsc::channel();
                    // D3 + NMM-01 A2: at most `write_queue_max` jobs wait for the writer. CAS
                    // prevents transient overshoot above `write_queue_max` under concurrent bursts.
                    if ctx
                        .write_queued
                        .try_update(Ordering::AcqRel, Ordering::Acquire, |v| (v < ctx.write_queue_max).then_some(v + 1))
                        .is_err()
                    {
                        ctx.m.rejected_write_queue.fetch_add(1, Ordering::Relaxed);
                        return req.respond(write_err_resp(&WriteErr { code: 503, outcome: "rejected", msg: "overloaded: write queue full".into() }));
                    }
                    if ctx.writes.send(Job::Write(WriteReq { op, bytes, reply: tx, enq: Instant::now() })).is_err() {
                        ctx.write_queued.fetch_sub(1, Ordering::Relaxed);
                        return req.respond(write_err_resp(&WriteErr { code: 503, outcome: "rejected", msg: "shutting down".into() }));
                    }
                    match rx.recv_timeout(ctx.write_timeout) {
                        Ok(Ok(v)) => json_resp(200, &v).boxed(),
                        Ok(Err(e)) => write_err_resp(&e),
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            ctx.m.write_timeouts.fetch_add(1, Ordering::Relaxed);
                            write_err_resp(&WriteErr { code: 500, outcome: "indeterminate", msg: format!("commit still in progress after {:?}", ctx.write_timeout) })
                        }
                        // The writer dropped the reply without answering: it may have committed first.
                        Err(mpsc::RecvTimeoutError::Disconnected) => write_err_resp(&WriteErr { code: 500, outcome: "indeterminate", msg: "writer unavailable".into() }),
                    }
                }
                _ => json_resp(405, &serde_json::json!({"error": "method not allowed"})).boxed(),
            }
        }
        _ => json_resp(404, &serde_json::json!({"error": "no such route"})).boxed(),
    };
    if resp.status_code().0 >= 400 {
        ctx.m.errors.fetch_add(1, Ordering::Relaxed);
    }
    req.respond(resp)
}

pub struct Limits {
    pub queue_depth: usize,
    pub deadline: Duration,
    /// Connections served at once (0 = unlimited).
    pub max_connections: usize,
    /// Bound on each socket read or write (None = unbounded).
    pub io_timeout: Option<Duration>,
    /// Longest a PUT/DELETE waits for its group commit.
    pub write_timeout: Duration,
}

/// Warn when the descriptor limit cannot cover the connection limit (Linux: /proc/self/limits).
fn check_nofile(max_connections: usize) {
    let Ok(l) = std::fs::read_to_string("/proc/self/limits") else { return };
    let soft = l.lines().find(|x| x.starts_with("Max open files")).and_then(|x| x.split_whitespace().nth(3)).and_then(|v| v.parse::<usize>().ok());
    if let Some(soft) = soft {
        // One descriptor per served connection, 65 for the rejection path, plus store,
        // index and runtime files.
        let need = max_connections.saturating_add(65 + 256);
        if max_connections == 0 || soft < need {
            elog!("nmm serve: warning: open-file limit {soft} may not cover max-connections {max_connections} (need about {need}); accept errors will back off");
        }
    }
}

/// Cheap metrics for frequent polling (Phase 1.6): sequence numbers, maintenance debt, write
/// attribution and phase timers. No store or index scan.
fn lite_metrics(ctx: &Ctx) -> String {
    let g = |a: &AtomicU64| a.load(Ordering::Relaxed);
    let mm = &ctx.mm;
    let mut s = String::new();
    s += &format!("nmm_lite_store_seq {}\nnmm_lite_index_seq {}\nnmm_lite_commits_total {}\nnmm_lite_put_total {}\n", ctx.store.seq(), ctx.index.indexed_seq(), g(&ctx.commits), g(&ctx.m.puts));
    s += &format!(
        "nmm_write_wait_seconds_sum {}\nnmm_write_wait_max_seconds {}\nnmm_write_waits_total {}\nnmm_writer_maint_seconds_sum {}\nnmm_writer_maint_max_seconds {}\nnmm_writer_maint_runs_total {}\n",
        g(&mm.write_wait_us) as f64 / 1e6, g(&mm.write_wait_max_us) as f64 / 1e6, g(&mm.write_waits),
        g(&mm.writer_maint_us) as f64 / 1e6, g(&mm.writer_maint_max_us) as f64 / 1e6, g(&mm.writer_maint_runs)
    );
    s += &format!(
        "nmm_merge_debt_groups {}\nnmm_merge_debt_bytes {}\nnmm_lite_merge_total {}\nnmm_lite_gc_deferred {}\nnmm_lite_maintenance_errors_total {}\n",
        g(&mm.merge_debt_groups), g(&mm.merge_debt_bytes), g(&mm.merges), g(&mm.gc_deferred), g(&mm.errors)
    );
    s += &format!(
        "nmm_merge_stale_groups_total {}\nnmm_merge_prepare_seconds_sum {}\nnmm_merge_prepare_max_seconds {}\nnmm_merge_skipped_space_total {}\nnmm_merge_reserved_bytes {}\nnmm_commits_since_merge {}\n",
        g(&mm.merge_stale_groups), g(&mm.merge_prepare_us) as f64 / 1e6, g(&mm.merge_prepare_max_us) as f64 / 1e6,
        g(&mm.merge_skipped_space), g(&ctx.budget.reserved), g(&mm.commits_since_merge)
    );
    for (c, b, f) in nmm_core::iostat::snapshot() {
        s += &format!("nmm_io_write_bytes_total{{cat=\"{}\"}} {b}\nnmm_io_write_files_total{{cat=\"{}\"}} {f}\n", c.name(), c.name());
    }
    for (o, k, b) in nmm_index::iodir::kind_stats() {
        s += &format!("nmm_io_tantivy_bytes_total{{origin=\"{o}\",kind=\"{k}\"}} {b}\n");
    }
    for (p, sum, n, max) in nmm_core::iostat::timers() {
        s += &format!(
            "nmm_phase_seconds_sum{{phase=\"{}\"}} {}\nnmm_phase_count{{phase=\"{}\"}} {n}\nnmm_phase_max_seconds{{phase=\"{}\"}} {}\n",
            p.name(), sum as f64 / 1e6, p.name(), p.name(), max as f64 / 1e6
        );
    }
    s
}

fn maintain_once(ctx: &Ctx, maint: &Maintenance, last_ckpt: &mut u64) -> std::result::Result<(), String> {
    let t0 = Instant::now();
    let mm = &ctx.mm;
    let mut errs = Vec::new();
    // 1. One bounded merge step: prepared here, published on the writer (Phase 1.6).
    if let Err(e) = merge_step(ctx, &maint.merge) {
        errs.push(e);
    }
    // 2. Catalog checkpoint (reads only; any thread).
    let seq = ctx.store.seq();
    // Phase 1.6 (C4): by uncovered segments, not by commits. A reopen reads one footer per
    // manifest segment beyond the newest checkpoint's valid prefix; bounding that count is what
    // the checkpoint is for. Merges keep the segment count low, so commits alone no longer force
    // a full rewrite of every footer. `NMM_CKPT_POLICY=commits` restores the Phase 1.5 rule.
    let due = if ckpt_by_commits() {
        seq >= last_ckpt.saturating_add(maint.checkpoint_every)
    } else {
        ctx.store.checkpoint_uncovered() as u64 >= maint.checkpoint_every
    };
    if maint.checkpoint_every > 0 && due {
        match ctx.store.checkpoint() {
            Ok(s) => {
                *last_ckpt = s;
                mm.checkpoints.fetch_add(1, Ordering::Relaxed);
            }
            Err(e) => errs.push(format!("checkpoint: {e}")),
        }
    }
    // 3. Bounded GC. Safe concurrently with the writer: orphans younger than the grace period,
    //    the newest `keep_manifests` manifests and every pinned manifest are kept, and the GC
    //    boundary fences stale writers.
    match ctx.store.gc(&maint.gc) {
        Ok(r) => {
            mm.gc_manifests.fetch_add(r.manifests_deleted, Ordering::Relaxed);
            mm.gc_segments.fetch_add(r.orphan_segments_deleted, Ordering::Relaxed);
            mm.gc_checkpoints.fetch_add(r.checkpoints_deleted, Ordering::Relaxed);
            mm.gc_deferred.store(r.deferred, Ordering::Relaxed);
            errs.extend(r.errors.into_iter().map(|e| format!("gc: {e}")));
        }
        Err(e) => errs.push(format!("gc: {e}")),
    }
    // 4. Footprint, which also re-bases the storage budget estimate.
    match ctx.store.footprint() {
        Ok(f) => {
            mm.total_bytes.store(f.total_bytes, Ordering::Relaxed);
            mm.live_bytes.store(f.live_bytes, Ordering::Relaxed);
            mm.obsolete_bytes.store(f.obsolete_bytes, Ordering::Relaxed);
            mm.manifests.store(f.manifests, Ordering::Relaxed);
            mm.manifest_bytes.store(f.manifest_bytes, Ordering::Relaxed);
            mm.segment_files.store(f.segment_files, Ordering::Relaxed);
            ctx.budget.est_total.store(f.total_bytes, Ordering::Relaxed);
        }
        Err(e) => errs.push(format!("footprint: {e}")),
    }
    mm.runs.fetch_add(1, Ordering::Relaxed);
    mm.last_run_us.store(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
    if errs.is_empty() {
        Ok(())
    } else {
        mm.errors.fetch_add(1, Ordering::Relaxed);
        Err(errs.join("; "))
    }
}

pub fn run(store_dir: &Path, listen: &str, threads: usize, max_body: u64, limits: Limits, mut maint: Maintenance) -> Result<()> {
    let mut store = Store::open_local_writer(store_dir)?;
    // GC deletes unreferenced segments older than the grace period, and only the writer lease
    // (a transaction refuses to publish once its first upload is older than the lease) keeps that
    // from deleting the uploads of a transaction still in flight. So the lease must stay well
    // below the grace period; a shorter grace shortens the lease rather than weakening GC.
    let grace = maint.gc.grace;
    if !maint.interval.is_zero() {
        if grace < Duration::from_secs(3) {
            return Err(msg("--gc-grace-secs must be at least 3 (it must exceed the writer lease)".into()));
        }
        if grace < nmm_core::store::DEFAULT_LEASE * 3 {
            store.set_writer_lease(grace / 3);
        }
    }
    if !maint.interval.is_zero() {
        // Phase 1.6: the planner's bound needs min(segment target, --merge-max-input-bytes) >=
        // 2 x small_bytes (S-M4). The CLI exposes only the input budget, so a budget below twice
        // the default small-segment size (8 MiB) lowers the small-segment size to half the bound
        // instead of refusing to start: the budget is honoured strictly and the proof holds.
        // Default flags are unaffected (64 MiB budget, 64 MiB target).
        let bound = maint.merge.group_bound(store.config().segment_target);
        if bound < maint.merge.small_bytes.saturating_mul(2) {
            let small = (bound / 2).max(1);
            elog!("nmm: merge budget {bound} B is below 2 x small-segment size {}; small-segment size set to {small} B", maint.merge.small_bytes);
            maint.merge.small_bytes = small;
        }
        maint.merge.validate(store.config().segment_target).map_err(msg)?;
    }
    let store = Arc::new(store);
    let index = Arc::new(Index::open_or_create(&crate::index_dir(store_dir))?);
    check_nofile(limits.max_connections);
    let server = Arc::new(bind_nodelay(listen, tiny_http::ConnLimits { max_connections: limits.max_connections, io_timeout: limits.io_timeout })?);
    let stop = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGTERM, stop.clone())?;
    signal_hook::flag::register(signal_hook::consts::SIGINT, stop.clone())?;

    let budget = Arc::new(Budget {
        dir: store_dir.to_path_buf(),
        min_free_bytes: maint.min_free_bytes,
        max_store_bytes: maint.max_store_bytes,
        est_total: AtomicU64::new(store.footprint().map(|f| f.total_bytes).unwrap_or(0)),
        reserved: AtomicU64::new(0),
    });
    let rejected_storage = Arc::new(AtomicU64::new(0));
    let mm = Arc::new(MaintMetrics::default());
    let (wtx, wrx) = mpsc::channel::<Job>();
    let commits = Arc::new(AtomicU64::new(0));
    let commit_us = Arc::new(AtomicU64::new(0));
    let write_queued = Arc::new(AtomicU64::new(0));
    let writer = {
        let w = WriterCtx {
            write_queued: write_queued.clone(),
            commits: commits.clone(),
            commit_us: commit_us.clone(),
            budget: budget.clone(),
            rejected_storage: rejected_storage.clone(),
            mm: mm.clone(),
        };
        let s = store.clone();
        std::thread::Builder::new().name("nmm-writer".into()).spawn(move || writer_loop(s, wrx, w))?
    };
    let ctx = Arc::new(Ctx {
        commits: commits.clone(),
        commit_us: commit_us.clone(),
        store: store.clone(),
        index: index.clone(),
        writes: wtx,
        m: Metrics::default(),
        mm,
        budget,
        rejected_storage,
        server: server.clone(),
        max_body,
        write_timeout: limits.write_timeout,
        started: Instant::now(),
        write_queued,
        write_queue_max: threads.max(1) as u64,
    });
    let indexer = {
        let (s, ix, stop) = (store.clone(), index.clone(), stop.clone());
        std::thread::Builder::new().name("nmm-indexer".into()).spawn(move || {
            // Phase 1.6 (C2): bounded per-partition commit batching. An update (one Tantivy
            // commit per touched partition, plus its side-log fsync and meta) runs at most once
            // per `NMM_INDEX_BATCH_MS` (default 1000 ms, capped at 1000), so its fixed cost is
            // shared by every commit in the window. Freshness stays bounded by the window plus
            // one update; the side-log-before-commit order inside `update` is unchanged.
            let window = Duration::from_millis(std::env::var("NMM_INDEX_BATCH_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(1000u64).min(1000));
            let mut last = Instant::now() - window;
            while !stop.load(Ordering::Relaxed) {
                if ix.indexed_seq() < s.seq() && last.elapsed() >= window {
                    last = Instant::now();
                    if let Err(e) = ix.update(&s) {
                        elog!("nmm: index update failed: {e}");
                    }
                }
                std::thread::sleep(Duration::from_millis(if window < Duration::from_millis(200) { window.as_millis().max(1) as u64 } else { 200 }.min(200)));
            }
        })?
    };
    let maintainer = if maint.interval.is_zero() {
        None
    } else {
        let (ctx, stop, maint) = (ctx.clone(), stop.clone(), maint.clone());
        Some(std::thread::Builder::new().name("nmm-maint".into()).spawn(move || {
            let mut last_ckpt = 0u64;
            let mut next = Instant::now() + maint.interval;
            let mut debt = false;
            while !stop.load(Ordering::Relaxed) {
                if Instant::now() < next {
                    // Phase 1.6 scheduler: a merge step after `merge_every_commits` commits, or
                    // while debt remains, between full maintenance runs.
                    let by_commits = maint.merge_every_commits > 0 && ctx.mm.commits_since_merge.load(Ordering::Relaxed) >= maint.merge_every_commits;
                    if by_commits || debt {
                        debt = match merge_step(&ctx, &maint.merge) {
                            Ok(d) => d,
                            Err(e) => {
                                ctx.mm.errors.fetch_add(1, Ordering::Relaxed);
                                elog!("nmm: merge: {e}");
                                false
                            }
                        };
                    }
                    std::thread::sleep(Duration::from_millis(if debt { 10 } else { 100 }));
                    continue;
                }
                if let Err(e) = maintain_once(&ctx, &maint, &mut last_ckpt) {
                    elog!("nmm: maintenance: {e}");
                }
                // Each GC run deletes at most `max_deletes` files, but a busy writer can obsolete
                // more than that per interval (a manifest per commit). While GC reports deferred
                // work, run again after a short pause: every run stays bounded and reclamation
                // still keeps up with any sustained commit rate it can delete faster than.
                let catch_up = ctx.mm.gc_deferred.load(Ordering::Relaxed) > 0;
                next = Instant::now() + if catch_up { maint.interval.min(Duration::from_millis(200)) } else { maint.interval };
            }
        })?)
    };
    elog!("nmm: serving {} on http://{listen} (seq {}, index seq {})", store_dir.display(), store.seq(), index.indexed_seq());
    let (qtx, qrx) = mpsc::sync_channel::<(Instant, Request)>(limits.queue_depth.max(1));
    let qrx = Arc::new(std::sync::Mutex::new(qrx));
    let intake = {
        let (srv, ctx, stop) = (server.clone(), ctx.clone(), stop.clone());
        std::thread::Builder::new().name("nmm-intake".into()).spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match srv.recv_timeout(Duration::from_millis(100)) {
                    Ok(Some(req)) => {
                        ctx.m.requests.fetch_add(1, Ordering::Relaxed);
                        match qtx.try_send((Instant::now(), req)) {
                            Ok(()) => {
                                let d = ctx.m.queue_depth.fetch_add(1, Ordering::Relaxed) + 1;
                                ctx.m.queue_peak.fetch_max(d, Ordering::Relaxed);
                            }
                            Err(mpsc::TrySendError::Full((_, req))) | Err(mpsc::TrySendError::Disconnected((_, req))) => {
                                ctx.m.rejected_overload.fetch_add(1, Ordering::Relaxed);
                                ctx.m.errors.fetch_add(1, Ordering::Relaxed);
                                let _ = req.respond(write_err_resp(&WriteErr { code: 503, outcome: "rejected", msg: "overloaded: request queue full".into() }));
                            }
                        }
                    }
                    Ok(None) => {}
                    // Phase 1.5 (R-11): an error from the listener queue is not a reason to stop
                    // serving; only a stop signal ends intake.
                    Err(e) => {
                        elog!("nmm: listener error: {e}");
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
            }
            // dropping qtx lets workers drain the queue and exit
        })?
    };
    let mut workers = Vec::new();
    for i in 0..threads.max(1) {
        let (qrx, ctx) = (qrx.clone(), ctx.clone());
        let deadline = limits.deadline;
        workers.push(std::thread::Builder::new().name(format!("nmm-http-{i}")).spawn(move || loop {
            let next = qrx.lock().unwrap().recv();
            let Ok((arrived, req)) = next else { break };
            ctx.m.queue_depth.fetch_sub(1, Ordering::Relaxed);
            if arrived.elapsed() > deadline {
                ctx.m.rejected_deadline.fetch_add(1, Ordering::Relaxed);
                ctx.m.errors.fetch_add(1, Ordering::Relaxed);
                let _ = req.respond(write_err_resp(&WriteErr { code: 503, outcome: "rejected", msg: "overloaded: queueing deadline exceeded".into() }));
                continue;
            }
            if let Err(e) = handle(&ctx, req) {
                elog!("nmm: response error: {e}");
            }
        })?);
    }
    let _ = intake.join();
    for w in workers {
        let _ = w.join();
    }
    if let Some(m) = maintainer {
        let _ = m.join();
    }
    elog!("nmm: shutting down: draining writes");
    drop(ctx); // closes the write channel once workers and maintenance are gone; writer commits what is queued
    let _ = writer.join();
    let _ = indexer.join();
    if index.indexed_seq() < store.seq() {
        let _ = index.update(&store);
    }
    elog!("nmm: stopped cleanly at seq {} ({} group commits)", store.seq(), commits.load(Ordering::Relaxed));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{parse_range, ByteRange::*};

    #[test]
    fn range_header_follows_rfc_9110_single_range_semantics() {
        assert_eq!(parse_range("bytes=0-9", 100), Part(0, 10));
        assert_eq!(parse_range("bytes=90-", 100), Part(90, 10));
        assert_eq!(parse_range("bytes=95-500", 100), Part(95, 5));
        assert_eq!(parse_range("bytes=-10", 100), Part(90, 10), "suffix range is the last bytes");
        assert_eq!(parse_range("bytes=-500", 100), Part(0, 100));
        assert_eq!(parse_range("bytes=100-", 100), Unsatisfiable);
        assert_eq!(parse_range("bytes=150-160", 100), Unsatisfiable);
        assert_eq!(parse_range("bytes=-0", 100), Unsatisfiable);
        assert_eq!(parse_range("bytes=-5", 0), Unsatisfiable);
        assert_eq!(parse_range("bytes=0-", 0), Unsatisfiable);
        assert_eq!(parse_range("bytes=9-3", 100), Full, "invalid range is ignored");
        assert_eq!(parse_range("bytes=0-1,5-6", 100), Full, "multiple ranges served whole");
        assert_eq!(parse_range("items=0-1", 100), Full);
        assert_eq!(parse_range("bytes=x-1", 100), Full);
        assert_eq!(parse_range("bytes=+1-2", 100), Full);
        assert_eq!(parse_range("bytes=-", 100), Full);
    }
}
