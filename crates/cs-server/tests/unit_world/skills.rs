//! Skills on the server (specs/47-skills-server.md): casting, effects, statuses, requests, NPC
//! casts and the skill state a zone change carries. In-process ports of the socket tests in
//! `tests/zone/skills_cast.rs`, `tests/zone/skill_requests.rs` and `tests/zone/skills_npc.rs`,
//! on the same synthetic skill, status and effect tables (read from `tests/zone/`).
//!
//! [`Arena`] is the caster arena of `skills_cast.rs` on [`Harness`]: a caster and an observer
//! of nation 1 near a nation-2 object NPC and a friendly NPC, zone ticks run only when a test
//! steps them.

#![allow(clippy::panic)]

use std::collections::BTreeMap;
use std::ops::Deref;

use cs_bot::proto::{
    ClientMessage, CooldownKey, EntityId, Hello, InventoryReason, ItemCode, ItemUse, MoveInput, MoveMode,
    Platform, Pos, Role, ServerMessage, SkillCast, SkillCastStart, SkillCode, SkillEffect, SkillFailed,
    SkillFire, SkillHitResult, SkillInterruptedReason, StatusEntry, StatusUpdate,
};
use cs_bot::{Bot, ZoneEntry};
use cs_server::server::{CombatTestCommand as Command, CombatTestReply as Reply, Harness, Server};
use cs_storage::{CharId, CharacterState, GmLevel, InventorySlot, ItemInstance, ItemPlace, NewCharacter};
use tokio::time::timeout;

use super::release::{Content, REALM};
use super::{PASSWORD, Timed, WATCHDOG, WORLD};

#[path = "skills/casting.rs"]
mod casting;
#[path = "skills/checks.rs"]
mod checks;
#[path = "skills/effects.rs"]
mod effects;
#[path = "skills/extend_totals.rs"]
mod extend_totals;
#[path = "skills/fire_due.rs"]
mod fire_due;
#[path = "skills/landing.rs"]
mod landing;
#[path = "skills/learned.rs"]
mod learned;
#[path = "skills/npc.rs"]
mod npc;
#[path = "skills/requests.rs"]
mod requests;
#[path = "skills/status_repeat.rs"]
mod status_repeat;
#[path = "skills/status_ticks.rs"]
mod status_ticks;
#[path = "skills/statuses.rs"]
mod statuses;
#[path = "skills/straight.rs"]
mod straight;
#[path = "skills/timing.rs"]
mod timing;
#[path = "skills/whole_point.rs"]
mod whole_point;

const NO_REGEN: &str = "return { regen = function() return {hp = 0, mp = 0} end }";
const ORIGIN: [f32; 3] = [6.0, 0.0, 4.0];
const GROUND: [f32; 3] = [10.0, 0.0, 4.0];

#[derive(Default)]
struct ArenaExtras<'a> {
    rules: &'a str,
    settings: &'a str,
    speed_mods: bool,
    /// Source files added or replaced last.
    files: &'a [(&'a str, &'a str)],
    /// The zone's ticks and fires between ticks run on Tokio's clock, not the harness's manual
    /// ticks (`background_zone_ticks_for_test`).
    clocked: bool,
}

/// The running server with the [`Server`] test hooks at hand; [`Srv::shutdown`] stops it.
struct Srv(Harness);

impl Deref for Srv {
    type Target = Server;

    fn deref(&self) -> &Server {
        self.0.server()
    }
}

impl Srv {
    async fn shutdown(self) -> Result<(), cs_server::server::HarnessError> {
        self.0.shutdown().await
    }
}

struct Arena {
    server: Srv,
    _release: super::release::Release,
    caster: Bot,
    observer: Bot,
    owner: EntityId,
    peer: EntityId,
    character: CharId,
    npc: EntityId,
    observer_character: CharId,
    passive: EntityId,
}

impl Arena {
    async fn start(factor: u32, reagent: bool, global: bool) -> Self {
        Self::with_effects(factor, reagent, global, false).await
    }

    async fn with_effects(factor: u32, reagent: bool, global: bool, effects: bool) -> Self {
        Self::configured(factor, reagent, global, effects, None, ArenaExtras::default()).await
    }

    async fn wave_b(enemies: bool) -> Self {
        Self::configured(1, false, false, false, Some(enemies), ArenaExtras::default()).await
    }

    async fn with_rules(
        factor: u32,
        reagent: bool,
        global: bool,
        effects: bool,
        rules: &str,
        settings: &str,
    ) -> Self {
        let extras = ArenaExtras {
            rules,
            settings,
            ..ArenaExtras::default()
        };
        Self::configured(factor, reagent, global, effects, None, extras).await
    }

    /// `factor`: the caster's `cast_speed`; `reagent`: the caster carries item 9001; `global`:
    /// a 0.5 s global cooldown; `effects`: the area, stun and over-time settings of the effect
    /// tests; `wave_b`: the resurrection, warp, form, stealth, cure and layer rows, with every
    /// relation `enemy` when `Some(true)`.
    async fn configured(
        factor: u32,
        reagent: bool,
        global: bool,
        effects: bool,
        wave_b: Option<bool>,
        extras: ArenaExtras<'_>,
    ) -> Self {
        let rules = format!(
            r#"
return {{
    derive_stats = function(c)
        return {{ hp_max = 100, mp_max = 50, attack_interval = 0.25, attack_reach = 2,
                   values = {{ cast_speed = {factor}, attack = c.stats.strength or 10 }} }}
    end,
    damage = function() return {{ hp = 10, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0 }} end,
    hit_chance = function() return "normal" end,
    status_values = function(caster, target, skill, effect)
        if skill.id == 120 then
            return {{duration = 1, mods = {{{{value = "hp_max", add = 20, percent = 200}}}}}}
        end
        return {{duration = effect.duration, mods = effect.mods}}
    end,
    retarget = function(npc, current, attacker) return "switch" end,
    skill_flight_speed = function(caster, skill, power)
        if skill.id == 6 and power == 50 then return 8 end
        return skill.flight_speed
    end,
    {extra_rules}
    skill_check = function(caster, skill, target, point)
        if skill.id == 20 then
            assert(target.id == caster.id and point == nil and caster.carried_counts["9001"] == nil)
            return {{kind = "not_allowed", detail = {{text = "skills.test_refused", args = {{"test"}}}}}}
        end
        return {{kind = "ok"}}
    end,
}}
"#,
            extra_rules = wave_b.map_or(String::new(), |enemies| format!(
                "{}{}",
                include_str!("../zone/skills_wave_b.luau"),
                if enemies {
                    r#"relation = function(a, b)
                        if a.id == b.id then return "self" end
                        if a.kind == "player" and b.kind == "player" then return "enemy" end
                        return "enemy"
                    end,"#
                } else {
                    ""
                },
            )),
        );
        let rules = format!(
            "local rules = (function() {rules} end)()\n{}\nreturn rules",
            extras.rules
        );
        let settings = format!(
            "range_target_radius = true\nbackground_max = 2\nmiss_resets_cooldown = true\nglobal_cooldown = {}\nauto_attack_gap = 0.5\nauto_attack = [{{weapon_kinds = [77], classes = [1], skill = 34}}]\n",
            if global { 0.5 } else { 0.0 },
        );
        let skills = format!(
            "{}\n{}\n{}",
            include_str!("../zone/skills_cast.toml"),
            include_str!("../zone/skills_effects.toml"),
            if wave_b.is_some() {
                include_str!("../zone/skills_wave_b.toml")
            } else {
                ""
            }
        );
        let effects_table = format!(
            "{}\n{}\n{}",
            include_str!("../zone/skills_cast_effects.toml"),
            include_str!("../zone/skills_effects_rows.toml"),
            if wave_b.is_some() {
                include_str!("../zone/skills_wave_b_rows.toml")
            } else {
                ""
            }
        );
        let effects_table = if extras.speed_mods {
            [
                (1, "move_speed", 200, false),
                (2, "move_speed", 50, true),
                (3, "move_speed", 25, true),
                (4, "attack_speed", 150, false),
            ]
            .into_iter()
            .fold(effects_table, |table, (status, value, percent, overrides)| {
                let row = format!("status = {status}\nduration = -1\n");
                let mods = format!(
                    "mods = [{{ value = {value:?}, add = 0, percent = {percent}, override = {overrides} }}]\n"
                );
                table.replacen(&row, &format!("{row}{mods}"), 1)
            })
        } else {
            effects_table
        };
        let settings = if effects {
            format!(
                "{settings}\narea_target_radius = true\narea_skip_protected = true\nstun_status = 'stun'\nover_time_max = 1"
            )
        } else {
            settings
        };
        let settings = format!("{settings}\n{}", extras.settings);
        let respawn_part = if wave_b.is_some() { ", 'respawn'" } else { "" };
        let manifest = format!(
            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['looks', 'interest', 'skills', 'npc'{respawn_part}]"
        );
        let npc_rows = if wave_b.is_some() {
            include_str!("../zone/combat_rows.toml").replace(
                "id = 3\n",
                "id = 3\naggression = 'aggressive'\nsearch_range = 12.0\n",
            )
        } else {
            include_str!("../zone/combat_rows.toml").to_owned()
        };
        let zone_rows = zone_rows().replace("id = 1", "id = 1\nhostility = 1");
        let mut content = Content::new()
            .file("profile/profile.toml", &manifest)
            .file("profile/interest.toml", "region_size = 8.0\nradius = 1")
            .file("profile/npc.toml", "heal_notice_range = 8.0")
            .file("profile/skills.toml", &settings)
            .file("profile/rules/cast.luau", &rules)
            .file("profile/rules/regen.luau", NO_REGEN)
            // These fixtures exercise damaging casts and debuffs between peers.
            .file("tables/hostility.toml", "[[row]]\nid=1\nplayers='all'")
            .file("tables/zones.toml", &zone_rows)
            .file("tables/skills.toml", &skills)
            .file(
                "tables/statuses.toml",
                include_str!("../zone/skills_statuses.toml"),
            )
            .file("tables/stats.toml", include_str!("../zone/skills_stats.toml"))
            .file("tables/skill_effects.toml", &effects_table)
            .file("tables/items.toml", ITEMS)
            .file(
                "tables/npc_templates.toml",
                include_str!("../zone/combat_npcs.toml"),
            )
            .file("tables/npc_combat.toml", &npc_rows)
            .file(
                "zones/synthetic.cszsrv",
                include_str!("../zone/combat_spawns.toml"),
            );
        if wave_b.is_some() {
            content = content
                .file("profile/respawn.toml", "protect_time = 1.0")
                // The names of the creation tables below (GST-110).
                .file(
                    "strings/en/nation.toml",
                    "'nation.one' = 'One'\n'nation.two' = 'Two'\n",
                )
                .file(
                    "tables/nations.toml",
                    "[[row]]\nid = 1\nname = 'nation.one'\n[[row]]\nid = 2\nname = 'nation.two'",
                )
                .file(
                    "tables/forms.toml",
                    include_str!("../zone/skills_wave_b_forms.toml"),
                );
        }
        let release = extras
            .files
            .iter()
            .fold(content, |content, (path, text)| content.file(path, text))
            .build();
        let mut config = Harness::config(&release.root, REALM).unwrap();
        config.worlds[0].simulation_seed = Some(9_684);
        // The harness's limits clock never refills a bucket.
        config.limits.rate_combat_burst = 400;
        config.limits.rate_items_burst = 400;
        config.limits.rate_gm_burst = 400;
        config.limits.rate_other_burst = 400;
        config.limits.rate_social_burst = 400;
        config.background_zone_ticks_for_test = extras.clocked;
        let harness = Harness::start(config).await.unwrap();

        let inventory: Vec<InventorySlot> = [
            reagent.then(|| slot(9001, 10, 0)),
            Some(slot(9002, 11, 1)),
            Some(slot(9003, 12, 2)),
            Some(slot(9004, 13, 3)),
            Some(slot(9005, 14, 4)),
            wave_b.map(|_| {
                let mut item = slot(9006, 15, 5);
                item.item.count = 2;
                item
            }),
            wave_b.map(|_| {
                let mut armour = slot(9007, 16, 0);
                armour.place.area = 0;
                armour.item.durability = 100;
                armour
            }),
        ]
        .into_iter()
        .flatten()
        .collect();
        let character = seed(
            &harness,
            "Caster",
            GmLevel::Player,
            CharacterState {
                inventory: inventory.into(),
                ..placed(ORIGIN)
            },
        )
        .await;
        let other = seed(
            &harness,
            "Observer",
            GmLevel::Player,
            if wave_b.is_some() {
                CharacterState {
                    experience: 60,
                    inventory: vec![slot(9001, 50, 0)].into(),
                    ..placed([9.0, 0.0, 4.0])
                }
            } else {
                placed([9.0, 0.0, 4.0])
            },
        )
        .await;

        let (caster, owner, entry) = join(&harness, "Caster", character).await;
        let npc = entry.npcs().find(|npc| npc.template == 1).unwrap().id;
        let passive = entry.npcs().find(|npc| npc.template == 2).unwrap().id;
        let (observer, peer, peer_entry) = join(&harness, "Observer", other).await;
        for entry in [entry, peer_entry] {
            let cooldowns = entry.cooldowns.unwrap();
            assert!(cooldowns.full && cooldowns.entries.is_empty());
            assert!(
                entry
                    .statuses
                    .is_some_and(|status| status.full && status.set.is_empty())
            );
        }
        Self {
            server: Srv(harness),
            _release: release,
            caster,
            observer,
            owner,
            peer,
            character,
            npc,
            observer_character: other,
            passive,
        }
    }

    /// Step zone 1 by `count` ticks.
    async fn tick(&self, count: u64) {
        self.server.0.tick_zone(WORLD, 1, count).await.unwrap();
    }

    async fn command(&self, command: Command) -> Reply {
        timeout(WATCHDOG, self.server.test_combat(WORLD, 1, command))
            .await
            .unwrap()
            .unwrap()
    }

    async fn mp(&self) -> u32 {
        let Reply::PlayerVitals { mp, .. } = self.command(Command::PlayerVitals(self.owner)).await else {
            unreachable!()
        };
        mp
    }

    /// A zone round trip of the caster that fails on any skill message before it.
    async fn quiet_cast(&mut self) {
        zone_barrier(&mut self.caster, self.npc, casting).await;
    }
}

/// The rows of `tables/zones.toml` as `cs-testdata` builds them (zones 1 and 2).
fn zone_rows() -> String {
    String::from_utf8(
        cs_testdata::build_files()
            .unwrap()
            .remove("tables/zones.toml")
            .unwrap(),
    )
    .unwrap()
}

/// A living character with 100 hp and 50 mp in zone 1 at `position`.
fn placed(position: [f32; 3]) -> CharacterState {
    CharacterState {
        zone: 1,
        position,
        hp: 100,
        mp: 50,
        ..CharacterState::default()
    }
}

/// An account named `name` and its one character, written through the storage task.
async fn seed(harness: &Harness, name: &str, gm: GmLevel, state: CharacterState) -> CharId {
    let store = harness.storage();
    let hash = cs_storage::password::hash(PASSWORD, &harness.server().config().login.password_hash).unwrap();
    let account = store.create_account(name, hash).unwrap().await.unwrap();
    store.set_gm_level(account.id, gm).unwrap().await.unwrap();
    store
        .create_character(NewCharacter {
            account_id: account.id,
            world: WORLD,
            slot: 0,
            name: name.to_owned(),
            nation: 1,
            race: 1,
            class: 1,
            appearance: vec![],
            state,
        })
        .unwrap()
        .await
        .unwrap()
        .id
}

fn hello(role: Role) -> Hello {
    Bot::hello_request("0.1.0", Platform::Linux, REALM, role)
}

/// A world session of `account`, logged in with a ticket, before it selects a character.
async fn session(harness: &Harness, account: &str) -> Bot {
    let mut login = harness.connect().unwrap();
    login.hello(hello(Role::Login)).await.unwrap().unwrap();
    login.login(account, PASSWORD).await.unwrap().unwrap();
    let ticket = login.select_server(WORLD).await.unwrap();
    let mut bot = harness.connect_world(WORLD).unwrap();
    bot.hello(hello(Role::World)).await.unwrap().unwrap();
    bot.ticket(&ticket.ticket).await.unwrap();
    bot
}

/// Log `account` in and bring `character` into its zone.
async fn join(harness: &Harness, account: &str, character: CharId) -> (Bot, EntityId, ZoneEntry) {
    let mut bot = session(harness, account).await;
    let entered = bot.select_character(character.0).await.unwrap();
    let entry = bot.zone_ready(entered.zone).await.unwrap();
    (bot, entered.entity, entry)
}

const ITEMS: &str = "
[[row]]
id = 9001
name = 'test.reagent'
[[row]]
id = 9002
name = 'test.dead_item_spell'
use_dead = true
use_skill = 21
use_consume = 1
[[row]]
id = 9003
name = 'test.dead_item_cost'
use_dead = true
use_skill = 22
use_consume = 1
[[row]]
id = 9004
name = 'test.ground_item'
use_skill = 32
use_consume = 1
[[row]]
id = 9005
name = 'test.auto_weapon'
category = 'weapon'
kind = 77
slots = [0]
[[row]]
id = 9006
name = 'test.extend_item'
stack_max = 2
use_skill = 209
use_consume = 1
[[row]]
id = 9007
name = 'test.armour'
category = 'armour'
slots = [0]
durability_max = 100
";

fn slot(item: u32, serial: u64, index: u16) -> InventorySlot {
    InventorySlot {
        place: ItemPlace { area: 1, index },
        item: ItemInstance {
            item,
            serial,
            count: 1,
            durability: 0,
            state: 0,
            expires: None,
            props: Vec::new(),
        },
    }
}

fn request(skill: u32, target: Option<EntityId>, point: Option<[f32; 3]>) -> SkillCast {
    SkillCast {
        seq: skill as u16,
        skill,
        target,
        point,
        power: None,
        status: None,
        familiar: None,
    }
}

fn use_item(index: u16, serial: u64, point: Option<[f32; 3]>) -> ItemUse {
    ItemUse {
        seq: index,
        at: Pos { area: 1, index },
        serial,
        target: None,
        point,
        status: None,
    }
}

fn walk(position: [f32; 3], seq: u16, mode: MoveMode) -> MoveInput {
    MoveInput {
        seq,
        tick: u32::MAX,
        position,
        heading: 0.0,
        mode,
        speed: None,
    }
}

fn casting(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::SkillCastStart(_)
            | ServerMessage::SkillFire(_)
            | ServerMessage::SkillEffect(_)
            | ServerMessage::SkillFailed(_)
            | ServerMessage::SkillInterrupted(_)
            | ServerMessage::Cooldowns(_)
    )
}

fn no_status_or_cast(message: &ServerMessage) -> bool {
    casting(message) || matches!(message, ServerMessage::StatusUpdate(_))
}

/// A read-only round trip through the zone's mailbox: fails on an `unwanted` message queued
/// before its reply.
async fn zone_barrier(bot: &mut Bot, entity: EntityId, unwanted: impl Fn(&ServerMessage) -> bool) {
    bot.target_hp(entity).unwrap();
    timeout(WATCHDOG, async {
        loop {
            let message = bot.recv_without_social_notices().await.unwrap();
            if matches!(&message, ServerMessage::TargetHp(reply) if reply.id == entity) {
                break;
            }
            assert!(
                !unwanted(&message),
                "unexpected message before zone barrier: {message:?}"
            );
        }
    })
    .await
    .expect("zone barrier did not receive a TargetHp reply");
}

/// A round trip through the session (an unknown GM command): fails on an `unwanted` message
/// queued before its reply. Answers a dead character too.
async fn session_barrier(bot: &mut Bot, unwanted: impl Fn(&ServerMessage) -> bool) {
    bot.gm_command("unit-test-barrier").unwrap();
    timeout(WATCHDOG, async {
        loop {
            let message = bot.recv_without_social_notices().await.unwrap();
            if matches!(message, ServerMessage::GmResult(_)) {
                break;
            }
            assert!(
                !unwanted(&message),
                "unexpected message before session barrier: {message:?}"
            );
        }
    })
    .await
    .expect("session barrier did not receive a GM reply");
}

async fn item_ok(bot: &mut Bot, seq: u16) {
    timeout(WATCHDOG, async {
        loop {
            let message = bot.recv().await.unwrap();
            if let ServerMessage::ItemResult(item) = message {
                assert_eq!((item.seq, item.code), (seq, ItemCode::Ok));
                break;
            }
            assert!(
                !casting(&message),
                "unexpected message before ItemResult {message:?}"
            );
        }
    })
    .await
    .unwrap();
}

async fn next(bot: &mut Bot) -> ServerMessage {
    timeout(WATCHDOG, bot.casting_message()).await.unwrap().unwrap()
}

async fn failed(bot: &mut Bot, code: SkillCode) -> SkillFailed {
    let ServerMessage::SkillFailed(value) = next(bot).await else {
        panic!("expected SkillFailed {code:?}");
    };
    assert_eq!(value.code, code, "{value:?}");
    value
}

async fn start(bot: &mut Bot, skill: u32) -> SkillCastStart {
    let ServerMessage::SkillCastStart(value) = next(bot).await else {
        panic!("expected SkillCastStart for {skill}");
    };
    assert_eq!(value.skill, skill);
    value
}

async fn fire(bot: &mut Bot, skill: u32) -> SkillFire {
    let message = next(bot).await;
    let ServerMessage::SkillFire(value) = message else {
        panic!("expected SkillFire for {skill}, got {message:?}");
    };
    assert_eq!(value.skill, skill);
    value
}

async fn effect(bot: &mut Bot, cast: u32) -> SkillEffect {
    let ServerMessage::SkillEffect(value) = next(bot).await else {
        panic!("expected SkillEffect for {cast}");
    };
    assert_eq!(value.cast, cast);
    value
}

async fn interrupted(bot: &mut Bot, cast: u32, reason: SkillInterruptedReason) {
    let message = next(bot).await;
    assert!(
        matches!(&message, ServerMessage::SkillInterrupted(value) if value.cast == cast && value.reason == reason),
        "expected SkillInterrupted {reason:?} for {cast}, got {message:?}"
    );
}

/// Cast an instant skill that lands at fire; its `SkillEffect`.
async fn land(bot: &mut Bot, skill: u32, target: Option<EntityId>, point: Option<[f32; 3]>) -> SkillEffect {
    bot.skill_cast(request(skill, target, point)).unwrap();
    let shot = fire(bot, skill).await;
    assert_eq!(shot.landing, 0.0);
    effect(bot, shot.cast).await
}

/// The next message that `select` accepts, skipping the rest.
async fn world_message<T>(bot: &mut Bot, mut select: impl FnMut(ServerMessage) -> Option<T>) -> T {
    timeout(WATCHDOG, async {
        loop {
            if let Some(value) = select(bot.recv().await.unwrap()) {
                return value;
            }
        }
    })
    .await
    .unwrap()
}

async fn status_update(bot: &mut Bot) -> StatusUpdate {
    world_message(bot, |message| match message {
        ServerMessage::StatusUpdate(update) => Some(update),
        _ => None,
    })
    .await
}

/// Land a status skill on `target` and return the caster's one new instance.
async fn own_status(bot: &mut Bot, skill: u32, target: EntityId) -> StatusEntry {
    land(bot, skill, Some(target), None).await;
    let update = status_update(bot).await;
    assert!(!update.full);
    assert_eq!(update.set.len(), 1);
    update.set.into_iter().next().unwrap()
}
