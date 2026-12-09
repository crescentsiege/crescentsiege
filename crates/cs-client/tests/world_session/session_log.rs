//! T-SET-12 (SET-073): the log a scripted session writes.

use std::{fs, path::Path, time::Duration};

use cs_platform::log::{LogSettings, build_subscriber, parse_log_file_name};

use super::*;

const PREFIX: &str = "client";
const CHARACTER: &str = "Quillon Vantreese";
const WHISPERER: &str = "Ostrava Pellingham";
const SAID: &str = "set-twelve said marker";
const WHISPERED: &str = "set-twelve whispered marker";
/// A part size just above the 4 KiB line cap, small enough for the session to rotate.
const PART: u64 = 4200;

/// A login, a world list, a ticket, a character select, a said line and its echo, and an incoming whisper.
fn scripted_session() {
    let characters = CHARACTERS.replace("Test Player", CHARACTER);
    let chat = ClientMessage::ChatSend {
        channel: ChatChannel::Say,
        to: None,
        text: SAID.into(),
    };
    let echo = ServerMessage::ChatReceive {
        channel: ChatChannel::Say,
        from_id: Some(OWN),
        from: CHARACTER.into(),
        text: SAID.into(),
        sender: Some(ChatSender { nation: 1, gm: false }),
        to: None,
    };
    let whisper = ServerMessage::ChatReceive {
        channel: ChatChannel::Whisper,
        from_id: Some(OTHER),
        from: WHISPERER.into(),
        text: WHISPERED.into(),
        sender: Some(ChatSender { nation: 1, gm: false }),
        to: Some(CHARACTER.into()),
    };
    let script = WorldScript::new(OWN)
        .at(0, ServerMessage::ZoneEntered { zone: 14 })
        .on_send(chat.clone(), [(0, echo.clone()), (1, whisper.clone())]);
    let port = StubConfig::parse(fixture::stub(&characters, "").as_bytes())
        .unwrap()
        .into_port(3, "|")
        .unwrap()
        .with_world_script(script);
    let source = fixture::source(false, false).unwrap();
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let profile = Profile::load(&source, &schema, &tables).unwrap();
    let options = FrontOptions {
        loading_wait: Duration::ZERO,
        startup: StartupChecks {
            developer: true,
            ..FrontOptions::default().startup
        },
        ..FrontOptions::default()
    };
    let mut front = FrontRuntime::new(
        options,
        Profile::defaults(&schema, &tables),
        FrontContent::load(profile, &source),
        Box::new(port),
    )
    .unwrap();
    let mut clock = FrameLoop::new(
        FrameClock::new(Duration::from_millis(100), Some("0.05".parse().unwrap())),
        true,
    );
    run_until(&mut front, &mut clock, |front| front.screen() == Screen::Login);
    front.queue_action(ScreenAction::LoginSubmit {
        account: Credential(fixture::ACCOUNT.into()),
        password: Credential(fixture::PASSWORD.into()),
    });
    run_until(&mut front, &mut clock, |front| !front.worlds().is_empty());
    front.queue_action(ScreenAction::WorldListConnect { world: 1 });
    run_until(&mut front, &mut clock, |front| {
        front.screen() == Screen::CharacterSelect
    });
    front.queue_action(ScreenAction::SelectStart);
    run_until(&mut front, &mut clock, |front| front.screen() == Screen::World);
    front.send_world(chat).unwrap();
    for _ in 0..5 {
        clock.run(&mut front);
    }
    let received = drain_world(&mut front);
    assert!(received.contains(&echo), "{received:?}");
    assert!(received.contains(&whisper), "{received:?}");
}

/// The session's log files, oldest first, with their part numbers.
fn log_files(dir: &Path) -> Vec<(String, usize)> {
    let mut files: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        // The writer's lock files.
        .filter(|name| !name.starts_with('.'))
        .map(|name| {
            let parsed = parse_log_file_name(PREFIX, &name);
            assert!(parsed.is_some(), "{name} is not a client log");
            (name, parsed.unwrap().1.get())
        })
        .collect();
    files.sort_by_key(|(_, part)| *part);
    files
}

/// The child run's log folder, `log.files` and part size; unset in the parent run.
const CHILD_DIR: &str = "CS_TEST_SESSION_LOG_DIR";
const CHILD_FILES: &str = "CS_TEST_SESSION_LOG_FILES";
const CHILD_BYTES: &str = "CS_TEST_SESSION_LOG_BYTES";
/// What the child prints once its session is logged and flushed.
const CHILD_DONE: &str = "scripted session logged";

/// Runs the scripted session at `trace` with `log.files` = `files` and parts of `bytes`; returns the log files'
/// names, part numbers and text.
///
/// The session runs in a child process of its own, as the client does: `tracing` caches whether a call site is
/// enabled for the whole process, so other tests running on other threads at the same time could otherwise turn
/// off call sites the session shares with them.
fn logged_session(dir: &Path, files: usize, bytes: u64) -> Vec<(String, usize, String)> {
    let child = concat!(module_path!(), "::scripted_session_child");
    let child = child.split_once("::").unwrap().1;
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", child, "--ignored", "--nocapture"])
        .env(CHILD_DIR, dir)
        .env(CHILD_FILES, files.to_string())
        .env(CHILD_BYTES, bytes.to_string())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains(CHILD_DONE),
        "the child did not run the session: {output:?}"
    );
    log_files(dir)
        .into_iter()
        .map(|(name, part)| {
            let bytes = fs::read(dir.join(&name)).unwrap();
            let text = String::from_utf8(bytes);
            assert!(text.is_ok(), "{name} is not UTF-8");
            let text = text.unwrap();
            (name, part, text)
        })
        .collect()
}

#[test]
#[ignore = "runs as a subprocess of t_set_12_scripted_session_log_name_first_lines_format_rotation_and_no_secrets"]
fn scripted_session_child() {
    let Some(dir) = std::env::var_os(CHILD_DIR) else {
        return;
    };
    let number = |name: &str| std::env::var(name).unwrap().parse::<u64>().unwrap();
    let settings = LogSettings {
        level: "trace".into(),
        console: false,
        file_dir: Some(dir.into()),
        file_prefix: PREFIX.into(),
        max_file_bytes: number(CHILD_BYTES),
        max_files: usize::try_from(number(CHILD_FILES)).unwrap(),
        queue_lines: 4096,
        ..LogSettings::default()
    };
    // The client's own set-up: one process-wide subscriber, so every thread logs to the session's files.
    let (subscriber, guard) = build_subscriber(&settings).unwrap();
    tracing::subscriber::set_global_default(subscriber).unwrap();
    guard.log_startup(
        "cs-client",
        env!("CARGO_PKG_VERSION"),
        true,
        Some("synthetic-realm"),
    );
    scripted_session();
    guard.flush().unwrap();
    drop(guard);
    println!("{CHILD_DONE}");
}

/// SET-073's line: a UTC stamp to the millisecond, a level, a module and the message; continuations are indented
/// by 4 spaces; no line is longer than 4 KiB.
fn assert_line_format(name: &str, text: &str) {
    assert!(text.ends_with('\n'), "{name} ends mid-line");
    let mut events = 0;
    for line in text.lines() {
        assert!(line.len() <= 4096, "{name}: line over 4 KiB");
        // A record longer than a part continues in the next part at a line boundary.
        if line.starts_with("    ") {
            continue;
        }
        events += 1;
        let mut fields = line.splitn(4, ' ');
        let stamp = fields.next().unwrap();
        let bytes = stamp.as_bytes();
        assert_eq!(bytes.len(), 24, "{name}: {line}");
        for (index, byte) in bytes.iter().enumerate() {
            let expected = match index {
                4 | 7 => b'-',
                10 => b'T',
                13 | 16 => b':',
                19 => b'.',
                23 => b'Z',
                _ => {
                    assert!(byte.is_ascii_digit(), "{name}: {line}");
                    continue;
                }
            };
            assert_eq!(*byte, expected, "{name}: {line}");
        }
        let level = fields.next().unwrap();
        assert!(
            ["ERROR", "WARN", "INFO", "DEBUG", "TRACE"].contains(&level),
            "{name}: {line}"
        );
        let module = fields.next().unwrap_or_default();
        assert!(!module.is_empty(), "{name}: {line}");
        assert!(
            fields.next().is_some(),
            "{name}: an event without a message: {line}"
        );
    }
    assert!(events > 0, "{name} has no events");
}

/// What a log may never hold: the password, the ticket, chat and whisper text, the account and character names.
fn assert_no_secrets(name: &str, text: &str) {
    let mut ticket = [0u8; 32];
    ticket[0] = 1;
    let hex: String = ticket.iter().map(|byte| format!("{byte:02x}")).collect();
    let decimal = format!("{ticket:?}");
    let lower = text.to_lowercase();
    for secret in [
        fixture::PASSWORD,
        fixture::ACCOUNT,
        CHARACTER,
        WHISPERER,
        SAID,
        WHISPERED,
        hex.as_str(),
        decimal.as_str(),
    ] {
        assert!(!lower.contains(&secret.to_lowercase()), "{name} holds {secret:?}");
    }
}

// T-SET-12 (SET-073): a scripted session (login, ticket, character, said and whispered lines) logged at `trace`
// writes `client-<yyyymmdd>-<hhmmss>.log` whose first line is the start-up record and whose lines all have the
// stated format; with small parts, rotation keeps `log.files` files; no file holds the password, the ticket, the
// chat or whisper text, or the account and character names.
#[test]
fn t_set_12_scripted_session_log_name_first_lines_format_rotation_and_no_secrets() {
    let whole = tempfile::tempdir().unwrap();
    let logged = logged_session(whole.path(), 5, 10 * 1024 * 1024);
    assert_eq!(logged.len(), 1, "one log file expected: {logged:?}");
    let (name, part, text) = &logged[0];
    assert_eq!(*part, 1);
    // client-<yyyymmdd>-<hhmmss>.log
    let stem = name
        .strip_prefix("client-")
        .unwrap()
        .strip_suffix(".log")
        .unwrap();
    let (date, time) = stem.split_once('-').unwrap();
    assert!(
        date.len() == 8 && date.bytes().all(|byte| byte.is_ascii_digit()),
        "{name}"
    );
    assert!(
        time.len() == 6 && time.bytes().all(|byte| byte.is_ascii_digit()),
        "{name}"
    );
    let first = text.lines().next().unwrap();
    for field in [
        "session started",
        r#"program="cs-client""#,
        "version=",
        "build_id=",
        "target=",
        "developer=true",
        "os=",
        "local_offset=",
        r#"realm="synthetic-realm""#,
    ] {
        assert!(first.contains(field), "{field} missing: {first}");
    }
    assert!(
        text.lines().count() > 20,
        "the session logged too little to search:\n{text}"
    );
    assert_line_format(name, text);
    assert_no_secrets(name, text);

    let rotated = tempfile::tempdir().unwrap();
    let logged = logged_session(rotated.path(), 2, PART);
    assert_eq!(logged.len(), 2, "{:?}", log_files(rotated.path()));
    let parts: Vec<_> = logged.iter().map(|(_, part, _)| *part).collect();
    assert!(parts[0] > 1, "the oldest parts were not deleted: {parts:?}");
    assert_eq!(parts, [parts[0], parts[0] + 1]);
    for (name, _, text) in &logged {
        assert!(text.len() as u64 <= PART, "{name}: {}", text.len());
        assert_line_format(name, text);
        assert_no_secrets(name, text);
    }
}
