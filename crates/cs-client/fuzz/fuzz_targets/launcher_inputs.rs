#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    cs_client::startup::fuzz_launcher_inputs(bytes);
});
