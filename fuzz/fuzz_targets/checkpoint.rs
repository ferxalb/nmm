//! Side-table checkpoint parser (nmm-index side.rs): every input is rejected or validates into a
//! table whose every accessor stays in bounds (INVARIANTS I-IX3).
#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    let _ = nmm_index::fuzz_api::checkpoint(data);
});
