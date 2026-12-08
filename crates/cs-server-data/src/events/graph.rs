use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use cs_formats::{
    events::{Event, GLOBAL_ID},
    table::{KeyRef, RowRef, Table, Value},
    zone_server::ZoneServer,
};
use cs_pack_core::AssetId;
use toml::Value as Toml;

use super::{EventAssets, Scope};
use crate::{ContentDiagnostics, ContentProblem, uint};

type Key<'a> = (&'a str, u32);

pub(super) fn diagnose<'a>(
    sets: &EventAssets,
    zones: &BTreeMap<AssetId, Arc<ZoneServer>>,
    table: impl Fn(&str) -> Option<&'a Table>,
    [on_login, on_level]: [u32; 2],
    scope: Scope,
    diagnostics: &mut ContentDiagnostics,
) {
    let catalogue: BTreeMap<_, _> = sets
        .iter()
        .flat_map(|(file, set)| set.events.iter().map(|event| ((file.as_str(), event.id), event)))
        .collect();
    let resolve = |file, id| {
        catalogue
            .get_key_value(&(file, id))
            .or_else(|| catalogue.get_key_value(&(GLOBAL_ID, id)))
            .map(|(key, _)| *key)
    };
    // Every set holding each id: a table names some events outside any zone (NQS-027, Q-1532).
    let mut by_id = BTreeMap::<u32, Vec<Key<'_>>>::new();
    for &key in catalogue.keys() {
        by_id.entry(key.1).or_default().push(key);
    }
    let mut roots = Vec::new();
    let mut checked_menus = BTreeSet::new();
    let mut deferred_talk = false;
    let mut spawned = BTreeSet::new();
    let files: BTreeSet<_> = sets.keys().map(AssetId::as_str).collect();
    let may_resolve_externally = |file: &str| {
        scope.external_assets() && [file, GLOBAL_ID].into_iter().any(|name| !files.contains(name))
    };
    for (zone_file, zone) in zones {
        let file = zone.events.as_deref().unwrap_or(GLOBAL_ID);
        let mut root = |asset: &str, source: &str, id| {
            if let Some(key) = resolve(file, id) {
                roots.push(key);
            } else if !may_resolve_externally(file) {
                diagnostics.problems.push(ContentProblem::asset(
                    asset,
                    format!("{source}: missing event {id}"),
                ));
            }
        };
        for (key, id) in [("events.on_login", on_login), ("events.on_level", on_level)] {
            if id != 0 {
                root(zone_file.as_str(), key, id);
            }
        }
        for (row, event) in zone.area_events.iter().enumerate() {
            root(zone_file.as_str(), &format!("area_event[{row}]"), event.event);
        }
        for object in &zone.objects {
            if let Some(id) = object.event {
                root(zone_file.as_str(), &format!("object {}", object.event_id), id);
            }
        }
        let mut menus = Vec::new();
        for spawn in &zone.spawns {
            let Some(row) = table("npc_combat").and_then(|table| table.get(spawn.template)) else {
                continue;
            };
            if let Some(id) = talk_event(&row) {
                if scope != Scope::Server {
                    spawned.insert(spawn.template);
                }
                if scope != Scope::Server && sets.is_empty() {
                    deferred_talk = true;
                } else if scope == Scope::Server {
                    root(
                        zone_file.as_str(),
                        &format!("tables/npc_combat.cstbl row {} talk_arg", spawn.template),
                        id,
                    );
                } else {
                    root(
                        "tables/npc_combat.cstbl",
                        &format!("row key {}, column talk_arg in {zone_file}", spawn.template),
                        id,
                    );
                }
            }
            if let Some(menu) = uint(&row, "menu").and_then(|id| u32::try_from(id).ok()) {
                menus.push(menu);
            }
        }
        let mut visited = BTreeSet::new();
        while let Some(menu) = menus.pop() {
            if !visited.insert(menu) {
                continue;
            }
            checked_menus.insert(menu);
            let Some(row) = table("npc_menus").and_then(|table| table.get(menu)) else {
                continue;
            };
            for (_, action, id) in menu_choices(&row) {
                match action {
                    "event" => root(
                        zone_file.as_str(),
                        &format!("tables/npc_menus.cstbl row {menu}"),
                        id,
                    ),
                    "menu" => menus.push(id),
                    _ => {}
                }
            }
        }
    }
    // NQS-027 (Q-1532): an event named where no zone is known (a menu no spawned NPC opens, a quest hook) must be
    // in an event set. A run looks it up in the character's zone set, then the global set (NQS-020).
    let mut anywhere = |asset: &str, at: String, id: u32| match by_id.get(&id) {
        Some(keys) => roots.extend(keys),
        None if !scope.external_assets() => diagnostics
            .problems
            .push(ContentProblem::asset(asset, format!("{at}: missing event {id}"))),
        None => {}
    };
    for row in table("npc_menus").into_iter().flat_map(Table::rows) {
        if let KeyRef::U32(menu) = row.key()
            && !checked_menus.contains(&menu)
        {
            for (index, action, id) in menu_choices(&row) {
                if action == "event" {
                    anywhere(
                        "tables/npc_menus.cstbl",
                        format!("row key {menu}, column choices[{index}].arg"),
                        id,
                    );
                }
            }
        }
    }
    for row in table("quest_scripts").into_iter().flat_map(Table::rows) {
        for field in ["offer_event", "start_event", "complete_event", "abandon_event"] {
            if let Some(id) = uint(&row, field)
                .and_then(|id| u32::try_from(id).ok())
                .filter(|&id| id != 0)
            {
                anywhere(
                    "tables/quest_scripts.cstbl",
                    format!("row key {}, column {field}", row.key()),
                    id,
                );
            }
        }
    }
    if scope != Scope::Server && !scope.external_assets() {
        for row in table("npc_combat").into_iter().flat_map(Table::rows) {
            if let (KeyRef::U32(template), Some(id)) = (row.key(), talk_event(&row))
                && !spawned.contains(&template)
            {
                if sets.is_empty() {
                    deferred_talk = true;
                } else if resolve(GLOBAL_ID, id).is_none() {
                    diagnostics.problems.push(ContentProblem::asset(
                        "tables/npc_combat.cstbl",
                        format!("row key {template}, column talk_arg: missing global event {id} for an unspawned template"),
                    ));
                }
            }
        }
    }
    if deferred_talk {
        diagnostics.warnings.push(ContentProblem::asset(
            "tables/npc_combat.cstbl",
            "column talk_arg: reference check deferred, event sets unavailable (SVD-004)",
        ));
    }
    for row in table("schedules").into_iter().flat_map(|table| table.rows()) {
        if let Some(id) = uint(&row, "event").and_then(|id| u32::try_from(id).ok())
            && let Some(key) = resolve(GLOBAL_ID, id)
        {
            roots.push(key);
        }
    }
    let mut reached = BTreeSet::new();
    while let Some(key @ (file, _)) = roots.pop() {
        if reached.insert(key)
            && let Some(event) = catalogue.get(&key)
        {
            roots.extend(links(event, true).into_iter().filter_map(|id| resolve(file, id)));
        }
    }
    for &(file, id) in catalogue.keys().filter(|key| !reached.contains(key)) {
        diagnostics.warnings.push(ContentProblem::asset(
            file,
            format!("event {id}: unreachable from a declared trigger"),
        ));
    }

    let mut visited = BTreeSet::new();
    let mut active = BTreeSet::new();
    let mut stack = Vec::<(Key<'_>, bool)>::new();
    for &root in catalogue.keys() {
        stack.push((root, false));
        while let Some((key @ (file, id), leaving)) = stack.pop() {
            if leaving {
                active.remove(&key);
            } else if active.contains(&key) {
                diagnostics.warnings.push(ContentProblem::asset(
                    file,
                    format!("event {id}: cycle in event calls"),
                ));
            } else if visited.insert(key)
                && let Some(event) = catalogue.get(&key)
            {
                active.insert(key);
                stack.push((key, true));
                stack.extend(
                    links(event, false)
                        .into_iter()
                        .filter_map(|id| resolve(file, id))
                        .map(|key| (key, false)),
                );
            }
        }
    }
}

/// Each choice of an `npc_menus` row with an argument: its index, action and argument.
fn menu_choices<'r>(row: &'r RowRef<'_>) -> Vec<(usize, &'r str, u32)> {
    let Some(Value::List(choices)) = row.get("choices") else {
        return Vec::new();
    };
    let mut result = Vec::new();
    for (index, choice) in choices.iter().enumerate() {
        let Some(fields) = choice.record_fields() else {
            continue;
        };
        let mut action = "";
        let mut arg = None;
        for (field, value) in fields {
            match (field, value) {
                ("action", Value::Enum { name, .. }) => action = name,
                ("arg", Value::UInt(value)) => arg = u32::try_from(*value).ok(),
                _ => {}
            }
        }
        if let Some(arg) = arg {
            result.push((index, action, arg));
        }
    }
    result
}

fn talk_event(row: &RowRef<'_>) -> Option<u32> {
    let id = u32::try_from(uint(row, "talk_arg")?).ok()?;
    match row.get("talk") {
        Some(Value::Enum { name: "event", .. }) => Some(id),
        Some(Value::Enum { name: "quests", .. }) if id != 0 => Some(id),
        _ => None,
    }
}

fn links(event: &Event, include_answers: bool) -> Vec<u32> {
    fn number(value: &Toml) -> Option<u32> {
        u32::try_from(value.as_integer()?).ok()
    }
    let mut links: Vec<_> = event.otherwise.into_iter().collect();
    for op in &event.actions {
        links.extend(op.get("on_fail").and_then(number));
        match op.get("op").and_then(Toml::as_str) {
            Some("run") => links.extend(op.get("event").and_then(number)),
            Some("prompt") if include_answers => links.extend(op.get("event").and_then(number)),
            Some("menu") if include_answers => {
                links.extend(
                    op.get("choices")
                        .and_then(Toml::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|choice| choice.get("event").and_then(number)),
                );
            }
            _ => {}
        }
    }
    links
}

#[cfg(test)]
mod tests {
    use cs_formats::{
        events::EventSet,
        table::{KeyRef, Lookup, Schema, source},
    };

    use super::super::{ReferenceAssets, check};
    use super::*;

    const COMBAT: &str = r#"column = [
        { name = "id", type = "u32", key = true },
        { name = "talk", type = "enum", values = ["auto", "event", "quests"], default = "auto" },
        { name = "talk_arg", type = "u32", default = 0 },
        { name = "menu", type = "u32", nullable = true },
    ]"#;
    const MENUS: &str = r#"column = [
        { name = "id", type = "u32", key = true },
        { name = "choices", type = "list<record>", max_items = 8, default = [], fields = [
            { name = "action", type = "enum", values = ["event", "menu", "shop"] },
            { name = "arg", type = "u32", default = 0 },
        ] },
    ]"#;
    const SCRIPTS: &str = r#"column = [
        { name = "quest", type = "u32", key = true },
        { name = "offer_event", type = "u32", default = 0 },
        { name = "start_event", type = "u32", default = 0 },
        { name = "complete_event", type = "u32", default = 0 },
        { name = "abandon_event", type = "u32", default = 0 },
    ]"#;
    const ZONE: &str = "zones/dock.cszsrv";
    const LOCAL: &str = "events/dock.csevt";

    fn table(schema: &str, rows: &str) -> Table {
        let schema = Schema::from_toml(schema).unwrap();
        let compiled = source::compile_with_schema(
            &schema,
            "tables/test.toml",
            rows.as_bytes(),
            &|_: &str, _: KeyRef<'_>| Lookup::Found,
            &Default::default(),
        )
        .unwrap();
        Table::from_bytes_expecting(&compiled.bytes, &schema).unwrap()
    }

    /// Global events 10 and 11, zone set event 20; template 1 spawns in the zone and opens menu 1.
    struct Content {
        sets: EventAssets,
        zones: BTreeMap<AssetId, Arc<ZoneServer>>,
        tables: BTreeMap<&'static str, Table>,
    }

    impl Content {
        fn new() -> Self {
            let set = |text: &str| EventSet::from_slice(text.as_bytes()).unwrap();
            let sets = BTreeMap::from([
                (
                    GLOBAL_ID.parse().unwrap(),
                    set("format=1\n[[event]]\nid=10\n[[event]]\nid=11"),
                ),
                (LOCAL.parse().unwrap(), set("format=1\n[[event]]\nid=20")),
            ]);
            let zone = ZoneServer::from_slice(
                format!(
                    "format=1\nstart={{position=[2,0,2],heading=0}}\nevents='{LOCAL}'\n[[spawn]]\ntemplate=1\nposition=[2,0,2]"
                )
                .as_bytes(),
            )
            .unwrap();
            let mut content = Self {
                sets,
                zones: BTreeMap::from([(ZONE.parse().unwrap(), Arc::new(zone))]),
                tables: BTreeMap::new(),
            };
            content.put(
                "npc_combat",
                COMBAT,
                "[[row]]\nid=1\ntalk='event'\ntalk_arg=20\nmenu=1",
            );
            content.put(
                "npc_menus",
                MENUS,
                "[[row]]\nid=1\nchoices=[{action='event',arg=20},{action='menu',arg=2}]\n\
                 [[row]]\nid=2\nchoices=[{action='event',arg=10}]\n\
                 [[row]]\nid=3\nchoices=[{action='shop',arg=99},{action='event',arg=11}]",
            );
            content.put("quest_scripts", SCRIPTS, "[[row]]\nquest=5\nstart_event=11");
            content
        }

        fn put(&mut self, name: &'static str, schema: &str, rows: &str) {
            self.tables.insert(name, table(schema, rows));
        }

        fn diagnose(&self, scope: Scope) -> ContentDiagnostics {
            let mut diagnostics = ContentDiagnostics::default();
            check(
                &self.sets,
                &self.zones,
                |name| self.tables.get(name),
                &ReferenceAssets::default(),
                [0, 0],
                scope,
                &mut diagnostics,
            );
            diagnostics
        }
    }

    fn problems(diagnostics: &ContentDiagnostics) -> Vec<String> {
        diagnostics.problems.iter().map(ToString::to_string).collect()
    }

    const SCOPES: [Scope; 2] = [
        Scope::Server,
        Scope::Package {
            external_assets: false,
        },
    ];

    #[test]
    fn nqs_027_table_event_ids_resolve_and_reach_their_events() {
        for scope in SCOPES {
            let diagnostics = Content::new().diagnose(scope);
            assert_eq!(problems(&diagnostics), Vec::<String>::new(), "{scope:?}");
            // Event 11 is named only by a quest hook and by a menu no spawned NPC opens.
            let warnings: Vec<_> = diagnostics.warnings.iter().map(ToString::to_string).collect();
            assert!(
                !warnings.iter().any(|warning| warning.contains("unreachable")),
                "{scope:?}: {warnings:?}"
            );
        }
        // Without any server zone, a global event used only by a quest hook is still reached.
        let mut content = Content::new();
        content.zones.clear();
        content.put("npc_menus", MENUS, "");
        let warnings: Vec<_> = content
            .diagnose(SCOPES[1])
            .warnings
            .iter()
            .map(ToString::to_string)
            .collect();
        assert!(
            warnings
                .contains(&"events/global.csevt: event 10: unreachable from a declared trigger".to_owned()),
            "{warnings:?}"
        );
        assert!(
            !warnings.iter().any(|warning| warning.contains("event 11:")),
            "{warnings:?}"
        );
    }

    #[test]
    fn nqs_027_quest_script_events_must_exist_in_an_event_set() {
        for field in ["offer_event", "start_event", "complete_event", "abandon_event"] {
            let mut content = Content::new();
            content.put("quest_scripts", SCRIPTS, &format!("[[row]]\nquest=5\n{field}=77"));
            for scope in SCOPES {
                assert_eq!(
                    problems(&content.diagnose(scope)),
                    [format!(
                        "tables/quest_scripts.cstbl: row key 5, column {field}: missing event 77"
                    )],
                    "{scope:?}"
                );
            }
        }
        // A zone set's event is in an event set: a hook may run in that zone.
        let mut content = Content::new();
        content.put("quest_scripts", SCRIPTS, "[[row]]\nquest=5\noffer_event=20");
        for scope in SCOPES {
            assert!(problems(&content.diagnose(scope)).is_empty(), "{scope:?}");
        }
    }

    #[test]
    fn nqs_027_menu_events_must_exist_reached_or_not() {
        for (rows, expected) in [
            (
                "[[row]]\nid=1\nchoices=[{action='event',arg=77}]",
                "zones/dock.cszsrv: tables/npc_menus.cstbl row 1: missing event 77",
            ),
            (
                "[[row]]\nid=1\nchoices=[{action='menu',arg=2}]\n[[row]]\nid=2\nchoices=[{action='event',arg=78}]",
                "zones/dock.cszsrv: tables/npc_menus.cstbl row 2: missing event 78",
            ),
            (
                "[[row]]\nid=3\nchoices=[{action='shop',arg=1},{action='event',arg=79}]",
                "tables/npc_menus.cstbl: row key 3, column choices[1].arg: missing event 79",
            ),
        ] {
            let mut content = Content::new();
            content.put("npc_menus", MENUS, rows);
            for scope in SCOPES {
                assert_eq!(problems(&content.diagnose(scope)), [expected], "{scope:?}");
            }
        }
    }

    #[test]
    fn nqs_027_talk_events_must_exist() {
        let mut content = Content::new();
        content.put("npc_combat", COMBAT, "[[row]]\nid=1\ntalk='event'\ntalk_arg=77");
        assert_eq!(
            problems(&content.diagnose(Scope::Server)),
            ["zones/dock.cszsrv: tables/npc_combat.cstbl row 1 talk_arg: missing event 77"]
        );
        assert_eq!(
            problems(&content.diagnose(SCOPES[1])),
            ["tables/npc_combat.cstbl: row key 1, column talk_arg in zones/dock.cszsrv: missing event 77"]
        );
    }

    #[test]
    fn nqs_027_table_event_checks_defer_to_dependencies() {
        let mut content = Content::new();
        content.put("quest_scripts", SCRIPTS, "[[row]]\nquest=5\nstart_event=77");
        content.put(
            "npc_menus",
            MENUS,
            "[[row]]\nid=3\nchoices=[{action='event',arg=79}]",
        );
        let diagnostics = content.diagnose(Scope::Package {
            external_assets: true,
        });
        assert!(problems(&diagnostics).is_empty());
    }
}
