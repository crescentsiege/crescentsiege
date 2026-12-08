use cs_server::data::skills::{EffectKind, SkillFlag, StatusEnd, StatusMod, StatusPersist};

use super::*;

const SKILLS: &str = r#"
[[row]]
id = 19
name = 'skill.test'
description = 'skill.test_desc'
icon = 'textures/bc1_rgb_mips.ktx2'
tree = 5
order = 4
classes = [1]
page = 1
required = 2
quest = 7
aim = 'ground'
affects = 'everyone'
range = 90
range_mode = 'reach'
range_scale = 2
aim_radius = 6
cast_time = 2
cooldown = 9
cooldown_group = 3
cast_slot = 'background'
cast_keep = 70
cancel_on_move = false
mp_cost = 2
hp_cost = 1
item = 120
item_count = 5
require_item = 121
weapon = [1, 9]
weapon_any = true
weapon_hand = 'left_first'
forms = [2]
no_form = true
zones = [1]
max_targets = 3
flight_speed = 14
projectile_count = 3
projectile_spread = 0.5
cast_action = 'cast'
release_action = 'attack'
stretch = false
flags = ['hidden', 'fixed', 'usable_silenced', 'usable_dead', 'no_queue', 'no_battle_music', 'extendable']
caster = 'familiar'
familiar_kinds = [1]
familiar_auto = true
cast_effect = 1
cast_joints = [2, -1]
release_effect = 1
release_joint = 1
projectile_effect = 1
projectile_joint = 2
projectile_motion = 'homing'
projectile_speed = 20
target_effect = 1
target_joint = 3
target_ground = true
shakes = true

[[row]]
id = 20
name = 'skill.second'

[[row]]
id = 21
name = 'skill.third'

[[row]]
id = 22
name = 'skill.fourth'

[[row]]
id = 23
name = 'skill.without_effects'
"#;

const EFFECTS: &str = r#"
[[row]]
skill = 19
order = 3
kind = 'status'
status = 3
after_hit = true
radius = 7
center = 'caster'
affects = 'friends'
beneficial = true
duration = 13
mods = [{ value = 'attack', add = -5, percent = 125 }]

[[row]]
skill = 19
order = 0
kind = 'strike'
amount = 3
percent = 120
hit_percent = 110
hit_mode = 'absolute'
element = 2

[[row]]
skill = 19
order = 1
kind = 'spell'
stat = 'mp'
amount = -4

[[row]]
skill = 19
order = 2
kind = 'over_time'
total = -12
status = 3
duration = 6
interval = 1.5

[[row]]
skill = 20
order = 0
kind = 'cure'
cure_side = 'any'
cure_statuses = [3]
cure_over_time = 'only'
cure_max = 4

[[row]]
skill = 20
order = 1
kind = 'resurrect'
hp_percent = 80
mp_percent = 90
experience_percent = 25
target_item = 500
target_item_count = 3
min_level = 4

[[row]]
skill = 20
order = 2
kind = 'warp'
warp = 'jump'
jump_radius = 16

[[row]]
skill = 20
order = 3
kind = 'transform'
form = 2
status = 3

[[row]]
skill = 21
order = 0
kind = 'taunt'

[[row]]
skill = 21
order = 1
kind = 'wear'

[[row]]
skill = 21
order = 2
kind = 'script'
rule = 'synthetic_effect'

[[row]]
skill = 21
order = 3
kind = 'extend'

[[row]]
skill = 22
order = 0
kind = 'familiar'
familiar_action = 'summon'

[[row]]
skill = 22
order = 1
kind = 'summon'
companion = 1

[[row]]
skill = 22
order = 2
kind = 'choice'
choice_list = 1
"#;

const STATUSES: &str = r#"
[[row]]
id = 3
key = 'ward'
name = 'status.ward'
icon = 'textures/bc1_rgb_mips.ktx2'
slot = 3
repeat = 'separate'
repeat_friendly = 'refuse_same_kind'
max_instances = 7
states = ['detect', 'rooted']
detect_range = 20
ends_on = ['death', 'move']
persist = 'real'
cancellable = 'always'
npc_effect = false
shown = false
visible = true
scale = 1.5
scale_rate = 2
flicker = 0.5
effect = 1
effect_joint = 2
tint = 0x11FF0080
tint_fade = 2
hide_others = true
hide_hands = true
start_message = 'status.begin'
end_message = 'status.end'
layer = 8
"#;

#[test]
fn t_sks_01_release_loads_typed_tables_and_all_effect_kinds() {
    let release = build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            ("tables/skills.toml", SKILLS),
            ("tables/skill_effects.toml", EFFECTS),
            (
                "tables/companion_kinds.toml",
                "[[row]]\nid=1\nkey='test_guard'\nrole='guard'\ntemplate=7",
            ),
            ("tables/statuses.toml", STATUSES),
            (
                "tables/skill_trees.toml",
                "[[row]]\nid=5\nlabel='tree.test'\ndescription='tree.desc'\nclasses=[1]\npage=1\nbutton=3\nforms=[2]",
            ),
            (
                "tables/skill_pages.toml",
                "[[row]]\nid=1\nkey='test'\nclasses=[1]\ncap_level=false\nmax=9",
            ),
            (
                "tables/class_changes.toml",
                "[[row]]\nfrom=1\nto=2\nlevel=9\nmoney=50\noffered=false\npages_reset=true",
            ),
            ("tables/classes.csv", "id,name\n1,class.one\n2,class.two\n"),
            ("tables/forms.csv", "id,scale,grow_from,grow_rate\n2,2,1,3\n"),
            (
                "tables/effects.toml",
                "[[row]]\nid=1\nlabel='Synthetic effect'\npreload=false",
            ),
            ("tables/npc_templates.toml", "[[row]]\nid=7\nkind='npc'"),
            (
                "tables/npc_combat.csv",
                "id,cast_skill,special_skill,special_chance,special_area,special_delay,heal_skill\n7,19,20,10000,true,2.25,21\n",
            ),
        ]),
        ..Default::default()
    });
    let work = TempDir::new().unwrap();
    let (config, _) = write_server_config(work.path(), &release, &work.path().join("server.sqlite"), "");
    let config = ServerConfig::load(Some(&config), &[]).unwrap();
    let bundle = content::load_content(&config.content).unwrap();
    let tables = &bundle.server_data.skills;
    let skill = tables.skills.as_ref().unwrap().get(19).unwrap();
    assert_eq!((skill.required, skill.tree, skill.quest), (2, Some(5), Some(7)));
    assert_eq!(skill.mp_cost, 2);
    assert!(skill.flags.contains(SkillFlag::Extendable));
    let effects = tables.effects.as_ref().unwrap();
    assert_eq!(
        effects.iter().map(|effect| effect.kind).collect::<Vec<_>>(),
        [
            EffectKind::Strike,
            EffectKind::Spell,
            EffectKind::OverTime,
            EffectKind::Status,
            EffectKind::Cure,
            EffectKind::Resurrect,
            EffectKind::Warp,
            EffectKind::Transform,
            EffectKind::Taunt,
            EffectKind::Wear,
            EffectKind::Script,
            EffectKind::Extend,
            EffectKind::Familiar,
            EffectKind::Summon,
            EffectKind::Choice,
        ],
    );
    assert_eq!(effects.for_skill(23).count(), 0);
    assert_eq!(
        effects
            .for_skill(19)
            .map(|effect| effect.order)
            .collect::<Vec<_>>(),
        [0, 1, 2, 3]
    );
    assert_eq!(
        effects.get(19, 3).unwrap().mods().collect::<Vec<_>>(),
        [StatusMod {
            value: "attack",
            add: -5,
            percent: 125,
            overrides: false,
        }],
    );
    let status = tables.status(3).unwrap();
    assert_eq!(status.slot(), 3);
    assert_eq!(status.persist, StatusPersist::Real);
    assert!(status.ends_on.contains(StatusEnd::Death));
    assert_eq!(status.effect, Some(1));
    assert_eq!(tables.trees.as_ref().unwrap().get(5).unwrap().button, 3);
    assert_eq!(tables.page(1).unwrap().max, 9);
    let change = tables.class_changes.as_ref().unwrap().get(1, 2).unwrap();
    assert!(change.pages_reset);
    assert!(!change.offered);
    assert_eq!(change.money, 50);
    let combat = bundle.server_data.npc(7).unwrap().combat;
    assert_eq!(
        (combat.cast_skill, combat.special_skill, combat.heal_skill),
        (Some(19), Some(20), Some(21))
    );
    assert_eq!(combat.special_chance, 10_000);
    assert!(combat.special_area);
    assert_eq!(combat.special_delay, 2.25);
}

#[test]
fn t_sks_01_release_rejects_npc_skill_without_a_target_table() {
    let release = build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            ("tables/npc_templates.toml", "[[row]]\nid=7\nkind='npc'"),
            ("tables/npc_combat.toml", "[[row]]\nid=7\ncast_skill=19"),
        ]),
        ..Default::default()
    });
    let work = TempDir::new().unwrap();
    let (config, _) = write_server_config(work.path(), &release, &work.path().join("server.sqlite"), "");
    let config = ServerConfig::load(Some(&config), &[]).unwrap();
    let error = content::load_content(&config.content).unwrap_err().to_string();
    assert!(error.contains("tables/npc_combat.cstbl"), "{error}");
    assert!(
        error.contains("row key 7, column cast_skill: missing key 19"),
        "{error}"
    );
}

#[test]
fn sks_130_more_than_256_trees_refuses_the_release() {
    use std::fmt::Write as _;

    let mut trees = String::new();
    for id in 1..=257 {
        writeln!(trees, "[[row]]\nid={id}\nlabel='tree.synthetic'").unwrap();
    }
    let release = build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([("tables/skill_trees.toml", trees.as_str())]),
        ..Default::default()
    });
    let work = TempDir::new().unwrap();
    let (config, _) = write_server_config(work.path(), &release, &work.path().join("server.sqlite"), "");
    let config = ServerConfig::load(Some(&config), &[]).unwrap();
    let error = content::load_content(&config.content).unwrap_err().to_string();
    assert!(error.contains("at most 256 rows"), "{error}");
}
