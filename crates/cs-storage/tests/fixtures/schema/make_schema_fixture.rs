//! Writes the schema fixture realm of a release (see the README beside it). Not compiled here.
//!
//! Run it from a checkout of the release, with this file copied to
//! `crates/cs-server/tests/make_schema_fixture.rs` and the current
//! `crates/cs-server/tests/unit_server/upgrade_content.rs` copied to the same path there:
//!
//! ```sh
//! cargo build --release -p cs-server
//! FIXTURE_SERVER=<path of that cs-server> FIXTURE_OUT=<empty folder> \
//!   cargo test --release -p cs-server --test make_schema_fixture -- --nocapture
//! sqlite3 <FIXTURE_OUT>/realm.sqlite .dump > release-N.sql
//! ```
//!
//! The release's own `cs-server` binary runs the realm on loopback (`migrate`, `account`, `run`,
//! `character rename`, `account ban`); bots of the release's `cs-bot` play it over TLS. What the
//! protocol cannot reach without more content (item placement, storage, quest records, skill
//! points, war standing) is written while the server is stopped, through the release's own
//! storage writers, as its server writes them.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use cs_bot::proto::{
    BlockAdd, ClanCreate, ClanInvite, ClanInviteAnswer, ClanNoticeSet, ClanSetDuty, CreateCharacter,
    CreationStat, EntityId, FriendAdd, Hello, MailAttachment, MailSend, MoveInput, MoveMode, PartyAnswer,
    PartyInvite, Platform, Pos, Role, ServerMessage, SocialAction, SocialCode,
};
use cs_bot::{Bot, BotTls};
use cs_storage::{
    CharId, ItemHoldings, ItemInstance, ItemLogEntry, ItemLogKind, ItemParty, ItemPlace, ItemTransfer,
    QuestRecord, QuestStatus, SqliteStorage, Storage, StorageOwner,
};
use rcgen::PublicKeyData;
use tokio::time::{sleep, timeout};

#[path = "unit_world/release.rs"]
#[allow(dead_code)]
mod release;
#[path = "unit_server/upgrade_content.rs"]
#[allow(dead_code)]
mod upgrade_content;

use upgrade_content::{LANTERN, POTION, fixture_content};

const HOST: &str = "fixture.synthetic.test";
const WORLD: u16 = 1;
const WAIT: Duration = Duration::from_secs(20);

/// (account, GM level, [(character, slot, nation, race, class)]).
const ROSTER: &[(&str, u8, &[(&str, u8, u8, u16, u16)])] = &[
    ("Warden", 3, &[("Warden", 0, 1, 1, 1)]),
    ("Ashfall", 0, &[("Ashen", 0, 1, 1, 1), ("Ashling", 1, 1, 1, 1)]),
    ("Fernhill", 0, &[("Fern", 0, 1, 1, 1)]),
    ("Birchway", 0, &[("Birchwood", 0, 2, 2, 1)]),
    ("Cedarly", 0, &[("Cedarine", 0, 3, 3, 2)]),
    ("Exile", 0, &[("Outcast", 0, 1, 1, 1)]),
];

struct Realm {
    dir: PathBuf,
    server: PathBuf,
    config: PathBuf,
    db: PathBuf,
    login: SocketAddr,
    tls: BotTls,
    _release: release::Release,
}

impl Realm {
    fn cli(&self, args: &[&str], stdin: Option<&str>) -> String {
        let mut command = Command::new(&self.server);
        command.args(args).arg("--config").arg(&self.config);
        command.stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        if let Some(text) = stdin {
            use std::io::Write as _;
            child.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
        }
        let output = child.wait_with_output().unwrap();
        let out = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(
            output.status.success(),
            "{args:?}: {out}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        out
    }

    fn start(&self) -> Running {
        let ready = self.dir.join("server.ready");
        let stop = self.dir.join("server.stop");
        let log = fs::File::create(self.dir.join(format!("run-{}.log", now()))).unwrap();
        let child = Command::new(&self.server)
            .args(["run", "--config"])
            .arg(&self.config)
            .arg("--ready-file")
            .arg(&ready)
            .arg("--stop-file")
            .arg(&stop)
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap();
        let running = Running(Some(child));
        let deadline = Instant::now() + WAIT;
        while !ready.exists() {
            assert!(Instant::now() < deadline, "the server did not become ready");
            std::thread::sleep(Duration::from_millis(100));
        }
        running
    }

    fn stop(&self, mut running: Running) {
        let mut child = running.0.take().unwrap();
        let ready = self.dir.join("server.ready");
        fs::write(self.dir.join("server.stop"), b"").unwrap();
        let status = child.wait().unwrap();
        assert!(status.success(), "{status:?}");
        assert!(!ready.exists());
    }

    async fn connect(&self, addr: SocketAddr, role: Role) -> Bot {
        let mut bot = Bot::connect(addr, HOST, self.tls.clone()).await.unwrap();
        bot.hello(hello(role)).await.unwrap().unwrap();
        bot
    }

    /// Log in and return the world connection after its character list.
    async fn world(&self, account: &str, password: &str) -> (Bot, cs_bot::proto::CharacterList) {
        let mut login = self.connect(self.login, Role::Login).await;
        login.login(account, password).await.unwrap().unwrap();
        let ticket = login.select_server(WORLD).await.unwrap();
        let addr: SocketAddr = format!("{}:{}", ticket.host, ticket.port).parse().unwrap();
        let mut bot = self.connect(addr, Role::World).await;
        let list = bot.ticket(&ticket.ticket).await.unwrap();
        drop(login);
        (bot, list)
    }

    async fn enter(&self, account: &str, password: &str, character: &str) -> (Bot, EntityId, [f32; 3]) {
        let (mut bot, list) = self.world(account, password).await;
        let id = list
            .slots
            .iter()
            .flatten()
            .find(|summary| summary.name == character)
            .unwrap_or_else(|| panic!("{character} not in {list:?}"))
            .id;
        let entered = bot.select_character(id).await.unwrap();
        timeout(WAIT, bot.zone_ready(entered.zone))
            .await
            .unwrap()
            .unwrap();
        (bot, entered.entity, entered.position)
    }
}

fn hello(role: Role) -> Hello {
    Bot::hello_request("0.1.0", Platform::Linux, release::REALM, role)
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn password() -> String {
    let mut bytes = [0_u8; 12];
    getrandom::fill(&mut bytes).unwrap();
    let mut text = String::from("fixture-");
    for byte in bytes {
        write!(text, "{byte:02x}").unwrap();
    }
    text
}

fn realm(out: &Path) -> Realm {
    let server = PathBuf::from(std::env::var("FIXTURE_SERVER").expect("FIXTURE_SERVER"));
    let release = fixture_content().build();
    let identity = rcgen::generate_simple_self_signed(vec![HOST.into()]).unwrap();
    fs::write(out.join("server.crt"), identity.cert.pem()).unwrap();
    fs::write(out.join("server.key"), identity.signing_key.serialize_pem()).unwrap();
    let spki = identity.signing_key.subject_public_key_info();
    let pin = STANDARD.encode(ring::digest::digest(&ring::digest::SHA256, &spki).as_ref());
    let (login, world) = (free_port(), free_port());
    let config = out.join("server.toml");
    fs::write(
        &config,
        format!(
            "[login]\naddress = '127.0.0.1'\nport = {login}\nargon2_memory_kib = 19456\nargon2_iterations = 1\n\
             [world]\nid = 1\nname = 'Fixture World'\naddress = '127.0.0.1'\nport = {world}\n\
             [tls]\ncert = 'server.crt'\nkey_file = 'server.key'\n\
             [storage]\npath = 'realm.sqlite'\n\
             [server]\nshutdown_countdown = '0s'\n\
             [limits]\nmax_connections_per_ip = 64\nnew_connections_per_ip_per_minute = 600\n\
             [content]\npath = {:?}\nrealm = '{}'\n\
             [log]\nlevel = 'info'\nconsole = true\n",
            release.root.to_string_lossy(),
            release::REALM,
        ),
    )
    .unwrap();
    Realm {
        dir: out.to_path_buf(),
        server,
        config,
        db: out.join("realm.sqlite"),
        login: format!("127.0.0.1:{login}").parse().unwrap(),
        tls: BotTls::pinned(&[&pin]).unwrap(),
        _release: release,
    }
}

/// The next message `pick` accepts, skipping the rest.
async fn receive<T>(bot: &mut Bot, what: &str, mut pick: impl FnMut(ServerMessage) -> Option<T>) -> T {
    let mut seen = Vec::new();
    let found = timeout(WAIT, async {
        loop {
            let message = bot.recv().await.unwrap();
            let name = format!("{message:?}");
            if let Some(found) = pick(message) {
                return found;
            }
            seen.push(name.chars().take(160).collect::<String>());
        }
    })
    .await;
    found.unwrap_or_else(|_| panic!("no {what}; saw {seen:#?}"))
}

async fn social(bot: &mut Bot, action: SocialAction) {
    let code = receive(bot, &format!("{action:?}"), |message| match message {
        ServerMessage::SocialResult(result) if result.action == action => Some(result.code),
        _ => None,
    })
    .await;
    assert_eq!(code, SocialCode::Ok, "{action:?}");
}

async fn gm(bot: &mut Bot, line: &str) {
    bot.gm_command(line).unwrap();
    let result = receive(bot, line, |message| match message {
        ServerMessage::GmResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert!(result.ok, "{line}: {result:?}");
}

/// Walk a few steps from where the character stands, as a client does.
async fn walk(bot: &mut Bot, from: [f32; 3], to: [f32; 3]) {
    let distance = ((to[0] - from[0]).powi(2) + (to[2] - from[2]).powi(2)).sqrt();
    let steps = (distance / 0.3).ceil().max(1.0) as u16;
    for step in 1..=steps {
        let t = f32::from(step) / f32::from(steps);
        let position = [
            from[0] + (to[0] - from[0]) * t,
            from[1],
            from[2] + (to[2] - from[2]) * t,
        ];
        bot.move_input(MoveInput {
            seq: step,
            tick: u32::MAX,
            position,
            heading: 0.5,
            mode: if step == steps {
                MoveMode::Stop
            } else {
                MoveMode::Walk
            },
            speed: None,
        })
        .unwrap();
        sleep(Duration::from_millis(300)).await;
    }
}

/// Log out and wait until the server closes the connection.
async fn leave(bot: &mut Bot) {
    bot.send(cs_bot::proto::ClientMessage::Logout(cs_bot::proto::Logout {}))
        .unwrap();
    timeout(WAIT, async {
        loop {
            match bot.recv().await {
                Ok(ServerMessage::CharacterList(_)) | Err(_) => return,
                Ok(_) => {}
            }
        }
    })
    .await
    .unwrap();
}

/// Stops the server if the run fails before it does.
struct Running(Option<Child>);

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn item(serial: u64, item: u32, count: u32, expires: Option<u64>) -> ItemInstance {
    ItemInstance {
        serial,
        item,
        count,
        durability: 0,
        state: 0,
        expires,
        props: Vec::new(),
    }
}

fn character(db: &SqliteStorage, name: &str) -> cs_storage::Character {
    // The by-name lookup leaves the inventory out; the load by ID has it.
    let id = db.get_character_by_name(WORLD, name).unwrap().unwrap().id;
    db.load_character(id).unwrap().unwrap()
}

/// Progress, items and storage that the protocol reaches only with more content, written
/// through the release's storage writers while the server is stopped.
fn seed_offline(realm: &Realm) {
    let db = SqliteStorage::open_default(&realm.db).unwrap();
    let time = i64::try_from(now()).unwrap();
    for (name, level, money, points) in [
        ("Warden", 30_u16, 1_000_u64, (0_u8, 0_u16)),
        ("Ashen", 12, 5_000, (1, 4)),
        ("Ashling", 4, 150, (0, 0)),
        ("Fern", 11, 900, (2, 2)),
        ("Birchwood", 9, 2_400, (1, 3)),
        ("Cedarine", 15, 7_700, (3, 6)),
        ("Outcast", 2, 10, (0, 0)),
    ] {
        let mut stored = character(&db, name);
        stored.state.level = level;
        stored.state.experience = u64::from(level) * 137;
        stored.state.money = money;
        if points.1 > 0 {
            stored.state.skill_points.insert(points.0, points.1);
        }
        db.save_character_state(stored.id, &stored.state).unwrap();
    }

    // Quest state: one done and one in progress, a variable and a bind point; war standing.
    let mut ashen = character(&db, "Ashen");
    ashen.state.events.quests.insert(
        101,
        QuestRecord {
            status: QuestStatus::Done,
            step: 3,
            variant: 0,
            counters: [0; 4],
            completions: 1,
            started_at: Some(now() - 3_600),
            completed_at: Some(now() - 600),
        },
    );
    ashen.state.events.quests.insert(
        102,
        QuestRecord {
            status: QuestStatus::Active,
            step: 1,
            variant: 2,
            counters: [3, 0, 7, 0],
            completions: 0,
            started_at: Some(now() - 300),
            completed_at: None,
        },
    );
    ashen.state.standing.points = 120;
    ashen.state.standing.points_month = 45;
    ashen.state.standing.title = 1;
    db.save_character_state(ashen.id, &ashen.state).unwrap();
    // The variable, the bind point, a world variable and the script log, as an event run
    // commits them.
    let ashen = character(&db, "Ashen");
    let mut state = ashen.state.clone();
    state.events.vars.insert("fixture.visits".to_owned(), 4);
    state.events.bind = Some((1, 2));
    db.commit_event(&cs_storage::EventCommit {
        character: ashen.id,
        world: WORLD,
        class: ashen.class,
        state,
        item_log: Vec::new(),
        script_log: vec![cs_storage::EventLog {
            event: 7,
            tag: "fixture.greeting".to_owned(),
            values: vec![1, 4],
        }],
        world_vars: BTreeMap::from([("fixture.gate".to_owned(), (None, 3))]),
        log_days: 30,
        clan_change: None,
    })
    .unwrap();

    // Stackables, an expiring item and a filled account storage, as the storage service
    // commits a deposit.
    let serials = db.reserve_item_serials(WORLD).unwrap();
    let mut serial = serials.start;
    let mut next = || {
        let value = serial;
        serial += 1;
        assert!(serials.contains(&value));
        value
    };
    let ashen = character(&db, "Ashen");
    let account = ashen.account_id.unwrap();
    let mut slots = ashen.state.inventory.to_vec();
    let potions = item(next(), POTION, 15, None);
    // Far ahead, so that the upgrade test's server still finds it.
    let lantern = item(next(), LANTERN, 1, Some(4_102_444_800));
    slots.push(cs_storage::InventorySlot {
        place: ItemPlace { area: 1, index: 0 },
        item: potions.clone(),
    });
    slots.push(cs_storage::InventorySlot {
        place: ItemPlace { area: 1, index: 1 },
        item: lantern,
    });
    let stored = item(next(), POTION, 5, None);
    let owner = StorageOwner::Account(WORLD, account);
    let mut bank = db.open_item_storage(owner, 2, 1).unwrap();
    bank.slots.push(cs_storage::InventorySlot {
        place: ItemPlace { area: 2, index: 0 },
        item: stored.clone(),
    });
    bank.money += 2_500;
    db.commit_item_transfer(&ItemTransfer {
        characters: vec![(
            ashen.id,
            ItemHoldings {
                slots,
                money: ashen.state.money - 2_500,
                revision: ashen.state.item_revision,
            },
        )],
        storage: Some((owner, bank)),
        log: vec![
            ItemLogEntry {
                time,
                kind: ItemLogKind::Gm,
                item: Some(potions),
                related_serial: None,
                from: None,
                to: Some(ItemParty::Character {
                    id: ashen.id,
                    name: "Ashen".to_owned(),
                }),
                zone: 1,
                money: 0,
            },
            ItemLogEntry {
                time,
                kind: ItemLogKind::Store,
                item: Some(stored),
                related_serial: None,
                from: Some(ItemParty::Character {
                    id: ashen.id,
                    name: "Ashen".to_owned(),
                }),
                to: Some(ItemParty::Storage(owner)),
                zone: 1,
                money: 2_500,
            },
        ],
        quests: BTreeMap::new(),
    })
    .unwrap();

    let fern = character(&db, "Fern");
    let mut slots = fern.state.inventory.to_vec();
    slots.push(cs_storage::InventorySlot {
        place: ItemPlace { area: 1, index: 3 },
        item: item(next(), POTION, 20, None),
    });
    db.commit_item_transfer(&ItemTransfer {
        characters: vec![(
            fern.id,
            ItemHoldings {
                slots,
                money: fern.state.money,
                revision: fern.state.item_revision,
            },
        )],
        storage: Some((
            StorageOwner::Account(WORLD, fern.account_id.unwrap()),
            db.open_item_storage(StorageOwner::Account(WORLD, fern.account_id.unwrap()), 2, 1)
                .unwrap(),
        )),
        log: Vec::new(),
        quests: BTreeMap::new(),
    })
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn make_schema_fixture() {
    let out = PathBuf::from(std::env::var("FIXTURE_OUT").expect("FIXTURE_OUT"));
    fs::create_dir_all(&out).unwrap();
    assert!(!out.join("realm.sqlite").exists(), "FIXTURE_OUT must be empty");
    let realm = realm(&out);

    // Accounts through the operator's commands, each with a generated password.
    print!("{}", realm.cli(&["migrate"], None));
    let mut passwords = BTreeMap::new();
    for (account, gm_level, _) in ROSTER {
        let secret = password();
        realm.cli(&["account", "create", account], Some(&format!("{secret}\n")));
        if *gm_level > 0 {
            realm.cli(&["account", "set-gm", account, &gm_level.to_string()], None);
        }
        passwords.insert(*account, secret);
    }

    // First run: every account logs in, creates its characters, and each walks and logs out.
    let server = realm.start();
    let mut ids: BTreeMap<&str, CharId> = BTreeMap::new();
    for (account, _, characters) in ROSTER {
        let (mut bot, _) = realm.world(account, &passwords[account]).await;
        for &(name, slot, nation, race, class) in *characters {
            let result = bot
                .create_character(CreateCharacter {
                    slot,
                    name: name.to_owned(),
                    nation,
                    race,
                    class,
                    appearance: if race == 1 {
                        vec![u16::from(slot), 1]
                    } else {
                        vec![0, 0]
                    },
                    stats: vec![
                        CreationStat { id: 1, points: 2 },
                        CreationStat { id: 4, points: 1 },
                    ],
                })
                .await
                .unwrap();
            let summary = result
                .summary
                .clone()
                .unwrap_or_else(|| panic!("{name}: {result:?}"));
            ids.insert(name, CharId(summary.id));
        }
        drop(bot);
        for (index, &(name, ..)) in characters.iter().enumerate() {
            let (mut bot, _, at) = realm.enter(account, &passwords[account], name).await;
            let offset = index as f32 * 1.5;
            walk(&mut bot, at, [at[0] + 2.0 + offset, at[1], at[2] - 1.0 - offset]).await;
            leave(&mut bot).await;
        }
    }
    realm.stop(server);

    seed_offline(&realm);

    // Second run: clan, contacts, mail, a setting, a party invitation and a war on the
    // release's protocol.
    let server = realm.start();
    let (mut ashen, _, ashen_at) = realm.enter("Ashfall", &passwords["Ashfall"], "Ashen").await;
    let (mut fern, fern_entity, fern_at) = realm.enter("Fernhill", &passwords["Fernhill"], "Fern").await;
    let (mut warden, _, _) = realm.enter("Warden", &passwords["Warden"], "Warden").await;

    ashen
        .clan_create(ClanCreate {
            name: "Lanterns".into(),
        })
        .unwrap();
    social(&mut ashen, SocialAction::ClanCreate).await;
    ashen.clan_invite(ClanInvite { target: fern_entity }).unwrap();
    let invite = receive(&mut fern, "ClanInvited", |message| match message {
        ServerMessage::ClanInvited(invite) => Some(invite.invite),
        _ => None,
    })
    .await;
    fern.clan_invite_answer(ClanInviteAnswer { invite, accept: true })
        .unwrap();
    social(&mut fern, SocialAction::ClanJoin).await;
    ashen
        .clan_set_duty(ClanSetDuty {
            name: "Fern".into(),
            duty: 2,
        })
        .unwrap();
    social(&mut ashen, SocialAction::ClanDuty).await;
    ashen
        .clan_notice_set(ClanNoticeSet {
            text: "Meet at the east gate at dusk.".into(),
        })
        .unwrap();
    social(&mut ashen, SocialAction::ClanNotice).await;

    ashen.friend_add(FriendAdd { name: "Fern".into() }).unwrap();
    social(&mut ashen, SocialAction::FriendAdd).await;
    ashen
        .friend_add(FriendAdd {
            name: "Warden".into(),
        })
        .unwrap();
    social(&mut ashen, SocialAction::FriendAdd).await;
    fern.friend_add(FriendAdd { name: "Ashen".into() }).unwrap();
    social(&mut fern, SocialAction::FriendAdd).await;
    ashen
        .block_add(BlockAdd {
            name: "Outcast".into(),
        })
        .unwrap();
    social(&mut ashen, SocialAction::BlockAdd).await;

    ashen
        .mail_send(MailSend {
            to: "Fern".into(),
            subject: "Potions for the road".into(),
            text: "Three potions and some coin.".into(),
            money: 75,
            item: Some(MailAttachment {
                pos: Pos { area: 1, index: 0 },
                count: 3,
            }),
            postage: 0,
        })
        .unwrap();
    social(&mut ashen, SocialAction::MailSend).await;
    warden
        .mail_send(MailSend {
            to: "Ashen".into(),
            subject: "Welcome".into(),
            text: String::new(),
            money: 0,
            item: None,
            postage: 0,
        })
        .unwrap();
    social(&mut warden, SocialAction::MailSend).await;

    // Parties live in the server's memory only; the release stores nothing of one.
    ashen.party_invite(PartyInvite { name: "Fern".into() }).unwrap();
    let invited = timeout(Duration::from_secs(3), async {
        loop {
            if let ServerMessage::PartyInvited(invited) = fern.recv().await.unwrap() {
                return invited.from;
            }
        }
    })
    .await;
    match invited {
        Ok(from) => {
            fern.party_answer(PartyAnswer {
                from,
                accept: true,
                blocked: false,
            })
            .unwrap();
            receive(&mut ashen, "PartyMember", |message| match message {
                ServerMessage::PartyMember(member) => Some(member),
                _ => None,
            })
            .await;
            println!("party formed");
        }
        Err(_) => {
            let refused = receive(&mut ashen, "PartyRefused", |message| match message {
                ServerMessage::PartyRefused(refused) => Some(refused),
                _ => None,
            })
            .await;
            println!("party refused: {refused:?}");
        }
    }

    fern.whisper_block(true).unwrap();
    sleep(Duration::from_millis(300)).await;
    gm(&mut warden, "war open 9").await;
    sleep(Duration::from_secs(1)).await;
    gm(&mut warden, "war end 9").await;

    walk(
        &mut ashen,
        ashen_at,
        [ashen_at[0] + 1.5, ashen_at[1], ashen_at[2] + 2.0],
    )
    .await;
    walk(
        &mut fern,
        fern_at,
        [fern_at[0] - 1.0, fern_at[1], fern_at[2] + 1.5],
    )
    .await;
    // Fern stays in the party and online until the server stops, as a player would be.
    leave(&mut ashen).await;
    leave(&mut warden).await;
    realm.stop(server);
    drop(fern);

    // Operator commands on the stopped realm: a rename and a ban.
    realm.cli(&["character", "rename", "Ashling", "Ashlyn"], None);
    realm.cli(&["account", "ban", "Exile", "--reason", "fixture ban"], None);

    let mut record = String::new();
    for (account, secret) in &passwords {
        writeln!(record, "{account} {secret}").unwrap();
    }
    fs::write(out.join("passwords.txt"), record).unwrap();
    println!("characters: {ids:?}");
    println!("passwords written to {}", out.join("passwords.txt").display());
}
