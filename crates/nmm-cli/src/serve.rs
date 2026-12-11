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

use crate::anyhow_lite::{msg, Result};
use nmm_core::store::{Selector, Store};
use nmm_index::{Index, Query};
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tiny_http::{Header, Method, Request, Response, Server};

enum WriteOp {
    Put { ns: String, key: String, body: Vec<u8>, meta: Vec<(String, String)> },
    Delete { ns: String, key: String },
}

struct WriteReq {
    op: WriteOp,
    reply: Sender<std::result::Result<serde_json::Value, String>>,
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
    queue_depth: AtomicU64,
    queue_peak: AtomicU64,
}

struct Ctx {
    commits: Arc<AtomicU64>,
    commit_us: Arc<AtomicU64>,
    store: Arc<Store>,
    index: Arc<Index>,
    writes: Sender<WriteReq>,
    m: Metrics,
    max_body: u64,
    started: Instant,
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
        _ => 500,
    }
}

/// Bind the HTTP listener with `TCP_NODELAY` (Phase 1.2). tiny_http writes response headers and a
/// body larger than its 1 KiB buffer as two separate writes; with Nagle enabled the second write
/// waits for the client's delayed ACK, adding ~40 ms to every keep-alive response over 1 KiB (all
/// search responses). Accepted sockets inherit TCP_NODELAY from the listening socket on Linux and
/// the BSDs/macOS; elsewhere this degrades to the previous behaviour.
fn bind_nodelay(listen: &str) -> Result<Server> {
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
            eprintln!("nmm serve: warning: TCP_NODELAY not set: {}", std::io::Error::last_os_error());
        }
    }
    Server::from_listener(l, None).map_err(|e| msg(format!("bind {listen}: {e}")))
}

fn writer_loop(store: Arc<Store>, rx: Receiver<WriteReq>, m: Arc<AtomicU64>, commit_us: Arc<AtomicU64>) {
    // Blocks for the first request, then drains whatever else is queued: group commit.
    while let Ok(first) = rx.recv() {
        let mut batch = vec![first];
        while let Ok(r) = rx.try_recv() {
            batch.push(r);
            if batch.len() >= 4096 {
                break;
            }
        }
        let t0 = Instant::now();
        let res = (|| -> nmm_core::Result<(Vec<std::result::Result<serde_json::Value, String>>, u64)> {
            let mut tx = store.begin()?;
            let mut per = Vec::with_capacity(batch.len());
            for r in &batch {
                per.push(match &r.op {
                    WriteOp::Put { ns, key, body, meta } => tx.put_bytes(ns, key, body, meta.clone())
                        .map(|st| serde_json::json!({"ns": ns, "key": key, "put": st}))
                        .map_err(|e| e.to_string()),
                    WriteOp::Delete { ns, key } => match store.head(ns, key, Selector::Latest) {
                        Ok(_) => tx.delete(ns, key).map(|v| serde_json::json!({"ns": ns, "key": key, "deleted_version": v})).map_err(|e| e.to_string()),
                        Err(e) => Err(e.to_string()),
                    },
                });
            }
            let c = tx.commit()?;
            Ok((per, c.seq))
        })();
        commit_us.fetch_add(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
        m.fetch_add(1, Ordering::Relaxed);
        match res {
            Ok((per, seq)) => {
                let n = batch.len();
                for (r, v) in batch.into_iter().zip(per) {
                    let _ = r.reply.send(v.map(|mut j| {
                        j["seq"] = seq.into();
                        j["group_size"] = n.into();
                        j
                    }));
                }
            }
            Err(e) => {
                for r in batch {
                    let _ = r.reply.send(Err(format!("commit failed: {e}")));
                }
            }
        }
    }
}

fn handle(ctx: &Ctx, mut req: Request) -> std::io::Result<()> {
    let (path, ps) = parse_url(req.url());
    let method = req.method().clone();
    let segs: Vec<&str> = path.trim_start_matches('/').splitn(4, '/').collect();
    let resp = match (&method, segs.as_slice()) {
        (Method::Get, ["healthz"]) => Response::from_string("ok").boxed(),
        (Method::Get, ["readyz"]) => Response::from_string(format!("ready seq={}", ctx.store.seq())).boxed(),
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
                "nmm_http_queue_depth {}\nnmm_http_queue_peak {}\nnmm_http_rejected_overload_total {}\nnmm_http_rejected_deadline_total {}\nnmm_http_rejected_busy_total {}\n",
                g(&m.queue_depth), g(&m.queue_peak), g(&m.rejected_overload), g(&m.rejected_deadline), g(&m.rejected_busy)
            );
            if let Some(st) = st {
                s += &format!("nmm_logical_bytes {}\nnmm_physical_bytes {}\nnmm_objects {}\n", st.logical_bytes_all_versions, st.physical_bytes, st.objects);
            }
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
                            let (code, off, len) = match range.as_deref().and_then(|r| r.strip_prefix("bytes=")).and_then(|r| r.split_once('-')) {
                                Some((a, b)) => {
                                    let a: u64 = a.parse().unwrap_or(0);
                                    let b: u64 = b.parse::<u64>().map(|b| b + 1).unwrap_or(o.size).min(o.size);
                                    (206, a, b.saturating_sub(a))
                                }
                                None => (200, 0, o.size),
                            };
                            let body = if *m == Method::Head { Ok(Vec::new()) } else { ctx.store.read_range(&o, off, len) };
                            ctx.m.get_us.fetch_add(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
                            match body {
                                Ok(b) => {
                                    ctx.m.bytes_out.fetch_add(b.len() as u64, Ordering::Relaxed);
                                    Response::from_data(b).with_status_code(code)
                                        .with_header(Header::from_bytes("ETag", format!("\"{}\"", o.root.to_hex())).unwrap())
                                        .with_header(Header::from_bytes("X-NMM-Version", o.version.to_string()).unwrap())
                                        .boxed()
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
                            return req.respond(json_resp(413, &serde_json::json!({"error": "body too large"})));
                        }
                        let mut body = Vec::new();
                        let n = req.as_reader().take(ctx.max_body + 1).read_to_end(&mut body)?;
                        if n as u64 > ctx.max_body {
                            return req.respond(json_resp(413, &serde_json::json!({"error": "body too large"})));
                        }
                        ctx.m.bytes_in.fetch_add(n as u64, Ordering::Relaxed);
                        let meta = req.headers().iter().find(|h| h.field.equiv("Content-Type"))
                            .map(|h| vec![("content-type".to_string(), h.value.as_str().to_string())]).unwrap_or_default();
                        WriteOp::Put { ns, key, body, meta }
                    } else {
                        WriteOp::Delete { ns, key }
                    };
                    let (tx, rx) = mpsc::channel();
                    if ctx.writes.send(WriteReq { op, reply: tx }).is_err() {
                        return req.respond(json_resp(503, &serde_json::json!({"error": "shutting down"})));
                    }
                    match rx.recv() {
                        Ok(Ok(v)) => json_resp(200, &v).boxed(),
                        Ok(Err(e)) => json_resp(if e.contains("not found") { 404 } else if e.contains("invalid") { 400 } else { 500 }, &serde_json::json!({"error": e})).boxed(),
                        Err(_) => json_resp(503, &serde_json::json!({"error": "writer unavailable"})).boxed(),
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
}

pub fn run(store_dir: &Path, listen: &str, threads: usize, max_body: u64, limits: Limits) -> Result<()> {
    let store = Arc::new(Store::open_local_writer(store_dir)?);
    let index = Arc::new(Index::open_or_create(&crate::index_dir(store_dir))?);
    let server = Arc::new(bind_nodelay(listen)?);
    let stop = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGTERM, stop.clone())?;
    signal_hook::flag::register(signal_hook::consts::SIGINT, stop.clone())?;

    let (wtx, wrx) = mpsc::channel::<WriteReq>();
    let commits = Arc::new(AtomicU64::new(0));
    let commit_us = Arc::new(AtomicU64::new(0));
    let writer = {
        let (s, c, cu) = (store.clone(), commits.clone(), commit_us.clone());
        std::thread::Builder::new().name("nmm-writer".into()).spawn(move || writer_loop(s, wrx, c, cu))?
    };
    let ctx = Arc::new(Ctx { commits: commits.clone(), commit_us: commit_us.clone(), store: store.clone(), index: index.clone(), writes: wtx, m: Metrics::default(), max_body, started: Instant::now() });
    let indexer = {
        let (s, ix, stop) = (store.clone(), index.clone(), stop.clone());
        std::thread::Builder::new().name("nmm-indexer".into()).spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                if ix.indexed_seq() < s.seq() {
                    if let Err(e) = ix.update(&s) {
                        eprintln!("nmm: index update failed: {e}");
                    }
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        })?
    };
    eprintln!("nmm: serving {} on http://{listen} (seq {}, index seq {})", store_dir.display(), store.seq(), index.indexed_seq());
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
                                let _ = req.respond(json_resp(503, &serde_json::json!({"error": "overloaded: request queue full"})));
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(e) => {
                        eprintln!("nmm: accept error: {e}");
                        break;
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
                let _ = req.respond(json_resp(503, &serde_json::json!({"error": "overloaded: queueing deadline exceeded"})));
                continue;
            }
            if let Err(e) = handle(&ctx, req) {
                eprintln!("nmm: response error: {e}");
            }
        })?);
    }
    let _ = intake.join();
    for w in workers {
        let _ = w.join();
    }
    eprintln!("nmm: shutting down: draining writes");
    drop(ctx); // closes the write channel once workers are gone; writer commits what is queued
    let _ = writer.join();
    let _ = indexer.join();
    if index.indexed_seq() < store.seq() {
        let _ = index.update(&store);
    }
    eprintln!("nmm: stopped cleanly at seq {} ({} group commits)", store.seq(), commits.load(Ordering::Relaxed));
    Ok(())
}
