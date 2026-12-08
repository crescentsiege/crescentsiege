use crate::csb::{SectionWriter, Tag, Writer};

use super::*;

impl Zone {
    /// Writes a validated zone with sections in spec order. Empty optional sections are omitted,
    /// except that an explicitly supplied arrival grid always emits both XFAC and XGRD.
    pub fn to_bytes(&self) -> Result<Vec<u8>, Error> {
        self.validate()?;
        let mut w = Writer::new(KIND, FORMAT_VERSION).push(*b"HEAD", write_header(&self.header));
        w = records(w, *b"SHAP", &self.shapes, |w, shape| {
            w.str(shape);
        });
        w = records(w, *b"OBJS", &self.objects, write_object);
        w = records(w, *b"OFXS", &self.object_effects, |w, effect| {
            w.u32(effect.object)
                .str(&effect.effect)
                .f32s(&effect.offset)
                .f32(effect.scale)
                .f32s(&effect.rotation);
        });
        let mut grid = Writer::section();
        for &kind in &self.grid.cell_types {
            grid.u8(kind as u8);
        }
        grid.zeros(grid.len().next_multiple_of(4) - grid.len());
        write_lists(&mut grid, &self.grid.lists);
        w = w.push(*b"GRID", grid.finish());
        w = records(w, *b"FACE", &self.faces, write_face);
        if let Some(arrival) = &self.arrival {
            let mut faces = Writer::section();
            write_records(&mut faces, &arrival.faces, write_face);
            let mut grid = Writer::section();
            write_lists(&mut grid, &arrival.lists);
            w = w.push(*b"XFAC", faces.finish()).push(*b"XGRD", grid.finish());
        }
        w = records(w, *b"AREA", &self.areas, write_area);
        if !self.sound_sets.is_empty() || !self.sound_areas.is_empty() {
            let mut sound = Writer::section();
            write_records(&mut sound, &self.sound_sets, |w, set| {
                for slot in set.loops.iter().chain(&set.points) {
                    w.str(slot.sound.as_deref().unwrap_or_default())
                        .f32(slot.interval);
                }
                w.str(set.music.as_deref().unwrap_or_default());
            });
            write_records(&mut sound, &self.sound_areas, |w, area| {
                w.f32s(&area.rect.min).f32s(&area.rect.max).u16(area.set).zeros(2);
            });
            w = w.push(*b"SOND", sound.finish());
        }
        w = records(w, *b"LGHT", &self.lights, |w, light| {
            w.f32s(&light.position)
                .f32s(&light.diffuse)
                .f32s(&light.specular)
                .f32s(&light.ambient)
                .f32(light.range)
                .f32s(&light.attenuation);
        });
        w = records(w, *b"FLAG", &self.flags, |w, flag| {
            w.f32s(&flag.position)
                .f32s(&flag.rotation)
                .f32s(&flag.scale)
                .str(flag.texture.as_deref().unwrap_or_default())
                .u8(flag.divisions)
                .u8(flag.emblem_slot)
                .u8(u8::from(flag.is_static))
                .zeros(1)
                .f32(flag.speed)
                .f32(flag.amplitude)
                .f32(flag.width)
                .f32(flag.height)
                .f32(flag.last_column_inset);
        });
        w = records(w, *b"BIRD", &self.birds, |w, bird| {
            w.str(&bird.shape)
                .f32s(&bird.pivot)
                .f32(bird.radius)
                .f32(bird.radius_y)
                .f32(bird.speed)
                .f32(bird.heading_offset);
        });
        Ok(w.finish())
    }
}

fn records<T>(w: Writer, tag: Tag, items: &[T], record: impl FnMut(&mut SectionWriter, &T)) -> Writer {
    if items.is_empty() {
        return w;
    }
    let mut section = Writer::section();
    write_records(&mut section, items, record);
    w.push(tag, section.finish())
}

fn write_records<T>(w: &mut SectionWriter, items: &[T], mut record: impl FnMut(&mut SectionWriter, &T)) {
    w.u32(items.len() as u32);
    for item in items {
        record(w, item);
    }
}

fn write_header(h: &Header) -> Vec<u8> {
    let mut w = Writer::section();
    w.f32s(&h.grid_origin)
        .f32(h.sub_cell_size)
        .u8(h.sub_cells_per_cell)
        .zeros(3)
        .u16(h.cells_x)
        .u16(h.cells_z)
        .f32s(&h.map_min)
        .f32s(&h.map_max)
        .f32(h.ray_top)
        .zeros(4)
        .str(&h.terrain);
    w.finish()
}

fn write_object(w: &mut SectionWriter, object: &Object) {
    let [a, b] = object.home_cell;
    let ObjectFlags {
        movable,
        server_owned,
        never_culled,
        part_collision,
    } = object.flags;
    let bits = u32::from(movable)
        | (u32::from(server_owned) << 1)
        | (u32::from(never_culled) << 2)
        | (u32::from(part_collision) << 3);
    w.u32(object.shape)
        .f32s(&object.position)
        .f32s(&object.rotation)
        .f32s(&object.scale)
        .u16(a)
        .u16(b)
        .u32(bits)
        .u32(object.event_id)
        .u16(object.event_kind)
        .u8(object.nation)
        .zeros(1)
        .u32(object.link_id)
        .u32(object.link_state);
}

fn write_face(w: &mut SectionWriter, face: &Face) {
    for vertex in &face.vertices {
        w.f32s(vertex);
    }
    w.u8(u8::from(face.wall) | (u8::from(face.arrival) << 1)).zeros(3);
}

fn write_lists(w: &mut SectionWriter, lists: &GridLists) {
    for list in lists.iter() {
        w.u32(list.len() as u32);
        for &index in list {
            w.u32(index);
        }
    }
}

fn write_area(w: &mut SectionWriter, area: &Area) {
    let (shape, geometry) = match area.shape {
        AreaShape::Rectangle(Rect {
            min: [x0, z0],
            max: [x1, z1],
        }) => (0, [x0, z0, x1, z1]),
        AreaShape::Circle {
            center: [x, z],
            radius,
        } => (1, [x, z, radius, 0.0]),
    };
    w.u8(shape)
        .u8(area.action as u8)
        .u16(area.code)
        .f32s(&geometry)
        .u32(area.colour)
        .f32s(&area.timing)
        .u8(u8::from(area.keep_effect))
        .zeros(3)
        .str(&area.text);
}
