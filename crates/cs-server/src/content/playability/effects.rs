use std::cell::OnceCell;
use std::collections::BTreeSet;

use cs_formats::table::{KeyRef, Value};
use cs_profile::{
    ProfileValue, compiled_table_id, engine::server::STATS, engine::skill_server::SKILL_EFFECTS,
};
use cs_storage::ZoneId;

use crate::content::ServerProfileSource;
use crate::data::skills::{Affects, Aim, Caster, EffectKind, Skill, SkillEffect};

use super::{ContentBundle, ContentProblem, damageability};

pub(super) fn check(bundle: &ContentBundle, problems: &mut Vec<ContentProblem>) {
    let tables = &bundle.server_data.skills;
    let Some(effects) = &tables.effects else { return };
    let stats: BTreeSet<_> = bundle
        .tables
        .get(STATS)
        .into_iter()
        .flat_map(|table| table.rows())
        .filter_map(|row| match row.get("key") {
            Some(Value::Str(key)) => Some(key),
            _ => None,
        })
        .collect();
    let npc_skills: BTreeSet<_> = bundle
        .server_data
        .combat()
        .into_iter()
        .flat_map(|table| table.iter())
        .flat_map(|row| {
            [row.cast_skill, row.special_skill, row.heal_skill]
                .into_iter()
                .flatten()
        })
        .collect();
    let visual_effects = OnceCell::new();
    let derived_values = OnceCell::new();
    for effect in effects.iter().filter(|effect| effect.mods().next().is_some()) {
        let mut report = |link| {
            problems.push(ContentProblem::asset(
                compiled_table_id(SKILL_EFFECTS),
                format!(
                    "TST-041 reachable effects: skill {}, effect order {}: {link}",
                    effect.skill, effect.order
                ),
            ))
        };
        let Some(skill) = tables.skills.as_ref().and_then(|table| table.get(effect.skill)) else {
            report("skill_effects.skill does not resolve in skills".to_owned());
            continue;
        };
        if !applies_modifiers(&effect) {
            report("skill_effects.kind does not apply status modifiers".to_owned());
            continue;
        }
        let Some(status_id) = effect.status else {
            report("skill_effects.status is missing".to_owned());
            continue;
        };
        let Some(status) = tables.statuses.as_ref().and_then(|table| table.get(status_id)) else {
            report(format!(
                "skill_effects.status ID {status_id} does not resolve in statuses"
            ));
            continue;
        };
        if let Some(id) = status.effect {
            let table = visual_effects.get_or_init(|| {
                bundle
                    .profile
                    .tables()
                    .open_from(&ServerProfileSource(&bundle.resolver), "effects")
                    .ok()
            });
            if !table
                .as_ref()
                .is_some_and(|table| table.get(KeyRef::U32(id)).is_some())
            {
                report(format!("status ID {status_id} effects ID {id} does not resolve"));
            }
        }
        for key in effect.mods().map(|m| m.value).collect::<BTreeSet<_>>() {
            let known = match key {
                "hp_max" | "mp_max" | "attack_interval" | "attack_reach" | "move_speed" | "attack_speed"
                | "cast_speed" => true,
                key if let Some(base) = key.strip_prefix("base.") => stats.contains(base),
                _ => {
                    let Ok(values) = derived_values.get_or_init(|| derive_values(bundle)) else {
                        continue;
                    };
                    values.contains(key)
                }
            };
            if !known {
                report(format!("status ID {status_id} has unknown modifier key {key}"));
            }
        }
        let reachable = if skill.caster == Caster::Familiar {
            can_land(&skill, &effect, Source::Familiar, status.npc_effect)
        } else {
            can_land(&skill, &effect, Source::Player, status.npc_effect)
                || (npc_skills.contains(&skill.id)
                    && can_land(&skill, &effect, Source::Npc, status.npc_effect))
        };
        if !reachable {
            report(format!(
                "status ID {status_id} has no compatible target for the skill aim and effect affects"
            ));
        }
    }
    if let Some(Err(error)) = derived_values.into_inner() {
        problems.push(ContentProblem::release(format!(
            "TST-041 reachable effects: could not inspect derive_stats values: {error}"
        )));
    }
}

fn derive_values(bundle: &ContentBundle) -> Result<BTreeSet<String>, String> {
    let (stats, rules) = damageability::probe_rules(bundle)?;
    let mut values = BTreeSet::new();
    for (class, candidates) in damageability::creation_characters(bundle) {
        let Some(mut character) = candidates.into_iter().next() else {
            continue;
        };
        let start = bundle
            .profile
            .list("characters.start")
            .into_iter()
            .flatten()
            .find_map(|row| {
                let ProfileValue::Record(fields) = row else {
                    return None;
                };
                let (ProfileValue::Int(nation), ProfileValue::Int(zone)) =
                    (fields.get("nation")?, fields.get("zone")?)
                else {
                    return None;
                };
                if *nation != i64::from(character.nation) {
                    return None;
                }
                bundle.hosted_zones.get(&ZoneId::try_from(*zone).ok()?)
            })
            .or_else(|| bundle.hosted_zones.values().next());
        if let Some(start) = start {
            character.state.zone = start.id;
            character.state.position = start.data.start.position;
        }
        let view = stats
            .live_view(&character, 1, None, 0, &rules, &Default::default())
            .map_err(|error| format!("class {class}: {error}"))?;
        // The live view keeps the rule's original values before applying status modifiers.
        values.extend(view.rule_stats.base_values.into_keys());
    }
    Ok(values)
}

fn applies_modifiers(effect: &SkillEffect<'_>) -> bool {
    matches!(effect.kind, EffectKind::Status | EffectKind::Transform)
        || (effect.kind == EffectKind::OverTime && effect.total != 0)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Player,
    Npc,
    Familiar,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Caster,
    PartyMember,
    Friend,
    Enemy,
    FriendlyNpc,
    EnemyNpc,
    DeadFriend,
    Owner,
}

impl Target {
    const ALL: [Self; 8] = [
        Self::Caster,
        Self::PartyMember,
        Self::Friend,
        Self::Enemy,
        Self::FriendlyNpc,
        Self::EnemyNpc,
        Self::DeadFriend,
        Self::Owner,
    ];

    fn npc(self, source: Source) -> bool {
        matches!(self, Self::FriendlyNpc | Self::EnemyNpc)
            || (self == Self::Caster && source != Source::Player)
    }

    fn friend(self) -> bool {
        matches!(
            self,
            Self::PartyMember | Self::Friend | Self::FriendlyNpc | Self::DeadFriend | Self::Owner
        )
    }

    fn matches(self, source: Source, affects: Affects) -> bool {
        use Affects::*;
        match affects {
            SelfOnly | Clan => self == Self::Caster,
            Friends => self == Self::Caster || self.friend(),
            FriendsOther => self.friend(),
            Party => matches!(self, Self::Caster | Self::PartyMember),
            Npcs => self.npc(source),
            Enemies => matches!(self, Self::Enemy | Self::EnemyNpc),
            Everyone => true,
            DeadFriends => self == Self::DeadFriend,
            Owner => self == Self::Owner,
        }
    }

    fn possible(self, source: Source) -> bool {
        match self {
            Self::Owner => source == Source::Familiar,
            Self::PartyMember => source == Source::Player,
            _ => true,
        }
    }
}

/// Structural counterpart of SKS-032 and SKS-050. Test whether a cast can have
/// a target and whether any compatible recipient can receive this effect.
fn can_land(skill: &Skill<'_>, effect: &SkillEffect<'_>, source: Source, npc_effect: bool) -> bool {
    let affects = effect.affects.unwrap_or(skill.affects);
    let targets = || Target::ALL.into_iter().filter(|target| target.possible(source));
    let aimed = |target: Target| {
        if skill.affects == Affects::Owner && source == Source::Familiar && skill.aim != Aim::PartyPick {
            return target == Target::Owner;
        }
        let selected = match skill.aim {
            Aim::SelfOnly => target == Target::Caster,
            Aim::Target | Aim::TargetOrSelf => true,
            Aim::FriendOrSelf => target == Target::Caster || target.friend(),
            Aim::PartyPick => target == Target::PartyMember,
            Aim::OwnStatus => return target == Target::Caster,
            Aim::Ground | Aim::AroundSelf => return false,
        };
        selected
            && (target != Target::DeadFriend || skill.affects == Affects::DeadFriends)
            && target.matches(source, skill.affects)
    };
    let without_target = matches!(skill.aim, Aim::Ground | Aim::AroundSelf);
    if !without_target && !targets().any(aimed) {
        return false;
    }
    targets().any(|target| {
        let selected = if effect.radius > 0.0 {
            true
        } else if source == Source::Familiar && affects == Affects::Owner {
            target == Target::Owner
        } else if source == Source::Familiar && affects == Affects::SelfOnly {
            target == Target::Caster
        } else {
            aimed(target)
        };
        selected
            && target.matches(source, affects)
            && ((target == Target::DeadFriend) == (affects == Affects::DeadFriends))
            && (npc_effect || !target.npc(source) || (target == Target::Caster && source == Source::Familiar))
    })
}
