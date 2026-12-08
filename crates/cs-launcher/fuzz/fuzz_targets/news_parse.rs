#![no_main]

use cs_launcher::news;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = news::parse(data);
});
