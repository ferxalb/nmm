//! Phase 1 closure: `nmm serve` write-path and read-path regressions (D1, D2, D3).
//!
//! - D1 (S-T1): a PUT that fails after staging began, inside a group commit, is answered
//!   `aborted` and published by no one; every other PUT of the group is acknowledged and reads
//!   back byte-exact, also after a restart, and `nmm verify` is clean. On `07b6cc9` the other PUTs
//!   of the group were acknowledged while referencing the failed PUT's lost chunks.
//! - D2: `Range` follows RFC 9110 for single ranges (suffix ranges, 416, `Content-Range`).
//! - D3: at most `--threads` write jobs wait for the writer; a PUT that timed out keeps its slot
//!   until the writer takes it, and further PUTs get 503 + `Retry-After` (`rejected`).
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_nmm")
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn init(store: &Path) {
    let st = Command::new(bin()).args(["init", "--store"]).arg(store).stdout(Stdio::null()).stderr(Stdio::null()).status().unwrap();
    assert!(st.success());
}

fn start(store: &Path, extra: &[&str], fault: Option<&str>) -> (Server, u16) {
    let port = free_port();
    let mut cmd = Command::new(bin());
    cmd.args(["serve", "--store"]).arg(store).args(["--listen", &format!("127.0.0.1:{port}")]).args(extra);
    cmd.env_remove("NMM_FAULT");
    if let Some(f) = fault {
        cmd.env("NMM_FAULT", f);
    }
    let srv = Server(cmd.stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
    let t0 = Instant::now();
    while req(port, "GET", "/healthz", &[], b"").map(|r| r.status) != Some(200) {
        assert!(t0.elapsed() < Duration::from_secs(30), "server did not start");
        std::thread::sleep(Duration::from_millis(30));
    }
    (srv, port)
}

struct Resp {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Resp {
    fn header(&self, k: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v.as_str())
    }
}

fn req(port: u16, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Option<Resp> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    let mut h = format!("{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
    for (k, v) in headers {
        h.push_str(&format!("{k}: {v}\r\n"));
    }
    h.push_str("\r\n");
    s.write_all(h.as_bytes()).ok()?;
    s.write_all(body).ok()?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).ok()?;
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let mut lines = head.lines();
    let status = lines.next()?.split_whitespace().nth(1)?.parse().ok()?;
    let headers = lines.filter_map(|l| l.split_once(':').map(|(a, b)| (a.trim().to_string(), b.trim().to_string()))).collect();
    let mut body = raw[split + 4..].to_vec();
    // tiny_http uses chunked encoding for some bodies; decode it.
    let r = Resp { status, headers, body: Vec::new() };
    if r.header("Transfer-Encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked")) {
        let mut out = Vec::new();
        let mut rest = &body[..];
        loop {
            let nl = rest.windows(2).position(|w| w == b"\r\n")?;
            let n = usize::from_str_radix(std::str::from_utf8(&rest[..nl]).ok()?.trim(), 16).ok()?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(&rest[nl + 2..nl + 2 + n]);
            rest = &rest[nl + 2 + n + 2..];
        }
        body = out;
    }
    Some(Resp { body, ..r })
}

fn noise(seed: u64, n: usize) -> Vec<u8> {
    // xorshift: incompressible, deterministic
    let mut x = seed.wrapping_mul(0x9E3779B97F4A7C15) | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

fn verify_clean(store: &Path) {
    let out = Command::new(bin()).args(["verify", "--store"]).arg(store).output().unwrap();
    assert!(out.status.success(), "verify: {}", String::from_utf8_lossy(&out.stdout));
}

#[test]
fn a_put_failing_inside_a_group_commit_aborts_alone_and_the_others_read_back_exactly() {
    let d = tempfile::tempdir().unwrap();
    let st = d.path().join("s");
    init(&st);
    // The first commit stalls 1.5 s before its manifest, so the next three PUTs form one group.
    // The two identical 70 MiB PUTs exceed the 64 MiB segment target, so the first one staged
    // seals a segment mid-PUT; that publication (the 2nd `put_file`; the 1st is the stalled
    // commit's) fails with EIO and the segment is lost. On `07b6cc9` the second identical PUT
    // deduplicated against the lost segment's chunks and was acknowledged anyway.
    let fault = "store.commit.before_manifest@1=delay1500,backend.put_file.before_rename@2=eio";
    let (srv, port) = start(&st, &["--maintenance-secs", "0"], Some(fault));
    let big = noise(7, 70 << 20);
    let small = b"small object in the same group".to_vec();
    let first = std::thread::spawn(move || req(port, "PUT", "/v1/objects/ns/first", &[], b"x").unwrap().status);
    std::thread::sleep(Duration::from_millis(300));
    let mut hs = Vec::new();
    for (k, body) in [("a", big.clone()), ("b", big.clone()), ("c", small.clone())] {
        hs.push(std::thread::spawn(move || (k, body.clone(), req(port, "PUT", &format!("/v1/objects/ns/{k}"), &[], &body).unwrap())));
    }
    assert_eq!(first.join().unwrap(), 200);
    let res: Vec<_> = hs.into_iter().map(|h| h.join().unwrap()).collect();
    let check = |port: u16| {
        for (k, body, r) in &res {
            let got = req(port, "GET", &format!("/v1/objects/ns/{k}"), &[], b"").unwrap();
            if r.status == 200 {
                assert_eq!(got.status, 200, "{k}");
                assert!(got.body == *body, "{k}: acknowledged bytes differ");
            } else {
                assert_eq!(got.status, 404, "{k}: a failed PUT must not be published");
            }
        }
    };
    check(port);
    let failed: Vec<_> = res.iter().filter(|r| r.2.status != 200).collect();
    assert_eq!(failed.len(), 1, "exactly one PUT fails: {:?}", res.iter().map(|r| (r.0, r.2.status)).collect::<Vec<_>>());
    assert!(failed[0].0 == "a" || failed[0].0 == "b");
    assert_eq!(failed[0].2.status, 503);
    assert_eq!(failed[0].2.header("X-NMM-Outcome"), Some("aborted"));
    drop(srv);
    let (srv, port) = start(&st, &["--maintenance-secs", "0"], None);
    check(port);
    drop(srv);
    verify_clean(&st);
}

#[test]
fn range_requests_follow_rfc_9110() {
    let d = tempfile::tempdir().unwrap();
    let st = d.path().join("s");
    init(&st);
    let (_srv, port) = start(&st, &[], None);
    let body: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
    assert_eq!(req(port, "PUT", "/v1/objects/ns/r", &[], &body).unwrap().status, 200);
    let get = |range: &str| req(port, "GET", "/v1/objects/ns/r", &[("Range", range)], b"").unwrap();
    let r = get("bytes=-10");
    assert_eq!(r.status, 206);
    assert_eq!(r.body, &body[990..], "a suffix range returns the last bytes");
    assert_eq!(r.header("Content-Range"), Some("bytes 990-999/1000"));
    let r = get("bytes=10-19");
    assert_eq!((r.status, &r.body[..]), (206, &body[10..20]));
    assert_eq!(r.header("Content-Range"), Some("bytes 10-19/1000"));
    let r = get("bytes=995-");
    assert_eq!((r.status, &r.body[..]), (206, &body[995..]));
    let r = get("bytes=1000-");
    assert_eq!(r.status, 416);
    assert_eq!(r.header("Content-Range"), Some("bytes */1000"));
    let r = get("bytes=0-1,5-6");
    assert_eq!((r.status, r.body.len()), (200, 1000), "multiple ranges are served whole");
}

#[test]
fn timed_out_writes_keep_their_queue_slot_and_further_writes_get_503() {
    let d = tempfile::tempdir().unwrap();
    let st = d.path().join("s");
    init(&st);
    // The first commit stalls 4 s; PUTs time out after 300 ms but their jobs stay queued.
    let (srv, port) = start(&st, &["--threads", "2", "--write-timeout-ms", "300", "--maintenance-secs", "0"], Some("store.commit.before_manifest@1=delay4000"));
    let mut statuses = Vec::new();
    let mut max_depth = 0u64;
    for i in 0..8 {
        let r = req(port, "PUT", &format!("/v1/objects/ns/k{i}"), &[], format!("body {i}").as_bytes()).unwrap();
        statuses.push((r.status, r.header("X-NMM-Outcome").map(String::from), r.header("Retry-After").map(String::from)));
        let m = String::from_utf8(req(port, "GET", "/metrics", &[], b"").unwrap().body).unwrap();
        let depth: u64 = m.lines().find_map(|l| l.strip_prefix("nmm_write_queue_depth ")).map(|v| v.parse().unwrap()).unwrap_or(0);
        max_depth = max_depth.max(depth);
    }
    assert!(max_depth <= 2, "queued write jobs {max_depth} exceed --threads 2");
    let rejected = statuses.iter().filter(|s| s.0 == 503).count();
    assert!(rejected >= 4, "{statuses:?}");
    assert!(statuses.iter().filter(|s| s.0 == 503).all(|s| s.1.as_deref() == Some("rejected") && s.2.as_deref() == Some("1")), "{statuses:?}");
    assert!(statuses.iter().filter(|s| s.0 == 500).all(|s| s.1.as_deref() == Some("indeterminate")), "{statuses:?}");
    // After the stall every timed-out write commits, and new writes are accepted again.
    std::thread::sleep(Duration::from_millis(4500));
    let r = req(port, "PUT", "/v1/objects/ns/after", &[], b"after").unwrap();
    assert_eq!(r.status, 200);
    for (i, s) in statuses.iter().enumerate() {
        let got = req(port, "GET", &format!("/v1/objects/ns/k{i}"), &[], b"").unwrap();
        match s.0 {
            503 => assert_eq!(got.status, 404, "k{i}: a rejected write is never published"),
            _ => assert_eq!((got.status, got.body), (200, format!("body {i}").into_bytes()), "k{i}: a timed-out write lands once the writer resumes"),
        }
    }
    drop(srv);
    verify_clean(&st);
}
