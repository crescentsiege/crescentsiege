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

/// NQS-022, FXR-098 (Q-1714, Q-1718): the `event` of every `effect` action is a name `known` accepts, an event
/// the profile binds of its own in `effects.events`; engine events are not started by an event action. Any other
/// name is a problem naming the file, the event and the name. Actions that rules return are not seen here.
pub fn check_effect_events(
    sets: &EventAssets,
    known: impl Fn(&str) -> bool,
    diagnostics: &mut ContentDiagnostics,
) {
    for (file, set) in sets {
        for event in &set.events {
            let names = event
                .actions
                .iter()
                .filter(|action| action.get("op").and_then(toml::Value::as_str) == Some("effect"))
                .filter_map(|action| action.get("event").and_then(toml::Value::as_str));
            for name in names.filter(|name| !known(name)) {
                diagnostics.problems.push(ContentProblem::asset(
                    file.to_string(),
                    format!(
                        "event {}: effect event {name:?} is not an event the profile binds of its own in \
                         effects.events",
                        event.id
                    ),
                ));
            }
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    const SCHEDULES: &str = r#"column = [
        { name = "id", type = "u32", key = true },
        { name = "action", type = "enum", values = ["notice", "event"] },
        { name = "event", type = "u32", nullable = true },
    ]"#;

    fn sets(global: Option<&str>) -> EventAssets {
        let mut sets = EventAssets::new();
        sets.insert(
            "events/dock.csevt".parse().unwrap(),
            EventSet::from_slice(b"format=1\n[[event]]\nid=99\n").unwrap(),
        );
        if let Some(text) = global {
            sets.insert(
                GLOBAL_ID.parse().unwrap(),
                EventSet::from_slice(text.as_bytes()).unwrap(),
            );
        }
        sets
    }

    fn schedules(sets: &EventAssets, rows: &str, external_assets: bool) -> Vec<String> {
        let table = crate::test_table(SCHEDULES, rows);
        let mut diagnostics = ContentDiagnostics::default();
        check_schedules(sets, &table, external_assets, &mut diagnostics);
        assert!(diagnostics.warnings.is_empty());
        diagnostics.problems.iter().map(ToString::to_string).collect()
    }

    const ROWS: &str = "[[row]]\nid=1\naction='event'\nevent=10\n\
                        [[row]]\nid=2\naction='event'\nevent=99\n\
                        [[row]]\nid=3\naction='notice'\nevent=99\n\
                        [[row]]\nid=4\naction='event'\n";

    /// NQS-113: a schedule's `event` names an event of the global set, which must run in world
    /// context; only `event` schedules name one, and the local sets do not count.
    #[test]
    fn nqs_113_scheduled_events_must_be_global_world_events() {
        let global = sets(Some("format=1\n[[event]]\nid=10\n"));
        assert_eq!(
            schedules(&global, ROWS, false),
            ["tables/schedules.cstbl: row key 2, column event: missing global event 99"]
        );
        assert_eq!(
            schedules(&global, ROWS, true),
            ["tables/schedules.cstbl: row key 2, column event: missing global event 99"]
        );
    }

    /// NQS-113 with SVD-004's milestone rule: without the global set a package that may take it
    /// from another asset defers the check; otherwise each event schedule is a problem.
    #[test]
    fn nqs_113_scheduled_events_without_a_global_set_fail_unless_it_may_be_external() {
        let local_only = sets(None);
        assert!(schedules(&local_only, ROWS, true).is_empty());
        assert_eq!(
            schedules(&local_only, ROWS, false),
            [
                format!(
                    "tables/schedules.cstbl: row key 1, column event: missing global event set {GLOBAL_ID}"
                ),
                format!(
                    "tables/schedules.cstbl: row key 2, column event: missing global event set {GLOBAL_ID}"
                ),
            ]
        );
    }

    /// The rules an event calls: conditions (including a menu choice's `when`) are condition rules,
    /// actions are action rules; each undefined rule is warned once per event, naming file and event.
    #[test]
    fn nqs_027_events_name_their_rules_and_undefined_rules_warn_once_per_event() {
        let set = EventSet::from_slice(
            b"format=1
[[event]]
id=20
when=[{op='rule',name='dock_open',args=[1]}]
do=[{op='rule',name='dock_pay'},{op='rule',name='dock_pay'},{op='menu',text='dock.menu',choices=[{label='dock.go',event=21,when=[{op='rule',name='dock_can_go',args=[]}]}]}]
[[event]]
id=21
do=[{op='rule',name='dock_pay'},{op='rule',name='dock_known'}]
",
        )
        .unwrap();
        let mut seen = Vec::new();
        for event in &set.events {
            event_rules(event, &mut |name, kind| {
                seen.push((event.id, name.to_owned(), kind))
            });
        }
        let rule = |id, name: &str, kind| (id, name.to_owned(), kind);
        assert_eq!(
            seen,
            [
                rule(20, "dock_open", RuleKind::Condition),
                rule(20, "dock_pay", RuleKind::Actions),
                rule(20, "dock_pay", RuleKind::Actions),
                rule(20, "dock_can_go", RuleKind::Condition),
                rule(21, "dock_pay", RuleKind::Actions),
                rule(21, "dock_known", RuleKind::Actions),
            ]
        );

        let sets = EventAssets::from([("events/dock.csevt".parse().unwrap(), set)]);
        let exports = BTreeSet::from(["dock_known".to_owned()]);
        let mut warnings = Vec::new();
        warn_missing_rules(&sets, &exports, &mut warnings);
        let warnings: Vec<_> = warnings.iter().map(ToString::to_string).collect();
        assert_eq!(
            warnings,
            [
                "events/dock.csevt: event 20: undefined rule dock_open",
                "events/dock.csevt: event 20: undefined rule dock_pay",
                "events/dock.csevt: event 20: undefined rule dock_can_go",
                "events/dock.csevt: event 21: undefined rule dock_pay",
            ]
        );
    }

    /// FXR-098 (Q-1714, Q-1718): an `effect` action names an event the profile binds of its own; any
    /// other name, an engine event's included, is a load problem naming the file, the event and the name.
    #[test]
    fn fxr_098_effect_actions_name_a_profile_event() {
        let set = EventSet::from_slice(
            b"format=1
[[event]]
id=30
do=[{op='effect',event='level_up'},{op='effect',event='procession',on='self'},{op='say',text='dock.hi'}]
[[event]]
id=31
do=[{op='effect',event='procesison',on='npc'},{op='action',action=3}]
",
        )
        .unwrap();
        let sets = EventAssets::from([("events/dock.csevt".parse().unwrap(), set)]);
        let check = |known: &[&str]| {
            let mut diagnostics = ContentDiagnostics::default();
            check_effect_events(&sets, |name| known.contains(&name), &mut diagnostics);
            assert!(diagnostics.warnings.is_empty());
            diagnostics
                .problems
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        };
        let unknown = |name: &str, id| {
            format!(
                "events/dock.csevt: event {id}: effect event \"{name}\" is not an event the profile binds of its \
                 own in effects.events"
            )
        };
        // The server's `known` holds only the profile's own events, so an engine event's name fails.
        assert_eq!(
            check(&["procession"]),
            [unknown("level_up", 30), unknown("procesison", 31)]
        );
        assert_eq!(check(&["procession", "procesison"]), [unknown("level_up", 30)]);
        assert!(check(&["level_up", "procession", "procesison"]).is_empty());
    }

    const ITEMS: &str = r#"column = [{ name = "id", type = "u32", key = true }]"#;

    /// Runs the set checks on `sets` with item 100 defined, over a zone that uses the dock set and
    /// one that names a set nobody wrote.
    fn references(sets: &EventAssets, scope: Scope) -> Vec<String> {
        let items = crate::test_table(ITEMS, "[[row]]\nid = 100\n");
        let zone = |events: &str| {
            Arc::new(
                ZoneServer::from_slice(
                    format!(
                        "format = 1\nevents = '{events}'\nstart = {{ position = [2.0, 0.0, 2.0], heading = 0.0 }}\n\
                         [[warp]]\nid = 5\ngroup = 8\nto_zone = 10\nto_position = [2.0, 0.0, 2.0]\n"
                    )
                    .as_bytes(),
                )
                .unwrap(),
            )
        };
        let zones = BTreeMap::from([
            ("zones/dock.cszone".parse().unwrap(), zone("events/dock.csevt")),
            ("zones/moor.cszone".parse().unwrap(), zone("events/moor.csevt")),
        ]);
        let table = |name: &str| (name == "items").then_some(&items);
        let assets = ReferenceAssets::load(table, &Arc::default());
        let mut diagnostics = ContentDiagnostics::default();
        check(sets, &zones, table, &assets, [1, 1], scope, &mut diagnostics);
        diagnostics.problems.iter().map(ToString::to_string).collect()
    }

    /// NQS-027 with SVD-004: an event set's items, warps and events must exist where the set is
    /// used (items in the item table, warps in a zone that uses the set), and a zone may not name a
    /// set that does not exist.
    #[test]
    fn nqs_027_event_references_must_resolve_in_the_zones_that_use_the_set() {
        let set = |ops: &str| {
            let mut sets = EventAssets::new();
            sets.insert(
                "events/dock.csevt".parse().unwrap(),
                EventSet::from_slice(format!("format=1\n[[event]]\nid=1\ndo=[{ops}]\n").as_bytes()).unwrap(),
            );
            sets
        };
        let moor = [
            "zones/moor.cszone: events: missing events/moor.csevt",
            "zones/moor.cszone: events.on_login: missing event 1",
            "zones/moor.cszone: events.on_level: missing event 1",
        ];
        let resolved = set("{op='give_item', item=100}, {op='teleport', warp=5}");
        assert_eq!(references(&resolved, Scope::Server), moor);
        for (ops, missing) in [
            ("{op='give_item', item=7}", "Item(7)"),
            ("{op='teleport', warp=6}", "Warp(6)"),
            ("{op='run', event=40}", "Event(40)"),
        ] {
            let mut expected = vec![format!("events/dock.csevt: event 1: missing {missing}")];
            expected.extend(moor.map(str::to_owned));
            assert_eq!(references(&set(ops), Scope::Server), expected, "{ops}");
        }
        // A package that may use outside assets still checks items against the table it has;
        // warps and the sets its zones name may be outside it.
        assert_eq!(
            references(
                &set("{op='give_item', item=7}, {op='teleport', warp=6}"),
                Scope::Package {
                    external_assets: true
                }
            ),
            ["events/dock.csevt: event 1: missing Item(7)"]
        );
    }
}
