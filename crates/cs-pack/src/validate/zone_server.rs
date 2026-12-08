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
