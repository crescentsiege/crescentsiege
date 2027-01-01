use std::collections::{BTreeMap, BTreeSet};

use cs_formats::table::Value;
use cs_formats::zone_server::{Spawn, SpawnArea};
use cs_profile::ProfileValue;
use cs_profile::engine::server::{DAMAGE_LEVEL_MAX, DAMAGE_SKIP_ZONES};
use cs_script::Rng;
use cs_storage::{CharId, Character, CharacterState, GmLevel};

use crate::content::RuleSource;
use crate::data::{NpcDefinition, NpcKind};
use crate::world::{Characters, Stats};
use crate::zone::{
    BasicStrikeResult, probe_basic_strike,
    rules::{CharacterRuleInput, EntityView, Rules, player_view},
    spawned_npc_view,
};

use super::{ContentBundle, ContentDiagnostics, ContentProblem, hosted_spawns};

const STRIKES: usize = 100;
const SEED: u64 = 0x5453_5430_3431;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stage {
    Ineligible,
    Refused,
    NeverHit,
    HitForZero,
}

impl Stage {
    fn message(self) -> &'static str {
        match self {
            Self::Ineligible => "refused by WLD-083 (attackable, nation or target HP)",
            Self::Refused => "refused by npc_strike_allowed",
            Self::NeverHit => "never hit (hit_chance)",
            Self::HitForZero => "hit for 0 (damage or immunity)",
        }
    }
}

pub(super) fn check(bundle: &ContentBundle, diagnostics: &mut ContentDiagnostics) {
    // TST-041 (Q-2652): the zones of `check.damage_skip_zones` are places made for groups; their monsters are left out.
    let skipped: BTreeSet<u16> = bundle
        .profile
        .list(DAMAGE_SKIP_ZONES)
        .into_iter()
        .flatten()
        .filter_map(|zone| match zone {
            ProfileValue::Int(zone) => u16::try_from(*zone).ok(),
            _ => None,
        })
        .collect();
    let mut spawns = BTreeMap::new();
    for (hosted, row) in hosted_spawns(bundle) {
        if row.npc.template.kind != NpcKind::Monster || skipped.contains(&hosted.id) {
            continue;
        }
        let position = spawn_position(row.spawn, hosted.data.start.position);
        // A template may have several placements in this zone. Use the
        // lowest (x, y, z) so reordering its spawn rows keeps the same input.
        let (_, chosen) = spawns
            .entry((hosted.id, row.npc.template.id))
            .or_insert((row.npc, position));
        if position
            .iter()
            .zip(chosen.iter())
            .map(|(a, b)| a.total_cmp(b))
            .find(|order| !order.is_eq())
            .is_some_and(|order| order.is_lt())
        {
            *chosen = position;
        }
    }
    if spawns.is_empty() {
        return;
    }
    let classes = creation_characters(bundle);
    if classes.is_empty() {
        return;
    }
    let (stats, source) = match probe_inputs(bundle) {
        Ok(probe) => probe,
        Err(error) => {
            diagnostics
                .problems
                .push(ContentProblem::release(format!("TST-041 damageability: {error}")));
            return;
        }
    };
    let protect_nation = bundle.profile.bool("combat.protect_own_nation").unwrap_or(true);
    let damage_level_max = bundle.profile.int(DAMAGE_LEVEL_MAX).unwrap_or(10);
    // Resolves an unset `attack_range` (Q-1781); the engine declares the key with a default.
    let melee_reach = bundle.profile.float("npc.melee_reach").unwrap_or_default();
    let mut report = |monster_level, problem| {
        if i64::from(monster_level) <= damage_level_max {
            diagnostics.problems.push(problem);
        } else {
            diagnostics.warnings.push(problem);
        }
    };
    let class_table = bundle.profile.front_data().creation.table("classes");
    let attack_stats: BTreeMap<_, _> = classes
        .keys()
        .filter_map(|&class| {
            let row = class_table?.get(u32::from(class))?;
            let Value::List(favoured) = row.get("favoured")? else {
                return None;
            };
            let Value::UInt(id) = favoured.first()? else {
                return None;
            };
            Some((class, u16::try_from(*id).ok()?))
        })
        .collect();

    let mut failures: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
    for ((zone, template), (definition, position)) in spawns {
        let monster_level = definition.template.level;
        let level = monster_level.clamp(1, stats.max_level());
        let target = match spawned_npc_view(2, definition, zone, position, melee_reach) {
            Ok(target) => target,
            Err(error) => {
                report(
                    monster_level,
                    ContentProblem::release(format!("TST-041 damageability: zone {zone}: {error}")),
                );
                continue;
            }
        };
        for (&class, candidates) in &classes {
            let mut furthest = Stage::Ineligible;
            let mut success = false;
            let seed = SEED ^ (u64::from(template) << 32 | u64::from(class) << 16 | u64::from(level));
            for character in candidates {
                if definition.combat.hp_max == 0
                    || !definition.template.attackable
                    || (protect_nation && character.nation == definition.template.nation)
                {
                    continue;
                }
                // A failed profile rule can disable itself for the lifetime of
                // its host. Keep that fallback state local to this candidate.
                let rules = match Rules::new(source) {
                    Ok(rules) => rules,
                    Err(error) => {
                        report(
                            monster_level,
                            ContentProblem::release(format!(
                                "TST-041 damageability: monster template {template}, class {class}, level {level}: {error}"
                            )),
                        );
                        break;
                    }
                };
                let mut character = character.clone();
                character.state.zone = zone;
                character.state.position = position;
                if let Some(&attack_stat) = attack_stats
                    .get(&class)
                    .filter(|_| rules.is_scripted("level_rewards"))
                    && let Err(error) = spend_level_points(&mut character, level, attack_stat, &stats, &rules)
                {
                    report(
                        monster_level,
                        ContentProblem::release(format!(
                            "TST-041 damageability: monster template {template}, class {class}, level {level}: {error}"
                        )),
                    );
                    continue;
                }
                character.state.level = level;
                let attacker = match attacker_view(&mut character, &stats, &rules) {
                    Ok(attacker) => attacker,
                    Err(error) => {
                        report(
                            monster_level,
                            ContentProblem::release(format!(
                                "TST-041 damageability: monster template {template}, class {class}, level {level}: derive_stats: {error}"
                            )),
                        );
                        continue;
                    }
                };
                match sample(&rules, &Rng::seeded(seed), &attacker, &target, definition) {
                    Ok(()) => {
                        success = true;
                        break;
                    }
                    Err(stage) => furthest = furthest.max(stage),
                }
            }
            if !success {
                failures
                    .entry((class, monster_level, furthest))
                    .or_default()
                    .insert(template);
            }
        }
    }
    for ((class, monster_level, stage), templates) in failures {
        let level = monster_level.clamp(1, stats.max_level());
        let clamped = if level == monster_level {
            String::new()
        } else {
            format!(" (monster level {monster_level})")
        };
        let ids = templates
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        report(
            monster_level,
            ContentProblem::release(format!(
                "TST-041 damageability: monster template IDs {ids} ({}), class {class}, level {level}: {}{clamped}",
                templates.len(),
                stage.message()
            )),
        );
    }
}

fn spend_level_points(
    character: &mut Character,
    level: u16,
    attack_stat: u16,
    stats: &Stats,
    rules: &Rules,
) -> Result<(), String> {
    let rng = Rng::seeded(SEED);
    for new_level in 2..=level {
        character.state.level = new_level;
        let view = stats
            .live_view(character, 1, None, 0, rules, &Default::default())
            .map_err(|error| format!("derive_stats at level {new_level}: {error}"))?;
        if stats.refill_on_level {
            character.state.hp = view.rule_stats.hp_max;
            character.state.mp = view.rule_stats.mp_max;
        }
        let input = CharacterRuleInput::live(
            character,
            &view.rule_stats.base,
            view.spawn.form,
            view.spawn.state,
            view.rule_stats.equipment.clone(),
            view.rule_stats.inventory_profile.as_deref(),
        )
        .for_player_rule(&view.rule_stats);
        // A failing rule falls back to its default and only logs; this names what the rule saw, without values.
        tracing::debug!(
            race = character.race,
            class = character.class,
            new_level,
            base_stats = ?view.rule_stats.base.keys().collect::<Vec<_>>(),
            "TST-041 levelling calls level_rewards"
        );
        let rewards = rules
            .level_rewards(&input, new_level, &rng)
            .map_err(|error| format!("level_rewards at level {new_level}: {error}"))?;
        if let Some(points) = rewards
            .and_then(|reward| reward.field("stat_points"))
            .and_then(|points| points.as_int())
            .and_then(|points| i32::try_from(points).ok())
            && let Some(stat) = character
                .state
                .stats
                .iter_mut()
                .find(|stat| stat.id == attack_stat)
        {
            stat.value = stat.value.saturating_add(points);
        }
    }
    Ok(())
}

pub(super) fn probe_rules(bundle: &ContentBundle) -> Result<(Stats, Rules), String> {
    let (stats, source) = probe_inputs(bundle)?;
    let rules = Rules::new(source).map_err(|error| error.to_string())?;
    Ok((stats, rules))
}

fn probe_inputs(bundle: &ContentBundle) -> Result<(Stats, &RuleSource), String> {
    let stats = Stats::load(bundle).map_err(|error| error.to_string())?;
    let source = bundle
        .zone_rules
        .as_ref()
        .ok_or("zone rule source is unavailable")?;
    Ok((stats, source))
}

fn sample(
    rules: &Rules,
    rng: &Rng,
    attacker: &EntityView,
    target: &EntityView,
    definition: NpcDefinition<'_>,
) -> Result<(), Stage> {
    let mut stage = Stage::Refused;
    for _ in 0..STRIKES {
        let result = probe_basic_strike(rules, rng, attacker, target, definition);
        stage = match result {
            BasicStrikeResult::Damaged => return Ok(()),
            BasicStrikeResult::Refused => stage,
            BasicStrikeResult::Miss => stage.max(Stage::NeverHit),
            BasicStrikeResult::NoDamage => Stage::HitForZero,
        };
    }
    Err(stage)
}

fn spawn_position(spawn: &Spawn, start: [f32; 3]) -> [f32; 3] {
    spawn.position.unwrap_or_else(|| match spawn.area {
        Some(SpawnArea::Rect { rect: [x, z, ..] } | SpawnArea::Circle { circle: [x, z, _] }) => {
            [x, start[1], z]
        }
        None => start,
    })
}

fn attacker_view(
    character: &mut Character,
    stats: &Stats,
    rules: &Rules,
) -> Result<EntityView, crate::world::CharacterError> {
    let projected = stats.live_view(character, 1, None, 0, rules, &Default::default())?;
    character.state.hp = projected.rule_stats.hp_max;
    character.state.mp = projected.rule_stats.mp_max;
    Ok(player_view(
        character,
        &projected.spawn,
        &projected.rule_stats,
        GmLevel::Player,
        "standing",
    ))
}

pub(super) fn creation_characters(bundle: &ContentBundle) -> BTreeMap<u16, Vec<Character>> {
    let tables = &bundle.profile.front_data().creation;
    let characters = Characters::new(bundle);
    let mut choices = BTreeMap::<_, Vec<_>>::new();
    for class in tables
        .class_ids()
        .into_iter()
        .filter_map(|id| u16::try_from(id).ok())
    {
        for race in tables
            .race_ids()
            .into_iter()
            .filter_map(|id| u16::try_from(id).ok())
        {
            let Some(row) = tables.creation(race.into(), class.into()) else {
                continue;
            };
            for nation in tables
                .nation_ids()
                .into_iter()
                .filter_map(|id| u8::try_from(id).ok())
            {
                let Some(stats) = characters.playability_stats(nation, race, class, &row) else {
                    continue;
                };
                let inventory = bundle.inventory.starting_equipment(&row, 0).into();
                choices.entry(class).or_default().push(Character {
                    id: CharId(1),
                    account_id: None,
                    world: 1,
                    slot: Some(0),
                    name: "Playability".into(),
                    nation,
                    race,
                    class,
                    appearance: vec![0, 0],
                    state: CharacterState {
                        stats,
                        inventory,
                        hp: 1,
                        ..CharacterState::default()
                    },
                    deleted_at: None,
                    created_at: 0,
                    last_saved_at: 0,
                    storage_serial_conflicts: Vec::new(),
                    blocked_characters: Vec::new(),
                });
            }
        }
    }
    choices
}
