//! In-process unit tests of specs/43-world.md on `cs_server::server::Harness` (specs/60 TST-007,
//! TST-040, Q-1545): one test for each requirement that only had a socket-level test. The real
//! server, sessions, zones, rule host, tables and storage SQL run; nothing opens a socket or a
//! database file, and ticks and clocks move only when a test steps them.
//!
//! Run with `cargo test -p cs-server --features test-hooks --test unit_world`. Add
//! `-- --nocapture` to print each test's time.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use cs_bot::proto::{EnterWorld, EntityId, MoveInput, MoveMode, Platform, Role, ServerMessage, TargetHp};
use cs_bot::{Bot, ZoneEntry};
use cs_server::config::ServerConfig;
use cs_server::server::{CombatTestCommand as Command, CombatTestReply as Reply, Harness};
use cs_storage::{CharId, CharacterState, GmLevel, NewCharacter};
use tokio::time::timeout;

#[path = "support/held_clock.rs"]
mod held_clock;
#[path = "unit_world/release.rs"]
mod release;
use release::{Content, REALM, Release};

#[path = "unit_world/bot_roles.rs"]
mod bot_roles;
#[path = "unit_world/bots.rs"]
mod bots;
#[path = "unit_world/combat.rs"]
mod combat;
#[path = "unit_world/crowd.rs"]
mod crowd;
#[path = "unit_world/death.rs"]
mod death;
#[path = "unit_world/fight.rs"]
mod fight;
#[path = "unit_world/gm_aids.rs"]
mod gm_aids;
#[path = "unit_world/gm_status.rs"]
mod gm_status;
#[path = "unit_world/messages.rs"]
mod messages;
#[path = "unit_world/npc.rs"]
mod npc;
#[path = "unit_world/npc_core.rs"]
mod npc_core;
#[path = "unit_world/npc_type_view.rs"]
mod npc_type_view;
#[path = "unit_world/skills.rs"]
mod skills;
#[path = "unit_world/zone_live.rs"]
mod zone_live;
#[path = "unit_world/zones.rs"]
mod zones;

const WORLD: u16 = 1;
const PASSWORD: &str = "test account password";
/// Simulation ticks per second in every test of this target.
const HZ: u64 = 20;
/// A watchdog for a reply that never comes. No passing test waits for it.
const WATCHDOG: Duration = Duration::from_secs(20);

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
        eprintln!("unit_world {}: {:?}", self.0, self.1.elapsed());
        *RUNNING.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        FINISHED.notify_one();
    }
}

/// One account with one character, as it is saved before the test's session starts.
#[derive(Clone)]
struct Player<'a> {
    name: &'a str,
    gm: bool,
    nation: u8,
    state: CharacterState,
}

/// A living level 1 character of nation 1 in zone 1 at (x, 0, z).
fn player(name: &str, x: f32, z: f32) -> Player<'_> {
    Player {
        name,
        gm: false,
        nation: 1,
        state: CharacterState {
            zone: 1,
            position: [x, 0.0, z],
            hp: 100,
            mp: 50,
            ..CharacterState::default()
        },
    }
}

impl Player<'_> {
    fn gm(mut self) -> Self {
        self.gm = true;
        self
    }

    fn dead(mut self) -> Self {
        self.state.hp = 0;
        self
    }

    fn nation(mut self, nation: u8) -> Self {
        self.nation = nation;
        self
    }

    fn level(mut self, level: u16, experience: u64) -> Self {
        self.state.level = level;
        self.state.experience = experience;
        self
    }
}

fn input(position: [f32; 3], seq: u16, mode: MoveMode) -> MoveInput {
    MoveInput {
        seq,
        tick: u32::MAX,
        position,
        heading: 0.0,
        mode,
        speed: None,
    }
}

/// What the zone's hook reports of an NPC's decision state.
#[derive(Debug)]
struct Brain {
    position: [f32; 3],
    state: &'static str,
    target: Option<EntityId>,
    returning: bool,
    last_action: u64,
    delay: u64,
}

/// What the zone's hook reports of an NPC's vitals and damage list.
#[derive(Debug, PartialEq)]
struct Vitals {
    hp: u32,
    mp: u32,
    total: u64,
    list: BTreeMap<CharId, u64>,
}

/// A running in-process server with its players in the world.
struct Arena {
    harness: Harness,
    _release: Release,
    bots: Vec<Bot>,
    /// Each player's entity, in the order given to [`Arena::start`].
    ids: Vec<EntityId>,
    chars: Vec<CharId>,
    /// Each player's `EnterWorld` and zone snapshot, in the order they entered.
    entered: Vec<EnterWorld>,
    entries: Vec<ZoneEntry>,
    /// The first spawned copy of each template that a player saw on entering.
    npcs: BTreeMap<u32, EntityId>,
}

impl Arena {
    async fn start(content: Content, players: &[Player<'_>]) -> Self {
        Self::start_with(content, players, |_| {}).await
    }

    async fn start_with(
        content: Content,
        players: &[Player<'_>],
        edit: impl FnOnce(&mut ServerConfig),
    ) -> Self {
        let mut arena = Self::seeded(content, players, edit).await;
        for (index, player) in players.iter().enumerate() {
            arena.enter(player.name, index).await;
        }
        arena
    }

    /// As [`Arena::start_with`], with the players' accounts and characters saved but none of them
    /// in the world yet.
    async fn seeded(content: Content, players: &[Player<'_>], edit: impl FnOnce(&mut ServerConfig)) -> Self {
        let release = content.build();
        let mut config = Harness::config(&release.root, REALM).unwrap();
        let world = &mut config.worlds[0];
        world.tick_rate_hz = HZ as u16;
        world.simulation_seed = Some(9684);
        world.outbound_capacity = 8192;
        // The limits clock stands still, so no bucket refills during a test.
        config.limits.rate_combat_burst = 4096;
        config.limits.rate_gm_burst = 256;
        edit(&mut config);
        let harness = Harness::start(config).await.unwrap();
        let mut arena = Self {
            harness,
            _release: release,
            bots: Vec::new(),
            ids: Vec::new(),
            chars: Vec::new(),
            entered: Vec::new(),
            entries: Vec::new(),
            npcs: BTreeMap::new(),
        };
        for player in players {
            let id = arena.seed(player).await;
            arena.chars.push(id);
        }
        arena
    }

    /// An account and its character, written through the storage task as the server does.
    async fn seed(&self, player: &Player<'_>) -> CharId {
        let store = self.harness.storage();
        let settings = &self.harness.server().config().login.password_hash;
        let hash = cs_storage::password::hash(PASSWORD, settings).unwrap();
        let account = store.create_account(player.name, hash).unwrap().await.unwrap();
        if player.gm {
            store
                .set_gm_level(account.id, GmLevel::GameMaster)
                .unwrap()
                .await
                .unwrap();
        }
        store
            .create_character(NewCharacter {
                account_id: account.id,
                world: WORLD,
                slot: 0,
                name: player.name.to_owned(),
                nation: player.nation,
                race: 1,
                class: 1,
                appearance: vec![],
                state: player.state.clone(),
            })
            .unwrap()
            .await
            .unwrap()
            .id
    }

    /// Log the account in and bring its character into its zone. Returns the player's index.
    async fn enter(&mut self, name: &str, character: usize) -> usize {
        let from = SocketAddr::from(([203, 0, 113, 1 + self.bots.len() as u8], 1000));
        self.enter_from(name, character, from).await
    }

    /// As [`Arena::enter`], with both connections from the client address `from`.
    async fn enter_from(&mut self, name: &str, character: usize, from: SocketAddr) -> usize {
        let hello = |role| Bot::hello_request("0.1.0", Platform::Linux, REALM, role);
        let mut login = self.harness.connect_from(from).unwrap();
        login.hello(hello(Role::Login)).await.unwrap().unwrap();
        login.login(name, PASSWORD).await.unwrap().unwrap();
        let ticket = login.select_server(WORLD).await.unwrap();
        let mut bot = self.harness.connect_world_from(WORLD, from).unwrap();
        bot.hello(hello(Role::World)).await.unwrap().unwrap();
        bot.ticket(&ticket.ticket).await.unwrap();
        let entered = bot.select_character(self.chars[character].0).await.unwrap();
        let entry = bot.zone_ready(entered.zone).await.unwrap();
        for npc in entry.npcs() {
            self.npcs.entry(npc.template).or_insert(npc.id);
        }
        self.bots.push(bot);
        self.ids.push(entered.entity);
        self.entered.push(entered);
        self.entries.push(entry);
        self.bots.len() - 1
    }

    async fn command_in(&self, zone: u16, command: Command) -> Option<Reply> {
        self.harness.server().test_combat(WORLD, zone, command).await
    }

    async fn command(&self, command: Command) -> Option<Reply> {
        self.command_in(1, command).await
    }

    /// A hook that changes the zone and reports nothing.
    async fn apply(&self, command: Command) {
        let reply = self.command(command).await;
        assert!(matches!(reply, Some(Reply::Applied)), "{reply:?}");
    }

    /// Step zone 1 by `count` ticks.
    async fn tick(&self, count: u64) {
        self.harness.tick_zone(WORLD, 1, count).await.unwrap();
    }

    /// The live spawned copy of a template, wherever it is in zone 1.
    async fn spawned(&self, template: u32) -> (EntityId, [f32; 3]) {
        match self.command(Command::SpawnedNpc(template)).await {
            Some(Reply::NpcSpawn { id, position, .. }) => (id, position),
            other => panic!("template {template}: {other:?}"),
        }
    }

    async fn brain_of(&self, npc: EntityId) -> Brain {
        match self.command(Command::InspectBrain(npc)).await {
            Some(Reply::Brain {
                position,
                state,
                target,
                returning,
                last_action,
                delay,
            }) => Brain {
                position,
                state,
                target,
                returning,
                last_action,
                delay,
            },
            other => panic!("{other:?}"),
        }
    }

    /// The first copy of a template: the one a player saw on entering, else the zone's.
    async fn npc(&self, template: u32) -> EntityId {
        match self.npcs.get(&template) {
            Some(&id) => id,
            None => self.spawned(template).await.0,
        }
    }

    async fn brain(&self, template: u32) -> Brain {
        self.brain_of(self.npc(template).await).await
    }

    async fn vitals_of(&self, npc: EntityId) -> Vitals {
        match self.command(Command::Inspect(npc)).await {
            Some(Reply::Npc {
                hp,
                mp,
                total_damage,
                damage,
            }) => Vitals {
                hp,
                mp,
                total: total_damage,
                list: damage,
            },
            other => panic!("{other:?}"),
        }
    }

    async fn vitals(&self, template: u32) -> Vitals {
        self.vitals_of(self.npc(template).await).await
    }

    /// A player's hp, mp and `EntityState` bits.
    async fn player_vitals(&self, player: usize) -> (u32, u32, u32) {
        match self.command(Command::PlayerVitals(self.ids[player])).await {
            Some(Reply::PlayerVitals { hp, mp, state }) => (hp, mp, state),
            other => panic!("{other:?}"),
        }
    }

    /// A player's selected target, whether it auto-attacks, and the tick of its last swing.
    async fn selection(&self, player: usize) -> (Option<EntityId>, bool, Option<u64>) {
        match self.command(Command::Inspect(self.ids[player])).await {
            Some(Reply::Player {
                selected,
                attacking,
                last_swing,
            }) => (selected, attacking, last_swing),
            other => panic!("{other:?}"),
        }
    }

    /// One strike of a player on an NPC, resolved now through the real strike pipeline.
    async fn strike(&self, player: usize, template: u32) {
        self.apply(Command::Strike {
            attacker: self.ids[player],
            target: self.npc(template).await,
        })
        .await;
    }

    /// One basic strike of an NPC on any entity, resolved now.
    async fn npc_strike(&self, attacker: EntityId, target: EntityId) {
        self.apply(Command::NpcStrike {
            attacker,
            target,
            skill: None,
        })
        .await;
    }

    /// Everything the player has been sent so far, in order. The player's own `TargetHp` reply
    /// marks the end: the zone answers it after every message this player sent before, so the
    /// next tick sees those too.
    async fn messages(&mut self, player: usize) -> Vec<ServerMessage> {
        let id = self.ids[player];
        let bot = &mut self.bots[player];
        bot.target_hp(id).unwrap();
        timeout(WATCHDOG, async {
            let mut messages = Vec::new();
            loop {
                let message = bot.recv().await.unwrap();
                match message {
                    ServerMessage::TargetHp(TargetHp { id: of, .. }) if of == id => return messages,
                    ServerMessage::ServerClock(_) => {}
                    message => messages.push(message),
                }
            }
        })
        .await
        .expect("the zone did not answer the marker")
    }

    /// As [`Arena::messages`] for a player the zone does not answer (a dead one, WLD-032): the
    /// marker is the session's reply to an unknown GM command, sent after the session has handed
    /// every earlier message of this player to its zone.
    async fn session_messages(&mut self, player: usize) -> Vec<ServerMessage> {
        let bot = &mut self.bots[player];
        bot.gm_command("unit-test-barrier").unwrap();
        timeout(WATCHDOG, async {
            let mut messages = Vec::new();
            loop {
                match bot.recv().await.unwrap() {
                    ServerMessage::GmResult(_) => return messages,
                    ServerMessage::ServerClock(_) => {}
                    message => messages.push(message),
                }
            }
        })
        .await
        .expect("the session did not answer the marker")
    }

    /// The next message of the player that `pick` accepts.
    async fn wait<T>(&mut self, player: usize, mut pick: impl FnMut(ServerMessage) -> Option<T>) -> T {
        let bot = &mut self.bots[player];
        timeout(WATCHDOG, async {
            loop {
                if let Some(value) = pick(bot.recv().await.unwrap()) {
                    return value;
                }
            }
        })
        .await
        .expect("the server sent no such message")
    }

    /// Send a move and let the zone take it in before the next tick.
    async fn walk(&mut self, player: usize, to: [f32; 3], seq: u16, mode: MoveMode) -> Vec<ServerMessage> {
        self.bots[player].move_input(input(to, seq, mode)).unwrap();
        self.messages(player).await
    }

    /// Run a GM command and wait for its result.
    async fn gm(&mut self, player: usize, line: &str) {
        self.bots[player].gm_command(line).unwrap();
        let result = self
            .wait(player, |message| match message {
                ServerMessage::GmResult(result) => Some(result),
                _ => None,
            })
            .await;
        assert!(result.ok, "{line}: {result:?}");
    }

    async fn stop(self) {
        drop(self.bots);
        self.harness.shutdown().await.unwrap();
    }
}

/// `[[spawn]]` entries at fixed points: (template, x, z).
fn spawns(actors: &[(u32, f32, f32)]) -> String {
    actors
        .iter()
        .map(|(id, x, z)| {
            format!("[[spawn]]\ntemplate = {id}\nposition = [{x:?}, 0.0, {z:?}]\nheading = 0.0\n")
        })
        .collect()
}

/// `[[row]]` entries of one table: (id, the row's other fields).
fn rows(entries: &[(u32, &str)]) -> String {
    entries
        .iter()
        .map(|(id, fields)| format!("[[row]]\nid = {id}\n{fields}\n"))
        .collect()
}
