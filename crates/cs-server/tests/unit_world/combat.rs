//! Swings, regeneration, the selected target, immunity, who may strike whom, the damage list
//! and the presentation duties (specs/43 §4, §7, §12).

use cs_bot::LeaveAnswer;
use cs_bot::proto::{
    AttackKind, AttackOutcome, AttackResult, ClientMessage, Emote, EntityDespawnReason, Posture, SkillCast,
    SkillCode,
    entity_state_bits::{DEAD, PROTECTED, SITTING},
};

use cs_script::Value;

use super::*;

/// The rule script of the socket suite's strike tests: grades and damage by the target's
/// template and vitals, with one random draw in `hit_chance` and one in `damage`.
const SCRIPT: &str = include_str!("../zone/combat.luau");

/// The socket suite's combat zone: nine templates around (6, 5), template 1 (body radius 2.5)
/// at (10, 4), template 9 at (16.25, 4) and a warp to zone 2 at (8.5, 4).
fn combat(rules: &str) -> Content {
    Content::new()
        .part("interest", "region_size = 8.0\nradius = 1\n")
        .part(
            "combat",
            "radius_share = 0.5\nplayer_radius = 0.5\nreach_slack = 0.25\n",
        )
        .part("npc", "damage_list_size = 4\n")
        .part("regen", "interval = 60.0\n")
        .rules(rules)
        .templates(include_str!("../zone/combat_npcs.toml"))
        .combat(include_str!("../zone/combat_rows.toml"))
        .file(
            "zones/synthetic.cszsrv",
            include_str!("../zone/combat_spawns.toml"),
        )
}

/// Every strike hits for 10 hp.
const TEN_HP: &str = r#"
return {
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 10, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
    regen = function() return {hp = 0, mp = 0} end,
}
"#;

fn hits(messages: &[ServerMessage]) -> Vec<AttackResult> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::AttackResult(hit) => Some(hit.clone()),
            _ => None,
        })
        .collect()
}

/// WLD-031: each swing calls `hit_chance` and `damage` with the zone's seeded random source,
/// applies the damage and sends `AttackResult` to the interested players; a monster's strike
/// goes through the same rules.
#[tokio::test]
async fn wld_031_swings_call_the_rules_with_the_seeded_source_and_report_to_interested_players() {
    let _timed = Timed::start("wld_031");
    let mut arena = Arena::start(
        combat(SCRIPT),
        &[player("Duellist", 6.375, 4.0), player("Watcher", 6.375, 4.5)],
    )
    .await;
    let (attacker, target) = (arena.ids[0], arena.npcs[&1]);
    // The zone's source: each strike draws once in `hit_chance` and once in `damage`. The
    // second strike's damage is 10 + floor(3 × its draw).
    let rng = cs_script::Rng::seeded(9684 ^ (u64::from(WORLD) << 16) ^ 1);
    let draws: Vec<f64> = (0..4).map(|_| rng.real()).collect();
    let drawn = 10 + (draws[3] * 3.0) as u32;
    let expected = [
        (AttackOutcome::Miss, 0, 100),
        (AttackOutcome::Hit, drawn, 100 - drawn as u8),
        (AttackOutcome::Critical, 20, 80 - drawn as u8),
        (AttackOutcome::Hit, 5, 75 - drawn as u8),
    ];
    arena.bots[0].attack_start(target).unwrap();
    let mut swings = Vec::new();
    for (grade, loss, pct) in expected {
        // The first swing while the `AttackStart` is handled (WLD-080, Q-2553), then one each
        // attack interval of 0.4 s.
        if !swings.is_empty() {
            arena.tick(8).await;
        }
        let own = hits(&arena.messages(0).await);
        assert_eq!(own.len(), 1, "{own:?}");
        assert_eq!(
            (own[0].attacker, own[0].target, own[0].kind),
            (attacker, target, Some(AttackKind::Strike))
        );
        assert_eq!(
            (own[0].result, own[0].damage, own[0].target_hp_pct),
            (grade, loss, pct)
        );
        // The watcher beside the attacker is sent the same result.
        assert_eq!(hits(&arena.messages(1).await), own);
        swings.push(arena.selection(0).await.2.unwrap());
    }
    assert!(swings.windows(2).all(|pair| pair[1] - pair[0] == 8), "{swings:?}");
    // The damage is applied: the miss took 1 mp, the three hits their hp.
    let vitals = arena.vitals(1).await;
    assert_eq!((vitals.hp, vitals.mp), (75 - drawn, 9));

    // A monster's strike on a player: the script's 500 hp and 12 mp for template 7.
    arena.bots[0].attack_stop().unwrap();
    arena.messages(0).await;
    arena.npc_strike(arena.npcs[&7], arena.ids[1]).await;
    let seen = hits(&arena.messages(0).await);
    assert_eq!(seen.len(), 1);
    assert_eq!(
        (
            seen[0].attacker,
            seen[0].target,
            seen[0].damage,
            seen[0].target_hp_pct
        ),
        (arena.npcs[&7], arena.ids[1], 100, 0)
    );
    assert_eq!(arena.player_vitals(1).await.0, 0);
    arena.stop().await;
}

/// WLD-030 (Q-1753): a repeated `AttackStart` on the target already under auto-attack changes
/// nothing: no message, no swing, and the next swing stays one attack interval (0.4 s, 8 ticks)
/// after the last. The first swing falls while the first `AttackStart` is handled (WLD-080,
/// Q-2553).
#[tokio::test]
async fn wld_030_q_1753_a_repeated_attack_start_keeps_the_swing_interval() {
    let _timed = Timed::start("wld_030_repeat");
    let mut arena = Arena::start(combat(SCRIPT), &[player("Duellist", 6.375, 4.0)]).await;
    let target = arena.npcs[&1];
    arena.bots[0].attack_start(target).unwrap();
    assert_eq!(hits(&arena.messages(0).await).len(), 1);
    let first = arena.selection(0).await.2.unwrap();
    arena.tick(3).await;
    assert!(hits(&arena.messages(0).await).is_empty());

    // The repeat, three ticks after the first swing.
    arena.bots[0].attack_start(target).unwrap();
    let after = arena.messages(0).await;
    assert!(after.is_empty(), "{after:?}");
    assert_eq!(arena.selection(0).await, (Some(target), true, Some(first)));

    // Seven ticks after the first swing: none yet; the eighth swings.
    arena.tick(4).await;
    assert!(hits(&arena.messages(0).await).is_empty());
    arena.tick(1).await;
    assert_eq!(hits(&arena.messages(0).await).len(), 1);
    assert_eq!(arena.selection(0).await.2, Some(first + 8));
    arena.stop().await;
}

/// Each strike takes 10 hp; its grade and the result `attack_result` reports for it follow the
/// target's hp before the strike.
const REPORTED_RULES: &str = r#"
local plan = {
    [100] = {"critical", "miss"},
    [90] = {"normal", "critical"},
    [80] = {"normal", "block"},
    [70] = {"critical", "hit"},
}
return {
    hit_chance = function(attacker, target) return plan[target.hp][1] end,
    damage = function() return {hp = 10, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
    attack_result = function(attacker, target, action, grade, hp_lost)
        assert(grade == plan[target.hp][1] and hp_lost == 10)
        return plan[target.hp][2]
    end,
    regen = function() return {hp = 0, mp = 0} end,
}
"#;

/// WLD-031, WLD-081: `AttackResult` carries the result `attack_result` names, whatever the grade:
/// `miss` for a critical strike that took 10 hp, `critical` and `block` for normal ones, `hit`
/// for a critical one; the hp taken stays applied.
#[tokio::test]
async fn wld_081_attack_result_names_the_reported_result_whatever_the_grade() {
    let _timed = Timed::start("wld_081_reported");
    let mut arena = Arena::start(combat(REPORTED_RULES), &[player("Duellist", 6.375, 4.0)]).await;
    let target = arena.npcs[&1];
    arena.bots[0].attack_start(target).unwrap();
    // The first strike falls while the `AttackStart` is handled (WLD-080, Q-2553).
    let mut seen = hits(&arena.messages(0).await);
    for _ in 0..400 {
        arena.tick(1).await;
        seen.extend(hits(&arena.messages(0).await));
        if seen.len() == 4 {
            break;
        }
    }
    let seen: Vec<_> = seen
        .iter()
        .map(|hit| (hit.target, hit.result, hit.damage))
        .collect();
    assert_eq!(
        seen,
        [
            (target, AttackOutcome::Miss, 10),
            (target, AttackOutcome::Critical, 10),
            (target, AttackOutcome::Block, 10),
            (target, AttackOutcome::Hit, 10),
        ]
    );
    assert_eq!(arena.vitals(1).await.hp, 60);
    arena.stop().await;
}

const REGEN_RULES: &str = r#"
return {
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 10, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
    regen = function(entity, context)
        if entity.kind ~= "player" then return {hp = 0, mp = 0} end
        assert(context.posture == entity.posture)
        local amounts = { standing = 1, moving = 2, sitting = 3 }
        return {hp = amounts[context.posture] + (if context.in_combat then 10 else 0), mp = 2}
    end,
}
"#;

fn regen_content(regen: &str) -> Content {
    Content::new()
        .part("regen", regen)
        .rules(REGEN_RULES)
        .templates(&rows(&[(1, "nation = 2")]))
        .combat(&rows(&[(1, "aggression = 'peaceful'")]))
        .zone(&spawns(&[(1, 5.0, 4.0)]))
}

fn hurt(name: &str, hp: u32, mp: u32) -> Player<'_> {
    let mut hurt = player(name, 6.0, 4.0);
    (hurt.state.hp, hurt.state.mp) = (hp, mp);
    hurt
}

/// WLD-033: every `regen.interval` the rule `regen(entity, in_combat)` gives the hp and mp
/// to add.
#[tokio::test]
async fn wld_033_regen_rule_runs_every_interval_with_the_combat_flag_and_adds_hp_and_mp() {
    let _timed = Timed::start("wld_033");
    let arena = Arena::start(regen_content("interval = 0.5\n"), &[hurt("Mender", 50, 10)]).await;
    // Half a second is ten ticks.
    arena.tick(9).await;
    assert_eq!(arena.player_vitals(0).await, (50, 10, 0));
    arena.tick(1).await;
    assert_eq!(arena.player_vitals(0).await, (51, 12, 0));
    arena.tick(10).await;
    assert_eq!(arena.player_vitals(0).await, (52, 14, 0));
    // After a strike the rule is told the player is in combat.
    arena.tick(9).await;
    arena.strike(0, 1).await;
    arena.tick(1).await;
    assert_eq!(arena.player_vitals(0).await, (63, 16, 0));
    arena.stop().await;
}

/// WLD-033, WLD-078: player regen keeps its own `regen.interval` when NPC regen runs on a
/// longer `regen.npc_interval`.
#[tokio::test]
async fn wld_033_player_regen_runs_on_its_interval_when_npc_regen_is_not_due() {
    let _timed = Timed::start("wld_033_own_interval");
    let arena = Arena::start(
        regen_content("interval = 0.5\nnpc_interval = 60.0\n"),
        &[hurt("Mender", 50, 10)],
    )
    .await;
    arena.tick(10).await;
    assert_eq!(arena.player_vitals(0).await, (51, 12, 0));
    arena.tick(10).await;
    assert_eq!(arena.player_vitals(0).await, (52, 14, 0));
    arena.stop().await;
}

/// Strikes take 10 hp; NPC regen gives 5 hp, player regen nothing.
const NPC_REGEN_RULES: &str = r#"
return {
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 10, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
    regen = function(entity)
        if entity.kind == "player" then return {hp = 0, mp = 0} end
        return {hp = 5, mp = 0}
    end,
}
"#;

/// WLD-033: only a live NPC below its maxima is regenerated: through a `regen.npc_interval` a
/// hurt NPC gains what `regen` gives while a corpse beside it keeps hp 0.
#[tokio::test]
async fn wld_033_npc_regen_passes_over_a_corpse() {
    let _timed = Timed::start("wld_033_corpse");
    let content = Content::new()
        .part("regen", "interval = 600.0\nnpc_interval = 0.5\n")
        .part("npc", "corpse_time = 60.0\n")
        .rules(NPC_REGEN_RULES)
        .templates(&rows(&[(1, "nation = 2"), (2, "nation = 2")]))
        .combat(&rows(&[
            (1, "aggression = 'peaceful'\nhp_max = 10"),
            (2, "aggression = 'peaceful'\nhp_max = 30"),
        ]))
        .zone(
            "[[spawn]]\ntemplate = 1\nposition = [5.0, 0.0, 4.0]\nrespawn = 600.0\n\
             [[spawn]]\ntemplate = 2\nposition = [7.0, 0.0, 4.0]\nrespawn = 600.0\n",
        );
    let mut arena = Arena::start(content, &[player("Reaper", 6.0, 4.0)]).await;
    arena.strike(0, 1).await;
    arena.strike(0, 2).await;
    let struck: Vec<_> = hits(&arena.messages(0).await)
        .iter()
        .map(|hit| (hit.target, hit.damage, hit.target_hp_pct))
        .collect();
    assert_eq!(struck, [(arena.npcs[&1], 10, 0), (arena.npcs[&2], 10, 66)]);
    // Half a second is ten ticks: one NPC regen.
    arena.tick(10).await;
    assert_eq!(arena.vitals(2).await.hp, 25);
    assert_eq!(arena.brain(1).await.state, "dead");
    assert_eq!(arena.vitals(1).await.hp, 0);
    arena.stop().await;
}

/// WLD-098, Q-1724: the regen rule is told a player is in combat while less than
/// `regen.combat_window` has passed since its last strike: the regen ten ticks after a strike
/// sees it in combat under a window of eleven ticks and not under one of ten or nine.
#[tokio::test]
async fn wld_098_q_1724_the_combat_window_excludes_its_end() {
    let _timed = Timed::start("wld_098_window");
    let mut seen = Vec::new();
    for window in ["0.45", "0.5", "0.55"] {
        let arena = Arena::start(
            regen_content(&format!("interval = 0.5\ncombat_window = {window}\n")),
            &[hurt("Mender", 50, 10)],
        )
        .await;
        arena.tick(10).await;
        assert_eq!(arena.player_vitals(0).await, (51, 12, 0));
        arena.strike(0, 1).await;
        arena.tick(10).await;
        seen.push((window, arena.player_vitals(0).await.0));
        arena.stop().await;
    }
    assert_eq!(seen, [("0.45", 52), ("0.5", 52), ("0.55", 62)]);
}

/// [`REGEN_RULES`] with a quick swing in reach of the NPC beside the player.
const SWING_REGEN_RULES: &str = r#"
local rules = (function() REGEN end)()
rules.derive_stats = function()
    return {hp_max = 100, mp_max = 50, attack_interval = 0.25, attack_reach = 2}
end
return rules
"#;

/// WLD-098, Q-1724: a window of 0 never sets the combat flag. An auto-attack swing and the regen
/// run in the same tick: the regen sees the swing as in combat under a window of one tick and
/// not under one of 0. A first swing in reach falls while the `AttackStart` is handled (WLD-080,
/// Q-2553), so the NPC is out of reach then, and back in reach for the next tick.
#[tokio::test]
async fn wld_098_q_1724_a_window_of_0_never_sets_the_combat_flag() {
    let _timed = Timed::start("wld_098_window_0");
    let rules = SWING_REGEN_RULES.replace("REGEN", REGEN_RULES);
    let mut seen = Vec::new();
    for window in ["0", "0.05"] {
        let mut arena = Arena::start(
            regen_content(&format!("interval = 0.05\ncombat_window = {window}\n")).rules(&rules),
            &[hurt("Swinger", 50, 10)],
        )
        .await;
        let npc = arena.npcs[&1];
        arena.apply(Command::MoveNpc(npc, [12.0, 0.0, 4.0])).await;
        arena.bots[0].attack_start(npc).unwrap();
        arena.messages(0).await;
        let (_, attacking, swung) = arena.selection(0).await;
        assert_eq!((attacking, swung), (true, None));
        arena.apply(Command::MoveNpc(npc, [5.0, 0.0, 4.0])).await;
        arena.tick(1).await;
        let (_, _, swung) = arena.selection(0).await;
        assert_eq!(swung, Some(1), "the swing runs in the regen's tick");
        seen.push((window, arena.player_vitals(0).await.0));
        arena.stop().await;
    }
    assert_eq!(seen, [("0", 51), ("0.05", 61)]);
}

/// WLD-098: each live player gains what `regen` gives, capped at its maxima, not while
/// protected (`regen.pause_protected`); the rule's context says whether it stands, moves or
/// sits and whether it struck or was struck within `regen.combat_window`.
#[tokio::test]
async fn wld_098_player_regen_is_capped_pauses_while_protected_and_tells_posture_and_combat() {
    let _timed = Timed::start("wld_098");
    let mut arena = Arena::start(
        regen_content("interval = 0.05\ncombat_window = 0.2\n"),
        &[hurt("Mender", 50, 49), hurt("Hale", 100, 50)],
    )
    .await;
    let hp = async |arena: &Arena| arena.player_vitals(0).await.0;
    // Standing, every tick: +1 hp; the 2 mp stop at the 50 mp maximum.
    arena.tick(1).await;
    assert_eq!(arena.player_vitals(0).await, (51, 50, 0));
    assert_eq!(arena.player_vitals(1).await, (100, 50, 0));
    // Protected: nothing.
    arena.apply(Command::Protect(arena.ids[0], true)).await;
    arena.tick(3).await;
    assert_eq!(arena.player_vitals(0).await, (51, 50, PROTECTED));
    arena.apply(Command::Protect(arena.ids[0], false)).await;
    // Moving: +2. Standing again: +1. Sitting: +3.
    arena.walk(0, [6.0, 0.0, 4.0], 1, MoveMode::Run).await;
    arena.tick(1).await;
    assert_eq!(hp(&arena).await, 53);
    arena.walk(0, [6.0, 0.0, 4.0], 2, MoveMode::Stop).await;
    arena.tick(1).await;
    assert_eq!(hp(&arena).await, 54);
    arena.bots[0]
        .send(ClientMessage::Posture(Posture { sitting: true }))
        .unwrap();
    arena.messages(0).await;
    arena.tick(1).await;
    assert_eq!(hp(&arena).await, 57);
    // Struck (−10, and it stands up): in combat for the next tick, +11.
    arena.npc_strike(arena.npcs[&1], arena.ids[0]).await;
    assert_eq!(hp(&arena).await, 47);
    arena.tick(1).await;
    assert_eq!(hp(&arena).await, 58);
    // Well after the 0.2 s window: +1 a tick again.
    arena.tick(8).await;
    let before = hp(&arena).await;
    arena.tick(1).await;
    assert_eq!(hp(&arena).await, before + 1);
    arena.stop().await;
}

/// Every strike misses; regen gives 1 hp standing and 3 hp sitting each interval.
const MISS_RULES: &str = r#"
return {
    hit_chance = function() return "miss" end,
    damage = function() return {hp = 0, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
    regen = function(entity, context)
        if entity.kind ~= "player" then return {hp = 0, mp = 0} end
        local amounts = { standing = 1, moving = 2, sitting = 3 }
        return {hp = amounts[context.posture], mp = 0}
    end,
}
"#;

/// T-WLD-SIT-01 (WLD-081 step 6, HUD-092, Q-1609): a sitting player struck by a monster strike
/// graded `miss` is stood up: `EntityState` without `sitting` follows `AttackResult { miss }`,
/// and the next regen tick uses the standing amount. With `combat.stand_on_miss = false` a miss
/// leaves it sitting.
#[tokio::test]
async fn t_wld_sit_01_q_1609_a_missed_strike_stands_a_sitting_player() {
    let _timed = Timed::start("t_wld_sit_01");
    for stand_on_miss in [true, false] {
        let content = Content::new()
            .part("regen", "interval = 0.05\n")
            .part("combat", &format!("stand_on_miss = {stand_on_miss}\n"))
            .rules(MISS_RULES)
            .templates(&rows(&[(1, "nation = 2")]))
            .combat(&rows(&[(1, "aggression = 'peaceful'")]))
            .zone(&spawns(&[(1, 5.0, 4.0)]));
        let mut arena = Arena::start(content, &[hurt("Sitter", 50, 10)]).await;
        let (me, monster) = (arena.ids[0], arena.npcs[&1]);
        arena.bots[0]
            .send(ClientMessage::Posture(Posture { sitting: true }))
            .unwrap();
        arena.messages(0).await;
        arena.tick(1).await;
        assert_eq!(arena.player_vitals(0).await, (53, 10, SITTING));

        arena.npc_strike(monster, me).await;
        let seen = arena.messages(0).await;
        let miss = seen
            .iter()
            .position(|message| {
                matches!(message, ServerMessage::AttackResult(hit)
                    if hit.attacker == monster && hit.target == me && hit.result == AttackOutcome::Miss)
            })
            .unwrap_or_else(|| panic!("no miss: {seen:?}"));
        let stood = seen.iter().skip(miss).any(|message| {
            matches!(message, ServerMessage::EntityState(state) if state.id == me && state.state & SITTING == 0)
        });
        assert_eq!(stood, stand_on_miss, "{seen:?}");
        arena.tick(1).await;
        let expected = if stand_on_miss {
            (54, 10, 0)
        } else {
            (56, 10, SITTING)
        };
        assert_eq!(arena.player_vitals(0).await, expected);
        arena.stop().await;
    }
}

/// WLD-081 step 6 (Q-1609): a missed strike on a player who is already standing changes no
/// posture and no hp, so the player is sent no `EntityState` for itself or the striker.
#[tokio::test]
async fn wld_081_a_missed_strike_on_a_standing_player_sends_no_state() {
    let _timed = Timed::start("wld_081_standing");
    let content = Content::new()
        .part("combat", "stand_on_miss = true\n")
        .rules(MISS_RULES)
        .templates(&rows(&[(1, "nation = 2")]))
        .combat(&rows(&[(1, "aggression = 'peaceful'")]))
        .zone(&spawns(&[(1, 5.0, 4.0)]));
    let mut arena = Arena::start(content, &[hurt("Stander", 50, 10)]).await;
    let (me, monster) = (arena.ids[0], arena.npcs[&1]);
    arena.messages(0).await;
    arena.npc_strike(monster, me).await;
    let seen = arena.messages(0).await;
    assert!(
        seen.iter()
            .any(|message| matches!(message, ServerMessage::AttackResult(hit)
            if hit.attacker == monster && hit.target == me && hit.result == AttackOutcome::Miss)),
        "{seen:?}"
    );
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::EntityState(state)
                if state.id == me || state.id == monster)),
        "{seen:?}"
    );
    assert_eq!(arena.player_vitals(0).await, (50, 10, 0));
    arena.stop().await;
}

/// Strikes for 10 hp; `strike_allowed` refuses an attacker or a target on a 411 area, and a
/// nation-1 target on a 431 area.
const SAFE_RULES: &str = r#"
local function within(view, code)
    for _, other in ipairs(view.areas or {}) do
        if other == code then return true end
    end
    return false
end
return {
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 10, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
    regen = function() return {hp = 0, mp = 0} end,
    strike_allowed = function(attacker, target, skill)
        if within(attacker, 411) or within(target, 411) then return false end
        return not (within(target, 431) and target.nation == 1)
    end,
}
"#;

/// WLD-110 `areas`, ZON-101 `[[area]]`, ZON-062, WAR-120 `skill` (Q-1604) on a
/// synthetic zone: the server file's `[[area]]` rows reach the rule views after the client
/// zone's `AREA` codes, and `strike_allowed` sees `skill = false` for a basic strike. A nation-2
/// player on a 411 area cannot strike a nation-1 player 3 m away (no `AttackResult`, hp kept);
/// one just outside it can. A nation-1 target on a 431 area is not struck; a nation-2 target on
/// it is.
#[tokio::test]
async fn wld_110_q_1604_server_areas_reach_strike_allowed() {
    use cs_formats::zone::{Area, AreaAction, AreaShape, Rect};
    let _timed = Timed::start("wld_110_areas");
    let client_area = Area {
        shape: AreaShape::Rectangle(Rect {
            min: [0.0, 0.0],
            max: [30.0, 30.0],
        }),
        action: AreaAction::None,
        code: 5,
        colour: 0,
        timing: [0.0; 3],
        keep_effect: false,
        text: String::new(),
    };
    let zone = "[[area]]\ncode = 411\nrect = [20.0, 20.0, 24.0, 24.0]\n\
                [[area]]\ncode = 431\nrect = [40.0, 40.0, 44.0, 44.0]\n";
    // Zone 1 lets players of other nations strike one another (WAR-006).
    let zones = String::from_utf8(
        cs_testdata::build_files()
            .unwrap()
            .remove("tables/zones.toml")
            .unwrap(),
    )
    .unwrap()
    .replace("id = 1", "id = 1\nhostility = 1");
    let content = Content::new()
        .file(
            "tables/hostility.toml",
            "[[row]]\nid = 1\nplayers = 'other_nation'\n",
        )
        .file("tables/zones.toml", &zones)
        .rules(SAFE_RULES)
        .zone(zone)
        .areas(vec![client_area]);
    let mut arena = Arena::start(
        content,
        &[
            player("Inside", 22.0, 22.0).nation(2),
            player("Victim", 22.0, 25.0),
            player("Outside", 22.0, 27.0).nation(2),
            player("Guarded", 42.0, 42.0),
            player("Exposed", 42.5, 42.0).nation(2),
        ],
    )
    .await;
    let ids = arena.ids.clone();
    let view =
        async |arena: &Arena, player: usize| match arena.command(Command::RuleEntity(ids[player])).await {
            Some(Reply::RuleEntity(view)) => view,
            other => panic!("{other:?}"),
        };
    let codes = |list: &[i64]| Some(Value::List(list.iter().map(|&code| Value::Int(code)).collect()));
    assert_eq!(view(&arena, 0).await.field("areas"), codes(&[5, 411]));
    assert_eq!(view(&arena, 1).await.field("areas"), codes(&[5]));
    assert_eq!(view(&arena, 3).await.field("areas"), codes(&[431]));

    arena
        .apply(Command::WatchRuleInputs(vec!["strike_allowed".into()]))
        .await;
    let strike = async |arena: &mut Arena, attacker: usize, target: usize| {
        arena
            .apply(Command::Strike {
                attacker: ids[attacker],
                target: ids[target],
            })
            .await;
        let mut seen = hits(&arena.messages(target).await);
        seen.retain(|hit| hit.attacker == ids[attacker] && hit.target == ids[target]);
        seen
    };
    // From the 411 area: refused, nothing sent, hp kept.
    assert_eq!(strike(&mut arena, 0, 1).await, []);
    arena.tick(100).await;
    assert_eq!(arena.player_vitals(1).await.0, 100);
    // From just outside it: the strike lands.
    let landed = strike(&mut arena, 2, 1).await;
    assert_eq!((landed.len(), landed[0].damage), (1, 10), "{landed:?}");
    assert_eq!(arena.player_vitals(1).await.0, 90);
    // A nation-1 target on the 431 area is not struck; a nation-2 target on it is.
    assert_eq!(strike(&mut arena, 2, 3).await, []);
    assert_eq!(arena.player_vitals(3).await.0, 100);
    let landed = strike(&mut arena, 3, 4).await;
    assert_eq!(landed.len(), 1, "{landed:?}");
    assert_eq!(arena.player_vitals(4).await.0, 90);

    let Some(Reply::RuleInputs(inputs)) = arena.command(Command::TakeRuleInputs).await else {
        unreachable!()
    };
    let calls = &inputs["strike_allowed"];
    assert_eq!(calls.len(), 4);
    assert!(
        calls.iter().all(|args| args[2] == Value::Bool(false)),
        "{calls:?}"
    );
    arena.stop().await;
}

/// WLD-035: `Target` sets the selection inside the interest area and clears it otherwise;
/// `AttackStart` sets it and turns auto-attack on when the strike is allowed; auto-attack
/// turns off on `AttackStop`, another `Target`, the target's death or despawn, and when the
/// strike stops being allowed; the selection clears when its entity despawns or leaves the
/// interest area and on a zone change.
#[tokio::test]
async fn wld_035_selection_and_auto_attack_set_and_clear_on_the_listed_events() {
    let _timed = Timed::start("wld_035");
    let mut arena = Arena::start(combat(SCRIPT), &[player("Selector", 8.1, 4.0)]).await;
    let (distant, near) = (arena.npcs[&9], arena.npcs[&4]);
    let selected = async |arena: &mut Arena| {
        arena.messages(0).await;
        let (selected, attacking, _) = arena.selection(0).await;
        (selected, attacking)
    };

    arena.bots[0].attack_start(distant).unwrap();
    arena.bots[0].target(Some(distant)).unwrap();
    assert_eq!(selected(&mut arena).await, (Some(distant), true));
    // A target that may not be struck (not attackable) is ignored.
    arena.bots[0].attack_start(arena.npcs[&2]).unwrap();
    assert_eq!(selected(&mut arena).await, (Some(distant), true));
    arena.bots[0].attack_stop().unwrap();
    assert_eq!(selected(&mut arena).await, (Some(distant), false));

    // `Target` naming another entity, none, or one outside the interest area.
    for (request, expected) in [(Some(near), Some(near)), (None, None), (Some(0xffff), None)] {
        arena.bots[0].attack_start(distant).unwrap();
        arena.bots[0].target(request).unwrap();
        assert_eq!(selected(&mut arena).await, (expected, false));
    }

    // The target leaves the interest area (the player steps into the next region west).
    arena.bots[0].attack_start(distant).unwrap();
    arena.walk(0, [7.9, 0.0, 4.0], 1, MoveMode::Walk).await;
    arena.tick(1).await;
    let moved = arena.messages(0).await;
    assert!(moved.iter().any(
        |message| matches!(message, ServerMessage::EntityDespawn(gone) if gone.id == distant && gone.reason == EntityDespawnReason::OutOfRange)
    ));
    assert_eq!(selected(&mut arena).await, (None, false));
    arena.bots[0].target(Some(distant)).unwrap();
    assert_eq!(selected(&mut arena).await, (None, false));
    arena.walk(0, [8.1, 0.0, 4.0], 2, MoveMode::Walk).await;
    arena.tick(1).await;
    assert_eq!(selected(&mut arena).await, (None, false));

    // The strike stops being allowed (the target takes the player's nation): off, still selected.
    arena.bots[0].attack_start(distant).unwrap();
    assert_eq!(selected(&mut arena).await, (Some(distant), true));
    arena.apply(Command::SetNpcNation(distant, 1)).await;
    arena.tick(1).await;
    assert_eq!(selected(&mut arena).await, (Some(distant), false));
    arena.apply(Command::SetNpcNation(distant, 0)).await;
    arena.tick(1).await;
    assert_eq!(selected(&mut arena).await, (Some(distant), false));

    // The target dies: off, still selected until its despawn.
    let victim = arena.npcs[&5];
    arena.bots[0].attack_start(victim).unwrap();
    assert_eq!(selected(&mut arena).await, (Some(victim), true));
    arena.npc_strike(arena.npcs[&7], victim).await;
    assert_eq!(selected(&mut arena).await, (Some(victim), false));
    arena.apply(Command::DespawnNpc(victim)).await;
    assert_eq!(selected(&mut arena).await, (None, false));

    // The target despawns alive.
    arena.bots[0].attack_start(distant).unwrap();
    assert_eq!(selected(&mut arena).await, (Some(distant), true));
    arena.apply(Command::DespawnNpc(distant)).await;
    assert_eq!(selected(&mut arena).await, (None, false));

    // The player changes zone through the warp at (8.5, 4).
    arena.bots[0].attack_start(near).unwrap();
    assert_eq!(selected(&mut arena).await.0, Some(near));
    arena.walk(0, [8.5, 0.0, 4.0], 3, MoveMode::Walk).await;
    arena.tick(1).await;
    let change = arena
        .wait(0, |message| match message {
            ServerMessage::ZoneChange(change) => Some(change),
            _ => None,
        })
        .await;
    arena.bots[0].zone_ready(change.zone).await.unwrap();
    let there = arena.command_in(2, Command::Inspect(arena.ids[0])).await;
    assert!(
        matches!(
            there,
            Some(Reply::Player {
                selected: None,
                attacking: false,
                last_swing: None
            })
        ),
        "{there:?}"
    );
    arena.stop().await;
}

/// WLD-082: a game master (`combat.gm_immune`), a protected player and an NPC with the
/// `invulnerable` flag take no damage: the strike is reported with 0 hp lost.
#[tokio::test]
async fn wld_082_gm_protected_player_and_invulnerable_npc_take_no_damage() {
    let _timed = Timed::start("wld_082");
    let mut arena = Arena::start(
        combat(TEN_HP),
        &[
            player("Steward", 6.0, 4.0).gm(),
            player("Ward", 6.0, 4.0),
            player("Plain", 6.0, 4.0),
        ],
    )
    .await;
    arena.apply(Command::Protect(arena.ids[1], true)).await;
    let striker = arena.npcs[&7];
    for (victim, lost) in [(0, 0), (1, 0), (2, 10)] {
        arena.npc_strike(striker, arena.ids[victim]).await;
        let hit = hits(&arena.messages(victim).await)
            .into_iter()
            .rfind(|hit| hit.target == arena.ids[victim])
            .unwrap();
        assert_eq!(
            (hit.attacker, hit.result, hit.damage, hit.target_hp_pct),
            (striker, AttackOutcome::Hit, lost, 100 - lost as u8)
        );
        assert_eq!(arena.player_vitals(victim).await.0, 100 - lost);
    }
    // Template 4 has the `invulnerable` flag; template 6 has not.
    for (template, lost) in [(4, 0), (6, 10)] {
        arena.strike(2, template).await;
        let hit = hits(&arena.messages(2).await).pop().unwrap();
        assert_eq!((hit.target, hit.damage), (arena.npcs[&template], lost));
        let vitals = arena.vitals(template).await;
        assert_eq!((vitals.hp, vitals.total), (100 - lost, u64::from(lost)));
    }
    arena.stop().await;
}

/// WLD-083: a player may strike a live attackable NPC that is not of its own nation
/// (`combat.protect_own_nation`) and that `npc_strike_allowed` accepts; it may not strike a
/// player it is not hostile to.
#[tokio::test]
async fn wld_083_attackable_other_nation_npc_passing_the_rule_is_the_only_allowed_target() {
    let _timed = Timed::start("wld_083");
    let rules = r#"
return {
    npc_strike_allowed = function(player, npc)
        assert(player.kind == "player" and player.name == "Striker")
        return npc.template.id ~= 5
    end,
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 7, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
    regen = function() return {hp = 0, mp = 0} end,
}
"#;
    let mut arena = Arena::start(
        combat(rules),
        &[player("Striker", 6.0, 4.0), player("Peer", 6.0, 4.5)],
    )
    .await;
    // Not attackable, the player's own nation, refused by the rule, and another player.
    let refused = [arena.npcs[&2], arena.npcs[&3], arena.npcs[&5], arena.ids[1]];
    for target in refused {
        arena.bots[0].attack_start(target).unwrap();
        arena.messages(0).await;
        assert!(!arena.selection(0).await.1, "auto-attack on {target}");
    }
    arena.tick(10).await;
    assert!(hits(&arena.messages(0).await).is_empty());
    assert_eq!(arena.vitals(5).await.hp, 60);

    // Template 6 is attackable, of no nation, and the rule accepts it.
    // Its first strike falls while the `AttackStart` is handled (WLD-080, Q-2553).
    let allowed = arena.npcs[&6];
    arena.bots[0].attack_start(allowed).unwrap();
    let swing = hits(&arena.messages(0).await);
    assert_eq!(arena.selection(0).await.0, Some(allowed));
    assert!(arena.selection(0).await.1);
    assert_eq!(swing.len(), 1);
    assert_eq!((swing[0].target, swing[0].damage), (allowed, 7));
    arena.stop().await;
}

/// WLD-083: `npc_strike_allowed` governs a player's basic strike on an NPC only. A rule that
/// refuses every strike stops the player's auto-attack and strike on an attackable NPC, while an
/// NPC's basic strike on the player still lands.
#[tokio::test]
async fn wld_083_npc_strike_allowed_governs_only_a_players_basic_strike_on_an_npc() {
    let _timed = Timed::start("wld_083_rule_scope");
    let rules = r#"
return {
    npc_strike_allowed = function() return false end,
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 10, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
    regen = function() return {hp = 0, mp = 0} end,
}
"#;
    let mut arena = Arena::start(combat(rules), &[player("Plain", 6.0, 4.0)]).await;
    // Template 6 is attackable and of no nation: only the rule refuses it.
    arena.bots[0].attack_start(arena.npcs[&6]).unwrap();
    arena.messages(0).await;
    assert!(!arena.selection(0).await.1);
    arena.strike(0, 6).await;
    assert!(hits(&arena.messages(0).await).is_empty());
    assert_eq!(arena.vitals(6).await.hp, 100);

    // An NPC's strike on a player is no player strike on an NPC.
    let striker = arena.npcs[&7];
    arena.npc_strike(striker, arena.ids[0]).await;
    let hit = hits(&arena.messages(0).await).pop().unwrap();
    assert_eq!((hit.attacker, hit.damage), (striker, 10));
    assert_eq!(arena.player_vitals(0).await.0, 90);
    arena.stop().await;
}

/// WLD-084: an NPC keeps up to `npc.damage_list_size` players with their damage and the total
/// it has taken: a hit adds the hp it removed, a hit of 0 still enters its striker, a full
/// list takes no new striker, an NPC striker adds to the total only, and a player who leaves
/// keeps its entry.
#[tokio::test]
async fn wld_084_damage_list_holds_capped_damage_zero_entries_and_only_the_total_for_npcs() {
    let _timed = Timed::start("wld_084");
    let mut arena = Arena::start(
        combat(SCRIPT).part("npc", "damage_list_size = 3\n"),
        &[
            player("First", 6.0, 4.0),
            player("Second", 6.0, 4.0),
            player("Third", 6.0, 4.0),
            player("Fourth", 6.0, 4.0),
        ],
    )
    .await;
    // Template 5 has 60 hp and 1 mp. The script takes its 1 mp and no hp at the first strike,
    // 7 hp at each later strike by a player, and 500 hp at an NPC's.
    for (striker, lost) in [(0, 0), (1, 7), (2, 7), (3, 7)] {
        arena.strike(striker, 5).await;
        let hit = hits(&arena.messages(striker).await).pop().unwrap();
        assert_eq!((hit.attacker, hit.damage), (arena.ids[striker], lost));
    }
    arena.messages(0).await;
    assert!(matches!(
        arena.bots[0].logout().await.unwrap(),
        LeaveAnswer::Disconnected(_)
    ));
    let (attacker, target) = (arena.npcs[&7], arena.npcs[&5]);
    arena.npc_strike(attacker, target).await;
    let last = hits(&arena.messages(1).await).pop().unwrap();
    // 39 hp were left: the over-kill is reported and counted as 39.
    assert_eq!(
        (last.attacker, last.target, last.damage, last.target_hp_pct),
        (attacker, target, 39, 0)
    );
    assert_eq!(
        arena.vitals(5).await,
        Vitals {
            hp: 0,
            mp: 0,
            total: 60,
            // The fourth striker found the list full; the first, who left, is still in it.
            list: BTreeMap::from([(arena.chars[0], 0), (arena.chars[1], 7), (arena.chars[2], 7)]),
        }
    );
    arena.stop().await;
}

/// WLD-130: the presentation duties of specs/32's behaviour notes: `AttackResult.kind` is the
/// strike's action kind; `Death` follows the killing `AttackResult`; an `Emote` in
/// `emote.allowed` from a standing player is shown to it and those around it and any other is
/// ignored; no `EntityMove` is sent for the dead; a respawn shows observers the corpse leaving
/// (`left`) and then the living character.
#[tokio::test]
async fn wld_130_attack_kind_death_order_emotes_no_moves_for_the_dead_and_respawn_order() {
    let _timed = Timed::start("wld_130");
    let content = Content::new()
        .part("emote", "allowed = [5, 6]\n")
        .part("respawn", "sources = ['start']\n")
        .part("regen", "interval = 600.0\n")
        .rules(TEN_HP)
        .templates(&rows(&[(1, "nation = 2")]))
        .combat(&rows(&[(1, "aggression = 'peaceful'\nhp_max = 10")]))
        .zone(&spawns(&[(1, 7.0, 4.0)]));
    let mut arena = Arena::start(
        content,
        &[player("Striker", 6.0, 4.0), player("Watcher", 6.0, 4.5)],
    )
    .await;
    let (striker, watcher, npc) = (arena.ids[0], arena.ids[1], arena.npcs[&1]);
    let emotes = |messages: &[ServerMessage]| -> Vec<(EntityId, u16, Option<EntityId>)> {
        messages
            .iter()
            .filter_map(|message| match message {
                ServerMessage::EntityAction(action) => Some((action.id, action.action, action.target)),
                _ => None,
            })
            .collect()
    };

    // Emotes: 5 is allowed, 9 is not; a sitting player's is ignored.
    arena.messages(1).await;
    for action in [5, 9] {
        arena.bots[0]
            .send(ClientMessage::Emote(Emote { action }))
            .unwrap();
    }
    assert_eq!(emotes(&arena.messages(0).await), [(striker, 5, None)]);
    assert_eq!(emotes(&arena.messages(1).await), [(striker, 5, None)]);
    arena.bots[0]
        .send(ClientMessage::Posture(Posture { sitting: true }))
        .unwrap();
    arena.bots[0]
        .send(ClientMessage::Emote(Emote { action: 6 }))
        .unwrap();
    arena.bots[0]
        .send(ClientMessage::Posture(Posture { sitting: false }))
        .unwrap();
    assert_eq!(emotes(&arena.messages(0).await), []);
    assert_eq!(emotes(&arena.messages(1).await), []);

    // The killing strike: its kind is `strike`, and `Death` comes after it.
    arena.strike(0, 1).await;
    for index in [0, 1] {
        let messages = arena.messages(index).await;
        let hit = messages.iter().position(
            |message| matches!(message, ServerMessage::AttackResult(hit) if hit.target == npc && hit.kind == Some(AttackKind::Strike) && hit.target_hp_pct == 0),
        );
        let death = messages.iter().position(
            |message| matches!(message, ServerMessage::Death(death) if death.id == npc && death.killer == Some(striker)),
        );
        assert!(hit.is_some() && hit < death, "{messages:?}");
    }

    // A dead player's move is not relayed.
    arena.apply(Command::Kill(watcher)).await;
    arena.bots[1]
        .move_input(input([6.0, 0.0, 4.6], 1, MoveMode::Walk))
        .unwrap();
    arena.session_messages(1).await;
    arena.tick(2).await;
    let seen = arena.messages(0).await;
    assert!(
        seen.iter()
            .any(|message| matches!(message, ServerMessage::Death(death) if death.id == watcher))
    );
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::EntityMove(movement) if movement.id == watcher))
    );

    // Its respawn at the zone's start, 2 m away: the corpse leaves, then the character is back.
    arena.bots[1].respawn_request().unwrap();
    arena.session_messages(1).await;
    let after = arena.messages(0).await;
    let gone = after.iter().position(
        |message| matches!(message, ServerMessage::EntityDespawn(gone) if gone.id == watcher && gone.reason == EntityDespawnReason::Left),
    );
    let back = after.iter().position(
        |message| matches!(message, ServerMessage::EntitySpawn(spawn) if spawn.id == watcher && spawn.state & DEAD == 0),
    );
    assert!(gone.is_some() && gone < back, "{after:?}");
    arena.stop().await;
}

/// T-MSG-08 (with T-WLD-15; the notes "43, `Emote`" and "43, respawn"): an allowed `Emote` from a
/// standing player reaches the sender and its neighbour as `EntityAction`; one from a sitting or
/// a moving player is ignored; a player respawning in the same zone within sight of a second
/// client produces, for that client, `EntityDespawn { left }` then `EntitySpawn` without the
/// `dead` bit.
#[tokio::test]
async fn t_msg_08_emotes_need_a_standing_player_and_a_respawn_in_sight_leaves_then_spawns() {
    let _timed = Timed::start("t_msg_08");
    let content = Content::new()
        .part("emote", "allowed = [5]\n")
        .part("respawn", "sources = ['start']\n")
        .part("regen", "interval = 600.0\n")
        .rules(TEN_HP);
    let mut arena = Arena::start(content, &[player("Viewer", 6.0, 4.0), player("Dancer", 6.0, 4.5)]).await;
    let dancer = arena.ids[1];
    let emotes = |messages: &[ServerMessage]| -> Vec<(EntityId, u16, Option<EntityId>)> {
        messages
            .iter()
            .filter_map(|message| match message {
                ServerMessage::EntityAction(action) => Some((action.id, action.action, action.target)),
                _ => None,
            })
            .collect()
    };
    let emote = |arena: &Arena| {
        arena.bots[1]
            .send(ClientMessage::Emote(Emote { action: 5 }))
            .unwrap();
    };
    arena.messages(0).await;
    arena.messages(1).await;

    // Standing: the sender and its neighbour see it.
    emote(&arena);
    assert_eq!(emotes(&arena.messages(1).await), [(dancer, 5, None)]);
    assert_eq!(emotes(&arena.messages(0).await), [(dancer, 5, None)]);

    // Sitting: ignored.
    arena.bots[1]
        .send(ClientMessage::Posture(Posture { sitting: true }))
        .unwrap();
    emote(&arena);
    arena.bots[1]
        .send(ClientMessage::Posture(Posture { sitting: false }))
        .unwrap();
    assert_eq!(emotes(&arena.messages(1).await), []);
    assert_eq!(emotes(&arena.messages(0).await), []);

    // Moving (a tick applies the walk): ignored; stopped again, accepted.
    arena.bots[1]
        .move_input(input([6.0, 0.0, 4.5], 1, MoveMode::Walk))
        .unwrap();
    arena.messages(1).await;
    arena.tick(1).await;
    emote(&arena);
    arena.bots[1]
        .move_input(input([6.0, 0.0, 4.5], 2, MoveMode::Stop))
        .unwrap();
    assert_eq!(emotes(&arena.messages(1).await), []);
    assert_eq!(emotes(&arena.messages(0).await), []);
    arena.tick(1).await;
    emote(&arena);
    assert_eq!(emotes(&arena.messages(1).await), [(dancer, 5, None)]);
    assert_eq!(emotes(&arena.messages(0).await), [(dancer, 5, None)]);

    // The respawn at the zone's start, in the viewer's sight: the corpse leaves, then the living
    // character comes back, and nothing else of the two.
    arena.apply(Command::Kill(dancer)).await;
    arena.session_messages(1).await;
    let dead = arena.messages(0).await;
    assert!(
        dead.iter()
            .any(|message| matches!(message, ServerMessage::Death(death) if death.id == dancer)),
        "{dead:?}"
    );
    arena.bots[1].respawn_request().unwrap();
    let own = arena.session_messages(1).await;
    assert!(
        !own.iter()
            .any(|message| matches!(message, ServerMessage::ZoneChange(_))),
        "{own:?}"
    );
    let after = arena.messages(0).await;
    let shown: Vec<_> = after
        .iter()
        .filter_map(|message| match message {
            ServerMessage::EntityDespawn(gone) if gone.id == dancer => Some(Ok(gone.reason)),
            ServerMessage::EntitySpawn(spawn) if spawn.id == dancer => Some(Err(spawn.state & DEAD)),
            _ => None,
        })
        .collect();
    assert_eq!(shown, [Ok(EntityDespawnReason::Left), Err(0)], "{after:?}");
    arena.stop().await;
}

/// Q-1560: "Reacher" is limited by its reach, "Centred" by its centre limit, both at 5.85 m; the
/// swing interval is the rules' least, 0.1 s (2 ticks), and the swings do no damage.
const DRAWN_REACH: &str = r#"
return {
    derive_stats = function(c)
        if c.name == "Centred" then
            return {hp_max = 100, mp_max = 50, attack_interval = 0.1, attack_reach = 100,
                    attack_centre_limit = 5.85, values = {attack = 1}}
        end
        return {hp_max = 100, mp_max = 50, attack_interval = 0.1, attack_reach = 5.85, values = {attack = 1}}
    end,
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 0, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
    regen = function() return {hp = 0, mp = 0} end,
}
"#;

/// WLD-080 (Q-1560): with `entities.npc_pace = distance` (a factor of 0.85 over 1.5 s, no catch-up)
/// both reach tests measure a monster on a step where the clients draw it, and with the default
/// pace at the linear point as before. Two players at (6, 0, 4) auto-attack a held monster sent
/// 6 m steps at 4 m/s: moving away from 10 m, 10 ticks in it is drawn 5.7 m away (linear 6.0 m),
/// so only the paced point is attackable; coming back from 16 m the linear point is in reach
/// after 21 ticks (5.8 m) and the paced one only after 25 (5.75 m; 5.92 m after 24).
#[tokio::test]
async fn wld_080_q_1560_reach_tests_measure_the_paced_point_under_distance() {
    let _timed = Timed::start("wld_080_q_1560");
    for paced in [false, true] {
        let entities = if paced {
            "npc_pace = 'distance'\npace_factor = 0.85\npace_interval = 1.5\ncatch_up = 1.0\n"
        } else {
            "npc_pace = 'reported'\n"
        };
        let content = Content::new()
            .part("combat", "radius_share = 0.0\nreach_slack = 0.0\n")
            .entities(entities)
            .rules(DRAWN_REACH)
            .templates(&rows(&[(1, "nation = 2")]))
            .combat(&rows(&[(1, "aggression = 'peaceful'")]))
            .zone(&spawns(&[(1, 10.0, 4.0)]));
        let mut arena = Arena::start(
            content,
            &[player("Reacher", 6.0, 4.0), player("Centred", 6.0, 4.0)],
        )
        .await;
        let monster = arena.npcs[&1];
        let step = |x: f32| Command::StepNpc {
            npc: monster,
            to: [x, 0.0, 4.0],
            speed: Some(4.0),
        };
        // Each player's own swings since the last look.
        async fn swings(arena: &mut Arena) -> [usize; 2] {
            let mut counts = [0; 2];
            for (player, count) in counts.iter_mut().enumerate() {
                let own = arena.ids[player];
                *count = hits(&arena.messages(player).await)
                    .iter()
                    .filter(|hit| hit.attacker == own)
                    .count();
            }
            counts
        }
        let attack = |arena: &Arena, on: bool| {
            for bot in &arena.bots {
                if on {
                    bot.attack_start(monster).unwrap();
                } else {
                    bot.attack_stop().unwrap();
                }
            }
        };

        // Moving away: auto-attack starts 10 ticks into the step, its first swing tried while
        // the `AttackStart` is handled (WLD-080, Q-2553).
        arena.apply(step(16.0)).await;
        arena.tick(10).await;
        attack(&arena, true);
        let expected = if paced { [1, 1] } else { [0, 0] };
        assert_eq!(swings(&mut arena).await, expected, "away, paced {paced}");
        arena.tick(1).await;
        assert_eq!(
            swings(&mut arena).await,
            [0, 0],
            "away a tick later, paced {paced}"
        );

        // Coming back once the step is drawn out, auto-attack on from the start.
        attack(&arena, false);
        arena.tick(60).await;
        attack(&arena, true);
        swings(&mut arena).await;
        arena.apply(step(10.0)).await;
        arena.tick(20).await;
        assert_eq!(
            swings(&mut arena).await,
            [0, 0],
            "closer, 20 ticks, paced {paced}"
        );
        arena.tick(1).await;
        let expected = if paced { [0, 0] } else { [1, 1] };
        assert_eq!(
            swings(&mut arena).await,
            expected,
            "closer, 21 ticks, paced {paced}"
        );
        arena.tick(3).await;
        let expected = if paced { [0, 0] } else { [1, 1] };
        assert_eq!(
            swings(&mut arena).await,
            expected,
            "closer, 24 ticks, paced {paced}"
        );
        arena.tick(1).await;
        assert_eq!(
            swings(&mut arena).await,
            [1, 1],
            "closer, 25 ticks, paced {paced}"
        );
        arena.stop().await;
    }
}

/// `content` with a profile listing the value parts `values` and an `npc_templates` schema
/// (TBL-010) that has `reach_radius` as SVD-001 declares it (f32, 0–100 m, nullable, default
/// null): the test fixture's schema without its own `affinity` column.
pub(super) fn with_reach_radius(content: Content, values: &[&str]) -> Content {
    let schema = include_str!("../server_data/npc_templates.schema.toml")
        .replace("    { name = \"affinity\", type = \"u16\" },\n", "");
    content
        .file(
            "profile/profile.toml",
            &format!(
                "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\n\
                 values = {values:?}\ntables = ['npc_templates']\n"
            ),
        )
        .file("profile/tables/npc_templates.schema.toml", &schema)
}

/// Q-1561: every strike hits for nothing, from 2 m of weapon reach, every 0.1 s.
const REACH_RADIUS_RULES: &str = r#"
return {
    derive_stats = function(c)
        return {hp_max = 100, mp_max = 50, attack_interval = 0.1, attack_reach = 2.0, values = {attack = 1}}
    end,
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 0, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
    regen = function() return {hp = 0, mp = 0} end,
}
"#;

/// WLD-080, SVD-001 (Q-1561): a player at (6, 0, 4) and two held monsters 4 m away with
/// `body_radius` 0.5: template 1 has `reach_radius` 4, template 2 none (null). With radius share
/// 0.5, player radius 0.5, slack 0 and 2 m of reach, template 1's gap is 4 − 0.5 × 4.5 = 1.75 m
/// (in reach) and template 2's 4 − 0.5 × 1 = 3.5 m (out of reach, as `body_radius` gives). Their
/// spawns carry 4 and 0.5. A fixed 1 m skill (SKS-033, no margin or tolerance) reaches template 1
/// (1 + 4 ≥ 4) and is too far for template 2 (1 + 0.5 < 4).
#[tokio::test]
async fn wld_080_q_1561_players_strike_to_the_reach_radius_else_the_body_radius() {
    let _timed = Timed::start("wld_080_q_1561");
    let content = Content::new()
        .part("interest", "region_size = 8.0\nradius = 1\n")
        .part(
            "combat",
            "radius_share = 0.5\nplayer_radius = 0.5\nreach_slack = 0.0\n",
        )
        .part(
            "skills",
            "range_target_radius = true\nrange_tolerance = 0.0\nrange_margin = 0.0\n",
        )
        .rules(REACH_RADIUS_RULES)
        .file(
            "tables/skills.toml",
            "[[row]]\nid = 1\nname = \"test.reach\"\naim = \"target\"\naffects = \"enemies\"\nrange = 1.0\n",
        )
        .templates(&rows(&[
            (1, "nation = 2\nbody_radius = 0.5\nreach_radius = 4.0"),
            (2, "nation = 2\nbody_radius = 0.5"),
        ]))
        .combat(&rows(&[
            (1, "aggression = 'peaceful'"),
            (2, "aggression = 'peaceful'"),
        ]))
        .zone(&spawns(&[(1, 10.0, 4.0), (2, 6.0, 8.0)]));
    let content = with_reach_radius(content, &["looks", "interest", "combat", "skills"]);
    let mut arena = Arena::start(content, &[player("Reacher", 6.0, 4.0)]).await;
    let (wide, plain) = (arena.npcs[&1], arena.npcs[&2]);

    // EntitySpawn.reach_radius is the radius the server's reach test uses.
    let radius = |id: EntityId| {
        arena.entries[0]
            .npcs()
            .find(|spawn| spawn.id == id)
            .and_then(|spawn| spawn.reach_radius)
    };
    assert_eq!(radius(wide), Some(4.0));
    assert_eq!(radius(plain), Some(0.5));

    // Auto-attack: only the monster with the wider reach radius takes swings.
    for (target, lands) in [(wide, true), (plain, false)] {
        arena.bots[0].attack_start(target).unwrap();
        arena.messages(0).await;
        arena.tick(10).await;
        let swings = hits(&arena.messages(0).await)
            .iter()
            .filter(|hit| hit.target == target)
            .count();
        assert_eq!(swings > 0, lands, "target {target}: {swings} swings");
        arena.bots[0].attack_stop().unwrap();
        arena.messages(0).await;
    }

    // SKS-033: the target radius of a cast is WLD-080's.
    for (target, too_far) in [(wide, false), (plain, true)] {
        arena.bots[0]
            .skill_cast(SkillCast {
                seq: 1,
                skill: 1,
                target: Some(target),
                point: None,
                power: None,
                status: None,
                familiar: None,
            })
            .unwrap();
        let answer = arena
            .wait(0, |message| match message {
                ServerMessage::SkillFailed(failed) => Some(Some(failed.code)),
                ServerMessage::SkillCastStart(_) | ServerMessage::SkillFire(_) => Some(None),
                _ => None,
            })
            .await;
        let expected = too_far.then_some(SkillCode::TooFar);
        assert_eq!(answer, expected, "target {target}");
        arena.tick(40).await;
        arena.messages(0).await;
    }
    arena.stop().await;
}

/// WLD-098 (Q-2008) `regen.check = client`: the ticks (counted from the player entering) at which
/// the player's hp rose over `ticks` ticks, sending a client message before every tick whose
/// number is a multiple of `every` (none with 0).
async fn client_regen_rises(every: u64, ticks: u64) -> Vec<u64> {
    let mut arena = Arena::start(
        regen_content("check = 'client'\ninterval = 5.0\nalive_interval = 10.0\ncombat_window = 0.0\n"),
        &[hurt("Ticker", 50, 10)],
    )
    .await;
    let mut hp = arena.player_vitals(0).await.0;
    let mut rises = Vec::new();
    for tick in 1..=ticks {
        if every != 0 && tick % every == 0 {
            // One message (a `TargetHpRequest`), counted by the session once the zone answers it.
            arena.messages(0).await;
        }
        arena.tick(1).await;
        let now = arena.player_vitals(0).await.0;
        if now != hp {
            assert_eq!(now, hp + 1, "tick {tick}");
            rises.push(tick);
            hp = now;
        }
    }
    arena.stop().await;
    rises
}

/// WLD-098 (Q-2008): an idle player under `regen.check = client` recovers at every whole
/// `regen.alive_interval` (10 s) from entering the game, the first 10 s in, though `regen.interval`
/// is 5 s.
#[tokio::test]
async fn wld_098_q_2008_an_idle_client_checked_player_recovers_every_alive_interval() {
    let _timed = Timed::start("wld_098_client_idle");
    let alive = 10 * HZ;
    assert_eq!(
        client_regen_rises(0, 3 * alive + 5).await,
        [alive, 2 * alive, 3 * alive]
    );
}

/// WLD-098 (Q-2008): a player sending a message every 2 s recovers on the first message more than
/// `regen.interval` (5 s) after the previous tick: every 6 s, each message counted in the tick after
/// it arrives; the modelled alive messages at 10 s and 20 s come too soon after a tick to count.
#[tokio::test]
async fn wld_098_q_2008_an_active_client_checked_player_recovers_at_most_every_interval() {
    let _timed = Timed::start("wld_098_client_active");
    let every = 2 * HZ;
    assert_eq!(
        client_regen_rises(every, 20 * HZ).await,
        [3 * every, 6 * every, 9 * every]
    );
}

/// WLD-098 (Q-2252): regeneration gives 1 hp and 2 mp at every tick, to at most 100 hp and 50 mp.
const CAST_REGEN_RULES: &str = r#"
return {
    derive_stats = function(c)
        return {hp_max = 100, mp_max = 50, attack_interval = 1.5, attack_reach = 2.0, values = {}}
    end,
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 0, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
    regen = function() return {hp = 1, mp = 2} end,
}
"#;

/// WLD-098 (Q-2252): `regen` settings and skill 1, a self cast costing 4 mp with `cast_time`.
fn cast_regen_content(regen: &str, cast_time: f64) -> Content {
    Content::new()
        .part("regen", regen)
        .rules(CAST_REGEN_RULES)
        .file(
            "tables/skills.toml",
            &format!(
                "[[row]]\nid = 1\nname = \"test.charged\"\naim = \"self\"\naffects = \"self\"\ncast_time = {cast_time:?}\nmp_cost = 4\n"
            ),
        )
        .templates(&rows(&[(1, "nation = 2")]))
        .combat(&rows(&[(1, "aggression = 'peaceful'")]))
        .zone(&spawns(&[(1, 5.0, 4.0)]))
}

/// `regen.check = client` with a 1 s `regen.interval`; no modelled alive message within a test.
const CLIENT_CHECK: &str = "check = 'client'\ninterval = 1.0\nalive_interval = 60.0\ncombat_window = 0.0\n";

/// A client-checked player with 50 hp and full mp, idle past `regen.interval`, requests skill 1;
/// the request's tick (the first after it) gives 1 hp and no mp.
async fn charged_request(cast_time: f64) -> Arena {
    let mut arena = Arena::start(
        cast_regen_content(CLIENT_CHECK, cast_time),
        &[hurt("Charger", 50, 50)],
    )
    .await;
    // No message and no alive message: no tick, however long.
    arena.tick(HZ + 5).await;
    assert_eq!(arena.player_vitals(0).await, (50, 50, 0));
    request_charged(&mut arena).await;
    arena.tick(1).await;
    assert_eq!(arena.player_vitals(0).await, (51, 50, 0), "the request's tick");
    arena
}

/// Requests skill 1 and returns once the zone has taken the request in.
async fn request_charged(arena: &mut Arena) {
    arena.bots[0]
        .skill_cast(SkillCast {
            seq: 1,
            skill: 1,
            target: None,
            point: None,
            power: None,
            status: None,
            familiar: None,
        })
        .unwrap();
    let started = arena.messages(0).await;
    assert!(
        started
            .iter()
            .any(|message| matches!(message, ServerMessage::SkillCastStart(_))),
        "{started:?}"
    );
}

/// Steps zone 1 a tick at a time, at most `limit` ticks, until the player's mp changes: the ticks
/// stepped and the player's hp and mp before and after that tick.
async fn until_mp_changes(arena: &Arena, limit: u64) -> (u64, (u32, u32), (u32, u32)) {
    let (mut hp, mp, _) = arena.player_vitals(0).await;
    for stepped in 1..=limit {
        arena.tick(1).await;
        let (now_hp, now_mp, _) = arena.player_vitals(0).await;
        if now_mp != mp {
            return (stepped, (hp, mp), (now_hp, now_mp));
        }
        hp = now_hp;
    }
    panic!("mp did not change in {limit} ticks");
}

/// The player's `SkillFire`s (as `None`) and own hp and mp updates, in the order they came.
/// After [`charged_request`] the first is the request's tick.
fn fire_and_vitals(messages: &[ServerMessage]) -> Vec<Option<(u32, u32)>> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::SkillFire(_) => Some(None),
            ServerMessage::SelfStats(stats) => Some(Some((stats.hp, stats.mp))),
            _ => None,
        })
        .collect()
}

/// WLD-098 (Q-2252): under `regen.check = client`, a cast with a 2 s cast time (longer than the
/// 1 s `regen.interval`) counts as a client message again at fire: the cost is taken (4 mp), then
/// the recovery the fire brings (1 hp, 2 mp) in the same tick, and the player is sent the cost
/// first, then the recovery.
#[tokio::test]
async fn wld_098_q2252_a_fire_after_the_interval_brings_a_recovery_after_its_cost() {
    let _timed = Timed::start("wld_098_q2252_fire_ticks");
    let mut arena = charged_request(2.0).await;
    let (stepped, before, after) = until_mp_changes(&arena, 3 * HZ).await;
    assert!(stepped >= 2 * HZ - 2, "fired after {stepped} ticks");
    assert_eq!((before, after), ((51, 50), (52, 48)));
    let messages = arena.messages(0).await;
    assert_eq!(
        fire_and_vitals(&messages),
        [Some((51, 50)), None, Some((51, 46)), Some((52, 48))],
        "{messages:?}"
    );
    arena.stop().await;
}

/// WLD-098 (Q-2252): a fire within `regen.interval` (1 s) of the request's tick brings no tick:
/// a 0.5 s cast takes its cost and the player recovers nothing then or after.
#[tokio::test]
async fn wld_098_q2252_a_fire_within_the_interval_brings_no_recovery() {
    let _timed = Timed::start("wld_098_q2252_fire_within_interval");
    let mut arena = charged_request(0.5).await;
    let (stepped, before, after) = until_mp_changes(&arena, 2 * HZ).await;
    assert!(stepped < HZ, "fired after {stepped} ticks");
    assert_eq!((before, after), ((51, 50), (51, 46)));
    arena.tick(2 * HZ).await;
    assert_eq!(arena.player_vitals(0).await, (51, 46, 0));
    let messages = arena.messages(0).await;
    assert_eq!(
        fire_and_vitals(&messages),
        [Some((51, 50)), None, Some((51, 46))],
        "{messages:?}"
    );
    arena.stop().await;
}

/// WLD-098 (Q-2252): a cast cancelled before fire counts nothing at its fire time: the cancel
/// (a client message within `regen.interval` of the request's tick) brings no tick, and nothing
/// does when the 2 s cast would have fired.
#[tokio::test]
async fn wld_098_q2252_an_interrupted_cast_counts_nothing_at_its_fire_time() {
    let _timed = Timed::start("wld_098_q2252_interrupted");
    let mut arena = charged_request(2.0).await;
    arena.tick(HZ / 2).await;
    arena.bots[0].skill_cancel().unwrap();
    let cancelled = arena.messages(0).await;
    assert!(
        cancelled
            .iter()
            .any(|message| matches!(message, ServerMessage::SkillInterrupted(_))),
        "{cancelled:?}"
    );
    arena.tick(3 * HZ).await;
    assert_eq!(arena.player_vitals(0).await, (51, 50, 0));
    let messages = arena.messages(0).await;
    assert_eq!(fire_and_vitals(&messages), [], "{messages:?}");
    arena.stop().await;
}

/// WLD-098 (Q-2252): under `regen.check = timer` a fire is no tick: a 2.5 s cast fires between two
/// whole seconds and takes its cost alone, and the next tick comes on the timer within 1 s.
#[tokio::test]
async fn wld_098_q2252_a_fire_is_no_tick_under_the_timer() {
    let _timed = Timed::start("wld_098_q2252_timer");
    let mut arena = Arena::start(
        cast_regen_content("check = 'timer'\ninterval = 1.0\ncombat_window = 0.0\n", 2.5),
        &[hurt("Timed", 50, 50)],
    )
    .await;
    arena.tick(5).await;
    request_charged(&mut arena).await;
    let (stepped, (hp, mp), after) = until_mp_changes(&arena, 4 * HZ).await;
    assert!(stepped >= 2 * HZ, "fired after {stepped} ticks");
    assert_eq!((mp, after), (50, (hp, 46)), "the cost alone at fire");
    let (stepped, _, after) = until_mp_changes(&arena, HZ).await;
    assert!(stepped < HZ, "the timer's tick after {stepped} ticks");
    assert_eq!(after, (hp + 1, 48));
    arena.stop().await;
}

/// Strikes take 10 hp from template 1 and 5 mp from any other; regen gives nothing.
const SHORT_OF_A_MAXIMUM_RULES: &str = r#"
return {
    hit_chance = function() return "normal" end,
    damage = function(attacker, target)
        if target.template.id == 1 then return {hp = 10, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end
        return {hp = 0, mp = 5, attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
    regen = function() return {hp = 0, mp = 0} end,
}
"#;

/// WLD-078: NPC regeneration runs the rule only for a live NPC below its `hp_max` or `mp_max`:
/// over one `regen.npc_interval` it sees the NPC short of hp and the one short of mp, and not the
/// one at both maxima.
#[tokio::test]
async fn wld_078_npc_regen_runs_the_rule_only_for_an_npc_below_a_maximum() {
    let _timed = Timed::start("wld_078_below_maximum");
    let row = "aggression = 'peaceful'\nhp_max = 30\nmp_max = 10";
    let content = Content::new()
        .part("regen", "interval = 600.0\nnpc_interval = 0.5\n")
        .rules(SHORT_OF_A_MAXIMUM_RULES)
        .templates(&rows(&[(1, "nation = 2"), (2, "nation = 2"), (3, "nation = 2")]))
        .combat(&rows(&[(1, row), (2, row), (3, row)]))
        .zone(&spawns(&[(1, 5.0, 4.0), (2, 7.0, 4.0), (3, 6.0, 5.0)]));
    let mut arena = Arena::start(content, &[player("Mender", 6.0, 4.0)]).await;
    arena.strike(0, 1).await;
    arena.strike(0, 2).await;
    arena.messages(0).await;
    let short = [
        arena.vitals(1).await,
        arena.vitals(2).await,
        arena.vitals(3).await,
    ]
    .map(|vitals| (vitals.hp, vitals.mp));
    assert_eq!(short, [(20, 10), (30, 5), (30, 10)]);
    arena
        .apply(Command::WatchRuleInputs(vec!["regen".to_owned()]))
        .await;
    // Half a second is ten ticks: one NPC regen.
    arena.tick(10).await;
    let Some(Reply::RuleInputs(calls)) = arena.command(Command::TakeRuleInputs).await else {
        panic!("no rule inputs")
    };
    let mut seen: Vec<_> = calls
        .get("regen")
        .into_iter()
        .flatten()
        .filter_map(|args| args.first()?.field("template")?.field("id")?.as_int())
        .collect();
    seen.sort_unstable();
    assert_eq!(seen, [1, 2], "{calls:?}");
    arena.stop().await;
}

/// SES-015, WLD-098 (Q-1724): a strike puts its striker in combat for `logout.combat_delay`, so a
/// logout counts down, and a strike on that player, already in combat, cancels the countdown.
/// Under a `regen.combat_window` of 0 a strike puts nobody in combat: the player leaves at once.
#[tokio::test]
async fn ses_015_a_strike_starts_the_combat_logout_delay_and_a_strike_on_the_player_cancels_it() {
    let _timed = Timed::start("ses_015_combat_logout");
    let content = |window: &str| {
        combat(TEN_HP)
            .part("logout", "combat_delay = 30\n")
            .part("regen", &format!("interval = 60.0\ncombat_window = {window}\n"))
    };
    let mut arena = Arena::start(content("5.0"), &[player("Plain", 6.0, 4.0)]).await;
    arena.strike(0, 6).await;
    arena.messages(0).await;
    assert!(matches!(
        arena.bots[0].logout().await.unwrap(),
        LeaveAnswer::Countdown(countdown) if countdown.seconds == 30
    ));
    arena.npc_strike(arena.npcs[&7], arena.ids[0]).await;
    let cancelled = arena
        .wait(0, |message| match message {
            ServerMessage::LogoutCountdown(countdown) => Some(countdown.seconds),
            _ => None,
        })
        .await;
    assert_eq!(cancelled, 0);
    arena.stop().await;

    let mut arena = Arena::start(content("0.0"), &[player("Plain", 6.0, 4.0)]).await;
    arena.strike(0, 6).await;
    arena.messages(0).await;
    assert!(matches!(
        arena.bots[0].return_to_character_select().await.unwrap(),
        LeaveAnswer::CharacterList(_)
    ));
    arena.stop().await;
}

/// engine#153 pattern E: every strike hits for nothing, from 2 m of weapon reach, every 1.2 s.
const BACK_STEP_RULES: &str = r#"
return {
    derive_stats = function(c)
        return {hp_max = 100, mp_max = 50, attack_interval = 1.2, attack_reach = 2.0, values = {attack = 1}}
    end,
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 0, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
    regen = function() return {hp = 0, mp = 0} end,
}
"#;

/// One case of [`wld_030_wld_080_a_short_back_step_mid_swing_skips_no_strike`].
#[derive(Clone, Copy, Debug)]
struct BackStep {
    /// The attacker's x before the step (the monster stands at x = 10).
    from: f32,
    /// The monster fights back once struck (else it is peaceful).
    fighting: bool,
    /// A `back` report halfway through the step, as a client reporting every 0.05 s sends.
    halfway: bool,
    /// The client's attackable test flickers with the step (INP-063): `AttackStop` with the
    /// `back` report, `AttackStart` again 0.2 s after it, after the `stop`.
    flicker: bool,
}

/// WLD-030, WLD-080 (engine#153 pattern E): a player auto-attacking a monster at (10, 0, 4) with
/// a 1.2 s interval (24 ticks) and 2 m of reach (radius share 0.5, both radii 0.5, slack 0: in
/// reach up to 2.5 m between centres) strikes while its `AttackStart` after tick 1 is handled
/// (tick 1; WLD-080, Q-2553). On tick
/// 5 its client starts a 0.1 s back step at the default back speed (1.5 m/s): a `back` report
/// where it stands (and, in some cases, another halfway), then, on tick 7, the `stop` report
/// 0.15 m further back. From 2 m away it stays in reach (2.15 m) and strikes again on tick 25, the
/// next interval, whether the monster is peaceful or fights back, and also when the client's
/// attackable test sent `AttackStop` with the step and `AttackStart` 0.2 s later (the interval
/// runs on, WLD-030); nothing is skipped. From 2.4 m away the step leaves it 2.55 m away, past
/// reach: the server does not swing on tick 25 and auto-attack stays on (WLD-080), and a step
/// forward into reach again swings on the next tick.
#[tokio::test]
async fn wld_030_wld_080_a_short_back_step_mid_swing_skips_no_strike() {
    let _timed = Timed::start("wld_080_back_step");
    let case = |from, fighting, halfway, flicker| BackStep {
        from,
        fighting,
        halfway,
        flicker,
    };
    let cases = [
        case(8.0, false, false, false),
        case(8.0, true, false, false),
        case(8.0, false, true, false),
        case(8.0, true, true, true),
        case(8.0, false, false, true),
        case(7.6, false, false, false),
    ];
    for case in cases {
        let aggression = if case.fighting {
            ""
        } else {
            "aggression = 'peaceful'"
        };
        let content = Content::new()
            .part("interest", "region_size = 8.0\nradius = 1\n")
            .part(
                "combat",
                "radius_share = 0.5\nplayer_radius = 0.5\nreach_slack = 0.0\n",
            )
            .part("regen", "interval = 60.0\n")
            .rules(BACK_STEP_RULES)
            .templates(&rows(&[(1, "nation = 2\nbody_radius = 0.5")]))
            .combat(&rows(&[(1, aggression)]))
            .zone(&spawns(&[(1, 10.0, 4.0)]));
        let x = case.from;
        let in_reach = x - 0.15 >= 7.5;
        let mut arena = Arena::start(content, &[player("Priest", x, 4.0)]).await;
        let (own, monster) = (arena.ids[0], arena.npcs[&1]);
        let own_strikes = |messages: &[ServerMessage]| {
            hits(messages)
                .iter()
                .filter(|hit| hit.attacker == own && hit.target == monster)
                .count()
        };
        let report = |seq, x, mode| MoveInput {
            seq,
            tick: u32::MAX,
            position: [x, 0.0, 4.0],
            heading: 0.0,
            mode,
            speed: Some(if mode == MoveMode::Back { -1.5 } else { 0.0 }),
        };
        arena.tick(1).await;
        arena.bots[0].attack_start(monster).unwrap();
        assert_eq!(own_strikes(&arena.messages(0).await), 1, "{case:?}: first strike");
        let first = arena.selection(0).await.2.unwrap();

        // The back step: its start on tick 5, its stop 0.1 s later, on tick 7.
        arena.tick(3).await;
        arena.bots[0].move_input(report(1, x, MoveMode::Back)).unwrap();
        if case.flicker {
            arena.bots[0].attack_stop().unwrap();
        }
        arena.tick(1).await;
        if case.halfway {
            arena.bots[0]
                .move_input(report(2, x - 0.075, MoveMode::Back))
                .unwrap();
        }
        arena.tick(1).await;
        arena.bots[0]
            .move_input(report(3, x - 0.15, MoveMode::Stop))
            .unwrap();
        arena.tick(1).await;
        let mut during = arena.messages(0).await;
        // Tick 9: `AttackStart` again, 0.2 s after the `AttackStop`.
        arena.tick(2).await;
        if case.flicker {
            arena.bots[0].attack_start(monster).unwrap();
        }
        during.extend(arena.messages(0).await);
        assert!(
            !during
                .iter()
                .any(|message| matches!(message, ServerMessage::MoveCorrection(_))),
            "{case:?}: {during:?}"
        );
        assert_eq!(own_strikes(&during), 0, "{case:?}");

        // Up to tick 24 no strike; the interval ends on tick 25.
        arena.tick(15).await;
        assert_eq!(
            own_strikes(&arena.messages(0).await),
            0,
            "{case:?}: before the interval"
        );
        arena.tick(1).await;
        let due = own_strikes(&arena.messages(0).await);
        let (selected, attacking, last) = arena.selection(0).await;
        assert_eq!((selected, attacking), (Some(monster), true), "{case:?}");
        if in_reach {
            assert_eq!((due, last), (1, Some(first + 24)), "{case:?}: the next interval");
        } else {
            assert_eq!((due, last), (0, Some(first)), "{case:?}: out of reach");
            // A step forward into reach again: the next tick swings.
            arena.bots[0]
                .move_input(report(4, x + 0.1, MoveMode::Walk))
                .unwrap();
            arena.messages(0).await;
            arena.tick(1).await;
            assert_eq!(
                own_strikes(&arena.messages(0).await),
                1,
                "{case:?}: back in reach"
            );
        }
        arena.stop().await;
    }
}
