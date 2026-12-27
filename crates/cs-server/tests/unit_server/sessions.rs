//! The login and character-select flow: the announced release (ARCH-020), writes before replies
//! (ARCH-091), registration (SES-004, ACC-005A), password hashes (ACC-002), bans (ACC-006), the
//! character list and creation checks (SES-011, SES-012, CHA-006), starting equipment (ITM-033),
//! the summaries' worn equipment (SRV-020), deletion (SES-013), selection of another account's
//! character (SES-014), the load timeout (SES-021), the ticket address binding through a listed
//! forwarder (SES-006, NET-005), and the strikes of pre-login timeouts against the forwarded source
//! (LIM-003, LIM-004), and the strikes of oversized and undecodable frames (LIM-004, LIM-010).

use std::net::SocketAddr;

use cs_bot::proto::{
    CharSummary, CreateAccountReason, CreateCharacter, CreateCharacterReason, CreationStat, DisconnectReason,
    LoginFailReason, MoveInput, MoveMode, Role, ServerMessage,
};
use cs_bot::{Bot, LeaveAnswer};
use cs_storage::{CharId, GmLevel};

use super::{
    Content, PASSWORD, Seed, Timed, WATCHDOG, WORLD, World, closed, hello, instance, message,
    session_barrier, zone_barrier,
};

// Stored creation stats, in their own file.
#[path = "sessions/creation_checks.rs"]
mod creation_checks;

/// Three nations, a race for each, two classes and the creation rows that pair them.
fn creation(characters: &str) -> Content {
    Content::new()
        .part("characters", characters)
        // The names of the creation tables below (GST-110).
        .file(
            "strings/en/nation.toml",
            "'nation.one' = 'One'\n'nation.two' = 'Two'\n'nation.three' = 'Three'\n",
        )
        .file(
            "strings/en/race.toml",
            "'race.one' = 'One'\n'race.two' = 'Two'\n'race.three' = 'Three'\n",
        )
        .file(
            "strings/en/class.toml",
            "'class.one' = 'One'\n'class.two' = 'Two'\n",
        )
        .file(
            "strings/en/stat.toml",
            "'stat.power' = 'Power'\n'stat.focus' = 'Focus'\n",
        )
        .file(
            "tables/nations.toml",
            "[[row]]\nid = 1\nname = 'nation.one'\n[[row]]\nid = 2\nname = 'nation.two'\n\
             [[row]]\nid = 3\nname = 'nation.three'\n",
        )
        .file(
            "tables/races.toml",
            "[[row]]\nid = 1\nnation = 1\nname = 'race.one'\ndefault_class = 1\nlooks = 0\n\
             face_count = 2\nhair_count = 2\n\
             [[row]]\nid = 2\nnation = 2\nname = 'race.two'\ndefault_class = 1\nlooks = 0\n\
             [[row]]\nid = 3\nnation = 3\nname = 'race.three'\ndefault_class = 2\nlooks = 0\n",
        )
        .file(
            "tables/classes.toml",
            "[[row]]\nid = 1\nname = 'class.one'\ncreate_slot = 1\nfavoured = [1]\n\
             [[row]]\nid = 2\nname = 'class.two'\ncreate_slot = 2\nfavoured = [1]\n",
        )
        .file(
            "tables/creation_stats.toml",
            "[[row]]\nid = 1\nname = 'stat.power'\nui_key = 'power'\norder = 0\n\
             [[row]]\nid = 4\nname = 'stat.focus'\nui_key = 'focus'\norder = 1\n",
        )
        .file(
            "tables/creation_stat_limits.toml",
            "[[row]]\nid = 1\nmin_points = 1\nmax_points = 2\n",
        )
        .file(
            "tables/creation.toml",
            "[[row]]\nid = 1\nrace = 1\nclass = 1\nbase = [5, 8]\npoints = 3\nright_hand = 0\n\
             left_hand = 0\nparts = []\n\
             [[row]]\nid = 2\nrace = 2\nclass = 1\nbase = [6, 8]\npoints = 3\nright_hand = 0\n\
             left_hand = 0\nparts = []\n\
             [[row]]\nid = 3\nrace = 3\nclass = 2\nbase = [7, 8]\npoints = 3\nright_hand = 0\n\
             left_hand = 0\nparts = []\n",
        )
        .file(
            "tables/stats.toml",
            "[[row]]\nid = 1\nkey = 'power'\nbonus = 3\n[[row]]\nid = 3\nkey = 'power_bonus'\n\
             [[row]]\nid = 4\nkey = 'focus'\n[[row]]\nid = 9\nkey = 'attack'\n",
        )
}

/// A valid request of the creation tables for (nation, race, class).
fn request(slot: u8, name: &str, (nation, race, class): (u8, u16, u16)) -> CreateCharacter {
    CreateCharacter {
        slot,
        name: name.to_owned(),
        nation,
        race,
        class,
        appearance: vec![0, 0],
        stats: vec![
            CreationStat { id: 1, points: 2 },
            CreationStat { id: 4, points: 1 },
        ],
    }
}

async fn create(bot: &mut Bot, request: CreateCharacter) -> CreateCharacterReason {
    bot.create_character(request).await.unwrap().result
}

/// ARCH-020: the server announces the content release it runs, and that file's hash, in its
/// answer to `Hello`, on the login and on the world connection, before any login.
#[tokio::test]
async fn arch_020_hello_ok_announces_the_running_content_release_and_its_hash() {
    let _timed = Timed::start("arch_020");
    let world = World::start(Content::new()).await;
    let file = std::fs::read(world._release.root.join("channels/live.release")).unwrap();
    let hash = cs_pack_core::BlobHash::digest(&file);
    let identity = world.server().content().release_identity();
    assert_eq!(identity.release.get(), 1);

    let mut login = world.connect().unwrap();
    let ok = login.hello(hello(Role::Login)).await.unwrap().unwrap();
    assert_eq!(ok.content_release, identity.release.get());
    assert_eq!(ok.release_hash, hash.as_bytes());
    let mut session = world.connect_world(WORLD).unwrap();
    let ok = session.hello(hello(Role::World)).await.unwrap().unwrap();
    assert_eq!(ok.content_release, 1);
    assert_eq!(ok.release_hash, hash.as_bytes());
    world.end().await;
}

/// ARCH-091: an account, a character and a saved position are in storage by the time the
/// client is told that the request succeeded.
#[tokio::test]
async fn arch_091_account_character_and_position_are_stored_when_the_reply_arrives() {
    let _timed = Timed::start("arch_091");
    let world = World::start_with(Content::new(), |config| config.login.open_registration = true).await;
    let store = world.storage();

    // An account: the read is queued the moment the result arrives.
    let mut login = world.connect().unwrap();
    login.hello(hello(Role::Login)).await.unwrap().unwrap();
    let pending = store.get_account_by_name("Durable").unwrap();
    assert!(pending.await.unwrap().is_none());
    let created = login.create_account("Durable", PASSWORD).await.unwrap();
    assert_eq!(created.result, CreateAccountReason::Ok);
    let account = store
        .get_account_by_name("Durable")
        .unwrap()
        .await
        .unwrap()
        .expect("the account was acknowledged before it was written");
    let logged = login.login("Durable", PASSWORD).await.unwrap().unwrap();
    assert_eq!(logged.account_id, account.id.0);
    let ticket = login.select_server(WORLD).await.unwrap();

    // A character.
    let mut bot = world.connect_world(WORLD).unwrap();
    bot.hello(hello(Role::World)).await.unwrap().unwrap();
    bot.ticket(&ticket.ticket).await.unwrap();
    let result = bot
        .create_character(CreateCharacter {
            stats: Vec::new(),
            ..request(0, "Keeper", (1, 1, 1))
        })
        .await
        .unwrap();
    assert_eq!(result.result, CreateCharacterReason::Ok);
    let id = CharId(result.summary.unwrap().id);
    let stored = store
        .load_character(id)
        .unwrap()
        .await
        .unwrap()
        .expect("the character was acknowledged before it was written");
    assert_eq!(
        (stored.name.as_str(), stored.account_id),
        ("Keeper", Some(account.id))
    );

    // A position: the character walks, leaves the world, and the answer to leaving comes after
    // the save.
    let entered = bot.select_character(id.0).await.unwrap();
    bot.zone_ready(entered.zone).await.unwrap();
    let [x, y, z] = entered.position;
    let target = [x + 0.5, y, z + 0.25];
    bot.move_input(MoveInput {
        seq: 1,
        tick: u32::MAX,
        position: target,
        heading: 0.0,
        mode: MoveMode::Walk,
        speed: None,
    })
    .unwrap();
    zone_barrier(&mut bot, entered.entity).await;
    world.tick_zone(WORLD, entered.zone, 1).await.unwrap();
    zone_barrier(&mut bot, entered.entity).await;
    assert_ne!(
        world.saved(id).await.position,
        target,
        "nothing is saved while it walks"
    );
    let answer = bot.return_to_character_select().await.unwrap();
    assert!(matches!(answer, LeaveAnswer::CharacterList(_)), "{answer:?}");
    let saved = world.saved(id).await;
    assert_eq!((saved.zone, saved.position), (entered.zone, target));
    world.end().await;
}

/// SES-004: `CreateAccount` is answered by `CreateAccountResult` with `disabled` unless the
/// server allows open registration, and then with `ok` or the reason the request fails for.
#[tokio::test]
async fn ses_004_create_account_answers_ok_or_its_reason() {
    let _timed = Timed::start("ses_004");
    let closed_world = World::start(Content::new()).await;
    let mut bot = closed_world.connect().unwrap();
    bot.hello(hello(Role::Login)).await.unwrap().unwrap();
    assert_eq!(
        bot.create_account("NewPlayer", PASSWORD).await.unwrap().result,
        CreateAccountReason::Disabled
    );
    assert!(
        closed_world
            .storage()
            .get_account_by_name("NewPlayer")
            .unwrap()
            .await
            .unwrap()
            .is_none()
    );
    closed_world.end().await;

    let world = World::start_with(Content::new(), |config| config.login.open_registration = true).await;
    world.account("Existing", GmLevel::Player).await;
    let from = SocketAddr::from(([203, 0, 113, 7], 4000));
    let mut bot = world.connect_from(from).unwrap();
    bot.hello(hello(Role::Login)).await.unwrap().unwrap();
    for (name, password, reason) in [
        ("!", PASSWORD, CreateAccountReason::NameInvalid),
        ("NewPlayer", "short", CreateAccountReason::PasswordWeak),
        ("EXISTING", PASSWORD, CreateAccountReason::NameTaken),
        ("NewPlayer", PASSWORD, CreateAccountReason::Ok),
        ("NewPlayer", PASSWORD, CreateAccountReason::NameTaken),
        ("Second", PASSWORD, CreateAccountReason::Ok),
        ("Third", PASSWORD, CreateAccountReason::Ok),
        // The fourth account of one address within a day (ACC-005).
        ("Fourth", PASSWORD, CreateAccountReason::RateLimited),
    ] {
        assert_eq!(
            bot.create_account(name, password).await.unwrap().result,
            reason,
            "{name} {password}"
        );
    }
    // The new account logs in with the password it registered, as a player.
    let logged = bot.login("NewPlayer", PASSWORD).await.unwrap().unwrap();
    assert_eq!(logged.gm_level, 0);
    let names: Vec<_> = world
        .storage()
        .list_accounts()
        .unwrap()
        .await
        .unwrap()
        .into_iter()
        .map(|account| account.name)
        .collect();
    assert_eq!(names, ["Existing", "NewPlayer", "Second", "Third"]);
    world.end().await;
}

/// ACC-005A: with `auto_register` on, a login naming an unknown account creates it under the
/// registration rules and logs in; a known account still needs its password.
#[tokio::test]
async fn acc_005a_auto_register_creates_an_unknown_account_at_login() {
    let _timed = Timed::start("acc_005a");
    let off = World::start(Content::new()).await;
    let mut bot = off.connect().unwrap();
    bot.hello(hello(Role::Login)).await.unwrap().unwrap();
    let fail = bot.login("Newcomer", PASSWORD).await.unwrap().unwrap_err();
    assert_eq!(fail.reason, LoginFailReason::BadCredentials);
    assert!(off.storage().list_accounts().unwrap().await.unwrap().is_empty());
    off.end().await;

    let world = World::start_with(Content::new(), |config| config.login.auto_register = true).await;
    let mut bot = world.connect().unwrap();
    bot.hello(hello(Role::Login)).await.unwrap().unwrap();
    // A name or password the rules refuse fails as any unknown login does, and creates nothing.
    for (name, password) in [("!", PASSWORD), ("Newcomer", "short")] {
        let fail = bot.login(name, password).await.unwrap().unwrap_err();
        assert_eq!(fail.reason, LoginFailReason::BadCredentials, "{name}");
    }
    assert!(world.storage().list_accounts().unwrap().await.unwrap().is_empty());

    let logged = bot.login("Newcomer", PASSWORD).await.unwrap().unwrap();
    assert_eq!(logged.gm_level, 0);
    let account = world
        .storage()
        .get_account_by_name("Newcomer")
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(account.id.0, logged.account_id);

    let mut other = world.connect().unwrap();
    other.hello(hello(Role::Login)).await.unwrap().unwrap();
    let fail = other
        .login("Newcomer", "a different password")
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(fail.reason, LoginFailReason::BadCredentials);
    assert_eq!(world.storage().list_accounts().unwrap().await.unwrap().len(), 1);
    world.end().await;
}

/// ACC-002: passwords are Argon2id hashes that record their parameters, by default 64 MiB, 3
/// passes, parallelism 1 and a 16-byte salt. A hash made with older parameters verifies, and the next
/// successful login replaces it with one under the server's current parameters before the login
/// is answered; a failed login and a login whose hash is current leave it as it is.
#[tokio::test]
async fn acc_002_argon2id_hash_records_its_parameters_and_a_successful_login_upgrades_it() {
    let _timed = Timed::start("acc_002");
    let defaults = cs_server::config::ServerConfig::load_with_env(None, &Default::default(), &[])
        .unwrap()
        .login
        .password_hash;
    assert_eq!(
        (
            defaults.memory_kib,
            defaults.iterations,
            defaults.parallelism,
            defaults.salt_len
        ),
        (64 * 1024, 3, 1, 16)
    );

    let world = World::start_with(Content::new(), |config| {
        config.login.password_hash.memory_kib = 128;
        config.login.password_hash.iterations = 2;
    })
    .await;
    let older = cs_storage::PasswordHashConfig {
        memory_kib: 64,
        iterations: 1,
        ..world.server().config().login.password_hash
    };
    let hash = cs_storage::password::hash(PASSWORD, &older).unwrap();
    let account = world
        .storage()
        .create_account("Upgrader", hash.clone())
        .unwrap()
        .await
        .unwrap()
        .id;
    let stored = async || {
        world
            .storage()
            .get_account_password_hash(account)
            .unwrap()
            .await
            .unwrap()
            .unwrap()
    };
    let mut bot = world.connect().unwrap();
    bot.hello(hello(Role::Login)).await.unwrap().unwrap();

    let fail = bot
        .login("Upgrader", "not the password")
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(fail.reason, LoginFailReason::BadCredentials);
    assert_eq!(stored().await.as_phc(), hash.as_phc());

    bot.login("Upgrader", PASSWORD).await.unwrap().unwrap();
    let upgraded = stored().await;
    assert!(
        upgraded.as_phc().starts_with("$argon2id$v=19$m=128,t=2,p=1$"),
        "{}",
        upgraded.as_phc()
    );
    let params = upgraded.params().unwrap();
    assert_eq!((params.algorithm.as_str(), params.salt_len), ("argon2id", 16));
    assert!(cs_storage::password::verify(PASSWORD, &upgraded).unwrap());

    // A hash already under the current parameters is kept as it is.
    let current = cs_storage::password::hash(PASSWORD, &world.server().config().login.password_hash).unwrap();
    let kept = world
        .storage()
        .create_account("Current", current.clone())
        .unwrap()
        .await
        .unwrap()
        .id;
    let mut again = world.connect().unwrap();
    again.hello(hello(Role::Login)).await.unwrap().unwrap();
    again.login("Current", PASSWORD).await.unwrap().unwrap();
    let after = world
        .storage()
        .get_account_password_hash(kept)
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.as_phc(), current.as_phc());
    world.end().await;
}

/// ACC-006: a ban has an optional end and a reason. Banning an online account disconnects it
/// with `banned` and nobody else; its next login gets `LoginFail { banned }` with the end.
#[tokio::test]
async fn acc_006_ban_disconnects_the_online_account_and_refuses_its_login() {
    let _timed = Timed::start("acc_006");
    let world = World::start(Content::new()).await;
    let timed = world.player(Seed::new("TimedBan")).await;
    let bystander = world.player(Seed::new("Bystander").at(8.0, 4.0)).await;
    let forever = world.account("PermanentBan", GmLevel::Player).await;
    let (mut banned, _, _) = world.join("TimedBan", timed).await;
    let (mut other, _, _) = world.join("Bystander", bystander).await;
    let mut waiting = world.connect().unwrap();
    waiting.hello(hello(Role::Login)).await.unwrap().unwrap();
    waiting.login("PermanentBan", PASSWORD).await.unwrap().unwrap();

    let account = world
        .storage()
        .get_account_by_name("TimedBan")
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    let session = world
        .server()
        .sessions()
        .unwrap()
        .claim(account.id)
        .await
        .expect_err("the account is online");
    let until = world.storage_now() + 3_600;
    world
        .server()
        .ban_account(account.id, Some(until), Some("botting".to_owned()))
        .await
        .unwrap();
    assert_eq!(closed(&mut banned).await, DisconnectReason::Banned);
    world.server().ban_account(forever, None, None).await.unwrap();
    assert_eq!(closed(&mut waiting).await, DisconnectReason::Banned);
    // The other session is still served.
    session_barrier(&mut other).await;

    let stored = world
        .storage()
        .get_account_by_id(account.id)
        .unwrap()
        .await
        .unwrap()
        .unwrap()
        .ban
        .unwrap();
    assert_eq!(
        (stored.until, stored.reason.as_deref()),
        (Some(until), Some("botting"))
    );

    let mut login = world.connect().unwrap();
    login.hello(hello(Role::Login)).await.unwrap().unwrap();
    for (name, end) in [
        ("TimedBan", Some(u64::try_from(until).unwrap())),
        ("PermanentBan", None),
    ] {
        let fail = login.login(name, PASSWORD).await.unwrap().unwrap_err();
        assert_eq!(
            (fail.reason, fail.until),
            (LoginFailReason::Banned, end),
            "{name}"
        );
    }
    // A wrong password on a banned account does not reveal the ban.
    let fail = login
        .login("TimedBan", "not the password")
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(fail.reason, LoginFailReason::BadCredentials);

    // Lifted, and with its old session ended, the account logs in again.
    tokio::time::timeout(WATCHDOG, session.wait_finished())
        .await
        .unwrap();
    world.storage().unban_account(account.id).unwrap().await.unwrap();
    login.login("TimedBan", PASSWORD).await.unwrap().unwrap();
    world.end().await;
}

/// SES-011: after the ticket the server sends `CharacterList` with exactly `characters.slots`
/// entries in slot order, each empty or the summary of the character in that slot.
#[tokio::test]
async fn ses_011_character_list_has_one_entry_for_each_slot_in_slot_order() {
    let _timed = Timed::start("ses_011");
    let world = World::start(creation("slots = 4\n")).await;
    let account = world.account("Owner", GmLevel::Player).await;
    let empty = world.account("Empty", GmLevel::Player).await;
    let mut third = Seed::new("Third");
    third.slot = 3;
    third.zone = 2;
    let third = world.character(account, third).await;
    let mut first = Seed::new("First");
    first.slot = 1;
    first.nation = 2;
    let first = world.character(account, first).await;
    // A character of another account is not in the list.
    world.character(empty, Seed::new("Stranger")).await;
    let mut state = world.saved(third).await;
    state.level = 7;
    world
        .storage()
        .save_character_state(third, state)
        .unwrap()
        .await
        .unwrap();

    let (mut bot, list) = world.world_session("Owner").await;
    assert_eq!(list.slots.len(), 4);
    assert!(list.slots[0].is_none() && list.slots[2].is_none());
    let one = list.slots[1].as_ref().unwrap();
    assert_eq!(
        (
            one.id,
            one.name.as_str(),
            one.nation,
            one.race,
            one.class,
            one.zone
        ),
        (first.0, "First", 2, 1, 1, 1)
    );
    let three = list.slots[3].as_ref().unwrap();
    assert_eq!(
        (
            three.id,
            three.name.as_str(),
            three.nation,
            three.level,
            three.zone
        ),
        (third.0, "Third", 1, 7, 2)
    );

    // A created character appears in its slot, numbered from 0 as `CreateCharacter.slot` is.
    let result = bot
        .create_character(request(0, "Zeroth", (1, 1, 1)))
        .await
        .unwrap();
    assert_eq!(result.result, CreateCharacterReason::Ok);
    let summary = result.summary.unwrap();
    assert_eq!(
        (summary.name.as_str(), summary.appearance.as_slice()),
        ("Zeroth", &[0, 0][..])
    );
    drop(bot);
    let (_bot, list) = world.world_session("Empty").await;
    assert_eq!(list.slots.len(), 4);
    assert_eq!(list.slots[0].as_ref().unwrap().name, "Stranger");
    assert!(list.slots[1..].iter().all(Option::is_none));
    world.end().await;
}

/// SES-012: `CreateCharacter` is checked in order: the slot, the name, then the nation, race,
/// class, appearance and stats; the first failing check names the reason.
#[tokio::test]
async fn ses_012_create_character_checks_slot_then_name_then_combination() {
    let _timed = Timed::start("ses_012");
    let world = World::start(creation("slots = 3\n")).await;
    world.account("Owner", GmLevel::Player).await;
    let other = world.account("Other", GmLevel::Player).await;
    world.character(other, Seed::new("Taken")).await;
    let (mut bot, list) = world.world_session("Owner").await;
    assert_eq!(list.slots.len(), 3);
    let valid = (1, 1, 1);

    // A slot at or beyond `characters.slots` is refused before the name is read.
    for slot in [3, 200] {
        let bad = CreateCharacter {
            class: 99,
            ..request(slot, "!", valid)
        };
        assert_eq!(create(&mut bot, bad).await, CreateCharacterReason::NotAllowed);
    }
    let made = bot.create_character(request(0, "HeroName", valid)).await.unwrap();
    assert_eq!(made.result, CreateCharacterReason::Ok);
    let summary = made.summary.unwrap();
    assert_eq!(
        (
            summary.name.as_str(),
            summary.nation,
            summary.race,
            summary.class,
            summary.level
        ),
        ("HeroName", 1, 1, 1, 1)
    );

    let cases = [
        // A used slot wins over a bad name and a bad class.
        (
            CreateCharacter {
                class: 99,
                ..request(0, "!", valid)
            },
            CreateCharacterReason::SlotUsed,
        ),
        // A bad name wins over a bad class.
        (
            CreateCharacter {
                class: 99,
                ..request(1, "!", valid)
            },
            CreateCharacterReason::NameInvalid,
        ),
        // Names are unique ignoring case, in the whole world.
        (
            CreateCharacter {
                class: 99,
                ..request(1, "hEROnAME", valid)
            },
            CreateCharacterReason::NameTaken,
        ),
        (request(1, "TAKEN", valid), CreateCharacterReason::NameTaken),
        // Then the combination: nation, race, class, appearance, stats.
        (
            request(1, "NewName", (2, 1, 1)),
            CreateCharacterReason::NotAllowed,
        ),
        (
            request(1, "NewName", (1, 2, 1)),
            CreateCharacterReason::NotAllowed,
        ),
        (
            request(1, "NewName", (1, 1, 2)),
            CreateCharacterReason::NotAllowed,
        ),
        (
            CreateCharacter {
                appearance: vec![0, 2],
                ..request(1, "NewName", valid)
            },
            CreateCharacterReason::NotAllowed,
        ),
        (
            CreateCharacter {
                stats: vec![
                    CreationStat { id: 1, points: 3 },
                    CreationStat { id: 4, points: 0 },
                ],
                ..request(1, "NewName", valid)
            },
            CreateCharacterReason::NotAllowed,
        ),
    ];
    for (message, expected) in cases {
        let text = format!("{message:?}");
        let result = bot.create_character(message).await.unwrap();
        assert_eq!(result.result, expected, "{text}");
        assert!(result.summary.is_none(), "{text}");
    }
    // Nothing a refusal named was written, and the request that passes every check is.
    assert_eq!(
        create(&mut bot, request(1, "NewName", valid)).await,
        CreateCharacterReason::Ok
    );
    let names: Vec<_> = world
        .storage()
        .list_characters(
            world
                .storage()
                .get_account_by_name("Owner")
                .unwrap()
                .await
                .unwrap()
                .unwrap()
                .id,
            WORLD,
        )
        .unwrap()
        .await
        .unwrap()
        .into_iter()
        .map(|character| character.name)
        .collect();
    assert_eq!(names, ["HeroName", "NewName"]);
    world.end().await;
}

/// SES-013: `DeleteCharacter` is answered by `DeleteCharacterResult`: `not_found` for an ID that
/// is not one of the account's listed characters, `level_too_high` above
/// `characters.delete_max_level` (a character at it may go), `name_mismatch` unless the typed
/// name equals the character's under full case folding, else `ok` and the character is gone. With
/// `characters.delete` false every request is `not_allowed` and nothing is deleted.
#[tokio::test]
async fn ses_013_delete_character_checks_policy_listing_level_and_folded_name() {
    use cs_bot::proto::DeleteCharacterReason as Reason;
    let _timed = Timed::start("ses_013");
    let world = World::start(creation("slots = 3\ndelete_max_level = 5\n")).await;
    let account = world.account("Owner", GmLevel::Player).await;
    let other = world.account("Other", GmLevel::Player).await;
    let stranger = world.character(other, Seed::new("Stranger")).await;
    let folded = world.character(account, Seed::new("Straße")).await;
    let mut levelled = Vec::new();
    for (slot, name, level) in [(1, "Veteran", 6), (2, "Fifth", 5)] {
        let mut seed = Seed::new(name);
        seed.slot = slot;
        let id = world.character(account, seed).await;
        levelled.push(id);
        let mut state = world.saved(id).await;
        state.level = level;
        world
            .storage()
            .save_character_state(id, state)
            .unwrap()
            .await
            .unwrap();
    }
    let [veteran, fifth] = levelled[..] else {
        unreachable!()
    };

    let (mut bot, list) = world.world_session("Owner").await;
    assert_eq!(list.slots.iter().flatten().count(), 3);
    let mut delete = async |id: CharId, name: &str| bot.delete_character(id.0, name).await.unwrap().result;
    // Another account's character, and an ID that names no character.
    assert_eq!(delete(stranger, "Stranger").await, Reason::NotFound);
    assert_eq!(
        delete(CharId(stranger.0 + 1_000), "Stranger").await,
        Reason::NotFound
    );
    assert_eq!(delete(veteran, "Veteran").await, Reason::LevelTooHigh);
    assert_eq!(delete(folded, "Strase").await, Reason::NameMismatch);
    assert_eq!(delete(folded, "STRASSE").await, Reason::Ok);
    assert_eq!(delete(folded, "Straße").await, Reason::NotFound);
    assert_eq!(delete(fifth, "fIFTH").await, Reason::Ok);
    drop(bot);
    let (_bot, list) = world.world_session("Owner").await;
    let names: Vec<_> = list
        .slots
        .iter()
        .flatten()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(names, ["Veteran"]);
    let (_bot, list) = world.world_session("Other").await;
    assert_eq!(list.slots.iter().flatten().count(), 1);
    world.end().await;

    let world = World::start(creation("slots = 3\ndelete = false\n")).await;
    let account = world.account("Owner", GmLevel::Player).await;
    let keeper = world.character(account, Seed::new("Keeper")).await;
    let (mut bot, _) = world.world_session("Owner").await;
    let result = bot.delete_character(keeper.0, "Keeper").await.unwrap();
    assert_eq!(result.result, Reason::NotAllowed);
    drop(bot);
    let (_bot, list) = world.world_session("Owner").await;
    assert_eq!(list.slots[0].as_ref().unwrap().name, "Keeper");
    world.end().await;
}

/// SES-014 (WAR-042, Q-1671): `SelectCharacter` for another account's character is refused
/// with `Disconnect { other }` before the character is marked as being selected. With the
/// selection gate closed, the refused request never waits at it and never ends as an
/// abandoned selection, and the owner's own selection, made meanwhile, is marked at once and
/// enters the world.
#[tokio::test]
async fn ses_014_another_accounts_character_is_refused_before_it_is_marked_selecting() {
    let _timed = Timed::start("ses_014_foreign_selection");
    let world = World::start(Content::new()).await;
    let owned = world.player(Seed::new("Owner")).await;
    world.player(Seed::new("Stranger").at(8.0, 4.0)).await;
    let server = world.server();
    let gates = || {
        let (offline_waiting, offline_finished, selecting) = server.test_award_race(None, None).unwrap();
        let (_, abandoned) = server.test_award_hand_back(None).unwrap();
        (offline_waiting, offline_finished, selecting, abandoned)
    };
    server.test_award_race(None, Some(true)).unwrap();

    let mut stranger = world.selecting("Stranger", owned).await;
    assert_eq!(closed(&mut stranger).await, DisconnectReason::Other);
    assert_eq!(gates(), (0, 0, 0, 0));

    // The owner's selection is marked and waits at the gate; a refused one meanwhile changes
    // nothing there.
    let mut owner = world.selecting("Owner", owned).await;
    tokio::time::timeout(WATCHDOG, async {
        while gates().2 != 1 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the owner's selection was not marked");
    let mut stranger = world.selecting("Stranger", owned).await;
    assert_eq!(closed(&mut stranger).await, DisconnectReason::Other);
    assert_eq!(gates(), (0, 0, 1, 0));

    server.test_award_race(None, Some(false)).unwrap();
    let entered = message(&mut owner, |message| match message {
        ServerMessage::EnterWorld(entered) => Some(entered),
        _ => None,
    })
    .await;
    owner.zone_ready(entered.zone).await.unwrap();
    assert_eq!(gates(), (0, 0, 0, 0));
    assert!(matches!(
        owner.logout().await.unwrap(),
        LeaveAnswer::Disconnected(_)
    ));
    world.end().await;
}

/// CHA-006: with `characters.one_nation_per_account`, a second character of the account in the
/// world must be of the first one's nation; without it (the default) any nation is allowed.
#[tokio::test]
async fn cha_006_one_nation_per_account_refuses_creation_in_another_nation() {
    let _timed = Timed::start("cha_006");
    for (one_nation, second) in [
        (true, CreateCharacterReason::NotAllowed),
        (false, CreateCharacterReason::Ok),
    ] {
        let characters = if one_nation {
            "slots = 4\none_nation_per_account = true\n"
        } else {
            "slots = 4\n"
        };
        let world = World::start(creation(characters)).await;
        world.account("Owner", GmLevel::Player).await;
        world.account("Other", GmLevel::Player).await;
        let (mut bot, _) = world.world_session("Owner").await;
        assert_eq!(
            create(&mut bot, request(0, "FirstOfTwo", (2, 2, 1))).await,
            CreateCharacterReason::Ok
        );
        assert_eq!(create(&mut bot, request(1, "Elsewhere", (1, 1, 1))).await, second);
        assert_eq!(create(&mut bot, request(2, "Third", (3, 3, 2))).await, second);
        // The account's own nation is always allowed.
        assert_eq!(
            create(&mut bot, request(3, "SameNation", (2, 2, 1))).await,
            CreateCharacterReason::Ok
        );
        // Another account is not bound by this one's nation.
        let (mut other, _) = world.world_session("Other").await;
        assert_eq!(
            create(&mut other, request(0, "Free", (1, 1, 1))).await,
            CreateCharacterReason::Ok
        );
        world.end().await;
    }
}

/// CHA-002 (Q-2084): a new character starts with `characters.start_points` national points: they
/// are stored as its standing and its first `SelfStats` carries them as the `points.stat` stat
/// (WAR-042). Without the key it starts with 0.
#[tokio::test]
async fn cha_002_q_2084_new_character_starts_with_start_points() {
    let _timed = Timed::start("cha_002_start_points");
    for (characters, points) in [("slots = 2\nstart_points = 250\n", 250), ("slots = 2\n", 0)] {
        let content = creation(characters).file(
            "tables/stats.toml",
            "[[row]]\nid = 1\nkey = 'power'\nbonus = 3\n[[row]]\nid = 3\nkey = 'power_bonus'\n\
             [[row]]\nid = 4\nkey = 'focus'\n[[row]]\nid = 9\nkey = 'attack'\n\
             [[row]]\nid = 32\nkey = 'national_points'\n",
        );
        let world = World::start(content).await;
        world.account("Owner", GmLevel::Player).await;
        let (mut bot, _) = world.world_session("Owner").await;
        let result = bot
            .create_character(request(0, "Pointed", (1, 1, 1)))
            .await
            .unwrap();
        assert_eq!(result.result, CreateCharacterReason::Ok);
        let id = CharId(result.summary.unwrap().id);
        let saved = world.saved(id).await;
        assert_eq!(
            (saved.standing.points, saved.standing.points_month),
            (points, 0),
            "{characters}"
        );
        let entered = bot.select_character(id.0).await.unwrap();
        let national: Vec<_> = entered
            .self_state
            .stats
            .iter()
            .filter(|stat| stat.id == 32)
            .map(|stat| stat.value)
            .collect();
        assert_eq!(national, [i32::try_from(points).unwrap()], "{characters}");
        world.end().await;
    }
}

/// The creation tables of [`creation`] with `characters` and `items` as profile parts, five part
/// slots in an order unlike the package's (`lower`, `upper`, `head`), three body slots (none for
/// `face` or `hands`) and the items they hold: row 1 (race 1) wears both hands and two parts and
/// names an unknown item, part slots with no body slot and an index past the last part slot;
/// row 2 (race 2) names a 0 and an unknown hand item, a 0 part and one worn part.
fn start_equipment(characters: &str, items: &str) -> Content {
    creation(characters)
        .part("items", items)
        .file(
            "profile/looks.toml",
            "part_slots = ['hands', 'upper', 'face', 'lower', 'feet']\n\
             plug_slots = ['right_hand', 'back', 'mantle']\n",
        )
        .file(
            "tables/equipment_slots.toml",
            "[[row]]\nid = 0\nkey = 'right_hand'\nrole = 'right_hand'\n\
             [[row]]\nid = 1\nkey = 'left_hand'\nrole = 'left_hand'\n\
             [[row]]\nid = 2\nkey = 'chest'\nrole = 'body'\npart_slot = 'upper'\n\
             [[row]]\nid = 3\nkey = 'legs'\nrole = 'body'\npart_slot = 'lower'\n\
             [[row]]\nid = 4\nkey = 'boots'\nrole = 'body'\npart_slot = 'feet'\n",
        )
        .file(
            "tables/items.toml",
            "[[row]]\nid = 1001\nname = 'items.sword'\nslots = [0]\n\
             [[row]]\nid = 1002\nname = 'items.shield'\nslots = [1]\n\
             [[row]]\nid = 2001\nname = 'items.coat'\nslots = [2]\n\
             [[row]]\nid = 2002\nname = 'items.trousers'\nslots = [3]\n\
             [[row]]\nid = 2003\nname = 'items.mask'\n\
             [[row]]\nid = 2004\nname = 'items.gloves'\n\
             [[row]]\nid = 2005\nname = 'items.extra'\n",
        )
        .file(
            "tables/creation.toml",
            "[[row]]\nid = 1\nrace = 1\nclass = 1\nbase = [5, 8]\npoints = 3\nright_hand = 1001\n\
             left_hand = 1002\nparts = [2004, 2001, 2003, 2002, 9999, 2005]\n\
             [[row]]\nid = 2\nrace = 2\nclass = 1\nbase = [6, 8]\npoints = 3\nright_hand = 0\n\
             left_hand = 9999\nparts = [0, 2001]\n\
             [[row]]\nid = 3\nrace = 3\nclass = 2\nbase = [7, 8]\npoints = 3\nright_hand = 0\n\
             left_hand = 0\nparts = []\n",
        )
}

/// Creates a character of (nation, race, class) in `slot` and returns what it wears, as
/// (slot, item) in slot order, checking that every worn item has its own serial.
async fn created_wearing(
    world: &World,
    bot: &mut Bot,
    slot: u8,
    (nation, race, class): (u8, u16, u16),
) -> Vec<(u16, u32)> {
    let result = bot
        .create_character(request(slot, &format!("Starter{slot}"), (nation, race, class)))
        .await
        .unwrap();
    assert_eq!(result.result, CreateCharacterReason::Ok);
    let saved = world.saved(CharId(result.summary.unwrap().id)).await;
    let mut serials: Vec<_> = saved.inventory.iter().map(|slot| slot.item.serial).collect();
    serials.sort_unstable();
    serials.dedup();
    assert_eq!(serials.len(), saved.inventory.iter().count());
    assert!(serials.iter().all(|&serial| serial != 0));
    let mut worn: Vec<_> = saved
        .inventory
        .iter()
        .map(|slot| {
            assert_eq!(slot.place.area, 0, "{slot:?}");
            assert_eq!(slot.item.count, 1, "{slot:?}");
            (slot.place.index, slot.item.item)
        })
        .collect();
    worn.sort_unstable();
    worn
}

/// ITM-033: a new character wears its creation row's `right_hand` and `left_hand` in the hand
/// slots, and each `parts` entry i in the body slot whose `part_slot` is the i-th part slot of
/// `looks.part_slots`; entries that are 0, unknown, or name a part slot with no body slot (or an
/// index past the last part slot) are not worn, and creation still succeeds.
#[tokio::test]
async fn itm_033_new_character_wears_its_creation_row_by_part_slot_order() {
    let _timed = Timed::start("itm_033_creation");
    let world = World::start(start_equipment("slots = 2\n", "")).await;
    world.account("Owner", GmLevel::Player).await;
    let (mut bot, _) = world.world_session("Owner").await;
    // Part slot 1 is `upper` (slot 2, `chest`), part slot 3 is `lower` (slot 3, `legs`); `hands`
    // and `face` have no body slot, `feet` names an unknown item and 2005 has no part slot.
    assert_eq!(
        created_wearing(&world, &mut bot, 0, (1, 1, 1)).await,
        [(0, 1001), (1, 1002), (2, 2001), (3, 2002)]
    );
    // A 0 right hand, an unknown left hand and a 0 first part: only the upper part is worn.
    assert_eq!(created_wearing(&world, &mut bot, 1, (2, 2, 1)).await, [(2, 2001)]);
    world.end().await;
}

/// ITM-033: `characters.start_equipment = "none"` turns starting equipment off, set in
/// `profile/characters.toml` or as `[characters]` in `profile/items.toml` (ITM-100), and
/// creation still succeeds.
#[tokio::test]
async fn itm_033_start_equipment_none_wears_nothing() {
    let _timed = Timed::start("itm_033_none");
    for (characters, items) in [
        ("slots = 2\nstart_equipment = 'none'\n", ""),
        ("slots = 2\n", "[characters]\nstart_equipment = 'none'\n"),
    ] {
        let world = World::start(start_equipment(characters, items)).await;
        world.account("Owner", GmLevel::Player).await;
        let (mut bot, _) = world.world_session("Owner").await;
        assert_eq!(created_wearing(&world, &mut bot, 0, (1, 1, 1)).await, []);
        world.end().await;
    }
}

/// SRV-020, ITM-032 (engine#121): `CharSummary.equipment` is the stored character's worn-area rows as (slot, item)
/// in slot order, every worn slot (`legs` here is not `shown`, ITM-032) and no carried item; a character wearing
/// nothing lists none. `CharacterList` and a created character's `CreateCharacterResult` both carry it.
#[tokio::test]
async fn srv_020_char_summary_lists_every_worn_slot_of_the_stored_character() {
    let _timed = Timed::start("srv_020_summary");
    let content = start_equipment("slots = 3\n", "").file(
        "tables/equipment_slots.toml",
        "[[row]]\nid = 0\nkey = 'right_hand'\nrole = 'right_hand'\n\
         [[row]]\nid = 1\nkey = 'left_hand'\nrole = 'left_hand'\n\
         [[row]]\nid = 2\nkey = 'chest'\nrole = 'body'\npart_slot = 'upper'\n\
         [[row]]\nid = 3\nkey = 'legs'\nrole = 'body'\npart_slot = 'lower'\nshown = false\n\
         [[row]]\nid = 4\nkey = 'boots'\nrole = 'body'\npart_slot = 'feet'\n",
    );
    let world = World::start(content).await;
    let account = world.account("Owner", GmLevel::Player).await;
    // Worn legs and right hand, and a coat carried in area 1.
    let dressed = Seed::new("Dressed").items(vec![
        instance(0, 3, 11, 2002, 1),
        instance(0, 0, 12, 1001, 1),
        instance(1, 0, 13, 2001, 1),
    ]);
    world.character(account, dressed).await;
    let mut bare = Seed::new("Bare").items(vec![instance(1, 0, 14, 1002, 1)]);
    bare.slot = 1;
    world.character(account, bare).await;
    let worn = |summary: &CharSummary| {
        summary
            .equipment
            .iter()
            .map(|entry| (entry.slot, entry.item))
            .collect::<Vec<_>>()
    };

    let (mut bot, list) = world.world_session("Owner").await;
    assert_eq!(worn(list.slots[0].as_ref().unwrap()), [(0, 1001), (3, 2002)]);
    assert_eq!(worn(list.slots[1].as_ref().unwrap()), []);
    // A new character's summary lists the creation row's items it wears (ITM-033).
    let result = bot
        .create_character(request(2, "Starter", (1, 1, 1)))
        .await
        .unwrap();
    assert_eq!(result.result, CreateCharacterReason::Ok);
    let starting = [(0, 1001), (1, 1002), (2, 2001), (3, 2002)];
    assert_eq!(worn(result.summary.as_ref().unwrap()), starting);
    drop(bot);
    world.released("Owner").await;
    let (_bot, list) = world.world_session("Owner").await;
    assert_eq!(worn(list.slots[0].as_ref().unwrap()), [(0, 1001), (3, 2002)]);
    assert_eq!(worn(list.slots[1].as_ref().unwrap()), []);
    assert_eq!(worn(list.slots[2].as_ref().unwrap()), starting);
    world.end().await;
}

/// SES-021: while its zone loads the character is in no zone and is sent no entity updates;
/// the load times out after `load_timeout` (120 s by default) and the session ends.
#[tokio::test]
async fn ses_021_zone_load_times_out_after_120_seconds_with_no_entity_updates_queued() {
    let _timed = Timed::start("ses_021");
    let world = World::start(Content::new()).await;
    assert_eq!(
        world.server().config().worlds[0].load_timeout,
        std::time::Duration::from_secs(120)
    );
    let loading = world.player(Seed::new("Loading")).await;
    let neighbour = world.player(Seed::new("Neighbour").at(7.0, 4.0)).await;
    let (mut seen, seen_entity, _) = world.join("Neighbour", neighbour).await;

    let (mut bot, _) = world.world_session("Loading").await;
    let entered = bot.select_character(loading.0).await.unwrap();
    assert_eq!(entered.zone, 1);
    // The neighbour walks next to the loading character while ticks run.
    for step in 1..=3u16 {
        seen.move_input(MoveInput {
            seq: step,
            tick: u32::MAX,
            position: [7.0, 0.0, 4.0 + f32::from(step) * 0.2],
            heading: 0.0,
            mode: MoveMode::Walk,
            speed: None,
        })
        .unwrap();
        zone_barrier(&mut seen, seen_entity).await;
        world.tick_zone(WORLD, 1, 1).await.unwrap();
    }
    // The loading character has not joined the zone: its neighbour was never shown it.
    let shown = zone_barrier(&mut seen, seen_entity).await;
    assert!(
        !shown
            .iter()
            .any(|message| matches!(message, ServerMessage::EntitySpawn(_))),
        "{shown:?}"
    );

    // Only the load timer is left to wait for: the paused Tokio clock jumps to it, so this runs
    // unheld (TST-007). A jump stops at each timer it reaches, and what ends the wait runs on the
    // runtime: the deadline closes the session on its own task and the `Disconnect` crosses the
    // in-memory link, so no wait off the runtime can carry the clock past the deadline unseen.
    tokio::time::pause();
    let started = tokio::time::Instant::now();
    let mut queued = Vec::new();
    let reason = loop {
        match tokio::time::timeout(std::time::Duration::from_secs(600), bot.recv())
            .await
            .expect("the load never timed out")
        {
            Ok(message) => queued.push(message),
            Err(cs_bot::BotError::Disconnected(reason)) => break reason,
            Err(error) => panic!("{error}"),
        }
    };
    let waited = started.elapsed();
    tokio::time::resume();
    assert_eq!(reason, DisconnectReason::Timeout);
    assert!(
        (118..=121).contains(&waited.as_secs()),
        "timed out after {waited:?}"
    );
    assert!(
        !queued.iter().any(|message| matches!(
            message,
            ServerMessage::EntitySpawn(_)
                | ServerMessage::EntityMove(_)
                | ServerMessage::EntityDespawn(_)
                | ServerMessage::EntityState(_)
        )),
        "{queued:?}"
    );
    // The character was logged out: its account can log in again.
    let (mut again, _) = world.world_session("Loading").await;
    let entered = again.select_character(loading.0).await.unwrap();
    again.zone_ready(entered.zone).await.unwrap();
    world.end().await;
}

/// The listed forwarder of the next test, as the server sees every connection's TCP peer.
const FORWARDER: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::new(10, 77, 0, 1)), 41000);

/// A connection through [`FORWARDER`] to the login listener (`to` is `None`) or to a world's,
/// for the player at `source`:`port`: the forwarder's PROXY v2 header comes first (NET-005).
async fn through_forwarder(world: &World, to: Option<u16>, source: [u8; 4], port: u16) -> Bot {
    let mut header = b"\r\n\r\n\0\r\nQUIT\n".to_vec();
    header.extend_from_slice(&[0x21, 0x11, 0, 12]);
    header.extend_from_slice(&source);
    header.extend_from_slice(&[10, 77, 0, 2]);
    header.extend_from_slice(&port.to_be_bytes());
    header.extend_from_slice(&15100u16.to_be_bytes());
    let connection = world
        .connect_through_proxy(to, FORWARDER, &header)
        .await
        .unwrap()
        .expect("a PROXY command makes a connection");
    Bot::from_connection(connection)
}

/// SES-006, SES-010, NET-005 (Q-1658): behind a TCP forwarder that every connection comes from,
/// the login and the dedicated world listener both take the player's address from the listed
/// forwarder's PROXY v2 header. The login session binds the ticket to it, the world session
/// redeems it from it, and a ticket redeemed from another forwarded address is refused.
#[tokio::test]
async fn ses_006_the_ticket_address_binding_holds_through_a_listed_forwarder_on_both_roles() {
    let _timed = Timed::start("ses_006_forwarder");
    let world = World::start_with(Content::new(), |config| {
        config.trusted_proxies = vec![FORWARDER.ip()];
        config.worlds[0].address = "127.0.0.2".into();
    })
    .await;
    assert_ne!(world.server().world_addr(WORLD), world.server().login_addr());
    world.account("Forwarded", GmLevel::Player).await;
    let player = [198, 51, 100, 7];

    let mut login = through_forwarder(&world, None, player, 50000).await;
    login.hello(hello(Role::Login)).await.unwrap().unwrap();
    login.login("Forwarded", PASSWORD).await.unwrap().unwrap();
    let ticket = login.select_server(WORLD).await.unwrap();

    // Another player behind the same forwarder cannot redeem it.
    let mut elsewhere = through_forwarder(&world, Some(WORLD), [198, 51, 100, 8], 50000).await;
    elsewhere.hello(hello(Role::World)).await.unwrap().unwrap();
    let refused = tokio::time::timeout(WATCHDOG, elsewhere.ticket(&ticket.ticket))
        .await
        .unwrap();
    assert!(
        matches!(
            refused,
            Err(cs_bot::BotError::Disconnected(DisconnectReason::Kicked))
        ),
        "{refused:?}"
    );
    // Nor can the forwarder itself without a header: a listed address must send one.
    assert!(world.connect_world_from(WORLD, FORWARDER).is_err());

    // The player, on a new connection (another source port) through the forwarder, enters.
    let mut entering = through_forwarder(&world, Some(WORLD), player, 50001).await;
    entering.hello(hello(Role::World)).await.unwrap().unwrap();
    let list = tokio::time::timeout(WATCHDOG, entering.ticket(&ticket.ticket))
        .await
        .unwrap()
        .unwrap();
    assert!(list.slots.iter().all(Option::is_none));
    world.end().await;
}

/// Wait for `bot`'s connection to end, skipping anything it is sent first; the reason.
async fn disconnected(bot: &mut Bot) -> DisconnectReason {
    loop {
        match tokio::time::timeout(std::time::Duration::from_secs(600), bot.recv())
            .await
            .expect("the connection never ended")
        {
            Ok(_) => {}
            Err(cs_bot::BotError::Disconnected(reason)) => break reason,
            Err(error) => panic!("{error}"),
        }
    }
}

/// LIM-003, LIM-004, NET-005: a connection through the listed forwarder that the transport cuts at
/// a NET-031 timeout before its login completes (no first message; a `Hello` and then nothing until
/// the login deadline) is a strike against the PROXY source, never the forwarder. A peer's own
/// `Disconnect { timeout }` is not. At the second strike the source is blocked; the forwarder and
/// another source behind it still connect.
#[tokio::test]
async fn lim_003_pre_login_timeouts_strike_the_forwarded_source_and_never_the_forwarder() {
    let _timed = Timed::start("lim_003_pre_login_timeouts");
    let world = World::start_with(Content::new(), |config| {
        config.trusted_proxies = vec![FORWARDER.ip()];
        config.limits.auto_block_violations = 2;
    })
    .await;
    let limits = world.server().limits_for_test().unwrap();
    let slow = [198, 51, 100, 30];
    let slow_ip = std::net::IpAddr::from(slow);
    // Only the transport timers are left to wait for: the paused Tokio clock jumps to them, and a
    // second of it lets every task finish what a close started. It runs unheld (TST-007): no step
    // here waits on work off the runtime (no login, no storage), and the only Tokio deadline, 600 s
    // a message, lies past every transport timer it waits for.
    tokio::time::pause();
    let settle = || tokio::time::sleep(std::time::Duration::from_secs(1));

    // The peer says it timed out: its own close, not a strike.
    let leaving = through_forwarder(&world, None, slow, 50001).await;
    leaving.close(DisconnectReason::Timeout);
    drop(leaving);
    settle().await;
    assert_eq!(limits.stats().logged_addresses, 0);

    // No first message: cut at the first-message timeout (5 s). One strike, logged for the source.
    let mut silent = through_forwarder(&world, None, slow, 50000).await;
    assert_eq!(disconnected(&mut silent).await, DisconnectReason::Timeout);
    settle().await;
    assert_eq!(limits.stats().logged_addresses, 1);
    assert!(!limits.is_blocked(slow_ip));

    // A `Hello`, then nothing: cut at the login deadline (30 s). The second strike blocks.
    let mut idle = through_forwarder(&world, None, slow, 50002).await;
    idle.hello(hello(Role::Login)).await.unwrap().unwrap();
    assert_eq!(disconnected(&mut idle).await, DisconnectReason::Timeout);
    settle().await;
    tokio::time::resume();
    assert!(limits.is_blocked(slow_ip));
    assert!(!limits.is_blocked(FORWARDER.ip()));
    assert_eq!(limits.stats().logged_addresses, 1);

    let mut header = b"\r\n\r\n\0\r\nQUIT\n".to_vec();
    header.extend_from_slice(&[0x21, 0x11, 0, 12]);
    header.extend_from_slice(&slow);
    header.extend_from_slice(&[10, 77, 0, 2, 0xC3, 0x53, 0x3B, 0x1C]);
    assert!(
        world
            .connect_through_proxy(None, FORWARDER, &header)
            .await
            .is_err()
    );
    let mut other = through_forwarder(&world, None, [198, 51, 100, 31], 50000).await;
    other.hello(hello(Role::Login)).await.unwrap().unwrap();
    world.end().await;
}

/// The server's frames on a raw connection until it closes: the reason of its `Disconnect`, if
/// one was sent. With `until_hello_ok`, returns `None` as soon as `HelloOk` arrives instead.
async fn raw_frames(stream: &mut tokio::io::DuplexStream, until_hello_ok: bool) -> Option<DisconnectReason> {
    use cs_bot::proto::{Direction, FrameReader};
    use tokio::io::AsyncReadExt;
    let mut reader = FrameReader::new(Direction::ServerToClient, 1 << 20);
    let mut buffer = [0; 4096];
    let mut reason = None;
    tokio::time::timeout(WATCHDOG, async {
        loop {
            let read = stream.read(&mut buffer).await.unwrap_or(0);
            if read == 0 {
                return;
            }
            let mut input = &buffer[..read];
            while let Some(frame) = reader.read(&mut input).unwrap() {
                match ServerMessage::decode(frame.id, &frame.body, 0) {
                    Ok(ServerMessage::HelloOk(_)) if until_hello_ok => return,
                    Ok(ServerMessage::Disconnect(disconnect)) => reason = Some(disconnect.reason),
                    _ => {}
                }
            }
        }
    })
    .await
    .expect("the server neither answered nor closed");
    reason
}

/// Wait until `condition` holds.
async fn until(what: &str, condition: impl Fn() -> bool) {
    tokio::time::timeout(WATCHDOG, async {
        while !condition() {
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what} never happened"));
}

/// LIM-004, LIM-010, NET-022 (Q-1685): clients never send a frame over the limit or one that does
/// not decode, so each is a strike against its sender, before login and in the world. A frame
/// declared over the 4 KiB pre-login limit is the first strike; a `Login` whose password claims
/// more bytes than follow, after `Hello`, is the second and blocks the address. A character in the
/// world that sends an unknown message ID takes a strike for its own address.
#[tokio::test]
async fn lim_004_oversized_and_undecodable_frames_each_strike_their_sender() {
    use cs_bot::proto::{ClientMessage, Direction, FrameWriter, Login};
    use tokio::io::AsyncWriteExt;

    let _timed = Timed::start("lim_004_malformed_frames");
    let world = World::start_with(Content::new(), |config| {
        config.limits.auto_block_violations = 2;
    })
    .await;
    let limits = world.server().limits_for_test().unwrap();
    let sender = std::net::IpAddr::from([192, 0, 2, 40]);
    let client_frame = |id: u16, body: &[u8]| {
        FrameWriter::new(Direction::ClientToServer, 1 << 20)
            .write(id, body)
            .unwrap()
    };

    // Before login, a frame declared over the limit: refused from its length alone.
    let mut oversized = world.raw_connection(None, SocketAddr::new(sender, 1000)).unwrap();
    let mut header = 5000u32.to_le_bytes().to_vec();
    header.extend_from_slice(&[0, 1, 1]);
    oversized.write_all(&header).await.unwrap();
    assert_eq!(
        raw_frames(&mut oversized, false).await,
        Some(DisconnectReason::ProtocolError)
    );
    until("the first strike", || limits.stats().logged_addresses == 1).await;
    assert!(!limits.is_blocked(sender));

    // After `Hello`, a `Login` that does not decode: the second strike blocks the address.
    let mut undecodable = world.raw_connection(None, SocketAddr::new(sender, 1001)).unwrap();
    let greeting = ClientMessage::Hello(hello(Role::Login));
    undecodable
        .write_all(&client_frame(greeting.id(), &greeting.encode(0).unwrap()))
        .await
        .unwrap();
    assert_eq!(raw_frames(&mut undecodable, true).await, None);
    let login = ClientMessage::Login(Login {
        account: String::new(),
        password: String::new(),
    })
    .id();
    undecodable
        .write_all(&client_frame(login, b"\x00\x00\xff\x00short"))
        .await
        .unwrap();
    assert_eq!(
        raw_frames(&mut undecodable, false).await,
        Some(DisconnectReason::ProtocolError)
    );
    until("the automatic block", || limits.is_blocked(sender)).await;
    assert_eq!(limits.stats().logged_addresses, 1);

    // In the world, an unknown message ID: a strike for the character's own address.
    let character = world.player(Seed::new("Struck")).await;
    let mut tapped = crate::wire::Tapped::join(&world, "Struck", character).await;
    let unknown = (1..=u16::MAX)
        .find(|id| !ClientMessage::IDS.contains(id) && !(0x7000..=0x7fff).contains(id))
        .unwrap();
    tapped.inject(unknown, &[]).await;
    assert_eq!(closed(&mut tapped.bot).await, DisconnectReason::ProtocolError);
    until("the strike in the world", || limits.stats().logged_addresses == 2).await;
    world.end().await;
}
