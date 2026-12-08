#![no_main]

use cs_proto::{Direction, FrameLimits, FrameReader};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&config, frames)) = data.split_first() else {
        return;
    };
    let direction = if config & 1 == 0 {
        Direction::ClientToServer
    } else {
        Direction::ServerToClient
    };
    let limit = FrameLimits::default().limit(direction, config & 2 != 0);
    let mut reader = FrameReader::new(direction, limit);
    let width = usize::from(config >> 2) + 1;
    for mut chunk in frames.chunks(width) {
        while !chunk.is_empty() {
            match reader.read(&mut chunk) {
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => return,
            }
        }
    }
});
