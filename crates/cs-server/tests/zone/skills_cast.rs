#![allow(clippy::panic)]

use super::*;
use cs_bot::proto::{
    CooldownKey, EntityId, InventoryReason, ItemCode, ItemUse, Pos, ProjectileHit, SkillCast, SkillCastStart,
    SkillCode, SkillEffect, SkillFailed, SkillFire, SkillHitResult, SkillInterruptedReason,
};
use cs_server::server::{CombatTestCommand as Command, CombatTestReply as Reply};
use cs_storage::{InventorySlot, ItemInstance, ItemPlace};

const ORIGIN: [f32; 3] = [6.0, 0.0, 4.0];
const GROUND: [f32; 3] = [10.0, 0.0, 4.0];
/// 1 m from the caster at ORIGIN: inside the fixture's basic `attack_reach` of 2 m.
const NEAR: [f32; 3] = [7.0, 0.0, 4.0];

#[derive(Default)]
struct ArenaExtras<'a> {
    rules: &'a str,
    settings: &'a str,
    binds: &'a str,
    skip_pending_rewards: bool,
    auto_hand: Option<&'a str>,
    auto_classes: Option<&'a str>,
    target_hp: bool,
    speed_mods: bool,
}

struct Arena {
    server: Server,
    _work: TempDir,
    caster: Bot,
    observer: Bot,
    owner: EntityId,
    peer: EntityId,
    character: CharId,
    npc: EntityId,
    observer_character: CharId,
    passive: EntityId,
    /// The caster's last `SelfStats` before its first `ZoneEntered`.
    entry_stats: cs_bot::proto::SelfStats,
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
                include_str!("skills_wave_b.luau"),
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
        let hand = extras
            .auto_hand
            .map_or(String::new(), |hand| format!(", hand = {hand:?}"));
        let settings = format!(
            "range_target_radius = true\nbackground_max = 2\nmiss_resets_cooldown = true\n             global_cooldown = {}\nauto_attack_gap = 0.5\nauto_attack = [{{weapon_kinds = [77], classes = {classes}, skill = 34{hand}}}]\n",
            if global { 0.5 } else { 0.0 },
            classes = extras.auto_classes.unwrap_or("[1]")
        );
        let skills = format!(
            "{}\n{}\n{}",
            include_str!("skills_cast.toml"),
            include_str!("skills_effects.toml"),
            if wave_b.is_some() {
                include_str!("skills_wave_b.toml")
            } else {
                ""
            }
        );
        let effects_table = format!(
            "{}\n{}\n{}",
            include_str!("skills_cast_effects.toml"),
            include_str!("skills_effects_rows.toml"),
            if wave_b.is_some() {
                include_str!("skills_wave_b_rows.toml")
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
        let level_part = if extras.skip_pending_rewards {
            ", 'level'"
        } else {
            ""
        };
        let combat_part = if extras.target_hp { ", 'combat'" } else { "" };
        let respawn_part = if wave_b.is_some() { ", 'respawn'" } else { "" };
        let manifest = format!(
            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['looks', 'interest', 'skills', 'npc'{respawn_part}{level_part}{combat_part}]"
        );
        let npc_rows = if wave_b.is_some() {
            include_str!("combat_rows.toml").replace(
                "id = 3\n",
                "id = 3\naggression = 'aggressive'\nsearch_range = 12.0\n",
            )
        } else {
            include_str!("combat_rows.toml").to_owned()
        };
        let settings = format!("{settings}\n{}", extras.settings);
        let spawns = format!("{}\n{}", include_str!("combat_spawns.toml"), extras.binds);
        let mut extra_files = BTreeMap::from([
            ("profile/profile.toml", manifest.as_str()),
            ("profile/interest.toml", "region_size = 8.0\nradius = 1"),
            ("profile/npc.toml", "heal_notice_range = 8.0"),
            ("profile/skills.toml", settings.as_str()),
            // SKC-090: a profile with a skills file supplies the class offer in its default language.
            ("strings/en/skills.toml", "'skills.class.offer'='Change class?'"),
            ("profile/rules/cast.luau", rules.as_str()),
            ("profile/rules/regen.luau", NO_REGEN),
            // These fixtures exercise damaging casts and debuffs between peers.
            (
                "tables/hostility.toml",
                "[[row]]
id=1
players='all'",
            ),
            ("tables/skills.toml", skills.as_str()),
            ("tables/statuses.toml", include_str!("skills_statuses.toml")),
            ("tables/stats.toml", include_str!("skills_stats.toml")),
            ("tables/skill_effects.toml", effects_table.as_str()),
            ("tables/items.toml", ITEMS),
            ("tables/npc_templates.toml", include_str!("combat_npcs.toml")),
            ("tables/npc_combat.toml", npc_rows.as_str()),
            ("zones/synthetic.cszsrv", spawns.as_str()),
        ]);
        if extras.target_hp {
            extra_files.insert(
                "profile/combat.toml",
                "target_hp_push = true\ntarget_hp_reply_change = 'zero'",
            );
        }
        let items_with_both_hands = extras
            .auto_hand
            .map(|_| ITEMS.replace("slots = [0]", "slots = [0, 1]"));
        if let Some(items) = &items_with_both_hands {
            extra_files.insert(
                "tables/equipment_slots.toml",
                "[[row]]\nid=0\nkey='right_hand'\nrole='right_hand'\n[[row]]\nid=1\nkey='left_hand'\nrole='left_hand'",
            );
            extra_files.insert("tables/items.toml", items);
        }
        if wave_b.is_some() {
            extra_files.extend([
                ("profile/respawn.toml", "protect_time = 1.0"),
                // The names of the creation tables below (GST-110).
                (
                    "strings/en/nation.toml",
                    "'nation.one' = 'One'\n'nation.two' = 'Two'\n",
                ),
                (
                    "tables/nations.toml",
                    "[[row]]\nid = 1\nname = 'nation.one'\n[[row]]\nid = 2\nname = 'nation.two'",
                ),
                ("tables/forms.toml", include_str!("skills_wave_b_forms.toml")),
            ]);
        }
        if extras.skip_pending_rewards {
            extra_files.extend([
                ("profile/level.toml", "skip_pending_rewards = true"),
                ("tables/levels.toml", "[[row]]\nlevel = 1\nexperience = 50"),
            ]);
        }
        let zone_rows = crate::zone_rows().replace(
            "id = 1",
            "id = 1
hostility = 1",
        );
        let release = build_synthetic_release(ReleaseOverrides {
            zone_rows: Some(zone_rows),
            extra_files,
            ..Default::default()
        });
        let (work, _, mut config, tls) = fixture(&release);
        config.manual_zone_ticks_for_test = true;
        config.worlds[0].simulation_seed = Some(9_684);
        config.limits.rate_combat_burst = 100;
        seed(&config, &["Caster", "Observer"]);
        let db = SqliteStorage::open_default(&config.storage.path).unwrap();
        let character = setup(&db, "Caster", "Caster", 1, ORIGIN);
        let other = setup(&db, "Observer", "Observer", 1, [9.0, 0.0, 4.0]);
        let mut state = db.load_character(character).unwrap().unwrap().state;
        state.inventory = [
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
        .collect::<Vec<_>>()
        .into();
        db.save_character_state(character, &state).unwrap();
        if wave_b.is_some() {
            let mut state = db.load_character(other).unwrap().unwrap().state;
            state.experience = 60;
            state.inventory = vec![slot(9001, 50, 0)].into();
            db.save_character_state(other, &state).unwrap();
        }
        drop(db);

        let server = Server::start(config).await.unwrap();
        let mut caster = world(&server, tls.clone(), "Caster").await;
        let owner = caster.select_character(character.0).await.unwrap().entity;
        let entry = caster.zone_ready(1).await.unwrap();
        let npc = entry.npcs().find(|npc| npc.template == 1).unwrap().id;
        let passive = entry.npcs().find(|npc| npc.template == 2).unwrap().id;
        let mut observer = world(&server, tls, "Observer").await;
        let peer = observer.select_character(other.0).await.unwrap().entity;
        let peer_entry = observer.zone_ready(1).await.unwrap();
        let entry_stats = entry.stats.clone().unwrap();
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
            server,
            _work: work,
            caster,
            observer,
            owner,
            peer,
            character,
            npc,
            observer_character: other,
            passive,
            entry_stats,
        }
    }

    async fn tick(&self, count: u64) {
        advance_ticks(&self.server, count).await;
    }

    async fn command(&self, command: Command) -> Reply {
        timeout(WAIT, self.server.test_combat(WORLD, 1, command))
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

    async fn quiet_cast(&mut self) {
        zone_barrier(&mut self.caster, self.npc, casting).await;
    }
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

async fn item_ok(bot: &mut Bot, seq: u16) {
    timeout(WAIT, async {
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

/// A rule override giving the caster a basic `attack_reach` of `reach` m. WLD-080's reach test applies to
/// automatic casts under `skills.auto_attack_on_fail = stop`, so an automatic (archer-like) skill
/// needs a reach that covers its target.
fn reach_rule(reach: u32) -> String {
    format!(
        "local base_derive = rules.derive_stats\nrules.derive_stats = function(c)\n    local stats = base_derive(c)\n    stats.attack_reach = {reach}\n    return stats\nend\n"
    )
}

async fn next(bot: &mut Bot) -> ServerMessage {
    timeout(WAIT, bot.casting_message()).await.unwrap().unwrap()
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
    assert!(
        matches!(next(bot).await, ServerMessage::SkillInterrupted(value) if value.cast == cast && value.reason == reason)
    );
}

#[tokio::test]
async fn t_sks_03_order_aim_affects_and_dead_item_costs() {
    let mut a = Arena::start(1, false, false).await;
    for (skill, target, point, code) in [
        (99, None, None, SkillCode::Unknown),
        (11, None, None, SkillCode::NotKnown),
        (16, None, None, SkillCode::Zone),
        (12, None, None, SkillCode::Weapon),
        (13, None, None, SkillCode::NoMp),
        (14, None, None, SkillCode::NoHp),
        (15, None, None, SkillCode::NoItem),
        (6, None, None, SkillCode::NoTarget),
        (6, Some(a.passive), None, SkillCode::BadTarget),
        (6, Some(a.peer), None, SkillCode::BadTarget),
        (6, Some(a.owner), None, SkillCode::BadTarget),
        (7, None, Some([-1.0, 0.0, 0.0]), SkillCode::BadTarget),
        (7, None, None, SkillCode::NoTarget),
        (17, Some(a.owner), None, SkillCode::NoTarget),
        (18, Some(a.peer), None, SkillCode::BadTarget),
        (19, Some(a.peer), None, SkillCode::BadTarget),
        (23, None, None, SkillCode::BadTarget),
        (24, Some(a.owner), None, SkillCode::BadTarget),
        (25, Some(a.peer), None, SkillCode::BadTarget),
        (27, Some(a.peer), None, SkillCode::BadTarget),
        (20, None, None, SkillCode::NotAllowed),
    ] {
        a.caster.skill_cast(request(skill, target, point)).unwrap();
        let refusal = failed(&mut a.caster, code).await;
        assert_eq!((refusal.seq, refusal.cast), (Some(skill as u16), None));
        if skill == 20 {
            assert_eq!(refusal.detail.unwrap().text, "skills.test_refused");
        }
    }
    a.command(Command::Protect(a.owner, true)).await;
    a.caster.skill_cast(request(12, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::NotAllowed).await;
    a.command(Command::Protect(a.owner, false)).await;
    assert!(
        a.server
            .set_character_movement_locks_for_test(WORLD, 1, a.character, [true, false, false])
            .await
    );
    a.caster.skill_cast(request(12, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::Stunned).await;
    assert!(
        a.server
            .set_character_movement_locks_for_test(WORLD, 1, a.character, [false, false, true])
            .await
    );
    a.caster.skill_cast(request(99, None, None)).unwrap();
    a.quiet_cast().await;
    assert!(
        a.server
            .set_character_movement_locks_for_test(WORLD, 1, a.character, [false; 3])
            .await
    );

    for (skill, named, resolved) in [
        (3, Some(a.peer), Some(a.peer)),
        (23, Some(a.npc), Some(a.npc)),
        (24, Some(a.peer), Some(a.peer)),
        (25, Some(a.owner), Some(a.owner)),
        (26, None, None),
    ] {
        a.caster.skill_cast(request(skill, named, None)).unwrap();
        let shot = fire(&mut a.caster, skill).await;
        assert_eq!((shot.target, shot.seq), (resolved, Some(skill as u16)));
        effect(&mut a.caster, shot.cast).await;
    }
    a.caster.use_item(use_item(3, 13, Some(GROUND))).unwrap();
    let shot = fire(&mut a.caster, 32).await;
    assert_eq!(
        (shot.item, shot.point, shot.seq),
        (Some(9004), Some(GROUND), None)
    );
    assert_eq!(effect(&mut a.caster, shot.cast).await.entries[0].hp, -2);
    item_ok(&mut a.caster, 3).await;

    a.command(Command::Kill(a.peer)).await;
    a.caster.skill_cast(request(19, Some(a.peer), None)).unwrap();
    let shot = fire(&mut a.caster, 19).await;
    effect(&mut a.caster, shot.cast).await;
    a.command(Command::Kill(a.owner)).await;
    a.caster.skill_cast(request(31, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::Dead).await;
    a.caster.use_item(use_item(2, 12, None)).unwrap();
    let failure = failed(&mut a.caster, SkillCode::NoHp).await;
    assert_eq!(failure.seq, None);
    item_ok(&mut a.caster, 2).await;
    assert!(a.server.has_items_for_test(WORLD, 1, a.character, 9003, 1).await);
    a.caster.use_item(use_item(1, 11, None)).unwrap();
    let shot = fire(&mut a.caster, 21).await;
    assert_eq!(
        (shot.item, shot.target, shot.seq),
        (Some(9002), Some(a.owner), None)
    );
    assert_eq!(effect(&mut a.caster, shot.cast).await.entries[0].hp, 50);
    let hp = world_message(&mut a.caster, |message| match message {
        ServerMessage::Respawn(respawn) => Some(respawn.hp),
        _ => None,
    })
    .await;
    assert_eq!(hp, 50);
    item_ok(&mut a.caster, 1).await;
    assert!(!a.server.has_items_for_test(WORLD, 1, a.character, 9002, 1).await);
    a.server.shutdown().await.unwrap();
}

/// SKS-032 (Q-1434), the server half of T-SKC-05: `party_pick` takes the caster even without a
/// party; a player outside the caster's party is refused and nothing named is `no_target`.
#[tokio::test]
async fn t_skc_05_q_1434_party_pick_takes_the_caster_without_a_party() {
    let mut a = Arena::start(1, false, false).await;
    a.caster.skill_cast(request(39, Some(a.owner), None)).unwrap();
    let shot = fire(&mut a.caster, 39).await;
    assert_eq!((shot.target, shot.seq), (Some(a.owner), Some(39)));
    effect(&mut a.caster, shot.cast).await;
    for (target, code) in [(Some(a.peer), SkillCode::BadTarget), (None, SkillCode::NoTarget)] {
        a.caster.skill_cast(request(39, target, None)).unwrap();
        let refusal = failed(&mut a.caster, code).await;
        assert_eq!((refusal.seq, refusal.cast), (Some(39), None));
    }
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_04_fire_ticks_background_range_and_cooldowns() {
    let mut a = Arena::start(2, true, true).await;
    a.command(Command::MoveNpc(a.npc, [10.1, 0.0, 4.0])).await;
    a.caster.skill_cast(request(1, Some(a.npc), None)).unwrap();
    failed(&mut a.caster, SkillCode::TooFar).await;
    a.command(Command::MoveNpc(a.npc, GROUND)).await;
    a.caster.skill_cast(request(1, Some(a.npc), None)).unwrap();
    let main = start(&mut a.caster, 1).await;
    assert_eq!((main.cast_time, main.seq), (1.0, Some(1)));
    let observer = start(&mut a.observer, 1).await;
    assert_eq!((observer.cast, observer.seq), (main.cast, None));
    a.caster.skill_cast(request(30, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::Busy).await;
    a.caster.skill_cast(request(2, None, None)).unwrap();
    let background = start(&mut a.caster, 2).await;
    a.caster.skill_cast(request(2, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::Busy).await;
    a.tick(4).await;
    a.quiet_cast().await;
    a.tick(1).await;
    assert_eq!(fire(&mut a.caster, 2).await.cast, background.cast);
    effect(&mut a.caster, background.cast).await;
    a.tick(14).await;
    a.quiet_cast().await;
    assert_eq!(a.mp().await, 50);

    a.tick(1).await;
    let mut saw_cost = false;
    let shot = timeout(WAIT, async {
        loop {
            match a.caster.recv().await.unwrap() {
                ServerMessage::InventoryUpdate(value) if value.reason == InventoryReason::Skill => {
                    saw_cost = true
                }
                ServerMessage::SkillFire(value) => break value,
                other => assert!(!casting(&other), "{other:?}"),
            }
        }
    })
    .await
    .unwrap();
    assert!(saw_cost);
    assert_eq!((shot.cast, shot.cooldown, shot.seq), (main.cast, Some(2.0), None));
    let landing = effect(&mut a.caster, shot.cast).await;
    assert_eq!(
        (landing.entries[0].hp, landing.entries[0].result),
        (-9, SkillHitResult::Hit)
    );
    assert_eq!(a.mp().await, 46);
    start(&mut a.observer, 2).await;
    fire(&mut a.observer, 2).await;
    effect(&mut a.observer, background.cast).await;
    assert_eq!(fire(&mut a.observer, 1).await.cooldown, None);
    assert_eq!(effect(&mut a.observer, main.cast).await, landing);
    a.caster.skill_cast(request(31, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::Cooldown).await;
    a.tick(10).await;
    a.caster.skill_cast(request(31, None, None)).unwrap();
    let shot = fire(&mut a.caster, 31).await;
    effect(&mut a.caster, shot.cast).await;
    a.tick(29).await;
    a.caster.skill_cast(request(30, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::Cooldown).await;
    a.tick(1).await;
    a.caster.skill_cast(request(30, None, None)).unwrap();
    let shot = fire(&mut a.caster, 30).await;
    effect(&mut a.caster, shot.cast).await;
    a.server.shutdown().await.unwrap();

    let mut zero = Arena::start(0, true, false).await;
    zero.caster.skill_cast(request(1, Some(zero.npc), None)).unwrap();
    let cast = start(&mut zero.caster, 1).await;
    assert_eq!(cast.cast_time, 60.0);
    zero.tick(1_199).await;
    zero.quiet_cast().await;
    zero.tick(1).await;
    assert_eq!(fire(&mut zero.caster, 1).await.cast, cast.cast);
    zero.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_04_miss_resets_only_the_owning_timer() {
    let mut a = Arena::start(1, false, false).await;
    a.caster.skill_cast(request(28, Some(a.npc), None)).unwrap();
    let shot = fire(&mut a.caster, 28).await;
    assert_eq!(
        effect(&mut a.caster, shot.cast).await.entries[0].result,
        SkillHitResult::Miss
    );
    assert!(
        matches!(next(&mut a.caster).await, ServerMessage::Cooldowns(value)
        if !value.full && value.entries[0].key == CooldownKey::Skill && value.entries[0].id == 28
            && value.entries[0].remaining == 0.0)
    );

    a.caster.skill_cast(request(4, Some(a.npc), None)).unwrap();
    let old = fire(&mut a.caster, 4).await;
    a.tick(10).await;
    a.caster.skill_cast(request(5, None, None)).unwrap();
    let newer = fire(&mut a.caster, 5).await;
    effect(&mut a.caster, newer.cast).await;
    a.tick(30).await;
    assert_eq!(
        effect(&mut a.caster, old.cast).await.entries[0].result,
        SkillHitResult::Miss
    );
    a.caster.skill_cast(request(4, Some(a.npc), None)).unwrap();
    failed(&mut a.caster, SkillCode::Cooldown).await;

    a.command(Command::Strike {
        attacker: a.npc,
        target: a.owner,
    })
    .await;
    for (skill, point) in [(3, None), (29, Some([30.0, 0.0, 4.0]))] {
        a.caster.skill_cast(request(skill, None, point)).unwrap();
        let shot = fire(&mut a.caster, skill).await;
        let result = effect(&mut a.caster, shot.cast).await;
        if skill == 3 {
            assert_eq!(result.entries[0].hp, 10);
        } else {
            assert!(result.entries.is_empty());
        }
        a.caster.skill_cast(request(skill, None, point)).unwrap();
        failed(&mut a.caster, SkillCode::Cooldown).await;
    }
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_05_interruptions_and_fire_recheck() {
    let mut a = Arena::start(1, false, false).await;
    a.caster.skill_cast(request(9, Some(a.npc), None)).unwrap();
    let moved = start(&mut a.caster, 9).await;
    a.caster
        .move_input(input(ORIGIN, 1, MoveMode::Run, None))
        .unwrap();
    zone_barrier(&mut a.caster, a.npc, casting).await;
    a.tick(1).await;
    interrupted(&mut a.caster, moved.cast, SkillInterruptedReason::Moved).await;

    a.caster.skill_cast(request(9, Some(a.npc), None)).unwrap();
    let hit = start(&mut a.caster, 9).await;
    a.command(Command::Strike {
        attacker: a.npc,
        target: a.owner,
    })
    .await;
    interrupted(&mut a.caster, hit.cast, SkillInterruptedReason::Hit).await;

    a.caster.skill_cast(request(9, Some(a.npc), None)).unwrap();
    let stunned = start(&mut a.caster, 9).await;
    assert!(
        a.server
            .set_character_movement_locks_for_test(WORLD, 1, a.character, [true, false, false])
            .await
    );
    interrupted(&mut a.caster, stunned.cast, SkillInterruptedReason::Stunned).await;
    assert!(
        a.server
            .set_character_movement_locks_for_test(WORLD, 1, a.character, [false; 3])
            .await
    );

    a.caster.skill_cast(request(9, Some(a.npc), None)).unwrap();
    let cancelled = start(&mut a.caster, 9).await;
    a.caster.skill_cancel().unwrap();
    interrupted(&mut a.caster, cancelled.cast, SkillInterruptedReason::Cancelled).await;
    assert_eq!(a.mp().await, 50);

    a.caster.skill_cast(request(10, Some(a.npc), None)).unwrap();
    let retained = start(&mut a.caster, 10).await;
    a.command(Command::Strike {
        attacker: a.npc,
        target: a.owner,
    })
    .await;
    a.quiet_cast().await;
    a.command(Command::MoveNpc(a.npc, [14.0, 0.0, 4.0])).await;
    a.tick(40).await;
    assert_eq!(
        failed(&mut a.caster, SkillCode::TooFar).await.cast,
        Some(retained.cast)
    );
    interrupted(&mut a.caster, retained.cast, SkillInterruptedReason::Failed).await;
    for (cast, reason) in [
        (moved, SkillInterruptedReason::Moved),
        (hit, SkillInterruptedReason::Hit),
        (stunned, SkillInterruptedReason::Stunned),
        (cancelled, SkillInterruptedReason::Cancelled),
        (retained, SkillInterruptedReason::Failed),
    ] {
        assert_eq!(start(&mut a.observer, cast.skill).await.cast, cast.cast);
        interrupted(&mut a.observer, cast.cast, reason).await;
    }
    assert_eq!(a.mp().await, 50);

    a.caster.skill_cast(request(9, Some(a.npc), None)).unwrap();
    let lost = start(&mut a.caster, 9).await;
    a.command(Command::Kill(a.npc)).await;
    interrupted(&mut a.caster, lost.cast, SkillInterruptedReason::TargetLost).await;
    assert_eq!(a.mp().await, 50);
    a.caster.skill_cast(request(9, Some(a.passive), None)).unwrap();
    failed(&mut a.caster, SkillCode::BadTarget).await;
    a.caster.skill_cast(request(33, None, None)).unwrap();
    let dying = start(&mut a.caster, 33).await;
    a.command(Command::Kill(a.owner)).await;
    interrupted(&mut a.caster, dying.cast, SkillInterruptedReason::Died).await;
    a.server.shutdown().await.unwrap();
}

fn report(bot: &Bot, cast: u32, target: Option<EntityId>, point: [f32; 3]) {
    bot.projectile_hit(ProjectileHit {
        cast,
        target,
        point,
        projectile: 0,
    })
    .unwrap();
}

#[tokio::test]
async fn t_sks_06_timer_and_report_ownership_window_obstacles_and_death() {
    let mut a = Arena::start(1, false, false).await;
    a.caster
        .skill_cast(SkillCast {
            power: Some(50),
            ..request(6, Some(a.npc), None)
        })
        .unwrap();
    let first = fire(&mut a.caster, 6).await;
    assert_eq!(first.landing, 0.5);
    report(&a.caster, first.cast, Some(a.npc), GROUND);
    a.quiet_cast().await;
    a.tick(4).await;

    // A non-owner cannot land or block a flight, even in the valid window.
    assert_eq!(fire(&mut a.observer, 6).await.cast, first.cast);
    report(&a.observer, first.cast, None, GROUND);
    zone_barrier(&mut a.observer, a.npc, casting).await;
    report(&a.caster, first.cast, Some(a.npc), GROUND);
    assert_eq!(effect(&mut a.caster, first.cast).await.entries[0].hp, -5);
    effect(&mut a.observer, first.cast).await;

    a.caster.skill_cast(request(6, Some(a.npc), None)).unwrap();
    let homing = fire(&mut a.caster, 6).await;
    a.command(Command::MoveNpc(a.npc, [22.0, 0.0, 4.0])).await;
    a.tick(19).await;
    zone_barrier(&mut a.caster, a.owner, casting).await;
    a.tick(1).await;
    assert!(effect(&mut a.caster, homing.cast).await.entries.is_empty());
    assert_eq!(fire(&mut a.observer, 6).await.cast, homing.cast);
    assert_eq!(
        effect(&mut a.observer, homing.cast).await.entries[0].target,
        a.npc
    );
    a.command(Command::MoveNpc(a.npc, GROUND)).await;

    a.caster.skill_cast(request(6, Some(a.npc), None)).unwrap();
    let blocked = fire(&mut a.caster, 6).await;
    report(&a.caster, blocked.cast, None, [8.0, 0.0, 4.0]);
    let result = effect(&mut a.caster, blocked.cast).await;
    assert!(result.blocked && result.entries.is_empty());

    a.caster
        .skill_cast(request(7, Some(a.passive), Some(GROUND)))
        .unwrap();
    let ground = fire(&mut a.caster, 7).await;
    assert_eq!(ground.target, None);
    report(&a.caster, ground.cast, None, GROUND);
    a.quiet_cast().await;
    a.tick(19).await;
    report(&a.caster, ground.cast, None, [12.0, 0.0, 4.0]);
    let result = effect(&mut a.caster, ground.cast).await;
    assert!(!result.blocked && result.entries.iter().any(|entry| entry.target == a.npc));

    a.caster.skill_cast(request(7, None, Some(GROUND))).unwrap();
    let off_ground = fire(&mut a.caster, 7).await;
    report(&a.caster, off_ground.cast, None, [12.1, 0.0, 4.0]);
    assert!(effect(&mut a.caster, off_ground.cast).await.blocked);

    a.caster.skill_cast(request(8, None, Some(GROUND))).unwrap();
    let capped = fire(&mut a.caster, 8).await;
    assert_eq!(capped.landing, 60.0);
    a.tick(1_194).await;
    a.quiet_cast().await;
    a.command(Command::Kill(a.owner)).await;
    report(&a.caster, capped.cast, None, GROUND);
    session_barrier(&mut a.caster, casting).await;
    a.tick(5).await;
    session_barrier(&mut a.caster, casting).await;
    a.tick(1).await;
    let landing = effect(&mut a.caster, capped.cast).await;
    assert_eq!(landing.caster, Some(a.owner));
    assert!(!landing.blocked && landing.entries.iter().any(|entry| entry.target == a.npc));
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_12_cancel_with_no_instance_and_cancel_while_dead() {
    let mut a = Arena::start(1, false, false).await;
    a.caster.skill_cancel().unwrap();
    a.caster.status_cancel(777).unwrap();
    a.quiet_cast().await;

    a.command(Command::Kill(a.owner)).await;
    a.caster.status_cancel(777).unwrap();
    a.caster.skill_cast(request(33, None, None)).unwrap();
    let active = start(&mut a.caster, 33).await;
    a.caster.skill_cancel().unwrap();
    interrupted(&mut a.caster, active.cast, SkillInterruptedReason::Cancelled).await;
    a.tick(40).await;
    session_barrier(&mut a.caster, casting).await;
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn sks_039_automatic_skills_pause_during_main_casts_and_stop_on_failure() {
    // A basic reach beyond the far point, so there the automatic cast itself fails `too_far`.
    let mut a = Arena::with_rules(1, false, false, false, &reach_rule(20), "").await;
    a.caster
        .move_item(cs_bot::proto::ItemMove {
            seq: 80,
            from: Pos { area: 1, index: 4 },
            to: Pos { area: 0, index: 0 },
            serial: 14,
            count: 0,
        })
        .unwrap();
    item_ok(&mut a.caster, 80).await;

    a.caster.skill_cast(request(10, Some(a.npc), None)).unwrap();
    let main = start(&mut a.caster, 10).await;
    a.caster.attack_start(a.npc).unwrap();
    zone_barrier(&mut a.caster, a.npc, casting).await;
    a.tick(39).await;
    a.quiet_cast().await;
    a.tick(1).await;
    assert_eq!(fire(&mut a.caster, 10).await.cast, main.cast);
    effect(&mut a.caster, main.cast).await;
    let automatic = fire(&mut a.caster, 34).await;
    assert_eq!((automatic.target, automatic.seq), (Some(a.npc), None));
    effect(&mut a.caster, automatic.cast).await;
    a.tick(9).await;
    a.quiet_cast().await;
    a.command(Command::MoveNpc(a.npc, [15.0, 0.0, 4.0])).await;
    a.tick(1).await;
    assert_eq!(failed(&mut a.caster, SkillCode::TooFar).await.seq, None);
    a.command(Command::MoveNpc(a.npc, GROUND)).await;
    a.tick(20).await;
    a.quiet_cast().await;
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_04_main_cast_fires_at_the_rule_strike_tick() {
    let mut a = Arena::with_rules(
        1,
        false,
        false,
        false,
        r#"
rules.skill_timing = function(caster, skill)
    local fraction = if skill.id == 33 then 0 else 0.5
    return {cast_time = 0.55, cooldown = 0, fire_at = fraction}
end
"#,
        "",
    )
    .await;
    a.caster.skill_cast(request(10, Some(a.npc), None)).unwrap();
    let main = start(&mut a.caster, 10).await;
    assert_eq!(main.cast_time, 0.55);
    a.caster.skill_cast(request(2, None, None)).unwrap();
    let background = start(&mut a.caster, 2).await;
    assert_eq!(background.cast_time, main.cast_time);
    a.tick(5).await;
    a.quiet_cast().await;
    a.tick(1).await;
    assert_eq!(fire(&mut a.caster, 10).await.cast, main.cast);
    effect(&mut a.caster, main.cast).await;
    a.tick(4).await;
    a.quiet_cast().await;
    a.tick(1).await;
    assert_eq!(fire(&mut a.caster, 2).await.cast, background.cast);
    effect(&mut a.caster, background.cast).await;
    a.caster.skill_cast(request(33, None, None)).unwrap();
    let at_start = start(&mut a.caster, 33).await;
    a.quiet_cast().await;
    a.tick(1).await;
    assert_eq!(fire(&mut a.caster, 33).await.cast, at_start.cast);
    a.server.shutdown().await.unwrap();
}

fn own_strike(owner: EntityId) -> impl Fn(&ServerMessage) -> bool {
    move |message| matches!(message, ServerMessage::AttackResult(hit) if hit.attacker == owner)
}

async fn strike(a: &mut Arena) {
    let owner = a.owner;
    world_message(&mut a.caster, |message| match message {
        ServerMessage::AttackResult(hit) if hit.attacker == owner => Some(()),
        _ => None,
    })
    .await;
}

/// T-SKS-04 (SKS-034, WLD-080, Q-1261): with `skills.busy_through_action` and a rule `action_time`
/// of 1 s, basic strikes resume 1 s after an instant main cast's fire (at once, the interval having
/// passed); without the key they do not pause.
#[tokio::test]
async fn t_sks_04_q_1261_basic_strikes_pause_through_the_rule_action_time() {
    for busy in [true, false] {
        let settings = format!("busy_through_action = {busy}");
        let mut a = Arena::with_rules(
            1,
            false,
            false,
            false,
            r#"
rules.skill_timing = function(caster, skill)
    return {cast_time = skill.cast_time, cooldown = skill.cooldown,
            action_time = if skill.id == 31 then 1 else 0}
end
"#,
            &settings,
        )
        .await;
        a.command(Command::MoveNpc(a.npc, [7.0, 0.0, 4.0])).await;
        // The first strike falls while the `AttackStart` is handled (WLD-080, Q-2553).
        a.caster.attack_start(a.npc).unwrap();
        strike(&mut a).await;
        a.caster.skill_cast(request(31, None, None)).unwrap();
        let shot = fire(&mut a.caster, 31).await;
        effect(&mut a.caster, shot.cast).await;
        // The interval is 0.25 s (5 ticks); the action lasts 1 s (20 ticks) from the fire.
        let resume = if busy { 20 } else { 5 };
        a.tick(resume - 1).await;
        zone_barrier(&mut a.caster, a.npc, own_strike(a.owner)).await;
        a.tick(1).await;
        strike(&mut a).await;
        // Afterwards the interval alone paces the swings again.
        a.tick(4).await;
        zone_barrier(&mut a.caster, a.npc, own_strike(a.owner)).await;
        a.tick(1).await;
        strike(&mut a).await;
        a.server.shutdown().await.unwrap();
    }
}

/// How the client ends its cast action in [`t_sks_04_q_2289_a_new_mode_or_an_attack_command_ends_the_strike_pause`].
#[derive(Clone, Copy, Debug, PartialEq)]
enum ActionEnd {
    NewMode,
    SameMode,
    AttackStart,
    AttackStopThenStart,
}

/// T-SKS-04 (SKS-034, Q-2289): with `skills.busy_through_action` and a rule `action_time` of 1 s, a
/// `MoveInput` that changes the mode 0.2 s after an instant main cast's fire ends the strike pause
/// at once, and so do an `AttackStart` and an `AttackStop` followed by one; a `MoveInput` that repeats
/// the mode does not. The strike interval (0.25 s) still paces the next swing.
#[tokio::test]
async fn t_sks_04_q_2289_a_new_mode_or_an_attack_command_ends_the_strike_pause() {
    for end in [
        ActionEnd::NewMode,
        ActionEnd::SameMode,
        ActionEnd::AttackStart,
        ActionEnd::AttackStopThenStart,
    ] {
        let mut a = Arena::with_rules(
            1,
            false,
            false,
            false,
            r#"
rules.skill_timing = function(caster, skill)
    return {cast_time = skill.cast_time, cooldown = skill.cooldown,
            action_time = if skill.id == 31 then 1 else 0}
end
"#,
            "busy_through_action = true",
        )
        .await;
        a.command(Command::MoveNpc(a.npc, [7.0, 0.0, 4.0])).await;
        // The first strike falls while the `AttackStart` is handled (WLD-080, Q-2553).
        a.caster.attack_start(a.npc).unwrap();
        strike(&mut a).await;
        a.caster.skill_cast(request(31, None, None)).unwrap();
        let shot = fire(&mut a.caster, 31).await;
        effect(&mut a.caster, shot.cast).await;
        a.tick(4).await;
        zone_barrier(&mut a.caster, a.npc, own_strike(a.owner)).await;
        // The caster has not moved since it was placed: its last mode is `stop`.
        match end {
            ActionEnd::NewMode => a
                .caster
                .move_input(input(ORIGIN, 1, MoveMode::Walk, None))
                .unwrap(),
            ActionEnd::SameMode => a
                .caster
                .move_input(input(ORIGIN, 1, MoveMode::Stop, None))
                .unwrap(),
            ActionEnd::AttackStart => a.caster.attack_start(a.npc).unwrap(),
            ActionEnd::AttackStopThenStart => {
                a.caster.attack_stop().unwrap();
                a.caster.attack_start(a.npc).unwrap();
            }
        }
        zone_barrier(&mut a.caster, a.npc, own_strike(a.owner)).await;
        // The interval falls due 5 ticks after the last swing, which came on the fire's tick.
        a.tick(1).await;
        if end == ActionEnd::SameMode {
            zone_barrier(&mut a.caster, a.npc, own_strike(a.owner)).await;
            a.tick(14).await;
            zone_barrier(&mut a.caster, a.npc, own_strike(a.owner)).await;
            a.tick(1).await;
        }
        strike(&mut a).await;
        a.server.shutdown().await.unwrap();
    }
}

/// T-SKS-04 (SKS-031 step 5, Q-1262): a background skill sent while a `locks_background` skill is
/// waiting, and again during its cooldown, is refused `cooldown`; a main skill is not; the lock ends
/// with the cooldown, and a background skill without the flag locks nothing.
#[tokio::test]
async fn t_sks_04_q_1262_locks_background_refuses_background_skills() {
    let mut a = Arena::start(1, false, false).await;
    a.caster.skill_cast(request(38, None, None)).unwrap();
    let potion = start(&mut a.caster, 38).await;
    a.caster.skill_cast(request(2, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::Cooldown).await;
    a.caster.skill_cast(request(31, None, None)).unwrap();
    let main = fire(&mut a.caster, 31).await;
    effect(&mut a.caster, main.cast).await;
    a.tick(10).await;
    assert_eq!(fire(&mut a.caster, 38).await.cast, potion.cast);
    effect(&mut a.caster, potion.cast).await;
    a.caster.skill_cast(request(2, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::Cooldown).await;
    a.caster.skill_cast(request(31, None, None)).unwrap();
    let main = fire(&mut a.caster, 31).await;
    effect(&mut a.caster, main.cast).await;
    a.tick(19).await;
    a.caster.skill_cast(request(35, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::Cooldown).await;
    a.tick(1).await;
    a.caster.skill_cast(request(2, None, None)).unwrap();
    let background = start(&mut a.caster, 2).await;
    a.tick(10).await;
    assert_eq!(fire(&mut a.caster, 2).await.cast, background.cast);
    effect(&mut a.caster, background.cast).await;
    // Skill 2's own cooldown (1 s) runs, but it has no `locks_background`.
    a.caster.skill_cast(request(35, None, None)).unwrap();
    start(&mut a.caster, 35).await;
    a.server.shutdown().await.unwrap();
}

/// SKS-039, WLD-080 (Q-1293): with `skills.auto_attack_on_fail = continue` an automatic cast at a
/// target out of range fails `too_far` once per interval and auto-attack stays on; with `stop` the
/// first failure ends auto-attack.
#[tokio::test]
async fn sks_039_q_1293_auto_attack_on_fail_continue_retries_each_interval() {
    for continues in [true, false] {
        let settings = format!(
            "auto_attack_on_fail = '{}'",
            if continues { "continue" } else { "stop" }
        );
        let mut a = Arena::with_rules(1, false, false, false, "", &settings).await;
        a.caster
            .move_item(cs_bot::proto::ItemMove {
                seq: 80,
                from: Pos { area: 1, index: 4 },
                to: Pos { area: 0, index: 0 },
                serial: 14,
                count: 0,
            })
            .unwrap();
        item_ok(&mut a.caster, 80).await;
        a.command(Command::MoveNpc(a.npc, [15.0, 0.0, 4.0])).await;
        a.caster.attack_start(a.npc).unwrap();
        if !continues {
            // WLD-080: under `stop` the reach test applies to automatic casts, so out of reach
            // nothing is cast and auto-attack stays on.
            zone_barrier(&mut a.caster, a.npc, casting).await;
            a.tick(1).await;
            for _ in 0..3 {
                a.tick(10).await;
                a.quiet_cast().await;
            }
        } else {
            // SKS-039 (Q-2435): the first attempt is made while the `AttackStart` is handled.
            let refused = failed(&mut a.caster, SkillCode::TooFar).await;
            assert_eq!((refused.skill, refused.seq), (34, None));
        }
        if continues {
            // The automatic interval is (0 + 0.5) s ÷ 1 = 10 ticks.
            for _ in 0..3 {
                a.tick(9).await;
                a.quiet_cast().await;
                a.tick(1).await;
                assert_eq!(failed(&mut a.caster, SkillCode::TooFar).await.skill, 34);
            }
        }
        // Back in reach, auto-attack (still on in both modes) casts again: under `continue` at the
        // next interval; under `stop` (WLD-080's basic reach of 2 m, NEAR) on the next tick, since no
        // swing was made while the target was out of reach.
        if continues {
            a.command(Command::MoveNpc(a.npc, GROUND)).await;
            a.tick(9).await;
            a.quiet_cast().await;
        } else {
            a.command(Command::MoveNpc(a.npc, NEAR)).await;
        }
        a.tick(1).await;
        assert_eq!(fire(&mut a.caster, 34).await.target, Some(a.npc));
        a.server.shutdown().await.unwrap();
    }
}

/// SKS-039: an `auto_attack` row matches only a listed class, so `classes = []` matches nobody: the
/// same swing that casts the row's skill with `classes = [1]` casts nothing with `[]`.
#[tokio::test]
async fn sks_039_auto_attack_row_with_no_classes_matches_nobody() {
    for (classes, casts) in [("[]", false), ("[1]", true)] {
        let mut a = Arena::configured(
            1,
            false,
            false,
            false,
            None,
            ArenaExtras {
                auto_classes: Some(classes),
                ..ArenaExtras::default()
            },
        )
        .await;
        a.caster
            .move_item(cs_bot::proto::ItemMove {
                seq: 80,
                from: Pos { area: 1, index: 4 },
                to: Pos { area: 0, index: 0 },
                serial: 14,
                count: 0,
            })
            .unwrap();
        item_ok(&mut a.caster, 80).await;
        a.command(Command::MoveNpc(a.npc, NEAR)).await;
        a.caster.attack_start(a.npc).unwrap();
        if casts {
            // SKS-039 (Q-2435): the first automatic cast starts while the `AttackStart` is handled.
            assert_eq!(fire(&mut a.caster, 34).await.target, Some(a.npc));
        } else {
            zone_barrier(&mut a.caster, a.npc, casting).await;
            a.tick(1).await;
            for _ in 0..3 {
                a.tick(10).await;
                a.quiet_cast().await;
            }
        }
        a.server.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn t_sks_039_automatic_skill_uses_only_its_configured_hand() {
    for (hand, slot) in [("left", 1), ("right", 0)] {
        let mut a = Arena::configured(
            1,
            false,
            false,
            false,
            None,
            ArenaExtras {
                auto_hand: Some(hand),
                ..ArenaExtras::default()
            },
        )
        .await;
        a.command(Command::MoveNpc(a.npc, [7.0, 0.0, 4.0])).await;
        let wrong = Pos {
            area: 0,
            index: 1 - slot,
        };
        a.caster
            .move_item(cs_bot::proto::ItemMove {
                seq: 80,
                from: Pos { area: 1, index: 4 },
                to: wrong.clone(),
                serial: 14,
                count: 0,
            })
            .unwrap();
        item_ok(&mut a.caster, 80).await;
        // The first strike falls while the `AttackStart` is handled (WLD-080, Q-2553).
        a.caster.attack_start(a.npc).unwrap();
        let basic = world_message(&mut a.caster, |message| match message {
            ServerMessage::AttackResult(hit) => Some(Some(hit)),
            message if casting(&message) => Some(None),
            _ => None,
        })
        .await
        .unwrap();
        assert_eq!(basic.attacker, a.owner);
        a.caster
            .move_item(cs_bot::proto::ItemMove {
                seq: 81,
                from: wrong,
                to: Pos { area: 0, index: slot },
                serial: 14,
                count: 0,
            })
            .unwrap();
        item_ok(&mut a.caster, 81).await;
        a.tick(10).await;
        assert_eq!(fire(&mut a.caster, 34).await.target, Some(a.npc));
        a.server.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn t_sks_054_hp_pushes_follow_skill_effects_including_periodic_ticks() {
    let mut a = Arena::configured(
        1,
        false,
        false,
        false,
        None,
        ArenaExtras {
            target_hp: true,
            ..ArenaExtras::default()
        },
    )
    .await;
    let target = Some(a.peer);
    let damage = land(&mut a.caster, 126, target, None).await;
    assert_eq!(damage.entries[0].hp, -14);
    let sample = |message| match message {
        ServerMessage::TargetHp(sample) => Some(sample),
        _ => None,
    };
    let hp = world_message(&mut a.caster, sample).await;
    assert_eq!((hp.id, hp.hp, hp.change), (a.peer, 86, -14));
    let heal = land(&mut a.caster, 143, target, None).await;
    assert_eq!(heal.entries[0].hp, 0);
    zone_barrier(
        &mut a.caster,
        a.owner,
        |message| matches!(message, ServerMessage::TargetHp(hp) if hp.id == a.peer),
    )
    .await;
    a.tick(40).await;
    assert_eq!(effect(&mut a.caster, heal.cast).await.entries[0].hp, 12);
    let hp = world_message(&mut a.caster, sample).await;
    assert_eq!((hp.id, hp.hp, hp.change), (a.peer, 98, 12));
    session_barrier(&mut a.observer, |message| {
        matches!(message, ServerMessage::TargetHp(_))
    })
    .await;
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn q_1214_melee_skill_miss_reports_its_target_and_grade_in_skill_effect() {
    let mut a = Arena::start(1, false, false).await;
    let miss = land(&mut a.caster, 131, Some(a.npc), None).await;
    let [entry] = miss.entries.as_slice() else {
        unreachable!()
    };
    assert_eq!(
        (entry.target, entry.result, entry.hp),
        (a.npc, SkillHitResult::Miss, 0)
    );
    assert_eq!(fire(&mut a.observer, 131).await.cast, miss.cast);
    let seen = effect(&mut a.observer, miss.cast).await;
    assert_eq!(seen.entries, miss.entries);
    session_barrier(&mut a.caster, |message| {
        matches!(message, ServerMessage::AttackResult(_))
    })
    .await;
    session_barrier(&mut a.observer, |message| {
        matches!(message, ServerMessage::AttackResult(_))
    })
    .await;
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn q_1130_damage_rule_can_read_a_percent_from_the_held_status() {
    let mut a = Arena::with_rules(
        1,
        false,
        false,
        false,
        r#"
rules.status_values = function(caster, target, skill, effect)
    return {duration = effect.duration, mods = {{value = "test_power", add = 0, percent = 180}}}
end
rules.damage = function(attacker)
    local power = 100
    for _, status in ipairs(attacker.statuses or {}) do
        if status.status == "replace" then
            for _, mod in ipairs(status.mods) do
                if mod.value == "test_power" then power = mod.percent end
            end
        end
    end
    return {hp = power / 10, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0}
end
"#,
        "",
    )
    .await;
    for amount in [10, 18] {
        if amount == 18 {
            own_status(&mut a.caster, 101, a.owner).await;
        }
        a.command(Command::Strike {
            attacker: a.owner,
            target: a.npc,
        })
        .await;
        let hit = world_message(&mut a.caster, |message| match message {
            ServerMessage::AttackResult(hit) => Some(hit),
            _ => None,
        })
        .await;
        assert_eq!(hit.damage, amount);
    }
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_057_speed_overrides_drive_self_stats_and_movement_bounds() {
    let mut a = Arena::configured(
        1,
        false,
        false,
        false,
        None,
        ArenaExtras {
            speed_mods: true,
            ..ArenaExtras::default()
        },
    )
    .await;
    let stats = |movement, attack| {
        move |message| match message {
            ServerMessage::SelfStats(stats) => {
                let value = |id| {
                    stats
                        .stats
                        .iter()
                        .find(|stat| stat.id == id)
                        .map(|stat| stat.value)
                };
                assert_eq!((value(19), value(20)), (Some(movement), Some(attack)));
                Some(())
            }
            _ => None,
        }
    };
    own_status(&mut a.caster, 101, a.owner).await;
    world_message(&mut a.caster, stats(200, 100)).await;
    let first_slow = own_status(&mut a.caster, 102, a.owner).await;
    world_message(&mut a.caster, stats(50, 100)).await;
    let newer_slow = own_status(&mut a.caster, 103, a.owner).await;
    world_message(&mut a.caster, stats(25, 100)).await;
    own_status(&mut a.caster, 104, a.owner).await;
    world_message(&mut a.caster, stats(25, 150)).await;
    a.caster.status_cancel(newer_slow.instance).unwrap();
    status_update(&mut a.caster).await;
    world_message(&mut a.caster, stats(50, 150)).await;

    a.tick(2).await;
    a.caster
        .move_input(input([7.0, 0.0, 4.0], 1, MoveMode::Run, None))
        .unwrap();
    zone_barrier(&mut a.caster, a.owner, |_| false).await;
    a.tick(1).await;
    let correction = world_message(&mut a.caster, |message| match message {
        ServerMessage::MoveCorrection(correction) => Some(correction),
        _ => None,
    })
    .await;
    assert_eq!(correction.position, ORIGIN);
    a.caster.status_cancel(first_slow.instance).unwrap();
    status_update(&mut a.caster).await;
    world_message(&mut a.caster, stats(200, 150)).await;
    a.caster
        .move_input(input([7.0, 0.0, 4.0], 2, MoveMode::Run, None))
        .unwrap();
    let correction = |message: &ServerMessage| matches!(message, ServerMessage::MoveCorrection(_));
    zone_barrier(&mut a.caster, a.owner, correction).await;
    a.tick(1).await;
    zone_barrier(&mut a.caster, a.owner, correction).await;
    a.server.shutdown().await.unwrap();
}

/// specs/32 "Stats", SKS-057, Q-1539: the entry `SelfStats` carries the final attack interval
/// (derive_stats' 0.25 s here); later `SelfStats` carry it only after it changed, once.
#[tokio::test]
async fn q_1539_self_stats_attack_interval_on_entry_and_after_each_change() {
    let mut a = Arena::configured(
        1,
        false,
        false,
        false,
        None,
        ArenaExtras {
            speed_mods: true,
            ..ArenaExtras::default()
        },
    )
    .await;
    let owner = a.owner;
    let base = 0.25_f64;
    assert_eq!(a.entry_stats.attack_interval, Some(base as f32));
    let next_interval = |bot: &'static str| {
        move |message| match message {
            ServerMessage::SelfStats(stats) => Some((bot, stats.attack_interval)),
            _ => None,
        }
    };
    // A move-speed status changes SelfStats but not the interval: absent.
    let fast = own_status(&mut a.caster, 101, owner).await;
    assert_eq!(
        world_message(&mut a.caster, next_interval("move")).await,
        ("move", None)
    );
    // SKS-057: the attack-speed product (150 %) divides the interval; sent once.
    let haste = own_status(&mut a.caster, 104, owner).await;
    assert_eq!(
        world_message(&mut a.caster, next_interval("haste")).await,
        ("haste", Some((base / 1.5) as f32))
    );
    a.caster.status_cancel(fast.instance).unwrap();
    status_update(&mut a.caster).await;
    assert_eq!(
        world_message(&mut a.caster, next_interval("slow")).await,
        ("slow", None)
    );
    a.caster.status_cancel(haste.instance).unwrap();
    status_update(&mut a.caster).await;
    assert_eq!(
        world_message(&mut a.caster, next_interval("unhaste")).await,
        ("unhaste", Some(base as f32))
    );

    // A zone change keeps the session's last interval: unchanged, the arrival SelfStats omits it.
    a.tick(10).await;
    a.caster
        .move_input(input([8.5, 0.0, 4.0], 1, MoveMode::Run, None))
        .unwrap();
    a.quiet_cast().await;
    a.tick(1).await;
    world_message(&mut a.caster, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change),
        _ => None,
    })
    .await;
    let arrival = a.caster.zone_ready(2).await.unwrap();
    assert_eq!(arrival.stats.unwrap().attack_interval, None);

    // A new EnterWorld sends it again.
    a.caster
        .send(ClientMessage::ReturnToCharacterSelect(
            cs_bot::proto::ReturnToCharacterSelect {},
        ))
        .unwrap();
    world_message(&mut a.caster, |message| match message {
        ServerMessage::CharacterList(list) => Some(list),
        _ => None,
    })
    .await;
    let owner = a.caster.select_character(a.character.0).await.unwrap().entity;
    let entry = a.caster.zone_ready(2).await.unwrap();
    assert_eq!(entry.stats.unwrap().attack_interval, Some(base as f32));

    // The interval modifier and the attack-speed divisor together: 0.25 × 0.8 ÷ 0.5.
    own_status(&mut a.caster, 136, owner).await;
    assert_eq!(
        world_message(&mut a.caster, next_interval("mods")).await,
        ("mods", Some((base * 0.8 / 0.5) as f32))
    );
    a.server.shutdown().await.unwrap();
}

async fn land(bot: &mut Bot, skill: u32, target: Option<EntityId>, point: Option<[f32; 3]>) -> SkillEffect {
    bot.skill_cast(request(skill, target, point)).unwrap();
    let shot = fire(bot, skill).await;
    assert_eq!(shot.landing, 0.0);
    effect(bot, shot.cast).await
}

async fn world_message<T>(bot: &mut Bot, select: impl Fn(ServerMessage) -> Option<T>) -> T {
    timeout(WAIT, async {
        loop {
            if let Some(value) = select(bot.recv().await.unwrap()) {
                return value;
            }
        }
    })
    .await
    .unwrap()
}

async fn status_update(bot: &mut Bot) -> cs_bot::proto::StatusUpdate {
    world_message(bot, |message| match message {
        ServerMessage::StatusUpdate(update) => Some(update),
        _ => None,
    })
    .await
}

async fn own_status(bot: &mut Bot, skill: u32, target: EntityId) -> cs_bot::proto::StatusEntry {
    land(bot, skill, Some(target), None).await;
    let update = status_update(bot).await;
    assert!(!update.full);
    assert_eq!(update.set.len(), 1);
    update.set.into_iter().next().unwrap()
}

fn no_status_or_cast(message: &ServerMessage) -> bool {
    casting(message) || matches!(message, ServerMessage::StatusUpdate(_))
}

#[tokio::test]
async fn t_sks_07_area_centres_radius_ties_order_caps_and_immunity() {
    let mut a = Arena::with_effects(1, false, false, true).await;
    let target = a.npc;
    let hit = land(&mut a.caster, 131, Some(target), None).await;
    assert_eq!(
        (hit.entries[0].target, hit.entries[0].result, hit.entries[0].hp),
        (target, SkillHitResult::Miss, 0)
    );

    // The lower ID wins both permutations of an exact horizontal tie.
    let Reply::Spawned(copy) = a
        .command(Command::SpawnCopy {
            template: 1,
            at: [13.0, 0.0, 4.0],
        })
        .await
    else {
        unreachable!()
    };
    for (left, right) in [(target, copy), (copy, target)] {
        a.command(Command::MoveNpc(left, [10.0, 0.0, 4.0])).await;
        a.command(Command::MoveNpc(right, [12.0, 0.0, 4.0])).await;
        let area = land(&mut a.caster, 130, None, Some([11.0, 0.0, 4.0])).await;
        let rows: Vec<_> = area
            .entries
            .iter()
            .map(|entry| (entry.target, entry.hp))
            .collect();
        assert_eq!(rows, [(target.min(copy), -1), (a.passive, -10)]);
    }

    a.command(Command::Protect(a.peer, true)).await;
    let area = land(&mut a.caster, 139, None, Some([9.0, 0.0, 4.0])).await;
    assert!(area.entries.iter().all(|entry| entry.target != a.peer));
    let immune = land(&mut a.caster, 132, Some(a.peer), None).await;
    assert_eq!(
        (immune.entries[0].result, immune.entries[0].hp),
        (SkillHitResult::Immune, 0)
    );
    a.command(Command::Protect(a.peer, false)).await;

    assert_eq!(
        land(&mut a.caster, 126, Some(a.peer), None).await.entries[0].hp,
        -14
    );
    assert_eq!(
        land(&mut a.caster, 127, Some(a.peer), None).await.entries[0].hp,
        14
    );
    assert_eq!(
        land(&mut a.caster, 128, Some(a.peer), None).await.entries[0].mp,
        -50
    );
    assert_eq!(
        land(&mut a.caster, 129, Some(a.peer), None).await.entries[0].mp,
        50
    );
    assert_eq!(
        land(&mut a.caster, 142, Some(a.peer), None).await.entries[0].hp,
        -100
    );
    let death = world_message(&mut a.caster, |message| match message {
        ServerMessage::Death(death) => Some(death),
        _ => None,
    })
    .await;
    assert_eq!((death.id, death.killer), (a.peer, Some(a.owner)));
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_07_over_time_ticks_without_input_fractional_and_long_interval() {
    let mut a = Arena::with_effects(1, false, false, true).await;
    let periodic = land(&mut a.caster, 133, Some(a.npc), None).await;
    assert_eq!(periodic.entries[0].hp, 0);
    let refused = land(&mut a.caster, 143, Some(a.npc), None).await;
    assert_eq!(refused.entries[0].result, SkillHitResult::Refused);
    assert_eq!(
        failed(&mut a.caster, SkillCode::Already).await.cast,
        Some(refused.cast)
    );
    a.tick(39).await;
    a.quiet_cast().await;
    a.tick(1).await;
    assert_eq!(effect(&mut a.caster, periodic.cast).await.entries[0].hp, -12);

    // 0.125 seconds at 20 Hz requires rounding cumulative deadlines, not each interval.
    let periodic = land(&mut a.caster, 146, Some(a.npc), None).await;
    for gap in [3, 2, 3, 2] {
        a.tick(gap - 1).await;
        a.quiet_cast().await;
        a.tick(1).await;
        assert_eq!(effect(&mut a.caster, periodic.cast).await.entries[0].hp, -6);
    }

    land(&mut a.caster, 126, Some(a.npc), None).await;
    land(&mut a.caster, 126, Some(a.npc), None).await;
    land(&mut a.caster, 126, Some(a.npc), None).await;
    land(&mut a.caster, 126, Some(a.npc), None).await;
    let periodic = land(&mut a.caster, 133, Some(a.npc), None).await;
    a.tick(40).await;
    let final_tick = effect(&mut a.caster, periodic.cast).await;
    assert_eq!(final_tick.entries[0].hp_pct, 0);
    let death = world_message(&mut a.caster, |message| match message {
        ServerMessage::Death(death) => Some(death),
        _ => None,
    })
    .await;
    assert_eq!((death.id, death.killer), (a.npc, Some(a.owner)));
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_08_repeat_policies_use_relation_beneficial_flag_and_strength() {
    let mut a = Arena::with_effects(1, false, false, true).await;
    let owner = a.owner;
    let npc = a.npc;
    let mut oldest = None;
    for (skill, friendly_refused, hostile_refused) in [
        (101, true, false),
        (102, false, true),
        (103, true, true),
        (104, false, false),
        (105, true, true),
    ] {
        for (target, refuse) in [(owner, friendly_refused), (npc, hostile_refused)] {
            let first = land(&mut a.caster, skill, Some(target), None).await;
            assert_eq!(first.entries[0].result, SkillHitResult::Hit);
            if target == owner {
                let update = status_update(&mut a.caster).await;
                if skill == 104 {
                    oldest = Some(update.set[0].instance);
                }
            }
            let second = land(&mut a.caster, skill, Some(target), None).await;
            if refuse {
                assert_eq!(second.entries[0].result, SkillHitResult::Refused);
                let failure = failed(&mut a.caster, SkillCode::Already).await;
                assert_eq!((failure.cast, failure.seq), (Some(second.cast), None));
            } else {
                assert_eq!(second.entries[0].result, SkillHitResult::Hit);
                if target == owner {
                    let update = status_update(&mut a.caster).await;
                    assert_eq!(update.removed.is_empty(), skill == 104);
                }
            }
        }
    }
    assert_eq!(
        land(&mut a.caster, 135, Some(owner), None).await.entries[0].result,
        SkillHitResult::Hit
    );
    assert_eq!(
        land(&mut a.caster, 134, Some(npc), None).await.entries[0].result,
        SkillHitResult::Hit
    );
    land(&mut a.caster, 104, Some(owner), None).await;
    assert_eq!(status_update(&mut a.caster).await.removed, [oldest.unwrap()]);
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_08_modifiers_states_and_independent_expiry() {
    use cs_bot::proto::entity_state_bits::{ROOTED, SILENCED, STUNNED};
    let mut a = Arena::with_effects(1, false, false, true).await;
    let owner = a.owner;
    let npc = a.npc;
    let row = own_status(&mut a.caster, 136, owner).await;
    let stats = world_message(&mut a.caster, |message| match message {
        ServerMessage::SelfStats(stats) => Some(stats),
        _ => None,
    })
    .await;
    for (id, expected) in [(19, 75), (20, 50)] {
        assert_eq!(
            stats.stats.iter().find(|stat| stat.id == id).unwrap().value,
            expected
        );
    }
    let Reply::RuleEntity(view) = a.command(Command::RuleEntity(owner)).await else {
        unreachable!()
    };
    assert_eq!(
        view.field("base_values")
            .unwrap()
            .field("attack")
            .unwrap()
            .as_real(),
        Some(10.0)
    );
    assert_eq!(
        view.field("stats").unwrap().field("attack").unwrap().as_real(),
        Some(12.0)
    );
    a.caster.skill_cast(request(9, Some(npc), None)).unwrap();
    let fast = start(&mut a.caster, 9).await;
    assert_eq!(fast.cast_time, 1.0);
    a.caster.skill_cancel().unwrap();
    interrupted(&mut a.caster, fast.cast, SkillInterruptedReason::Cancelled).await;
    a.caster.status_cancel(row.instance).unwrap();
    assert_eq!(status_update(&mut a.caster).await.removed, [row.instance]);

    let two_hundred_twenty = own_status(&mut a.caster, 120, owner).await;
    assert_eq!(two_hundred_twenty.total, Some(1.0));
    let stats = world_message(&mut a.caster, |message| match message {
        ServerMessage::SelfStats(stats) if stats.hp_max == 220 => Some(stats),
        _ => None,
    })
    .await;
    assert_eq!(stats.hp, 100);
    let stun = own_status(&mut a.caster, 107, owner).await;
    a.caster.skill_cast(request(9, Some(npc), None)).unwrap();
    failed(&mut a.caster, SkillCode::Stunned).await;
    assert!(
        matches!(a.command(Command::PlayerVitals(owner)).await, Reply::PlayerVitals { state, .. } if state & STUNNED != 0)
    );
    a.caster.status_cancel(stun.instance).unwrap();
    assert_eq!(status_update(&mut a.caster).await.removed, [stun.instance]);

    let root = own_status(&mut a.caster, 108, owner).await;
    assert!(
        matches!(a.command(Command::PlayerVitals(owner)).await, Reply::PlayerVitals { state, .. } if state & ROOTED != 0)
    );
    // WLD-010 (Q-1592): the root refuses moves applied more than `move.speed_grace` (1 s) after
    // it began.
    a.tick(21).await;
    a.caster
        .move_input(input([6.1, 0.0, 4.0], 1, MoveMode::Walk, None))
        .unwrap();
    a.quiet_cast().await;
    a.tick(1).await;
    world_message(&mut a.caster, |message| match message {
        ServerMessage::MoveCorrection(value) if value.seq == 1 => Some(value),
        _ => None,
    })
    .await;
    a.caster.status_cancel(root.instance).unwrap();
    status_update(&mut a.caster).await;

    let silence = own_status(&mut a.caster, 109, owner).await;
    assert!(
        matches!(a.command(Command::PlayerVitals(owner)).await, Reply::PlayerVitals { state, .. } if state & SILENCED != 0)
    );
    a.caster.skill_cast(request(3, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::Silenced).await;
    land(&mut a.caster, 138, Some(owner), None).await;
    a.caster.status_cancel(silence.instance).unwrap();
    status_update(&mut a.caster).await;

    let cooldown = own_status(&mut a.caster, 111, owner).await;
    for _ in 0..2 {
        a.caster.skill_cast(request(3, None, None)).unwrap();
        let fire = fire(&mut a.caster, 3).await;
        assert_eq!(fire.cooldown, None);
        effect(&mut a.caster, fire.cast).await;
    }
    a.caster.status_cancel(cooldown.instance).unwrap();
    status_update(&mut a.caster).await;

    let disarm = own_status(&mut a.caster, 110, owner).await;
    a.caster.skill_cast(request(12, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::State).await;
    assert!(matches!(
        a.command(Command::Strike {
            attacker: owner,
            target: npc
        })
        .await,
        Reply::Applied
    ));
    assert!(matches!(
        a.command(Command::Inspect(npc)).await,
        Reply::Npc { total_damage: 0, .. }
    ));
    a.caster.status_cancel(disarm.instance).unwrap();
    status_update(&mut a.caster).await;

    let invulnerable = own_status(&mut a.caster, 112, owner).await;
    assert_eq!(
        land(&mut a.caster, 126, Some(owner), None).await.entries[0].result,
        SkillHitResult::Immune
    );
    a.caster.status_cancel(invulnerable.instance).unwrap();
    status_update(&mut a.caster).await;
    land(&mut a.caster, 114, Some(npc), None).await;
    assert_eq!(land(&mut a.caster, 126, Some(npc), None).await.entries[0].hp, -14);

    let blind = own_status(&mut a.caster, 113, owner).await;
    assert!(blind.beneficial);
    let blocked_stealth = land(&mut a.caster, 125, Some(owner), None).await;
    assert_eq!(blocked_stealth.entries[0].result, SkillHitResult::Refused);
    assert_eq!(
        failed(&mut a.caster, SkillCode::Already).await.cast,
        Some(blocked_stealth.cast)
    );
    assert_eq!(
        land(&mut a.caster, 137, Some(owner), None).await.entries[0].result,
        SkillHitResult::Hit
    );

    let first = own_status(&mut a.caster, 121, owner).await;
    let second = own_status(&mut a.caster, 121, owner).await;
    a.tick(4).await;
    zone_barrier(&mut a.caster, npc, no_status_or_cast).await;
    a.tick(1).await;
    assert_eq!(status_update(&mut a.caster).await.removed, [first.instance]);
    assert_eq!(status_update(&mut a.caster).await.removed, [second.instance]);
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_05_status_silence_interrupts_without_cost_or_cooldown() {
    let mut a = Arena::start(1, false, false).await;
    let npc = a.npc;
    a.caster.skill_cast(request(9, Some(npc), None)).unwrap();
    let main = start(&mut a.caster, 9).await;
    start(&mut a.observer, 9).await;
    let silence = land(&mut a.observer, 109, Some(a.owner), None).await;
    assert_eq!(silence.entries[0].result, SkillHitResult::Hit);
    assert_eq!(fire(&mut a.caster, 109).await.cast, silence.cast);
    effect(&mut a.caster, silence.cast).await;
    let status = status_update(&mut a.caster).await;
    assert_eq!(status.set[0].status, 9);
    interrupted(&mut a.caster, main.cast, SkillInterruptedReason::Silenced).await;
    assert_eq!(a.mp().await, 50);
    a.caster.status_cancel(status.set[0].instance).unwrap();
    status_update(&mut a.caster).await;
    a.caster.skill_cast(request(9, Some(npc), None)).unwrap();
    start(&mut a.caster, 9).await;
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_12_ignored_cancels_and_cancellable_owned_instances() {
    let mut a = Arena::start(1, false, false).await;
    let owner = a.owner;
    let other = a.peer;
    let harmful = own_status(&mut a.caster, 135, owner).await;
    let locked = own_status(&mut a.caster, 119, owner).await;
    zone_barrier(&mut a.observer, a.npc, |_| false).await;
    let peer = own_status(&mut a.observer, 124, other).await;
    zone_barrier(&mut a.caster, a.npc, |_| false).await;
    for rejected in [&harmful, &locked, &peer] {
        a.caster.status_cancel(rejected.instance).unwrap();
        zone_barrier(&mut a.caster, a.npc, no_status_or_cast).await;
    }
    a.observer.status_cancel(peer.instance).unwrap();
    assert_eq!(status_update(&mut a.observer).await.removed, [peer.instance]);
    let cancellable = own_status(&mut a.caster, 140, owner).await;
    assert!(!cancellable.beneficial && cancellable.cancellable);
    a.command(Command::Kill(owner)).await;
    assert_eq!(status_update(&mut a.caster).await.removed, [harmful.instance]);
    a.caster.status_cancel(cancellable.instance).unwrap();
    assert_eq!(status_update(&mut a.caster).await.removed, [cancellable.instance]);
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_07_landing_cap_agrees_with_damage_on_257_candidates() {
    let mut a = Arena::start(1, false, false).await;
    let mut expected = Vec::new();
    for (count, at) in [(129, [12.0, 0.0, 4.0]), (128, ORIGIN)] {
        let Reply::SpawnedMany(ids) = a
            .command(Command::SpawnCopies {
                template: 1,
                count,
                at,
            })
            .await
        else {
            unreachable!()
        };
        expected.extend(ids);
    }
    let skipped = expected.pop().unwrap();
    let result = land(&mut a.caster, 141, None, Some([12.0, 0.0, 4.0])).await;
    assert_eq!(
        result
            .entries
            .iter()
            .map(|entry| entry.target)
            .collect::<Vec<_>>(),
        expected
    );
    assert!(result.entries.iter().all(|entry| entry.hp == -1));
    for id in expected {
        assert!(matches!(
            a.command(Command::Inspect(id)).await,
            Reply::Npc { hp: 99, .. }
        ));
    }
    assert!(matches!(
        a.command(Command::Inspect(skipped)).await,
        Reply::Npc { hp: 100, .. }
    ));
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_08_status_end_events_and_observer_snapshots() {
    let mut a = Arena::start(1, false, false).await;
    let owner = a.owner;
    let npc = a.npc;
    let shot = land(&mut a.caster, 144, Some(owner), None).await;
    assert_eq!(shot.entries[0].result, SkillHitResult::Hit);
    let attack = status_update(&mut a.caster).await.set[0].instance;
    let cast = status_update(&mut a.caster).await.set[0].instance;
    a.command(Command::Strike {
        attacker: owner,
        target: npc,
    })
    .await;
    assert_eq!(status_update(&mut a.caster).await.removed, [attack]);
    land(&mut a.caster, 138, Some(owner), None).await;
    assert_eq!(status_update(&mut a.caster).await.removed, [cast]);

    let move_end = own_status(&mut a.caster, 118, owner).await;
    a.caster
        .move_input(input([6.1, 0.0, 4.0], 1, MoveMode::Walk, None))
        .unwrap();
    a.quiet_cast().await;
    a.tick(1).await;
    assert_eq!(status_update(&mut a.caster).await.removed, [move_end.instance]);

    let damage = own_status(&mut a.caster, 117, owner).await;
    a.command(Command::Strike {
        attacker: npc,
        target: owner,
    })
    .await;
    assert_eq!(status_update(&mut a.caster).await.removed, [damage.instance]);

    let death = own_status(&mut a.caster, 107, owner).await;
    let visible = world_message(&mut a.observer, |message| match message {
        ServerMessage::EntityStatuses(statuses) if statuses.id == owner && !statuses.statuses.is_empty() => {
            Some(statuses)
        }
        _ => None,
    })
    .await;
    assert_eq!(visible.statuses[0].status, 7);
    a.command(Command::Kill(owner)).await;
    assert_eq!(status_update(&mut a.caster).await.removed, [death.instance]);
    let cleared = world_message(&mut a.observer, |message| match message {
        ServerMessage::EntityStatuses(statuses) if statuses.id == owner => Some(statuses),
        _ => None,
    })
    .await;
    assert!(cleared.statuses.is_empty());
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn sks_069_spell_and_periodic_heals_call_retarget_for_fighting_npcs() {
    let mut a = Arena::start(1, false, false).await;
    let (healer, patient, npc) = (a.owner, a.peer, a.npc);
    for skill in [127, 143] {
        a.command(Command::OrderNpc {
            npc,
            target: patient,
            leash: 20.0,
        })
        .await;
        land(&mut a.caster, 126, Some(patient), None).await;
        a.command(Command::WatchRuleInputs(vec!["retarget".into()])).await;
        let heal = land(&mut a.caster, skill, Some(patient), None).await;
        if skill == 143 {
            a.tick(39).await;
            a.command(Command::OrderNpc {
                npc,
                target: patient,
                leash: 20.0,
            })
            .await;
            a.tick(1).await;
            effect(&mut a.caster, heal.cast).await;
        }
        let Reply::RuleInputs(rules) = a.command(Command::TakeRuleInputs).await else {
            unreachable!()
        };
        let args = &rules["retarget"][0];
        assert_eq!(args[0].field("id").unwrap().as_int(), Some(npc.into()));
        assert_eq!(args[1].field("id").unwrap().as_int(), Some(patient.into()));
        assert_eq!(args[2].field("id").unwrap().as_int(), Some(healer.into()));
    }
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_11_statuses_transfer_and_round_trip_through_logout() {
    let mut a = Arena::start(1, false, false).await;
    let owner = a.owner;
    a.tick(10).await;
    let online = own_status(&mut a.caster, 136, owner).await;
    let real = own_status(&mut a.caster, 123, owner).await;
    let transient = own_status(&mut a.caster, 119, owner).await;
    let zone = own_status(&mut a.caster, 122, owner).await;
    a.caster
        .move_input(input([8.5, 0.0, 4.0], 1, MoveMode::Run, None))
        .unwrap();
    a.quiet_cast().await;
    a.tick(1).await;
    assert_eq!(status_update(&mut a.caster).await.removed, [zone.instance]);
    world_message(&mut a.caster, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change),
        _ => None,
    })
    .await;
    let entry = a.caster.zone_ready(2).await.unwrap();
    let set = entry.statuses.unwrap().set;
    assert_eq!(
        set.iter().map(|status| status.instance).collect::<Vec<_>>(),
        [online.instance, real.instance, transient.instance]
    );
    assert_eq!(set[0].remaining, Some(0.95));

    a.caster
        .send(ClientMessage::ReturnToCharacterSelect(
            cs_bot::proto::ReturnToCharacterSelect {},
        ))
        .unwrap();
    world_message(&mut a.caster, |message| match message {
        ServerMessage::CharacterList(list) => Some(list),
        _ => None,
    })
    .await;
    a.caster.select_character(a.character.0).await.unwrap();
    let entry = a.caster.zone_ready(2).await.unwrap();
    let set = entry.statuses.unwrap().set;
    assert_eq!(
        set.iter().map(|status| status.status).collect::<Vec<_>>(),
        [20, 23]
    );
    assert_eq!(set[0].remaining, Some(0.95));
    assert_ne!(set[0].instance, online.instance);
    a.server.shutdown().await.unwrap();
}

async fn teleport(bot: &mut Bot) -> [f32; 3] {
    world_message(bot, |message| match message {
        ServerMessage::Teleport(value) => Some(value.position),
        _ => None,
    })
    .await
}

async fn form(bot: &mut Bot, entity: EntityId) -> u32 {
    world_message(bot, |message| match message {
        ServerMessage::EntityLooks(looks) if looks.id == entity => Some(looks.form),
        _ => None,
    })
    .await
}

#[tokio::test]
async fn t_sks_09_resurrection_uses_target_inventory_death_snapshot_and_protection() {
    use cs_bot::proto::entity_state_bits::{DEAD, PROTECTED};
    let mut a = Arena::wave_b(false).await;
    a.command(Command::WatchRuleInputs(vec![
        "resurrect_vitals".into(),
        "resurrect_experience".into(),
        "experience_gain".into(),
    ]))
    .await;
    a.command(Command::Kill(a.peer)).await;
    let result = land(&mut a.caster, 201, Some(a.peer), None).await;
    assert_eq!((result.entries[0].hp, result.entries[0].mp), (42, -40));
    let taken = world_message(&mut a.observer, |message| match message {
        ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Skill => Some(update),
        _ => None,
    })
    .await;
    assert_eq!(taken.changes.len(), 1);
    assert!(taken.changes[0].inst.is_none());
    let respawn = world_message(&mut a.observer, |message| match message {
        ServerMessage::Respawn(value) => Some(value),
        _ => None,
    })
    .await;
    assert_eq!(
        (respawn.zone, respawn.position, respawn.hp, respawn.mp),
        (1, [9., 0., 4.], 42, 10)
    );
    assert!(matches!(a.command(Command::PlayerVitals(a.peer)).await,
        Reply::PlayerVitals { state, .. } if state & (DEAD | PROTECTED) == PROTECTED));
    let experience = world_message(&mut a.observer, |message| match message {
        ServerMessage::SelfStats(stats) => Some(stats.experience),
        _ => None,
    })
    .await;
    assert_eq!(experience, 62);
    let Reply::RuleInputs(inputs) = a.command(Command::TakeRuleInputs).await else {
        unreachable!()
    };
    let gains = &inputs["experience_gain"];
    assert_eq!(gains.len(), 1);
    assert_eq!(gains[0][1].as_int(), Some(11));
    let death = inputs["resurrect_vitals"][0][0].field("last_death").unwrap();
    let eligible_death = inputs["resurrect_experience"][0][0].field("last_death").unwrap();
    assert_eq!(death, eligible_death);
    assert_eq!(death.field("experience_loss").unwrap().as_int(), Some(20));
    assert!(
        !a.server
            .has_items_for_test(WORLD, 1, a.observer_character, 9001, 1)
            .await
    );
    assert!(!a.server.has_items_for_test(WORLD, 1, a.character, 9001, 1).await);
    a.tick(20).await;
    assert!(matches!(a.command(Command::PlayerVitals(a.peer)).await,
        Reply::PlayerVitals { state, .. } if state & (DEAD | PROTECTED) == 0));
    a.command(Command::Kill(a.peer)).await;
    let result = land(&mut a.caster, 201, Some(a.peer), None).await;
    assert_eq!(result.entries[0].result, SkillHitResult::Refused);
    assert_eq!(
        failed(&mut a.caster, SkillCode::NoItem).await.cast,
        Some(result.cast)
    );
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn resurrection_level_derives_stats_without_refill_or_points_when_loss_is_pending() {
    let mut a = Arena::configured(
        1,
        false,
        false,
        false,
        Some(false),
        ArenaExtras {
            skip_pending_rewards: true,
            rules: r#"
local derive = rules.derive_stats
rules.derive_stats = function(character)
    local stats = derive(character)
    if character.level == 2 then stats.hp_max = 125 end
    return stats
end
rules.level_rewards = function() return {stat_points = 2, skill_points = 3} end
"#,
            ..ArenaExtras::default()
        },
    )
    .await;
    a.command(Command::WatchRuleInputs(vec!["level_rewards".into()]))
        .await;
    a.command(Command::Kill(a.peer)).await;
    land(&mut a.caster, 201, Some(a.peer), None).await;

    let respawn = world_message(&mut a.observer, |message| match message {
        ServerMessage::Respawn(value) => Some(value),
        _ => None,
    })
    .await;
    assert_eq!((respawn.hp, respawn.mp), (42, 10));
    let level = world_message(&mut a.observer, |message| match message {
        ServerMessage::LevelChange(value) => Some(value),
        _ => None,
    })
    .await;
    // The arena's experience_gain rule doubles the 11-point return (WLD-094).
    assert_eq!((level.level, level.own.unwrap().experience), (2, 62));
    let stats = world_message(&mut a.observer, |message| match message {
        ServerMessage::SelfStats(stats) if stats.experience == 62 => Some(stats),
        _ => None,
    })
    .await;
    assert_eq!((stats.hp, stats.hp_max, stats.mp), (42, 125, 10));
    let Reply::RuleInputs(inputs) = a.command(Command::TakeRuleInputs).await else {
        unreachable!()
    };
    assert!(!inputs.contains_key("level_rewards"));
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_09_player_killer_disallows_resurrection_experience() {
    let mut a = Arena::wave_b(false).await;
    a.command(Command::WatchRuleInputs(vec![
        "resurrect_vitals".into(),
        "resurrect_experience".into(),
        "experience_gain".into(),
    ]))
    .await;
    assert_eq!(
        land(&mut a.caster, 221, Some(a.peer), None).await.entries[0].hp,
        -100
    );
    let hit = land(&mut a.caster, 201, Some(a.peer), None).await;
    assert_eq!(hit.entries[0].hp, 42);
    world_message(&mut a.observer, |message| match message {
        ServerMessage::Respawn(respawn) => Some(respawn),
        _ => None,
    })
    .await;
    let experience = world_message(&mut a.observer, |message| match message {
        ServerMessage::SelfStats(stats) => Some(stats.experience),
        _ => None,
    })
    .await;
    assert_eq!(experience, 40);
    let Reply::RuleInputs(inputs) = a.command(Command::TakeRuleInputs).await else {
        unreachable!()
    };
    assert!(!inputs.contains_key("experience_gain"));
    for rule in ["resurrect_vitals", "resurrect_experience"] {
        let death = inputs[rule][0][0].field("last_death").unwrap();
        assert_eq!(death.field("source_kind").unwrap().as_str(), Some("player"));
        assert_eq!(death.field("experience_loss").unwrap().as_int(), Some(20));
    }
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_09_warp_home_jump_and_summons_use_zone_transfer() {
    let mut a = Arena::wave_b(false).await;
    let refused = land(&mut a.caster, 203, Some(a.peer), None).await;
    assert_eq!(refused.entries[0].result, SkillHitResult::Refused);
    land(&mut a.caster, 202, None, None).await;
    assert_eq!(teleport(&mut a.caster).await, [4., 0., 7.]);
    land(&mut a.caster, 203, Some(a.peer), None).await;
    assert_eq!(teleport(&mut a.observer).await, [4., 0., 7.]);
    land(&mut a.caster, 205, None, None).await;
    let [x, y, z] = teleport(&mut a.caster).await;
    assert_eq!(y, 0.0);
    assert!((x - 4.).hypot(z - 7.) <= 1.0);
    a.server.shutdown().await.unwrap();

    let mut a = Arena::wave_b(false).await;
    a.tick(10).await;
    a.caster.skill_cast(request(219, Some(a.peer), None)).unwrap();
    let refused = fire(&mut a.caster, 219).await;
    a.caster.skill_cast(request(204, Some(a.peer), None)).unwrap();
    let transferred = fire(&mut a.caster, 204).await;
    assert_eq!((refused.landing, transferred.landing), (1.5, 1.5));
    a.caster
        .move_input(input([8.5, 0., 4.], 1, MoveMode::Run, None))
        .unwrap();
    a.quiet_cast().await;
    a.tick(1).await;
    let change = world_message(&mut a.caster, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change),
        _ => None,
    })
    .await;
    assert_eq!(change.zone, 2);
    a.caster.zone_ready(2).await.unwrap();
    a.tick(29).await;
    for (cast, result) in [
        (refused.cast, SkillHitResult::Refused),
        (transferred.cast, SkillHitResult::Hit),
    ] {
        let landed = world_message(&mut a.observer, |message| match message {
            ServerMessage::SkillEffect(effect) if effect.cast == cast => Some(effect),
            _ => None,
        })
        .await;
        assert_eq!(landed.entries[0].result, result);
    }
    let change = world_message(&mut a.observer, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change),
        _ => None,
    })
    .await;
    assert_eq!(change.zone, 2);
    a.observer.zone_ready(2).await.unwrap();
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_09_forms_taunt_wear_and_script_follow_the_effect_result() {
    let mut a = Arena::wave_b(false).await;
    for (skill, expected) in [(214, 5), (215, 6)] {
        let status = own_status(&mut a.caster, skill, a.owner).await;
        assert_eq!(status.form, Some(expected));
        assert_eq!(form(&mut a.caster, a.owner).await, expected);
        assert_eq!(form(&mut a.observer, a.owner).await, expected);
    }
    assert_eq!(
        land(&mut a.caster, 216, None, None).await.entries[0].result,
        SkillHitResult::Refused
    );
    failed(&mut a.caster, SkillCode::Form).await;
    a.tick(10).await;
    assert_eq!(form(&mut a.caster, a.owner).await, 0);

    let Reply::Spawned(npc) = a
        .command(Command::SpawnCopy {
            template: 3,
            at: GROUND,
        })
        .await
    else {
        unreachable!()
    };
    land(&mut a.caster, 208, Some(npc), None).await;
    assert!(matches!(a.command(Command::InspectBrain(npc)).await,
        Reply::Brain { state: "attacking", target: Some(target), .. } if target == a.owner));
    land(&mut a.caster, 208, Some(a.npc), None).await;
    assert!(matches!(
        a.command(Command::InspectBrain(a.npc)).await,
        Reply::Brain { target: None, .. }
    ));

    land(&mut a.caster, 206, None, None).await;
    let update = world_message(&mut a.caster, |message| match message {
        ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Wear => Some(update),
        _ => None,
    })
    .await;
    assert_eq!(update.changes[0].inst.as_ref().unwrap().durability, 69);

    let result = land(&mut a.caster, 207, None, None).await;
    let hit = &result.entries[0];
    assert_eq!((hit.hp, hit.mp, hit.result), (-9, -3, SkillHitResult::Critical));
    let update = status_update(&mut a.caster).await;
    assert!(
        update
            .set
            .iter()
            .any(|status| status.status == 28 && status.total == Some(2.))
    );
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_09_stealth_fades_skips_area_and_npc_search_and_reveals_to_detector() {
    use cs_bot::proto::{EntityDespawnReason, entity_state_bits::HIDDEN};
    let mut a = Arena::wave_b(true).await;
    let npc = match a
        .command(Command::SpawnCopy {
            template: 3,
            at: [6., 0., 5.],
        })
        .await
    {
        Reply::Spawned(id) => id,
        other => panic!("{other:?}"),
    };
    a.command(Command::SetNpcNation(npc, 2)).await;
    land(&mut a.caster, 208, Some(npc), None).await;
    let status = own_status(&mut a.caster, 217, a.owner).await;
    world_message(&mut a.observer, |message| match message {
        ServerMessage::EntityState(state) if state.id == a.owner && state.state & HIDDEN != 0 => Some(()),
        _ => None,
    })
    .await;
    assert!(matches!(
        a.command(Command::InspectBrain(npc)).await,
        Reply::Brain { target: None, .. }
    ));
    let area = land(&mut a.observer, 220, None, None).await;
    assert!(!area.entries.iter().any(|hit| hit.target == a.owner));
    a.tick(6).await;
    assert!(matches!(a.command(Command::InspectBrain(npc)).await,
        Reply::Brain { target, .. } if target != Some(a.owner)));
    let reason = world_message(&mut a.observer, |message| match message {
        ServerMessage::EntityDespawn(event) if event.id == a.owner => Some(event.reason),
        _ => None,
    })
    .await;
    assert_eq!(reason, EntityDespawnReason::OutOfRange);
    land(&mut a.observer, 218, Some(a.peer), None).await;
    let respawn = world_message(&mut a.observer, |message| match message {
        ServerMessage::EntitySpawn(event) if event.id == a.owner => Some(event),
        _ => None,
    })
    .await;
    assert_ne!(respawn.state & HIDDEN, 0);
    let area = land(&mut a.observer, 220, None, None).await;
    assert!(area.entries.iter().any(|hit| hit.target == a.owner));
    a.caster.status_cancel(status.instance).unwrap();
    a.server.shutdown().await.unwrap();
}

async fn layers(a: &Arena, expected: &[u8]) {
    let Reply::StatusLayers(layers) = a.command(Command::StatusLayers(a.owner)).await else {
        unreachable!()
    };
    assert_eq!(layers, expected);
}

#[tokio::test]
async fn t_sks_15_layers_and_extend_item_and_cast_refusals() {
    let mut a = Arena::wave_b(false).await;
    let beneficial = own_status(&mut a.caster, 212, a.owner).await;
    layers(&a, &[]).await;
    let timed = own_status(&mut a.caster, 210, a.owner).await;
    let over_time = own_status(&mut a.caster, 213, a.owner).await;
    layers(&a, &[1, 2]).await;

    a.tick(10).await;
    assert_eq!(status_update(&mut a.caster).await.removed, [over_time.instance]);
    layers(&a, &[2]).await;
    let cure = land(&mut a.caster, 200, Some(a.owner), None).await;
    assert_eq!(cure.entries[0].result, SkillHitResult::Hit);
    assert_eq!(status_update(&mut a.caster).await.removed, [timed.instance]);
    layers(&a, &[]).await;

    let timed = own_status(&mut a.caster, 210, a.owner).await;
    let untimed = own_status(&mut a.caster, 211, a.owner).await;
    zone_barrier(&mut a.observer, a.npc, |_| false).await;
    let other = own_status(&mut a.observer, 210, a.peer).await;
    zone_barrier(&mut a.caster, a.npc, |_| false).await;
    let mut item = use_item(5, 15, None);
    item.status = Some(timed.instance);
    a.caster.use_item(item.clone()).unwrap();
    let fire = fire(&mut a.caster, 209).await;
    assert_eq!((fire.seq, fire.item), (None, Some(9006)));
    effect(&mut a.caster, fire.cast).await;
    let update = status_update(&mut a.caster).await;
    assert_eq!(update.set[0].instance, timed.instance);
    assert_eq!(
        (
            update.set[0].extended,
            update.set[0].total,
            update.set[0].remaining
        ),
        (true, Some(4.5), Some(4.5))
    );
    item_ok(&mut a.caster, item.seq).await;

    for (instance, code) in [
        (Some(timed.instance), SkillCode::Already),
        (Some(untimed.instance), SkillCode::BadTarget),
        (Some(beneficial.instance), SkillCode::BadTarget),
        (Some(other.instance), SkillCode::NoTarget),
        (None, SkillCode::NoTarget),
    ] {
        item.status = instance;
        a.caster.use_item(item.clone()).unwrap();
        assert_eq!(failed(&mut a.caster, code).await.seq, None);
        item_ok(&mut a.caster, item.seq).await;
        assert!(a.server.has_items_for_test(WORLD, 1, a.character, 9006, 1).await);
    }
    let mut cast = request(209, None, None);
    cast.status = Some(timed.instance);
    a.caster.skill_cast(cast).unwrap();
    assert_eq!(failed(&mut a.caster, SkillCode::Already).await.seq, Some(209));
    let timed = own_status(&mut a.caster, 210, a.owner).await;
    let mut cast = request(209, None, None);
    cast.status = Some(timed.instance);
    a.caster.skill_cast(cast).unwrap();
    let shot = next(&mut a.caster).await;
    let ServerMessage::SkillFire(shot) = shot else {
        panic!("{shot:?}")
    };
    effect(&mut a.caster, shot.cast).await;
    assert!(status_update(&mut a.caster).await.set[0].extended);
    a.command(Command::Kill(a.owner)).await;
    layers(&a, &[]).await;
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_09_cure_filters_side_list_and_over_time_and_ends_oldest() {
    let mut a = Arena::wave_b(false).await;
    let beneficial = own_status(&mut a.caster, 212, a.owner).await;
    let first = own_status(&mut a.caster, 210, a.owner).await;
    let second = own_status(&mut a.caster, 210, a.owner).await;
    let ailment = own_status(&mut a.caster, 213, a.owner).await;
    for instance in [first.instance, second.instance] {
        land(&mut a.caster, 200, Some(a.owner), None).await;
        assert_eq!(status_update(&mut a.caster).await.removed, [instance]);
    }
    a.caster.status_cancel(beneficial.instance).unwrap();
    assert_eq!(status_update(&mut a.caster).await.removed, [beneficial.instance]);
    a.tick(10).await;
    assert_eq!(status_update(&mut a.caster).await.removed, [ailment.instance]);
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_15_extended_status_survives_transfer_and_logout() {
    let mut a = Arena::wave_b(false).await;
    a.tick(10).await;
    let timed = own_status(&mut a.caster, 210, a.owner).await;
    let mut cast = request(209, None, None);
    cast.status = Some(timed.instance);
    a.caster.skill_cast(cast).unwrap();
    let fired = fire(&mut a.caster, 209).await;
    effect(&mut a.caster, fired.cast).await;
    assert!(status_update(&mut a.caster).await.set[0].extended);
    a.caster
        .move_input(input([8.5, 0., 4.], 1, MoveMode::Run, None))
        .unwrap();
    a.quiet_cast().await;
    a.tick(1).await;
    world_message(&mut a.caster, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change),
        _ => None,
    })
    .await;
    let entry = a.caster.zone_ready(2).await.unwrap().statuses.unwrap();
    assert_eq!(entry.set[0].instance, timed.instance);
    assert_eq!(
        (entry.set[0].extended, entry.set[0].total, entry.set[0].remaining),
        (true, Some(4.5), Some(4.45))
    );

    a.caster
        .send(ClientMessage::ReturnToCharacterSelect(
            cs_bot::proto::ReturnToCharacterSelect {},
        ))
        .unwrap();
    world_message(&mut a.caster, |message| match message {
        ServerMessage::CharacterList(list) => Some(list),
        _ => None,
    })
    .await;
    a.caster.select_character(a.character.0).await.unwrap();
    let entry = a.caster.zone_ready(2).await.unwrap().statuses.unwrap();
    assert_ne!(entry.set[0].instance, timed.instance);
    assert_eq!(
        (entry.set[0].extended, entry.set[0].total, entry.set[0].remaining),
        (true, Some(4.5), Some(4.45))
    );
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn sks_130_statuses_refuse_a_new_instance_at_the_configured_cap() {
    let mut a = Arena::with_rules(1, false, false, false, "", "statuses_max = 2").await;
    let target = Some(a.owner);
    for skill in [101, 102] {
        assert_eq!(
            land(&mut a.caster, skill, target, None).await.entries[0].result,
            SkillHitResult::Hit
        );
        status_update(&mut a.caster).await;
    }
    assert_eq!(
        land(&mut a.caster, 108, target, None).await.entries[0].result,
        SkillHitResult::Refused
    );
    failed(&mut a.caster, SkillCode::Already).await;
    // A replacement still fits at the cap.
    assert_eq!(
        land(&mut a.caster, 102, target, None).await.entries[0].result,
        SkillHitResult::Hit
    );
    let replacement = status_update(&mut a.caster).await;
    assert_eq!((replacement.set.len(), replacement.removed.len()), (1, 1));
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn sks_130_over_time_instances_refuse_a_new_slot_at_the_configured_cap() {
    let mut a = Arena::with_effects(1, false, false, true).await;
    let target = Some(a.owner);
    assert_eq!(
        land(&mut a.caster, 133, target, None).await.entries[0].result,
        SkillHitResult::Hit
    );
    status_update(&mut a.caster).await;
    assert_eq!(
        land(&mut a.caster, 143, target, None).await.entries[0].result,
        SkillHitResult::Refused
    );
    failed(&mut a.caster, SkillCode::Already).await;
    a.tick(40).await;
    assert_eq!(status_update(&mut a.caster).await.removed.len(), 1);
    assert_eq!(
        land(&mut a.caster, 143, target, None).await.entries[0].result,
        SkillHitResult::Hit
    );
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn sks_130_background_casts_refuse_a_new_cast_at_the_configured_cap() {
    let mut a = Arena::start(1, false, false).await;
    a.caster.skill_cast(request(2, None, None)).unwrap();
    start(&mut a.caster, 2).await;
    a.caster.skill_cast(request(35, None, None)).unwrap();
    start(&mut a.caster, 35).await;
    a.caster.skill_cast(request(36, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::Busy).await;
    a.tick(10).await;
    for skill in [2, 35] {
        let shot = fire(&mut a.caster, skill).await;
        effect(&mut a.caster, shot.cast).await;
    }
    a.caster.skill_cast(request(36, None, None)).unwrap();
    start(&mut a.caster, 36).await;
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_13_cast_rules_fall_back_and_see_server_inventory_and_form() {
    use cs_script::Value;

    let mut a = Arena::configured(
        1,
        true,
        false,
        false,
        Some(false),
        ArenaExtras {
            rules: r#"
rules.skill_known = function() return 17 end
rules.quest_done = function() return "invalid" end
rules.relation = function() return "invalid" end
rules.skill_timing = function() return {cast_time = 61, cooldown = 800} end
rules.skill_cost = function() return {mp = 0, hp = -1, item_count = 0} end
rules.skill_check = function() return {kind = "invalid"} end
rules.skill_hit = function() return "invalid" end
rules.skill_damage = function()
    return {hp = -1, mp = 0, attacker_hp = 0, attacker_mp = 0, attacker_hp_loss = 0, stun = 0}
end
rules.skill_heal = function() return -1 end
rules.skill_flight_speed = function() return 1001 end
"#,
            ..ArenaExtras::default()
        },
    )
    .await;
    a.caster
        .move_item(cs_bot::proto::ItemMove {
            seq: 80,
            from: Pos { area: 1, index: 4 },
            to: Pos { area: 0, index: 0 },
            serial: 14,
            count: 0,
        })
        .unwrap();
    item_ok(&mut a.caster, 80).await;
    assert_eq!(own_status(&mut a.caster, 214, a.owner).await.form, Some(5));
    let Reply::NpcSpawn { id, .. } = a.command(Command::SpawnedNpc(3)).await else {
        panic!("missing aggressive NPC fixture");
    };
    a.command(Command::DespawnNpc(id)).await;
    let names = [
        "skill_known",
        "quest_done",
        "relation",
        "skill_timing",
        "skill_cost",
        "skill_check",
        "skill_hit",
        "skill_damage",
        "skill_heal",
        "skill_flight_speed",
    ];
    a.command(Command::WatchRuleInputs(names.map(str::to_owned).to_vec()))
        .await;
    a.caster.skill_cast(request(37, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::NotKnown).await;

    let mut spell = request(1, Some(a.npc), None);
    spell.power = Some(73);
    a.caster.skill_cast(spell).unwrap();
    let casting = start(&mut a.caster, 1).await;
    assert_eq!(casting.cast_time, 2.0);
    a.tick(40).await;
    let fired = fire(&mut a.caster, 1).await;
    assert_eq!(fired.cooldown, Some(2.0));
    assert_eq!(fired.landing, 0.0);
    assert_eq!(effect(&mut a.caster, fired.cast).await.entries[0].hp, -9);
    assert_eq!(a.mp().await, 46);

    let target = Some(a.peer);
    assert_eq!(land(&mut a.caster, 126, target, None).await.entries[0].hp, -14);
    assert_eq!(land(&mut a.caster, 3, target, None).await.entries[0].hp, 14);
    land(&mut a.caster, 29, None, Some(GROUND)).await;

    let Reply::RuleInputs(calls) = a.command(Command::TakeRuleInputs).await else {
        panic!("missing cast rule inputs");
    };
    for name in names {
        assert!(calls.contains_key(name), "missing {name}: {calls:?}");
    }
    let input = |rule: &str, skill: i64| {
        calls[rule]
            .iter()
            .find(|args| args[1].field("id") == Some(Value::Int(skill)))
            .unwrap()
    };
    let skill_check = input("skill_check", 1);
    let caster = &skill_check[0];
    assert_eq!(caster.field("id"), Some(Value::Int(a.owner.into())));
    assert_eq!(caster.field("form"), Some(Value::Int(5)));
    assert_eq!(
        caster.field("carried_counts").unwrap().field("9001"),
        Some(Value::Int(1))
    );
    assert_eq!(caster.field("carried_counts").unwrap().field("9008"), None);
    assert_eq!(
        caster
            .field("equipment")
            .unwrap()
            .field("right_hand")
            .unwrap()
            .field("id"),
        Some(Value::Int(9005))
    );
    assert_eq!(skill_check[2].field("id"), Some(Value::Int(a.npc.into())));
    assert_eq!(skill_check[3], Value::Nil);
    let ground = input("skill_check", 29);
    assert_eq!(ground[2], Value::Nil);
    assert_eq!(ground[3].field("x"), Some(Value::Real(GROUND[0].into())));
    assert_eq!(input("skill_flight_speed", 1)[2], Value::Int(73));
    let damage = &calls["skill_damage"][0];
    assert_eq!(damage[2].field("id"), Some(Value::Int(1)));
    assert_eq!(damage[3].field("amount"), Some(Value::Int(-9)));
    assert_eq!(damage[4], Value::enum_name("normal"));
    assert_eq!(damage[5], Value::Int(73));
    assert_eq!(calls["quest_done"][0][1], Value::Int(5));
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_13_derivation_held_slots_and_periodic_fallback() {
    use cs_script::Value;

    let mut a = Arena::with_rules(
        1,
        false,
        false,
        false,
        r#"
rules.status_values = function() return {duration = -0.5, mods = {}} end
rules.status_repeat = function() return "invalid" end
rules.skill_over_time = function() return {ticks = 0, tick = -999, interval = 0.05} end
"#,
        "",
    )
    .await;
    let owner = Some(a.owner);
    a.command(Command::WatchRuleInputs(
        [
            "derive_stats",
            "status_values",
            "status_repeat",
            "skill_over_time",
        ]
        .map(str::to_owned)
        .to_vec(),
    ))
    .await;
    land(&mut a.caster, 102, owner, None).await;
    status_update(&mut a.caster).await;
    land(&mut a.caster, 148, owner, None).await;
    let original = status_update(&mut a.caster).await.set[0].instance;
    land(&mut a.caster, 136, owner, None).await;
    let modified = status_update(&mut a.caster).await;
    assert_eq!(modified.removed, [original]);
    assert_eq!(modified.set[0].total, Some(1.0));

    land(&mut a.caster, 133, owner, None).await;
    assert_eq!(status_update(&mut a.caster).await.set[0].total, Some(2.0));
    a.tick(40).await;
    let dot = world_message(&mut a.caster, |message| match message {
        ServerMessage::SkillEffect(effect) if effect.skill == 133 => Some(effect),
        _ => None,
    })
    .await;
    assert_eq!(dot.entries[0].hp, -12);

    let Reply::RuleInputs(calls) = a.command(Command::TakeRuleInputs).await else {
        panic!("missing status rule inputs");
    };
    let repeat = calls["status_repeat"]
        .iter()
        .find(|args| {
            args[2].field("status") == Some(Value::Int(20))
                && matches!(&args[1], Value::List(held) if !held.is_empty())
        })
        .unwrap();
    let Value::List(held) = &repeat[1] else {
        panic!("held slots must be a list")
    };
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].field("status"), Some(Value::Int(30)));
    assert_eq!(held[0].field("slot"), Some(Value::Int(20)));
    assert_eq!(held[0].field("beneficial"), Some(Value::Bool(true)));
    assert_eq!(repeat[2].field("relation"), Some(Value::enum_name("self")));
    assert_eq!(repeat[3], Value::Bool(false));

    let status_values = calls["status_values"]
        .iter()
        .find(|args| args[2].field("id") == Some(Value::Int(136)))
        .unwrap();
    assert_eq!(status_values[0].field("id"), Some(Value::Int(a.owner.into())));
    assert_eq!(status_values[1].field("id"), Some(Value::Int(a.owner.into())));
    assert_eq!(status_values[3].field("status"), Some(Value::Int(20)));
    assert_eq!(status_values[3].field("duration"), Some(Value::Real(1.0)));

    let derivations = &calls["derive_stats"];
    let active = derivations
        .iter()
        .position(|args| {
            matches!(args[0].field("statuses"), Some(Value::List(statuses))
            if statuses.iter().any(|status| status.field("status") == Some(Value::str("modifier"))))
        })
        .unwrap();
    let baseline = &derivations[active - 1][0];
    let active = &derivations[active][0];
    assert_eq!(baseline.field("statuses"), Some(Value::List(vec![])));
    for field in ["base_stats", "equipment", "character_id", "form", "level", "zone"] {
        assert_eq!(baseline.field(field), active.field(field), "{field}");
    }
    let strength = |value: &Value| {
        value
            .field("stats")
            .unwrap()
            .field("strength")
            .and_then(|strength| strength.as_real())
            .unwrap_or_default()
    };
    assert_eq!(strength(active), strength(baseline) + 5.0);
    let overtime = &calls["skill_over_time"][0];
    assert_eq!(overtime[0].field("id"), Some(Value::Int(a.owner.into())));
    assert_eq!(overtime[1].field("id"), Some(Value::Int(a.owner.into())));
    assert_eq!(overtime[2].field("id"), Some(Value::Int(133)));
    assert_eq!(overtime[3].field("total"), Some(Value::Int(-12)));
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_13_overtime_draws_rng_for_each_application_once() {
    let rules = r#"
rules.relation = function(a, b)
    if a.id == b.id then return "self" end
    return if b.kind == "player" then "friend" else "enemy"
end
rules.skill_over_time = function(caster, target, skill, effect, rng)
    assert(skill.id == 147 and caster.id ~= nil and target.id ~= nil and effect.total == -2)
    return {ticks = 2, tick = -rng:int(1, 40), interval = 0.05}
end
"#;
    let mut previous = None;
    for _ in 0..2 {
        let mut a = Arena::with_rules(1, false, false, false, rules, "").await;
        a.command(Command::WatchRuleInputs(vec!["skill_over_time".into()]))
            .await;
        let applied = land(&mut a.caster, 147, None, None).await;
        assert_eq!(applied.entries.len(), 2);
        a.tick(2).await;
        let mut changes = BTreeMap::<EntityId, Vec<i32>>::new();
        for _ in 0..4 {
            let tick = effect(&mut a.caster, applied.cast).await;
            let hit = &tick.entries[0];
            changes.entry(hit.target).or_default().push(hit.hp);
        }
        assert_eq!(changes.len(), 2);
        assert!(changes.values().all(|hits| hits.len() == 2 && hits[0] == hits[1]));
        assert_ne!(changes[&a.owner], changes[&a.peer]);
        let current = (
            changes.remove(&a.owner).unwrap(),
            changes.remove(&a.peer).unwrap(),
        );
        if let Some(previous) = previous {
            assert_eq!(current, previous);
        }
        previous = Some(current);
        let Reply::RuleInputs(calls) = a.command(Command::TakeRuleInputs).await else {
            panic!("missing periodic rule inputs");
        };
        assert_eq!(calls["skill_over_time"].len(), 2);
        a.server.shutdown().await.unwrap();
    }
}

const HOME_BINDS: &str = "
[[bind]]
id = 1
nation = 2
position = [6.0, 0.0, 4.0]
heading = 0.0
radius = 0.0
[[bind]]
id = 2
nation = 1
position = [7.0, 0.0, 6.0]
heading = 0.0
radius = 0.25
[[bind]]
id = 3
nation = 1
position = [24.0, 0.0, 24.0]
heading = 0.0
radius = 0.0
";

#[tokio::test]
async fn t_sks_13_warp_home_uses_centres_and_falls_back_before_displacement() {
    use cs_script::Value;
    let mut a = Arena::configured(
        1,
        false,
        false,
        false,
        Some(false),
        ArenaExtras {
            binds: HOME_BINDS,
            rules: r#"
rules.warp_home = function(character, rng)
    local start = character.home.start
    local bind = character.home.bind
    assert(start.zone == 1 and start.x == 6 and start.z == 4)
    assert(bind.zone == 1 and bind.x == 7 and bind.z == 6)
    if character.position[1] == 6 then
        return {zone = bind.zone, point = {x = bind.x + rng:int(1, 1), z = bind.z}}
    end
    if character.position[1] == 8 then
        return {zone = start.zone, point = {x = start.x + 3, z = start.z}}
    end
    return {zone = 0, point = bind}
end
"#,
            ..ArenaExtras::default()
        },
    )
    .await;
    a.command(Command::WatchRuleInputs(vec!["warp_home".into()]))
        .await;
    land(&mut a.caster, 202, None, None).await;
    assert_eq!(teleport(&mut a.caster).await, [8.0, 0.0, 6.0]);
    land(&mut a.caster, 202, None, None).await;
    assert_eq!(teleport(&mut a.caster).await, [9.0, 0.0, 4.0]);
    land(&mut a.caster, 202, None, None).await;
    let [x, _, z] = teleport(&mut a.caster).await;
    assert!((x - 7.0).hypot(z - 6.0) <= 0.251);
    let Reply::RuleInputs(calls) = a.command(Command::TakeRuleInputs).await else {
        panic!("missing warp inputs");
    };
    assert_eq!(calls["warp_home"].len(), 3);
    let home = calls["warp_home"][0][0].field("home").unwrap();
    assert_eq!(home.field("start").unwrap().field("x"), Some(Value::Real(6.0)));
    assert_eq!(home.field("bind").unwrap().field("z"), Some(Value::Real(6.0)));
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_13_resurrection_rules_share_the_death_and_use_defaults_on_invalid_output() {
    use cs_script::Value;
    let mut a = Arena::configured(
        1,
        false,
        false,
        false,
        Some(false),
        ArenaExtras {
            rules: r#"
rules.resurrect_experience = function(target)
    assert(target.last_death.source_kind == "player")
    return "invalid"
end
rules.resurrect_vitals = function(target, caster, skill, effect)
    assert(target.last_death.experience_loss == 20 and target.id ~= caster.id)
    assert(skill.id == 201 and effect.hp_percent == 25)
    return {hp = -1, mp = 0, experience = 0}
end
"#,
            ..ArenaExtras::default()
        },
    )
    .await;
    a.command(Command::WatchRuleInputs(vec![
        "resurrect_experience".into(),
        "resurrect_vitals".into(),
        "experience_gain".into(),
    ]))
    .await;
    assert_eq!(
        land(&mut a.caster, 221, Some(a.peer), None).await.entries[0].hp,
        -100
    );
    let hit = land(&mut a.caster, 201, Some(a.peer), None).await;
    assert_eq!(hit.entries[0].hp, 25);
    let respawn = world_message(&mut a.observer, |message| match message {
        ServerMessage::Respawn(respawn) => Some(respawn),
        _ => None,
    })
    .await;
    assert_eq!((respawn.hp, respawn.mp), (25, 10));
    let experience = world_message(&mut a.observer, |message| match message {
        ServerMessage::SelfStats(stats) => Some(stats.experience),
        _ => None,
    })
    .await;
    assert_eq!(experience, 60);
    let Reply::RuleInputs(calls) = a.command(Command::TakeRuleInputs).await else {
        panic!("missing resurrection inputs");
    };
    let gains = &calls["experience_gain"];
    assert_eq!(gains.len(), 1);
    assert_eq!(gains[0][1].as_int(), Some(10));
    let vitals = &calls["resurrect_vitals"][0];
    let eligibility = &calls["resurrect_experience"][0];
    assert_eq!(vitals[0], eligibility[0]);
    assert_eq!(vitals[0].field("hp"), Some(Value::Int(0)));
    let death = vitals[0].field("last_death").unwrap();
    assert_eq!(death.field("experience_loss"), Some(Value::Int(20)));
    assert_eq!(death.field("source_kind"), Some(Value::enum_name("player")));
    assert_eq!(vitals[1].field("id"), Some(Value::Int(a.owner.into())));
    assert_eq!(vitals[2].field("id"), Some(Value::Int(201)));
    assert_eq!(vitals[3].field("hp_percent"), Some(Value::Int(25)));
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_sks_15_party_status_layers_expiry_cure_and_death() {
    use cs_bot::proto::{PartyAnswer, PartyInvite};
    let mut a = Arena::wave_b(false).await;
    a.caster
        .party_invite(PartyInvite {
            name: "Observer".into(),
        })
        .unwrap();
    let invite = world_message(&mut a.observer, |msg| match msg {
        ServerMessage::PartyInvited(invite) => Some(invite),
        _ => None,
    })
    .await;
    assert_eq!(invite.from, a.character.0);
    a.observer
        .party_answer(PartyAnswer {
            from: invite.from,
            accept: true,
            blocked: false,
        })
        .unwrap();
    for bot in [&mut a.caster, &mut a.observer] {
        world_message(bot, |msg| {
            matches!(msg, ServerMessage::PartyInfo(_)).then_some(())
        })
        .await;
        for expected in [a.character, a.observer_character] {
            let member = world_message(bot, |msg| match msg {
                ServerMessage::PartyMember(m) => Some(m.member.id),
                _ => None,
            })
            .await;
            assert_eq!(member, expected.0);
        }
    }

    async fn layer(bot: &mut Bot, member: CharId, kind: u8, on: bool) {
        let status = world_message(bot, |msg| match msg {
            ServerMessage::PartyStatus(s) => Some(s),
            _ => None,
        })
        .await;
        assert_eq!((status.member, status.kind, status.on), (member.0, kind, on));
    }

    own_status(&mut a.caster, 212, a.owner).await;
    zone_barrier(&mut a.observer, a.npc, |msg| {
        matches!(msg, ServerMessage::PartyStatus(_))
    })
    .await;
    let timed = own_status(&mut a.caster, 210, a.owner).await;
    layer(&mut a.observer, a.character, 2, true).await;
    zone_barrier(&mut a.caster, a.npc, |msg| {
        matches!(msg, ServerMessage::PartyStatus(_))
    })
    .await;
    let ailment = own_status(&mut a.caster, 213, a.owner).await;
    layer(&mut a.observer, a.character, 1, true).await;
    a.tick(10).await;
    assert_eq!(status_update(&mut a.caster).await.removed, [ailment.instance]);
    layer(&mut a.observer, a.character, 1, false).await;
    land(&mut a.caster, 200, Some(a.owner), None).await;
    assert_eq!(status_update(&mut a.caster).await.removed, [timed.instance]);
    layer(&mut a.observer, a.character, 2, false).await;

    own_status(&mut a.caster, 210, a.owner).await;
    layer(&mut a.observer, a.character, 2, true).await;
    a.command(Command::Kill(a.owner)).await;
    layer(&mut a.observer, a.character, 2, false).await;
    session_barrier(&mut a.caster, |msg| matches!(msg, ServerMessage::PartyStatus(_))).await;
    a.server.shutdown().await.unwrap();
}
