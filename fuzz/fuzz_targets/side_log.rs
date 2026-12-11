//! Side-log replay: one-shot and streaming (split) replay must agree on validity and contents.
#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    if data.len() < 2 {
        return;
    }
    let split = u16::from_le_bytes([data[0], data[1]]) as usize;
    let _ = nmm_index::fuzz_api::side_log(&data[2..], split);
});
