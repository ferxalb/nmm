//! Regression (Phase 1.4, P1-C finding H1): a burst of new keep-alive connections must all be
//! served while every one of them stays open.
//!
//! tiny_http 0.12.0 hands each accepted connection to its thread pool as one long-lived task.
//! Its `TaskPool::spawn` queued the task whenever *any* pool thread was counted as waiting,
//! including threads that had already been woken for an earlier task and had not yet taken
//! it. In a burst, more tasks were queued than there were threads to run them, so some
//! connections were not read until another connection closed. Under the open-loop load test
//! that showed up as single requests taking the full 30 s of a run. The vendored copy in
//! `third_party/tiny_http` queues a task only when there are more waiting threads than queued
//! tasks.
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
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn start(store: &std::path::Path) -> (Server, u16) {
    let bin = env!("CARGO_BIN_EXE_nmm");
    let st = Command::new(bin)
        .args(["init", "--store"])
        .arg(store)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(st.success(), "nmm init failed");
    let port = free_port();
    let child = Command::new(bin)
        .args(["serve", "--store"])
        .arg(store)
        .args(["--listen", &format!("127.0.0.1:{port}"), "--threads", "8"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let srv = Server(child);
    let t0 = Instant::now();
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(
            t0.elapsed() < Duration::from_secs(30),
            "server did not start"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    (srv, port)
}

/// Read one HTTP response's head (up to the blank line) within `limit`; false on timeout.
fn answered_within(s: &mut TcpStream, limit: Duration) -> bool {
    s.set_read_timeout(Some(limit)).unwrap();
    let mut buf = Vec::new();
    let mut b = [0u8; 1024];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        match s.read(&mut b) {
            Ok(0) | Err(_) => return false,
            Ok(n) => buf.extend_from_slice(&b[..n]),
        }
    }
    buf.starts_with(b"HTTP/1.1 200")
}

#[test]
fn a_burst_of_keep_alive_connections_is_served_while_all_stay_open() {
    let dir = tempfile::tempdir().unwrap();
    let (_srv, port) = start(&dir.path().join("s"));
    // Before the fix this stranded 4 of 8 connections in round 0. The defect is timing-dependent
    // (14 of 80 rounds across burst sizes in bench-results/p1.4/h1-conn-burst.txt), hence the
    // repeated rounds at two sizes.
    for round in 0..5 {
        for conns in [8usize, 64] {
            let mut socks: Vec<TcpStream> = (0..conns)
                .map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap())
                .collect();
            for s in &mut socks {
                s.write_all(b"GET /healthz HTTP/1.1\r\nHost: x\r\nConnection: keep-alive\r\n\r\n")
                    .unwrap();
            }
            let t0 = Instant::now();
            let stranded: Vec<usize> = socks
                .iter_mut()
                .enumerate()
                .filter_map(|(i, s)| {
                    let left = Duration::from_secs(3)
                        .saturating_sub(t0.elapsed())
                        .max(Duration::from_millis(10));
                    (!answered_within(s, left)).then_some(i)
                })
                .collect();
            assert!(
                stranded.is_empty(),
                "round {round}, {conns} connections: {} not served while the others stayed open: {stranded:?}",
                stranded.len()
            );
            drop(socks);
            std::thread::sleep(Duration::from_millis(300));
        }
    }
}
