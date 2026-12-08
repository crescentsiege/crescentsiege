#![no_main]

use cs_platform::log::{log_file_name, parse_log_file_name};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    if let Ok(name) = std::str::from_utf8(bytes)
        && let Some((started, part)) = parse_log_file_name("client", name)
    {
        assert_eq!(log_file_name("client", started.assume_utc(), part), name);
    }
});
