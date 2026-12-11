//! Frame codecs: (1) decoding hostile frames into a bounded buffer never panics or writes out of
//! bounds; full and prefix decoding agree on a valid frame; (2) compress/decompress round-trips.
#![no_main]
use nmm_core::codec::{self, Codec};
libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    if data.len() < 4 {
        return;
    }
    let codec = match data[0] % 3 {
        0 => Codec::Raw,
        1 => Codec::Zstd,
        _ => Codec::ZstdGroup,
    };
    let dlen = (u16::from_le_bytes([data[1], data[2]]) as usize) * 16;
    let src = &data[4..];
    let mut full = vec![0u8; dlen];
    let ok = codec::decompress_into(codec, src, &mut full).is_ok();
    let plen = (data[3] as usize * 64).min(dlen);
    let mut pre = vec![0u8; plen];
    if ok && codec::decompress_prefix(codec, src, &mut pre).is_ok() {
        assert_eq!(
            &full[..plen],
            &pre[..],
            "prefix decode disagrees with full decode"
        );
    }
    // round trip of the raw input through the grouped zstd frame
    let mut out = Vec::new();
    if codec::compress_group(src, 3, &mut out) {
        let mut back = vec![0u8; src.len()];
        codec::decompress_into(Codec::ZstdGroup, &out, &mut back).expect("own frame decodes");
        assert_eq!(back, src);
    }
});
