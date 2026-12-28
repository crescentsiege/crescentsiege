//! The operator's drills of `docs/hosting.md` on an invite-only realm, in process on a database
//! file in a temporary folder (TST-007): what the guide's commands do, run through the same
//! functions `cs-server` runs.
//!
//! - SRV-002, ACC-004: an operator creates an invitee's account and resets a forgotten
//!   password with the server's own tools, with the server stopped and while it runs (the
//!   status socket's request line, without the socket). The new password ends a lockout.
//! - SRV-002 (Q-1676): `account create --generate-password` prints a password once, stopped or
//!   live, that logs the invitee in, and the log never holds it.
//! - SRV-003, SRV-011: a stop (SIGTERM, as systemd and the container runtime send it) with two
//!   players online who have unsaved changes: both get the countdown and the `shutdown`
//!   disconnect, both are saved, and the next start on the same database restores them.
//! - SRV-002, SRV-003 (Q-1676): `cs-server shutdown [--countdown]` through the status socket's
//!   request line does the same with its own countdown, and a second one skips the rest.
//! - OPS-031: `cs-server backup` while the server runs and writes is a consistent database
//!   that a server starts from, with the same accounts and characters.

use std::fs;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use cs_bot::Bot;
use cs_bot::proto::{
    DisconnectReason, EntityId, LoginFail, LoginFailReason, LoginOk, MoveInput, MoveMode, Role, ServerMessage,
};
use cs_server::admin::{self, AdminCommand, AdminContext, account};
use cs_server::config::ServerConfig;
use cs_server::ops::protocol::{Password, Request};
use cs_server::ops::shutdown::{self, SHUTDOWN_NOTICE, SHUTDOWN_NOTICE_KIND};
use cs_server::server::ShutdownSignal;
use cs_storage::{CharId, CharacterState, DEFAULT_BUSY_TIMEOUT, SqliteStorage};
use tokio::sync::mpsc;
use tokio::time::timeout;
use tracing::instrument::WithSubscriber as _;
use tracing_subscriber::layer::SubscriberExt as _;

use super::{Content, Seed, Timed, WATCHDOG, WORLD, World, hello, zone_barrier};

/// A fresh folder for the realm's state, as `/var/lib/cs-server` is.
fn state_dir() -> (tempfile::TempDir, PathBuf) {
    let work = tempfile::tempdir().unwrap();
    let dir = fs::canonicalize(work.path()).unwrap();
    (work, dir)
}

/// The operator's `server.toml` as the admin commands read it: the defaults, with the cheap
/// password hash of the test servers (the hash records its parameters, so either verifies).
fn operator_config() -> ServerConfig {
    let mut config = ServerConfig::load_with_env(None, &Default::default(), &[]).unwrap();
    config.login.password_hash.memory_kib = 64;
    config.login.password_hash.iterations = 1;
    config.login.password_hash.parallelism = 1;
    config
}

/// A password file readable only by its owner, as the guide has the operator write it.
fn password_file(dir: &Path, name: &str, password: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, format!("{password}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    path
}

/// One login attempt on a new connection: the server's answer.
async fn login(world: &World, account: &str, password: &str) -> Result<LoginOk, LoginFail> {
    let mut bot = world.connect().unwrap();
    bot.hello(hello(Role::Login)).await.unwrap().unwrap();
    bot.login(account, password).await.unwrap()
}

/// The login's refusal reason.
async fn refused(world: &World, account: &str, password: &str) -> LoginFailReason {
    login(world, account, password).await.unwrap_err().reason
}

/// A successful login, retried while an earlier session of the account is still being
/// released (`already_online`), until the watchdog runs out.
async fn logs_in(world: &World, account: &str, password: &str) {
    let deadline = Instant::now() + WATCHDOG;
    loop {
        match login(world, account, password).await {
            Ok(_) => return,
            Err(failure) if failure.reason == LoginFailReason::AlreadyOnline => {
                assert!(Instant::now() < deadline, "{account} stayed online");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Err(failure) => panic!("{account} could not log in: {failure:?}"),
        }
    }
}

/// `cs-server account set-password <name> --password-file <file>` against a running server:
/// the CLI reads the file and sends the request line the status socket reads; the server runs
/// it as the socket's handler does.
async fn live_set_password(world: &World, name: &str, file: &Path) -> Result<String, String> {
    let password = admin::read_password(Some(file), &mut io::empty()).unwrap();
    let request = Request::AccountSetPassword {
        name: name.to_owned(),
        password: Password::new(password),
    };
    let line = request.encode().unwrap();
    let line = std::str::from_utf8(&line).unwrap().trim_end().to_owned();
    world.server().admin_for_test(&line).await
}

#[tokio::test]
async fn ops_srv_002_an_invitee_is_created_and_a_forgotten_password_reset_with_the_server_tools() {
    let _timed = Timed::start("ops_accounts");
    let (_work, dir) = state_dir();
    let db = dir.join("realm.sqlite");
    let config = operator_config();
    const FIRST: &str = "first invite password";
    const SECOND: &str = "reset while running";
    const THIRD: &str = "reset while stopped";
    let mut out = Vec::new();

    // Before the first start: `cs-server migrate`, then `cs-server account create Invitee
    // --password-file <file>` on the stopped realm.
    crate::unlocked(|| admin::migrate(&db, Some(&config), &mut out)).unwrap();
    let first = password_file(&dir, "invitee-password", FIRST);
    {
        let ctx =
            crate::unlocked(|| AdminContext::open(&db, Some(&config), AdminCommand::AccountWrite)).unwrap();
        account::create(&ctx, "Invitee", Some(&first), &mut io::empty(), &mut out).unwrap();
    }
    fs::remove_file(&first).unwrap();
    assert!(String::from_utf8_lossy(&out).contains("created account id=1 name=Invitee"));

    // The realm runs with registration closed; the invitee logs in, and nobody else can.
    let world = World::start_on_file(Content::new(), |_| (), &db).await;
    assert!(!world.server().config().login.open_registration);
    logs_in(&world, "Invitee", FIRST).await;
    assert_eq!(
        refused(&world, "Stranger", FIRST).await,
        LoginFailReason::BadCredentials
    );

    // The invitee forgets the password: five wrong guesses lock the account (ACC-004), so even
    // the right password is refused for now.
    for _ in 0..5 {
        assert_eq!(
            refused(&world, "Invitee", "a wrong guess").await,
            LoginFailReason::BadCredentials
        );
    }
    assert_eq!(
        refused(&world, "Invitee", FIRST).await,
        LoginFailReason::RateLimited
    );

    // The running server holds the database's run lock, so the command goes to the server.
    let opened = AdminContext::open(&db, Some(&config), AdminCommand::AccountWrite);
    assert!(opened.is_err_and(|error| error.is_locked()));
    let second = password_file(&dir, "invitee-password", SECOND);
    let output = live_set_password(&world, "invitee", &second).await.unwrap();
    fs::remove_file(&second).unwrap();
    assert!(
        output.contains("updated password for account id=1 name=Invitee"),
        "{output}"
    );
    // The reset ends the lockout: the old password is refused as wrong, the new one works.
    assert_eq!(
        refused(&world, "Invitee", FIRST).await,
        LoginFailReason::BadCredentials
    );
    logs_in(&world, "Invitee", SECOND).await;
    // An unknown account is an error, not a new account.
    let missing = password_file(&dir, "missing-password", SECOND);
    assert!(live_set_password(&world, "Nobody", &missing).await.is_err());
    world.end().await;

    // With the server stopped the same command opens the database itself.
    let third = password_file(&dir, "invitee-password", THIRD);
    {
        let ctx =
            crate::unlocked(|| AdminContext::open(&db, Some(&config), AdminCommand::AccountWrite)).unwrap();
        account::set_password(&ctx, "Invitee", Some(&third), &mut io::empty(), &mut out).unwrap();
    }
    let world = World::start_on_file(Content::new(), |_| (), &db).await;
    assert_eq!(
        refused(&world, "Invitee", SECOND).await,
        LoginFailReason::BadCredentials
    );
    logs_in(&world, "Invitee", THIRD).await;
    world.end().await;
}

/// The request line `cs-server` sends to the status socket for `request`, without its newline.
fn request_line(request: &Request) -> String {
    let line = request.encode().unwrap();
    std::str::from_utf8(&line).unwrap().trim_end().to_owned()
}

/// The password a generated-password `account create` printed: its `password: ` line.
fn printed_password(out: &[u8]) -> String {
    let out = String::from_utf8_lossy(out);
    let mut passwords = out.lines().filter_map(|line| line.strip_prefix("password: "));
    let password = passwords
        .next()
        .unwrap_or_else(|| panic!("no password printed: {out}"));
    assert_eq!(passwords.next(), None, "the password is printed once");
    password.to_owned()
}

#[tokio::test]
async fn ops_srv_002_a_generated_password_is_printed_once_and_logs_the_invitee_in() {
    let _timed = Timed::start("ops_generated");
    let (_work, dir) = state_dir();
    let db = dir.join("realm.sqlite");
    let config = operator_config();
    let mut out = Vec::new();

    // With the server stopped: `cs-server account create Invitee --generate-password`.
    crate::unlocked(|| admin::migrate(&db, Some(&config), &mut out)).unwrap();
    out.clear();
    {
        let ctx =
            crate::unlocked(|| AdminContext::open(&db, Some(&config), AdminCommand::AccountWrite)).unwrap();
        account::create_generated(&ctx, "Invitee", &mut out).unwrap();
    }
    assert!(String::from_utf8_lossy(&out).starts_with("created account id=1 name=Invitee\n"));
    let first = printed_password(&out);

    let world = World::start_on_file(Content::new(), |_| (), &db).await;
    logs_in(&world, "Invitee", &first).await;

    // While it runs the command goes to the server; the password is made up on the operator's
    // side, sent as a typed one would be, and printed after the server's answer.
    let (request, password) =
        account::generated_create_request("Second".into(), &config.login.account_rules.password).unwrap();
    let output = world
        .server()
        .admin_for_test(&request_line(&request))
        .await
        .unwrap();
    assert_eq!(output, "created account id=2 name=Second\n");
    let mut shown = output.into_bytes();
    account::print_generated_password(&password, &mut shown).unwrap();
    let second = printed_password(&shown);
    assert_ne!(first, second);
    logs_in(&world, "Second", &second).await;
    world.end().await;
}

/// Every log line written while `future` runs, as the server's log file would hold them (the
/// file is the I/O this replaces; the formatter and the events are the real ones). Kept small
/// and apart so that it can move onto a shared capture helper.
async fn logged<T>(future: impl Future<Output = T>) -> (T, String) {
    // With a single registered dispatch, another test can register a callsite under its no-op
    // thread default and cache "never"; a second dispatch keeps the per-call check.
    static NOOP: OnceLock<tracing::Dispatch> = OnceLock::new();
    NOOP.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::new()));
    #[derive(Clone, Default)]
    struct Lines(Arc<Mutex<Vec<u8>>>);
    impl io::Write for Lines {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let lines = Lines::default();
    let writer = lines.clone();
    let subscriber = tracing_subscriber::registry().with(
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(move || writer.clone()),
    );
    let value = future.with_subscriber(subscriber).await;
    let text = String::from_utf8(lines.0.lock().unwrap().clone()).unwrap();
    (value, text)
}

#[tokio::test]
async fn ops_srv_002_a_generated_password_never_reaches_the_log() {
    let (_work, dir) = state_dir();
    let db = dir.join("realm.sqlite");
    let config = operator_config();
    let mut out = Vec::new();
    crate::unlocked(|| admin::migrate(&db, Some(&config), &mut out)).unwrap();
    out.clear();
    let ((), log) = logged(async {
        let ctx =
            crate::unlocked(|| AdminContext::open(&db, Some(&config), AdminCommand::AccountWrite)).unwrap();
        account::create_generated(&ctx, "Invitee", &mut out).unwrap();
    })
    .await;
    let password = printed_password(&out);
    // The create event itself was captured, naming the account only.
    let event = log
        .lines()
        .find(|line| line.contains("account_create"))
        .unwrap_or_else(|| panic!("no create event in the log:\n{log}"));
    assert!(event.contains("Invitee"), "{event}");
    assert!(!log.contains(&password), "the password reached the log:\n{log}");
}

/// Moves the joined character to `to` (a step of 0.2 m or so from where it stands) and lets
/// its zone apply the input. Only a save stores the new position.
async fn step(world: &World, bot: &mut Bot, entity: EntityId, to: [f32; 3]) {
    bot.move_input(MoveInput {
        seq: 1,
        tick: u32::MAX,
        position: to,
        heading: 0.0,
        mode: MoveMode::Walk,
        speed: None,
    })
    .unwrap();
    zone_barrier(bot, entity).await;
    world.tick_zone(WORLD, 1, 1).await.unwrap();
    zone_barrier(bot, entity).await;
}

/// The shutdown notices the client hears until the server closes the connection, as seconds
/// left, and the disconnect reason.
async fn notices_until_closed(mut bot: Bot) -> (Vec<String>, DisconnectReason) {
    let mut notices = Vec::new();
    loop {
        match bot.recv().await {
            Ok(ServerMessage::Notice(notice)) if notice.text.as_deref() == Some(SHUTDOWN_NOTICE) => {
                assert_eq!(notice.kind, SHUTDOWN_NOTICE_KIND);
                assert_eq!(notice.args.len(), 1);
                notices.extend(notice.args);
            }
            Ok(_) => {}
            Err(cs_bot::BotError::Disconnected(reason)) => return (notices, reason),
            Err(error) => panic!("{error}"),
        }
    }
}

#[tokio::test]
async fn ops_srv_003_a_stop_with_two_players_online_warns_and_saves_both_and_a_restart_restores_them() {
    let _timed = Timed::start("ops_drill");
    let (_work, dir) = state_dir();
    let db = dir.join("realm.sqlite");
    let ready = dir.join("cs-server.ready");
    let world = World::start_on_file(
        Content::new(),
        |config| {
            config.server.shutdown_countdown = Duration::from_secs(7);
            // The players send nothing during the countdown and stay connected.
            config.limits.idle_timeout = Duration::from_secs(3_600);
        },
        &db,
    )
    .await;
    let alpha = world.player(Seed::new("Alpha")).await;
    let beta = world.player(Seed::new("Beta").at(8.0, 4.0)).await;
    let (mut alpha_bot, alpha_entity, _) = world.join("Alpha", alpha).await;
    let (mut beta_bot, beta_entity, _) = world.join("Beta", beta).await;
    // Unsaved changes: both have moved since their last save.
    step(&world, &mut alpha_bot, alpha_entity, [6.2, 0.0, 4.2]).await;
    step(&world, &mut beta_bot, beta_entity, [8.2, 0.0, 4.2]).await;
    assert_eq!(world.saved(alpha).await.position, [6.0, 0.0, 4.0]);
    assert_eq!(world.saved(beta).await.position, [8.0, 0.0, 4.0]);

    // `systemctl stop` or `docker stop`: one SIGTERM. The countdown runs on Tokio's paused clock,
    // unheld (TST-007): its timers need the clock's jumps, and no wait here has a Tokio deadline
    // that a jump while the storage thread saves could pass.
    tokio::time::pause();
    let (signals, received) = mpsc::unbounded_channel();
    let World {
        harness,
        _release: release,
    } = world;
    let run = tokio::spawn({
        let ready = ready.clone();
        async move {
            harness
                .run_until_signal_for_test(Some(&ready), None, received)
                .await
        }
    });
    while !ready.exists() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let alpha_heard = tokio::spawn(notices_until_closed(alpha_bot));
    let beta_heard = tokio::spawn(notices_until_closed(beta_bot));
    let sent = tokio::time::Instant::now();
    signals.send(ShutdownSignal::Terminate).unwrap();
    let ended = loop {
        if run.is_finished() {
            break run.await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    };
    // Exit status 0: every save confirmed (SRV-003).
    ended.unwrap();
    assert!(sent.elapsed() >= Duration::from_secs(7), "{:?}", sent.elapsed());
    assert!(!ready.exists());
    tokio::time::resume();
    for heard in [alpha_heard, beta_heard] {
        let (notices, reason) = timeout(WATCHDOG, heard).await.unwrap().unwrap();
        // The countdown as announced: its start, then the one mark of SRV-003's (60, 30, 10
        // and 5 s left) inside it.
        assert_eq!(notices, ["7", "5"]);
        assert_eq!(reason, DisconnectReason::Shutdown);
    }
    drop(release);

    // The next start on the same database: both are where the stop saved them.
    let world = World::start_on_file(Content::new(), |_| (), &db).await;
    assert_eq!(world.saved(alpha).await.position, [6.2, 0.0, 4.2]);
    assert_eq!(world.saved(beta).await.position, [8.2, 0.0, 4.2]);
    let (_alpha_bot, alpha_at) = enters_at(&world, "Alpha", alpha).await;
    let (_beta_bot, beta_at) = enters_at(&world, "Beta", beta).await;
    assert_eq!(alpha_at, [6.2, 0.0, 4.2]);
    assert_eq!(beta_at, [8.2, 0.0, 4.2]);
    world.end().await;
}

/// Waits for the shutdown run started with `run` to end (on Tokio's clock, paused or not).
async fn run_ends(run: tokio::task::JoinHandle<Result<(), cs_server::server::HarnessError>>) {
    let ended = loop {
        if run.is_finished() {
            break run.await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    };
    // Exit status 0: every save confirmed (SRV-003).
    ended.unwrap();
}

#[tokio::test]
async fn ops_srv_002_srv_003_cs_server_shutdown_warns_a_player_saves_and_exits_zero() {
    let _timed = Timed::start("ops_shutdown");
    let (_work, dir) = state_dir();
    let db = dir.join("realm.sqlite");
    let world = World::start_on_file(
        Content::new(),
        |config| {
            // The command's countdown wins over the configured one.
            config.server.shutdown_countdown = Duration::from_secs(600);
            config.limits.idle_timeout = Duration::from_secs(3_600);
        },
        &db,
    )
    .await;
    let alpha = world.player(Seed::new("Alpha")).await;
    let (mut bot, entity, _) = world.join("Alpha", alpha).await;
    step(&world, &mut bot, entity, [6.2, 0.0, 4.2]).await;
    assert_eq!(world.saved(alpha).await.position, [6.0, 0.0, 4.0]);
    let admin = world.server().admin_lines_for_test().unwrap();

    // The server runs as `cs-server run` does; no signal comes. The countdown runs on Tokio's
    // paused clock, unheld as in the test above (TST-007).
    tokio::time::pause();
    let (_signals, received) = mpsc::unbounded_channel();
    let World {
        harness,
        _release: release,
    } = world;
    let run = tokio::spawn(async move { harness.run_until_signal_for_test(None, None, received).await });
    let heard = tokio::spawn(notices_until_closed(bot));
    let sent = tokio::time::Instant::now();
    // `cs-server shutdown --countdown 7s`: the request line the command sends.
    let countdown = shutdown::parse_countdown("7s").unwrap();
    let line = request_line(&Request::Shutdown {
        countdown_secs: Some(countdown.as_secs()),
    });
    assert_eq!(admin.run(&line).await.unwrap(), "shutdown scheduled in 7s\n");
    // The handle shares the server's storage queue, which the shutdown drains to its end.
    drop(admin);
    run_ends(run).await;
    assert!(sent.elapsed() >= countdown, "{:?}", sent.elapsed());
    tokio::time::resume();
    let (notices, reason) = timeout(WATCHDOG, heard).await.unwrap().unwrap();
    assert_eq!(notices, ["7", "5"]);
    assert_eq!(reason, DisconnectReason::Shutdown);
    drop(release);

    // The shutdown saved the character.
    let world = World::start_on_file(Content::new(), |_| (), &db).await;
    assert_eq!(world.saved(alpha).await.position, [6.2, 0.0, 4.2]);
    world.end().await;
}

#[tokio::test]
async fn ops_srv_002_srv_003_a_second_cs_server_shutdown_skips_the_rest_of_the_countdown() {
    let _timed = Timed::start("ops_shutdown_skip");
    let (_work, dir) = state_dir();
    let db = dir.join("realm.sqlite");
    let world = World::start_on_file(
        Content::new(),
        |config| config.server.shutdown_countdown = Duration::from_secs(600),
        &db,
    )
    .await;
    let alpha = world.player(Seed::new("Alpha")).await;
    let (mut bot, _, _) = world.join("Alpha", alpha).await;
    let admin = world.server().admin_lines_for_test().unwrap();
    let (_signals, received) = mpsc::unbounded_channel();
    let World {
        harness,
        _release: release,
    } = world;
    let run = tokio::spawn(async move { harness.run_until_signal_for_test(None, None, received).await });

    // Without `--countdown` the configured countdown runs.
    let line = request_line(&Request::Shutdown { countdown_secs: None });
    assert_eq!(admin.run(&line).await.unwrap(), "shutdown scheduled in 600s\n");
    let first = timeout(WATCHDOG, async {
        loop {
            if let ServerMessage::Notice(notice) = bot.recv().await.unwrap()
                && notice.text.as_deref() == Some(SHUTDOWN_NOTICE)
            {
                break notice.args;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(first, ["600"]);
    let heard = tokio::spawn(notices_until_closed(bot));
    // A second one skips the rest of the countdown, as a second signal or stop file does.
    let second = admin.run(&line).await.unwrap();
    // The running countdown's whole seconds left, rounded up: all but the moments since it began.
    let left: u64 = second
        .strip_prefix("shutdown already in progress (")
        .and_then(|rest| rest.strip_suffix("s left); skipping the rest of the countdown\n"))
        .and_then(|left| left.parse().ok())
        .unwrap_or_else(|| panic!("{second}"));
    assert!((590..=600).contains(&left), "{second}");
    // The handle shares the server's storage queue, which the shutdown drains to its end.
    drop(admin);
    timeout(WATCHDOG, run_ends(run)).await.unwrap();
    let (notices, reason) = timeout(WATCHDOG, heard).await.unwrap().unwrap();
    assert!(notices.is_empty(), "{notices:?}");
    assert_eq!(reason, DisconnectReason::Shutdown);
    drop(release);
}

/// SRV-002 (docs/hosting.md: `--countdown` is at most `1h`): the status socket's request line
/// holds the CLI's bound. A countdown one second over an hour is refused and starts nothing; an
/// hour exactly is scheduled, and a second request skips it.
#[tokio::test]
async fn ops_srv_002_a_socket_shutdown_countdown_is_at_most_an_hour() {
    let _timed = Timed::start("ops_shutdown_bound");
    let (_work, dir) = state_dir();
    let db = dir.join("realm.sqlite");
    let world = World::start_on_file(Content::new(), |_| (), &db).await;
    let admin = world.server().admin_lines_for_test().unwrap();
    let (_signals, received) = mpsc::unbounded_channel();
    let World {
        harness,
        _release: release,
    } = world;
    let run = tokio::spawn(async move { harness.run_until_signal_for_test(None, None, received).await });

    let max = shutdown::MAX_COUNTDOWN.as_secs();
    assert_eq!(max, 3_600);
    let over = request_line(&Request::Shutdown {
        countdown_secs: Some(max + 1),
    });
    assert_eq!(
        admin.run(&over).await,
        Err("a shutdown countdown is at most 3600s".to_owned())
    );
    assert!(!run.is_finished());
    // Nothing started: the hour is scheduled, not skipped.
    let hour = request_line(&Request::Shutdown {
        countdown_secs: Some(max),
    });
    assert_eq!(admin.run(&hour).await.unwrap(), "shutdown scheduled in 3600s\n");
    let skipped = admin.run(&hour).await.unwrap();
    assert!(skipped.starts_with("shutdown already in progress ("), "{skipped}");
    drop(admin);
    timeout(WATCHDOG, run_ends(run)).await.unwrap();
    drop(release);
}

/// One status socket request line, run as the socket's handler runs it.
async fn live(world: &World, request: &Request) -> Result<String, String> {
    world.server().admin_for_test(&request_line(request)).await
}

/// SRV-002, SRV-031: `cs-server character rename | move | restore` on a running server. Each
/// request line loads what its command needs from the server's release (the name rules, the
/// zone's terrain, the retention rules) and writes the stored character.
#[tokio::test]
async fn ops_srv_002_live_character_rename_move_and_restore_write_the_stored_character() {
    let _timed = Timed::start("ops_live_character");
    let world = World::start(Content::new()).await;
    let alpha = world.player(Seed::new("Alpha")).await;
    let stored = || async {
        world
            .storage()
            .load_character(alpha)
            .unwrap()
            .await
            .unwrap()
            .unwrap()
    };

    let renamed = live(
        &world,
        &Request::CharacterRename {
            character: "Alpha".into(),
            new_name: "Bravo".into(),
            world: None,
            by_id: false,
        },
    )
    .await;
    assert!(renamed.is_ok(), "{renamed:?}");
    assert_eq!(stored().await.name, "Bravo");

    let moved = live(
        &world,
        &Request::CharacterMove {
            character: "Bravo".into(),
            zone: 1,
            position: [6.0, 0.0, 6.0],
            heading: None,
            world: None,
            by_id: false,
        },
    )
    .await;
    assert!(moved.is_ok(), "{moved:?}");
    let state = stored().await.state;
    assert_eq!((state.zone, state.position[0], state.position[2]), (1, 6.0, 6.0));

    world.storage().delete_character(alpha).unwrap().await.unwrap();
    assert!(stored().await.deleted_at.is_some());
    let restored = live(
        &world,
        &Request::CharacterRestore {
            character: "Bravo".into(),
            slot: None,
            world: None,
            by_id: false,
        },
    )
    .await;
    assert!(restored.is_ok(), "{restored:?}");
    assert_eq!(stored().await.deleted_at, None);
    world.end().await;
}

/// SRV-031, WAR-112: `cs-server reload-notices` on the status socket reloads the entry notices
/// and says so.
#[tokio::test]
async fn ops_srv_031_war_112_reload_notices_on_the_status_socket_answers_reloaded() {
    let _timed = Timed::start("ops_reload_notices");
    let world = World::start(Content::new()).await;
    assert_eq!(
        live(&world, &Request::ReloadNotices {}).await,
        Ok("entry notices reloaded\n".to_owned())
    );
    world.end().await;
}

/// Where the character enters the world when its account logs in again: the position its
/// last save stored. The session is left in the world.
async fn enters_at(world: &World, account: &str, character: CharId) -> (Bot, [f32; 3]) {
    let mut bot = world.relogged(account).await;
    let entered = bot.select_character(character.0).await.unwrap();
    bot.zone_ready(entered.zone).await.unwrap();
    (bot, entered.position)
}

/// The witness character's money and hp, which every save of the writer sets to the same
/// value in one transaction.
fn witness(state: &CharacterState) -> (u64, u32) {
    (state.money, state.hp)
}

#[tokio::test]
async fn ops_031_a_backup_taken_during_writes_starts_a_server_with_the_same_characters() {
    let _timed = Timed::start("ops_backup");
    let (_work, dir) = state_dir();
    let db = dir.join("realm.sqlite");
    let world = World::start_on_file(Content::new(), |_| (), &db).await;
    let alpha = world.player(Seed::new("Alpha")).await;
    let beta = world.player(Seed::new("Beta").at(8.0, 4.0).money(250)).await;
    let gamma = world.player(Seed::new("Gamma").at(10.0, 4.0)).await;

    // Alpha plays and logs out: the logout save is in the database before the backup.
    let (mut bot, entity, _) = world.join("Alpha", alpha).await;
    step(&world, &mut bot, entity, [6.2, 0.0, 4.2]).await;
    drop(bot);
    let deadline = Instant::now() + WATCHDOG;
    while world.saved(alpha).await.position != [6.2, 0.0, 4.2] {
        assert!(Instant::now() < deadline, "Alpha's logout save did not land");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    // The server keeps writing through its storage queue while the backup runs: each save sets
    // Gamma's money and hp to the same new value in one transaction.
    let base = world.saved(gamma).await;
    let storage = world.storage().clone();
    let stop = Arc::new(AtomicBool::new(false));
    let (first, first_written) = tokio::sync::oneshot::channel();
    let writer = tokio::spawn({
        let stop = stop.clone();
        async move {
            let mut first = Some(first);
            let mut value = 1u32;
            while !stop.load(Ordering::Relaxed) {
                let state = CharacterState {
                    money: u64::from(value),
                    hp: value,
                    ..base.clone()
                };
                storage.save_character_state(gamma, state).unwrap().await.unwrap();
                if let Some(first) = first.take() {
                    first.send(()).unwrap();
                }
                value += 1;
            }
            value - 1
        }
    });
    first_written.await.unwrap();

    // `cs-server backup <file>`: the same function, on the running server's database file.
    let backups = dir.join("backups");
    fs::create_dir(&backups).unwrap();
    let copy = backups.join("realm-1.sqlite");
    tokio::task::spawn_blocking({
        let (db, copy) = (db.clone(), copy.clone());
        move || SqliteStorage::backup(&db, &copy, DEFAULT_BUSY_TIMEOUT)
    })
    .await
    .unwrap()
    .unwrap();
    stop.store(true, Ordering::Relaxed);
    let last = writer.await.unwrap();
    assert!(last >= 1);
    // A backup never replaces a file.
    assert!(SqliteStorage::backup(&db, &copy, DEFAULT_BUSY_TIMEOUT).is_err());

    // The copy checks as the guide says (`PRAGMA integrity_check` answers `ok`).
    {
        let check = rusqlite::Connection::open(&copy).unwrap();
        let integrity: String = check
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(integrity, "ok");
    }

    // Restore into an empty state folder and start a server on it while the first still runs.
    let (_restore_work, restore_dir) = state_dir();
    let restored = restore_dir.join("realm.sqlite");
    fs::copy(&copy, &restored).unwrap();
    let restored_world = World::start_on_file(Content::new(), |_| (), &restored).await;
    // Gamma is a snapshot of one committed save, never half of one.
    let (money, hp) = witness(&restored_world.saved(gamma).await);
    assert_eq!(u64::from(hp), money, "a save was torn");
    assert!((1..=u64::from(last)).contains(&money), "{money} of {last}");
    assert_eq!(restored_world.saved(beta).await.money, 250);
    // The same accounts log in and find the same characters where they were.
    let (_alpha_bot, alpha_at) = enters_at(&restored_world, "Alpha", alpha).await;
    assert_eq!(alpha_at, [6.2, 0.0, 4.2]);
    let (_beta_bot, beta_at) = enters_at(&restored_world, "Beta", beta).await;
    assert_eq!(beta_at, [8.0, 0.0, 4.0]);
    restored_world.end().await;

    // The running server was not disturbed, and kept its later writes.
    assert_eq!(witness(&world.saved(gamma).await), (u64::from(last), last));
    world.end().await;
}
