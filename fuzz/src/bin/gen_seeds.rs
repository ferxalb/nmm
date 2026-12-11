//! Seed corpora for the fuzz targets, produced by the real engine (not hand-written bytes):
//! a small store and index with eager checkpoints. Usage: gen_seeds OUT_DIR
use nmm_core::store::{Store, StoreConfig};
use std::fs;
use std::path::Path;

fn main() {
    let out = std::env::args().nth(1).expect("usage: gen_seeds OUT_DIR");
    let out = Path::new(&out);
    let d = tempfile::tempdir().unwrap();
    Store::init_local(d.path(), StoreConfig::default()).unwrap();
    let s = Store::open_local_writer(d.path()).unwrap();
    for r in 0..3 {
        let mut t = s.begin().unwrap();
        for f in 0..4 {
            let body: String = (0..40)
                .map(|i| format!("fn f{i}() {{ log(\"round {r} file {f} item {i}\"); }}\n"))
                .collect();
            t.put_bytes("a", &format!("f{f}.rs"), body.as_bytes(), vec![])
                .unwrap();
        }
        t.commit().unwrap();
    }
    let mut ix = nmm_index::Index::open_or_create(&d.path().join("index")).unwrap();
    ix.ckpt_policy = nmm_index::CheckpointPolicy {
        min_tail: 0,
        max_tail: 0,
    };
    ix.update(&s).unwrap();
    let copy_matching = |dir: &Path, pred: &dyn Fn(&str) -> bool, target: &str| {
        let t = out.join(target);
        fs::create_dir_all(&t).unwrap();
        for e in fs::read_dir(dir).unwrap().flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if pred(&n) && e.path().is_file() {
                fs::copy(e.path(), t.join(&n)).unwrap();
            }
        }
    };
    copy_matching(
        &d.path().join("index/ns/a"),
        &|n| n.ends_with(".ckpt"),
        "checkpoint",
    );
    // side log seeds: two-byte split prefix + log bytes
    let log = fs::read(d.path().join("index/ns/a/frags.log")).unwrap();
    fs::create_dir_all(out.join("side_log")).unwrap();
    for (i, cut) in [0u16, 17, 300, 4096].iter().enumerate() {
        let mut v = cut.to_le_bytes().to_vec();
        v.extend_from_slice(&log[..log.len().min(3000)]);
        fs::write(out.join("side_log").join(format!("seed{i}")), v).unwrap();
    }
    copy_matching(&d.path().join("manifest"), &|_| true, "manifest");
    copy_matching(&d.path().join("seg"), &|_| true, "segment");
    // record blocks: decode-encode round trip of a real commit's records is not exposed, so seed
    // with the tail of a segment (the records block region) and the whole small segments.
    copy_matching(&d.path().join("seg"), &|_| true, "record");
    fs::create_dir_all(out.join("codec")).unwrap();
    let mut frame = Vec::new();
    let text: Vec<u8> = (0..2000)
        .flat_map(|i| format!("row {i} value {}\n", i * 7).into_bytes())
        .collect();
    if nmm_core::codec::compress_group(&text, 3, &mut frame) {
        let dl = (text.len() / 16) as u16;
        let mut v = vec![2u8, dl as u8, (dl >> 8) as u8, 4];
        v.extend_from_slice(&frame);
        fs::write(out.join("codec/zstd"), v).unwrap();
    }
    fs::create_dir_all(out.join("range")).unwrap();
    for (i, (o, l)) in [(0u32, 100u32), (1000, 5000), (90_000, 9000), (5, 0)]
        .iter()
        .enumerate()
    {
        let mut v = o.to_le_bytes().to_vec();
        v.extend_from_slice(&l.to_le_bytes());
        fs::write(out.join("range").join(format!("seed{i}")), v).unwrap();
    }
    println!("seeds written to {}", out.display());
}
