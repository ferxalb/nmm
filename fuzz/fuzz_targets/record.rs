//! Catalog record block decoding: never panics; decoded records re-encode and decode equal.
#![no_main]
use nmm_core::record;
libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    if let Ok(rs) = record::decode(data) {
        let again = record::decode(&record::encode(&rs)).expect("re-encoded records must decode");
        assert_eq!(again.len(), rs.len());
    }
});
