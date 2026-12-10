//! Package-context checks for server zones and event sets (ZON-022, ZON-101, SVD-011, SVD-022, NQS-020).

use std::{
    borrow::Cow,
    collections::BTreeMap,
    io::{self, Write},
    sync::Arc,
};

use cs_formats::{
    events,
    table::{KeyRef, Table, Value},
    terrain,
    zone::Zone,
    zone_server::{SUFFIX, Spawn, SpawnArea, ZoneServer},
};
use cs_pack_core::{AssetId, AssetKind, Role};

use crate::files::{Context, Result};

pub(crate) fn read(id: &AssetId, role: Role, bytes: &[u8]) -> Result<ZoneServer> {
    if role != Role::Server {
        return Err(format!("{id}: {SUFFIX} requires role server (found {role})").into());
    }
    ZoneServer::from_slice(bytes).context(id)
}

pub(crate) fn check_switch_states(id: &AssetId, server: &ZoneServer) -> Result<()> {
    let mut gate_states = BTreeMap::new();
    for (index, switch) in server.switches.iter().enumerate() {
        if let Some(gate) = switch.gate
            && gate_states
                .insert(gate, switch.open)
                .is_some_and(|open| open != switch.open)
        {
            return Err(
                format!("{id}: switch[{index}].open: conflicting initial state for gate {gate}").into(),
            );
        }
    }
    Ok(())
}

pub(crate) fn read_events(id: &AssetId, role: Role, bytes: &[u8]) -> Result<events::EventSet> {
    if !id.as_str().ends_with(events::SUFFIX) {
        return Err(format!("{id}: expected a {} asset", events::SUFFIX).into());
    }
    if role != Role::Server {
        return Err(format!("{id}: {} requires role server (found {role})", events::SUFFIX).into());
    }
    events::EventSet::from_slice(bytes).context(id)
}

pub(crate) struct References<'a> {
    pub(crate) zones: Option<&'a Table>,
    pub(crate) npc_templates: Option<&'a Table>,
    pub(crate) external_assets: bool,
    pub(crate) edge_margin: Option<f64>,
    pub(crate) asset: &'a dyn Fn(&AssetId) -> Option<(AssetKind, Role)>,
}

impl References<'_> {
    pub(crate) fn check_files<'a>(
        &self,
        files: &BTreeMap<AssetId, Arc<ZoneServer>>,
        mut read: impl FnMut(&AssetId) -> Result<Option<Cow<'a, [u8]>>>,
    ) -> Result<()> {
        for (id, server) in files {
            self.check_targets(id, server)?;
        }
        let global = events::GLOBAL_ID.parse().context(events::GLOBAL_ID)?;
        if (self.asset)(&global).is_some() {
            self.expect_event_set("global event set", events::GLOBAL_ID)?;
        }
        let Some(zones) = self.zones else {
            return Ok(());
        };
        let mut bounds = BTreeMap::new();
        for row in zones.rows() {
            let zone_field = format!("tables/zones.cstbl row {} column zone", row.key());
            let zone_id = match row.get("zone") {
                Some(Value::Asset(asset)) => {
                    self.expect_asset(&zone_field, asset, ".cszone", AssetKind::Zone, None)?
                }
                _ => return Err(format!("{zone_field}: expected a .cszone asset ID").into()),
            };
            if let Some(Value::List(preloads)) = row.get("preload") {
                for (i, preload) in preloads.iter().enumerate() {
                    if let Value::Asset(id) = preload
                        && id.ends_with(SUFFIX)
                    {
                        return Err(format!(
                            "tables/zones.cstbl row {} column preload[{i}]: {id} is a server asset",
                            row.key()
                        )
                        .into());
                    }
                }
            }
            let field = format!("tables/zones.cstbl row {} column server", row.key());
            let server_id = match row.get("server") {
                Some(Value::Asset(asset)) => {
                    self.expect_asset(&field, asset, SUFFIX, AssetKind::Zone, Some(Role::Server))?
                }
                Some(Value::Null) => continue,
                _ => return Err(format!("{field}: expected a {SUFFIX} asset ID or null").into()),
            };
            let Some(server) = files.get(&server_id).filter(|server| !server.spawns.is_empty()) else {
                continue;
            };
            let terrain_bounds = match bounds.entry(zone_id) {
                std::collections::btree_map::Entry::Occupied(entry) => *entry.get(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let value = self.terrain_bounds(entry.key(), &mut read).context(&zone_field)?;
                    *entry.insert(value)
                }
            };
            if let Some(bounds) = terrain_bounds {
                for (i, spawn) in server.spawns.iter().enumerate() {
                    bounds.check_spawn(&server_id, i, spawn)?;
                }
            }
        }
        Ok(())
    }

    fn check_targets(&self, id: &AssetId, server: &ZoneServer) -> Result<()> {
        for (i, warp) in server.warps.iter().enumerate() {
            let exists = self
                .zones
                .is_some_and(|table| table.find(KeyRef::U32(u32::from(warp.to_zone))).is_some());
            if !exists && (self.zones.is_some() || !self.external_assets) {
                return Err(format!(
                    "{id}: warp[{i}].to_zone: missing key {} in tables/zones.cstbl",
                    warp.to_zone
                )
                .into());
            }
        }
        for (i, spawn) in server.spawns.iter().enumerate() {
            let exists = self
                .npc_templates
                .is_some_and(|table| table.find(KeyRef::U32(spawn.template)).is_some());
            if !exists && (self.npc_templates.is_some() || !self.external_assets) {
                return Err(format!(
                    "{id}: spawn[{i}].template: missing key {} in tables/npc_templates.cstbl",
                    spawn.template
                )
                .into());
            }
        }
        if let Some(grid) = &server.walk_grid {
            self.expect_asset(
                &format!("{id}: walk_grid"),
                grid,
                ".cswalk",
                AssetKind::Zone,
                Some(Role::Server),
            )?;
        }
        if let Some(events) = &server.events {
            self.expect_event_set(&format!("{id}: events"), events)?;
        }
        Ok(())
    }

    fn expect_event_set(&self, field: &str, asset: &str) -> Result<()> {
        self.expect_asset(
            field,
            asset,
            events::SUFFIX,
            AssetKind::Events,
            Some(Role::Server),
        )?;
        Ok(())
    }

    fn expect_asset(
        &self,
        field: &str,
        asset: &str,
        suffix: &str,
        expected_kind: AssetKind,
        role: Option<Role>,
    ) -> Result<AssetId> {
        if !asset.ends_with(suffix) {
            return Err(format!("{field}: expected a {suffix} asset, got {asset}").into());
        }
        let id: AssetId = asset.parse().context(field)?;
        match (self.asset)(&id) {
            Some((kind, actual))
                if kind == expected_kind && role.is_none_or(|expected| actual == expected) =>
            {
                Ok(id)
            }
            Some((kind, actual)) => {
                let qualifier = role.map_or_else(String::new, |r| format!(" with role {r}"));
                Err(format!(
                    "{field}: expected kind {expected_kind}{qualifier} at {id}, got kind {kind} with role {actual}"
                )
                .into())
            }
            None if self.external_assets => Ok(id),
            None => Err(format!("{field}: missing asset {id}").into()),
        }
    }

    fn terrain_bounds<'a>(
        &self,
        zone_id: &AssetId,
        mut read: impl FnMut(&AssetId) -> Result<Option<Cow<'a, [u8]>>>,
    ) -> Result<Option<TerrainBounds>> {
        let Some(bytes) = read(zone_id)? else {
            return Ok(None);
        };
        let zone = Zone::from_slice(&bytes).context(zone_id)?;
        let terrain_id: AssetId = zone.header.terrain.parse().context(zone_id)?;
        let header = match (self.asset)(&terrain_id) {
            Some((AssetKind::Terrain, _)) => {
                let bytes = read(&terrain_id)?.ok_or_else(|| format!("{zone_id}: missing {terrain_id}"))?;
                terrain::read(&bytes).context(&terrain_id)?.header
            }
            Some((kind, _)) => {
                return Err(format!("{zone_id}: expected terrain at {terrain_id}, got {kind}").into());
            }
            None if self.external_assets => return Ok(None),
            None => return Err(format!("{zone_id}: missing terrain {terrain_id}").into()),
        };
        let cell = f64::from(header.cell_size);
        let margin = self.edge_margin.unwrap_or(cell);
        let [x, z] = header.origin.map(f64::from);
        let side = f64::from(header.samples_per_side - 1) * cell;
        Ok(Some(TerrainBounds {
            x: (x + margin, x + side - margin),
            z: (z + margin, z + side - margin),
        }))
    }
}

#[derive(Clone, Copy)]
struct TerrainBounds {
    x: (f64, f64),
    z: (f64, f64),
}

impl TerrainBounds {
    fn check_spawn(self, server: &AssetId, i: usize, spawn: &Spawn) -> Result<()> {
        let inside = |[x, z]: [f32; 2]| {
            (self.x.0..=self.x.1).contains(&f64::from(x)) && (self.z.0..=self.z.1).contains(&f64::from(z))
        };
        if let Some([x, _, z]) = spawn.position
            && !inside([x, z])
        {
            return Err(format!("{server}: spawn[{i}].position: point is outside terrain (TER-033)").into());
        }
        for (j, &point) in spawn.path.iter().enumerate() {
            if !inside(point) {
                return Err(
                    format!("{server}: spawn[{i}].path[{j}]: point is outside terrain (TER-033)").into(),
                );
            }
        }
        if let Some(area) = spawn.area
            && !area.corners().into_iter().all(inside)
        {
            if !self.overlaps(area) {
                return Err(format!("{server}: spawn[{i}].area: area is outside terrain (TER-033)").into());
            }
            let _ = writeln!(
                io::stderr().lock(),
                "warning: {server}: spawn[{i}].area: area extends outside terrain (TER-033)"
            );
        }
        Ok(())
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
pub(crate) mod tests {
    //! ZON-022, SVD-011 and TER-033 in process: server zone files checked against the package's tables, assets
    //! and terrain, without the cs-pack binary (`tests/cli/server_data.rs` runs a similar package through the CLI).

    use std::{fs, path::Path};

    use cs_formats::terrain::{self as terrain_format, Cell, Header, LayerBlend, NO_TILE, Terrain};
    use cs_pack_core::{BlobStore, Limits};

    use super::*;
    use crate::{build, progress::Progress};

    pub(crate) const SERVER: &str = "
format = 1
start = { position = [2, 0, 2], heading = 0 }
events = 'events/dock.csevt'
[[warp]]
id = 5
to_zone = 10
to_position = [2, 0, 2]
[[spawn]]
template = 1
position = [2, 0, 2]
[[spawn]]
template = 2
position = [2, 0, 2]
path = [[2, 2], [30, 30]]
";
    pub(crate) const ZONES: &str = "[[row]]\nid = 10\nname = 'zone.name'\nlabel = 'zone.label'\n\
        zone = 'zones/dock.cszone'\nenvironment = 'zones/dock.csenv'\nserver = 'zones/dock.cszsrv'\n";

    fn put(root: &Path, id: &str, bytes: impl AsRef<[u8]>) {
        let file = root.join(id);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, bytes).unwrap();
    }

    /// A package with one zone over a 32 m terrain at the origin, its server file, NPC templates 1 and 2 and
    /// an event set.
    pub(crate) fn dock(folder: &Path) {
        put(folder, "package.toml", "name = 'base'\nversion = '1.0.0'\n");
        put(
            folder,
            "profile/profile.toml",
            "name = 'demo'\nversion = '1.0.0'\nprofile_api = '1.0'\n",
        );
        put(folder, "tables/zones.toml", ZONES);
        put(
            folder,
            "zones/dock.csenv",
            include_bytes!("../../../cs-formats/fuzz/corpus/environment_parse/minimal.csenv"),
        );
        let mut zone = Zone::from_slice(include_bytes!(
            "../../../cs-formats/fuzz/corpus/zone_parse/required_only.cszone"
        ))
        .unwrap();
        zone.header.terrain = "terrain/dock.csterrain".into();
        put(folder, "zones/dock.cszone", zone.to_bytes().unwrap());
        let terrain = Terrain {
            header: Header {
                origin: [0.0, 0.0],
                cell_size: 1.0,
                samples_per_side: 33,
                layer_blend: LayerBlend::Add,
                colour_map_double_inset: false,
            },
            heights: vec![0.0; 33 * 33],
            cells: vec![
                Cell {
                    tiles: [NO_TILE; 2],
                    orientations: [0; 2],
                    colour_map_cell: false,
                };
                32 * 32
            ],
            normals: None,
            tiles: None,
            colour_map: None,
            light_map: None,
            water: None,
        };
        put(
            folder,
            "terrain/dock.csterrain",
            terrain_format::write(&terrain).unwrap(),
        );
        put(folder, "zones/dock.cszsrv", SERVER);
        put(
            folder,
            "tables/npc_templates.toml",
            "[[row]]\nid = 1\n[[row]]\nid = 2\n",
        );
        put(folder, "tables/npc_combat.csv", "id\n1\n2\n");
        put(
            folder,
            "events/dock.csevt",
            "format = 1\n[[event]]\nid = 20\ndo = [{ op = 'stop' }]\n",
        );
    }

    fn build_error(folder: &Path) -> Option<String> {
        let out = folder.with_extension("out");
        let store = BlobStore::new(&out, Limits::default());
        build::package(folder, &out, None, &store, &Progress::default())
            .err()
            .map(|error| error.to_string())
    }

    fn assert_refused(folder: &Path, file: &str, text: &str, expected: &str) {
        put(folder, file, text);
        let error = build_error(folder).unwrap_or_else(|| panic!("{file} built:\n{text}"));
        assert!(error.contains(expected), "{expected:?} not in {error}");
    }

    // SVD-011, TER-033: every spawn point, path point and area lies inside the terrain less its edge margin (the cell
    // size by default); an area that only overlaps the terrain warns and builds.
    #[test]
    fn svd_011_ter_033_build_refuses_spawns_outside_the_terrain() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("dock");
        dock(&folder);
        assert_eq!(build_error(&folder), None);
        let spawn = |extra: &str| format!("{SERVER}[[spawn]]\ntemplate = 1\n{extra}\n");
        for extra in [
            "position = [31, 0, 1]",
            "area = { rect = [-5, -5, 3, 3] }",
            "area = { circle = [0, 16, 2] }",
            "area = { rect = [30, 30, 40, 40] }",
        ] {
            put(&folder, "zones/dock.cszsrv", spawn(extra));
            assert_eq!(build_error(&folder), None, "{extra}");
        }
        for (extra, expected) in [
            (
                "position = [31.5, 0, 2]",
                "spawn[2].position: point is outside terrain (TER-033)",
            ),
            (
                "position = [2, 0, 0.5]",
                "spawn[2].position: point is outside terrain (TER-033)",
            ),
            (
                "position = [2, 0, 2]\npath = [[2, 2], [2, 31.5]]",
                "spawn[2].path[1]: point is outside terrain (TER-033)",
            ),
            (
                "area = { rect = [32, 2, 40, 8] }",
                "spawn[2].area: area is outside terrain (TER-033)",
            ),
            (
                "area = { rect = [2, -9, 8, 0.5] }",
                "spawn[2].area: area is outside terrain (TER-033)",
            ),
            (
                "area = { circle = [-2, 16, 2.5] }",
                "spawn[2].area: area is outside terrain (TER-033)",
            ),
            (
                "area = { circle = [-1.5, -1.5, 3] }",
                "spawn[2].area: area is outside terrain (TER-033)",
            ),
        ] {
            assert_refused(&folder, "zones/dock.cszsrv", &spawn(extra), expected);
        }
        // A 1 m terrain margin leaves no room inside a terrain one cell wide.
        let bounds = TerrainBounds {
            x: (1.0, 0.0),
            z: (1.0, 31.0),
        };
        assert!(!bounds.overlaps(SpawnArea::Circle {
            circle: [0.5, 2.0, 100.0]
        }));
    }

    // SVD-011, SVD-022, ZON-022: warps, spawns, walk grids and event sets name existing targets of the right kind and role,
    // gates start in one state, and the zones table names a server file only in its server column.
    #[test]
    fn svd_011_svd_022_build_refuses_server_zone_targets_that_do_not_resolve() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("dock");
        dock(&folder);
        let file = "zones/dock.cszsrv";
        for (text, expected) in [
            (
                SERVER.replace("to_zone = 10", "to_zone = 11"),
                "zones/dock.cszsrv: warp[0].to_zone: missing key 11 in tables/zones.cstbl",
            ),
            (
                SERVER.replace("template = 2", "template = 3"),
                "zones/dock.cszsrv: spawn[1].template: missing key 3 in tables/npc_templates.cstbl",
            ),
            (
                format!("walk_grid = 'zones/none.cswalk'\n{SERVER}"),
                "zones/dock.cszsrv: walk_grid: missing asset zones/none.cswalk",
            ),
            (
                SERVER.replace("events/dock.csevt", "events/none.csevt"),
                "zones/dock.cszsrv: events: missing asset events/none.csevt",
            ),
            (
                format!(
                    "{SERVER}[[switch]]\nobject = 1\ngate = 4\nkind = 'lever'\nnation = 0\nopen = true\n\
                     [[switch]]\nobject = 2\ngate = 4\nkind = 'lever'\nnation = 0\n"
                ),
                "zones/dock.cszsrv: switch[1].open: conflicting initial state for gate 4",
            ),
        ] {
            assert_refused(&folder, file, &text, expected);
        }
        put(&folder, file, SERVER);

        let zones = "tables/zones.toml";
        for (text, expected) in [
            (
                format!("{ZONES}preload = ['zones/dock.cszsrv']\n"),
                "tables/zones.cstbl row 10 column preload[0]: zones/dock.cszsrv is a server asset",
            ),
            (
                ZONES.replace("server = 'zones/dock.cszsrv'", "server = 'zones/dock.cszone'"),
                "tables/zones.cstbl row 10 column server: expected a .cszsrv asset, got zones/dock.cszone",
            ),
            (
                ZONES.replace("server = 'zones/dock.cszsrv'", "server = 'zones/other.cszsrv'"),
                "tables/zones.cstbl row 10 column server: missing asset zones/other.cszsrv",
            ),
            (
                ZONES.replace("zone = 'zones/dock.cszone'", "zone = 'zones/dock.csenv'"),
                "tables/zones.cstbl row 10 column zone: expected a .cszone asset, got zones/dock.csenv",
            ),
            (
                ZONES.replace("zone = 'zones/dock.cszone'", "zone = 'events/dock.csevt.cszone'"),
                "column zone: missing asset events/dock.csevt.cszone",
            ),
        ] {
            assert_refused(&folder, zones, &text, expected);
        }
        // A zone without a server file is not checked further.
        put(&folder, zones, ZONES.replace("server = 'zones/dock.cszsrv'", ""));
        assert_eq!(build_error(&folder), None);
        put(&folder, zones, ZONES);

        // The visual zone must name a terrain asset.
        fs::remove_file(folder.join("terrain/dock.csterrain")).unwrap();
        let error = build_error(&folder).unwrap();
        assert!(
            error.contains("zones/dock.cszone: missing terrain terrain/dock.csterrain"),
            "{error}"
        );
    }

    // ZON-022, NQS-020: a server zone and an event set need role server, and an event set its suffix.
    #[test]
    fn zon_022_nqs_020_server_files_require_role_server() {
        let id: AssetId = "zones/dock.cszsrv".parse().unwrap();
        let error = read(&id, Role::Both, SERVER.as_bytes())
            .err()
            .unwrap()
            .to_string();
        assert_eq!(
            error,
            "zones/dock.cszsrv: .cszsrv requires role server (found both)"
        );
        assert_eq!(
            read(&id, Role::Server, SERVER.as_bytes()).unwrap().spawns.len(),
            2
        );
        let set = b"format = 1\n[[event]]\nid = 20\n";
        let events: AssetId = "events/dock.csevt".parse().unwrap();
        let error = read_events(&events, Role::Client, set).err().unwrap().to_string();
        assert_eq!(
            error,
            "events/dock.csevt: .csevt requires role server (found client)"
        );
        let error = read_events(&id, Role::Server, set).err().unwrap().to_string();
        assert_eq!(error, "zones/dock.cszsrv: expected a .csevt asset");
        assert!(read_events(&events, Role::Server, set).is_ok());
    }
}
