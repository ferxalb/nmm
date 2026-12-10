//! Real-service validation (Cloudflare R2 / S3). Skipped unless explicitly configured:
//!   NMM_S3_REAL_TESTS=1 NMM_S3_ENDPOINT=https://<acct>.r2.cloudflarestorage.com NMM_S3_BUCKET=<dedicated test bucket>
//!   AWS_ACCESS_KEY_ID / AWS_SECRET_ACCESS_KEY (token scoped to that bucket)
//! Every run writes only under a unique `nmm-test-<random>/` prefix and deletes it afterwards.
use nmm_core::backend::Backend;
use nmm_core::s3::S3Backend;
use nmm_core::store::{Selector, Store, StoreConfig};
use nmm_core::Error;
use std::sync::Arc;

fn enabled() -> bool {
    std::env::var("NMM_S3_REAL_TESTS").as_deref() == Ok("1")
}
fn prefix() -> String {
    format!("nmm-test-{:016x}", rand::random::<u64>())
}
fn cleanup(b: &S3Backend) {
    for d in ["manifest/", "seg/", ""] {
        if let Ok(ks) = b.list(d) {
            for k in ks {
                let _ = b.delete(&k);
            }
        }
    }
}

#[test]
fn real_conditional_write_semantics() {
    if !enabled() { eprintln!("SKIPPED (NMM_S3_REAL_TESTS!=1)"); return; }
    let b = S3Backend::from_env(&prefix()).unwrap();
    assert!(b.create_if_absent("manifest/a", b"one").unwrap(), "first create wins");
    assert!(!b.create_if_absent("manifest/a", b"two").unwrap(), "second create must see If-None-Match precondition fail");
    assert_eq!(b.get("manifest/a").unwrap(), b"one", "loser must not overwrite");
    // concurrent racers on one key: exactly one winner
    let b = Arc::new(b);
    let wins: usize = (0..8).map(|i| { let b = b.clone(); std::thread::spawn(move || b.create_if_absent("manifest/race", format!("w{i}").as_bytes()).unwrap()) })
        .collect::<Vec<_>>().into_iter().map(|h| h.join().unwrap() as usize).sum();
    assert_eq!(wins, 1);
    assert_eq!(b.size("manifest/a").unwrap(), 3);
    let mut buf = [0u8; 2];
    b.read_at("manifest/a", 1, &mut buf).unwrap();
    assert_eq!(&buf, b"ne");
    assert_eq!(b.list("manifest/").unwrap(), vec!["manifest/a".to_string(), "manifest/race".to_string()]);
    assert!(matches!(b.get("manifest/none"), Err(Error::NotFound(_))));
    cleanup(&b);
}

#[test]
fn real_store_roundtrip_multipart_and_two_writers() {
    if !enabled() { eprintln!("SKIPPED (NMM_S3_REAL_TESTS!=1)"); return; }
    let p = prefix();
    let mk = || {
        let mut c = nmm_core::s3::S3Config::new(&std::env::var("NMM_S3_ENDPOINT").unwrap(), &std::env::var("NMM_S3_BUCKET").unwrap(), &p,
            &std::env::var("AWS_ACCESS_KEY_ID").unwrap(), &std::env::var("AWS_SECRET_ACCESS_KEY").unwrap());
        c.multipart_threshold = 6 << 20; // real services require parts >= 5 MiB
        c.part_size = 5 << 20;
        Arc::new(S3Backend::new(c).unwrap())
    };
    let b = mk();
    let s = Store::init(b.clone(), StoreConfig::default()).unwrap();
    let mut x = 0x9e3779b97f4a7c15u64; // incompressible: forces a >12 MiB segment => multipart
    let big: Vec<u8> = (0..13 << 20).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x as u8 }).collect();
    let mut t = s.begin().unwrap();
    t.put_bytes("ns", "big", &big, vec![]).unwrap();
    t.commit().unwrap();
    let s2 = Store::open(mk()).unwrap();
    assert_eq!(s2.get_bytes("ns", "big", Selector::Latest).unwrap(), big);
    assert!(s2.verify(true).unwrap().errors.is_empty());
    // two writers racing for the next manifest: exactly one wins, the loser gets Conflict
    let (mut t1, mut t2) = (s.begin().unwrap(), s2.begin().unwrap());
    t1.put_bytes("ns", "a", b"1", vec![]).unwrap();
    t2.put_bytes("ns", "b", b"2", vec![]).unwrap();
    let (r1, r2) = (t1.commit(), t2.commit());
    assert_eq!(r1.is_ok() as u8 + r2.is_ok() as u8, 1);
    cleanup(&b);
}
