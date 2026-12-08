#![no_main]

use cs_net::proxy::{MAX_HEADER_LEN, ProxyCommand, parse_v2_command};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok((command, consumed)) = parse_v2_command(data) {
        let min = match command {
            ProxyCommand::Local => 16,
            ProxyCommand::Forwarded(_) => 28,
        };
        assert!((min..=MAX_HEADER_LEN).contains(&consumed));
        assert_eq!(parse_v2_command(&data[..consumed]), Ok((command, consumed)));
    }
});
