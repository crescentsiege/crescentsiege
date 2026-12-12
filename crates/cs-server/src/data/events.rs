//! Server-side event catalogue and contextual validation (NQS-020, NQS-027).

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use cs_formats::{
    events::{Event, EventSet, GLOBAL_ID, Reference},
    table::{RowRef, Table, Value},
    zone_server::ZoneServer,
};
use cs_pack_core::AssetId;
use cs_profile::Profile;
pub(crate) use cs_server_data::events::{EventAssets, RuleNames, warn_missing_rules};
use cs_server_data::events::{ReferenceAssets, RuleKind, Scope, event_rules};

use crate::content::{ContentDiagnostics, ContentProblem};

#[derive(Debug, Default)]
pub(crate) struct Events {
    global: BTreeMap<u32, Arc<Event>>,
    local: BTreeMap<String, BTreeMap<u32, Arc<Event>>>,
    references: ReferenceAssets,
    pub(crate) timeout: std::time::Duration,
    pub(crate) max_popups: usize,
    pub(crate) max_runs: usize,
    pub(crate) max_depth: usize,
    pub(crate) max_steps: usize,
    pub(crate) on_login: u32,
    pub(crate) on_level: u32,
    pub(crate) log_days: u16,
    pub(crate) quest_first: QuestFirst,
    pub(crate) quest_more: bool,
    pub(crate) quest_text: String,
}

impl Events {
    pub(crate) fn get(&self, local: Option<&str>, id: u32) -> Option<Arc<Event>> {
        local
            .and_then(|name| self.local.get(name)?.get(&id))
            .or_else(|| self.global.get(&id))
            .cloned()
    }

    pub(crate) fn validate_generated(
        &self,
        set: &EventSet,
        zone: &ZoneServer,
    ) -> Result<(), cs_formats::events::Error> {
        set.check_references(|reference| match reference {
            Reference::Event(id) => self.get(zone.events.as_deref(), id).is_some(),
            _ => self.references.contains(std::iter::once(zone), reference),
        })
    }

    pub(super) fn load(
        sets: &EventAssets,
        zones: &BTreeMap<AssetId, Arc<ZoneServer>>,
        tables: &BTreeMap<String, Arc<Table>>,
        client_tables: &BTreeMap<String, Table>,
        strings: &Arc<BTreeSet<String>>,
        profile: &Profile,
        diagnostics: &mut ContentDiagnostics,
    ) -> Self {
        let setting = |name, default| profile.int(name).unwrap_or(default);
        let global = sets
            .iter()
            .find(|(id, _)| id.as_str() == GLOBAL_ID)
            .map(|(_, set)| set);
        let index = |set: &EventSet| {
            set.events
                .iter()
                .map(|event| (event.id, Arc::new(event.clone())))
                .collect()
        };
        let result = Self {
            references: ReferenceAssets::load(
                |name| {
                    tables
                        .get(name)
                        .map(Arc::as_ref)
                        .or_else(|| client_tables.get(name))
                },
                strings,
            ),
            global: global.map_or_else(BTreeMap::new, index),
            local: sets
                .iter()
                .filter(|(id, _)| id.as_str() != GLOBAL_ID)
                .map(|(id, set)| (id.to_string(), index(set)))
                .collect(),
            timeout: std::time::Duration::from_secs_f64(profile.float("dialogue.timeout").unwrap_or(600.0)),
            max_popups: usize::try_from(setting("dialogue.max_popups", 8)).unwrap_or(8),
            max_runs: usize::try_from(setting("dialogue.max_runs", 10)).unwrap_or(10),
            max_depth: usize::try_from(setting("events.max_depth", 16)).unwrap_or(16),
            max_steps: usize::try_from(setting("events.max_steps", 1024)).unwrap_or(1024),
            on_login: u32::try_from(setting("events.on_login", 0)).unwrap_or_default(),
            on_level: u32::try_from(setting("events.on_level", 0)).unwrap_or_default(),
            log_days: u16::try_from(setting("events.log_days", 90)).unwrap_or(90),
            quest_first: match profile.str("quests.npc_first") {
                Some("never") => QuestFirst::Never,
                Some("pending") => QuestFirst::Pending,
                _ => QuestFirst::Always,
            },
            quest_more: profile.bool("quests.npc_more").unwrap_or(true),
            quest_text: profile
                .str("quests.npc_text")
                .unwrap_or("quests.npc_default")
                .to_owned(),
        };
        cs_server_data::events::check(
            sets,
            zones,
            |name| tables.get(name).map(Arc::as_ref),
            &result.references,
            [result.on_login, result.on_level],
            Scope::Server,
            diagnostics,
        );
        // NQS-022, FXR-098 (Q-1714, Q-1718): an `effect` action names an event the profile binds of
        // its own in `effects.events`; engine events are refused.
        let effect_events = effect_event_names(profile);
        cs_server_data::events::check_effect_events(sets, |name| effect_events.contains(name), diagnostics);
        // NQS-027 (Q-1532): a schedule's event must exist, checked at load as `cs-pack build` checks it.
        if let Some(schedules) = tables.get("schedules") {
            cs_server_data::events::check_schedules(sets, schedules, false, diagnostics);
        }
        result
    }
}

/// FXR-098 (Q-1714, Q-1718): the names an `effect` action may start: the events the profile binds of its own.
/// Engine events stay the engine's and are not among them.
pub(crate) fn effect_event_names(profile: &Profile) -> BTreeSet<String> {
    cs_profile::engine::effects::profile_events(profile)
        .map(str::to_owned)
        .collect()
}

pub(crate) fn rule_names(sets: &EventAssets, problems: &mut Vec<ContentProblem>) -> RuleNames {
    let mut names = BTreeMap::new();
    for (file, set) in sets {
        for event in &set.events {
            let mut register = |name: &str, kind| {
                if !cs_script::is_valid_rule_name(name)
                    || cs_profile::rules::engine_rule(name).is_some()
                    || crate::zone::helper::RULES.contains(&name)
                    || names
                        .insert(name.to_owned(), kind)
                        .is_some_and(|previous| previous != kind)
                {
                    problems.push(ContentProblem::asset(
                        file.to_string(),
                        format!("event {}: conflicting event rule {name}", event.id),
                    ));
                }
            };
            event_rules(event, &mut register);
        }
    }
    names
}

pub(crate) fn install_rules(signatures: &mut Vec<cs_script::RuleSignature>, names: &RuleNames) {
    use cs_script::{DefaultRule, RuleSignature, Value, ValueType as T};
    fn data(depth: u8) -> T {
        let mut types = vec![T::Bool, T::int(), T::real(), T::String { max_len: 128 }];
        if depth != 0 {
            let element = data(depth - 1);
            types.push(T::list_max(element.clone(), 64));
            types.push(T::Map {
                value: Box::new(element),
                max_items: 32,
            });
        }
        T::OneOf(types)
    }
    for (name, kind) in names {
        if signatures.iter().any(|signature| signature.name == *name) {
            continue;
        }
        let (output, fallback) = match kind {
            RuleKind::Condition => (T::Bool, Value::Bool(false)),
            RuleKind::Actions => (T::list_max(data(6), 64), Value::List(Vec::new())),
        };
        signatures.push(RuleSignature::new(
            name,
            &[
                ("character", T::OpenView(Vec::new())),
                ("npc", T::Optional(Box::new(T::OpenView(Vec::new())))),
                ("args", T::list_max(T::int(), 8)),
                ("answer", T::String { max_len: 64 }),
                ("rng", T::Rng),
            ],
            output,
            DefaultRule::constant(fallback),
        ));
    }
}

pub(crate) fn unsigned_list<'a>(row: &RowRef<'a>, field: &str) -> impl Iterator<Item = u64> + use<'a> {
    let values = match row.get(field) {
        Some(Value::List(values)) => Some(values),
        _ => None,
    };
    values.into_iter().flatten().filter_map(|entry| match entry {
        Value::UInt(value) => Some(value),
        _ => None,
    })
}

pub(crate) fn uint(row: &RowRef<'_>, field: &str) -> Option<u64> {
    match row.get(field) {
        Some(Value::UInt(value)) => Some(value),
        _ => None,
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) enum QuestFirst {
    #[default]
    Always,
    Pending,
    Never,
}

#[cfg(test)]
mod tests {
    use cs_profile::{MANIFEST_ID, MemorySource, engine};

    use super::*;

    /// FXR-098 (Q-1714, Q-1718): the names an `effect` action may start are the events the profile binds of
    /// its own, read through the engine schema; engine events, bound or not, are not among them.
    #[test]
    fn fxr_098_only_the_profiles_own_events_start_from_the_effect_action() {
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='effects_test'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['effects']",
            )
            .with(
                "profile/effects.toml",
                "[events.procession]\nids=[7001]\n[events.parade]\nids=[901, 902]\nchoice='nation'\n\
                 [events.hit]\nids=[5]",
            );
        let profile = Profile::load(
            &source,
            &engine::profile_schema().unwrap(),
            &engine::engine_tables().unwrap(),
        )
        .unwrap();
        assert_eq!(
            effect_event_names(&profile),
            BTreeSet::from(["procession".to_owned(), "parade".to_owned()])
        );
    }
}
