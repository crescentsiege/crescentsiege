//! Event set reference and graph checks (NQS-027 and SVD-004).

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use cs_formats::{
    events::{EventSet, GLOBAL_ID, Reference},
    table::{KeyRef, Table, Value},
    zone_server::ZoneServer,
};
use cs_pack_core::AssetId;

use crate::{ContentDiagnostics, ContentProblem, uint};

mod graph;
mod rules;

pub use rules::{RuleKind, RuleNames, event_rules, warn_missing_rules};

pub type EventAssets = BTreeMap<AssetId, EventSet>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Server,
    Package { external_assets: bool },
}

impl Scope {
    fn external_assets(self) -> bool {
        matches!(
            self,
            Self::Package {
                external_assets: true
            }
        )
    }
}

/// Checks each set and its triggers using the caller's visible content.
pub fn check<'a>(
    sets: &EventAssets,
    zones: &BTreeMap<AssetId, Arc<ZoneServer>>,
    table: impl Fn(&str) -> Option<&'a Table>,
    references: &ReferenceAssets,
    login_and_level: [u32; 2],
    scope: Scope,
    diagnostics: &mut ContentDiagnostics,
) {
    let global = global(sets);
    let global_ids: BTreeSet<_> = global
        .into_iter()
        .flat_map(|set| &set.events)
        .map(|event| event.id)
        .collect();
    let external = scope.external_assets();
    for (file, set) in sets {
        let check_zones: Vec<_> = zones
            .values()
            .map(Arc::as_ref)
            .filter(|zone| file.as_str() == GLOBAL_ID || zone.events.as_deref() == Some(file.as_str()))
            .collect();
        if let Err(error) = set.check_references(|reference| {
            let may_be_external = || {
                external
                    && match reference {
                        Reference::Event(_) => global.is_none(),
                        Reference::Quest(_) => table("quests").is_none(),
                        Reference::Item(_) => table("items").is_none(),
                        Reference::Template(_) => table("npc_templates").is_none(),
                        Reference::Portrait(_) => table("portraits").is_none(),
                        Reference::String(_) | Reference::Bind(_) | Reference::Warp(_) => true,
                    }
            };
            matches!(reference, Reference::Event(id) if global_ids.contains(&id))
                || references.contains(check_zones.iter().copied(), reference)
                || may_be_external()
        }) {
            diagnostics
                .problems
                .push(ContentProblem::asset(file.to_string(), error.to_string()));
        }
    }
    if !external {
        for (file, zone) in zones {
            if let Some(set) = zone.events.as_deref()
                && !sets.keys().any(|id| id.as_str() == set)
            {
                diagnostics.problems.push(ContentProblem::asset(
                    file.to_string(),
                    format!("events: missing {set}"),
                ));
            }
        }
    }
    graph::diagnose(sets, zones, table, login_and_level, scope, diagnostics);
}

fn global(sets: &EventAssets) -> Option<&EventSet> {
    sets.iter()
        .find(|(id, _)| id.as_str() == GLOBAL_ID)
        .map(|(_, set)| set)
}

/// Uses the same world-context traversal as compiled profile validation (NQS-113).
pub fn check_schedules(
    sets: &EventAssets,
    schedules: &Table,
    external_assets: bool,
    diagnostics: &mut ContentDiagnostics,
) {
    let global = global(sets);
    for row in schedules.rows() {
        if !matches!(row.get("action"), Some(Value::Enum { name: "event", .. })) {
            continue;
        }
        let Some(id) = uint(&row, "event").and_then(|id| u32::try_from(id).ok()) else {
            continue;
        };
        let error = match global {
            Some(set) => set.check_world_event(id).err().map(|error| error.to_string()),
            None if external_assets => None,
            None => Some(format!("missing global event set {GLOBAL_ID}")),
        };
        if let Some(error) = error {
            diagnostics.problems.push(ContentProblem::asset(
                "tables/schedules.cstbl",
                format!("row key {}, column event: {error}", row.key()),
            ));
        }
    }
}

#[derive(Debug, Default)]
pub struct ReferenceAssets {
    quests: BTreeSet<u32>,
    items: BTreeSet<u32>,
    templates: BTreeSet<u32>,
    portraits: BTreeSet<u32>,
    strings: Arc<BTreeSet<String>>,
}

impl ReferenceAssets {
    pub fn load<'a>(table: impl Fn(&str) -> Option<&'a Table>, strings: &Arc<BTreeSet<String>>) -> Self {
        let keys = |name| {
            table(name)
                .into_iter()
                .flat_map(Table::rows)
                .filter_map(|row| match row.key() {
                    KeyRef::U32(id) => Some(id),
                    _ => None,
                })
                .collect()
        };
        Self {
            quests: keys("quests"),
            items: keys("items"),
            templates: keys("npc_templates"),
            portraits: keys("portraits"),
            strings: Arc::clone(strings),
        }
    }

    pub fn contains<'a>(
        &self,
        mut zones: impl Iterator<Item = &'a ZoneServer>,
        reference: Reference<'_>,
    ) -> bool {
        match reference {
            Reference::Event(_) => false, // Event lookup depends on the current local and global sets.
            Reference::Quest(id) => self.quests.contains(&id),
            Reference::Item(id) => self.items.contains(&id),
            Reference::Template(id) => self.templates.contains(&id),
            Reference::Portrait(id) => self.portraits.contains(&id),
            Reference::String(id) => self.strings.contains(id),
            Reference::Bind(id) => zones.any(|zone| zone.binds.iter().any(|bind| u32::from(bind.id) == id)),
            Reference::Warp(id) => zones.any(|zone| zone.warps.iter().any(|warp| warp.id == id)),
        }
    }
}
