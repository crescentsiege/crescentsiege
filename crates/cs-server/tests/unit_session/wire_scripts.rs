//! The `hello_login` fuzz target's named seeds (`fuzz/corpus/hello_login/script_*`), replayed on
//! the server the target runs ([`Harness::wire_script_config`]): each is a stranger's
//! conversation before entering a world, written from real encoded messages, and each gets the
//! answers its name promises. Crashes the target finds are kept beside them as regression
//! scripts, and replayed here too (TST-003, TST-044).

use std::path::Path;

use cs_bot::proto::server_message_info;
use cs_server::server::{WIRE_SCRIPT_EXTENSION_ID, WireTranscript};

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
