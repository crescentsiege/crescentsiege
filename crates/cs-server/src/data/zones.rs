//! Context checks for the spawn and grid data of server zones.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use cs_formats::{
    table::{Table, Value},
    terrain,
    walk::WalkGrid,
    zone_server::{self, Spawn, SpawnArea, Start, ZoneServer},
};
use cs_pack_core::{AssetId, AssetKind, Resolver, Role};
use cs_profile::{
    Profile,
    engine::{
        npcs::{NPC_COMBAT, NPC_TEMPLATES},
        terrain::TerrainSettings,
    },
};
use cs_storage::ZoneId;

use crate::content::{ContentDiagnostics, ContentProblem, HostedZone};

#[derive(Default)]
pub(crate) struct ZoneAssets {
    pub(crate) events: super::events::EventAssets,
    pub(crate) strings: Arc<BTreeSet<String>>,
    pub(crate) server: BTreeMap<AssetId, Arc<ZoneServer>>,
    pub(crate) walk: BTreeMap<AssetId, Arc<WalkGrid>>,
    pub(crate) terrain: BTreeMap<AssetId, terrain::Header>,
    pub(crate) geometry: BTreeMap<AssetId, String>,
}

/// Uses the shared TOML decoder and checks each spawn independently after a semantic
/// error, so a bad spawn cannot hide other rows or the release-context diagnostics.
pub(crate) fn read_server_zone(
    id: &AssetId,
    bytes: &[u8],
    problems: &mut Vec<ContentProblem>,
) -> Option<ZoneServer> {
    let first = match ZoneServer::from_slice(bytes) {
        Ok(server) => return Some(server),
        Err(error @ zone_server::Error::Field { .. }) => error,
        Err(error) => {
            problems.push(ContentProblem::asset(id.to_string(), error.to_string()));
            return None;
        }
    };
    // The shared reader exposes a single semantic error. The same Deserialize
    // implementation lets us replay its checks with only one spawn at a time.
    let Ok(mut server) = toml::from_slice::<ZoneServer>(bytes) else {
        problems.push(ContentProblem::asset(id.to_string(), first.to_string()));
        return None;
    };
    if server.spawns.len() > 65_536 {
        problems.push(ContentProblem::asset(id.to_string(), first.to_string()));
        return None;
    }
    let spawns = std::mem::take(&mut server.spawns);
    if let Err(error) = server.check() {
        problems.push(ContentProblem::asset(id.to_string(), error.to_string()));
    }
    let mut one = ZoneServer {
        format: zone_server::FORMAT_VERSION,
        start: Start {
            position: [0.0; 3],
            heading: 0.0,
        },
        events: None,
        walk_grid: None,
        binds: Vec::new(),
        warps: Vec::new(),
        spawns: Vec::with_capacity(1),
        objects: Vec::new(),
        area_events: Vec::new(),
        areas: Vec::new(),
        switches: Vec::new(),
        weather: None,
        // ZON-105: a spawn's `surface` names one of the file's surfaces.
        surfaces: server.surfaces.clone(),
    };
    for (i, spawn) in spawns.iter().enumerate() {
        one.spawns.push(spawn.clone());
        if let Err(zone_server::Error::Field { field, message }) = one.check()
            && let Some(field) = field.strip_prefix("spawn[0]")
        {
            problems.push(ContentProblem::asset(
                id.to_string(),
                format!("spawn[{i}]{field}: {message}"),
            ));
        }
        one.spawns.clear();
    }
    server.spawns = spawns;
    Some(server)
}

#[derive(Debug)]
pub(super) struct ZoneData {
    pub(super) server: Arc<ZoneServer>,
    pub(super) spawn_rows: Arc<[Option<(usize, usize)>]>,
    pub(super) grid: Option<Arc<WalkGrid>>,
    pub(super) bounds: Option<TerrainBounds>,
    pub(super) guards: GuardTargets,
}

/// WLD-062 (Q-2087): the zone row's narrowing of guard search, from `guard_npc_targets` and
/// `guard_players` (ZON-010).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuardTargets {
    /// `nation_zero`: a guard's NPC candidates are only NPCs of nation 0. False is
    /// `other_nation`, the default.
    pub npc_nation_zero: bool,
    /// False: guards take no player candidates.
    pub players: bool,
}

impl Default for GuardTargets {
    fn default() -> Self {
        Self {
            npc_nation_zero: false,
            players: true,
        }
    }
}

impl GuardTargets {
    /// The zone's row; a missing row or column keeps the defaults.
    fn load(zones: Option<&Arc<Table>>, zone: ZoneId) -> Self {
        let Some(row) = zones.and_then(|table| table.get(u32::from(zone))) else {
            return Self::default();
        };
        Self {
            npc_nation_zero: matches!(
                row.get("guard_npc_targets"),
                Some(Value::Enum {
                    name: "nation_zero",
                    ..
                })
            ),
            players: !matches!(row.get("guard_players"), Some(Value::Bool(false))),
        }
    }
}

pub(super) fn load(
    tables: &BTreeMap<String, Arc<Table>>,
    hosted: &BTreeMap<ZoneId, HostedZone>,
    geometry: &BTreeMap<ZoneId, AssetId>,
    assets: &ZoneAssets,
    resolver: &Resolver,
    profile: &Profile,
    diagnostics: &mut ContentDiagnostics,
) -> BTreeMap<ZoneId, ZoneData> {
    let templates = tables.get(NPC_TEMPLATES);
    let combat = tables.get(NPC_COMBAT);
    let spawn_references = cs_server_data::zones::SpawnReferences::new(
        tables.get("war_objectives").map(Arc::as_ref),
        None,
        true,
    );
    let mut resolved = BTreeMap::new();
    let mut grids = BTreeMap::new();
    for (id, server) in &assets.server {
        let rows: Arc<[_]> = server
            .spawns
            .iter()
            .enumerate()
            .map(|(i, spawn)| {
                let template = templates.and_then(|table| table.find(spawn.template));
                if template.is_none() {
                    spawn_problem(
                        &mut diagnostics.problems,
                        id,
                        i,
                        "template",
                        format!("missing key {} in tables/npc_templates.cstbl", spawn.template),
                    );
                }
                template.zip(combat.and_then(|table| table.find(spawn.template)))
            })
            .collect();
        spawn_references.check(id, server, diagnostics);
        resolved.insert(id, rows);
        if let Some(name) = &server.walk_grid {
            match grid(name, resolver, assets) {
                Ok(grid) => {
                    grids.insert(id, grid);
                }
                Err(error) => diagnostics.problems.push(ContentProblem::asset(
                    id.to_string(),
                    format!("walk_grid: {error}"),
                )),
            }
        }
    }

    let ContentDiagnostics { problems, warnings } = diagnostics;
    let margin = TerrainSettings::from_profile(profile).edge_margin;
    let zone_rows = tables.get("zones");
    hosted
        .iter()
        .map(|(&zone, hosted)| {
            let bounds = geometry
                .get(&zone)
                .and_then(|id| assets.geometry.get(id).map(|terrain| (id, terrain)))
                .and_then(|(id, terrain)| match terrain.parse::<AssetId>() {
                    Ok(terrain_id) => match assets.terrain.get(&terrain_id) {
                        Some(header) => Some(TerrainBounds::new(*header, margin)),
                        None => {
                            problems.push(ContentProblem::asset(
                                id.to_string(),
                                format!("terrain: expected valid server terrain asset {terrain_id}"),
                            ));
                            None
                        }
                    },
                    Err(error) => {
                        problems.push(ContentProblem::asset(
                            id.to_string(),
                            format!("terrain: invalid asset ID {terrain:?}: {error}"),
                        ));
                        None
                    }
                });
            if let Some(bounds) = bounds {
                for (i, spawn) in hosted.data.spawns.iter().enumerate() {
                    bounds.check_spawn(&hosted.asset_id, i, spawn, problems, warnings);
                }
            }
            (
                zone,
                ZoneData {
                    server: Arc::clone(&hosted.data),
                    spawn_rows: resolved.get(&hosted.asset_id).cloned().unwrap_or_default(),
                    grid: grids.get(&hosted.asset_id).cloned(),
                    bounds,
                    guards: GuardTargets::load(zone_rows, zone),
                },
            )
        })
        .collect()
}

fn grid(name: &str, resolver: &Resolver, assets: &ZoneAssets) -> Result<Arc<WalkGrid>, String> {
    let id: AssetId = name
        .parse()
        .map_err(|error| format!("invalid asset ID {name:?}: {error}"))?;
    let entry = resolver
        .get(&id)
        .ok_or_else(|| format!("asset {id} is missing from release"))?
        .entry();
    if entry.kind != AssetKind::Zone || entry.role != Role::Server {
        return Err(format!(
            "{id} must have kind zone and role server (found {} / {})",
            entry.kind, entry.role
        ));
    }
    assets
        .walk
        .get(&id)
        .cloned()
        .ok_or_else(|| format!("{id} is not a valid walk grid"))
}

fn spawn_problem(
    problems: &mut Vec<ContentProblem>,
    id: &AssetId,
    i: usize,
    field: &str,
    error: impl std::fmt::Display,
) {
    problems.push(ContentProblem::asset(
        id.to_string(),
        format!("spawn[{i}].{field}: {error}"),
    ));
}

#[derive(Debug, Clone, Copy)]
pub(super) struct TerrainBounds {
    x: (f64, f64),
    z: (f64, f64),
}

impl TerrainBounds {
    fn new(header: terrain::Header, margin: Option<f64>) -> Self {
        let [x, z] = header.origin.map(f64::from);
        let cell = f64::from(header.cell_size);
        let side = f64::from(header.samples_per_side - 1) * cell;
        let margin = margin.unwrap_or(cell);
        Self {
            x: (x + margin, x + side - margin),
            z: (z + margin, z + side - margin),
        }
    }

    pub(super) fn contains(self, [x, z]: [f32; 2]) -> bool {
        (self.x.0..=self.x.1).contains(&f64::from(x)) && (self.z.0..=self.z.1).contains(&f64::from(z))
    }

    fn check_spawn(
        self,
        id: &AssetId,
        i: usize,
        spawn: &Spawn,
        problems: &mut Vec<ContentProblem>,
        warnings: &mut Vec<ContentProblem>,
    ) {
        if let Some([x, _, z]) = spawn.position
            && !self.contains([x, z])
        {
            spawn_problem(problems, id, i, "position", "point is outside terrain (TER-033)");
        }
        for (j, &point) in spawn.path.iter().enumerate() {
            if !self.contains(point) {
                spawn_problem(
                    problems,
                    id,
                    i,
                    &format!("path[{j}]"),
                    "point is outside terrain (TER-033)",
                );
            }
        }
        if let Some(area) = spawn.area
            && !area.corners().into_iter().all(|point| self.contains(point))
        {
            // SVD-011 warns for areas outside the terrain, even with no overlap.
            // WLD-092 permits first placement at the corner or centre if all draws fail.
            let area_status = if self.overlaps(area) {
                "area extends outside terrain"
            } else {
                "area is wholly outside terrain"
            };
            let (first, corner) = match area {
                SpawnArea::Rect { rect: [x, z, ..] } => ([x, z], "first corner"),
                SpawnArea::Circle { circle: [x, z, _] } => ([x, z], "circle centre"),
            };
            let mut message = format!("spawn[{i}].area: {area_status} (TER-033)");
            if !self.contains(first) {
                use std::fmt::Write as _;
                let _ = write!(
                    message,
                    ". WLD-092 places new copies at the {corner} {first:?} if all placement attempts fail"
                );
            }
            warnings.push(ContentProblem::asset(id.to_string(), message));
        }
    }

    fn overlaps(self, area: SpawnArea) -> bool {
        let ((min_x, max_x), (min_z, max_z)) = (self.x, self.z);
        if min_x > max_x || min_z > max_z {
            return false;
        }
        match area {
            SpawnArea::Rect { rect } => {
                let [x1, z1, x2, z2] = rect.map(f64::from);
                x1.min(x2) <= max_x && x1.max(x2) >= min_x && z1.min(z2) <= max_z && z1.max(z2) >= min_z
            }
            SpawnArea::Circle { circle } => {
                let [x, z, radius] = circle.map(f64::from);
                (x - x.clamp(min_x, max_x)).hypot(z - z.clamp(min_z, max_z)) <= radius
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use cs_formats::table::{NoResolver, source};

    use super::*;

    /// WLD-062 (Q-2087): a row's `guard_npc_targets` and `guard_players` are read; a row
    /// without them, a missing row and a missing table keep today's behaviour.
    #[test]
    fn wld_062_q2087_guard_targets_read_the_zone_row_or_default() {
        let tables = cs_profile::engine::engine_tables().unwrap();
        let rows = "[[row]]\nid = 1\nname = 'a'\nlabel = 'a'\nzone = 'z/a.cszone'\nenvironment = 'e/a.csenv'\n\
                    guard_npc_targets = 'nation_zero'\nguard_players = false\n\
                    [[row]]\nid = 2\nname = 'b'\nlabel = 'b'\nzone = 'z/a.cszone'\nenvironment = 'e/a.csenv'\n";
        let compiled = source::compile_with_schema(
            tables.get("zones").unwrap(),
            "tables/zones.toml",
            rows.as_bytes(),
            &NoResolver,
            &Default::default(),
        )
        .unwrap();
        let zones = Arc::new(Table::from_bytes(&compiled.bytes).unwrap());
        assert_eq!(
            GuardTargets::load(Some(&zones), 1),
            GuardTargets {
                npc_nation_zero: true,
                players: false,
            }
        );
        for (table, zone) in [(Some(&zones), 2), (Some(&zones), 3), (None, 1)] {
            assert_eq!(GuardTargets::load(table, zone), GuardTargets::default());
        }
        assert!(GuardTargets::default().players && !GuardTargets::default().npc_nation_zero);
    }
}
