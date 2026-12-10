#![no_main]

//! The `hello_login` conversations on servers set up as the realm runs them, and as limits and
//! operators change them: the input's first byte chooses the server and what changes during
//! the script, its second byte the record where the changes happen, and the rest is a wire
//! script (`WireVariantInput`; `Harness::play_wire_script` gives the script format). It reaches
//! the branches `hello_login` leaves out: closed registration (the realm's setting), the
//! ACC-004 lockouts by account and by source, login maintenance before and after `Hello`, world 1
//! in maintenance, full or locked, or put in maintenance during the script as `cs-server world
//! status` does (SRV-031, Q-1695), and the hashing slots reserved for returning sources
//! (ACC-003, Q-1685). The server must never panic, must always send frames a client can read,
//! and must finish every connection the client closes.
//!
//! The sixteen servers start before the first input and serve the whole run; each input connects
//! from four addresses of its own (two IPv4, two IPv6 in one /64) and leaves the login limits as
//! a restart would, so it plays alike whatever ran before it. The first time a reason is seen,
//! it is printed (`hello_login_variants: first ...`), which shows which branches a run reached.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

use cs_server::server::{Harness, WireVariant, WireVariantInput, WireVariantServer};
use libfuzzer_sys::fuzz_target;
use tokio::runtime::Runtime;

#[path = "../../tests/support/synthetic_release.rs"]
#[allow(dead_code)]
mod synthetic_release;

struct Realm {
    runtime: Runtime,
    servers: Vec<WireVariantServer>,
    _release: synthetic_release::SyntheticRelease,
}

static REALM: LazyLock<Realm> = LazyLock::new(|| {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a current-thread runtime");
    let release = synthetic_release::build(&[]);
    let servers = runtime.block_on(async {
        let mut servers = Vec::with_capacity(WireVariant::COUNT);
        for flags in 0..WireVariant::COUNT {
            let variant = WireVariant::from_flags(u8::try_from(flags).expect("a flags byte"));
            assert_eq!(variant.index(), flags);
            servers.push(
                Harness::start_wire_script_variant(&release.root, synthetic_release::REALM, variant)
                    .await
                    .expect("the variant's server starts"),
            );
        }
        servers
    });
    Realm {
        runtime,
        servers,
        _release: release,
    }
});

static NEXT_INPUT: AtomicU32 = AtomicU32::new(1);

/// The reasons seen so far, with a lockout's retry and a full hashing queue's told apart.
static SEEN: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn note(answers: &[String]) {
    let mut seen = SEEN.lock().unwrap_or_else(PoisonError::into_inner);
    for answer in answers {
        let kind = match answer.strip_prefix("LoginFail(RateLimited, retry_after ") {
            Some("1)") => "LoginFail(RateLimited, busy)".to_owned(),
            Some(_) => "LoginFail(RateLimited, locked)".to_owned(),
            None => answer.clone(),
        };
        if !seen.contains(&kind) {
            eprintln!("hello_login_variants: first {kind}");
            seen.insert(kind);
        }
    }
}

fuzz_target!(
    // The servers start before the first input, so what start-up keeps is never charged to one.
    init: {
        LazyLock::force(&REALM);
    },
    |data: &[u8]| {
    let realm = &*REALM;
    let input = WireVariantInput::parse(data);
    let server = &realm.servers[input.variant.index()];
    let mut options = input.options;
    options.sources = WireVariantInput::sources(NEXT_INPUT.fetch_add(1, Ordering::Relaxed));
    let transcript = realm
        .runtime
        .block_on(server.harness.play_wire_script_with(input.script, &options))
        .expect("the listener is up");
    assert_eq!(transcript.invalid_server_frames, 0, "{transcript:?}");
    assert_eq!(transcript.unfinished, 0, "{transcript:?}");
    note(&transcript.answers);
    }
);
