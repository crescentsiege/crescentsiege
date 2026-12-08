#![no_main]

use libfuzzer_sys::fuzz_target;

// Share the parser source without pulling the GPU stack into the fuzz project.
#[allow(dead_code)]
#[path = "../../../cs-engine/src/capture/model.rs"]
mod capture_model;

fuzz_target!(|data: &[u8]| {
    let _ = capture_model::parse(data);
});
