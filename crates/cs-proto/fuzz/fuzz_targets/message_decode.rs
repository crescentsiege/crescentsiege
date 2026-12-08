#![no_main]

use cs_proto::{ClientMessage, ServerMessage};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let [id_lo, id_hi, minor_lo, minor_hi, body @ ..] = data else {
        return;
    };
    let id = u16::from_le_bytes([*id_lo, *id_hi]);
    let minor = u16::from_le_bytes([*minor_lo, *minor_hi]);
    let _ = ClientMessage::decode(id, body, minor);
    let _ = ServerMessage::decode(id, body, minor);
    for &id in ClientMessage::IDS {
        let _ = ClientMessage::decode(id, body, minor);
    }
    for &id in ServerMessage::IDS {
        let _ = ServerMessage::decode(id, body, minor);
    }
});
