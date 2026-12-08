use crate::table::ids::{is_valid_asset_id, is_valid_string_id};

use super::*;

impl Header {
    pub(super) fn validate(&self) -> Result<(), Error> {
        let tag = *b"HEAD";
        finite(
            tag,
            "grid origin and ray top",
            self.grid_origin.into_iter().chain([self.ray_top]),
        )?;
        check(
            tag,
            (0.5..=64.0).contains(&self.sub_cell_size),
            "sub-cell size outside 0.5..=64",
        )?;
        check(
            tag,
            (1..=16).contains(&self.sub_cells_per_cell),
            "sub-cell divisions outside 1..=16",
        )?;
        check(
            tag,
            (1..=1024).contains(&self.cells_x) && (1..=1024).contains(&self.cells_z),
            "grid dimensions outside 1..=1024",
        )?;
        rect(
            tag,
            Rect {
                min: self.map_min,
                max: self.map_max,
            },
        )?;
        asset(tag, &self.terrain)
    }
}

impl Zone {
    /// Validates an in-memory zone before it is used or encoded.
    pub fn validate(&self) -> Result<(), Error> {
        self.header.validate()?;
        self.validate_objects()?;
        self.validate_grid()?;
        self.validate_areas()?;
        self.validate_scenery()
    }

    fn validate_objects(&self) -> Result<(), Error> {
        count(*b"SHAP", self.shapes.len(), MAX_OBJECTS)?;
        for shape in &self.shapes {
            asset(*b"SHAP", shape)?;
        }
        let tag = *b"OBJS";
        count(tag, self.objects.len(), MAX_OBJECTS)?;
        for (index, object) in self.objects.iter().enumerate() {
            if object.shape as usize >= self.shapes.len() {
                return Err(invalid(
                    tag,
                    format!("object {index} shape index is out of range"),
                ));
            }
            let cell = self.header.cell_index(object.home_cell);
            if !matches!(
                cell.and_then(|i| self.grid.cell_types.get(i)),
                Some(CellType::Normal | CellType::NoCamera)
            ) {
                return Err(invalid(
                    tag,
                    format!("object {index} home cell is absent or out of range"),
                ));
            }
            finite(tag, "object position", object.position)?;
            quat(tag, object.rotation)?;
            positive(tag, "object scale", object.scale)?;
        }
        let tag = *b"OFXS";
        count(tag, self.object_effects.len(), self.objects.len() as u32)?;
        let mut last = None;
        for effect in &self.object_effects {
            check(
                tag,
                (effect.object as usize) < self.objects.len(),
                "object index is out of range",
            )?;
            check(
                tag,
                last.is_none_or(|i| i < effect.object),
                "object indices must be strictly increasing",
            )?;
            last = Some(effect.object);
            asset(tag, &effect.effect)?;
            finite(tag, "effect offset", effect.offset)?;
            positive(tag, "effect scale", [effect.scale])?;
            quat(tag, effect.rotation)?;
        }
        Ok(())
    }

    fn validate_grid(&self) -> Result<(), Error> {
        let cells = &self.grid.cell_types;
        let per_cell = self.header.lists_per_cell();
        check(
            *b"GRID",
            cells.len() == self.header.cell_count(),
            "wrong number of main cells",
        )?;
        faces(*b"FACE", &self.faces)?;
        self.grid
            .lists
            .validate(*b"GRID", cells, per_cell, self.faces.len())?;
        if let Some(arrival) = &self.arrival {
            faces(*b"XFAC", &arrival.faces)?;
            arrival
                .lists
                .validate(*b"XGRD", cells, per_cell, arrival.faces.len())?;
        }
        Ok(())
    }

    fn validate_areas(&self) -> Result<(), Error> {
        let tag = *b"AREA";
        count(tag, self.areas.len(), MAX_AREAS)?;
        for area in &self.areas {
            match area.shape {
                AreaShape::Rectangle(bounds) => rect(tag, bounds)?,
                AreaShape::Circle { center, radius } => {
                    finite(tag, "circle centre", center)?;
                    nonnegative(tag, "circle radius", [radius])?;
                }
            }
            nonnegative(tag, "area timing", area.timing)?;
            check(
                tag,
                area.text.is_empty() || is_valid_string_id(&area.text),
                "invalid area text ID",
            )?;
        }
        let tag = *b"SOND";
        count(tag, self.sound_sets.len(), MAX_SOUND_SETS)?;
        count(tag, self.sound_areas.len(), MAX_AREAS)?;
        for set in &self.sound_sets {
            for slot in set.loops.iter().chain(&set.points) {
                optional_asset(tag, &slot.sound)?;
                nonnegative(tag, "sound interval", [slot.interval])?;
            }
            optional_asset(tag, &set.music)?;
        }
        for area in &self.sound_areas {
            rect(tag, area.rect)?;
            check(
                tag,
                usize::from(area.set) < self.sound_sets.len(),
                "sound set index is out of range",
            )?;
        }
        Ok(())
    }

    fn validate_scenery(&self) -> Result<(), Error> {
        let tag = *b"LGHT";
        count(tag, self.lights.len(), MAX_LIGHTS)?;
        for light in &self.lights {
            finite(tag, "light position", light.position)?;
            finite(tag, "light attenuation", light.attenuation)?;
            check(
                tag,
                light
                    .diffuse
                    .into_iter()
                    .chain(light.specular)
                    .chain(light.ambient)
                    .all(|v| (0.0..=1.0).contains(&v)),
                "light colour components outside 0..=1",
            )?;
            positive(tag, "light range", [light.range])?;
        }
        let tag = *b"FLAG";
        count(tag, self.flags.len(), MAX_FLAGS)?;
        for flag in &self.flags {
            finite(
                tag,
                "flag position, scale, speed and amplitude",
                flag.position
                    .into_iter()
                    .chain(flag.scale)
                    .chain([flag.speed, flag.amplitude]),
            )?;
            quat(tag, flag.rotation)?;
            optional_asset(tag, &flag.texture)?;
            check(
                tag,
                (1..=64).contains(&flag.divisions),
                "flag divisions outside 1..=64",
            )?;
            positive(tag, "flag width and height", [flag.width, flag.height])?;
            check(
                tag,
                (0.0..=0.5).contains(&flag.last_column_inset),
                "last column inset outside 0..=0.5",
            )?;
        }
        let tag = *b"BIRD";
        count(tag, self.birds.len(), MAX_BIRDS)?;
        for bird in &self.birds {
            asset(tag, &bird.shape)?;
            finite(
                tag,
                "bird pivot, speed and heading",
                bird.pivot.into_iter().chain([bird.speed, bird.heading_offset]),
            )?;
            positive(tag, "bird radius", [bird.radius])?;
            nonnegative(tag, "bird vertical radius", [bird.radius_y])?;
        }
        Ok(())
    }
}

impl GridLists {
    fn validate(&self, tag: Tag, cells: &[CellType], per_cell: usize, faces: usize) -> Result<(), Error> {
        let mut next = 0;
        check(
            tag,
            self.lists_per_cell == per_cell
                && self.cell_starts.len() == cells.len()
                && cells.iter().zip(&self.cell_starts).all(|(kind, &start)| {
                    if *kind == CellType::Absent {
                        start == u32::MAX
                    } else {
                        let matches = start as usize == next;
                        next += per_cell;
                        matches
                    }
                })
                && next == self.ends.len(),
            "sub-cell lists do not match GRID cell types and divisions",
        )?;
        if let Some(index) = self.indices.iter().find(|&&i| i as usize >= faces) {
            return Err(invalid(tag, format!("face index {index} is out of range")));
        }
        Ok(())
    }
}

fn faces(tag: Tag, faces: &[Face]) -> Result<(), Error> {
    count(tag, faces.len(), MAX_FACES)?;
    for face in faces {
        finite(tag, "face vertices", face.vertices.into_iter().flatten())?;
    }
    Ok(())
}

fn count(tag: Tag, len: usize, max: u32) -> Result<(), Error> {
    if len > max as usize {
        return Err(invalid(tag, format!("count {len} exceeds the limit {max}")));
    }
    Ok(())
}

fn check(tag: Tag, condition: bool, message: &'static str) -> Result<(), Error> {
    if !condition {
        return Err(invalid(tag, message));
    }
    Ok(())
}

fn asset(tag: Tag, value: &str) -> Result<(), Error> {
    if !is_valid_asset_id(value) {
        return Err(invalid(tag, "invalid asset ID"));
    }
    Ok(())
}

fn optional_asset(tag: Tag, value: &Option<String>) -> Result<(), Error> {
    if let Some(value) = value {
        asset(tag, value)?;
    }
    Ok(())
}

fn finite(tag: Tag, name: &str, values: impl IntoIterator<Item = f32>) -> Result<(), Error> {
    if !values.into_iter().all(f32::is_finite) {
        return Err(invalid(tag, format!("{name} must be finite")));
    }
    Ok(())
}

fn nonnegative(tag: Tag, name: &str, values: impl IntoIterator<Item = f32>) -> Result<(), Error> {
    if !values.into_iter().all(|v| v.is_finite() && v >= 0.0) {
        return Err(invalid(tag, format!("{name} must be finite and nonnegative")));
    }
    Ok(())
}

fn positive(tag: Tag, name: &str, values: impl IntoIterator<Item = f32>) -> Result<(), Error> {
    if !values.into_iter().all(|v| v.is_finite() && v > 0.0) {
        return Err(invalid(tag, format!("{name} must be finite and positive")));
    }
    Ok(())
}

fn rect(tag: Tag, rect: Rect) -> Result<(), Error> {
    finite(tag, "rectangle bounds", rect.min.into_iter().chain(rect.max))?;
    check(
        tag,
        rect.min.into_iter().zip(rect.max).all(|(a, b)| a <= b),
        "inverted rectangle",
    )
}

fn length(q: [f32; 4]) -> f64 {
    q.into_iter().map(|v| f64::from(v).powi(2)).sum::<f64>().sqrt()
}

fn quat(tag: Tag, q: [f32; 4]) -> Result<(), Error> {
    check(
        tag,
        (0.999..=1.001).contains(&length(q)),
        "quaternion length outside 1 ± 1e-3",
    )
}

pub(super) fn normalized(q: [f32; 4]) -> [f32; 4] {
    let length = length(q);
    q.map(|v| (f64::from(v) / length) as f32)
}
