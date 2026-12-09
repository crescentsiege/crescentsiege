#![no_main]

//! A stranger's whole conversation before entering a world, through the login listener's real
//! connection and session code on the in-process harness (`Harness::play_wire_script`; its module
//! documentation gives the script format): `Hello` version and extension negotiation, `Login`,
//! `CreateAccount` with open registration, the server list, world selection, and the world
//! ticket's redemption on a second connection. The server must never panic, must always send
//! frames a client can read, and must finish every connection the client closes.
//!
//! One server serves the whole run; each input connects from an address of its own, so the
//! per-address limits start afresh, and leaves no connection or world ticket behind.

use std::net::SocketAddr;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU32, Ordering};

use cs_server::server::Harness;
use libfuzzer_sys::fuzz_target;
use tokio::runtime::Runtime;

#[path = "../../tests/support/synthetic_release.rs"]
#[allow(dead_code)]
mod synthetic_release;

struct Realm {
    runtime: Runtime,
    harness: Harness,
    _release: synthetic_release::SyntheticRelease,
}

static REALM: LazyLock<Realm> = LazyLock::new(|| {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a current-thread runtime");
    let release = synthetic_release::build(&[]);
    let harness = runtime.block_on(async {
        let config = Harness::wire_script_config(&release.root, synthetic_release::REALM)
            .expect("the wire-script configuration");
        let harness = Harness::start(config).await.expect("the server starts");
        harness
            .seed_wire_script_account()
            .await
            .expect("the account is seeded");
        harness
    });
    Realm {
        runtime,
        harness,
        _release: release,
    }
});

static NEXT_PEER: AtomicU32 = AtomicU32::new(1);

fuzz_target!(
    // The server starts before the first input, so what start-up keeps is never charged to one.
    init: {
        LazyLock::force(&REALM);
    },
    |data: &[u8]| {
    let realm = &*REALM;
    let [_, b, c, d] = NEXT_PEER.fetch_add(1, Ordering::Relaxed).to_be_bytes();
    let from = SocketAddr::from(([10, b, c, d], 40000));
    let transcript = realm
        .runtime
        .block_on(realm.harness.play_wire_script(data, from))
        .expect("the listener is up");
    assert_eq!(transcript.invalid_server_frames, 0, "{transcript:?}");
    assert_eq!(transcript.unfinished, 0, "{transcript:?}");
    }
);
