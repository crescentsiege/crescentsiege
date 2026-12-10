//! Zone-dependent NPC and spawn references (SVD-004 and SVD-011).

use std::collections::{BTreeMap, BTreeSet};

use cs_formats::{
    table::{KeyRef, Table, Value},
    zone_server::ZoneServer,
};
use cs_pack_core::AssetId;

use crate::{ContentDiagnostics, ContentProblem};

/// Checks that each warp list can be reached in a zone where its NPC spawns.
pub fn check_warp_groups<'a>(
    combat: &Table,
    zones: impl IntoIterator<Item = &'a ZoneServer>,
    zone_data_may_be_missing: bool,
    diagnostics: &mut ContentDiagnostics,
) {
    let mut warp_rows = BTreeMap::new();
    for row in combat.rows() {
        let (KeyRef::U32(id), Some(Value::Enum { name, .. }), Some(Value::UInt(arg))) =
            (row.key(), row.get("talk"), row.get("talk_arg"))
        else {
            continue;
        };
        if name == "warp_list" {
            warp_rows.insert(id, (row, arg));
        }
    }
    if warp_rows.is_empty() {
        return;
    }
    let mut reachable = BTreeSet::new();
    for zone in zones {
        let groups: BTreeSet<_> = zone.warps.iter().map(|warp| u64::from(warp.group)).collect();
        for spawn in &zone.spawns {
            if let Some((_, group)) = warp_rows.get(&spawn.template)
                && groups.contains(group)
            {
                reachable.insert(spawn.template);
            }
        }
    }
    for (id, (row, group)) in warp_rows {
        if !reachable.contains(&id) {
            if zone_data_may_be_missing {
                diagnostics.warnings.push(ContentProblem::asset(
                    "tables/npc_combat.cstbl",
                    "column talk_arg: reference check deferred, warp groups unavailable (SVD-004)",
                ));
                break;
            }
            diagnostics.problems.push(ContentProblem::asset(
                "tables/npc_combat.cstbl",
                format!(
                    "row key {}, column talk_arg: no warp group {group} in a zone where the template spawns",
                    row.key()
                ),
            ));
        }
    }
}

/// War definitions and objective links available while checking a zone's spawn references.
#[derive(Debug)]
pub struct SpawnReferences<'a> {
    objectives: Option<BTreeSet<u64>>,
    wars: Option<&'a BTreeSet<u16>>,
    defer_objectives: bool,
}

impl<'a> SpawnReferences<'a> {
    pub fn new(objectives: Option<&Table>, wars: Option<&'a BTreeSet<u16>>, defer_objectives: bool) -> Self {
        let objectives = objectives.map(|table| {
            table
                .rows()
                .filter_map(|row| match (row.get("kind"), row.get("link")) {
                    (
                        Some(Value::Enum {
                            name: "keeper" | "monument",
                            ..
                        }),
                        Some(Value::UInt(link)),
                    ) => Some(link),
                    _ => None,
                })
                .collect::<BTreeSet<_>>()
        });
        Self {
            objectives,
            wars,
            defer_objectives,
        }
    }

    pub fn check(&self, id: &AssetId, zone: &ZoneServer, diagnostics: &mut ContentDiagnostics) {
        let mut deferred = BTreeSet::new();
        for (i, spawn) in zone.spawns.iter().enumerate() {
            let mut missing = |field, reason| {
                diagnostics.problems.push(ContentProblem::asset(
                    id.to_string(),
                    format!("spawn[{i}].{field}: {reason}"),
                ));
            };
            if let Some(link) = spawn.objective {
                match &self.objectives {
                    Some(links) if links.contains(&u64::from(link)) => {}
                    None if self.defer_objectives => {
                        deferred.insert("objective");
                    }
                    _ => missing(
                        "objective",
                        format!("no keeper or monument links to {link} in tables/war_objectives.cstbl"),
                    ),
                }
            }
            if let Some(war) = spawn.war {
                match self.wars {
                    Some(wars) if !wars.contains(&war) => {
                        missing("war", format!("unknown war {war} in profile/war.toml"))
                    }
                    None => {
                        deferred.insert("war");
                    }
                    _ => {}
                }
            }
        }
        for field in deferred {
            diagnostics.warnings.push(ContentProblem::asset(
                id.to_string(),
                format!("spawn.{field}: WAR-001/WAR-002 data unavailable, reference check deferred"),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn zone() -> ZoneServer {
        ZoneServer::from_slice(
            b"format = 1
start = { position = [4.0, 0.0, 4.0], heading = 0.0 }

[[spawn]]
template = 7
position = [8.0, 0.0, 8.0]
war = 4

[[spawn]]
template = 7
position = [8.0, 0.0, 8.0]
objective = 16
war = 5
",
        )
        .unwrap()
    }

    fn messages(problems: &[ContentProblem]) -> Vec<String> {
        problems.iter().map(ToString::to_string).collect()
    }

    const COMBAT: &str = r#"column = [
        { name = "id", type = "u32", key = true },
        { name = "talk", type = "enum", values = ["auto", "event", "warp_list"], default = "auto" },
        { name = "talk_arg", type = "u32", default = 0 },
    ]"#;

    /// Template 1 and 3 spawn in the dock, whose warps have group 8; template 2 spawns nowhere.
    fn dock() -> ZoneServer {
        ZoneServer::from_slice(
            b"format = 1
start = { position = [2.0, 0.0, 2.0], heading = 0.0 }

[[warp]]
id = 5
group = 8
to_zone = 10
to_position = [2.0, 0.0, 2.0]

[[spawn]]
template = 1
position = [2.0, 0.0, 2.0]

[[spawn]]
template = 3
position = [2.0, 0.0, 2.0]
",
        )
        .unwrap()
    }

    fn warp_groups(rows: &str, zones: &[ZoneServer], deferred: bool) -> ContentDiagnostics {
        let combat = crate::test_table(COMBAT, rows);
        let mut diagnostics = ContentDiagnostics::default();
        check_warp_groups(&combat, zones, deferred, &mut diagnostics);
        diagnostics
    }

    /// SVD-004: `talk = warp_list` names a warp group that a zone where the template spawns has.
    /// Other talk kinds are not warp references, and a template that spawns nowhere reaches no group.
    #[test]
    fn svd_004_warp_lists_need_their_group_in_a_zone_where_the_template_spawns() {
        let rows = "[[row]]\nid=1\ntalk='warp_list'\ntalk_arg=8\n\
                    [[row]]\nid=2\ntalk='warp_list'\ntalk_arg=8\n\
                    [[row]]\nid=3\ntalk='warp_list'\ntalk_arg=9\n\
                    [[row]]\nid=4\ntalk='event'\ntalk_arg=9\n";
        let checked = warp_groups(rows, &[dock()], false);
        assert_eq!(
            messages(&checked.problems),
            [
                "tables/npc_combat.cstbl: row key 2, column talk_arg: no warp group 8 in a zone where the template spawns",
                "tables/npc_combat.cstbl: row key 3, column talk_arg: no warp group 9 in a zone where the template spawns",
            ]
        );
        assert!(checked.warnings.is_empty());

        let reachable = warp_groups("[[row]]\nid=1\ntalk='warp_list'\ntalk_arg=8\n", &[dock()], false);
        assert!(reachable.problems.is_empty() && reachable.warnings.is_empty());

        // No zone in view: every list is unreachable.
        let no_zones = warp_groups("[[row]]\nid=1\ntalk='warp_list'\ntalk_arg=8\n", &[], false);
        assert_eq!(no_zones.problems.len(), 1);
    }

    /// SVD-004: a reference into warp groups the package does not have is not checked; the build
    /// warns once for the column.
    #[test]
    fn svd_004_warp_lists_without_zone_data_warn_once_for_the_column() {
        let rows = "[[row]]\nid=2\ntalk='warp_list'\ntalk_arg=8\n\
                    [[row]]\nid=3\ntalk='warp_list'\ntalk_arg=9\n";
        let deferred = warp_groups(rows, &[], true);
        assert!(deferred.problems.is_empty());
        assert_eq!(
            messages(&deferred.warnings),
            [
                "tables/npc_combat.cstbl: column talk_arg: reference check deferred, warp groups unavailable (SVD-004)"
            ]
        );

        // Lists that are all reachable need no warning, and a table without warp lists is not checked.
        assert!(
            warp_groups("[[row]]\nid=1\ntalk='warp_list'\ntalk_arg=8\n", &[dock()], true)
                .warnings
                .is_empty()
        );
        let none = warp_groups("[[row]]\nid=4\ntalk='event'\ntalk_arg=9\n", &[], true);
        assert!(none.problems.is_empty() && none.warnings.is_empty());
    }

    /// SVD-011: a spawn's `war` must name a war of the profile and its `objective` a keeper or
    /// monument link; each problem names the file, the spawn and the field. Where the war data is
    /// not available (the server's load) both checks are deferred with one warning each.
    #[test]
    fn svd_011_spawn_war_and_objective_references_are_checked_or_deferred() {
        let id: AssetId = "zones/test.cszsrv".parse().unwrap();
        let wars = BTreeSet::from([4]);
        let mut checked = ContentDiagnostics::default();
        SpawnReferences::new(None, Some(&wars), false).check(&id, &zone(), &mut checked);
        assert_eq!(
            messages(&checked.problems),
            [
                "zones/test.cszsrv: spawn[1].objective: no keeper or monument links to 16 in tables/war_objectives.cstbl",
                "zones/test.cszsrv: spawn[1].war: unknown war 5 in profile/war.toml",
            ]
        );
        assert!(checked.warnings.is_empty());

        let mut deferred = ContentDiagnostics::default();
        SpawnReferences::new(None, None, true).check(&id, &zone(), &mut deferred);
        assert!(deferred.problems.is_empty());
        assert_eq!(
            messages(&deferred.warnings),
            [
                "zones/test.cszsrv: spawn.objective: WAR-001/WAR-002 data unavailable, reference check deferred",
                "zones/test.cszsrv: spawn.war: WAR-001/WAR-002 data unavailable, reference check deferred",
            ]
        );
    }
}
