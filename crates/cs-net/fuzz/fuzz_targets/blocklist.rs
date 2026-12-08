#![no_main]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use cs_net::limits::Blocklist;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let parsed = Blocklist::parse(data);
    assert!(parsed.issues.len() <= parsed.skipped);
    assert!(parsed.issues.len() <= 32);
    let lines = data.split(|&byte| byte == b'\n').count();
    assert!(parsed.list.len() + parsed.skipped <= lines);
    // Lookups of arbitrary addresses never panic, and IPv4-mapped forms agree.
    for chunk in data.chunks(16) {
        let mut octets = [0u8; 16];
        octets[..chunk.len()].copy_from_slice(chunk);
        let v6 = Ipv6Addr::from(octets);
        let _ = parsed.list.contains(IpAddr::V6(v6));
        let v4 = Ipv4Addr::new(octets[0], octets[1], octets[2], octets[3]);
        assert_eq!(
            parsed.list.contains(IpAddr::V4(v4)),
            parsed.list.contains(IpAddr::V6(v4.to_ipv6_mapped()))
        );
    }
});
