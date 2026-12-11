//! S3 backend against an in-process S3-compatible emulator (NOT the real service: see tests/s3_real.rs).
//! The emulator implements the subset NMM uses and can inject: lost responses after the write was
//! applied (ambiguous outcomes), transient 5xx, and exposes request logs.
use nmm_core::backend::Backend;
use nmm_core::s3::{S3Backend, S3Config};
use nmm_core::store::{Selector, Store, StoreConfig};
use nmm_core::{BatchItem, Error};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Mock {
    objs: Mutex<BTreeMap<String, Vec<u8>>>,
    uploads: Mutex<BTreeMap<String, BTreeMap<u32, Vec<u8>>>>,
    /// apply the next N conditional PUTs, then drop the connection without answering
    lose_response: AtomicI64,
    /// answer the next N requests with 503 without applying them
    fail_503: AtomicI64,
    puts: AtomicI64,
    meta: Mutex<BTreeMap<String, String>>,
    multipart_completes: AtomicI64,
}

fn q(url: &str) -> (String, BTreeMap<String, String>) {
    let (p, qs) = url.split_once('?').unwrap_or((url, ""));
    let m = qs.split('&').filter(|s| !s.is_empty()).map(|kv| {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        (dec(k), dec(v))
    }).collect();
    (dec(p), m)
}
fn dec(s: &str) -> String {
    let b = s.as_bytes();
    let mut o = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() + 0 { o.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap()); i += 3; } else { o.push(b[i]); i += 1; }
    }
    String::from_utf8(o).unwrap()
}

fn serve(m: Arc<Mock>) -> String {
    let srv = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let addr = format!("http://{}", srv.server_addr().to_ip().unwrap());
    std::thread::spawn(move || {
        for mut req in srv.incoming_requests() {
            let m = m.clone();
            std::thread::spawn(move || {
                let method = req.method().as_str().to_string();
                let (path, qs) = q(req.url());
                assert!(req.headers().iter().any(|h| h.field.as_str().as_str().eq_ignore_ascii_case("authorization") && h.value.as_str().starts_with("AWS4-HMAC-SHA256 Credential=")), "unsigned request");
                let hdr = |n: &str| req.headers().iter().find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(n)).map(|h| h.value.as_str().to_string());
                let (if_none, range, wid) = (hdr("if-none-match"), hdr("range"), hdr("x-amz-meta-write-id"));
                let mut body = Vec::new();
                req.as_reader().read_to_end(&mut body).unwrap();
                if m.fail_503.fetch_sub(1, Ordering::SeqCst) > 0 {
                    let _ = req.respond(tiny_http::Response::empty(503));
                    return;
                }
                m.fail_503.fetch_add(1, Ordering::SeqCst);
                let key = path.trim_start_matches('/').to_string(); // bucket/prefix/key
                let r = |code: u16, b: Vec<u8>| tiny_http::Response::from_data(b).with_status_code(code);
                match method.as_str() {
                    "PUT" if qs.contains_key("partNumber") => {
                        let id = qs["uploadId"].clone();
                        m.uploads.lock().unwrap().get_mut(&id).unwrap().insert(qs["partNumber"].parse().unwrap(), body);
                        let _ = req.respond(r(200, vec![]).with_header(tiny_http::Header::from_bytes("ETag", format!("\"p{}\"", qs["partNumber"])).unwrap()));
                    }
                    "PUT" => {
                        m.puts.fetch_add(1, Ordering::SeqCst);
                        let mut o = m.objs.lock().unwrap();
                        if if_none.as_deref() == Some("*") && o.contains_key(&key) {
                            let _ = req.respond(r(412, b"<Error><Code>PreconditionFailed</Code></Error>".to_vec()));
                            return;
                        }
                        match &wid { Some(w) => { m.meta.lock().unwrap().insert(key.clone(), w.clone()); } None => { m.meta.lock().unwrap().remove(&key); } }
                        o.insert(key, body);
                        drop(o);
                        if if_none.is_some() && m.lose_response.fetch_sub(1, Ordering::SeqCst) > 0 {
                            return; // drop connection: applied, but the client never hears
                        }
                        m.lose_response.fetch_add(1, Ordering::SeqCst);
                        let _ = req.respond(r(200, vec![]));
                    }
                    "POST" if qs.contains_key("uploads") => {
                        let id = format!("u{}", rand::random::<u32>());
                        m.uploads.lock().unwrap().insert(id.clone(), BTreeMap::new());
                        let _ = req.respond(r(200, format!("<InitiateMultipartUploadResult><UploadId>{id}</UploadId></InitiateMultipartUploadResult>").into_bytes()));
                    }
                    "POST" => {
                        let parts = m.uploads.lock().unwrap().remove(&qs["uploadId"]).unwrap();
                        let mut all = Vec::new();
                        for (_, p) in parts { all.extend(p); }
                        m.objs.lock().unwrap().insert(key, all);
                        m.multipart_completes.fetch_add(1, Ordering::SeqCst);
                        let _ = req.respond(r(200, b"<CompleteMultipartUploadResult/>".to_vec()));
                    }
                    "DELETE" if qs.contains_key("uploadId") => {
                        m.uploads.lock().unwrap().remove(&qs["uploadId"]);
                        let _ = req.respond(r(204, vec![]));
                    }
                    "DELETE" => {
                        m.objs.lock().unwrap().remove(&key);
                        let _ = req.respond(r(204, vec![]));
                    }
                    "HEAD" => {
                        let o = m.objs.lock().unwrap();
                        match o.get(&key) {
                            Some(v) => {
                                // tiny_http would switch to chunked encoding above 32 KiB; real S3 always sends Content-Length on HEAD.
                                use std::io::Write;
                                let mut w = req.into_writer();
                                let meta = m.meta.lock().unwrap().get(&key).map(|w| format!("x-amz-meta-write-id: {w}\r\n")).unwrap_or_default();
                                let _ = write!(w, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n{meta}Connection: close\r\n\r\n", v.len());
                                let _ = w.flush();
                            }
                            None => { let _ = req.respond(tiny_http::Response::empty(404)); }
                        }
                    }
                    "GET" if qs.get("list-type").map(|s| s.as_str()) == Some("2") => {
                        let bucket = key.clone() + "/";
                        let prefix = format!("{bucket}{}", qs["prefix"]);
                        let o = m.objs.lock().unwrap();
                        let mut xml = String::from("<ListBucketResult><IsTruncated>false</IsTruncated>");
                        for k in o.keys().filter(|k| k.starts_with(&prefix) && !k[prefix.len()..].contains('/')) {
                            xml.push_str(&format!("<Contents><Key>{}</Key></Contents>", &k[bucket.len()..]));
                        }
                        xml.push_str("</ListBucketResult>");
                        let _ = req.respond(r(200, xml.into_bytes()));
                    }
                    "GET" => {
                        let o = m.objs.lock().unwrap();
                        match o.get(&key) {
                            None => { let _ = req.respond(r(404, vec![])); }
                            Some(v) => match range {
                                Some(rg) => {
                                    let (a, b) = rg.trim_start_matches("bytes=").split_once('-').unwrap();
                                    let (a, b): (usize, usize) = (a.parse().unwrap(), b.parse().unwrap());
                                    let _ = req.respond(r(206, v[a..=b.min(v.len() - 1)].to_vec()));
                                }
                                None => { let _ = req.respond(r(200, v.clone())); }
                            },
                        }
                    }
                    _ => { let _ = req.respond(r(405, vec![])); }
                }
            });
        }
    });
    addr
}

fn backend(addr: &str, prefix: &str) -> Arc<S3Backend> {
    let mut c = S3Config::new(addr, "testbucket", prefix, "AKIDEXAMPLE", "secret");
    c.multipart_threshold = 20_000;
    c.part_size = 10_000;
    c.max_attempts = 3;
    Arc::new(S3Backend::new(c).unwrap())
}

fn txt(seed: u64, n: usize) -> Vec<u8> {
    let mut x = seed | 1;
    let w = ["alpha ", "beta ", "gamma\n", "{\"role\": \"assistant\"}\n", "tool_call "];
    let mut v = Vec::new();
    while v.len() < n { x ^= x << 13; x ^= x >> 7; x ^= x << 17; v.extend_from_slice(w[(x % 5) as usize].as_bytes()); }
    v.truncate(n);
    v
}

fn cfg() -> StoreConfig {
    let mut c = StoreConfig::default();
    c.features.push("group-frames".into());
    c.policies.insert("ns".into(), nmm_core::NsPolicy { group_bytes: Some(256 << 10), ..Default::default() });
    c.segment_target = 300_000; // force several segments, incl. multipart uploads (threshold 200 KB)
    c
}

#[test]
fn store_roundtrip_over_s3_with_multipart_and_group_frames() {
    let m = Arc::new(Mock::default());
    let addr = serve(m.clone());
    let b = backend(&addr, "tenantA");
    let s = Store::init(b.clone(), cfg()).unwrap();
    let data: Vec<(String, Vec<u8>)> = (0..40).map(|i| (format!("d{}/f{i}", i % 4), txt(i, 30_000 + i as usize * 1000))).collect();
    let mut t = s.begin().unwrap();
    let items: Vec<_> = data.iter().map(|(k, v)| BatchItem { key: k, data: v, meta: vec![] }).collect();
    t.put_batch("ns", &items).unwrap();
    t.commit().unwrap();
    assert!(m.multipart_completes.load(Ordering::SeqCst) > 0, "multipart path must have been exercised");
    drop(s);
    let s2 = Store::open(backend(&addr, "tenantA")).unwrap(); // fresh process view: everything comes from the bucket
    for (k, v) in &data {
        assert_eq!(&s2.get_bytes("ns", k, Selector::Latest).unwrap(), v);
    }
    let rep = s2.verify(true).unwrap();
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    // prefix isolation: another tenant prefix in the same bucket sees nothing
    assert!(Store::open(backend(&addr, "tenantB")).is_err());
}

#[test]
fn conflicting_writers_exactly_one_wins() {
    let m = Arc::new(Mock::default());
    let addr = serve(m.clone());
    let s1 = Store::init(backend(&addr, "p"), cfg()).unwrap();
    let s2 = Store::open(backend(&addr, "p")).unwrap();
    let mut t1 = s1.begin().unwrap();
    let mut t2 = s2.begin().unwrap();
    t1.put_bytes("ns", "a", b"from writer one", vec![]).unwrap();
    t2.put_bytes("ns", "b", b"from writer two", vec![]).unwrap();
    let (r1, r2) = (t1.commit(), t2.commit());
    assert_eq!(r1.is_ok() as u8 + r2.is_ok() as u8, 1, "exactly one commit may win: {r1:?} {r2:?}");
    let loser = if r1.is_err() { r1.unwrap_err() } else { r2.unwrap_err() };
    // Phase 1.5 (R-5): losing the manifest race is a definitive abort (was `Conflict`).
    assert!(matches!(loser, Error::Aborted(_)), "{loser}");
}

#[test]
fn ambiguous_commit_response_is_resolved_by_readback() {
    let m = Arc::new(Mock::default());
    let addr = serve(m.clone());
    let s = Store::init(backend(&addr, "amb"), cfg()).unwrap();
    // The next conditional PUT (the manifest) is applied but its response is lost.
    m.lose_response.store(1, Ordering::SeqCst);
    let mut t = s.begin().unwrap();
    t.put_bytes("ns", "k", b"payload that must be acknowledged exactly once", vec![]).unwrap();
    let c = t.commit().expect("our own write found on read-back => success, not Conflict");
    assert_eq!(c.seq, 1);
    // Segment uploads happen before the manifest and are plain PUTs; only the manifest PUT is conditional.
    let s2 = Store::open(backend(&addr, "amb")).unwrap();
    assert_eq!(s2.get_bytes("ns", "k", Selector::Latest).unwrap(), b"payload that must be acknowledged exactly once");
}

#[test]
fn transient_5xx_is_retried_and_does_not_lose_or_duplicate() {
    let m = Arc::new(Mock::default());
    let addr = serve(m.clone());
    let s = Store::init(backend(&addr, "r"), cfg()).unwrap();
    m.fail_503.store(2, Ordering::SeqCst);
    let mut t = s.begin().unwrap();
    t.put_bytes("ns", "k", &txt(3, 5000), vec![]).unwrap();
    t.commit().unwrap();
    assert_eq!(Store::open(backend(&addr, "r")).unwrap().get_bytes("ns", "k", Selector::Latest).unwrap(), txt(3, 5000));
}

#[test]
fn stale_manifest_writer_cannot_overwrite() {
    let m = Arc::new(Mock::default());
    let addr = serve(m.clone());
    let b = backend(&addr, "s");
    let s = Store::init(b.clone(), cfg()).unwrap();
    // an out-of-band actor already created manifest 1
    assert!(b.create_if_absent("manifest/00000000000000000001.json", b"squatter").unwrap());
    let mut t = s.begin().unwrap();
    t.put_bytes("ns", "k", b"x", vec![]).unwrap();
    // Phase 1.5 (R-5): an occupied sequence number is a definitive abort (was `Conflict`).
    assert!(matches!(t.commit(), Err(Error::Aborted(_))));
    assert_eq!(b.get("manifest/00000000000000000001.json").unwrap(), b"squatter");
}

#[test]
fn compaction_and_gc_over_s3_preserves_snapshots() {
    let m = Arc::new(Mock::default());
    let addr = serve(m.clone());
    let b = backend(&addr, "cmp");
    let s = Store::init(b.clone(), cfg()).unwrap();
    let v1 = txt(1, 25_000);
    let v2 = txt(3, 25_000);
    let v3 = txt(5, 25_000);
    for (i, v) in [&v1, &v2, &v3].iter().enumerate() {
        let mut t = s.begin().unwrap();
        if i == 1 { t.snapshot("s1").unwrap(); }
        t.put_bytes("ns", "doc", v, vec![]).unwrap();
        t.commit().unwrap();
    }
    let rep = s.compact(&nmm_core::CompactOptions { keep_versions: Some(1), prune_deleted: true, min_sparsity: 0.0, ..Default::default() }).unwrap();
    assert!(rep.versions_pruned >= 1);
    let s2 = Store::open(backend(&addr, "cmp")).unwrap();
    assert_eq!(s2.get_bytes("ns", "doc", Selector::Latest).unwrap(), v3);
    let s1 = s2.snapshot_seq("s1").unwrap();
    assert_eq!(s2.get_bytes("ns", "doc", Selector::AsOfSeq(s1)).unwrap(), v1);
    assert!(s2.verify(true).unwrap().errors.is_empty());
}

/// Phase 1.2: ambiguous conditional-create reconciliation proves *writer identity* (via the
/// `x-amz-meta-write-id` it sent) instead of payload equality. Here another writer already created
/// the key with byte-identical content; our first attempt hits a 503 (ambiguous), the retry gets
/// 412. Payload comparison would wrongly report that *we* created it.
#[test]
fn ambiguous_create_checks_writer_identity_not_payload() {
    let m = Arc::new(Mock::default());
    let addr = serve(m.clone());
    let a = backend(&addr, "wid");
    let b = backend(&addr, "wid");
    assert!(b.create_if_absent("pin/x.json", b"same bytes").unwrap());
    m.fail_503.store(1, Ordering::SeqCst);
    assert!(!a.create_if_absent("pin/x.json", b"same bytes").unwrap(), "another writer's object must not be claimed");
    // And our own lost-response create is still recognised as ours.
    m.lose_response.store(1, Ordering::SeqCst);
    assert!(a.create_if_absent("pin/y.json", b"mine").unwrap());
}
