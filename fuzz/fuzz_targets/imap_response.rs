#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| iuredesk_fuzz::imap_response(data));
