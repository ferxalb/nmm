//! Manifest decoding: never panics; a decoded manifest re-encodes to a decodable manifest.
#![no_main]
use nmm_core::manifest;
libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    if let Ok(m) = manifest::decode(data) {
        let again =
            manifest::decode(&manifest::encode(&m)).expect("re-encoded manifest must decode");
        assert_eq!(again.seq, m.seq);
        assert_eq!(again.segments.len(), m.segments.len());
    }
});
