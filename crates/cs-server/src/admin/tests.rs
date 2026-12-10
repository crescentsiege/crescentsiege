#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use cs_profile::Profile;
use cs_profile::engine::{engine_tables, profile_schema};
use cs_storage::{CharacterState, GmLevel, ManualClock, NewCharacter, password};

use super::character::ListCharactersOptions;
use super::*;

const NOW: i64 = 1_800_000_000;
const PASSWORD: &str = "a long enough password";

/// A context over an in-memory database, as a command of `command`'s kind gets it. The content a
/// rename or a move needs is the default profile's and one hosted zone with terrain from 0 to 64.
fn context(storage: SqliteStorage, clock: &ManualClock, command: AdminCommand) -> AdminContext {
    let character_content = match command {
        AdminCommand::Rename => {
            let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
            Some(CharacterContent::Rename {
                rule: fonts::name_rule(&profile),
                filter: fonts::name_filter(&profile, None, None),
            })
        }
        AdminCommand::Move(zone) => Some(CharacterContent::Move {
            zone,
            bounds: Some(TerrainBounds {
                min: [0.0, 0.0],
                max: [64.0, 64.0],
            }),
        }),
        AdminCommand::Restore => Some(CharacterContent::Restore),
        AdminCommand::ReadOnly | AdminCommand::AccountWrite => None,
    };
    AdminContext {
        account_rules: storage.config().account_rules.clone(),
        password_hash: PasswordHashConfig {
            memory_kib: 64,
            iterations: 1,
            ..PasswordHashConfig::default()
        },
        default_world: 1,
        character_content,
        storage: Box::new(storage),
        clock: Arc::new(clock.clone()),
        path: CommandPath::Offline,
        online: None,
        _database_lock: None,
    }
}

fn text(out: Vec<u8>) -> String {
    String::from_utf8(out).unwrap()
}

/// SRV-002, ACC-006, ACC-007: the account commands work on the storage alone. `set-gm` is the
/// one way a GM level changes, and takes exactly the levels 0 to 3; a ban carries its optional
/// end and reason, and `unban` clears it.
#[test]
fn srv_002_acc_006_acc_007_account_commands_create_list_set_password_ban_unban_and_set_gm() {
    let clock = ManualClock::new(NOW);
    let storage = SqliteStorage::open_in_memory(StorageConfig::default(), Arc::new(clock.clone())).unwrap();
    let ctx = context(storage, &clock, AdminCommand::AccountWrite);
    let mut out = Vec::new();

    // create: the password comes from standard input, never from an argument.
    let created = account::create(&ctx, "Operator", None, &mut PASSWORD.as_bytes(), &mut out).unwrap();
    assert_eq!(created.gm_level, GmLevel::Player);
    assert_eq!(created.gm_level.as_u8(), 0);
    assert!(created.ban.is_none());
    let stored = ctx
        .storage
        .get_account_password_hash(created.id)
        .unwrap()
        .unwrap();
    assert!(password::verify(PASSWORD, &stored).unwrap());
    assert!(matches!(
        account::create(&ctx, "Operator", None, &mut PASSWORD.as_bytes(), &mut out),
        Err(AdminError::Storage(_))
    ));
    assert!(matches!(
        account::create(&ctx, "Weak", None, &mut "short".as_bytes(), &mut out),
        Err(AdminError::AccountRule(_))
    ));
    account::create(&ctx, "Second", None, &mut PASSWORD.as_bytes(), &mut out).unwrap();

    // set-password replaces the hash.
    let renewed = "another long password";
    account::set_password(&ctx, "Operator", None, &mut renewed.as_bytes(), &mut out).unwrap();
    let stored = ctx
        .storage
        .get_account_password_hash(created.id)
        .unwrap()
        .unwrap();
    assert!(password::verify(renewed, &stored).unwrap());
    assert!(!password::verify(PASSWORD, &stored).unwrap());

    // set-gm: levels 0 player, 1 helper, 2 game master, 3 administrator, and no other.
    for (level, name) in [
        (1, GmLevel::Helper),
        (2, GmLevel::GameMaster),
        (3, GmLevel::Administrator),
        (0, GmLevel::Player),
    ] {
        account::set_gm(&ctx, "Operator", level, &mut out).unwrap();
        let account = ctx.storage.get_account_by_id(created.id).unwrap().unwrap();
        assert_eq!(account.gm_level, name);
        assert_eq!(account.gm_level.as_u8(), level);
    }
    assert!(account::set_gm(&ctx, "Operator", 4, &mut out).is_err());
    assert!(account::set_gm(&ctx, "Nobody", 1, &mut out).is_err());
    account::set_gm(&ctx, "Operator", 3, &mut out).unwrap();

    // ban: an end time and a reason, both optional.
    let (banned, until) = account::ban(&ctx, "Second", Some("2h"), Some("botting"), &mut out).unwrap();
    assert_eq!(until, Some(NOW + 7_200));
    let ban = ctx
        .storage
        .get_account_by_id(banned.id)
        .unwrap()
        .unwrap()
        .ban
        .unwrap();
    assert_eq!((ban.until, ban.reason.as_deref()), (until, Some("botting")));
    assert!(ban.is_active_at(NOW + 7_199));
    assert!(!ban.is_active_at(NOW + 7_200));
    let (_, until) = account::ban(&ctx, "Operator", None, None, &mut out).unwrap();
    assert_eq!(until, None);
    let ban = ctx
        .storage
        .get_account_by_id(created.id)
        .unwrap()
        .unwrap()
        .ban
        .unwrap();
    assert_eq!((ban.until, ban.reason.as_deref()), (None, None));
    assert!(ban.is_active_at(i64::MAX));

    // list: one line for each account with its level and ban, and never a hash.
    let mut listing = Vec::new();
    let accounts = account::list(&ctx, &mut listing).unwrap();
    assert_eq!(accounts.len(), 2);
    let listing = text(listing);
    let lines: Vec<_> = listing.lines().collect();
    assert_eq!(lines[0], "id\tname\tgm_level\tbanned\tcreated_at\tlast_login_at");
    assert!(lines[1].contains("Operator\t3\tyes (permanent)"), "{listing}");
    assert!(lines[2].contains("Second\t0\tyes ("), "{listing}");
    assert!(lines[2].contains(": botting)"), "{listing}");
    assert!(!listing.contains("argon2"), "{listing}");

    // unban clears the ban.
    account::unban(&ctx, "Operator", &mut out).unwrap();
    assert!(
        ctx.storage
            .get_account_by_id(created.id)
            .unwrap()
            .unwrap()
            .ban
            .is_none()
    );
    let out = text(out);
    for line in [
        "created account id=1 name=Operator",
        "updated password for account id=1 name=Operator",
        "set gm_level=3 for account id=1 name=Operator (was 0)",
        "banned account id=1 name=Operator until=permanent",
        "unbanned account id=1 name=Operator",
    ] {
        assert!(out.contains(line), "missing {line:?} in {out}");
    }
}

/// SRV-002: `character list | rename | move` and `migrate` on a stopped server's storage.
#[test]
fn srv_002_character_commands_list_rename_and_move_and_migrate_reports_the_schema() {
    let clock = ManualClock::new(NOW);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("server.sqlite");

    // migrate creates the schema, then reports it up to date.
    let mut out = Vec::new();
    let first = migrate(&path, None, &mut out).unwrap();
    assert!(!first.applied.is_empty());
    let again = migrate(&path, None, &mut out).unwrap();
    assert!(again.applied.is_empty());
    assert_eq!(again.from_version, first.to_version);
    let out = text(out);
    assert!(out.contains("migrated database schema from version 0"), "{out}");
    assert!(out.contains("database schema is up to date"), "{out}");

    let open = || SqliteStorage::open(&path, StorageConfig::default(), Arc::new(clock.clone())).unwrap();
    let storage = open();
    let hash = password::hash(
        PASSWORD,
        &PasswordHashConfig {
            memory_kib: 64,
            iterations: 1,
            ..PasswordHashConfig::default()
        },
    )
    .unwrap();
    let owner = storage.create_account("Owner", &hash).unwrap();
    for (slot, name, world) in [(0, "Walker", 1), (1, "Runner", 1), (0, "Elsewhere", 2)] {
        storage
            .create_character(&NewCharacter {
                account_id: owner.id,
                world,
                slot,
                name: name.to_owned(),
                nation: 1,
                race: 1,
                class: 1,
                appearance: Vec::new(),
                state: CharacterState {
                    zone: 1,
                    position: [4.0, 0.0, 4.0],
                    heading: 1.5,
                    hp: 10,
                    ..CharacterState::default()
                },
            })
            .unwrap();
    }
    drop(storage);

    // list: the first configured world unless another, or all, is asked for.
    let ctx = context(open(), &clock, AdminCommand::ReadOnly);
    let mut out = Vec::new();
    let options = ListCharactersOptions {
        world: None,
        all_worlds: false,
        account_name: None,
        include_deleted: false,
    };
    let listed = character::list(&ctx, &options, &mut out).unwrap();
    let names: Vec<_> = listed.iter().map(|character| character.name.as_str()).collect();
    assert_eq!(names, ["Walker", "Runner"]);
    let all = ListCharactersOptions {
        all_worlds: true,
        account_name: Some("Owner"),
        ..options.clone()
    };
    assert_eq!(character::list(&ctx, &all, &mut out).unwrap().len(), 3);
    let out = text(out);
    assert!(out.contains("Walker") && out.contains("Elsewhere"), "{out}");
    // A read-only context carries no content, so it cannot rename or move.
    assert!(matches!(
        character::rename(&ctx, "Walker", "Strider", None, false, &mut Vec::new()),
        Err(AdminError::ContentRequired)
    ));
    drop(ctx);

    // rename: the new name passes the name rule and must be free.
    let ctx = context(open(), &clock, AdminCommand::Rename);
    let mut out = Vec::new();
    assert!(matches!(
        character::rename(&ctx, "Walker", "", None, false, &mut out),
        Err(AdminError::InvalidCharacterName(_))
    ));
    assert!(character::rename(&ctx, "Walker", "Runner", None, false, &mut out).is_err());
    let renamed = character::rename(&ctx, "Walker", "Strider", None, false, &mut out).unwrap();
    assert_eq!(renamed.name, "Strider");
    assert!(ctx.storage.get_character_by_name(1, "Walker").unwrap().is_none());
    assert_eq!(
        ctx.storage
            .get_character_by_name(1, "Strider")
            .unwrap()
            .unwrap()
            .id,
        renamed.id
    );
    assert!(text(out).contains(&format!(
        "renamed character id={} world=1 from Walker to Strider",
        renamed.id
    )));
    drop(ctx);

    // move: a hosted zone and a place inside its terrain; the heading stays unless given.
    let ctx = context(open(), &clock, AdminCommand::Move(2));
    let mut out = Vec::new();
    for (zone, position) in [
        (3, [8.0, 0.0, 8.0]),
        (2, [80.0, 0.0, 8.0]),
        (2, [f32::NAN, 0.0, 8.0]),
    ] {
        assert!(matches!(
            character::move_character(&ctx, "Strider", zone, position, None, None, false, &mut out),
            Err(AdminError::InvalidArgument(_))
        ));
    }
    let id =
        character::move_character(&ctx, "Strider", 2, [8.0, 1.0, 9.0], None, None, false, &mut out).unwrap();
    assert_eq!(id, renamed.id);
    let state = ctx.storage.load_character(id).unwrap().unwrap().state;
    assert_eq!(
        (state.zone, state.position, state.heading),
        (2, [8.0, 1.0, 9.0], 1.5)
    );
    character::move_character(
        &ctx,
        &id.to_string(),
        2,
        [9.0, 0.0, 9.0],
        Some(0.5),
        None,
        true,
        &mut out,
    )
    .unwrap();
    let state = ctx.storage.load_character(id).unwrap().unwrap().state;
    assert_eq!((state.position, state.heading), ([9.0, 0.0, 9.0], 0.5));
}

/// SRV-002 (Q-1676): `account create --generate-password` makes up a password from the CSPRNG
/// that meets the configured rules, prints it once after the usual line, and stores it so that
/// it verifies. Two passwords are never the same.
#[test]
fn srv_002_account_create_generates_a_password_that_meets_the_rules_and_prints_it_once() {
    use cs_storage::PasswordRule;

    let readable = |password: &str| {
        password
            .bytes()
            .all(|byte| byte == b'-' || (byte.is_ascii_alphanumeric() && !b"0Oo1lI".contains(&byte)))
    };
    let default = account::generate_password(&PasswordRule::default()).unwrap();
    assert_eq!(default.len(), 23);
    assert_eq!(default.matches('-').count(), 3);
    assert!(
        default.split('-').all(|group| group.len() == 5),
        "{}",
        default.as_str()
    );
    assert!(readable(&default));
    let strict = PasswordRule {
        require_uppercase: true,
        require_lowercase: true,
        require_digit: true,
        require_symbol: true,
        ..PasswordRule::default()
    };
    for _ in 0..200 {
        assert!(
            strict
                .validate(&account::generate_password(&strict).unwrap())
                .is_ok()
        );
    }
    for (min_bytes, max_bytes) in [(40, 128), (8, 12), (23, 23)] {
        let rule = PasswordRule {
            min_bytes,
            max_bytes,
            ..strict.clone()
        };
        let password = account::generate_password(&rule).unwrap();
        assert!(rule.validate(&password).is_ok(), "{min_bytes}..={max_bytes}");
        assert!(readable(&password));
    }
    // Rules no generated password can meet are refused, without a password in the message.
    let impossible = PasswordRule {
        min_bytes: 10,
        max_bytes: 5,
        ..PasswordRule::default()
    };
    assert!(account::generate_password(&impossible).is_err());
    assert_ne!(
        account::generate_password(&PasswordRule::default()).unwrap(),
        account::generate_password(&PasswordRule::default()).unwrap()
    );

    let clock = ManualClock::new(NOW);
    let storage = SqliteStorage::open_in_memory(StorageConfig::default(), Arc::new(clock.clone())).unwrap();
    let ctx = context(storage, &clock, AdminCommand::AccountWrite);
    let mut out = Vec::new();
    let created = account::create_generated(&ctx, "Invitee", &mut out).unwrap();
    let out = text(out);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 2, "{out}");
    assert_eq!(
        lines[0],
        format!("created account id={} name=Invitee", created.id)
    );
    let printed = lines[1].strip_prefix("password: ").unwrap();
    assert_eq!(printed.len(), 23);
    let hash = ctx
        .storage
        .get_account_password_hash(created.id)
        .unwrap()
        .unwrap();
    assert!(password::verify(printed, &hash).unwrap());
    // A name the rules refuse creates nothing and makes up no password.
    let mut out = Vec::new();
    assert!(account::create_generated(&ctx, "no", &mut out).is_err());
    assert!(out.is_empty());

    // On a running server the password is made up on the operator's side and sent as typed.
    let (request, password) = account::generated_create_request("Remote".into(), &strict).unwrap();
    assert!(strict.validate(&password).is_ok());
    assert!(!request.describe().contains(password.as_str()));
    assert!(
        matches!(&request, crate::ops::protocol::Request::AccountCreate { name, .. } if name == "Remote")
    );
}

/// The log lines a scoped subscriber captured, as the server's log file would hold them.
#[derive(Clone, Default)]
struct Captured(Arc<std::sync::Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// SRV-031, ACC-008: a ban, an unban and every other account or character change names the way
/// its command came: the status socket, with the operator's uid and pid where the transport
/// reports them, or an offline admin command, with neither.
#[test]
fn srv_031_acc_008_admin_lines_name_the_status_socket_or_offline_path() {
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::srv_031_acc_008_admin_lines_name_the_status_socket_or_offline_path"
    )) {
        return;
    }
    use tracing_subscriber::layer::SubscriberExt as _;

    let clock = ManualClock::new(NOW);
    let storage = SqliteStorage::open_in_memory(StorageConfig::default(), Arc::new(clock.clone())).unwrap();
    let mut ctx = context(storage, &clock, AdminCommand::AccountWrite);
    let captured = Captured::default();
    let writer = captured.clone();
    let subscriber = tracing_subscriber::registry().with(
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(move || writer.clone()),
    );
    let mut out = Vec::new();
    tracing::subscriber::with_default(subscriber, || {
        account::create(&ctx, "Target", None, &mut PASSWORD.as_bytes(), &mut out).unwrap();
        ctx.path = CommandPath::StatusSocket {
            uid: Some(1000),
            pid: Some(4321),
        };
        account::ban(&ctx, "Target", Some("1h"), Some("drill"), &mut out).unwrap();
        account::unban(&ctx, "Target", &mut out).unwrap();
        account::set_gm(&ctx, "Target", 1, &mut out).unwrap();
        // A named pipe reports neither id.
        ctx.path = CommandPath::StatusSocket { uid: None, pid: None };
        account::ban(&ctx, "Target", None, None, &mut out).unwrap();
        ctx.path = CommandPath::Offline;
        account::unban(&ctx, "Target", &mut out).unwrap();
    });
    let text = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    // The one line of `message` and `event`, with the socket's ids or with none.
    let line = |message: &str, event: &str, ids: bool| {
        let found: Vec<_> = lines
            .iter()
            .copied()
            .filter(|line| {
                line.contains(&format!(": {message} "))
                    && line.contains(&format!("event=\"{event}\""))
                    && line.contains(" uid=1000 pid=4321") == ids
            })
            .collect();
        assert_eq!(found.len(), 1, "{message} (ids: {ids}):\n{text}");
        found[0]
    };
    for (message, event) in [
        ("banned account via status socket", "account_ban"),
        ("unbanned account via status socket", "account_unban"),
        ("changed account GM level via status socket", "account_set_gm"),
    ] {
        assert!(line(message, event, true).contains("account=Target "));
    }
    // The named pipe's ban and the offline lines carry no ids at all.
    for (message, event) in [
        ("banned account via status socket", "account_ban"),
        ("unbanned account via offline admin command", "account_unban"),
        ("created account via offline admin command", "account_create"),
    ] {
        let quiet = line(message, event, false);
        assert!(!quiet.contains("uid=") && !quiet.contains("pid="), "{quiet}");
    }
    assert!(!text.contains("admin CLI"), "{text}");
}
