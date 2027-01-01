use super::{ReleaseOverrides, build_synthetic_release, playability, write_server_config};
use cs_server::{config::ServerConfig, content};
use std::collections::BTreeMap;
use tempfile::TempDir;

// The probe's creatable nations, in their own file.
#[path = "rules/nation_checks.rs"]
mod nation_checks;

const RULES: &str = r#"
return {
    level_rewards = function(c, new_level)
        local expected_focus = 19 + (new_level - 1) * new_level / 2
        local points = if c.level == new_level and c.base_stats.focus == expected_focus then new_level else 0
        return {stat_points = points, skill_points = 0}
    end,
    derive_stats = function(c)
        local blade = c.equipment.right_hand
        local attack = if blade and blade.id == 1001 and c.level == 4 and c.zone == 1 then 17 else 0
        local values = {attack = attack}
        if blade and blade.id == 1001 then
            values.precision = 12
        end
        return {hp_max = 20, mp_max = 1, attack_interval = 1, attack_reach = 2, values = values}
    end,
    npc_strike_allowed = function(attacker, target)
        return ALLOWED and attacker.class == 1 and target.template.id == 71
    end,
    hit_chance = function(attacker, target, action, rng)
        if action.kind == "strike" and action.action == 0 and rng:real() < 0.1 then
            return GRADE
        end
        return "miss"
    end,
    damage = function(attacker, target, action, rng)
        local hp = if action.grade ~= "miss" then attacker.stats.attack or 0 else 0
        return {hp = DAMAGE, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
}
"#;

const ZONE: &str = "
format = 1
start = { position = [7, 0, 7], heading = 0 }
[[spawn]]
template = 71
position = [8, 0, 7]
war = 4
[[spawn]]
template = 71
position = [9, 0, 7]
war = 4
";

struct ProbeOptions<'a> {
    monster_level: u16,
    damage_level_max: &'a str,
    caster: &'a str,
    skill_affects: &'a str,
    npc_effect: bool,
    rules: &'a str,
    zone: &'a str,
}

impl Default for ProbeOptions<'_> {
    fn default() -> Self {
        Self {
            monster_level: 8,
            damage_level_max: "",
            caster: "self",
            skill_affects: "self",
            npc_effect: false,
            rules: RULES,
            zone: ZONE,
        }
    }
}

fn fixture(
    allowed: bool,
    grade: &str,
    damage: &str,
    modifiers: &[&str],
    target: &str,
) -> content::ContentCheckReport {
    probe_fixture(allowed, grade, damage, modifiers, target, ProbeOptions::default())
}

fn probe_fixture(
    allowed: bool,
    grade: &str,
    damage: &str,
    modifiers: &[&str],
    target: &str,
    options: ProbeOptions<'_>,
) -> content::ContentCheckReport {
    let rules = options
        .rules
        .replace("ALLOWED", if allowed { "true" } else { "false" })
        .replace("GRADE", grade)
        .replace("DAMAGE", damage);
    let modifiers = modifiers
        .iter()
        .map(|key| format!("{{value = {key:?}, add = 0, percent = 130}}"))
        .collect::<Vec<_>>()
        .join(", ");
    let effect = format!(
        "
[[row]]
skill = 81
order = 0
kind = 'status'
affects = {target:?}
status = 2
duration = 10
mods = [{modifiers}]
"
    );
    let templates = format!(
        "[[row]]\nid = 71\nkind = 'monster'\nlook = 0\nlevel = {}\n[[row]]\nid = 72\nkind = 'monster'\nlook = 0",
        options.monster_level
    );
    let skill = format!(
        "[[row]]\nid = 81\nname = 'skill.speed'\naim = 'self'\naffects = {:?}\ncaster = {:?}",
        options.skill_affects, options.caster
    );
    let status = format!(
        "[[row]]\nid = 2\nkey = 'speed'\nnpc_effect = {}",
        options.npc_effect
    );
    let release = build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "profile/profile.toml",
                "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['looks', 'level', 'check']",
            ),
            ("profile/level.toml", "max = 4"),
            ("profile/check.toml", options.damage_level_max),
            ("profile/rules/playability.luau", rules.as_str()),
            (
                "tables/looks.toml",
                "[[row]]\nid = 0\ncharacter = 'characters/hero/hero.cschr'",
            ),
            ("tables/npc_templates.toml", templates.as_str()),
            (
                "tables/npc_combat.toml",
                "[[row]]\nid = 71\n[[row]]\nid = 72\ncast_skill = 81",
            ),
            (
                "tables/classes.toml",
                "[[row]]\nid = 1\nname = 'class.test'\ncreate_slot = 1\nfavoured = [2, 1]",
            ),
            // The class's and creation stats' names (GST-110).
            ("strings/en/class.toml", "'class.test' = 'Test class'"),
            (
                "strings/en/stat.toml",
                "'stat.strength' = 'Strength'\n'stat.focus' = 'Focus'",
            ),
            (
                "tables/creation_stats.toml",
                "[[row]]\nid = 1\nname = 'stat.strength'\nui_key = 'strength'\norder = 1\n[[row]]\nid = 2\nname = 'stat.focus'\nui_key = 'focus'\norder = 2",
            ),
            (
                "tables/creation.toml",
                "[[row]]\nid = 1\nrace = 1\nclass = 1\nbase = [10, 20]\npoints = 1\nright_hand = 1001\nleft_hand = 0\nparts = []",
            ),
            (
                "tables/stats.toml",
                "[[row]]\nid = 1\nkey = 'strength'\n[[row]]\nid = 2\nkey = 'focus'",
            ),
            ("tables/skills.toml", skill.as_str()),
            ("tables/skill_effects.toml", effect.as_str()),
            ("tables/statuses.toml", status.as_str()),
        ]),
        replace_assets: BTreeMap::from([
            ("zones/synthetic.cszsrv", options.zone.as_bytes().to_vec()),
            (
                playability::CLIPS,
                playability::clips(&[
                    "idle",
                    "walk",
                    "run",
                    "attack",
                    "hit",
                    "die",
                    "cast_start",
                    "sit_down",
                    "sitting",
                ]),
            ),
        ]),
        ..Default::default()
    });
    let work = TempDir::new().unwrap();
    let (config, _) = write_server_config(work.path(), &release, &work.path().join("server.sqlite"), "");
    let config = ServerConfig::load(Some(&config), &[]).unwrap();
    content::check_content(&config.content).unwrap()
}

const SPEED: &[&str] = &["move_speed"];

fn assert_only_problem(report: content::ContentCheckReport, expected: &str) {
    assert_eq!(report.problems.len(), 1, "{:?}", report.problems);
    assert!(
        report.problems[0].message.contains(expected),
        "{:?}",
        report.problems
    );
}

fn damage_warnings(report: &content::ContentCheckReport) -> impl Iterator<Item = &str> {
    report
        .warnings
        .iter()
        .map(|warning| warning.message.as_str())
        .filter(|message| message.starts_with("TST-041 damageability:"))
}

#[test]
fn t_tst_041_removed_strike_damage_fails_for_monster_and_class() {
    assert_only_problem(
        fixture(true, "'normal'", "0", SPEED, "self"),
        "monster template IDs 71 (1), class 1, level 4: hit for 0",
    );
}

#[test]
fn t_tst_041_npc_strike_refusal_names_the_stage() {
    assert_only_problem(
        fixture(false, "'normal'", "hp", SPEED, "self"),
        "monster template IDs 71 (1), class 1, level 4: refused by npc_strike_allowed",
    );
}

#[test]
fn t_tst_041_strike_that_never_hits_names_the_stage() {
    assert_only_problem(
        fixture(true, "'miss'", "hp", SPEED, "self"),
        "monster template IDs 71 (1), class 1, level 4: never hit (hit_chance)",
    );
}

#[test]
fn t_tst_041_status_unknown_modifier_names_the_broken_link() {
    assert_only_problem(
        fixture(true, "'normal'", "hp", &["strength"], "self"),
        "skill 81, effect order 0: status ID 2 has unknown modifier key strength",
    );
}

#[test]
fn t_tst_041_status_modifiers_resolve_against_live_derived_values_and_engine_factors() {
    let modifiers = &[
        "base.strength",
        "attack",
        "precision",
        "hp_max",
        "mp_max",
        "attack_interval",
        "attack_reach",
        "move_speed",
        "attack_speed",
        "cast_speed",
    ];
    let report = fixture(true, "'normal'", "hp", modifiers, "self");
    assert!(report.is_ok(), "{:?}", report.problems);
}

#[test]
fn t_tst_041_speed_status_must_be_reachable_from_the_skill_aim() {
    assert_only_problem(
        fixture(true, "'normal'", "hp", SPEED, "enemies"),
        "skill 81, effect order 0: status ID 2 has no compatible target",
    );
}

#[test]
fn t_tst_041_complete_damageability_and_effects_release_passes() {
    let report = fixture(true, "'normal'", "hp", SPEED, "self");
    assert!(report.is_ok(), "{:?}", report.problems);
}

#[test]
fn t_tst_041_damage_probe_is_independent_of_spawn_order_and_other_templates() {
    let report = |spawns: &[&str]| {
        let zone = format!(
            "format = 1\nstart = {{ position = [7, 0, 7], heading = 0 }}\n{}",
            spawns.join("\n")
        );
        probe_fixture(
            true,
            "'normal'",
            "hp",
            SPEED,
            "self",
            ProbeOptions {
                rules: r#"
return {
    hit_chance = function(_, target)
        assert(target.template.id ~= 71, "broken only for this template")
        return if target.position[1] == 8 then "miss" else "normal"
    end,
    damage = function(_, target, action)
        local hp = if target.template.id == 72 and action.grade ~= "miss" then 10 else 0
        return {hp = hp, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
}
"#,
                zone: &zone,
                ..ProbeOptions::default()
            },
        )
        .problems
        .into_iter()
        .map(|problem| problem.message)
        .filter(|message| message.starts_with("TST-041 damageability:"))
        .collect::<Vec<_>>()
    };
    let broken = "[[spawn]]\ntemplate = 71\nposition = [7, 0, 7]";
    let low = "[[spawn]]\ntemplate = 72\nposition = [8, 0, 7]";
    let high = "[[spawn]]\ntemplate = 72\nposition = [9, 0, 7]";
    let forward = report(&[broken, low, high]);
    let reverse = report(&[high, low, broken]);
    let alone = report(&[low, high]);

    assert_eq!(forward, reverse);
    assert_eq!(forward.len(), 2, "{forward:?}");
    assert_eq!(alone.len(), 1, "{alone:?}");
    assert!(forward.contains(&alone[0]), "{forward:?}");
    assert!(alone[0].contains("monster template IDs 72 (1), class 1, level 1: never hit"));
}

#[test]
fn t_tst_044_damageability_above_default_max_is_a_warning() {
    let report = probe_fixture(
        true,
        "'normal'",
        "0",
        SPEED,
        "self",
        ProbeOptions {
            monster_level: 11,
            ..ProbeOptions::default()
        },
    );
    assert!(report.is_ok(), "{:?}", report.problems);
    let warnings: Vec<_> = damage_warnings(&report).collect();
    assert_eq!(warnings.len(), 1, "{:?}", report.warnings);
    assert!(warnings[0].contains(
        "monster template IDs 71 (1), class 1, level 4: hit for 0 (damage or immunity) (monster level 11)"
    ));
}

#[test]
fn t_tst_044_damageability_at_default_max_is_an_error() {
    let report = probe_fixture(
        true,
        "'normal'",
        "0",
        SPEED,
        "self",
        ProbeOptions {
            monster_level: 10,
            ..ProbeOptions::default()
        },
    );
    assert!(damage_warnings(&report).next().is_none(), "{:?}", report.warnings);
    assert_only_problem(report, "hit for 0 (damage or immunity) (monster level 10)");
}

#[test]
fn t_tst_044_damage_level_max_override_moves_error_boundary() {
    let report = probe_fixture(
        true,
        "'normal'",
        "0",
        SPEED,
        "self",
        ProbeOptions {
            monster_level: 11,
            damage_level_max: "damage_level_max = 11",
            ..ProbeOptions::default()
        },
    );
    assert!(damage_warnings(&report).next().is_none(), "{:?}", report.warnings);
    assert_only_problem(report, "hit for 0 (damage or immunity) (monster level 11)");
}

/// TST-041 (Q-2652): the monsters of a zone in `check.damage_skip_zones` are left out of the damageability check, so a
/// strike that never does damage there is no error; the same monster elsewhere still is (above).
#[test]
fn t_tst_041_q_2652_damage_skip_zones_leaves_their_monsters_out() {
    let report = probe_fixture(
        true,
        "'normal'",
        "0",
        SPEED,
        "self",
        ProbeOptions {
            damage_level_max: "damage_skip_zones = [1]",
            ..ProbeOptions::default()
        },
    );
    assert!(
        !report
            .problems
            .iter()
            .any(|problem| problem.message.starts_with("TST-041 damageability:")),
        "{:?}",
        report.problems
    );
    assert!(damage_warnings(&report).next().is_none(), "{:?}", report.warnings);
}

#[test]
fn t_tst_044_level_points_all_go_on_the_first_favoured_stat() {
    let damage = "if attacker.stats.strength == 11 and attacker.stats.focus == 29 then hp else 0";
    let report = fixture(true, "'normal'", damage, SPEED, "self");
    assert!(report.is_ok(), "{:?}", report.problems);
}

#[test]
fn t_tst_044_familiar_self_status_does_not_require_npc_effect() {
    let report = probe_fixture(
        true,
        "'normal'",
        "hp",
        SPEED,
        "self",
        ProbeOptions {
            caster: "familiar",
            ..ProbeOptions::default()
        },
    );
    assert!(report.is_ok(), "{:?}", report.problems);
}

#[test]
fn t_tst_044_npc_self_status_requires_npc_effect() {
    // A self aim with `npcs` excludes player casters. The NPC combat row supplies the caster.
    let report = |npc_effect| {
        probe_fixture(
            true,
            "'normal'",
            "hp",
            SPEED,
            "self",
            ProbeOptions {
                skill_affects: "npcs",
                npc_effect,
                ..ProbeOptions::default()
            },
        )
    };
    assert_only_problem(report(false), "status ID 2 has no compatible target");
    let reachable = report(true);
    assert!(reachable.is_ok(), "{:?}", reachable.problems);
}
