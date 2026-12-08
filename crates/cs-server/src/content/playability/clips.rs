use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use cs_formats::{
    character::{ClipTable, clips, descriptor},
    table::{RowRef, Table, Value},
    zone_server::SpawnMove,
};
use cs_pack_core::{AssetKind, Resolver};
use cs_profile::{
    compiled_table_id,
    engine::{
        companion_tables::COMPANION_KINDS,
        entities::{self, BindingKind},
        looks::LOOKS,
    },
};
use cs_world::{
    entities::{
        anim::{Bindings, Model},
        looks::weapon_kind,
    },
    items::{ItemCatalog, SlotRole},
};

use super::{hosted_spawns, read_client_asset};
use crate::{
    content::{ContentBundle, ContentProblem},
    data::{
        NpcKind,
        skills::{Caster, EffectKind, FamiliarAction},
    },
    world::Stats,
};

const IDLE_WALK: &[(&str, &str)] = &[("idle", "idle"), ("walk", "walk")];
const COMBAT: &[(&str, &str)] = &[
    ("run", "run"),
    ("attack", "attack"),
    ("struck", "hit"),
    ("death", "die"),
];
// ENT-053 has separate actions for entering the pose and holding it.
const SIT: &[(&str, &str)] = &[("sit", "sit_down"), ("sit", "sitting")];

pub(super) fn check(bundle: &ContentBundle, problems: &mut Vec<ContentProblem>) {
    let creation = &bundle.profile.front_data().creation;
    let looks_id = compiled_table_id(LOOKS);
    let player_looks: BTreeSet<_> = creation
        .table("races")
        .into_iter()
        .chain(creation.table("race_looks"))
        .flat_map(Table::rows)
        .filter_map(|row| uint(row, "looks"))
        .collect();
    let looks = if looks_id
        .parse()
        .ok()
        .is_some_and(|id| bundle.resolver.get(&id).is_some())
    {
        match read_client_asset(&bundle.resolver, &looks_id, AssetKind::Table).and_then(|bytes| {
            bundle
                .profile
                .tables()
                .open(LOOKS, &bytes)
                .map_err(|error| error.to_string())
        }) {
            Ok(table) => Some(table),
            Err(error) => {
                problems.push(ContentProblem::asset(
                    &looks_id,
                    format!("TST-041 clips: {error}"),
                ));
                None
            }
        }
    } else {
        None
    };
    // The implicit default race uses look 0 when the profile supplies that looks row.
    let default_look =
        creation.table("races").is_none() && looks.as_ref().is_some_and(|table| table.get(0u32).is_some());
    let kinds = entities::weapon_kinds(&bundle.profile);
    // SKC-051 uses the stance kinds when the profile supplies no skill weapon kinds.
    let skill_kinds = entities::skill_weapon_kinds(&bundle.profile);
    let cast_kinds = if skill_kinds.is_empty() {
        &kinds
    } else {
        &skill_kinds
    };
    let catalog = &bundle.inventory.catalog;
    let mut check = Check {
        resolver: &bundle.resolver,
        looks: looks.as_ref(),
        bindings: Bindings::new(Some(&bundle.profile), 0),
        player_casts: player_casts(bundle),
        cast_weapons: std::iter::once("none")
            .chain(cast_kinds.iter().map(|kind| kind.name.as_str()))
            .map(Arc::from)
            .collect(),
        models: BTreeMap::new(),
        failures: BTreeMap::new(),
    };
    for id in player_looks.into_iter().chain(default_look.then_some(0)) {
        check.entity(
            BindingKind::Player,
            id,
            Some(id),
            weapon_kind(&kinds, None, None),
            true,
        );
    }
    if let Some(templates) = bundle.server_data.templates() {
        let mut template_use = BTreeMap::<_, Use>::new();
        for (_, row) in hosted_spawns(bundle) {
            let usage = template_use.entry(row.npc.template.id).or_default();
            usage.moves |= row.spawn.movement != SpawnMove::Stand;
            // ENT-120: the spawn's link, else the template's (as the zone resolves it).
            usage.unlinked |= row.zone_object().is_none();
        }
        for id in summonable_templates(bundle) {
            let usage = template_use.entry(id).or_default();
            // Companions can follow their owner independently of a zone spawn's movement mode.
            usage.moves = true;
            // A companion carries no spawn override, so only the template's own link covers it.
            usage.summoned = true;
        }
        for row in templates.iter() {
            let Some(&usage) = template_use.get(&row.id) else {
                continue;
            };
            // TST-041 (Q-1631, spec#253): a null or missing look draws nothing and is picked only
            // through its linked object (ENT-020, ENT-120), so a template whose every spawn and
            // summon is linked needs no clips. One unlinked spawn or summon still needs them.
            if check.no_look(row.look) && !usage.unlinked && !(usage.summoned && row.zone_object.is_none()) {
                continue;
            }
            let can_move = usage.moves;
            let kind = match row.kind {
                NpcKind::Npc => BindingKind::Npc,
                NpcKind::Monster => BindingKind::Monster,
            };
            let right = hand_kind(catalog, SlotRole::RightHand, row.weapon_right);
            let left = hand_kind(catalog, SlotRole::LeftHand, row.weapon_left);
            check.entity(
                kind,
                row.id,
                row.look,
                weapon_kind(&kinds, right, left),
                can_move && row.walk_speed > 0.0,
            );
        }
    }
    check.report(problems);
}

fn player_casts(bundle: &ContentBundle) -> BTreeMap<&str, Vec<u32>> {
    let mut actions = BTreeMap::<_, Vec<_>>::new();
    let Some(skills) = &bundle.server_data.skills.skills else {
        return actions;
    };
    let classes: BTreeSet<_> = bundle
        .profile
        .front_data()
        .creation
        .class_ids()
        .into_iter()
        .filter_map(|id| u16::try_from(id).ok())
        .collect();
    let max_level = Stats::load(bundle).map(|stats| stats.max_level()).ok();
    // The structural part of SKS-020: a profile class may hold the skill, and its requirement is
    // reachable (page 0 by the level cap; another page by a row open to a profile class and its max).
    for skill in skills.iter() {
        if let Some(action) = skill.cast_action
            && skill.caster == Caster::SelfOnly
            && ((skill.classes.is_empty() && !classes.is_empty())
                || skill.classes.iter().any(|class| classes.contains(&class)))
            && reachable(bundle, &classes, skill.page, skill.required, max_level)
        {
            actions.entry(action).or_default().push(skill.id);
        }
    }
    actions
}

fn reachable(
    bundle: &ContentBundle,
    classes: &BTreeSet<u16>,
    page: u8,
    required: u16,
    max_level: Option<u16>,
) -> bool {
    if page == 0 {
        // Without a level table the cap is unknown; keep the skill rather than hide a missing clip.
        return max_level.is_none_or(|max| required <= max);
    }
    bundle.server_data.skills.page(page).is_some_and(|row| {
        row.classes.iter().any(|class| classes.contains(&class)) && (row.max == 0 || required <= row.max)
    })
}

fn summonable_templates(bundle: &ContentBundle) -> impl Iterator<Item = u32> + '_ {
    let skills = &bundle.server_data.skills;
    let mut guard_kinds = BTreeSet::new();
    let mut can_summon_familiar = bundle.profile.bool("familiars.summon_at_login").unwrap_or(false);
    if let (Some(catalog), Some(effects)) = (&skills.skills, &skills.effects) {
        for effect in effects
            .iter()
            .filter(|effect| catalog.get(effect.skill).is_some())
        {
            match effect.kind {
                EffectKind::Summon => guard_kinds.extend(effect.companion.map(u32::from)),
                EffectKind::Familiar if effect.familiar_action == Some(FamiliarAction::Summon) => {
                    can_summon_familiar = true;
                }
                _ => {}
            }
        }
    }
    bundle
        .tables
        .get(COMPANION_KINDS)
        .into_iter()
        .flat_map(|table| table.rows())
        .filter_map(move |row| {
            let summonable = match row.get("role")? {
                Value::Enum { name: "guard", .. } => guard_kinds.contains(&uint(row, "id")?),
                Value::Enum { name: "familiar", .. } => can_summon_familiar,
                _ => false,
            };
            let template = uint(row, "template")?;
            summonable.then_some(template)
        })
}

fn uint(row: RowRef<'_>, field: &str) -> Option<u32> {
    match row.get(field)? {
        Value::UInt(value) => u32::try_from(value).ok(),
        _ => None,
    }
}

fn hand_kind(catalog: &ItemCatalog, role: SlotRole, number: Option<u32>) -> Option<u16> {
    catalog.slots().iter().find(|slot| slot.role == role)?;
    u16::try_from(catalog.resolve(number?)?.get("kind")?.as_u32()?).ok()
}

fn read_clips(resolver: &Resolver, asset: &str) -> Result<Arc<ClipTable>, String> {
    let bytes = read_client_asset(resolver, asset, AssetKind::Character)?;
    let descriptor = descriptor::parse(&bytes).map_err(|error| format!("{asset}: {error}"))?;
    let bytes = read_client_asset(resolver, &descriptor.clips, AssetKind::Animation)?;
    clips::parse(&bytes)
        .map(Arc::new)
        .map_err(|error| format!("{}: {error}", descriptor.clips))
}

/// How a template is used by zone spawns and summons.
#[derive(Clone, Copy, Default)]
struct Use {
    /// Some spawn moves, or a companion can follow its owner.
    moves: bool,
    /// Some spawn has no zone-object link (ENT-120), neither its own nor its template's.
    unlinked: bool,
    /// A rule can summon it as a companion.
    summoned: bool,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Failure<'a> {
    model: Option<&'a str>,
    category: &'static str,
    actions: Vec<&'static str>,
    casts: Vec<&'a str>,
    reason: Option<String>,
}

struct Check<'a> {
    resolver: &'a Resolver,
    looks: Option<&'a Table>,
    bindings: Bindings,
    player_casts: BTreeMap<&'a str, Vec<u32>>,
    cast_weapons: Vec<Arc<str>>,
    models: BTreeMap<&'a str, Result<Arc<ClipTable>, String>>,
    failures: BTreeMap<Failure<'a>, BTreeSet<u32>>,
}

impl<'a> Check<'a> {
    /// ENT-020: a null look, or one naming no row of a looks table that was read.
    fn no_look(&self, look: Option<u32>) -> bool {
        look.is_none_or(|look| self.looks.is_some_and(|table| table.get(look).is_none()))
    }

    fn entity(&mut self, kind: BindingKind, id: u32, look: Option<u32>, weapon: &str, moves: bool) {
        let (category, extra, player) = match kind {
            BindingKind::Player => ("player looks", COMBAT, SIT),
            BindingKind::Npc => ("NPC template", &[][..], &[][..]),
            BindingKind::Monster => ("monster template", COMBAT, &[][..]),
            BindingKind::Placeholder => return,
        };
        let actions = IDLE_WALK.iter().chain(extra).chain(player);
        let asset = look
            .and_then(|look| self.looks?.get(look))
            .and_then(|row| match row.get("character") {
                Some(Value::Asset(id) | Value::Str(id)) => Some(id),
                _ => None,
            });
        let no_look = kind != BindingKind::Player && self.no_look(look);
        let model = asset.map_or_else(
            || {
                Err(if no_look {
                    // The caller skipped the linked-only ones (Q-1631).
                    "null or missing look with an unlinked spawn or summon: ENT-020 draws it only through a linked object"
                } else {
                    "no character model in looks table"
                }
                .to_owned())
            },
            |asset| {
                let clips = self
                    .models
                    .entry(asset)
                    .or_insert_with(|| read_clips(self.resolver, asset))
                    .clone()?;
                Ok(Model {
                    asset: Arc::from(asset),
                    clips,
                    look,
                    weapon: Arc::from(weapon),
                    upper: false,
                    placeholder: false,
                    turns: true,
                    scale: 1.0,
                    remove_on_death: false,
                })
            },
        );
        if kind != BindingKind::Player && model.as_ref().is_ok_and(|model| model.clips.clips().is_empty()) {
            return;
        }
        let mut missing: Vec<_> = actions
            .filter(|(action, _)| moves || !matches!(*action, "walk" | "run"))
            .filter(|(_, binding)| {
                !model
                    .as_ref()
                    .is_ok_and(|model| self.bindings.has_action_clip(model, kind, binding))
            })
            .map(|&(action, _)| action)
            .collect();
        missing.dedup();
        let casts = if kind == BindingKind::Player {
            self.missing_casts(model.as_ref().ok())
        } else {
            Vec::new()
        };
        if !missing.is_empty() || !casts.is_empty() {
            let group = Failure {
                model: asset,
                category,
                actions: missing,
                casts,
                reason: model.err(),
            };
            self.failures.entry(group).or_default().insert(id);
        }
    }

    fn missing_casts(&mut self, model: Option<&Model>) -> Vec<&'a str> {
        let Some(model) = model else {
            return self.player_casts.keys().copied().collect();
        };
        let mut model = model.clone();
        self.player_casts
            .keys()
            .filter_map(|&action| {
                let resolves = self.cast_weapons.iter().any(|weapon| {
                    model.weapon = Arc::clone(weapon);
                    self.bindings.has_action_clip(&model, BindingKind::Player, action)
                });
                (!resolves).then_some(action)
            })
            .collect()
    }

    fn report(self, problems: &mut Vec<ContentProblem>) {
        for (failure, ids) in self.failures {
            let count = ids.len();
            let ids = ids.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
            let mut message = format!("TST-041 clips: {} IDs {ids} ({count})", failure.category);
            if !failure.actions.is_empty() {
                message.push_str(&format!(" missing action(s) {}", failure.actions.join(", ")));
            }
            if !failure.casts.is_empty() {
                if !failure.actions.is_empty() {
                    message.push(',');
                }
                let casts = failure
                    .casts
                    .iter()
                    .filter_map(|action| {
                        let skills = self.player_casts.get(action)?;
                        let ids = skills.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
                        Some(format!("{action:?} for skill IDs [{ids}]"))
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                message.push_str(&format!(" unresolved cast action(s) {casts}"));
            }
            if let Some(reason) = failure.reason {
                message.push_str(&format!(" ({reason})"));
            }
            problems.push(ContentProblem::asset(
                failure
                    .model
                    .map_or_else(|| compiled_table_id(LOOKS), str::to_owned),
                message,
            ));
        }
    }
}
