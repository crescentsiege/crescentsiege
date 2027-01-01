//! Server timing of a cast, measured on the test clock (specs/47 SKS-030, SKS-034, SKS-036,
//! SKS-038; specs/43 WLD-080): for each message the caster gets, the tick it is queued in and its
//! time from the request's arrival. Nothing here changes a timing: the tests pin what the server
//! does now, and print each timeline (`-- --nocapture`).
//!
//! The zone handles a request when it arrives, part-way into a tick (`RequestOffset`); what it
//! sends then is at 0 ms. What a tick sends is at that tick's boundary: k ticks after the
//! request's tick, k × 50 ms − the offset.

use std::time::{Duration, Instant};

use super::*;

/// The arrival of every request below, 17 ms after its tick's boundary.
const OFFSET_MS: u64 = 17;
const TICK_MS: u64 = 50;

/// Every message the zone queued for `bot` before a `TargetHp` round trip on `barrier`.
async fn drain(bot: &mut Bot, barrier: EntityId) -> Vec<ServerMessage> {
    bot.target_hp(barrier).unwrap();
    timeout(WATCHDOG, async {
        let mut seen = Vec::new();
        loop {
            let message = bot.recv_without_social_notices().await.unwrap();
            if matches!(&message, ServerMessage::TargetHp(reply) if reply.id == barrier) {
                return seen;
            }
            seen.push(message);
        }
    })
    .await
    .expect("drain did not receive its TargetHp reply")
}

/// One line of a timeline: the tick after the request's (0 = while the request was handled), the
/// time from the request's arrival, and the message.
#[derive(Debug, Clone, PartialEq)]
struct Line {
    tick: u64,
    ms: u64,
    what: String,
}

/// A label for the messages a timeline keeps: a cast's own, the caster's vitals, landings, hp
/// pushes (not `barrier`'s reply), item results and strikes.
fn label(message: &ServerMessage, barrier: EntityId) -> Option<String> {
    Some(match message {
        ServerMessage::SkillCastStart(start) => {
            format!(
                "SkillCastStart skill {} cast_time {}",
                start.skill, start.cast_time
            )
        }
        ServerMessage::SkillFire(fire) => format!(
            "SkillFire skill {} landing {:.3}{}",
            fire.skill,
            fire.landing,
            if fire.seq.is_some() { " (seq)" } else { "" }
        ),
        ServerMessage::SelfStats(stats) => format!("SelfStats mp {}", stats.mp),
        ServerMessage::SkillEffect(effect) => format!(
            "SkillEffect skill {} hits {} hp {:?}",
            effect.skill,
            effect.entries.len(),
            effect.entries.iter().map(|hit| hit.hp).collect::<Vec<_>>()
        ),
        ServerMessage::TargetHp(hp) if hp.id != barrier => format!("TargetHp {} change {}", hp.id, hp.change),
        ServerMessage::ItemResult(item) => format!("ItemResult {:?}", item.code),
        ServerMessage::AttackResult(_) => "AttackResult".to_owned(),
        ServerMessage::SkillFailed(failed) => format!("SkillFailed skill {} {:?}", failed.skill, failed.code),
        ServerMessage::SkillInterrupted(stop) => format!("SkillInterrupted {:?}", stop.reason),
        _ => return None,
    })
}

/// Steps `ticks` ticks one at a time and lists what the caster got before the first and after
/// each, timed from a request that arrived `offset_ms` into tick 0.
async fn timeline(a: &mut Arena, ticks: u64, offset_ms: u64) -> Vec<Line> {
    let barrier = a.passive;
    let mut lines = Vec::new();
    for tick in 0..=ticks {
        if tick > 0 {
            a.tick(1).await;
        }
        let ms = (tick * TICK_MS).saturating_sub(offset_ms);
        for message in drain(&mut a.caster, barrier).await {
            if let Some(what) = label(&message, barrier) {
                lines.push(Line { tick, ms, what });
            }
        }
    }
    lines
}

fn print(name: &str, lines: &[Line]) {
    eprintln!("timeline {name}:");
    for line in lines {
        eprintln!("  tick +{:>3}  {:>5} ms  {}", line.tick, line.ms, line.what);
    }
}

/// The (tick, message prefix) pairs of `lines` that start with one of `kinds`.
fn ticks_of(lines: &[Line], kinds: &[&str]) -> Vec<(u64, String)> {
    lines
        .iter()
        .filter(|line| kinds.iter().any(|kind| line.what.starts_with(kind)))
        .map(|line| {
            (
                line.tick,
                line.what.split(' ').next().unwrap_or_default().to_owned(),
            )
        })
        .collect()
}

const TIMING_RULES: &str = "rules.skill_timing = function(caster, skill)
    if skill.id == 400 then
        return {cast_time = skill.cast_time, cooldown = 0, fire_delay = 0.2}
    end
    return {cast_time = skill.cast_time, cooldown = skill.cooldown}
end
local derive = rules.derive_stats
rules.derive_stats = function(c)
    local stats = derive(c)
    stats.attack_reach = 3
    local right = c.equipment.right_hand
    if right and right.id == 9001 then stats.attack_interval = 2 end
    if right and right.id == 9004 then stats.attack_interval = 0.5 end
    return stats
end
";

/// Skill 400: a mage's area spell at a monster, 1 s cast time and (by `skill_timing`) a 0.2 s
/// `fire_delay`, 10 mp, flying at 10 m/s, harming every enemy within 2 m of the target.
/// Skill 401: a bow's instant shot (kind 77), 5 mp, flying at 20 m/s. Skill 402: the automatic
/// skill of weapon kind 79, 1 s cast time (a 1.5 s interval with the 0.5 s gap).
const TIMING_SKILLS: &str = "
[[row]]
id = 400
name = \"test.timing_area\"
aim = \"target\"
affects = \"enemies\"
range = 10
cast_time = 1
mp_cost = 10
flight_speed = 10

[[row]]
id = 401
name = \"test.timing_bow\"
aim = \"target\"
affects = \"enemies\"
range = 10
mp_cost = 5
flight_speed = 20
weapon = [77]

[[row]]
id = 402
name = \"test.timing_auto_slow\"
aim = \"target\"
affects = \"enemies\"
range = 5
cast_time = 1
";

/// The arena's skill settings with a second `auto_attack` row: weapon kind 79 casts skill 402.
const TIMING_SETTINGS: &str = "range_target_radius = true
background_max = 2
miss_resets_cooldown = true
global_cooldown = 0
auto_attack_gap = 0.5
auto_attack = [{weapon_kinds = [77], classes = [1], skill = 34}, {weapon_kinds = [79], classes = [1], skill = 402}]
";

const TIMING_EFFECTS: &str = "
[[row]]
skill = 400
order = 0
kind = \"spell\"
hit_mode = \"always\"
amount = -5
radius = 2

[[row]]
skill = 401
order = 0
kind = \"spell\"
hit_mode = \"always\"
amount = -5
";

/// The arena's items with 9001 a weapon of kind 78 (2 s strike interval by [`TIMING_RULES`]) and
/// 9004 one of kind 78 too (0.5 s); 9005 stays the kind 77 bow of the `auto_attack` row, and
/// 9002 is a kind 79 weapon (skill 402's row).
fn timing_items() -> String {
    ITEMS
        .replace(
            "id = 9002\nname = 'test.dead_item_spell'\nuse_dead = true\nuse_skill = 21\nuse_consume = 1\n",
            "id = 9002\nname = 'test.dead_item_spell'\ncategory = 'weapon'\nkind = 79\nslots = [0]\n",
        )
        .replace(
            "id = 9001\nname = 'test.reagent'\n",
            "id = 9001\nname = 'test.reagent'\ncategory = 'weapon'\nkind = 78\nslots = [0]\n",
        )
        .replace(
            "id = 9004\nname = 'test.ground_item'\nuse_skill = 32\nuse_consume = 1\n",
            "id = 9004\nname = 'test.ground_item'\ncategory = 'weapon'\nkind = 78\nslots = [0]\n",
        )
}

/// The caster arena with the timing skills, items and rules, `TargetHp` pushes on, and `skill_34`
/// added to the automatic skill's row.
async fn timing_arena(skill_34: &str) -> Arena {
    timing_arena_with(skill_34, Shots::default()).await
}

/// What [`timing_arena_with`] adds to the timing arena.
#[derive(Default)]
struct Shots<'a> {
    /// Added to the skill settings.
    settings: &'a str,
    /// Added after [`TIMING_RULES`].
    rules: &'a str,
    /// Status 4 (skill 104) as an `attack_speed` modifier of this percentage.
    attack_speed: Option<u32>,
    /// Rows added to the skill table.
    skills: &'a str,
}

/// As [`timing_arena`], with `shots` added.
async fn timing_arena_with(skill_34: &str, shots: Shots<'_>) -> Arena {
    let skills = format!(
        "{}\n{}\n{TIMING_SKILLS}\n{}",
        include_str!("../../zone/skills_cast.toml").replace(
            "name = \"test.auto\"\n",
            &format!("name = \"test.auto\"\n{skill_34}")
        ),
        include_str!("../../zone/skills_effects.toml"),
        shots.skills,
    );
    let effects = format!(
        "{}\n{}\n{TIMING_EFFECTS}",
        include_str!("../../zone/skills_cast_effects.toml"),
        include_str!("../../zone/skills_effects_rows.toml"),
    );
    let effects = match shots.attack_speed {
        Some(percent) => {
            let row = "status = 4\nduration = -1\n";
            let mods = format!(
                "mods = [{{ value = \"attack_speed\", add = 0, percent = {percent}, override = false }}]\n"
            );
            effects.replacen(row, &format!("{row}{mods}"), 1)
        }
        None => effects,
    };
    let settings = format!("{TIMING_SETTINGS}{}", shots.settings);
    let rules = format!("{TIMING_RULES}{}", shots.rules);
    let items = timing_items();
    let files = [
        (
            "profile/profile.toml",
            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['looks', 'interest', 'skills', 'npc', 'combat']",
        ),
        ("profile/combat.toml", "target_hp_push = true"),
        ("tables/skills.toml", skills.as_str()),
        ("tables/skill_effects.toml", effects.as_str()),
        ("tables/items.toml", items.as_str()),
        ("profile/skills.toml", settings.as_str()),
    ];
    let extras = ArenaExtras {
        rules: &rules,
        files: &files,
        ..ArenaExtras::default()
    };
    Arena::configured(1, true, false, false, None, extras).await
}

/// Moves the bag item at `index` (serial `serial`) to the right hand; `seq` answers it.
fn wield(a: &Arena, index: u16, serial: u64, seq: u16) {
    a.caster
        .move_item(cs_bot::proto::ItemMove {
            seq,
            from: Pos { area: 1, index },
            to: Pos { area: 0, index: 0 },
            serial,
            count: 0,
        })
        .unwrap();
}

/// Two more monsters of the target's template within the area: at 1 m and at 1.5 m of it.
async fn crowd(a: &Arena) -> [EntityId; 2] {
    let mut copies = [0; 2];
    for (copy, at) in copies.iter_mut().zip([[11.0, 0.0, 4.0], [10.0, 0.0, 5.5]]) {
        let Reply::Spawned(id) = a.command(Command::SpawnCopy { template: 1, at }).await else {
            unreachable!()
        };
        a.command(Command::MoveNpc(id, at)).await;
        *copy = id;
    }
    copies
}

/// SKS-030, SKS-034, SKS-036, SKS-038 (Q-2367, Q-2373, Q-2390, Q-2184): a mage's area spell at a
/// monster with two more beside it, from standing (4 m from the target) and from walking (a run
/// report to 6.5 m, then a `stop` report waiting with the `SkillCast`, 3.5 m from the target).
/// Arriving 17 ms into tick 0: the request is checked and `SkillCastStart` sent at once (0 ms);
/// the fire is due 1 s × 1 + 0.2 s later, on the first boundary at or after 1.217 s, tick 25
/// (1233 ms): the mana is taken there, `SkillFire` then the caster's `SelfStats` (mp 50 → 40).
/// The landing is 4 m ÷ 10 m/s = 0.4 s after a fire on a boundary: tick 33 (1633 ms), where
/// `SkillEffect` (three hits) and the three `TargetHp` pushes go out together. From walking the
/// waiting `stop` is applied before the cast (ARCH-082), the start is the same, and the shorter
/// 0.35 s flight lands on tick 32 (1583 ms). The server's own share over the data's 1.6 s (1.55 s)
/// is the 33 ms of the fire's boundary; the landing adds no rounding of its own from a boundary.
#[tokio::test]
async fn sks_030_036_038_late_damage_area_spell_timeline() {
    let _timed = Timed::start("sks_late_damage_area");
    for walking in [false, true] {
        let mut a = timing_arena("").await;
        let copies = crowd(&a).await;
        if walking {
            a.caster
                .move_input(walk([6.5, 0.0, 4.0], 1, MoveMode::Run))
                .unwrap();
            a.tick(1).await;
            drain(&mut a.caster, a.passive).await;
            a.command(Command::RequestOffset(Duration::from_millis(OFFSET_MS)))
                .await;
            a.caster
                .move_input(walk([6.5, 0.0, 4.0], 2, MoveMode::Stop))
                .unwrap();
        } else {
            a.command(Command::RequestOffset(Duration::from_millis(OFFSET_MS)))
                .await;
        }
        a.caster.skill_cast(request(400, Some(a.npc), None)).unwrap();
        let lines = timeline(&mut a, 36, OFFSET_MS).await;
        print(
            if walking {
                "area from walking"
            } else {
                "area from standing"
            },
            &lines,
        );
        let landing = if walking { 32 } else { 33 };
        assert_eq!(
            ticks_of(
                &lines,
                &[
                    "SkillCastStart",
                    "SkillFire",
                    "SelfStats",
                    "SkillEffect",
                    "TargetHp"
                ]
            ),
            [
                (0, "SkillCastStart".to_owned()),
                (25, "SkillFire".to_owned()),
                (25, "SelfStats".to_owned()),
                (landing, "SkillEffect".to_owned()),
                (landing, "TargetHp".to_owned()),
                (landing, "TargetHp".to_owned()),
                (landing, "TargetHp".to_owned()),
            ],
            "walking {walking}: {lines:#?}"
        );
        let effect = lines
            .iter()
            .find(|line| line.what.starts_with("SkillEffect"))
            .unwrap();
        assert!(effect.what.contains("hits 3"), "{effect:?}");
        let fire = lines
            .iter()
            .find(|line| line.what.starts_with("SkillFire"))
            .unwrap();
        assert_eq!(fire.ms, 1233);
        assert!(
            lines
                .iter()
                .any(|line| line.what == "SelfStats mp 40" && line.tick == 25)
        );
        assert_eq!(
            lines
                .iter()
                .filter(|line| line.what.starts_with("TargetHp"))
                .count(),
            copies.len() + 1
        );
        a.server.shutdown().await.unwrap();
    }
}

/// SKS-031, SKS-036, SKS-038 (Q-2373, Q-2184), WLD-080: a bow user puts the bow (kind 77) in the
/// right hand and shoots the instant skill 401 at the monster 4 m away, both requests arriving
/// 17 ms into tick 0. Without auto-attack, and with auto-attack on with the 0.5 s weapon (a
/// strike interval running: the strike while the `AttackStart` is handled, the requests 3 ticks
/// later), the server answers both at once (0 ms): the wield's `SelfStats` and `ItemResult`, then `SkillFire` with its `seq`
/// and the caster's `SelfStats` (mp 50 → 45); the 0.2 s flight lands on the first boundary at or
/// after 17 ms + 0.2 s, tick 5 (233 ms), with `SkillEffect` and the `TargetHp` push. A running
/// interval delays nothing: the bow's first automatic shot (skill 34) comes when the 0.5 s
/// weapon's swing is due by the 0.5 s automatic interval, from that swing. When the automatic
/// skill has a 0.5 s cast time of its own and is casting, the instant shot is refused `busy`
/// (SKS-031 step 4, Q-2466: neither held for the cast's end nor cutting it) and the client has to
/// ask again.
#[tokio::test]
async fn sks_036_038_wld_080_late_damage_bow_weapon_change_and_instant_shot() {
    let _timed = Timed::start("sks_late_damage_bow");
    // No interval running.
    let mut a = timing_arena("").await;
    a.command(Command::RequestOffset(Duration::from_millis(OFFSET_MS)))
        .await;
    let sent = Instant::now();
    wield(&a, 4, 14, 90);
    a.caster.skill_cast(request(401, Some(a.npc), None)).unwrap();
    let lines = timeline(&mut a, 6, OFFSET_MS).await;
    eprintln!(
        "bow: wall clock from the requests to the tick-0 replies, in process: {:?}",
        sent.elapsed()
    );
    print("bow, no interval", &lines);
    // The wield's own `SelfStats` (the worn weapon's stats) comes before its `ItemResult`.
    let shot = [
        (0, "SelfStats".to_owned()),
        (0, "ItemResult".to_owned()),
        (0, "SkillFire".to_owned()),
        (0, "SelfStats".to_owned()),
        (5, "SkillEffect".to_owned()),
        (5, "TargetHp".to_owned()),
    ];
    let kinds = [
        "ItemResult",
        "SkillFire",
        "SelfStats",
        "SkillEffect",
        "TargetHp",
        "SkillFailed",
    ];
    assert_eq!(ticks_of(&lines, &kinds), shot, "{lines:#?}");
    assert!(
        lines
            .iter()
            .any(|line| line.what == "SkillFire skill 401 landing 0.233 (seq)")
    );
    a.server.shutdown().await.unwrap();

    // A strike interval running: the 0.5 s weapon 9004 swings on the AttackStart's tick.
    let mut a = timing_arena("").await;
    wield(&a, 3, 13, 91);
    item_ok(&mut a.caster, 91).await;
    a.caster.attack_start(a.npc).unwrap();
    let lines = timeline(&mut a, 3, 0).await;
    a.command(Command::RequestOffset(Duration::from_millis(OFFSET_MS)))
        .await;
    wield(&a, 4, 14, 92);
    a.caster.skill_cast(request(401, Some(a.npc), None)).unwrap();
    let after = timeline(&mut a, 12, OFFSET_MS).await;
    print("bow, strike interval running: before the change", &lines);
    print("bow, strike interval running: from the change", &after);
    let kinds = [
        "ItemResult",
        "SkillFire skill 401",
        "SelfStats",
        "SkillEffect skill 401",
        "TargetHp",
        "SkillFailed",
    ];
    assert_eq!(ticks_of(&after, &kinds), shot, "{after:#?}");
    // The strike came while the AttackStart was handled (WLD-080, Q-2553); the bow's first
    // automatic shot comes 10 ticks (0.5 s) after it.
    let strike = lines
        .iter()
        .find(|line| line.what == "AttackResult")
        .map(|line| line.tick);
    assert_eq!(strike, Some(0), "{lines:#?}");
    let automatic = after
        .iter()
        .find(|line| line.what.starts_with("SkillFire skill 34"))
        .map(|line| line.tick + 3);
    assert_eq!(automatic, Some(10), "{after:#?}");
    a.server.shutdown().await.unwrap();

    // The automatic skill casting (0.5 s) when the instant shot is asked for.
    let mut a = timing_arena("cast_time = 0.5\n").await;
    wield(&a, 4, 14, 93);
    item_ok(&mut a.caster, 93).await;
    a.caster.attack_start(a.npc).unwrap();
    let before = timeline(&mut a, 3, 0).await;
    a.command(Command::RequestOffset(Duration::from_millis(OFFSET_MS)))
        .await;
    a.caster.skill_cast(request(401, Some(a.npc), None)).unwrap();
    let busy = timeline(&mut a, 12, OFFSET_MS).await;
    print("bow, automatic cast casting: before the shot", &before);
    print("bow, automatic cast casting: from the shot", &busy);
    assert_eq!(
        busy.first().map(|line| (line.tick, line.what.as_str())),
        Some((0, "SkillFailed skill 401 Busy")),
        "{busy:#?}"
    );
    // Q-2466: the refused shot is not kept for later, and the automatic cast is not cut: it fires
    // 0.5 s after the `AttackStart`, 7 ticks after the shot's request.
    assert!(
        !busy
            .iter()
            .any(|line| line.what.starts_with("SkillFire skill 401")
                || line.what.starts_with("SkillInterrupted")),
        "{busy:#?}"
    );
    assert_eq!(
        busy.iter()
            .find(|line| line.what.starts_with("SkillFire skill 34"))
            .map(|line| line.tick),
        Some(7),
        "{busy:#?}"
    );
    a.server.shutdown().await.unwrap();
}

/// WLD-080, SKS-039 (Q-2463): a change of weapons with a strike interval running never starts the
/// new weapon's interval at the change. Swinging on tick S (while the `AttackStart` is handled,
/// for a strike as for an automatic cast, WLD-080 Q-2553), the change on tick C = S + 5: a basic strike is next due
/// at S + the interval of the weapon worn then (WLD-080's "since its last swing"), so 2 s → 0.5 s
/// swings on S + 10 (not C + 10) and 0.5 s → 2 s on S + 40 (not C + 40); 0.5 s weapon → bow
/// (0.5 s automatic interval) on S + 10 and bow → 2 s weapon on S + 40 likewise. Between two
/// automatic weapons the next cast falls due one interval of the worn weapon after the last one
/// started: bow (0.5 s) → kind 79 (1.5 s) starts skill 402 on S + 30 (the old chain gave S + 10);
/// kind 79 → bow is due on S + 10, but skill 402, casting since S for 1 s, goes on and holds the
/// main slot until it fires on S + 20, where the bow shoots (SKS-031 step 4, SKS-034 Q-2390; the
/// old chain gave S + 30). With the change on S + 25, after that fire, the bow's S + 10 has passed
/// and it shoots at once, on the next tick, S + 26 (the old chain gave S + 30).
#[tokio::test]
async fn wld_080_sks_039_a_weapon_change_keeps_the_running_strike_interval() {
    let _timed = Timed::start("wld_080_weapon_change_interval");
    // (first weapon's bag index and serial, second's, the change's tick after the first swing's
    // timeline began, ticks from the first swing to the next).
    let cases = [
        ((0, 10), (3, 13), 5, 10),
        ((3, 13), (0, 10), 5, 40),
        ((3, 13), (4, 14), 5, 10),
        ((4, 14), (0, 10), 5, 40),
        ((4, 14), (1, 11), 5, 30),
        ((1, 11), (4, 14), 5, 20),
        ((1, 11), (4, 14), 25, 26),
    ];
    for (first, second, change, next) in cases {
        let mut a = timing_arena("").await;
        a.command(Command::MoveNpc(a.npc, [7.0, 0.0, 4.0])).await;
        wield(&a, first.0, first.1, 94);
        item_ok(&mut a.caster, 94).await;
        a.caster.attack_start(a.npc).unwrap();
        let swings = |lines: &[Line]| -> Vec<u64> {
            lines
                .iter()
                .filter(|line| {
                    line.what == "AttackResult"
                        || line.what.starts_with("SkillFire skill 34")
                        || line.what.starts_with("SkillCastStart skill 402")
                })
                .map(|line| line.tick)
                .collect()
        };
        let before = timeline(&mut a, change, 0).await;
        let first_swing = swings(&before).first().copied().expect("a first swing");
        // The first weapon goes back to the second's bag place.
        wield(&a, second.0, second.1, 95);
        let after = timeline(&mut a, 45, 0).await;
        print(&format!("weapon change {first:?} -> {second:?}: before"), &before);
        print(&format!("weapon change {first:?} -> {second:?}: after"), &after);
        let next_swing = swings(&after).first().map(|tick| tick + change);
        assert_eq!(
            next_swing.map(|tick| tick - first_swing),
            Some(next),
            "{first:?} -> {second:?}: {before:#?} {after:#?}"
        );
        a.server.shutdown().await.unwrap();
    }
}

/// The bow's automatic shot (skill 34) as `skill_timing` gives it for the Q-2543 tests: a 1 s
/// cast time, `fire_at` 0.6, a 0.1 s `fire_delay` and a 0.8 s `action_time`, so its action
/// (1 × 0.6 + 0.1 + 0.8 = 1.5 s) is as long as its interval (1 s + the 0.5 s gap). Skill 402
/// (kind 79, 1 s cast time) gets a 0.8 s `action_time`: a 1.8 s action, longer than its 1.5 s
/// interval.
const SHOT_ACTIONS: &str = "local timing = rules.skill_timing
rules.skill_timing = function(caster, skill)
    local t = timing(caster, skill)
    if skill.id == 34 then
        t.fire_at = 0.6
        t.fire_delay = 0.1
        t.action_time = 0.8
    elseif skill.id == 402 then
        t.action_time = 0.8
    end
    return t
end
";

/// The ticks, from the `AttackStart`'s, of the automatic casts that start (skill 34 and 402).
fn shot_starts(lines: &[Line]) -> Vec<u64> {
    lines
        .iter()
        .filter(|line| {
            line.what.starts_with("SkillCastStart skill 34 ")
                || line.what.starts_with("SkillCastStart skill 402 ")
        })
        .map(|line| line.tick)
        .collect()
}

/// SKS-039, SKS-034 (Q-2543): with `skills.busy_through_action` an automatic cast's interval,
/// (cast time + `skills.auto_attack_gap`) ÷ the `attack_speed` modifier, is never shorter than the
/// shot's own action (cast time × `fire_at` + `fire_delay` + `action_time`), which attack speed
/// does not shorten. The bow's shot has a 1.5 s interval and a 1.5 s action: without a status the
/// casts start 30 ticks apart as before; a 150 % attack speed status would make the interval 1 s
/// (20 ticks) but leaves them 30 ticks apart, the action's length; a 50 % slow doubles the
/// interval to 3 s (60 ticks). Without `busy_through_action` the 150 % status gives 20 ticks.
#[tokio::test]
async fn sks_039_q_2543_an_automatic_interval_is_never_shorter_than_the_shot_s_action() {
    let _timed = Timed::start("sks_039_q_2543_interval");
    // (busy_through_action, attack speed percentage, the starts in 61 ticks).
    let cases = [
        (true, None, vec![0, 30, 60]),
        (true, Some(150), vec![0, 30, 60]),
        (true, Some(50), vec![0, 60]),
        (false, Some(150), vec![0, 20, 40, 60]),
    ];
    for (busy, attack_speed, expected) in cases {
        let settings = format!("busy_through_action = {busy}\n");
        let shots = Shots {
            settings: &settings,
            rules: SHOT_ACTIONS,
            attack_speed,
            ..Shots::default()
        };
        let mut a = timing_arena_with("cast_time = 1\n", shots).await;
        wield(&a, 4, 14, 96);
        item_ok(&mut a.caster, 96).await;
        if attack_speed.is_some() {
            let owner = a.owner;
            own_status(&mut a.caster, 104, owner).await;
        }
        a.caster.attack_start(a.npc).unwrap();
        let lines = timeline(&mut a, 61, 0).await;
        print(
            &format!("shot action, busy {busy}, attack speed {attack_speed:?}"),
            &lines,
        );
        assert_eq!(
            shot_starts(&lines),
            expected,
            "busy {busy}, attack speed {attack_speed:?}: {lines:#?}"
        );
        a.server.shutdown().await.unwrap();
    }
}

/// SKS-039 (Q-2463, Q-2543): a weapon change counts the worn weapon's interval with the same
/// lower bound. Under a 150 % attack speed status the bow's chain starts on tick S (the
/// `AttackStart`'s); kind 79 is worn on S + 5, while the bow's shot is still casting (it fires on
/// S + 14). The bow's interval is held to its 1.5 s action; skill 402's, (1 s + 0.5 s) ÷ 1.5 = 1 s,
/// to its own 1.8 s action, so it starts on S + 36, one such interval after the bow's shot started
/// (S + 20 without the bound).
#[tokio::test]
async fn sks_039_q_2463_q_2543_a_weapon_change_counts_the_worn_weapon_s_bounded_interval() {
    let _timed = Timed::start("sks_039_q_2543_weapon_change");
    let shots = Shots {
        settings: "busy_through_action = true\n",
        rules: SHOT_ACTIONS,
        attack_speed: Some(150),
        ..Shots::default()
    };
    let mut a = timing_arena_with("cast_time = 1\n", shots).await;
    a.command(Command::MoveNpc(a.npc, [7.0, 0.0, 4.0])).await;
    wield(&a, 4, 14, 97);
    item_ok(&mut a.caster, 97).await;
    let owner = a.owner;
    own_status(&mut a.caster, 104, owner).await;
    a.caster.attack_start(a.npc).unwrap();
    let before = timeline(&mut a, 5, 0).await;
    assert_eq!(shot_starts(&before), [0], "{before:#?}");
    // The bow goes back to kind 79's bag place.
    wield(&a, 1, 11, 98);
    let after = timeline(&mut a, 35, 0).await;
    print("bounded weapon change: before", &before);
    print("bounded weapon change: after", &after);
    let starts: Vec<_> = shot_starts(&after).iter().map(|tick| tick + 5).collect();
    assert_eq!(starts, [36], "{after:#?}");
    assert!(
        after
            .iter()
            .any(|line| line.tick + 5 == 36 && line.what.starts_with("SkillCastStart skill 402 ")),
        "{after:#?}"
    );
    a.server.shutdown().await.unwrap();
}

#[path = "held_skill.rs"]
mod held_skill;

/// The 0.5 s weapon 9004 at 0.52 s: an interval of no whole number of ticks.
const ODD_INTERVAL: &str = "local derive_odd = rules.derive_stats
rules.derive_stats = function(c)
    local stats = derive_odd(c)
    local right = c.equipment.right_hand
    if right and right.id == 9004 then stats.attack_interval = 0.52 end
    return stats
end
";

/// The ticks of the caster's basic strikes in `lines`.
fn strikes(lines: &[Line]) -> Vec<u64> {
    lines
        .iter()
        .filter(|line| line.what == "AttackResult")
        .map(|line| line.tick)
        .collect()
}

/// WLD-080 (Q-2553): with no interval running, the first basic strike falls while the
/// `AttackStart` is handled (17 ms into tick 0), before the next boundary, and that moment is the
/// last swing the next interval counts from; the later strikes fall on the first tick at or after
/// they are due, each counting from its due moment. At 0.52 s they are due 0.537 s, 1.057 s and
/// 1.577 s after boundary 0, so they fall on ticks 11, 22 and 32. Old code struck first on tick 1
/// and counted each interval from a strike's tick: 1, 12, 23 and 34.
#[tokio::test]
async fn wld_080_q_2553_the_first_strike_falls_while_the_attack_start_is_handled() {
    let _timed = Timed::start("wld_080_q_2553_first_strike");
    let shots = Shots {
        rules: ODD_INTERVAL,
        ..Shots::default()
    };
    let mut a = timing_arena_with("", shots).await;
    wield(&a, 3, 13, 90);
    item_ok(&mut a.caster, 90).await;
    a.command(Command::RequestOffset(Duration::from_millis(OFFSET_MS)))
        .await;
    a.caster.attack_start(a.npc).unwrap();
    let lines = timeline(&mut a, 33, OFFSET_MS).await;
    print("first strike at the AttackStart, 0.52 s", &lines);
    assert_eq!(strikes(&lines), [0, 11, 22, 32], "{lines:#?}");
    a.server.shutdown().await.unwrap();
}

/// WLD-080, SKS-039 (Q-2463, Q-2553): a chain of automatic casts that follows a basic strike
/// counts from the strike's own moment. The 0.5 s weapon strikes while the `AttackStart` is
/// handled in tick 0; the bow (a 0.5 s automatic interval) worn on tick 3 shoots first 0.5 s after
/// that strike, on boundary 10. A repeated `AttackStart` meanwhile strikes nothing (Q-1753). Old
/// code struck first on tick 1 and shot on tick 11.
#[tokio::test]
async fn wld_080_sks_039_q_2553_a_weapon_change_counts_from_the_first_strike_s_moment() {
    let _timed = Timed::start("wld_080_q_2553_strike_then_bow");
    let mut a = timing_arena("").await;
    wield(&a, 3, 13, 91);
    item_ok(&mut a.caster, 91).await;
    a.caster.attack_start(a.npc).unwrap();
    let before = timeline(&mut a, 3, 0).await;
    a.caster.attack_start(a.npc).unwrap();
    wield(&a, 4, 14, 92);
    let after = timeline(&mut a, 12, 0).await;
    print("strike then bow: before", &before);
    print("strike then bow: after", &after);
    assert_eq!(strikes(&before), [0], "{before:#?}");
    assert!(strikes(&after).is_empty(), "{after:#?}");
    let shots: Vec<_> = after
        .iter()
        .filter(|line| line.what.starts_with("SkillFire skill 34"))
        .map(|line| line.tick + 3)
        .collect();
    assert_eq!(shots.first(), Some(&10), "{after:#?}");
    a.server.shutdown().await.unwrap();
}

/// The starts and fires of the bow's automatic skill 34 the caster got before a zone round trip.
async fn shot_events(a: &mut Arena) -> Vec<&'static str> {
    let barrier = a.passive;
    drain(&mut a.caster, barrier)
        .await
        .iter()
        .filter_map(|message| match message {
            ServerMessage::SkillCastStart(start) if start.skill == 34 => Some("start"),
            ServerMessage::SkillFire(fire) if fire.skill == 34 => Some("fire"),
            _ => None,
        })
        .collect()
}

/// SKS-039 (Q-2553): the later automatic casts of a chain start between ticks at the moment they
/// are due, and each one's fire counts from that start. The bow's skill 34 with a 0.52 s cast
/// time runs at 1.02 s: the `AttackStart` 17 ms into tick 0 starts the first, the k-th is due
/// 17 + 1020 × k ms after boundary 0 (1037 ms is 37 ms after boundary 20), and each fires 520 ms
/// after its start. The zone's run between ticks (`FireDue`) 0.3 ms before each moment does
/// nothing and 0.3 ms after it starts or fires the cast, before the next boundary, eight casts
/// on, so the rounding never adds up. Old code started each one on the boundary after its due
/// moment (21, 42, ...), its fire counted from there.
#[tokio::test]
async fn sks_039_q_2553_automatic_casts_start_between_ticks_at_their_due_moments() {
    let _timed = Timed::start("sks_039_q_2553_between_ticks");
    let mut a = timing_arena("cast_time = 0.52\n").await;
    wield(&a, 4, 14, 96);
    item_ok(&mut a.caster, 96).await;
    a.command(Command::RequestOffset(Duration::from_millis(OFFSET_MS)))
        .await;
    a.caster.attack_start(a.npc).unwrap();
    assert_eq!(shot_events(&mut a).await, ["start"]);
    let margin = Duration::from_micros(300);
    let mut tick = 0;
    for k in 0..8_u64 {
        let start = OFFSET_MS + 1020 * k;
        for (ms, event) in [(start + 520, "fire"), (start + 1020, "start")] {
            let (on, into) = (ms / TICK_MS, Duration::from_millis(ms % TICK_MS));
            a.tick(on - tick).await;
            tick = on;
            a.command(Command::FireDue(into - margin)).await;
            assert!(shot_events(&mut a).await.is_empty(), "{event} at {ms} ms, early");
            a.command(Command::FireDue(into + margin)).await;
            assert_eq!(shot_events(&mut a).await, [event], "{event} at {ms} ms");
        }
    }
    a.server.shutdown().await.unwrap();
}

/// SKS-039 (Q-2553): an automatic cast due before the next boundary starts at its own moment
/// within the tick, as the zone's timer is set for it when the one before starts. Under a 1500 %
/// attack speed status the bow's instant skill 34 runs at 0.5 / 15 s: started 2 ms into tick 0,
/// the next is due 35.333 ms into it, before boundary 1, and the zone's run between ticks 0.3 ms
/// before that does not start it, 0.3 ms after it does. (A shot with a cast time cannot be due
/// within its tick and after its own fire: a main cast fires 0.05 s after its start at the
/// earliest, SKS-034.)
#[tokio::test]
async fn sks_039_q_2553_a_shot_due_within_the_tick_starts_at_its_moment() {
    let _timed = Timed::start("sks_039_q_2553_within_tick");
    let shots = Shots {
        attack_speed: Some(1500),
        ..Shots::default()
    };
    let mut a = timing_arena_with("", shots).await;
    wield(&a, 4, 14, 96);
    item_ok(&mut a.caster, 96).await;
    let owner = a.owner;
    own_status(&mut a.caster, 104, owner).await;
    a.command(Command::RequestOffset(Duration::from_millis(2))).await;
    a.caster.attack_start(a.npc).unwrap();
    assert_eq!(automatic_events(&mut a).await, [("fire", 34)]);
    let due = Duration::from_micros(2_000 + 33_333);
    let margin = Duration::from_micros(300);
    a.command(Command::FireDue(due - margin)).await;
    assert!(automatic_events(&mut a).await.is_empty(), "early");
    a.command(Command::FireDue(due + margin)).await;
    assert_eq!(automatic_events(&mut a).await, [("fire", 34)], "at its moment");
    a.server.shutdown().await.unwrap();
}

/// SKS-034, SKS-039 (Q-2553): what falls due at one moment runs in order, a cast's fire before a
/// start due with it. Under a 200 % attack speed status the bow's skill 34 with a 0.5 s cast time
/// runs at (0.5 + 0.5) / 2 s: the shot started 17 ms into tick 0 fires 517 ms after boundary 0,
/// the moment the next one is due, and the zone's run between ticks then fires the one and then
/// starts the other.
#[tokio::test]
async fn sks_039_q_2553_a_fire_comes_before_a_shot_due_with_it() {
    let _timed = Timed::start("sks_039_q_2553_fire_first");
    let shots = Shots {
        attack_speed: Some(200),
        ..Shots::default()
    };
    let mut a = timing_arena_with("cast_time = 0.5\n", shots).await;
    wield(&a, 4, 14, 96);
    item_ok(&mut a.caster, 96).await;
    let owner = a.owner;
    own_status(&mut a.caster, 104, owner).await;
    a.command(Command::RequestOffset(Duration::from_millis(OFFSET_MS)))
        .await;
    a.caster.attack_start(a.npc).unwrap();
    assert_eq!(shot_events(&mut a).await, ["start"]);
    a.tick(10).await;
    let into = Duration::from_millis(OFFSET_MS) + Duration::from_micros(300);
    a.command(Command::FireDue(into)).await;
    assert_eq!(shot_events(&mut a).await, ["fire", "start"]);
    a.server.shutdown().await.unwrap();
}

/// The starts and fires of automatic casts (skills 34 and 402) the caster got before a zone round
/// trip, with their skills.
async fn automatic_events(a: &mut Arena) -> Vec<(&'static str, u32)> {
    let barrier = a.passive;
    drain(&mut a.caster, barrier)
        .await
        .iter()
        .filter_map(|message| match message {
            ServerMessage::SkillCastStart(start) if [34, 402].contains(&start.skill) => {
                Some(("start", start.skill))
            }
            ServerMessage::SkillFire(fire) if [34, 402].contains(&fire.skill) => Some(("fire", fire.skill)),
            _ => None,
        })
        .collect()
}

/// SKS-039 (Q-2640): a shot that falls due while the last one is still casting starts right after
/// that fire, between ticks, and the following ones count from its start. Without
/// `busy_through_action`, under a 200 % attack speed status, the bow's skill 34 with a 0.55 s
/// cast time runs at (0.55 + 0.5) / 2 = 0.525 s, shorter than its 0.55 s to the fire. The first
/// shot starts with the `AttackStart` 27 ms into tick 0 and fires at 577 ms; the next one, due at
/// 552 ms (2 ms into tick 11), waits for that fire and starts with it, 27.3 ms into tick 11 (the
/// zone's run between ticks there), not on boundary 12; its own fire is 0.55 s after that start,
/// at 1127.3 ms. The weapon of skill 402 (1 s cast time: 0.75 s) worn meanwhile makes the next one
/// due one such interval after that start, at 1327.3 ms: counted from the passed due moment it
/// would be 1302 ms. Old code started the second shot on boundary 12.
#[tokio::test]
async fn sks_039_q_2640_a_shot_due_during_the_last_cast_starts_right_after_its_fire() {
    let _timed = Timed::start("sks_039_q_2640_after_fire");
    let shots = Shots {
        settings: "busy_through_action = false\n",
        attack_speed: Some(200),
        ..Shots::default()
    };
    let mut a = timing_arena_with("cast_time = 0.55\n", shots).await;
    wield(&a, 4, 14, 96);
    item_ok(&mut a.caster, 96).await;
    let owner = a.owner;
    own_status(&mut a.caster, 104, owner).await;
    a.command(Command::RequestOffset(Duration::from_millis(27))).await;
    a.caster.attack_start(a.npc).unwrap();
    assert_eq!(automatic_events(&mut a).await, [("start", 34)]);
    let at = |micros: u64| Duration::from_micros(micros);
    a.tick(11).await;
    // The next shot's due moment passes while the first one casts: nothing starts.
    a.command(Command::FireDue(at(2_300))).await;
    assert!(automatic_events(&mut a).await.is_empty(), "due while casting");
    a.command(Command::FireDue(at(26_700))).await;
    assert!(automatic_events(&mut a).await.is_empty(), "before the fire");
    a.command(Command::FireDue(at(27_300))).await;
    assert_eq!(
        automatic_events(&mut a).await,
        [("fire", 34), ("start", 34)],
        "right after the fire"
    );
    a.tick(4).await;
    wield(&a, 1, 11, 97);
    item_ok(&mut a.caster, 97).await;
    a.tick(7).await;
    a.command(Command::FireDue(at(27_000))).await;
    assert!(automatic_events(&mut a).await.is_empty(), "its fire, early");
    a.command(Command::FireDue(at(27_600))).await;
    assert_eq!(
        automatic_events(&mut a).await,
        [("fire", 34)],
        "its fire counts from its start"
    );
    a.tick(4).await;
    a.command(Command::FireDue(at(27_000))).await;
    assert!(
        automatic_events(&mut a).await.is_empty(),
        "counted from its start, not from the passed due moment"
    );
    a.command(Command::FireDue(at(27_600))).await;
    assert_eq!(automatic_events(&mut a).await, [("start", 402)]);
    a.server.shutdown().await.unwrap();
}

/// The cast messages of the caster's automatic casts (skills 34 and 402) before a zone round
/// trip: starts, fires, refusals and interruptions.
async fn shot_outcomes(a: &mut Arena) -> Vec<String> {
    let barrier = a.passive;
    drain(&mut a.caster, barrier)
        .await
        .iter()
        .filter_map(|message| label(message, barrier))
        .filter(|line| {
            ["SkillCastStart", "SkillFire", "SkillFailed", "SkillInterrupted"]
                .iter()
                .any(|kind| line.starts_with(kind))
        })
        .collect()
}

/// SKS-039 (Q-2641): a shot already due when the last one is refused at its fire, or cancelled
/// before it, starts right away, not on the next boundary. Without `busy_through_action`:
/// - Refused (under `auto_attack_on_fail = continue`, which keeps auto-attack on after a refusal):
///   under a 400 % attack speed status the bow's skill 34 (0.55 s cast time, the bow's
///   kind only) starts 27 ms into tick 0 and is due to fire at 577 ms. The weapon of skill 402
///   worn meanwhile, the next shot is skill 402's, due one plain interval of it, (1 + 0.5) / 4 s,
///   after that start: at 402 ms, while skill 34 still casts. Skill 34's fire at 577 ms is
///   refused `weapon`, and skill 402 starts with it, 27.3 ms into tick 11.
/// - Cancelled: under a 200 % status skill 34 runs at (0.55 + 0.5) / 2 = 0.525 s, so the next one
///   is due at 552 ms; a `SkillCancel` 10 ms into tick 11 (560 ms), before the fire, ends it and
///   the next one starts while the cancel is handled.
///
/// Old code started each on boundary 12.
#[tokio::test]
async fn sks_039_q_2641_a_shot_due_when_the_last_is_refused_or_cancelled_starts_right_away() {
    let _timed = Timed::start("sks_039_q_2641_refused");
    let arena = async |speed: u32, skill_34: &str, settings: &str| {
        let shots = Shots {
            settings,
            attack_speed: Some(speed),
            ..Shots::default()
        };
        let mut a = timing_arena_with(skill_34, shots).await;
        wield(&a, 4, 14, 96);
        item_ok(&mut a.caster, 96).await;
        let owner = a.owner;
        own_status(&mut a.caster, 104, owner).await;
        a.command(Command::RequestOffset(Duration::from_millis(27))).await;
        a.caster.attack_start(a.npc).unwrap();
        assert_eq!(automatic_events(&mut a).await, [("start", 34)]);
        a
    };

    // Refused at its fire.
    let continuing = "busy_through_action = false\nauto_attack_on_fail = 'continue'\n";
    let mut a = arena(400, "cast_time = 0.55\nweapon = [77]\n", continuing).await;
    a.tick(5).await;
    wield(&a, 1, 11, 97);
    item_ok(&mut a.caster, 97).await;
    a.tick(6).await;
    a.command(Command::FireDue(Duration::from_micros(26_700))).await;
    assert!(shot_outcomes(&mut a).await.is_empty(), "before the fire");
    a.command(Command::FireDue(Duration::from_micros(27_300))).await;
    assert_eq!(
        shot_outcomes(&mut a).await,
        [
            "SkillFailed skill 34 Weapon",
            "SkillInterrupted Failed",
            "SkillCastStart skill 402 cast_time 1"
        ],
        "the due shot starts with the refusal"
    );
    a.server.shutdown().await.unwrap();

    // Cancelled before its fire.
    let mut a = arena(200, "cast_time = 0.55\n", "busy_through_action = false\n").await;
    a.tick(11).await;
    a.command(Command::RequestOffset(Duration::from_millis(10))).await;
    a.caster.skill_cancel().unwrap();
    assert_eq!(
        shot_outcomes(&mut a).await,
        [
            "SkillInterrupted Cancelled",
            "SkillCastStart skill 34 cast_time 0.55"
        ],
        "the due shot starts with the cancel"
    );
    a.server.shutdown().await.unwrap();
}

/// SKS-039 (Q-2553, Q-2640): only a shot due before the last one's fire was due counts from its
/// own start; one due after that moment, whose start waits for a fire taken late, on the boundary
/// (a zone busy through it: here no run between ticks), still counts from its due moment. Under a
/// 190 % attack speed status the bow's skill 34 with a 0.5 s cast time runs at 1 / 1.9 s: the
/// shot started 17 ms into tick 0 is due to fire at 517 ms and fires on boundary 11; the next,
/// due at 543.3 ms, starts on that boundary too, counted from its due moment, so the one after is
/// due at 1069.6 ms, 19.6 ms into tick 21, where the zone's run between ticks starts it, not at
/// 1076.3 ms (counted from boundary 11).
#[tokio::test]
async fn sks_039_q_2640_a_shot_due_after_the_fire_s_moment_counts_from_its_due_moment() {
    let _timed = Timed::start("sks_039_q_2640_late_fire");
    let shots = Shots {
        attack_speed: Some(190),
        ..Shots::default()
    };
    let mut a = timing_arena_with("cast_time = 0.5\n", shots).await;
    wield(&a, 4, 14, 96);
    item_ok(&mut a.caster, 96).await;
    let owner = a.owner;
    own_status(&mut a.caster, 104, owner).await;
    a.command(Command::RequestOffset(Duration::from_millis(OFFSET_MS)))
        .await;
    a.caster.attack_start(a.npc).unwrap();
    assert_eq!(automatic_events(&mut a).await, [("start", 34)]);
    a.tick(11).await;
    assert_eq!(automatic_events(&mut a).await, [("fire", 34), ("start", 34)]);
    a.tick(10).await;
    assert_eq!(automatic_events(&mut a).await, [("fire", 34)]);
    a.command(Command::FireDue(Duration::from_micros(19_300))).await;
    assert!(automatic_events(&mut a).await.is_empty(), "early");
    a.command(Command::FireDue(Duration::from_micros(19_900))).await;
    assert_eq!(automatic_events(&mut a).await, [("start", 34)]);
    a.server.shutdown().await.unwrap();
}

/// SKS-039 (Q-2553): an automatic cast that no run between ticks starts (a zone busy through its
/// due moment) starts at the latest on the first boundary at or after it, never before, and the
/// chain still counts from the due moments: at 1.02 s from 17 ms into tick 0 the casts start on
/// ticks 0, 21, 42, 62 and 82. Old code gave the same.
#[tokio::test]
async fn sks_039_q_2553_a_busy_zone_starts_an_automatic_cast_on_the_boundary() {
    let _timed = Timed::start("sks_039_q_2553_boundary");
    let mut a = timing_arena("cast_time = 0.52\n").await;
    wield(&a, 4, 14, 97);
    item_ok(&mut a.caster, 97).await;
    a.command(Command::RequestOffset(Duration::from_millis(OFFSET_MS)))
        .await;
    a.caster.attack_start(a.npc).unwrap();
    let lines = timeline(&mut a, 83, OFFSET_MS).await;
    print("automatic casts on the boundary", &lines);
    assert_eq!(shot_starts(&lines), [0, 21, 42, 62, 82], "{lines:#?}");
    a.server.shutdown().await.unwrap();
}

/// The ticks, from the `AttackStart`'s, at which the bow's automatic skill 34 was refused `code`.
fn refusals(lines: &[Line], code: &str) -> Vec<u64> {
    let refused = format!("SkillFailed skill 34 {code}");
    lines
        .iter()
        .filter(|line| line.what == refused)
        .map(|line| line.tick)
        .collect()
}

/// SKS-039 (Q-2543, Q-2553): the floor of the shot's own action holds only behind a shot whose
/// action plays to its end. Under a 150 % attack speed status the bow's shot (1 s cast time,
/// fired after 0.7 s, a 1.5 s action) has a 1 s plain interval held to 1.5 s: shots that fire
/// start 30 ticks apart (0, 30, 60). Refused (`too_far`, the monster 8 m away, under
/// `auto_attack_on_fail = continue`) each one is tried again after the plain interval, counted
/// from its start: 0, 20, 40, 60. Cancelled on tick 5, before its fire on 14, the next one
/// starts 20 ticks after the cancelled one's start, on 20, and that one, played, is followed 30
/// ticks later, on 50. Old code held every interval to the action: 0, 30, 60 throughout.
#[tokio::test]
async fn sks_039_q_2553_a_shot_that_did_not_play_is_followed_after_the_plain_interval() {
    let _timed = Timed::start("sks_039_q_2553_plain_interval");
    let shots = || Shots {
        settings: "busy_through_action = true\nauto_attack_on_fail = 'continue'\n",
        rules: SHOT_ACTIONS,
        attack_speed: Some(150),
        ..Shots::default()
    };
    let arena = async || {
        let mut a = timing_arena_with("cast_time = 1\n", shots()).await;
        wield(&a, 4, 14, 96);
        item_ok(&mut a.caster, 96).await;
        let owner = a.owner;
        own_status(&mut a.caster, 104, owner).await;
        a
    };

    // Played: the floor holds.
    let mut a = arena().await;
    a.caster.attack_start(a.npc).unwrap();
    let lines = timeline(&mut a, 61, 0).await;
    print("played shots", &lines);
    assert_eq!(shot_starts(&lines), [0, 30, 60], "{lines:#?}");
    a.server.shutdown().await.unwrap();

    // Refused: the plain interval.
    let mut a = arena().await;
    a.command(Command::MoveNpc(a.npc, [14.0, 0.0, 4.0])).await;
    a.caster.attack_start(a.npc).unwrap();
    let lines = timeline(&mut a, 61, 0).await;
    print("refused shots", &lines);
    assert_eq!(refusals(&lines, "TooFar"), [0, 20, 40, 60], "{lines:#?}");
    assert!(shot_starts(&lines).is_empty(), "{lines:#?}");
    a.server.shutdown().await.unwrap();

    // Cancelled before its fire: the plain interval, then the floor again.
    let mut a = arena().await;
    a.caster.attack_start(a.npc).unwrap();
    let before = timeline(&mut a, 5, 0).await;
    a.caster.skill_cancel().unwrap();
    let after = timeline(&mut a, 50, 0).await;
    print("cancelled shot: before", &before);
    print("cancelled shot: after", &after);
    assert_eq!(shot_starts(&before), [0], "{before:#?}");
    assert!(
        after
            .first()
            .is_some_and(|line| line.tick == 0 && line.what.starts_with("SkillInterrupted")),
        "{after:#?}"
    );
    let starts: Vec<_> = shot_starts(&after).iter().map(|tick| tick + 5).collect();
    assert_eq!(starts, [20, 50], "{after:#?}");
    a.server.shutdown().await.unwrap();
}
