//! Phase 1.5 (R-11): overload behaviour of `nmm serve` at the connection level.
//!
//! - `descriptor_exhaustion_does_not_stop_the_server` is a regression test. tiny_http's accept
//!   loop ended on the first `accept()` error, for example `EMFILE` when a connection flood
//!   exhausts the process's descriptors. `nmm serve`'s intake thread then saw the error and
//!   stopped too, so the server shut down for good. It fails on the Phase 1.4 baseline
//!   (`e8eeafa`).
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
    let d = tempfile::tempdir().unwrap();
    let (mut srv, port) = start(&d.path().join("s"), &[], Some(64));
    // Hold far more connections than the server has descriptors for.
    let mut held = Vec::new();
    for _ in 0..120 {
        if let Ok(c) = TcpStream::connect(("127.0.0.1", port)) {
            held.push(c);
        }
    }
    std::thread::sleep(Duration::from_millis(500));
    drop(held);
    std::thread::sleep(Duration::from_millis(500));
    assert!(srv.0.try_wait().unwrap().is_none(), "server process exited after descriptor exhaustion");
    let t0 = Instant::now();
    loop {
        if get(port, "/healthz", Duration::from_secs(2)).is_some_and(|r| r.starts_with("HTTP/1.1 200")) {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(10), "server stopped serving after descriptor exhaustion");
        std::thread::sleep(Duration::from_millis(100));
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
    let (_srv, port) = start(&store, &["--maintenance-secs", "1", "--keep-manifests", "4", "--checkpoint-every", "50"], None);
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
