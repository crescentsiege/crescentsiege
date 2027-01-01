//! In-process unit tests on `cs_server::server::Harness` (specs/60 TST-007, TST-040, Q-1545) for
//! the requirements of the architecture, session, message, server, account, GM, limit and hosting
//! specs that only had socket-level tests. The real server, sessions, zones, rule host, tables
//! and storage SQL run; nothing opens a socket, only the run-to-the-end tests of `ops_stop`
//! open a database file (in a temporary folder), and ticks and clocks move only when a test
//! steps them.
//!
//! Run with `cargo test -p cs-server --features test-hooks --test unit_server`. Add
//! `-- --nocapture` to print each test's time.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use cs_bot::proto::{EntityId, Hello, Platform, Role, ServerMessage};
use cs_bot::{Bot, ZoneEntry};
use cs_server::config::ServerConfig;
use cs_server::server::{CombatTestCommand, CombatTestReply, Harness, HarnessError};
use cs_storage::{
    AccountId, CharId, CharacterState, GmLevel, InventorySlot, ItemInstance, ItemPlace, NewCharacter,
};
use tokio::time::timeout;

#[path = "support/test_process.rs"]
mod test_process;

// TST-007: Tokio's paused clock, held still while a reply's work runs off the runtime.
#[path = "support/held_clock.rs"]
mod held_clock;

// Q-1721: the declared argument order of each `Args`-carrying notice the server sends.
#[path = "support/declared_args.rs"]
mod declared_args;

// Shared with `unit_world`, which uses the builder's NPC and walk-grid parts.
#[path = "unit_world/release.rs"]
#[allow(dead_code)]
mod release;
use release::{Content, REALM, Release};

#[path = "unit_server/alliance_notices.rs"]
mod alliance_notices;
#[path = "unit_server/anywhere_window.rs"]
mod anywhere_window;
#[path = "unit_server/audit_files.rs"]
mod audit_files;
#[path = "unit_server/board_life.rs"]
mod board_life;
#[path = "unit_server/boards.rs"]
mod boards;
#[path = "unit_server/chat_limits.rs"]
mod chat_limits;
#[path = "unit_server/clan_chat_checks.rs"]
mod clan_chat_checks;
#[path = "unit_server/clan_entry_records.rs"]
mod clan_entry_records;
#[path = "unit_server/clan_features.rs"]
mod clan_features;
#[path = "unit_server/clan_holds.rs"]
mod clan_holds;
#[path = "unit_server/clan_last_online.rs"]
mod clan_last_online;
#[path = "unit_server/clan_live_payments.rs"]
mod clan_live_payments;
#[path = "unit_server/clan_notes.rs"]
mod clan_notes;
#[path = "unit_server/clan_point_bounds.rs"]
mod clan_point_bounds;
#[path = "unit_server/clan_refunds.rs"]
mod clan_refunds;
#[path = "unit_server/clan_requests.rs"]
mod clan_requests;
#[path = "unit_server/clan_roster_tie.rs"]
mod clan_roster_tie;
#[path = "unit_server/clans.rs"]
mod clans;
#[path = "unit_server/content.rs"]
mod content;
#[path = "unit_server/event_matrix.rs"]
mod event_matrix;
#[path = "unit_server/event_runs.rs"]
mod event_runs;
#[path = "unit_server/extras.rs"]
mod extras;
#[path = "unit_server/first_runs.rs"]
mod first_runs;
#[path = "unit_server/gm.rs"]
mod gm_commands;
#[path = "unit_server/gm_hidden.rs"]
mod gm_hidden;
#[path = "unit_server/helper.rs"]
mod helper;
#[path = "unit_server/item_extras.rs"]
mod item_extras;
#[path = "unit_server/item_variants.rs"]
mod item_variants;
#[path = "unit_server/leave_moves.rs"]
mod leave_moves;
#[path = "unit_server/login_checks.rs"]
mod login_checks;
#[path = "unit_server/logouts.rs"]
mod logouts;
#[path = "unit_server/mall.rs"]
mod mall;
#[path = "unit_server/market.rs"]
mod market;
#[path = "unit_server/messages.rs"]
mod messages;
#[path = "unit_server/moderation_lists.rs"]
mod moderation_lists;
#[path = "unit_server/notice_delivery.rs"]
mod notice_delivery;
#[path = "unit_server/npc_events.rs"]
mod npc_events;
#[path = "unit_server/object_rows.rs"]
mod object_rows;
#[path = "unit_server/ok_names.rs"]
mod ok_names;
#[path = "unit_server/ops_log.rs"]
mod ops_log;
#[path = "unit_server/ops_realm.rs"]
mod ops_realm;
#[path = "unit_server/ops_stop.rs"]
mod ops_stop;
#[path = "unit_server/parties.rs"]
mod parties;
#[path = "unit_server/quest_runs.rs"]
mod quest_runs;
#[path = "unit_server/quests.rs"]
mod quests;
#[path = "unit_server/remote_trades.rs"]
mod remote_trades;
#[path = "unit_server/replay_state.rs"]
mod replay_state;
#[path = "unit_server/rooms.rs"]
mod rooms;
#[path = "unit_server/runtime.rs"]
mod runtime;
#[path = "unit_server/script_clan_tier.rs"]
mod script_clan_tier;
#[path = "unit_server/script_targets.rs"]
mod script_targets;
#[path = "unit_server/script_verbs.rs"]
mod script_verbs;
#[path = "unit_server/services.rs"]
mod services;
#[path = "unit_server/session_var_limit.rs"]
mod session_var_limit;
#[path = "unit_server/sessions.rs"]
mod sessions;
#[path = "unit_server/simulation.rs"]
mod simulation;
#[path = "unit_server/social.rs"]
mod social;
#[path = "unit_server/social_services.rs"]
mod social_services;
#[path = "unit_server/stalls.rs"]
mod stalls;
#[path = "unit_server/start_seeds.rs"]
mod start_seeds;
#[path = "unit_server/story.rs"]
mod story;
#[path = "unit_server/unsaved_sale.rs"]
mod unsaved_sale;
#[path = "unit_server/upgrade.rs"]
mod upgrade;
#[path = "unit_server/upgrade_content.rs"]
mod upgrade_content;
#[path = "unit_server/war.rs"]
mod war;
#[path = "unit_server/war_arenas.rs"]
mod war_arenas;
#[path = "unit_server/war_arrival.rs"]
mod war_arrival;
#[path = "unit_server/war_battles.rs"]
mod war_battles;
#[path = "unit_server/war_command.rs"]
mod war_command;
#[path = "unit_server/war_duels.rs"]
mod war_duels;
#[path = "unit_server/war_fights.rs"]
mod war_fights;
#[path = "unit_server/war_life.rs"]
mod war_life;
#[path = "unit_server/war_ops.rs"]
mod war_ops;
#[path = "unit_server/war_people.rs"]
mod war_people;
#[path = "unit_server/war_rulers.rs"]
mod war_rulers;
#[path = "unit_server/war_siege.rs"]
mod war_siege;
#[path = "unit_server/war_waves.rs"]
mod war_waves;
#[path = "unit_server/wire.rs"]
mod wire;
#[path = "unit_server/world_sessions.rs"]
mod world_sessions;
#[path = "unit_server/zone_live.rs"]
mod zone_live;
#[path = "unit_server/zones.rs"]
mod zones;

const WORLD: u16 = 1;
const PASSWORD: &str = "test account password";
/// A watchdog for a reply that never comes. No passing test waits for it.
const WATCHDOG: Duration = Duration::from_secs(20);

/// Runs `test` on Tokio's paused clock, held: only `tokio::time::advance` moves it, never a wait
/// on the storage thread or another off-runtime worker, and [`WATCHDOG`] of real time ends a
/// wait that a held clock would never end ([`held_clock`], TST-007). A paused section that
/// waits on the server runs in one, unless it needs the clock to jump to the server's own
/// timers; such a section says why it runs unheld.
fn paused<T>(test: impl std::future::Future<Output = T>) -> impl std::future::Future<Output = T> {
    held_clock::paused(WATCHDOG, test)
}

/// A refusal because another process holds the database's run lock (SRV-002).
trait LockRefusal {
    fn lock_refused(&self) -> bool;
}

impl LockRefusal for cs_server::admin::AdminError {
    fn lock_refused(&self) -> bool {
        self.is_locked()
    }
}

impl LockRefusal for HarnessError {
    fn lock_refused(&self) -> bool {
        matches!(self, Self::Server(error) if error.is_locked())
    }
}

/// `open`'s result once no other process holds the database's run lock (SRV-002): for a
/// writable admin command, `migrate` and a server's start on a database file, each of which
/// locks `<db>.lock` while it runs.
///
/// One of them just after another has let go of the lock can still find it held. A test of this
/// binary that runs in a child process ([`test_process::alone`]) may start that child while the
/// lock is held, and the child keeps its copy of the lock file's descriptor, and with it the lock,
/// until it starts the test binary over. How soon that is depends on the machine's load, so the
/// open is tried again while the lock is held elsewhere; only the watchdog ends the wait. A test
/// that expects the lock to be held (a running server's) opens without this.
fn unlocked<T, E: LockRefusal + std::fmt::Display>(mut open: impl FnMut() -> Result<T, E>) -> Result<T, E> {
    let deadline = Instant::now() + WATCHDOG;
    loop {
        match open() {
            Err(error) if error.lock_refused() => {
                assert!(Instant::now() < deadline, "the database stayed locked: {error}");
                std::thread::sleep(Duration::from_millis(1));
            }
            result => return result,
        }
    }
}

/// [`Harness::start_on_file`] once no other process holds the database's run lock ([`unlocked`]).
async fn start_unlocked(config: &ServerConfig, db: &std::path::Path) -> Result<Harness, HarnessError> {
    let deadline = Instant::now() + WATCHDOG;
    loop {
        match Harness::start_on_file(config.clone(), db).await {
            Err(error) if error.lock_refused() => {
                assert!(Instant::now() < deadline, "the database stayed locked: {error}");
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            result => return result,
        }
    }
}

/// How many tests of this target run at once. Each starts a whole server, so more than this
/// only makes them wait on each other for processor time.
const AT_ONCE: usize = 8;
static RUNNING: Mutex<usize> = Mutex::new(0);
static FINISHED: Condvar = Condvar::new();

/// A test's turn among the [`AT_ONCE`] running ones. Prints the test's own run time, from the
/// start of its turn, when it ends (`-- --nocapture`).
struct Timed(&'static str, Instant);

impl Timed {
    fn start(name: &'static str) -> Self {
        let mut running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
        while *running >= AT_ONCE {
            running = FINISHED.wait(running).unwrap_or_else(PoisonError::into_inner);
        }
        *running += 1;
        Self(name, Instant::now())
    }
}

impl Drop for Timed {
    fn drop(&mut self) {
        eprintln!("unit_server {}: {:?}", self.0, self.1.elapsed());
        *RUNNING.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        FINISHED.notify_one();
    }
}

/// A running harness and the release folder it loaded.
struct World {
    harness: Harness,
    _release: Release,
}

impl std::ops::Deref for World {
    type Target = Harness;

    fn deref(&self) -> &Harness {
        &self.harness
    }
}

impl World {
    /// Build `content` and start the server on it. The request rate limits are raised: the
    /// harness's limits clock moves only when a test advances it.
    async fn start(content: Content) -> Self {
        Self::start_with(content, |_| ()).await
    }

    async fn start_with(content: Content, configure: impl FnOnce(&mut ServerConfig)) -> Self {
        Self::start_seeded(content, configure, |_| Ok(())).await
    }

    /// As [`Self::start_with`], with `seed` writing the storage before the server loads from it.
    async fn start_seeded(
        content: Content,
        configure: impl FnOnce(&mut ServerConfig),
        seed: impl FnOnce(&cs_storage::SqliteStorage) -> Result<(), cs_storage::StorageError> + Send + 'static,
    ) -> Self {
        let release = content.build();
        let config = Self::config(&release, configure);
        let harness = Harness::start_seeded(config, seed).await.unwrap();
        Self {
            harness,
            _release: release,
        }
    }

    /// The harness configuration of these tests for `release`, then `configure`.
    fn config(release: &Release, configure: impl FnOnce(&mut ServerConfig)) -> ServerConfig {
        let mut config = Harness::config(&release.root, REALM).unwrap();
        config.limits.rate_items_burst = 400;
        config.limits.rate_gm_burst = 400;
        config.limits.rate_combat_burst = 400;
        config.limits.rate_social_burst = 400;
        config.limits.rate_other_burst = 400;
        // Every bot connects from the loopback address, and the limits clock stands still.
        config.limits.max_connections_per_ip = 64;
        config.limits.new_connections_per_ip_per_minute = 600;
        config.worlds[0].simulation_seed = Some(4417);
        configure(&mut config);
        config
    }

    /// As [`Self::start_with`], on the database file `db` ([`Harness::start_on_file`], once no
    /// other process holds its run lock: [`start_unlocked`]).
    async fn start_on_file(
        content: Content,
        configure: impl FnOnce(&mut ServerConfig),
        db: &std::path::Path,
    ) -> Self {
        let release = content.build();
        let config = Self::config(&release, configure);
        let harness = start_unlocked(&config, db).await.unwrap();
        Self {
            harness,
            _release: release,
        }
    }

    /// As [`Self::start_with`], on a harness that [`Self::restart`] can restart.
    async fn start_restartable(content: Content, configure: impl FnOnce(&mut ServerConfig)) -> Self {
        let release = content.build();
        let mut config = Harness::config(&release.root, REALM).unwrap();
        config.limits.rate_items_burst = 400;
        config.limits.rate_gm_burst = 400;
        config.limits.rate_combat_burst = 400;
        config.limits.rate_social_burst = 400;
        config.limits.rate_other_burst = 400;
        config.limits.rate_war_burst = 400;
        config.limits.max_connections_per_ip = 64;
        config.limits.new_connections_per_ip_per_minute = 600;
        config.worlds[0].simulation_seed = Some(4417);
        configure(&mut config);
        let harness = Harness::start_restartable(config).await.unwrap();
        Self {
            harness,
            _release: release,
        }
    }

    /// Stop the server and start it again on the same data, clocks and release.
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
                    level: seed.level,
                    zone: seed.zone,
                    position: seed.position,
                    hp: seed.hp,
                    mp: 50,
                    money: seed.money,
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

    /// Log in and take a ticket to world 1; the world connection after its `CharacterList`.
    async fn world_session(&self, account: &str) -> (Bot, cs_bot::proto::CharacterList) {
        self.world_session_as(account).await.1
    }

    /// As [`Self::world_session`], with the login's answer.
    async fn world_session_as(
        &self,
        account: &str,
    ) -> (cs_bot::proto::LoginOk, (Bot, cs_bot::proto::CharacterList)) {
        let mut login = self.connect().unwrap();
        login.hello(hello(Role::Login)).await.unwrap().unwrap();
        let logged = login.login(account, PASSWORD).await.unwrap().unwrap();
        let ticket = login.select_server(WORLD).await.unwrap();
        let mut bot = self.connect_world(WORLD).unwrap();
        bot.hello(hello(Role::World)).await.unwrap().unwrap();
        let list = bot.ticket(&ticket.ticket).await.unwrap();
        (logged, (bot, list))
    }

    /// Log in, take a ticket, select the character and enter its zone.
    async fn join(&self, account: &str, character: CharId) -> (Bot, EntityId, ZoneEntry) {
        let (mut bot, _) = self.world_session(account).await;
        let entered = bot.select_character(character.0).await.unwrap();
        let entry = bot.zone_ready(entered.zone).await.unwrap();
        (bot, entered.entity, entry)
    }

    /// Resolves once the server has released `account`: its last session's final save and
    /// transport teardown have finished. A client hears its departure (`Disconnect`) before
    /// then, and a `Login` while that save runs is answered `already_online` (SES-003), so a
    /// test that logs straight back in waits here first.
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

    /// [`Self::join`] once the server has released the account. A test hears that a character
    /// went offline (its party, or its stored state) before the departure has finished, so a
    /// login straight after can still be refused as already online; it is retried until the
    /// watchdog runs out.
    async fn rejoin(&self, account: &str, character: CharId) -> (Bot, EntityId, ZoneEntry) {
        let mut bot = self.relogged(account).await;
        let entered = bot.select_character(character.0).await.unwrap();
        let entry = bot.zone_ready(entered.zone).await.unwrap();
        (bot, entered.entity, entry)
    }

    /// A world session of `account`, once the server has released the account (as
    /// [`Self::rejoin`]), that has sent `SelectCharacter` for `character` and not yet read the
    /// answer.
    async fn selecting(&self, account: &str, character: CharId) -> Bot {
        let bot = self.relogged(account).await;
        bot.send(cs_bot::proto::ClientMessage::SelectCharacter(
            cs_bot::proto::SelectCharacter { id: character.0 },
        ))
        .unwrap();
        bot
    }

    /// The world connection of `account` after its `CharacterList`, the login retried while
    /// the account is still refused as already online, until the watchdog runs out.
    async fn relogged(&self, account: &str) -> Bot {
        let deadline = Instant::now() + WATCHDOG;
        let ticket = loop {
            let mut login = self.connect().unwrap();
            login.hello(hello(Role::Login)).await.unwrap().unwrap();
            match login.login(account, PASSWORD).await.unwrap() {
                Ok(_) => break login.select_server(WORLD).await.unwrap(),
                Err(failure) if failure.reason == cs_bot::proto::LoginFailReason::AlreadyOnline => {
                    assert!(
                        Instant::now() < deadline,
                        "{account} stayed online after disconnecting"
                    );
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                Err(failure) => panic!("{account} could not log back in: {failure:?}"),
            }
        };
        let mut bot = self.connect_world(WORLD).unwrap();
        bot.hello(hello(Role::World)).await.unwrap().unwrap();
        bot.ticket(&ticket.ticket).await.unwrap();
        bot
    }

    /// A zone test command of world 1, zone 1.
    async fn zone(&self, command: CombatTestCommand) -> CombatTestReply {
        timeout(WATCHDOG, self.server().test_combat(WORLD, 1, command))
            .await
            .expect("the zone did not process the test command")
            .expect("the zone refused the test command")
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
    level: u16,
    nation: u8,
    zone: u16,
    position: [f32; 3],
    hp: u32,
    money: u64,
    items: Vec<InventorySlot>,
}

impl<'a> Seed<'a> {
    fn new(name: &'a str) -> Self {
        Self {
            name,
            slot: 0,
            gm: GmLevel::Player,
            level: 1,
            nation: 1,
            zone: 1,
            position: [6.0, 0.0, 4.0],
            hp: 100,
            money: 0,
            items: Vec::new(),
        }
    }

    fn at(mut self, x: f32, z: f32) -> Self {
        self.position = [x, 0.0, z];
        self
    }

    fn gm(mut self, gm: GmLevel) -> Self {
        self.gm = gm;
        self
    }

    fn money(mut self, money: u64) -> Self {
        self.money = money;
        self
    }

    fn items(mut self, items: Vec<InventorySlot>) -> Self {
        self.items = items;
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

/// Every message up to and including the first that `last` accepts.
async fn until(bot: &mut Bot, last: impl Fn(&ServerMessage) -> bool) -> Vec<ServerMessage> {
    let mut seen = Vec::new();
    message(bot, |message| {
        let done = last(&message);
        seen.push(message);
        done.then_some(())
    })
    .await;
    seen
}

/// A round trip through the session; the messages queued before its reply.
async fn session_barrier(bot: &mut Bot) -> Vec<ServerMessage> {
    bot.gm_command("unit-test-barrier").unwrap();
    let mut seen = until(bot, |message| matches!(message, ServerMessage::GmResult(_))).await;
    match seen.pop() {
        Some(ServerMessage::GmResult(result)) => assert!(!result.ok, "{result:?}"),
        other => panic!("{other:?}"),
    }
    seen
}

/// A read-only round trip through the zone's mailbox; the messages queued before its reply.
async fn zone_barrier(bot: &mut Bot, entity: EntityId) -> Vec<ServerMessage> {
    bot.target_hp(entity).unwrap();
    let mut seen = until(
        bot,
        |message| matches!(message, ServerMessage::TargetHp(reply) if reply.id == entity),
    )
    .await;
    seen.pop();
    seen
}

/// Resolves once the storage thread has taken up every request queued before this one: a read
/// of a key nothing writes, so no retrying write holds it back.
async fn storage_barrier(world: &World) {
    world
        .storage()
        .kv_get("unit-test-storage-barrier")
        .unwrap()
        .await
        .unwrap();
}

/// Steps until `done` accepts every message the steps have collected so far; those messages,
/// in order. Each step runs to completion before the check: typically a tick, then a round trip
/// that collects what the tick sent.
///
/// A reply that a tick applies can wait on work off the zone (a storage write, another task's
/// result), which no number of ticks guarantees has finished under load, so only the watchdog
/// ends a wait that finds nothing; no step count does (TST-007).
///
/// Yet every step spends a request of the bot's (a zone round trip is a `TargetHpRequest`, of
/// the combat class), and the limits clock stands still, so the class's bucket
/// (`rate_combat_burst`) is all the steps one wait has: past it the request is dropped (LIM-011)
/// and the step never returns. Steps run far faster than a starved storage thread, so a step
/// that found nothing waits for the storage thread to take up what is queued before stepping
/// again: the steps a wait takes follow the hand-offs of the work it waits for, not how long the
/// storage thread takes to be scheduled.
async fn stepped(
    world: &World,
    mut step: impl AsyncFnMut() -> Vec<ServerMessage>,
    done: impl Fn(&[ServerMessage]) -> bool,
) -> Vec<ServerMessage> {
    let mut seen = Vec::new();
    let (mut started, mut finished) = (0_u32, 0_u32);
    let waited = timeout(WATCHDOG, async {
        loop {
            started += 1;
            seen.extend(step().await);
            finished += 1;
            if done(&seen) {
                return;
            }
            storage_barrier(world).await;
        }
    })
    .await;
    assert!(
        waited.is_ok(),
        "nothing matched after {finished} steps ({} still running); seen {seen:#?}",
        started - finished
    );
    seen
}

/// Zone ticks, each followed by a zone round trip, until `bot` has been sent a message that
/// `found` accepts; every message read on the way, in order.
///
/// An accepted clan request's result leaves behind the clan tags (MSG-054), at the zone's next
/// clan tick, and the zone ticks here only when the test steps it. A clan write can finish
/// between two steps (a refund's on its own task, after the zone has sent the new counter), so
/// a wait for a result keeps stepping the zone rather than counting on the result having been
/// queued before the step that sent the counter.
async fn ticked(
    world: &World,
    bot: &mut Bot,
    entity: EntityId,
    found: impl Fn(&ServerMessage) -> bool,
) -> Vec<ServerMessage> {
    stepped(
        world,
        async || {
            world.tick(1).await.unwrap();
            zone_barrier(bot, entity).await
        },
        |seen| seen.iter().any(&found),
    )
    .await
}

/// The first message that `pick` accepts, skipping the rest, while every zone ticks: [`message`]
/// with ticks, for a bot with no zone round trip to collect them by (one between zones, or one
/// whose request the zone answers only once a tick applies it).
///
/// Each step (a yield to the server's tasks, then one tick of every zone) runs to completion,
/// with the messages read as they arrive; the wait ends after the step in which the match
/// arrived, never partway through one, which would leave some zones a tick behind the others.
/// A match already queued ends the wait before any step. Nothing after the match is read.
async fn message_ticked<T>(
    world: &World,
    bot: &mut Bot,
    mut pick: impl FnMut(ServerMessage) -> Option<T>,
) -> T {
    let mut value = None;
    timeout(WATCHDOG, async {
        loop {
            while value.is_none() {
                tokio::select! {
                    biased;
                    message = bot.recv() => value = pick(message.unwrap()),
                    () = std::future::ready(()) => break,
                }
            }
            if let Some(value) = value.take() {
                return value;
            }
            let mut step = std::pin::pin!(async {
                tokio::task::yield_now().await;
                world.tick(1).await.unwrap();
            });
            loop {
                tokio::select! {
                    biased;
                    message = bot.recv(), if value.is_none() => value = pick(message.unwrap()),
                    () = &mut step => break,
                }
            }
        }
    })
    .await
    .expect("the server sent no matching message")
}

/// A GM command's reply.
async fn gm_reply(bot: &mut Bot, line: &str) -> cs_bot::proto::GmResult {
    bot.gm_command(line).unwrap();
    message(bot, |message| match message {
        ServerMessage::GmResult(result) => Some(result),
        _ => None,
    })
    .await
}

/// A GM command that must succeed; its reply text.
async fn gm(bot: &mut Bot, line: &str) -> String {
    let result = gm_reply(bot, line).await;
    assert!(result.ok, "{line}: {result:?}");
    result.text
}

/// The connection's end: the reason the server closed it with.
async fn closed(bot: &mut Bot) -> cs_bot::proto::DisconnectReason {
    timeout(WATCHDOG, async {
        loop {
            match bot.recv().await {
                Ok(_) => {}
                Err(cs_bot::BotError::Disconnected(reason)) => return reason,
                Err(error) => panic!("{error}"),
            }
        }
    })
    .await
    .expect("the server kept the connection")
}
