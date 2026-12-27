//! In-process unit tests of specs/46-items-server.md on `cs_server::server::Harness` (specs/60
//! TST-007, TST-040, Q-1545): the real server, sessions, zones, rule host, tables and storage SQL,
//! with no socket, TLS, database file, tick timer or sleep. Each test builds a small synthetic
//! release through the real writers, seeds accounts and characters through the storage task, and
//! drives cs-bot clients over the in-memory transport.
//!
//! Run with `cargo test -p cs-server --features test-hooks --test unit_items`. Add
//! `-- --nocapture` to print each test's time.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::time::{Duration, Instant};

use cs_bot::proto::{
    EntityId, EntityLooks, Hello, InventoryUpdate, ItemCode, ItemMove, Platform, Pos, Role, SelfStats,
    ServerMessage, StorageOpen,
};
use cs_bot::{Bot, ZoneEntry};
use cs_server::config::ServerConfig;
use cs_server::server::{CombatTestCommand, CombatTestReply, Harness};
use cs_storage::{
    AccountId, CharId, CharacterState, GmLevel, InventorySlot, ItemInstance, ItemPlace, NewCharacter,
    StatValue,
};
use tokio::time::timeout;

#[path = "support/synthetic_release.rs"]
mod synthetic_release;
use synthetic_release::{REALM, SyntheticRelease};

// A test that reads captured log lines runs alone, in a child process.
#[path = "support/test_process.rs"]
mod test_process;

#[path = "unit_items/familiars.rs"]
mod familiars;
#[path = "unit_items/gm.rs"]
mod gm_commands;
#[path = "unit_items/ground.rs"]
mod ground;
#[path = "unit_items/inventory.rs"]
mod inventory;
#[path = "unit_items/item_cast_cost.rs"]
mod item_cast_cost;
#[path = "unit_items/messages.rs"]
mod messages;
#[path = "unit_items/services.rs"]
mod services;
#[path = "unit_items/shops.rs"]
mod shops;
#[path = "unit_items/transfers.rs"]
mod transfers;

const WORLD: u16 = 1;
const PASSWORD: &str = "test account password";
/// A watchdog for a reply that never comes. No passing test waits for it.
const WATCHDOG: Duration = Duration::from_secs(20);
const NO_REGEN: &str = "return { regen = function() return {hp = 0, mp = 0} end }";

/// Prints the test's time when it ends (`-- --nocapture`).
struct Timed(&'static str, Instant);

impl Timed {
    fn start(name: &'static str) -> Self {
        Self(name, Instant::now())
    }
}

impl Drop for Timed {
    fn drop(&mut self) {
        eprintln!("unit_items {}: {:?}", self.0, self.1.elapsed());
    }
}

/// The profile manifest naming the value files of a test (`profile/<name>.toml`).
fn manifest(values: &[&str]) -> String {
    format!("name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = {values:?}\n")
}

/// A running harness and the release folder it loaded.
struct World {
    harness: Harness,
    _release: SyntheticRelease,
}

impl std::ops::Deref for World {
    type Target = Harness;

    fn deref(&self) -> &Harness {
        &self.harness
    }
}

impl World {
    /// Build the synthetic release with `files` added or replaced and start the server on it.
    /// The request rate limits are raised: the harness's limits clock never refills a bucket.
    async fn start(files: &[(&str, &str)]) -> Self {
        Self::start_with(files, |_| ()).await
    }

    async fn start_with(files: &[(&str, &str)], configure: impl FnOnce(&mut ServerConfig)) -> Self {
        Self::launch(files, configure, false).await
    }

    /// As [`Self::start`], with `seed` writing the storage before the server loads from it, as a
    /// replay seeds a start state (REF-020A).
    async fn start_seeded(
        files: &[(&str, &str)],
        seed: impl FnOnce(&cs_storage::SqliteStorage) -> Result<(), cs_storage::StorageError> + Send + 'static,
    ) -> Self {
        let release = synthetic_release::build(files);
        let config = Harness::config(&release.root, REALM).unwrap();
        Self {
            harness: Harness::start_seeded(config, seed).await.unwrap(),
            _release: release,
        }
    }

    /// As [`Self::start_with`], on an in-memory database that [`Self::restart`] keeps.
    async fn start_restartable_with(
        files: &[(&str, &str)],
        configure: impl FnOnce(&mut ServerConfig),
    ) -> Self {
        Self::launch(files, configure, true).await
    }

    /// As [`Self::start_with`], on the database file `db` ([`Harness::start_on_file`]), which a
    /// test may open beside the server.
    async fn start_on_file(
        files: &[(&str, &str)],
        configure: impl FnOnce(&mut ServerConfig),
        db: &std::path::Path,
    ) -> Self {
        let release = synthetic_release::build(files);
        let config = Self::config(&release, configure);
        Self {
            harness: Harness::start_on_file(config, db).await.unwrap(),
            _release: release,
        }
    }

    fn config(release: &SyntheticRelease, configure: impl FnOnce(&mut ServerConfig)) -> ServerConfig {
        let mut config = Harness::config(&release.root, REALM).unwrap();
        config.limits.rate_items_burst = 400;
        config.limits.rate_gm_burst = 400;
        config.limits.rate_combat_burst = 400;
        config.limits.rate_social_burst = 400;
        config.limits.rate_other_burst = 400;
        config.worlds[0].simulation_seed = Some(791);
        configure(&mut config);
        config
    }

    async fn launch(
        files: &[(&str, &str)],
        configure: impl FnOnce(&mut ServerConfig),
        restartable: bool,
    ) -> Self {
        let release = synthetic_release::build(files);
        let config = Self::config(&release, configure);
        let harness = if restartable {
            Harness::start_restartable(config).await
        } else {
            Harness::start(config).await
        }
        .unwrap();
        Self {
            harness,
            _release: release,
        }
    }

    /// Stop the server and start it again on the same data, clocks and release, as a process
    /// restart over the same database would.
    async fn restart(self) -> Self {
        Self {
            harness: self.harness.restart().await.unwrap(),
            _release: self._release,
        }
    }

    async fn account(&self, name: &str, gm: GmLevel) -> AccountId {
        let store = self.storage();
        let hash = cs_storage::password::hash(PASSWORD, &self.server().config().login.password_hash).unwrap();
        let account = store.create_account(name, hash).unwrap().await.unwrap();
        store.set_gm_level(account.id, gm).unwrap().await.unwrap();
        account.id
    }

    /// One character of `account`, written through the storage task as the server does.
    async fn character(&self, account: AccountId, seed: Seed<'_>) -> CharId {
        self.storage()
            .create_character(NewCharacter {
                account_id: account,
                world: WORLD,
                slot: seed.slot,
                name: seed.name.to_owned(),
                nation: seed.nation,
                race: 1,
                class: 1,
                appearance: vec![],
                state: CharacterState {
                    zone: 1,
                    position: seed.position,
                    hp: seed.hp,
                    mp: 50,
                    money: seed.money,
                    stats: seed.stats,
                    inventory: seed.items.into(),
                    ..CharacterState::default()
                },
            })
            .unwrap()
            .await
            .unwrap()
            .id
    }

    /// An account named as its one character.
    async fn player(&self, seed: Seed<'_>) -> CharId {
        let account = self.account(seed.name, seed.gm).await;
        self.character(account, seed).await
    }

    /// Log in, take a ticket, select the character and enter its zone.
    async fn join(&self, account: &str, character: CharId) -> (Bot, EntityId, ZoneEntry) {
        let mut login = self.connect().unwrap();
        login.hello(hello(Role::Login)).await.unwrap().unwrap();
        login.login(account, PASSWORD).await.unwrap().unwrap();
        let ticket = login.select_server(WORLD).await.unwrap();
        let mut bot = self.connect_world(WORLD).unwrap();
        bot.hello(hello(Role::World)).await.unwrap().unwrap();
        bot.ticket(&ticket.ticket).await.unwrap();
        let entered = bot.select_character(character.0).await.unwrap();
        let entry = bot.zone_ready(entered.zone).await.unwrap();
        (bot, entered.entity, entry)
    }

    /// Resolves once the server has released `account`: its last session's final save and
    /// transport teardown have finished. A client hears its departure (`CompanionGone`,
    /// `Disconnect`) before then, and a `Login` while that save runs is answered
    /// `already_online` (SES-003), so a test that logs straight back in waits here first.
    async fn released(&self, account: &str) {
        let id = self
            .storage()
            .get_account_by_name(account)
            .unwrap()
            .await
            .unwrap()
            .expect("no such account")
            .id;
        let sessions = self.server().sessions().unwrap();
        timeout(WATCHDOG, async {
            match sessions.claim(id).await {
                Ok(lease) => drop(lease),
                Err(existing) => existing.wait_finished().await,
            }
        })
        .await
        .expect("the server did not release the account");
    }

    /// A zone test command of world 1, zone 1.
    async fn zone(&self, command: CombatTestCommand) -> CombatTestReply {
        timeout(WATCHDOG, self.server().test_combat(WORLD, 1, command))
            .await
            .expect("the zone did not process the test command")
            .expect("the zone refused the test command")
    }

    async fn applied(&self, command: CombatTestCommand) {
        let reply = self.zone(command).await;
        assert!(matches!(reply, CombatTestReply::Applied), "{reply:?}");
    }

    /// The saved state of a character, read behind every write queued before it.
    async fn saved(&self, id: CharId) -> CharacterState {
        self.storage()
            .load_character(id)
            .unwrap()
            .await
            .unwrap()
            .unwrap()
            .state
    }

    /// Serial reservations and item writes use the same storage queue as this read.
    async fn storage_barrier(&self) {
        self.storage().list_accounts().unwrap().await.unwrap();
    }

    async fn end(self) {
        self.harness.shutdown().await.unwrap();
    }
}

fn hello(role: Role) -> Hello {
    Bot::hello_request("0.1.0", Platform::Linux, REALM, role)
}

struct Seed<'a> {
    name: &'a str,
    slot: u8,
    gm: GmLevel,
    nation: u8,
    position: [f32; 3],
    hp: u32,
    money: u64,
    stats: Vec<StatValue>,
    items: Vec<InventorySlot>,
}

impl<'a> Seed<'a> {
    fn new(name: &'a str, items: Vec<InventorySlot>) -> Self {
        Self {
            name,
            slot: 0,
            gm: GmLevel::Player,
            nation: 1,
            position: [6.0, 0.0, 4.0],
            hp: 100,
            money: 0,
            stats: Vec::new(),
            items,
        }
    }

    fn money(mut self, money: u64) -> Self {
        self.money = money;
        self
    }

    fn gm(mut self, gm: GmLevel) -> Self {
        self.gm = gm;
        self
    }
}

fn instance(area: u8, index: u16, serial: u64, item: u32, count: u32) -> InventorySlot {
    InventorySlot {
        place: ItemPlace { area, index },
        item: ItemInstance {
            serial,
            item,
            count,
            durability: 0,
            state: 0,
            expires: None,
            props: Vec::new(),
        },
    }
}

fn with_state(mut slot: InventorySlot, state: u8) -> InventorySlot {
    slot.item.state = state;
    slot
}

fn with_durability(mut slot: InventorySlot, durability: u32) -> InventorySlot {
    slot.item.durability = durability;
    slot
}

fn pos((area, index): (u8, u16)) -> Pos {
    Pos { area, index }
}

/// The next message that passes `pick`, skipping the rest.
async fn message<T>(bot: &mut Bot, mut pick: impl FnMut(ServerMessage) -> Option<T>) -> T {
    timeout(WATCHDOG, async {
        loop {
            if let Some(value) = pick(bot.recv().await.unwrap()) {
                return value;
            }
        }
    })
    .await
    .expect("the server sent no matching message")
}

#[derive(Default)]
struct Changes {
    inventory: Vec<InventoryUpdate>,
    looks: Option<EntityLooks>,
    stats: Option<SelfStats>,
    storage: Option<StorageOpen>,
    all: Vec<ServerMessage>,
}

/// The `ItemResult` of request `seq`, which must carry `code`, and what came before it. A
/// refusal must not have changed a place (ISV-030).
async fn result(bot: &mut Bot, seq: u16, code: ItemCode) -> Changes {
    result_detail(bot, seq, code).await.0
}

async fn result_detail(bot: &mut Bot, seq: u16, code: ItemCode) -> (Changes, Option<String>) {
    let mut changes = Changes::default();
    let reply = message(bot, |message| {
        match &message {
            ServerMessage::InventoryUpdate(update) => changes.inventory.push(update.clone()),
            ServerMessage::EntityLooks(looks) => changes.looks = Some(looks.clone()),
            ServerMessage::SelfStats(stats) => changes.stats = Some(stats.clone()),
            ServerMessage::StorageOpen(storage) => changes.storage = Some(storage.clone()),
            ServerMessage::ItemResult(reply) => return Some(reply.clone()),
            _ => {}
        }
        changes.all.push(message);
        None
    })
    .await;
    assert_eq!((reply.seq, reply.code), (seq, code), "{reply:?}");
    if code != ItemCode::Ok {
        assert!(changes.inventory.is_empty(), "{:?}", changes.inventory);
    }
    (changes, reply.detail.map(|detail| detail.text))
}

fn move_item(bot: &Bot, seq: u16, serial: u64, from: (u8, u16), to: (u8, u16), count: u32) {
    bot.move_item(ItemMove {
        seq,
        from: pos(from),
        to: pos(to),
        serial,
        count,
    })
    .unwrap();
}

/// A round trip through the session: fails on an `unwanted` message queued before its reply.
async fn session_barrier(bot: &mut Bot, unwanted: impl Fn(&ServerMessage) -> bool) {
    bot.gm_command("unit-test-barrier").unwrap();
    message(bot, |message| match &message {
        ServerMessage::GmResult(result) => {
            assert!(!result.ok, "{result:?}");
            Some(())
        }
        other => {
            assert!(
                !unwanted(other),
                "unexpected message before the barrier: {other:?}"
            );
            None
        }
    })
    .await;
}

/// A read-only round trip through the zone's mailbox: fails on an `unwanted` message queued
/// before its reply.
async fn zone_barrier(bot: &mut Bot, entity: EntityId, unwanted: impl Fn(&ServerMessage) -> bool) {
    bot.target_hp(entity).unwrap();
    message(bot, |message| match &message {
        ServerMessage::TargetHp(reply) if reply.id == entity => Some(()),
        other => {
            assert!(
                !unwanted(other),
                "unexpected message before the barrier: {other:?}"
            );
            None
        }
    })
    .await;
}

/// A GM command that must succeed; its reply text.
async fn gm(bot: &mut Bot, line: &str) -> String {
    bot.gm_command(line).unwrap();
    let result = message(bot, |message| match message {
        ServerMessage::GmResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert!(result.ok, "{line}: {result:?}");
    result.text
}

fn inventory_update(message: ServerMessage) -> Option<InventoryUpdate> {
    match message {
        ServerMessage::InventoryUpdate(update) => Some(update),
        _ => None,
    }
}
