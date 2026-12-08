#![no_main]

use cs_audio::{PcmSource, decode::StreamDecoder};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    let Ok(mut stream) = StreamDecoder::new(bytes.into()) else {
        return;
    };
    let mut pcm = [0.0; 2048];
    for _ in 0..16 {
        if !matches!(stream.read_frames(&mut pcm), Ok(1..)) {
            break;
        }
    }
    if stream.seek_frame(0).is_ok() {
        let _ = stream.read_frames(&mut pcm);
    }
});
