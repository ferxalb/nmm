//! Segment trailer and footer parsing (the untrusted part of a segment file): never panics,
//! and offsets accepted by the trailer parser are consistent with the file length.
#![no_main]
use nmm_core::segment;
libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    let n = data.len() as u64;
    if data.len() >= 80 {
        if let Ok((entries_off, flen)) = segment::parse_trailer(&data[data.len() - 80..], n) {
            assert!(entries_off <= n && entries_off + flen == n);
            let _ = segment::parse_footer(&data[entries_off as usize..], None);
        }
    }
    let _ = segment::parse_footer(data, None);
});
