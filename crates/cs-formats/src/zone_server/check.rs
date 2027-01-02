use std::collections::BTreeSet;

use super::*;
use crate::table::ids::{is_valid_asset_id, is_valid_string_id};

impl ZoneServer {
    /// Check the file-level rules for a value constructed or modified in memory.
    pub fn check(&self) -> Result<(), Error> {
        require(self.format == FORMAT_VERSION, "format", "expected version 1")?;
        finite("start.position", self.start.position)?;
        finite("start.heading", [self.start.heading])?;
        asset("walk_grid", self.walk_grid.as_deref(), ".cswalk")?;
        asset("events", self.events.as_deref(), crate::events::SUFFIX)?;

        limit("bind", self.binds.len(), 64)?;
        limit("warp", self.warps.len(), 1_024)?;
        limit("spawn", self.spawns.len(), 65_536)?;
        limit("object", self.objects.len(), 1_024)?;
        limit("area_event", self.area_events.len(), 256)?;
        limit("area", self.areas.len(), 4_096)?;
        for (i, area) in self.areas.iter().enumerate() {
            ordered_rect(&format!("area[{i}].rect"), area.rect)?;
        }
        limit("switch", self.switches.len(), MAX_SWITCHES)?;
        limit("surface", self.surfaces.len(), MAX_SURFACES)?;
        let mut surfaces = BTreeSet::new();
        for (i, surface) in self.surfaces.iter().enumerate() {
            let path = format!("surface[{i}]");
            surface.check(&path)?;
            require(
                surfaces.insert(surface.name.as_str()),
                &format!("{path}.name"),
                "duplicate name",
            )?;
        }

        // ZON-101: (`id`, `nation`) is unique, so one id may name a bind for each nation. Objects refer to an id.
        let mut bind_keys = BTreeSet::new();
        let mut binds = BTreeSet::new();
        for (i, bind) in self.binds.iter().enumerate() {
            let path = format!("bind[{i}]");
            unique(&mut bind_keys, (bind.id, bind.nation), &format!("{path}.id"))?;
            binds.insert(bind.id);
            finite(&format!("{path}.position"), bind.position)?;
            finite(&format!("{path}.heading"), [bind.heading])?;
            nonnegative(&format!("{path}.radius"), bind.radius)?;
        }
        let mut warps = BTreeSet::new();
        for (i, warp) in self.warps.iter().enumerate() {
            let path = format!("warp[{i}]");
            unique(&mut warps, warp.id, &format!("{path}.id"))?;
            warp.check(&path)?;
        }
        for (i, spawn) in self.spawns.iter().enumerate() {
            let path = format!("spawn[{i}]");
            spawn.check(&path)?;
            // ZON-105: a spawn names a surface of this file.
            if let Some(name) = &spawn.surface {
                require(
                    surfaces.contains(name.as_str()),
                    &format!("{path}.surface"),
                    "expected the name of a [[surface]]",
                )?;
            }
        }

        let mut objects = BTreeSet::new();
        for (i, object) in self.objects.iter().enumerate() {
            let path = format!("object[{i}]");
            unique(&mut objects, object.event_id, &format!("{path}.event_id"))?;
            object.check(&path, &binds)?;
        }
        for (i, switch) in self.switches.iter().enumerate() {
            let path = format!("switch[{i}]");
            unique(&mut objects, switch.object, &format!("{path}.object"))?;
            if let Some(rect) = switch.block {
                ordered_rect(&format!("{path}.block"), rect)?;
            }
        }
        if let Some(weather) = &self.weather {
            // ZON-101 keeps `interval` required in a zone's own `[weather]`; only the world file may omit it.
            require(
                weather.interval.is_some(),
                "weather.interval",
                "required in a zone server file",
            )?;
            weather.check()?;
        }
        Ok(())
    }
}

impl Warp {
    fn check(&self, path: &str) -> Result<(), Error> {
        require(
            self.to_zone != 0,
            &format!("{path}.to_zone"),
            "expected a zone ID in 1..=65535",
        )?;
        finite(&format!("{path}.to_position"), self.to_position)?;
        if let Some(heading) = self.to_heading {
            finite(&format!("{path}.to_heading"), [heading])?;
        }
        nonnegative(&format!("{path}.spread"), self.spread)?;
        for (key, value) in [("name", &self.name), ("notice", &self.notice)] {
            if let Some(value) = value {
                require(
                    is_valid_string_id(value),
                    &format!("{path}.{key}"),
                    "invalid string ID",
                )?;
            }
        }
        match &self.trigger {
            Some(WarpTrigger::Rects { rects }) => {
                let path = format!("{path}.trigger.rects");
                require(!rects.is_empty(), &path, "expected at least one rectangle")?;
                limit(&path, rects.len(), 256)?;
                for (i, &rect) in rects.iter().enumerate() {
                    ordered_rect(&format!("{path}[{i}]"), rect)?;
                }
            }
            Some(WarpTrigger::Circle { circle: [x, z, r] }) => {
                let path = format!("{path}.trigger.circle");
                finite(&path, [*x, *z])?;
                nonnegative(&path, *r)?;
            }
            Some(WarpTrigger::Object { .. }) | None => {}
        }
        Ok(())
    }
}

impl Spawn {
    fn check(&self, field: &str) -> Result<(), Error> {
        require(
            self.template != 0,
            &format!("{field}.template"),
            "expected a positive NPC template key",
        )?;
        require(
            (1..=1_000).contains(&self.count),
            &format!("{field}.count"),
            "expected 1..=1000",
        )?;
        require(
            self.room <= MAX_ROOM,
            &format!("{field}.room"),
            "expected 0..=250 (SVD-010, ROM-042)",
        )?;
        require(
            (0.0..=86_400.0).contains(&self.respawn),
            &format!("{field}.respawn"),
            "expected 0..=86400 seconds",
        )?;
        if let SpawnHeading::Radians(heading) = self.heading {
            finite(&format!("{field}.heading"), [heading])?;
        }
        require(
            self.position.is_some() != self.area.is_some(),
            field,
            "expected exactly one of position and area",
        )?;
        if let Some(position) = self.position {
            finite(&format!("{field}.position"), position)?;
        }
        match self.area {
            Some(SpawnArea::Rect { rect }) => finite(&format!("{field}.area.rect"), rect)?,
            Some(
                area @ SpawnArea::Circle {
                    circle: [x, z, radius],
                },
            ) => {
                let path = format!("{field}.area.circle");
                finite(&path, [x, z])?;
                nonnegative(&path, radius)?;
                finite(&path, area.corners().into_iter().flatten())?;
            }
            None => {}
        }
        let path = format!("{field}.path");
        limit(&path, self.path.len(), 64)?;
        if matches!(self.movement, SpawnMove::PathLoop | SpawnMove::PathOnce) {
            require(!self.path.is_empty(), &path, "required for path movement")?;
        }
        for (i, &point) in self.path.iter().enumerate() {
            finite(&format!("{path}[{i}]"), point)?;
        }
        if let Some(rect @ [min_x, min_z, max_x, max_z]) = self.confine {
            let path = format!("{field}.confine");
            ordered_rect(&path, rect)?;
            let inside = |[x, z]: [f32; 2]| (min_x..=max_x).contains(&x) && (min_z..=max_z).contains(&z);
            let contains_spawn = self.position.is_some_and(|[x, _, z]| inside([x, z]))
                || self
                    .area
                    .is_some_and(|area| area.corners().into_iter().any(inside));
            require(
                contains_spawn,
                &path,
                "must contain the position or an area corner",
            )?;
        }
        limit(&format!("{field}.marks"), self.marks.len(), 8)
    }
}

impl Surface {
    fn check(&self, path: &str) -> Result<(), Error> {
        require(
            !self.name.is_empty() && self.name.len() <= MAX_SURFACE_NAME,
            &format!("{path}.name"),
            "expected 1 to 64 bytes",
        )?;
        let triangles = format!("{path}.triangles");
        require(
            !self.triangles.is_empty(),
            &triangles,
            "expected at least one triangle",
        )?;
        limit(&triangles, self.triangles.len(), MAX_SURFACE_TRIANGLES)?;
        for (i, triangle) in self.triangles.iter().enumerate() {
            finite(&format!("{triangles}[{i}]"), *triangle)?;
        }
        Ok(())
    }
}

impl Object {
    fn check(&self, path: &str, binds: &BTreeSet<u16>) -> Result<(), Error> {
        finite(&format!("{path}.position"), self.position)?;
        if let Some(range) = self.range {
            nonnegative(&format!("{path}.range"), range)?;
        }
        if self.service == ObjectService::Bind || self.bind.is_some() {
            require(
                self.bind.is_some_and(|id| binds.contains(&id)),
                &format!("{path}.bind"),
                "expected an existing bind ID",
            )?;
        }
        if self.service == ObjectService::Event {
            require(
                self.event.is_some(),
                &format!("{path}.event"),
                "required for event service",
            )?;
        }
        if self.service == ObjectService::Service {
            require(
                self.item_service.is_some(),
                &format!("{path}.item_service"),
                "required for item service",
            )?;
        }
        Ok(())
    }
}

impl Weather {
    pub(super) fn check(&self) -> Result<(), Error> {
        limit(
            "weather.presets",
            self.presets.len(),
            super::read::MAX_WEATHER_PRESETS,
        )?;
        // Optional only in the world weather file (NQS-112, Q-1530); checked whenever present.
        if let Some([min, max]) = self.interval {
            nonnegative("weather.interval", min)?;
            finite("weather.interval", [max])?;
            require(min <= max, "weather.interval", "minimum exceeds maximum")?;
        }
        for (i, preset) in self.presets.iter().enumerate() {
            let path = format!("weather.presets[{i}]");
            require(
                preset.id != 0,
                &format!("{path}.id"),
                "expected a weather preset ID in 1..=255",
            )?;
            nonnegative(&format!("{path}.weight"), preset.weight)?;
            let [min, max] = preset.intensity;
            require(
                (0.0..=100.0).contains(&min) && (min..=100.0).contains(&max),
                &format!("{path}.intensity"),
                "expected 0 <= min <= max <= 100 percent",
            )?;
        }
        require(
            self.presets.iter().any(|preset| preset.weight > 0.0),
            "weather.presets",
            "expected at least one positive weight",
        )
    }
}

fn require(valid: bool, field: &str, message: &str) -> Result<(), Error> {
    if valid {
        Ok(())
    } else {
        Err(Error::Field {
            field: field.into(),
            message: message.into(),
        })
    }
}

fn limit(field: &str, len: usize, max: usize) -> Result<(), Error> {
    if len <= max {
        Ok(())
    } else {
        Err(Error::Field {
            field: field.into(),
            message: format!("{len} entries exceed the limit of {max}"),
        })
    }
}

fn unique<T: Ord>(seen: &mut BTreeSet<T>, id: T, field: &str) -> Result<(), Error> {
    require(seen.insert(id), field, "duplicate ID")
}

fn finite(field: &str, values: impl IntoIterator<Item = f32>) -> Result<(), Error> {
    require(
        values.into_iter().all(f32::is_finite),
        field,
        "expected finite numbers",
    )
}

fn nonnegative(field: &str, value: f32) -> Result<(), Error> {
    require(
        value.is_finite() && value >= 0.0,
        field,
        "expected a finite, nonnegative number",
    )
}

fn ordered_rect(field: &str, rect @ [min_x, min_z, max_x, max_z]: Rect) -> Result<(), Error> {
    finite(field, rect)?;
    require(
        min_x <= max_x && min_z <= max_z,
        field,
        "rectangle minimum exceeds maximum",
    )
}

fn asset(field: &str, id: Option<&str>, suffix: &str) -> Result<(), Error> {
    if let Some(id) = id
        && !(is_valid_asset_id(id) && id.ends_with(suffix))
    {
        return Err(Error::Field {
            field: field.into(),
            message: format!("expected a {suffix} asset ID"),
        });
    }
    Ok(())
}
