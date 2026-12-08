use crate::csb::{self, Csb, Reader, TagName, Writer};

use super::*;

const WATER_VERTEX_BYTES: usize = 32;
const WATER_HEADER_BYTES: usize = 33; // Fixed fields and two string lengths.
const NORMAL_BYTES: usize = 6;

/// Reads and validates version 1 terrain. Unknown CSB sections are skipped.
pub fn read(bytes: &[u8]) -> Result<Terrain, Error> {
    let file = Csb::parse(bytes, KIND_LETTER)?;
    if file.version() != FORMAT_VERSION {
        return Err(Error::Version(file.version()));
    }
    check_padding(&file, bytes)?;
    let header = read_header(file.require(*b"HEAD")?)?;
    let side = header.samples_per_side as usize;
    let count = side * side;
    let heights = records(file.require(*b"HGHT")?, count, 4, |r| Ok(r.f32()?))?;
    let normals = file
        .get(*b"NRML")
        .map(|section| {
            records(section, count, NORMAL_BYTES, |r| {
                Ok([r.i16()?, r.i16()?, r.i16()?])
            })
        })
        .transpose()?;
    let tiles = file.get(*b"TILE").map(read_tiles).transpose()?;
    let tile_count = tiles.as_ref().map_or(0, Vec::len);
    let cells = records(file.require(*b"CELL")?, (side - 1) * (side - 1), 8, |r| {
        read_cell(r, tile_count)
    })?;
    let colour_map = file
        .get(*b"CMAP")
        .map(|r| read_colour_map(r, header))
        .transpose()?;
    let light_map = file.get(*b"LMAP").map(read_light_map).transpose()?;
    let water = file.get(*b"WATR").map(read_water).transpose()?;
    Ok(Terrain {
        header,
        heights,
        normals,
        cells,
        tiles,
        colour_map,
        light_map,
        water,
    })
}

/// Validates a terrain asset without retaining the decoded data.
pub fn validate(bytes: &[u8]) -> Result<(), Error> {
    read(bytes).map(|_| ())
}

fn check_padding(file: &Csb<'_>, bytes: &[u8]) -> Result<(), Error> {
    // Csb has already checked these slices for bounds and overlap.
    let mut ranges: Vec<_> = file
        .sections()
        .filter(|(_, section)| !section.is_empty())
        .map(|(_, section)| (section.as_ptr().addr() - bytes.as_ptr().addr(), section.len()))
        .collect();
    ranges.sort_unstable();

    let mut end = csb::HEADER_LEN + file.sections().count() * csb::ENTRY_LEN;
    for (start, length) in ranges.into_iter().chain([(bytes.len(), 0)]) {
        if let Some(padding) = bytes.get(end..start) {
            Reader::new(*b"CSBT", padding).zeros(padding.len())?;
        }
        end = start + length;
    }
    Ok(())
}

fn read_header(mut r: Reader<'_>) -> Result<Header, Error> {
    let samples_per_side = r.u32()?;
    let cell_size = r.f32()?;
    let origin = r.f32s()?;
    let layer_blend = match r.u8()? {
        0 => LayerBlend::Add,
        1 => LayerBlend::Over,
        _ => return Err(r.error("invalid layer blend").into()),
    };
    let colour_map_double_inset = flag(&mut r)?;
    r.zeros(2)?;
    r.finish()?;
    let header = Header {
        samples_per_side,
        cell_size,
        origin,
        layer_blend,
        colour_map_double_inset,
    };
    header.check()?;
    Ok(header)
}

fn read_cell(r: &mut Reader<'_>, tiles: usize) -> Result<Cell, Error> {
    let cell = Cell {
        tiles: [r.u16()?, r.u16()?],
        orientations: [r.u8()?, r.u8()?],
        colour_map_cell: flag(r)?,
    };
    r.zeros(1)?;
    cell.check(tiles)?;
    Ok(cell)
}

fn flag(r: &mut Reader<'_>) -> Result<bool, Error> {
    match r.u8()? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(r.error("unknown flags").into()),
    }
}

fn asset(r: &mut Reader<'_>, allow_empty: bool) -> Result<String, Error> {
    let id = r.str()?;
    check_asset(r.tag(), id, allow_empty)?;
    Ok(id.to_owned())
}

fn read_tiles(mut r: Reader<'_>) -> Result<Vec<String>, Error> {
    let count = r.count_min(MAX_TILES, 2)?;
    records(r, count, 2, |r| asset(r, true))
}

fn read_colour_map(mut r: Reader<'_>, header: Header) -> Result<ColourMap, Error> {
    let patches_per_record = r.u16()?;
    let records_per_side = r.u16()?;
    let count = colour_records(header, patches_per_record, records_per_side)?;
    Ok(ColourMap {
        patches_per_record,
        records_per_side,
        records: records(r, count, 2, |r| asset(r, true))?,
    })
}

fn read_light_map(mut r: Reader<'_>) -> Result<LightMap, Error> {
    let map = LightMap {
        texture: asset(&mut r, false)?,
        texels_per_cell: r.u8()?,
        used_texels: r.u8()?,
        darkness: r.f32()?,
    };
    r.finish()?;
    map.check()?;
    Ok(map)
}

fn read_water(mut r: Reader<'_>) -> Result<Vec<WaterBody>, Error> {
    let count = r.count_min(MAX_WATER_BODIES, WATER_HEADER_BYTES + 4 * WATER_VERTEX_BYTES)?;
    records(r, count, WATER_HEADER_BYTES + 4 * WATER_VERTEX_BYTES, read_body)
}

fn read_body(r: &mut Reader<'_>) -> Result<WaterBody, Error> {
    let kind = match r.u8()? {
        0 => WaterKind::River,
        1 => WaterKind::Pond,
        _ => return Err(r.error("unknown water kind").into()),
    };
    let mut body = WaterBody {
        kind,
        columns: r.u16()?,
        rows: r.u16()?,
        texture: asset(r, false)?,
        caustics: asset(r, true)?,
        bounds: Sphere {
            centre: r.f32s()?,
            radius: r.f32()?,
        },
        ceiling: r.f32()?,
        ripple_limit: r.f32()?,
        vertices: Vec::new(),
    };
    body.check_header()?;
    let count = body.vertex_count()?;
    body.vertices = take_records(r, count, WATER_VERTEX_BYTES, read_water_vertex)?;
    Ok(body)
}

fn read_water_vertex(r: &mut Reader<'_>) -> Result<WaterVertex, Error> {
    let vertex = WaterVertex {
        position: r.f32s()?,
        colour: r.u32()?,
        uv: r.f32s()?,
        bob_offset: r.f32()?,
        bob_dir: r.i8()?,
    };
    r.zeros(3)?;
    vertex.check()?;
    Ok(vertex)
}

fn records<'a, T>(
    mut r: Reader<'a>,
    count: usize,
    min_bytes: usize,
    read: impl FnMut(&mut Reader<'a>) -> Result<T, Error>,
) -> Result<Vec<T>, Error> {
    let values = take_records(&mut r, count, min_bytes, read)?;
    r.finish()?;
    Ok(values)
}

fn take_records<'a, T>(
    r: &mut Reader<'a>,
    count: usize,
    min_bytes: usize,
    mut read: impl FnMut(&mut Reader<'a>) -> Result<T, Error>,
) -> Result<Vec<T>, Error> {
    if count > r.remaining() / min_bytes {
        return Err(r
            .error(format!(
                "{count} records of at least {min_bytes} bytes exceed section length"
            ))
            .into());
    }
    let mut values = Vec::new();
    values
        .try_reserve_exact(count)
        .map_err(|source| Error::Allocation {
            tag: TagName(r.tag()),
            source,
        })?;
    for _ in 0..count {
        values.push(read(r)?);
    }
    Ok(values)
}

/// Writes validated version 1 terrain in the section order defined by TER-010.
/// Callers authoring water grids supply vertices in TER-041 winding order.
pub fn write(terrain: &Terrain) -> Result<Vec<u8>, Error> {
    terrain.check()?;
    check_file_size(terrain)?;

    let Terrain {
        header,
        heights,
        normals,
        cells,
        tiles,
        colour_map,
        light_map,
        water,
    } = terrain;
    let mut section = Writer::section();
    section
        .u32(header.samples_per_side)
        .f32(header.cell_size)
        .f32s(&header.origin)
        .u8(header.layer_blend as u8)
        .u8(u8::from(header.colour_map_double_inset))
        .zeros(2);
    let mut file = Writer::new(KIND_LETTER, FORMAT_VERSION).push(*b"HEAD", section.finish());

    let mut section = Writer::section();
    section.f32s(heights);
    file = file.push(*b"HGHT", section.finish());
    if let Some(normals) = normals {
        let mut section = Writer::section();
        for &[x, y, z] in normals {
            section.i16(x).i16(y).i16(z);
        }
        file = file.push(*b"NRML", section.finish());
    }

    let mut section = Writer::section();
    for cell in cells {
        let [first, second] = cell.tiles;
        section
            .u16(first)
            .u16(second)
            .bytes(&cell.orientations)
            .u8(u8::from(cell.colour_map_cell))
            .zeros(1);
    }
    file = file.push(*b"CELL", section.finish());
    if let Some(tiles) = tiles {
        let mut section = Writer::section();
        section.u32(tiles.len() as u32);
        for id in tiles {
            section.str(id);
        }
        file = file.push(*b"TILE", section.finish());
    }
    if let Some(map) = colour_map {
        let mut section = Writer::section();
        section.u16(map.patches_per_record).u16(map.records_per_side);
        for id in &map.records {
            section.str(id);
        }
        file = file.push(*b"CMAP", section.finish());
    }
    if let Some(map) = light_map {
        let mut section = Writer::section();
        section
            .str(&map.texture)
            .u8(map.texels_per_cell)
            .u8(map.used_texels)
            .f32(map.darkness);
        file = file.push(*b"LMAP", section.finish());
    }
    if let Some(water) = water {
        let mut section = Writer::section();
        section.u32(water.len() as u32);
        for body in water {
            section
                .u8(body.kind as u8)
                .u16(body.columns)
                .u16(body.rows)
                .str(&body.texture)
                .str(&body.caustics)
                .f32s(&body.bounds.centre)
                .f32(body.bounds.radius)
                .f32(body.ceiling)
                .f32(body.ripple_limit);
            for vertex in &body.vertices {
                section
                    .f32s(&vertex.position)
                    .u32(vertex.colour)
                    .f32s(&vertex.uv)
                    .f32(vertex.bob_offset)
                    .i8(vertex.bob_dir)
                    .zeros(3);
            }
        }
        file = file.push(*b"WATR", section.finish());
    }
    Ok(file.finish())
}

/// Preflights wire lengths before building sections so CSB's u32 table entries cannot overflow.
fn check_file_size(terrain: &Terrain) -> Result<(), Error> {
    let strings = |ids: &[String]| ids.iter().map(|id| 2 + id.len() as u64).sum::<u64>();
    let lengths = [
        Some(20),
        Some(4 * terrain.heights.len() as u64),
        terrain
            .normals
            .as_ref()
            .map(|normals| NORMAL_BYTES as u64 * normals.len() as u64),
        Some(8 * terrain.cells.len() as u64),
        terrain.tiles.as_deref().map(|ids| 4 + strings(ids)),
        terrain.colour_map.as_ref().map(|map| 4 + strings(&map.records)),
        terrain.light_map.as_ref().map(|map| 8 + map.texture.len() as u64),
        terrain.water.as_ref().map(|water| {
            4 + water
                .iter()
                .map(|body| {
                    WATER_HEADER_BYTES as u64
                        + body.texture.len() as u64
                        + body.caustics.len() as u64
                        + WATER_VERTEX_BYTES as u64 * body.vertices.len() as u64
                })
                .sum::<u64>()
        }),
    ];
    let align = |size: u64| size.div_ceil(csb::ALIGN as u64) * csb::ALIGN as u64;
    let table = csb::HEADER_LEN + csb::ENTRY_LEN * lengths.iter().flatten().count();
    let size = align(table as u64) + lengths.into_iter().flatten().map(align).sum::<u64>();
    if size > u64::from(u32::MAX) || size > isize::MAX as u64 {
        return Err(Error::FileSize);
    }
    Ok(())
}
