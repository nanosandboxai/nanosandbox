//! Virtiofs file activity datagrams from the VMM into the host's parser.
#![no_main]
use libfuzzer_sys::fuzz_target;
use nanosb_monitor::fsaudit::FsAuditParser;
use std::collections::HashMap;

fuzz_target!(|data: &[u8]| {
    let mut p = FsAuditParser::new(HashMap::from([
        ("/dev/root".to_string(), "/".to_string()),
        ("mount0".to_string(), "/work".to_string()),
    ]));
    let mut out = Vec::new();
    // Each fuzz input is one datagram, and also a stream of them split on 0xFF.
    p.push(data, &mut out);
    for d in data.split(|&b| b == 0xFF) {
        p.push(d, &mut out);
    }
});
