#![no_main]
// T-PKG-100: the CSB container reader never panics on any input.
use cs_formats::csb::Csb;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let kind = data.first().copied().unwrap_or(b'T');
    if let Ok(file) = Csb::parse(data, kind) {
        for (tag, _) in file.sections() {
            if let Some(mut section) = file.get(tag) {
                let _ = section.count_min(1 << 20, 4);
                let _ = section.str();
                let _ = section.f32s::<3>();
                let _ = section.finish();
            }
        }
    }
});
