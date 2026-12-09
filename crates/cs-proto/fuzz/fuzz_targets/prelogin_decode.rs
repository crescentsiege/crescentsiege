#![no_main]

//! The client messages a stranger may send before entering a world (states `hello`, `login`,
//! `server_select` and `ticket`): `Hello` with its version and extension lists, `Login`,
//! `CreateAccount`, the server list and world selection, and the world `Ticket`. Each body is
//! decoded at a chosen minor; a body that decodes re-encodes to the same bytes, and a `Hello`
//! goes through the server's version and extension negotiation.

use std::sync::LazyLock;

use cs_proto::{
    ClientMessage, Extension, PROTOCOL_VERSION, ProtocolVersion, SessionState, StateCheck,
    check_client_state, client_message_info, shared_extensions,
};
use libfuzzer_sys::fuzz_target;

const PRE_WORLD: [SessionState; 4] = [
    SessionState::Hello,
    SessionState::Login,
    SessionState::ServerSelect,
    SessionState::Ticket,
];

static IDS: LazyLock<Vec<u16>> = LazyLock::new(|| {
    ClientMessage::IDS
        .iter()
        .copied()
        .filter(|&id| {
            client_message_info(id)
                .is_some_and(|info| info.states.iter().any(|state| PRE_WORLD.contains(state)))
        })
        .collect()
});

/// A server's operator extension list, as `HelloOk` would answer from it.
static SERVER_EXTENSIONS: LazyLock<Vec<Extension>> = LazyLock::new(|| {
    ["fuzz.alpha", "fuzz.beta"]
        .into_iter()
        .map(|name| Extension {
            name: name.to_owned(),
            version: ProtocolVersion { major: 1, minor: 3 },
        })
        .collect()
});

fuzz_target!(|data: &[u8]| {
    let [id_lo, id_hi, minor, body @ ..] = data else {
        return;
    };
    // A pre-world ID as itself (so named seeds keep their meaning), any other as an index.
    let id = u16::from_le_bytes([*id_lo, *id_hi]);
    let id = if IDS.contains(&id) {
        id
    } else {
        let Some(&id) = IDS.get(usize::from(id) % IDS.len().max(1)) else {
            return;
        };
        id
    };
    // The negotiated minor is at most the server's; one above it is what a newer client sends.
    let minor = u16::from(*minor) % (PROTOCOL_VERSION.minor + 2);
    for state in PRE_WORLD {
        let check = check_client_state(id, state, false);
        assert!(matches!(check, StateCheck::Accept | StateCheck::ProtocolError));
    }
    let Ok(message) = ClientMessage::decode(id, body, minor) else {
        return;
    };
    assert_eq!(message.id(), id);
    let encoded = message.encode(minor).expect("a decoded message re-encodes");
    assert_eq!(encoded, body, "{id:#06x} is not canonical at minor {minor}");
    assert!(
        body.len() <= message.max_body_len(),
        "{id:#06x} exceeds its bound"
    );
    if let ClientMessage::Hello(hello) = message {
        if let Ok(version) = PROTOCOL_VERSION.negotiate(hello.protocol) {
            assert_eq!(version.major, PROTOCOL_VERSION.major);
            assert!(version.minor <= PROTOCOL_VERSION.minor);
        }
        if let Ok(shared) = shared_extensions(&SERVER_EXTENSIONS, &hello.extensions) {
            assert!(shared.len() <= SERVER_EXTENSIONS.len());
        }
    }
});
