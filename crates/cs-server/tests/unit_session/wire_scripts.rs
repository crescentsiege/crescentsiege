//! The `hello_login` fuzz target's named seeds (`fuzz/corpus/hello_login/script_*`), replayed on
//! the server the target runs ([`Harness::wire_script_config`]): each is a stranger's
//! conversation before entering a world, written from real encoded messages, and each gets the
//! answers its name promises. Crashes the target finds are kept beside them as regression
//! scripts, and replayed here too (TST-003, TST-044).

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::path::Path;

use cs_bot::proto::{
    CreateAccount, Login, PROTOCOL_VERSION, SelectServer, ServerListRequest, server_message_info,
};
use cs_server::server::{
    WIRE_SCRIPT_ACCOUNT, WIRE_SCRIPT_EXTENSION_ID, WIRE_SCRIPT_PASSWORD, WIRE_SCRIPT_WORLD,
    WIRE_VARIANT_ACCOUNT_FAIL_LIMIT, WIRE_VARIANT_IP_FAIL_LIMIT, WireFlags, WireTranscript, WireVariantInput,
    WireVariantServer,
};

use super::*;

/// Server message names, as a reader of the transcript sees them.
fn names(ids: &[u16]) -> Vec<&'static str> {
    ids.iter()
        .map(|&id| {
            if id == WIRE_SCRIPT_EXTENSION_ID {
                "fuzz.echo"
            } else {
                server_message_info(id).map_or("?", |info| info.name)
            }
        })
        .collect()
}

/// What each named seed gets, connection by connection.
fn expected(script: &str) -> Option<Vec<Vec<&'static str>>> {
    const OK: &str = "HelloOk";
    const BYE: &str = "Disconnect";
    let ticket = vec![OK, "LoginOk", "WorldTicket", BYE];
    Some(match script {
        // A valid conversation: registration, login, the list, a ticket, and its redemption.
        "script_create_account" => vec![vec![OK, "CreateAccountResult"]],
        "script_create_account_then_login" => vec![vec![OK, "CreateAccountResult", "LoginOk", "ServerList"]],
        "script_login_list_select_ticket" => vec![
            vec![OK, "LoginOk", "ServerList", "WorldTicket", BYE],
            vec![OK, "CharacterList"],
        ],
        "script_ticket_then_character_select" => vec![
            ticket,
            vec![
                OK,
                "CharacterList",
                "CreateCharacterResult",
                "DeleteCharacterResult",
                BYE,
            ],
        ],
        "script_ticket_reused" => vec![ticket, vec![OK, "CharacterList"], vec![OK, BYE]],
        "script_login_wrong_password" | "script_login_unknown_account" => vec![vec![OK, "LoginFail"]],
        "script_select_unknown_world" => vec![vec![OK, "LoginOk", BYE]],
        // Version, realm and extension negotiation (VER-001 to VER-007).
        "script_hello_major_two" | "script_hello_wrong_realm" => vec![vec!["HelloReject", BYE]],
        "script_hello_newer_minor" => vec![vec![OK, "Pong"]],
        "script_hello_extensions_echo" => vec![vec![OK, "fuzz.echo", BYE]],
        "script_hello_extension_other_major" | "script_hello_twice" => vec![vec![OK, BYE]],
        // Messages out of their phase are protocol errors (MSG-003, SES-030), including a
        // login sent before `HelloOk` was read.
        "script_extension_before_hello"
        | "script_login_before_hello"
        | "script_raw_oversize_frame"
        | "script_raw_proxy_signature" => vec![vec![BYE]],
        "script_character_select_before_ticket"
        | "script_forged_ticket"
        | "script_short_ticket"
        | "script_ticket_on_login_role"
        | "script_in_world_request_before_login"
        | "script_select_before_login"
        | "script_world_role_login" => vec![vec![OK, BYE]],
        // A peer's `Disconnect` is answered by closing, without a frame.
        "script_ping_pong_disconnect" => vec![vec![OK, "Pong"]],
        _ => return None,
    })
}

/// TST-003, TST-044: every named `hello_login` seed plays to the end on the wire-script server
/// with readable server frames, no wait for an answer that never comes, and every connection
/// finished, and every `script_` seed gets exactly the answers [`expected`] lists.
#[tokio::test]
async fn tst_003_hello_login_seeds_replay_with_their_answers() {
    let _timed = Timed::start("hello_login_seeds");
    let release = synthetic_release::build(&[]);
    let config = Harness::wire_script_config(&release.root, REALM).unwrap();
    let harness = Harness::start(config).await.unwrap();
    harness.seed_wire_script_account().await.unwrap();
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/corpus/hello_login");
    let mut scripts: Vec<_> = std::fs::read_dir(corpus)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            name.starts_with("script_") || name.starts_with("regression_")
        })
        .collect();
    scripts.sort();
    assert!(scripts.len() >= 20, "{scripts:?}");
    for (index, path) in scripts.iter().enumerate() {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let from = SocketAddr::from(([198, 18, 0, u8::try_from(index + 1).unwrap()], 40000));
        let transcript: WireTranscript = timeout(
            WATCHDOG,
            harness.play_wire_script(&std::fs::read(path).unwrap(), from),
        )
        .await
        .unwrap()
        .unwrap();
        let seen: Vec<_> = transcript.connections.iter().map(|ids| names(ids)).collect();
        assert_eq!(
            (
                transcript.invalid_server_frames,
                transcript.stalls,
                transcript.unfinished
            ),
            (0, 0, 0),
            "{name}: {transcript:?}"
        );
        // Every named seed has its answers listed; regression scripts need only finish cleanly.
        match name.as_str() {
            // The transport answers `Ping` itself, so the session's `HelloOk` may come first or second.
            "script_raw_split_hello" => {
                let mut seen = seen;
                seen[0].sort_unstable();
                assert_eq!(seen, [["HelloOk", "Pong"]], "{name}");
            }
            // A `Login` read before the session has answered `Hello` is out of its phase; one
            // read after it is a login.
            "script_pipelined_login" => assert!(
                seen == [vec!["Disconnect"]] || seen == [vec!["HelloOk", "LoginOk", "ServerList"]],
                "{name}: {seen:?}"
            ),
            _ if name.starts_with("script_") => assert_eq!(Some(seen), expected(&name), "{name}"),
            _ => {}
        }
    }
}

/// The `hello_login_variants` target's named seeds (`fuzz/corpus/hello_login_variants/variant_*`):
/// for each, its first two bytes ([`WireFlags`] and the switch record), its records built from
/// real encoded messages, and what the server sends, connection by connection, with the reasons
/// [`WireTranscript::answers`] lists (a `rate_limited` retry of 1 s is `busy`, a longer one
/// `locked`).
struct VariantSeed {
    name: &'static str,
    flags: u8,
    switch_at: u8,
    records: Vec<Vec<u8>>,
    frames: Vec<Vec<&'static str>>,
    answers: Vec<&'static str>,
}

/// A client frame record that waits for the server's reply (tag 0).
fn send(message: ClientMessage) -> Vec<u8> {
    record(
        0,
        &message.id().to_le_bytes(),
        &message.encode(PROTOCOL_VERSION.minor).unwrap(),
    )
}

/// A `Ticket` record with the last ticket the server sent (tag 2).
fn last_ticket() -> Vec<u8> {
    record(2, &[], &[])
}

/// Close the connection and open the next from source `source` (tag 3).
fn reconnect_from(source: u8) -> Vec<u8> {
    record(3, &[source], &[])
}

fn record(tag: u8, head: &[u8], body: &[u8]) -> Vec<u8> {
    let len = u16::try_from(head.len() + body.len()).unwrap();
    [&[tag][..], &len.to_le_bytes(), head, body].concat()
}

fn hello_login() -> Vec<u8> {
    send(ClientMessage::Hello(hello(Role::Login)))
}

fn hello_world() -> Vec<u8> {
    send(ClientMessage::Hello(hello(Role::World)))
}

fn login(account: &str, password: &str) -> Vec<u8> {
    send(ClientMessage::Login(Login {
        account: account.into(),
        password: password.into(),
    }))
}

fn login_wanderer() -> Vec<u8> {
    login(WIRE_SCRIPT_ACCOUNT, WIRE_SCRIPT_PASSWORD)
}

fn wrong_password() -> Vec<u8> {
    login(WIRE_SCRIPT_ACCOUNT, "not the password")
}

fn create_account(account: &str) -> Vec<u8> {
    send(ClientMessage::CreateAccount(CreateAccount {
        account: account.into(),
        password: "newcomer password".into(),
    }))
}

fn server_list() -> Vec<u8> {
    send(ClientMessage::ServerListRequest(ServerListRequest {}))
}

fn select_world() -> Vec<u8> {
    send(ClientMessage::SelectServer(SelectServer {
        world: WIRE_SCRIPT_WORLD,
    }))
}

impl VariantSeed {
    fn bytes(&self) -> Vec<u8> {
        let mut bytes = vec![self.flags, self.switch_at];
        bytes.extend(self.records.concat());
        bytes
    }
}

fn variant_seeds() -> Vec<VariantSeed> {
    const OK: &str = "HelloOk";
    const BYE: &str = "Disconnect";
    const FAIL: &str = "LoginFail";
    const BAD: &str = "LoginFail(BadCredentials)";
    const LOCKED: &str = "LoginFail(RateLimited, locked)";
    const BUSY: &str = "LoginFail(RateLimited, busy)";
    let account_limit = usize::try_from(WIRE_VARIANT_ACCOUNT_FAIL_LIMIT).unwrap();
    let ip_limit = usize::try_from(WIRE_VARIANT_IP_FAIL_LIMIT).unwrap();
    // The ticket goes to world 1 from source `source`; it is sent only after a `HelloOk`.
    let ticket_then_world = |flags: u8, name: &'static str, source: u8, last: Vec<&'static str>, answers| {
        let mut records = vec![
            hello_login(),
            login_wanderer(),
            server_list(),
            select_world(),
            reconnect_from(source),
            hello_world(),
        ];
        if last.first() == Some(&OK) {
            records.push(last_ticket());
        }
        VariantSeed {
            name,
            flags,
            switch_at: 0,
            records,
            frames: vec![vec![OK, "LoginOk", "ServerList", "WorldTicket", BYE], last],
            answers,
        }
    };
    let unknown: Vec<_> = (1..=ip_limit)
        .map(|n| login(&format!("Ghost{n}"), "not the password"))
        .collect();
    vec![
        // ACC-005, SES-004: the realm's registration is closed; open registration creates.
        VariantSeed {
            name: "variant_closed_registration",
            flags: 0,
            switch_at: 0,
            records: vec![hello_login(), create_account("Closedcomer")],
            frames: vec![vec![OK, "CreateAccountResult"]],
            answers: vec!["CreateAccountResult(Disabled)"],
        },
        VariantSeed {
            name: "variant_open_registration",
            flags: WireFlags::OPEN_REGISTRATION,
            switch_at: 0,
            records: vec![
                hello_login(),
                create_account("Opencomer"),
                login("Opencomer", "newcomer password"),
            ],
            frames: vec![vec![OK, "CreateAccountResult", "LoginOk"]],
            answers: vec!["CreateAccountResult(Ok)"],
        },
        // ACC-004: the account locks at its limit, for every source.
        VariantSeed {
            name: "variant_account_lockout",
            flags: WireFlags::LOW_FAIL_LIMITS,
            switch_at: 0,
            records: [
                vec![hello_login()],
                vec![wrong_password(); account_limit],
                vec![
                    login_wanderer(),
                    reconnect_from(1),
                    hello_login(),
                    login_wanderer(),
                ],
            ]
            .concat(),
            frames: vec![[vec![OK], vec![FAIL; account_limit + 1]].concat(), vec![OK, FAIL]],
            answers: [vec![BAD; account_limit], vec![LOCKED; 2]].concat(),
        },
        // ACC-004: the source locks at its limit; another source still logs in.
        VariantSeed {
            name: "variant_source_lockout",
            flags: WireFlags::LOW_FAIL_LIMITS,
            switch_at: 0,
            records: [
                vec![hello_login()],
                unknown.clone(),
                vec![
                    login_wanderer(),
                    reconnect_from(1),
                    hello_login(),
                    login_wanderer(),
                    server_list(),
                ],
            ]
            .concat(),
            frames: vec![
                [vec![OK], vec![FAIL; ip_limit + 1]].concat(),
                vec![OK, "LoginOk", "ServerList"],
            ],
            answers: [vec![BAD; ip_limit], vec![LOCKED, "ServerList(1 Open Low)"]].concat(),
        },
        // ACC-004, ACC-003: IPv6 addresses of one /64 are one source.
        VariantSeed {
            name: "variant_ipv6_group_lockout",
            flags: WireFlags::LOW_FAIL_LIMITS,
            switch_at: 0,
            records: [
                vec![reconnect_from(2), hello_login()],
                unknown,
                vec![reconnect_from(3), hello_login(), login_wanderer()],
            ]
            .concat(),
            frames: vec![vec![], [vec![OK], vec![FAIL; ip_limit]].concat(), vec![OK, FAIL]],
            answers: [vec![BAD; ip_limit], vec![LOCKED]].concat(),
        },
        // ACC-004: a successful login resets the account's count.
        VariantSeed {
            name: "variant_success_resets_account_count",
            flags: WireFlags::LOW_FAIL_LIMITS,
            switch_at: 0,
            records: [
                vec![hello_login()],
                vec![wrong_password(); account_limit - 1],
                vec![login_wanderer(), reconnect_from(1), hello_login()],
                vec![wrong_password(); account_limit - 1],
                vec![login_wanderer()],
            ]
            .concat(),
            frames: vec![
                [vec![OK], vec![FAIL; account_limit - 1], vec!["LoginOk"]].concat(),
                [vec![OK], vec![FAIL; account_limit - 1], vec!["LoginOk"]].concat(),
            ],
            answers: vec![BAD; 2 * (account_limit - 1)],
        },
        // SES-001: login maintenance refuses `Hello`.
        VariantSeed {
            name: "variant_maintenance_hello",
            flags: WireFlags::MAINTENANCE,
            switch_at: 0,
            records: vec![hello_login()],
            frames: vec![vec!["HelloReject", BYE]],
            answers: vec!["HelloReject(Maintenance)", "Disconnect(Maintenance)"],
        },
        // SES-003, SES-004: maintenance that starts after `Hello` refuses `Login` and
        // `CreateAccount`, even with open registration.
        VariantSeed {
            name: "variant_maintenance_after_hello",
            flags: WireFlags::OPEN_REGISTRATION | WireFlags::SWITCH_MAINTENANCE,
            switch_at: 1,
            records: vec![hello_login(), login_wanderer(), create_account("Latecomer")],
            frames: vec![vec![OK, FAIL, "CreateAccountResult"]],
            answers: vec!["LoginFail(Maintenance)", "CreateAccountResult(Disabled)"],
        },
        // SES-001: once maintenance ends, `Hello` and `Login` are answered again.
        VariantSeed {
            name: "variant_maintenance_ends",
            flags: WireFlags::MAINTENANCE | WireFlags::SWITCH_MAINTENANCE,
            switch_at: 2,
            records: vec![hello_login(), reconnect_from(0), hello_login(), login_wanderer()],
            frames: vec![vec!["HelloReject", BYE], vec![OK, "LoginOk"]],
            answers: vec!["HelloReject(Maintenance)", "Disconnect(Maintenance)"],
        },
        // SES-005, SES-006 (Q-1693), SES-001 (Q-1695): a world in maintenance is listed so and
        // refuses the selection of an account with GM level 0 with `Disconnect { maintenance }`
        // and no ticket. Its world role accepts `Hello` and decides after `Ticket`, and the
        // ticket the client never got is no ticket.
        VariantSeed {
            frames: vec![vec![OK, "LoginOk", "ServerList", BYE], vec![OK, BYE]],
            ..ticket_then_world(
                WireFlags::WORLD_MAINTENANCE,
                "variant_world_maintenance",
                0,
                vec![OK, BYE],
                vec![
                    "ServerList(1 Maintenance Low)",
                    "Disconnect(Maintenance)",
                    "Disconnect(Kicked)",
                ],
            )
        },
        // SES-001, SES-006, SRV-031 (Q-1695): a world put in maintenance after its ticket was
        // issued accepts the world `Hello`, then answers the ticket of an account with GM level
        // 0 with `Disconnect { maintenance }`.
        VariantSeed {
            switch_at: 4,
            ..ticket_then_world(
                WireFlags::SWITCH_WORLD_MAINTENANCE,
                "variant_world_maintenance_after_ticket",
                0,
                vec![OK, BYE],
                vec![
                    "ServerList(1 Open Low)",
                    "Disconnect(Other)",
                    "Disconnect(Maintenance)",
                ],
            )
        },
        // SES-001, SES-005, SES-006: a world at its capacity is listed full, still gives a ticket
        // (Q-1693: its `Hello` decides) and refuses the world role.
        ticket_then_world(
            WireFlags::WORLD_FULL,
            "variant_world_full",
            0,
            vec!["HelloReject", BYE],
            vec![
                "ServerList(1 Open Full)",
                "Disconnect(Other)",
                "HelloReject(Full)",
                "Disconnect(Other)",
            ],
        ),
        // SES-005: a locked world is listed so.
        VariantSeed {
            name: "variant_world_locked",
            flags: WireFlags::WORLD_LOCKED,
            switch_at: 0,
            records: vec![hello_login(), login_wanderer(), server_list()],
            frames: vec![vec![OK, "LoginOk", "ServerList"]],
            answers: vec!["ServerList(1 Locked Low)"],
        },
        // SES-006 (Q-1693): a locked world refuses the selection of an account with GM level 0
        // with `Disconnect { maintenance }` and no ticket; its world role says `HelloOk` and
        // decides after `Ticket` (SES-001, Q-1695), and the ticket the client never got is no
        // ticket.
        VariantSeed {
            frames: vec![vec![OK, "LoginOk", "ServerList", BYE], vec![OK, BYE]],
            ..ticket_then_world(
                WireFlags::WORLD_LOCKED,
                "variant_world_locked_selection",
                0,
                vec![OK, BYE],
                vec![
                    "ServerList(1 Locked Low)",
                    "Disconnect(Maintenance)",
                    "Disconnect(Kicked)",
                ],
            )
        },
        // SES-006: a ticket is bound to the address it was issued to.
        ticket_then_world(
            0,
            "variant_ticket_from_another_source",
            1,
            vec![OK, BYE],
            vec![
                "ServerList(1 Open Low)",
                "Disconnect(Other)",
                "Disconnect(Kicked)",
            ],
        ),
        // ACC-003, Q-1685: with the slots of new sources full, a source with a successful login
        // takes a reserved one and a new source is refused.
        VariantSeed {
            name: "variant_hash_reserve_returning_source",
            flags: WireFlags::SWITCH_FILL_HASH,
            switch_at: 3,
            records: vec![
                hello_login(),
                login_wanderer(),
                reconnect_from(1),
                hello_login(),
                login_wanderer(),
                reconnect_from(0),
                hello_login(),
                login_wanderer(),
            ],
            frames: vec![vec![OK, "LoginOk"], vec![OK, FAIL], vec![OK, "LoginOk"]],
            answers: vec![BUSY],
        },
        // ACC-003: the returning source is the IPv6 /64: another address in it takes a reserved
        // slot (a script has at most three connections; the one above shows the slots full).
        VariantSeed {
            name: "variant_hash_reserve_ipv6_group",
            flags: WireFlags::SWITCH_FILL_HASH,
            switch_at: 3,
            records: vec![
                reconnect_from(2),
                hello_login(),
                login_wanderer(),
                reconnect_from(3),
                hello_login(),
                login_wanderer(),
            ],
            frames: vec![vec![], vec![OK, "LoginOk"], vec![OK, "LoginOk"]],
            answers: vec![],
        },
        // ACC-003: a new IPv6 source is refused while the slots of new sources are full.
        VariantSeed {
            name: "variant_hash_reserve_new_ipv6_source",
            flags: WireFlags::SWITCH_FILL_HASH,
            switch_at: 3,
            records: vec![
                hello_login(),
                login_wanderer(),
                reconnect_from(3),
                hello_login(),
                login_wanderer(),
            ],
            frames: vec![vec![OK, "LoginOk"], vec![OK, FAIL]],
            answers: vec![BUSY],
        },
    ]
}

/// A `rate_limited` answer's retry, as [`VariantSeed::answers`] lists it.
fn normalized(answer: &str) -> String {
    match answer.strip_prefix("LoginFail(RateLimited, retry_after ") {
        Some("1)") => "LoginFail(RateLimited, busy)".into(),
        Some(_) => "LoginFail(RateLimited, locked)".into(),
        None => answer.into(),
    }
}

/// TST-003 (ACC-003, ACC-004, ACC-005, SES-001, SES-003 to SES-006): every named
/// `hello_login_variants` seed is its encoded script ([`variant_seeds`]), plays to the end on its
/// variant's server with readable frames, no wait for an answer that never comes and every
/// connection finished, and gets the frames and reasons it lists. Regression inputs beside them
/// need only finish cleanly. `CS_WRITE_FUZZ_SEEDS=1` writes the seeds instead of comparing.
#[tokio::test]
async fn tst_003_hello_login_variant_seeds_replay_with_their_answers() {
    let _timed = Timed::start("hello_login_variant_seeds");
    let release = synthetic_release::build(&[]);
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/corpus/hello_login_variants");
    let write = std::env::var_os("CS_WRITE_FUZZ_SEEDS").is_some();
    let mut servers: HashMap<usize, WireVariantServer> = HashMap::new();
    let mut inputs: Vec<(String, Vec<u8>, Option<VariantSeed>)> = Vec::new();
    for seed in variant_seeds() {
        let path = corpus.join(seed.name);
        if write {
            std::fs::create_dir_all(&corpus).unwrap();
            std::fs::write(&path, seed.bytes()).unwrap();
        }
        assert_eq!(std::fs::read(&path).unwrap(), seed.bytes(), "{}", seed.name);
        inputs.push((seed.name.to_owned(), seed.bytes(), Some(seed)));
    }
    let mut regressions: Vec<_> = std::fs::read_dir(&corpus)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("regression_")
        })
        .collect();
    regressions.sort();
    for path in regressions {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        inputs.push((name, std::fs::read(&path).unwrap(), None));
    }
    for (index, (name, bytes, seed)) in inputs.into_iter().enumerate() {
        let input = WireVariantInput::parse(&bytes);
        let variant = input.variant;
        let server = match servers.entry(variant.index()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(
                Harness::start_wire_script_variant(&release.root, REALM, variant)
                    .await
                    .unwrap(),
            ),
        };
        let mut options = input.options;
        options.sources = WireVariantInput::sources(u32::try_from(index + 1).unwrap());
        let transcript = timeout(
            WATCHDOG,
            server.harness.play_wire_script_with(input.script, &options),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            (
                transcript.invalid_server_frames,
                transcript.stalls,
                transcript.unfinished
            ),
            (0, 0, 0),
            "{name}: {transcript:?}"
        );
        let Some(seed) = seed else { continue };
        let frames: Vec<_> = transcript.connections.iter().map(|ids| names(ids)).collect();
        let answers: Vec<_> = transcript
            .answers
            .iter()
            .map(|answer| normalized(answer))
            .collect();
        assert_eq!(
            (frames, answers),
            (seed.frames, seed.answers.iter().map(|&a| a.to_owned()).collect()),
            "{name}"
        );
    }
}
