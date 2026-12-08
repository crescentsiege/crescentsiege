use crate::csb::{Csb, Reader, Tag};

use super::*;

impl Zone {
    /// Reads and validates a version-1 CSB zone. Decoded quaternions are normalized.
    pub fn from_slice(bytes: &[u8]) -> Result<Self, Error> {
        let file = Csb::parse(bytes, KIND)?;
        if file.version() != FORMAT_VERSION {
            return Err(Error::Version(file.version()));
        }
        let header = section(file.require(*b"HEAD")?, read_header)?;
        header.validate()?;
        if file.get(*b"OBJS").is_some() {
            file.require(*b"SHAP")?;
        }
        let shapes = records(&file, *b"SHAP", MAX_OBJECTS, 2, |r| Ok(r.str()?.to_owned()))?;
        let objects = records(&file, *b"OBJS", MAX_OBJECTS, 68, read_object)?;
        let object_effects = records(&file, *b"OFXS", objects.len() as u32, 38, read_effect)?;
        let faces = records(&file, *b"FACE", MAX_FACES, 40, read_face)?;
        let grid = section(file.require(*b"GRID")?, |r| read_grid(r, &header, faces.len()))?;
        let arrival = if file.get(*b"XFAC").is_some() || file.get(*b"XGRD").is_some() {
            file.require(*b"XFAC")?;
            let faces = records(&file, *b"XFAC", MAX_FACES, 40, read_face)?;
            let lists = section(file.require(*b"XGRD")?, |r| {
                read_lists(r, &grid.cell_types, header.lists_per_cell(), faces.len())
            })?;
            Some(Arrival { faces, lists })
        } else {
            None
        };
        let areas = records(&file, *b"AREA", MAX_AREAS, 42, read_area)?;
        let (sound_sets, sound_areas) = file
            .get(*b"SOND")
            .map(|r| section(r, read_sound))
            .transpose()?
            .unwrap_or_default();
        let mut zone = Self {
            header,
            shapes,
            objects,
            object_effects,
            grid,
            faces,
            arrival,
            areas,
            sound_sets,
            sound_areas,
            lights: records(&file, *b"LGHT", MAX_LIGHTS, 76, read_light)?,
            flags: records(&file, *b"FLAG", MAX_FLAGS, 66, read_flag)?,
            birds: records(&file, *b"BIRD", MAX_BIRDS, 30, read_bird)?,
        };
        zone.validate()?;
        for object in &mut zone.objects {
            object.rotation = super::validate::normalized(object.rotation);
        }
        for effect in &mut zone.object_effects {
            effect.rotation = super::validate::normalized(effect.rotation);
        }
        for flag in &mut zone.flags {
            flag.rotation = super::validate::normalized(flag.rotation);
        }
        Ok(zone)
    }
}

fn section<T>(
    mut reader: Reader<'_>,
    read: impl FnOnce(&mut Reader<'_>) -> Result<T, Error>,
) -> Result<T, Error> {
    let result = read(&mut reader)?;
    reader.finish()?;
    Ok(result)
}

fn records<T>(
    file: &Csb<'_>,
    tag: Tag,
    max_count: u32,
    min_size: usize,
    mut read: impl FnMut(&mut Reader<'_>) -> Result<T, Error>,
) -> Result<Vec<T>, Error> {
    file.get(tag)
        .map(|r| section(r, |r| read_records(r, max_count, min_size, &mut read)))
        .unwrap_or_else(|| Ok(Vec::new()))
}

fn read_records<T>(
    r: &mut Reader<'_>,
    max_count: u32,
    min_size: usize,
    mut read: impl FnMut(&mut Reader<'_>) -> Result<T, Error>,
) -> Result<Vec<T>, Error> {
    let count = r.count_min(max_count, min_size)?;
    let mut items = Vec::with_capacity(count);
    for _ in 0..count {
        items.push(read(r)?);
    }
    Ok(items)
}

fn read_header(r: &mut Reader<'_>) -> Result<Header, Error> {
    let grid_origin = r.f32s()?;
    let sub_cell_size = r.f32()?;
    let sub_cells_per_cell = r.u8()?;
    r.zeros(3)?;
    let cells_x = r.u16()?;
    let cells_z = r.u16()?;
    let map_min = r.f32s()?;
    let map_max = r.f32s()?;
    let ray_top = r.f32()?;
    r.zeros(4)?;
    Ok(Header {
        grid_origin,
        sub_cell_size,
        sub_cells_per_cell,
        cells_x,
        cells_z,
        map_min,
        map_max,
        ray_top,
        terrain: r.str()?.to_owned(),
    })
}

fn read_object(r: &mut Reader<'_>) -> Result<Object, Error> {
    let shape = r.u32()?;
    let position = r.f32s()?;
    let rotation = r.f32s()?;
    let scale = r.f32s()?;
    let home_cell = [r.u16()?, r.u16()?];
    let bits = r.u32()?;
    if bits & !15 != 0 {
        return Err(r.error("unknown object flags").into());
    }
    let flags = ObjectFlags {
        movable: bits & 1 != 0,
        server_owned: bits & 2 != 0,
        never_culled: bits & 4 != 0,
        part_collision: bits & 8 != 0,
    };
    let event_id = r.u32()?;
    let event_kind = r.u16()?;
    let nation = r.u8()?;
    r.zeros(1)?;
    Ok(Object {
        shape,
        position,
        rotation,
        scale,
        home_cell,
        flags,
        event_id,
        event_kind,
        nation,
        link_id: r.u32()?,
        link_state: r.u32()?,
    })
}

fn read_effect(r: &mut Reader<'_>) -> Result<ObjectEffect, Error> {
    Ok(ObjectEffect {
        object: r.u32()?,
        effect: r.str()?.to_owned(),
        offset: r.f32s()?,
        scale: r.f32()?,
        rotation: r.f32s()?,
    })
}

fn read_face(r: &mut Reader<'_>) -> Result<Face, Error> {
    let vertices = [r.f32s()?, r.f32s()?, r.f32s()?];
    let flags = flags(r, 3)?;
    r.zeros(3)?;
    Ok(Face {
        vertices,
        wall: flags & 1 != 0,
        arrival: flags & 2 != 0,
    })
}

fn read_grid(r: &mut Reader<'_>, header: &Header, faces: usize) -> Result<Grid, Error> {
    let count = header.cell_count();
    let types = r.bytes(count)?;
    r.zeros(count.next_multiple_of(4) - count)?;
    let cell_types = types
        .iter()
        .map(|byte| match byte {
            0 => Ok(CellType::Absent),
            1 => Ok(CellType::Normal),
            2 => Ok(CellType::NoCamera),
            _ => Err(r.error(format!("unknown main-cell type {byte}"))),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let lists = read_lists(r, &cell_types, header.lists_per_cell(), faces)?;
    Ok(Grid { cell_types, lists })
}

fn read_lists(
    r: &mut Reader<'_>,
    cell_types: &[CellType],
    per_cell: usize,
    faces: usize,
) -> Result<GridLists, Error> {
    let count = active_lists(cell_types, per_cell);
    if count > r.remaining() / 4 {
        return Err(r
            .error(format!("truncated, expected {count} sub-cell lists"))
            .into());
    }
    let mut lists = GridLists::new(cell_types, per_cell);
    lists.ends.reserve_exact(count);
    for remaining_lists in (0..count).rev() {
        let len = r.count(MAX_LIST, 4)?;
        lists.check_list(len, r.tag())?;
        if (len + remaining_lists) * 4 > r.remaining() {
            return Err(r.error("truncated sub-cell lists").into());
        }
        for _ in 0..len {
            let index = r.u32()?;
            if index as usize >= faces {
                return Err(r.error(format!("face index {index} is out of range")).into());
            }
            lists.indices.push(index);
        }
        lists.ends.push(lists.indices.len() as u32);
    }
    Ok(lists)
}

fn flags(r: &mut Reader<'_>, mask: u8) -> Result<u8, Error> {
    let bits = r.u8()?;
    if bits & !mask != 0 {
        return Err(r.error(format!("unknown flag bits in {bits:#04x}")).into());
    }
    Ok(bits)
}

fn read_area(r: &mut Reader<'_>) -> Result<Area, Error> {
    let shape = r.u8()?;
    let action = match r.u8()? {
        0 => AreaAction::None,
        1 => AreaAction::Notice,
        2 => AreaAction::Chat,
        value => return Err(r.error(format!("unknown area action {value}")).into()),
    };
    let code = r.u16()?;
    let [a, b, c, d] = r.f32s()?;
    let shape = match shape {
        0 => AreaShape::Rectangle(Rect {
            min: [a, b],
            max: [c, d],
        }),
        1 if d == 0.0 => AreaShape::Circle {
            center: [a, b],
            radius: c,
        },
        1 => return Err(r.error("fourth circle coordinate must be zero").into()),
        _ => return Err(r.error(format!("unknown area shape {shape}")).into()),
    };
    let colour = r.u32()?;
    let timing = r.f32s()?;
    let keep_effect = flags(r, 1)? != 0;
    r.zeros(3)?;
    Ok(Area {
        shape,
        action,
        code,
        colour,
        timing,
        keep_effect,
        text: r.str()?.to_owned(),
    })
}

fn optional_asset(r: &mut Reader<'_>) -> Result<Option<String>, Error> {
    let asset = r.str()?;
    Ok((!asset.is_empty()).then(|| asset.to_owned()))
}

fn read_slots(r: &mut Reader<'_>) -> Result<[SoundSlot; 4], Error> {
    let mut slot = || {
        Ok::<_, Error>(SoundSlot {
            sound: optional_asset(r)?,
            interval: r.f32()?,
        })
    };
    Ok([slot()?, slot()?, slot()?, slot()?])
}

fn read_sound(r: &mut Reader<'_>) -> Result<(Vec<SoundSet>, Vec<SoundArea>), Error> {
    let sets = read_records(r, MAX_SOUND_SETS, 50, |r| {
        Ok(SoundSet {
            loops: read_slots(r)?,
            points: read_slots(r)?,
            music: optional_asset(r)?,
        })
    })?;
    let areas = read_records(r, MAX_AREAS, 20, |r| {
        let rect = Rect {
            min: r.f32s()?,
            max: r.f32s()?,
        };
        let set = r.u16()?;
        r.zeros(2)?;
        Ok(SoundArea { rect, set })
    })?;
    Ok((sets, areas))
}

fn read_light(r: &mut Reader<'_>) -> Result<Light, Error> {
    Ok(Light {
        position: r.f32s()?,
        diffuse: r.f32s()?,
        specular: r.f32s()?,
        ambient: r.f32s()?,
        range: r.f32()?,
        attenuation: r.f32s()?,
    })
}

fn read_flag(r: &mut Reader<'_>) -> Result<Flag, Error> {
    let position = r.f32s()?;
    let rotation = r.f32s()?;
    let scale = r.f32s()?;
    let texture = optional_asset(r)?;
    let divisions = r.u8()?;
    let emblem_slot = r.u8()?;
    let is_static = flags(r, 1)? != 0;
    r.zeros(1)?;
    Ok(Flag {
        position,
        rotation,
        scale,
        texture,
        divisions,
        emblem_slot,
        is_static,
        speed: r.f32()?,
        amplitude: r.f32()?,
        width: r.f32()?,
        height: r.f32()?,
        last_column_inset: r.f32()?,
    })
}

fn read_bird(r: &mut Reader<'_>) -> Result<Bird, Error> {
    Ok(Bird {
        shape: r.str()?.to_owned(),
        pivot: r.f32s()?,
        radius: r.f32()?,
        radius_y: r.f32()?,
        speed: r.f32()?,
        heading_offset: r.f32()?,
    })
}
