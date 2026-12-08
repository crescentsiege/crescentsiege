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
