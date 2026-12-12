//! Phase 1.5 (R-11): overload behaviour of `nmm serve` at the connection level.
//!
//! - `descriptor_exhaustion_does_not_stop_the_server` is a regression test. tiny_http's accept
//!   loop ended on the first `accept()` error, for example `EMFILE` when a connection flood
//!   exhausts the process's descriptors. `nmm serve`'s intake thread then saw the error and
//!   stopped too, so the server shut down for good. It fails on the Phase 1.4 baseline
//!   (`e8eeafa`). It also covers the second way the accept thread died under the same flood:
//!   when `accept()` took the last free descriptor, splitting the socket (`try_clone`) failed
//!   with `EMFILE` and an `unwrap` panicked the thread. The process stayed up but accepted
//!   nothing more. That fails on `e7cc51a` (patch 2 only).
//! - The other tests check the Phase 1.5 limits: a connection cap answered with 503 and
//!   `Retry-After`, and an idle timeout that frees the slots of silent connections.
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// Start `nmm serve` with `extra` arguments, under `ulimit -n nofile` if given.
fn start(store: &std::path::Path, extra: &[&str], nofile: Option<u32>) -> (Server, u16) {
    let bin = env!("CARGO_BIN_EXE_nmm");
    let st = Command::new(bin).args(["init", "--store"]).arg(store).stdout(Stdio::null()).stderr(Stdio::null()).status().unwrap();
    assert!(st.success(), "nmm init failed");
    let port = free_port();
    let mut args: Vec<String> = vec!["serve".into(), "--store".into(), store.display().to_string()];
    args.extend(["--listen".into(), format!("127.0.0.1:{port}"), "--threads".into(), "4".into()]);
    args.extend(extra.iter().map(|s| s.to_string()));
    let child = match nofile {
        Some(n) => {
            let mut cmd = format!("ulimit -n {n} && exec '{bin}'");
            for a in &args {
                cmd.push_str(&format!(" '{a}'"));
            }
            Command::new("sh").args(["-c", &cmd]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap()
        }
        None => Command::new(bin).args(&args).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap(),
    };
    let mut srv = Server(child);
    let t0 = Instant::now();
    loop {
        if let Some(st) = srv.0.try_wait().unwrap() {
            panic!("server exited during startup: {st}");
        }
        if get(port, "/healthz", Duration::from_secs(2)).is_some_and(|r| r.starts_with("HTTP/1.1 200")) {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(30), "server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    (srv, port)
}

/// One request on a new connection; the response head and body, or None on timeout or error.
fn get(port: u16, path: &str, limit: Duration) -> Option<String> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).ok()?;
    s.set_read_timeout(Some(limit)).ok()?;
    s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").as_bytes()).ok()?;
    let mut out = Vec::new();
    s.read_to_end(&mut out).ok()?;
    Some(String::from_utf8_lossy(&out).into_owned())
}

#[test]
fn descriptor_exhaustion_does_not_stop_the_server() {
    // Each connection costs two descriptors (its read and write halves), so whether accept()
    // can take the last free descriptor, leaving none for the split, depends on the parity of
    // the limit. Run both parities.
    for nofile in [63, 64] {
        let d = tempfile::tempdir().unwrap();
        let (mut srv, port) = start(&d.path().join("s"), &["--maintenance-secs", "0"], Some(nofile));
        for round in 0..2 {
            // Hold far more connections than the server has descriptors for.
            let mut held = Vec::new();
            for _ in 0..120 {
                if let Ok(c) = TcpStream::connect(("127.0.0.1", port)) {
                    held.push(c);
                }
            }
            std::thread::sleep(Duration::from_millis(300));
            drop(held);
            std::thread::sleep(Duration::from_millis(300));
            let what = format!("descriptor exhaustion (limit {nofile}, round {round})");
            assert!(srv.0.try_wait().unwrap().is_none(), "server process exited after {what}");
            let t0 = Instant::now();
            loop {
                if get(port, "/healthz", Duration::from_secs(2)).is_some_and(|r| r.starts_with("HTTP/1.1 200")) {
                    break;
                }
                assert!(t0.elapsed() < Duration::from_secs(10), "server stopped serving after {what}");
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

/// One request with a body on a new connection; the whole response, or None.
fn request(port: u16, method: &str, path: &str, body: &[u8]) -> Option<String> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(30))).ok()?;
    let head = format!("{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: {}\r\n\r\n", body.len());
    s.write_all(head.as_bytes()).ok()?;
    s.write_all(body).ok()?;
    let mut out = Vec::new();
    s.read_to_end(&mut out).ok()?;
    Some(String::from_utf8_lossy(&out).into_owned())
}

fn metric(port: u16, name: &str) -> u64 {
    let r = get(port, "/metrics", Duration::from_secs(10)).expect("metrics");
    let line = r.lines().find(|l| l.split_whitespace().next() == Some(name)).unwrap_or_else(|| panic!("no metric {name}"));
    line.split_whitespace().nth(1).unwrap().parse::<f64>().unwrap() as u64
}

fn header<'a>(resp: &'a str, name: &str) -> Option<&'a str> {
    let head = resp.split("\r\n\r\n").next()?;
    head.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim()))
}

#[test]
fn connections_beyond_the_cap_get_503_with_retry_after_and_are_counted() {
    let d = tempfile::tempdir().unwrap();
    let (_srv, port) = start(&d.path().join("s"), &["--max-connections", "8"], None);
    // Wait for the startup probe connections to be released.
    let t0 = Instant::now();
    while metric(port, "nmm_http_connections_active") > 1 {
        assert!(t0.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(20));
    }
    let base_accepted = metric(port, "nmm_http_connections_accepted_total");
    // Fill every slot with silent connections.
    let held: Vec<TcpStream> = (0..8).map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap()).collect();
    let t0 = Instant::now();
    loop {
        let r = get(port, "/healthz", Duration::from_secs(5)).expect("an answer, not a hang");
        if r.starts_with("HTTP/1.1 503") {
            assert_eq!(header(&r, "Retry-After"), Some("1"), "{r}");
            assert_eq!(header(&r, "X-NMM-Outcome"), Some("rejected"), "{r}");
            assert!(r.contains("connection limit"), "{r}");
            break;
        }
        // Until the 8 held connections are registered the probe may still be served.
        assert!(t0.elapsed() < Duration::from_secs(10), "no 503 at the connection cap: {r}");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(held);
    let t0 = Instant::now();
    while !get(port, "/healthz", Duration::from_secs(5)).is_some_and(|r| r.starts_with("HTTP/1.1 200")) {
        assert!(t0.elapsed() < Duration::from_secs(10), "slots not released");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(metric(port, "nmm_http_connections_rejected_total") >= 1);
    assert!(metric(port, "nmm_http_connections_peak") <= 8);
    assert!(metric(port, "nmm_http_connections_accepted_total") >= base_accepted + 8);
}

#[test]
fn silent_connections_are_closed_after_the_io_timeout() {
    let d = tempfile::tempdir().unwrap();
    let (_srv, port) = start(&d.path().join("s"), &["--io-timeout-ms", "300", "--max-connections", "4"], None);
    let mut silent: Vec<TcpStream> = (0..4).map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap()).collect();
    let t0 = Instant::now();
    for c in &mut silent {
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut b = [0u8; 256];
        // EOF or a 408: either way the server closed it, well before 5 s.
        let _ = c.read(&mut b);
    }
    assert!(t0.elapsed() < Duration::from_secs(3), "silent connections held for {:?}", t0.elapsed());
    assert!(get(port, "/healthz", Duration::from_secs(5)).is_some_and(|r| r.starts_with("HTTP/1.1 200")));
}

#[test]
fn writes_beyond_the_storage_budget_get_507_and_reads_keep_working() {
    let d = tempfile::tempdir().unwrap();
    let (_srv, port) = start(&d.path().join("s"), &["--max-store-bytes", "200000", "--maintenance-secs", "0"], None);
    let ok = request(port, "PUT", "/v1/objects/ns/a", b"hello").unwrap();
    assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
    let big = vec![b'x'; 300_000];
    let r = request(port, "PUT", "/v1/objects/ns/b", &big).unwrap();
    assert!(r.starts_with("HTTP/1.1 507"), "{r}");
    assert_eq!(header(&r, "X-NMM-Outcome"), Some("rejected"));
    let g = request(port, "GET", "/v1/objects/ns/a", b"").unwrap();
    assert!(g.starts_with("HTTP/1.1 200") && g.ends_with("hello"), "{g}");
    assert_eq!(metric(port, "nmm_http_rejected_storage_total"), 1);
    let (_srv2, port2) = start(&d.path().join("s2"), &["--min-free-bytes", "4611686018427387904"], None);
    let r = request(port2, "PUT", "/v1/objects/ns/a", b"hello").unwrap();
    assert!(r.starts_with("HTTP/1.1 507") && r.contains("insufficient storage"), "{r}");
}

#[test]
fn maintenance_bounds_manifests_and_segments_without_losing_writes() {
    let d = tempfile::tempdir().unwrap();
    let store = d.path().join("s");
    // GC keeps every compaction predecessor for the grace period (readers that loaded it may still
    // be reading its segments), so a short grace lets the test see the steady state. The server
    // shortens the writer lease to a third of it, which keeps a short grace safe.
    let (_srv, port) = start(&store, &["--maintenance-secs", "1", "--keep-manifests", "4", "--checkpoint-every", "50", "--gc-grace-secs", "3"], None);
    let n = 300;
    for i in 0..n {
        let r = request(port, "PUT", &format!("/v1/objects/ns/k{i}"), format!("value-{i}").as_bytes()).unwrap();
        assert!(r.starts_with("HTTP/1.1 200"), "{r}");
    }
    let t0 = Instant::now();
    loop {
        let runs = metric(port, "nmm_maintenance_runs_total");
        let manifests = metric(port, "nmm_store_manifests");
        let segs = metric(port, "nmm_store_segments");
        if runs >= 2 && manifests <= 6 && segs <= 40 {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(60), "maintenance did not converge: runs {runs} manifests {manifests} segments {segs}");
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(metric(port, "nmm_merge_total") >= 1);
    assert_eq!(metric(port, "nmm_maintenance_errors_total"), 0);
    for i in 0..n {
        let g = request(port, "GET", &format!("/v1/objects/ns/k{i}"), b"").unwrap();
        assert!(g.starts_with("HTTP/1.1 200") && g.ends_with(&format!("value-{i}")), "k{i}: {g}");
    }
    assert_eq!(std::fs::read_dir(store.join("manifest")).unwrap().count() as u64, metric(port, "nmm_store_manifests"));
}

#[test]
fn commit_count_merges_bound_live_segments_between_timed_runs() {
    let d = tempfile::tempdir().unwrap();
    let store = d.path().join("s");
    // No timed run happens during the test: only the commit-count trigger can merge.
    let (_srv, port) = start(&store, &["--maintenance-secs", "3600", "--merge-every-commits", "16"], None);
    let n = 400;
    let mut max_segs = 0;
    for i in 0..n {
        let r = request(port, "PUT", &format!("/v1/objects/ns/k{i}"), format!("value-{i}").as_bytes()).unwrap();
        assert!(r.starts_with("HTTP/1.1 200"), "{r}");
        if i % 50 == 49 {
            max_segs = max_segs.max(live_segments(&store));
        }
    }
    assert!(metric(port, "nmm_merge_total") >= 1);
    assert_eq!(metric(port, "nmm_maintenance_runs_total"), 0);
    assert_eq!(metric(port, "nmm_maintenance_errors_total"), 0);
    // Without merging the newest manifest would list one segment per commit (400).
    assert!(max_segs <= 64, "live segments reached {max_segs}");
    for i in 0..n {
        let g = request(port, "GET", &format!("/v1/objects/ns/k{i}"), b"").unwrap();
        assert!(g.starts_with("HTTP/1.1 200") && g.ends_with(&format!("value-{i}")), "k{i}: {g}");
    }
}

/// Regression (Phase 1.6, found by the disk-pressure campaign on `dea6414`): a merge budget below
/// twice the default small-segment size (the Phase 1.5 disk-pressure configuration uses 2 MiB)
/// made `serve` refuse to start after the planner bound became a hard check. It must start, and
/// merge within the budget.
#[test]
fn a_small_merge_budget_starts_and_merges_within_it() {
    let d = tempfile::tempdir().unwrap();
    let store = d.path().join("s");
    let args = ["--maintenance-secs", "1", "--merge-every-commits", "4", "--merge-max-input-bytes", "2097152"];
    let (_srv, port) = start(&store, &args, None);
    for i in 0..40 {
        let r = request(port, "PUT", &format!("/v1/objects/ns/k{i}"), format!("value {i}").as_bytes()).unwrap();
        assert!(r.starts_with("HTTP/1.1 200"), "PUT {i}: {r}");
    }
    let t0 = Instant::now();
    while metric(port, "nmm_merge_total") < 1 {
        assert!(t0.elapsed() < Duration::from_secs(20), "no merge ran with a 2 MiB budget");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(metric(port, "nmm_merge_input_bytes_total") <= metric(port, "nmm_merge_total") * 2097152);
}

#[test]
fn a_grace_period_too_short_for_any_lease_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let store = d.path().join("s");
    let bin = env!("CARGO_BIN_EXE_nmm");
    assert!(Command::new(bin).args(["init", "--store"]).arg(&store).stdout(Stdio::null()).status().unwrap().success());
    let out = Command::new(bin)
        .args(["serve", "--store"])
        .arg(&store)
        .args(["--listen", &format!("127.0.0.1:{}", free_port()), "--gc-grace-secs", "1"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--gc-grace-secs"), "{}", String::from_utf8_lossy(&out.stderr));
}

/// Segments listed by the newest manifest (its file name sorts last).
fn live_segments(store: &std::path::Path) -> usize {
    let mut names: Vec<_> = std::fs::read_dir(store.join("manifest")).unwrap().map(|e| e.unwrap().file_name()).collect();
    names.sort();
    let text = std::fs::read_to_string(store.join("manifest").join(names.last().unwrap())).unwrap();
    let v: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    v["segments"].as_array().unwrap().len()
}

#[test]
fn writes_refused_for_space_are_accepted_again_once_maintenance_reclaims_it() {
    let d = tempfile::tempdir().unwrap();
    let store = d.path().join("s");
    // Merges leave their inputs obsolete for the grace period, so the footprint (live +
    // obsolete) reaches the budget before live data does; GC then frees the difference.
    let args = [
        "--max-store-bytes", "1500000", "--maintenance-secs", "1", "--gc-grace-secs", "3",
        "--merge-every-commits", "4", "--keep-manifests", "2",
    ];
    let (_srv, port) = start(&store, &args, None);
    let body = |i: usize| -> Vec<u8> { (0..10_000).map(|j| ((i * 31 + j * 7) % 251) as u8).collect() };
    let mut acked = Vec::new();
    let mut refused = false;
    for i in 0..400 {
        let r = request(port, "PUT", &format!("/v1/objects/ns/k{i}"), &body(i)).unwrap();
        if r.starts_with("HTTP/1.1 507") {
            assert_eq!(header(&r, "X-NMM-Outcome"), Some("rejected"));
            refused = true;
            break;
        }
        assert!(r.starts_with("HTTP/1.1 200"), "{r}");
        acked.push(i);
    }
    assert!(refused, "the budget was never reached");
    let t0 = Instant::now();
    loop {
        // The same size as the refused write, so only reclaimed space can admit it.
        let r = request(port, "PUT", "/v1/objects/ns/after", &body(9999)).unwrap();
        if r.starts_with("HTTP/1.1 200") {
            break;
        }
        assert!(r.starts_with("HTTP/1.1 507"), "{r}");
        assert!(t0.elapsed() < Duration::from_secs(30), "writes were never accepted again");
        std::thread::sleep(Duration::from_millis(300));
    }
    assert!(metric(port, "nmm_gc_segments_deleted_total") >= 1);
    for i in acked {
        let g = request(port, "GET", &format!("/v1/objects/ns/k{i}"), b"").unwrap();
        assert!(g.starts_with("HTTP/1.1 200"), "k{i}: {g}");
    }
}

/// Regression (Phase 1.5, found by the disk-pressure run): `eprintln!` panics when stderr cannot
/// be written. With the log on a full disk, the writer thread panicked while logging a skipped
/// merge, dropped its pending replies ("writer unavailable") and stopped all writes until a
/// restart. `/dev/full` fails every write with ENOSPC. Fails on `d4bc066`.
#[cfg(target_os = "linux")]
#[test]
fn an_unwritable_log_does_not_stop_the_writer() {
    let d = tempfile::tempdir().unwrap();
    let store = d.path().join("s");
    let bin = env!("CARGO_BIN_EXE_nmm");
    assert!(Command::new(bin).args(["init", "--store"]).arg(&store).stdout(Stdio::null()).status().unwrap().success());
    let port = free_port();
    // Every commit-count merge fails (an injected ENOSPC before its upload) and the error is
    // logged. Phase 1.6: merges are prepared, and their errors logged, on the maintenance thread;
    // the Phase 1.5 version of this test forced the error with an input limit no filesystem
    // could satisfy, which a reservation sized to the planned input no longer refuses.
    let faults: Vec<String> = (1..=64).map(|n| format!("store.merge.before_upload@{n}=err")).collect();
    let child = Command::new(bin)
        .args(["serve", "--store"])
        .arg(&store)
        .args(["--listen", &format!("127.0.0.1:{port}"), "--threads", "2", "--maintenance-secs", "3600"])
        .args(["--merge-every-commits", "2"])
        .env("NMM_FAULT", faults.join(","))
        .stdout(Stdio::null())
        .stderr(std::fs::OpenOptions::new().write(true).open("/dev/full").unwrap())
        .spawn()
        .unwrap();
    let mut srv = Server(child);
    let t0 = Instant::now();
    while !get(port, "/healthz", Duration::from_secs(2)).is_some_and(|r| r.starts_with("HTTP/1.1 200")) {
        assert!(srv.0.try_wait().unwrap().is_none(), "server exited during startup");
        assert!(t0.elapsed() < Duration::from_secs(30), "server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    for i in 0..12 {
        let r = request(port, "PUT", &format!("/v1/objects/ns/k{i}"), b"value").unwrap();
        assert!(r.starts_with("HTTP/1.1 200"), "PUT {i}: {r}");
    }
    // The merge step runs on the maintenance thread's next poll (every 100 ms).
    let t1 = Instant::now();
    while metric(port, "nmm_maintenance_errors_total") < 1 {
        assert!(t1.elapsed() < Duration::from_secs(10), "the merge error path was not reached");
        std::thread::sleep(Duration::from_millis(50));
    }
    let r = request(port, "PUT", "/v1/objects/ns/after", b"value").unwrap();
    assert!(r.starts_with("HTTP/1.1 200"), "PUT after the logged error: {r}");
}
