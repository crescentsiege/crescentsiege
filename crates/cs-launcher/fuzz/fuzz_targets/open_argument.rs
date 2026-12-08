#![no_main]

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;

use cs_launcher::instance::OpenRequest;
use libfuzzer_sys::fuzz_target;

// The argument a desktop entry's `%u` or the OS passes: a path, a `file:` URL
// or a `csrealm:` link (LCH-010). Any bytes must be refused without a panic.
fuzz_target!(|data: &[u8]| {
    let _ = OpenRequest::from_argument(Some(OsStr::from_bytes(data)));
});
