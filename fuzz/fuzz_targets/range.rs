//! Range handling, differential: `read_range` and `read_fragment` on a real store (in-memory
//! backend) equal slicing the original bytes, for arbitrary (offset, length), including ranges
//! past the end and zero-length ranges.
#![no_main]
use nmm_core::store::{Selector, Store, StoreConfig};
use std::sync::{Arc, OnceLock};

struct Fixture {
    store: Store,
    data: Vec<u8>,
}
static FX: OnceLock<Fixture> = OnceLock::new();

fn fixture() -> &'static Fixture {
    FX.get_or_init(|| {
        let dir = Box::leak(Box::new(tempfile::tempdir().unwrap()));
        let backend = Arc::new(nmm_core::PowerLossBackend::new(dir.path()).unwrap());
        let mut cfg = StoreConfig::default();
        cfg.chunk = nmm_core::chunker::ChunkParams {
            min: 256,
            avg: 1024,
            max: 4096,
        };
        let store = Store::init(backend, cfg).unwrap();
        // mixed compressible / incompressible content so raw, zstd and grouped frames all occur
        let mut data = Vec::new();
        let mut x = 0x9e3779b97f4a7c15u64;
        for i in 0..400 {
            if i % 3 == 0 {
                for _ in 0..300 {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    data.push(x as u8);
                }
            } else {
                data.extend_from_slice(
                    format!("line {i}: the quick brown fox {}\n", i * 31 % 97).as_bytes(),
                );
            }
        }
        let mut t = store.begin().unwrap();
        t.put_bytes("n", "obj", &data, vec![]).unwrap();
        t.put_bytes("n", "small", b"tiny", vec![]).unwrap();
        t.commit().unwrap();
        Fixture { store, data }
    })
}

libfuzzer_sys::fuzz_target!(|input: &[u8]| {
    if input.len() < 8 {
        return;
    }
    let fx = fixture();
    let o = fx.store.head("n", "obj", Selector::Latest).unwrap();
    let off =
        u32::from_le_bytes(input[0..4].try_into().unwrap()) as u64 % (fx.data.len() as u64 + 64);
    let len = u32::from_le_bytes(input[4..8].try_into().unwrap()) as u64 % 20_000;
    let got = fx.store.read_range(&o, off, len).unwrap();
    let lo = (off as usize).min(fx.data.len());
    let hi = (off.saturating_add(len) as usize).min(fx.data.len());
    let want = if lo < hi { &fx.data[lo..hi] } else { &[][..] };
    assert_eq!(got, want, "read_range({off}, {len})");
    let expect: [u8; 16] = blake3::hash(want).as_bytes()[..16].try_into().unwrap();
    let frag = fx.store.read_fragment(&o, off, len, &expect).unwrap();
    assert_eq!(frag, want, "read_fragment({off}, {len})");
    // a wrong expected hash must still return verified bytes (fallback path)
    let frag2 = fx.store.read_fragment(&o, off, len, &[0u8; 16]).unwrap();
    assert_eq!(frag2, want);
});
