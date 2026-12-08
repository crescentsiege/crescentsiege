use std::{collections::BTreeMap, env, fmt::Write, str::FromStr};

use super::super::{BuiltRelease, ReleaseOverrides, build_synthetic_release};

pub(super) struct Scenario {
    pub zone: u16,
    pub seed: u64,
    pub nation: u8,
    pub level: u16,
    pub monster: u32,
    pub site: Option<[f32; 3]>,
    pub trainer: Option<(u32, Option<[f32; 3]>)>,
    pub ranged: (u32, Option<u32>),
    pub special: (u32, Option<u32>),
    /// None when the profile has no `healer` template: the healer case is skipped with a reason.
    pub healer: Option<u32>,
    pub healer_skill: Option<u32>,
    pub special_strikes: Option<u32>,
    pub kind_skills: BTreeMap<String, u32>,
    pub class_items: BTreeMap<u16, u32>,
    pub page_spends: BTreeMap<u32, (u8, u16)>,
    pub instant: Option<u32>,
    pub timed: Option<u32>,
    pub area: Option<u32>,
    pub buff: u32,
    pub debuff: Option<u32>,
    pub heal: Option<u32>,
    pub cooldown_probe: u32,
    pub far: Option<f32>,
}

fn var<T: FromStr>(key: &str) -> Option<T> {
    env::var_os(format!("CS_M9_EXIT_{key}")).map(|text| {
        text.to_str()
            .and_then(|text| text.parse().ok())
            .unwrap_or_else(|| panic!("invalid CS_M9_EXIT_{key}"))
    })
}

fn required<T: FromStr>(key: &str) -> T {
    var(key).unwrap_or_else(|| panic!("set CS_M9_EXIT_{key}"))
}

fn list(key: &str) -> impl Iterator<Item = String> {
    var::<String>(key)
        .unwrap_or_default()
        .split(',')
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>()
        .into_iter()
}

fn xyz(key: &str) -> Option<[f32; 3]> {
    var::<String>(key).map(|text| {
        text.split(',')
            .map(|part| part.parse::<f32>().ok().filter(|v| v.is_finite()).expect(key))
            .collect::<Vec<_>>()
            .try_into()
            .expect(key)
    })
}

impl Scenario {
    pub fn cast_probes(&self) -> impl Iterator<Item = (&'static str, u32)> {
        [
            ("CS_M9_EXIT_INSTANT", self.instant),
            ("CS_M9_EXIT_TIMED", self.timed),
            ("CS_M9_EXIT_AREA", self.area),
            ("CS_M9_EXIT_BUFF", Some(self.buff)),
            ("CS_M9_EXIT_DEBUFF", self.debuff),
            ("CS_M9_EXIT_HEAL", self.heal),
            ("CS_M9_EXIT_COOLDOWN_PROBE", Some(self.cooldown_probe)),
        ]
        .into_iter()
        .filter_map(|(name, id)| Some((name, id?)))
    }

    pub fn external() -> Self {
        assert_eq!(var("PLAYER_COUNT").unwrap_or(2), 2);
        assert_eq!(var("HELPER_GM").unwrap_or(3), 3);
        let npc = |name, skill| (required(name), var(skill));
        Self {
            zone: required("ZONE"),
            seed: var("SEED").unwrap_or(904_016),
            nation: var("NATION").unwrap_or(1),
            level: var("LEVEL").unwrap_or(2),
            monster: required("MONSTER"),
            site: xyz("MONSTER_XYZ"),
            trainer: var("TRAINER").map(|id| (id, xyz("TRAINER_XYZ"))),
            ranged: npc("RANGED", "RANGED_SKILL"),
            special: npc("SPECIAL", "SPECIAL_SKILL"),
            healer: var("HEALER"),
            healer_skill: var("HEALER_SKILL"),
            special_strikes: var("SPECIAL_STRIKES"),
            kind_skills: list("KIND_SKILLS")
                .map(|entry| {
                    let (kind, skill) = entry.split_once(':').expect("KIND_SKILLS kind:skill");
                    (kind.to_owned(), skill.parse().unwrap())
                })
                .collect(),
            class_items: list("CLASS_ITEMS")
                .map(|entry| {
                    let (class, item) = entry.split_once(':').expect("CLASS_ITEMS class:item");
                    (class.parse().unwrap(), item.parse().unwrap())
                })
                .collect(),
            page_spends: list("PAGE_SPENDS")
                .map(|entry| {
                    let (skill, spend) = entry.split_once(':').expect("PAGE_SPENDS skill:page:points");
                    let (page, count) = spend.split_once(':').expect("PAGE_SPENDS skill:page:points");
                    (
                        skill.parse().unwrap(),
                        (page.parse().unwrap(), count.parse().unwrap()),
                    )
                })
                .collect(),
            instant: var("INSTANT"),
            timed: var("TIMED"),
            area: var("AREA"),
            buff: required("BUFF"),
            debuff: var("DEBUFF"),
            heal: var("HEAL"),
            cooldown_probe: required("COOLDOWN_PROBE"),
            far: var("FAR_DISTANCE_M"),
        }
    }

    pub fn synthetic() -> Self {
        Self {
            zone: 1,
            seed: 904_016,
            nation: 1,
            level: 2,
            monster: 1,
            site: Some([12.0, 0.0, 12.0]),
            trainer: None,
            ranged: (2, Some(20)),
            special: (3, Some(20)),
            healer: Some(4),
            healer_skill: Some(21),
            special_strikes: None,
            kind_skills: BTreeMap::new(),
            class_items: BTreeMap::new(),
            page_spends: BTreeMap::from([(2, (1, 2))]),
            instant: Some(1),
            timed: Some(2),
            area: Some(13),
            buff: 14,
            debuff: None,
            heal: Some(15),
            cooldown_probe: 2,
            far: Some(16.0),
        }
    }
}

pub(super) const GM_ONLY_SCRIPT: u32 = 17;
pub(super) const LEVEL_UP_SKILL: u32 = 22;
pub(super) const RESTRICTED_WARP: u32 = 7;
pub(super) const ZONE_WARP: u32 = 23;

#[derive(PartialEq)]
enum ExtraProbe {
    None,
    LevelUp,
    Zone,
}

pub(super) fn release(with_transform_setup: bool) -> BuiltRelease {
    build_release(with_transform_setup, true, ExtraProbe::None)
}

pub(super) fn release_with_inert_npc_status() -> BuiltRelease {
    build_release(false, false, ExtraProbe::None)
}

pub(super) fn release_with_level_up() -> BuiltRelease {
    build_release(false, true, ExtraProbe::LevelUp)
}

pub(super) fn release_with_zone_restrictions() -> BuiltRelease {
    build_release(false, true, ExtraProbe::Zone)
}

fn build_release(with_transform_setup: bool, npc_effect: bool, extra: ExtraProbe) -> BuiltRelease {
    // The first twelve IDs are the lowest candidates for each M9 effect kind.
    let skills = [
        (
            1,
            "strike",
            "range = 3\ncooldown = 2.1\nmp_cost = 2\nhp_cost = 1\nitem = 1001\nitem_count = 2",
            "hit_mode = 'relative'\namount = 2",
        ),
        (
            2,
            "spell",
            "range = 8\ncast_time = 0.48\ncooldown = 2.8\nmp_cost = 6\npage = 1\nrequired = 2",
            "amount = -12",
        ),
        (
            3,
            "over_time",
            "range = 6",
            "status = 2\namount = -2\ntotal = -12\nduration = 0.6\ninterval = 0.2",
        ),
        (
            4,
            "status",
            "aim = 'self'\naffects = 'self'\nflags = ['extendable']",
            "status = 1\nduration = 1",
        ),
        (
            5,
            "cure",
            "aim = 'friend_or_self'\naffects = 'friends'\nrange = 4",
            "cure_statuses = [2]",
        ),
        (
            6,
            "resurrect",
            "aim = 'target'\naffects = 'dead_friends'\nrange = 4",
            "hp_percent = 30\nmp_percent = 20",
        ),
        (
            RESTRICTED_WARP,
            "warp",
            "aim = 'friend_or_self'\naffects = 'friends'\nrange = 4",
            "warp = 'to_caster'",
        ),
        (
            8,
            "transform",
            "aim = 'self'\naffects = 'self'",
            if with_transform_setup {
                "status = 3\nform = 1\nduration = 8\nmods = [{value = 'cast_speed', add = 0, percent = 200}]"
            } else {
                "status = 3\nform = 1\nduration = 0.5"
            },
        ),
        (9, "taunt", "affects = 'npcs'\nrange = 4", ""),
        (
            10,
            "wear",
            "aim = 'friend_or_self'\naffects = 'friends'\nrange = 4",
            "amount = -2",
        ),
        (
            11,
            "script",
            "aim = 'self'\naffects = 'self'",
            "rule = 'exit_effect'",
        ),
        (
            12,
            "extend",
            "aim = 'own_status'\naffects = 'self'",
            "percent = 50",
        ),
        (
            13,
            "spell",
            "aim = 'ground'\nrange = 8",
            "radius = 2\namount = -3\nstat = 'mp'",
        ),
        (
            14,
            "status",
            "aim = 'friend_or_self'\naffects = 'friends'\nrange = 4",
            "status = 1\nduration = 0.45",
        ),
        (
            15,
            "spell",
            "aim = 'friend_or_self'\naffects = 'friends'\nrange = 4",
            "amount = 12",
        ),
        (
            16,
            "status",
            "aim = 'friend_or_self'\naffects = 'friends'\nrange = 4",
            "status = 2\nduration = 10\nbeneficial = false",
        ),
        (
            GM_ONLY_SCRIPT,
            "script",
            "aim = 'self'\naffects = 'self'\npage = 2\nrequired = 1",
            "rule = 'exit_effect'",
        ),
        (20, "spell", "range = 10\ncast_time = 0.2", "amount = -2"),
        (
            21,
            "spell",
            "aim = 'friend_or_self'\naffects = 'friends'\nrange = 6",
            "amount = 35",
        ),
    ];
    let mut skill_rows = String::new();
    let mut effect_rows = String::new();
    for (id, kind, skill, effect) in skills {
        let effect = if extra == ExtraProbe::Zone && id == 14 {
            "status = 4\nduration = 0.45"
        } else {
            effect
        };
        writeln!(
            skill_rows,
            "[[row]]\nid = {id}\nname = 'exit.skill.{id}'\n{skill}"
        )
        .unwrap();
        if with_transform_setup && id == 2 {
            skill_rows.push_str("forms = [1]\n");
        }
        if extra == ExtraProbe::Zone && id == RESTRICTED_WARP {
            skill_rows.push_str("zones = [2]\n");
            writeln!(
                skill_rows,
                "[[row]]\nid = {ZONE_WARP}\nname = 'exit.skill.zone_warp'\n{skill}\nzones = [1]"
            )
            .unwrap();
            writeln!(
                effect_rows,
                "[[row]]\nskill = {ZONE_WARP}\norder = 0\nkind = '{kind}'\n{effect}"
            )
            .unwrap();
        }
        writeln!(
            effect_rows,
            "[[row]]\nskill = {id}\norder = 0\nkind = '{kind}'\n{effect}"
        )
        .unwrap();
    }
    if with_transform_setup {
        // The setup cast consumes skill RNG before the form-gated spell runs.
        effect_rows.push_str("[[row]]\nskill = 8\norder = 1\nkind = 'spell'\namount = -1\n");
    }
    if extra == ExtraProbe::LevelUp {
        writeln!(
            skill_rows,
            "[[row]]\nid = {LEVEL_UP_SKILL}\nname = 'exit.skill.lethal'\naim = 'ground'\nrange = 8\nmp_cost = 5"
        )
        .unwrap();
        writeln!(
            effect_rows,
            "[[row]]\nskill = {LEVEL_UP_SKILL}\norder = 0\nkind = 'script'\nradius = 2\nrule = 'exit_lethal'"
        )
        .unwrap();
    }
    let mut templates = String::new();
    for id in 1..=4 {
        writeln!(templates, "[[row]]\nid = {id}\nkind = 'monster'\nnation = 2").unwrap();
    }
    let zone_rows = super::super::zone_rows().replace(
        "id = 1",
        "id = 1
hostility = 1",
    );
    let mut statuses =
        format!("{STATUSES}\n[[row]]\nid = 2\nkey = 'exit_poison'\nlayer = 1\nnpc_effect = {npc_effect}");
    if extra == ExtraProbe::Zone {
        // Leave a visible self buff in the profile and hide B's buff.
        statuses.push_str("\n[[row]]\nid = 4\nkey = 'exit_quiet_ward'\n");
    }
    let combat = COMBAT.replace("mp_max = 30", "mp_max = 30\nexperience = 10");
    let mut overrides = ReleaseOverrides {
        zone_rows: Some(zone_rows),
        extra_files: BTreeMap::from([
            (
                "profile/profile.toml",
                "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '1.0'\n[parts]\nvalues = ['looks','skills','npc','level','combat']",
            ),
            ("profile/combat.toml", "gm_immune = false"),
            ("profile/skills.toml", ""),
            ("profile/npc.toml", "think_interval = 0.05\nheal_threshold = 0.9"),
            ("profile/level.toml", "max = 2"),
            ("profile/rules/exit.luau", RULES),
            ("profile/rules/regen.luau", super::super::NO_REGEN),
            // The scripted debuff steps target the other player.
            (
                "tables/hostility.toml",
                "[[row]]
id=1
players='all'",
            ),
            ("tables/skills.toml", skill_rows.as_str()),
            ("tables/skill_effects.toml", effect_rows.as_str()),
            ("tables/forms.toml", "[[row]]\nid = 1"),
            (
                "tables/classes.toml",
                "[[row]]\nid = 1\nname = 'exit.class.first'\n[[row]]\nid = 2\nname = 'exit.class.second'",
            ),
            ("tables/statuses.toml", statuses.as_str()),
            (
                "tables/skill_pages.toml",
                "[[row]]\nid = 1\nkey = 'exit'\nclasses = [1]\n[[row]]\nid = 2\nkey = 'npc'",
            ),
            ("tables/stats.toml", "[[row]]\nid = 27\nkey = 'free_skill_points'"),
            ("tables/levels.toml", "[[row]]\nlevel = 1\nexperience = 10"),
            (
                "tables/items.toml",
                "[[row]]\nid = 1001\nname = 'exit.reagent'\nstack_max = 20\n[[row]]\nid = 1002\nname = 'exit.armour'\ncategory = 'armour'\nslots = [0]\ndurability_max = 100",
            ),
            (
                "tables/equipment_slots.toml",
                "[[row]]\nid = 0\nkey = 'exit_armour'",
            ),
            ("tables/npc_templates.toml", templates.as_str()),
            ("tables/npc_combat.toml", COMBAT),
        ]),
        ..Default::default()
    };
    if extra == ExtraProbe::LevelUp {
        overrides.extra_files.extend([
            ("profile/level.toml", "max = 3"),
            (
                "tables/levels.toml",
                "[[row]]\nlevel = 1\nexperience = 5\n[[row]]\nlevel = 2\nexperience = 10",
            ),
            ("tables/npc_combat.toml", combat.as_str()),
            (
                "profile/rules/level_up_probe.luau",
                "return {exit_lethal = function()
                    return {hp = -1000, mp = 0, statuses = {}, result = 'hit'}
                end}",
            ),
        ]);
    }
    build_synthetic_release(overrides)
}

const STATUSES: &str = "
[[row]]
id = 1
key = 'exit_ward'
visible = true
[[row]]
id = 3
key = 'exit_form'
visible = true
";

const COMBAT: &str = "
[[row]]
id = 1
hp_max = 500
mp_max = 30
aggression = 'passive'
[[row]]
id = 2
attack_style = 'ranged'
attack_range = 8
attack_interval = 1
cast_skill = 20
[[row]]
id = 3
hp_max = 200
attack_range = 3
attack_interval = 0.25
special_skill = 20
special_chance = 2500
[[row]]
id = 4
flags = ['healer']
heal_skill = 21
attack_range = 6
idle_time = 0.1
aggression = 'peaceful'
";

const RULES: &str = r#"
return {
    derive_stats = function()
        return {hp_max = 200, mp_max = 80, attack_reach = 2, attack_interval = 0.25}
    end,
    hit_chance = function() return "normal" end,
    damage = function(caster)
        return {hp = if caster.kind == "player" then 30 else 1, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
    skill_hit = function(caster, target, skill, effect, rng)
        return if rng:int(1, 4) == 1 then "critical" else "normal"
    end,
    skill_damage = function(caster, target, skill, effect, grade, power, rng)
        local hp = if skill.id == 1 then rng:int(8, 12) else rng:int(2, 6)
        return {hp = hp, mp = if effect.kind == "strike" or effect.stat == "mp" then 2 else 0, attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
    skill_cost = function(caster, skill)
        return {hp = skill.hp_cost, mp = skill.mp_cost + 1, item = skill.item, item_count = skill.item_count}
    end,
    skill_over_time = function(caster, target, skill, effect, rng)
        return {ticks = 3, tick = -rng:int(2, 4), interval = 0.2}
    end,
    status_values = function(caster, target, skill, effect)
        return {duration = effect.duration, mods = effect.mods}
    end,
    wear_amount = function(event, character, item, amount)
        return if event == "skill" then amount + 1 else 0
    end,
    resurrect_vitals = function()
        return {hp = 71, mp = 13, experience = 0}
    end,
    exit_effect = function(caster, target, skill, effect, rng)
        return {hp = -rng:int(4, 9), mp = -3, statuses = {}, result = "critical"}
    end,
}
"#;
