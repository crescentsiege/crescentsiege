//! Compile FXF-040 to FXF-045 source tables to the shared effect model and writer.

use std::{collections::BTreeMap, fmt::Display, ops::RangeInclusive, path::Path, str};

use cs_formats::{
    effect::{
        self, BillboardMode, BillboardPart, Effect, EffectPart, EmitKind, FaceCamera, GroundPart, MeshPart,
        PartCommon, PartKind, ParticlePart,
    },
    mesh::{Address, BlendFactor, SortGroup},
};
use cs_pack_core::{AssetId, AssetIdError, shown};
use toml::{
    Spanned,
    de::{DeTable, DeValue},
};

const TIME: RangeInclusive<f64> = 0.0..=3600.0;
const SIZE: RangeInclusive<f64> = 0.0..=1000.0;
const MOTION: RangeInclusive<f64> = -1000.0..=1000.0;
const POSITION: RangeInclusive<f64> = -10000.0..=10000.0;
const DISTANCE: RangeInclusive<f64> = 0.0..=10000.0;
const MATRIX: RangeInclusive<f64> = -16.0..=16.0;
const MAX_PARTS: usize = 32;
const MAX_FRAMES: usize = 256;
const MAX_KEYS: usize = 256;

pub(super) fn compiled_id(source: &AssetId) -> Result<Option<AssetId>, AssetIdError> {
    source
        .as_str()
        .strip_suffix(effect::SOURCE_SUFFIX)
        .map(|stem| format!("{stem}{}", effect::BUNDLE_SUFFIX).parse())
        .transpose()
}

type BuildResult<T> = Result<T, Box<dyn std::error::Error>>;

pub(super) fn compile(path: &Path, bytes: &[u8]) -> BuildResult<(Vec<u8>, ReferenceLocations)> {
    let text = str::from_utf8(bytes).map_err(|error| {
        let line = line_breaks(bytes)
            .take_while(|&at| at < error.valid_up_to())
            .count()
            + 1;
        format!("{}:{line}: document: {error}", shown(path))
    })?;
    let line = |offset| line_breaks(bytes).take_while(|&at| at < offset).count() + 1;
    let doc = DeTable::parse(text).map_err(|error| {
        let offset = error.span().map_or(0, |span| span.start);
        format!("{}:{}: document: {error}", shown(path), line(offset))
    })?;
    let mut root = Table::new(doc.get_ref(), Site::root());
    let mut references = BTreeMap::new();
    let (effect, parts) =
        parse(&mut root, &mut references).map_err(|error| error.site.report(path, line, error.message))?;
    let compiled = effect::write(&effect).map_err(|error| {
        let site = match &error {
            effect::Error::Part { index, .. } => parts.get(*index).unwrap_or(&root.site),
            _ => &root.site,
        };
        site.report(path, line, error)
    })?;
    Ok((compiled, ReferenceLocations::new(bytes, references)))
}

fn line_breaks(bytes: &[u8]) -> impl Iterator<Item = usize> {
    bytes
        .iter()
        .enumerate()
        .filter_map(|(index, &byte)| (byte == b'\n').then_some(index))
}

/// Source coordinates for the checks that need the rest of the package's compiled bytes.
#[derive(Debug)]
pub(super) struct ReferenceLocations(BTreeMap<String, (usize, String)>);

impl ReferenceLocations {
    fn new(bytes: &[u8], sites: BTreeMap<String, Site>) -> Self {
        let mut sites: Vec<_> = sites.into_iter().collect();
        sites.sort_unstable_by_key(|(_, site)| site.offset);
        let mut breaks = line_breaks(bytes).peekable();
        let mut line = 1;
        Self(
            sites
                .into_iter()
                .map(|(key, site)| {
                    while breaks.next_if(|&at| at < site.offset).is_some() {
                        line += 1;
                    }
                    (key, (line, site.key))
                })
                .collect(),
        )
    }

    pub(super) fn validate<'a>(
        &self,
        path: &Path,
        bytes: &[u8],
        resolve: impl FnMut(&str) -> Option<effect::Asset<'a>>,
    ) -> BuildResult<()> {
        effect::validate_with_refs(bytes, effect::ReferenceScope::Package, resolve).map_err(|error| {
            if let effect::Error::Reference(reference) = &error {
                let site = self.0.get(&reference.key).or_else(|| {
                    // All frames expanded from a pattern share one source location.
                    let (key, _) = reference.key.rsplit_once('[')?;
                    self.0.get(key)
                });
                if let Some((line, key)) = site {
                    return format!(
                        "{}:{line}: {key}: {:?} {}",
                        shown(path),
                        reference.id,
                        reference.reason
                    )
                    .into();
                }
            }
            format!("{}:1: document: {error}", shown(path)).into()
        })
    }
}

fn parse(root: &mut Table<'_, '_>, references: &mut BTreeMap<String, Site>) -> Parsed<(Effect, Vec<Site>)> {
    let life = root.number("life", TIME)?;
    let speed = root.number("speed", SIZE)?;
    let forward = root.choice("forward", 1, &[("+z", 1), ("-z", -1)])?;
    let mut flags = bit(root.flag("scale_by_target", false)?, 0);
    let mut shake_delay = 0.0;
    if let Some(shake) = root.take("shake") {
        let mut shake = shake.table()?;
        shake_delay = shake.number("delay", 0.0..=60.0)?;
        shake.finish()?;
        flags |= 1 << 1;
    }

    let mut parts = Vec::new();
    let mut part_sites = Vec::new();
    if let Some(array) = root.take("part") {
        for (index, value) in array.array(0..=MAX_PARTS)?.iter().enumerate() {
            let mut table = array.element(index, value).table()?;
            // A record can exceed its wire length limit only through its frame list.
            part_sites.push(table.field_site("frames"));
            parts.push(part(&mut table, references)?);
        }
    }
    root.finish()?;
    Ok((
        Effect {
            life,
            speed,
            shake_delay,
            forward,
            flags,
            parts,
        },
        part_sites,
    ))
}

fn part(t: &mut Table<'_, '_>, references: &mut BTreeMap<String, Site>) -> Parsed<EffectPart> {
    let kind = t.required("kind")?;
    let kind_name = kind.string()?;
    let mut block = t.subtable(kind_name)?;
    let part_kind = match kind_name {
        "particle" => PartKind::Particle(particle(&mut block, &t.site, references)?),
        "billboard" => PartKind::Billboard(billboard(&mut block)?),
        "mesh" => PartKind::Mesh(mesh(&mut block, &t.site, references)?),
        "ground" => PartKind::Ground(ground(&mut block)?),
        _ => return Err(kind.site.error(format!("unknown part kind {kind_name:?}"))),
    };
    block.finish()?;

    let (enabled, src_factor, dst_factor) = match t.take("blend") {
        Some(blend) => blend_factors(&blend)?,
        None => (true, BlendFactor::SrcAlpha, BlendFactor::One),
    };
    let address = t.choice(
        "address",
        Address::Wrap,
        &[("wrap", Address::Wrap), ("clamp", Address::Clamp)],
    )?;
    let sort_group = t.choice(
        "sort_group",
        SortGroup::Normal,
        &[("first", SortGroup::First), ("normal", SortGroup::Normal)],
    )?;
    let state = bit(enabled, 0)
        | bit(t.flag("two_sided", true)?, 1)
        | bit(t.flag("lit", false)?, 2)
        | bit(!t.flag("depth_test", true)?, 3)
        | bit(!t.flag("depth_write", false)?, 4)
        | bit(t.flag("fog", false)?, 5)
        | bit(address == Address::Clamp, 6)
        | bit(sort_group == SortGroup::First, 7);

    let frames = if let Some(field) = t.take("frames") {
        let frames = frames(&field, references)?;
        if matches!(part_kind, PartKind::Mesh(_)) && !frames.is_empty() {
            return Err(field.site.error("mesh parts must have zero frames"));
        }
        frames
    } else {
        Vec::new()
    };
    let common = PartCommon {
        state,
        src_factor,
        dst_factor,
        start_time: t.number("start_time", TIME)?,
        life: t.number("life", TIME)?,
        fade_in: t.number("fade_in", TIME)?,
        fade_out: t.number("fade_out", TIME)?,
        hide_time: t.number("hide_time", TIME)?,
        show_time: t.number("show_time", TIME)?,
        offset: t.vector("offset", [0.0; 3], POSITION)?,
        velocity: t.vector("velocity", [0.0; 3], POSITION)?,
        acceleration: t.vector("acceleration", [0.0; 3], POSITION)?,
        spin: t.vector("spin", [0.0; 3], MOTION)?,
        frame_rate: t.number("frame_rate", SIZE)?,
        frame_flags: bit(t.flag("loop_frames", false)?, 0),
        frames,
    };
    t.finish()?;
    Ok(EffectPart {
        common,
        kind: part_kind,
    })
}

fn bit(enabled: bool, index: u32) -> u8 {
    u8::from(enabled) << index
}

fn blend_factors(field: &Field<'_, '_>) -> Parsed<(bool, BlendFactor, BlendFactor)> {
    if matches!(field.value.get_ref(), DeValue::String(name) if name == "opaque") {
        return Ok((false, BlendFactor::SrcAlpha, BlendFactor::One));
    }
    let [src, dst] = field.array(2..=2)? else {
        return Err(field.site.error("expected a pair of blend factors"));
    };
    let factor = |index, value| {
        let item = field.element(index, value);
        BlendFactor::from_name(item.string()?).ok_or_else(|| item.site.error("unknown MESH-020 blend factor"))
    };
    Ok((true, factor(0, src)?, factor(1, dst)?))
}

fn particle(
    t: &mut Table<'_, '_>,
    part: &Site,
    references: &mut BTreeMap<String, Site>,
) -> Parsed<ParticlePart> {
    let emit_kind = t.choice(
        "emit",
        EmitKind::None,
        &[
            ("none", EmitKind::None),
            ("spread", EmitKind::Spread),
            ("gather", EmitKind::Gather),
        ],
    )?;
    let max_particles = t.required("max_particles")?.integer(1..=1024)?;
    let burst = match t.take("burst") {
        Some(field) => field.integer(u16::from(emit_kind != EmitKind::None)..=1024)?,
        None if emit_kind == EmitKind::None => 0,
        None => {
            return Err(t
                .site
                .child("burst", t.site.offset)
                .error("required for spread or gather"));
        }
    };
    let emitter_shape = t
        .take("emitter_shape")
        .map(|field| {
            let shape = field.optional_asset()?;
            if shape.is_some() {
                references.insert(part.child("emitter_shape", 0).key, field.site);
            }
            Ok(shape)
        })
        .transpose()?
        .flatten();

    Ok(ParticlePart {
        max_particles,
        burst,
        emit_kind,
        flags: bit(t.flag("no_thinning", false)?, 0) | bit(t.flag("upright", false)?, 1),
        size_min: t.number("size_min", SIZE)?,
        size_max: t.number("size_max", SIZE)?,
        life_min: t.number("life_min", TIME)?,
        life_max: t.number("life_max", TIME)?,
        box_min: t.vector("box_min", [0.0; 3], POSITION)?,
        box_max: t.vector("box_max", [0.0; 3], POSITION)?,
        emit_interval: t.number("emit_interval", TIME)?,
        spread: t.number("spread", 0.0..=360.0)?,
        gather_point: t.vector("gather_point", [0.0; 3], POSITION)?,
        emit_direction: t.vector("emit_direction", [0.0; 3], POSITION)?,
        speed: t.number("speed", MOTION)?,
        particle_spin: t.number("particle_spin", MOTION)?,
        gravity: t.number("gravity", MOTION)?,
        texture_spin: t.number("texture_spin", MOTION)?,
        grow: t.vector("grow", [0.0; 2], MOTION)?,
        keys: t
            .take("keys")
            .map(|field| colour_keys(&field))
            .transpose()?
            .unwrap_or_default(),
        emitter_shape,
        emitter_rate: t.number("emitter_rate", SIZE)?,
        thin_near: t.number("thin_near", DISTANCE)?,
        thin_far: t.number("thin_far", DISTANCE)?,
    })
}

fn billboard(t: &mut Table<'_, '_>) -> Parsed<BillboardPart> {
    const IDENTITY: [f32; 9] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
    let orientation = if let Some(euler) = t.take("orientation_euler") {
        if t.take("orientation").is_some() {
            return Err(euler.site.error("choose orientation_euler or orientation"));
        }
        euler_orientation(euler.fixed(|field| field.number(f64::MIN..=f64::MAX))?)
    } else {
        t.vector("orientation", IDENTITY, MATRIX)?
    };
    Ok(BillboardPart {
        board_count: t.required("board_count")?.integer(1..=16)?,
        mode: t.choice(
            "mode",
            BillboardMode::Facing,
            &[
                ("facing", BillboardMode::Facing),
                ("upright", BillboardMode::Upright),
                ("screen", BillboardMode::Screen),
            ],
        )?,
        flags: bit(t.flag("on_ground", false)?, 0),
        width: t.number("width", SIZE)?,
        height: t.number("height", SIZE)?,
        // Q-2314: a negative pull moves the quad away from the camera.
        camera_pull: t.number("camera_pull", MOTION)?,
        grow: t.vector("grow", [0.0; 2], MOTION)?,
        grow_acceleration: t.vector("grow_acceleration", [0.0; 2], MOTION)?,
        orientation,
        turn_rate: t.number("turn_rate", MOTION)?,
        turn_axis: t.vector("turn_axis", [0.0; 3], MATRIX)?,
    })
}

fn euler_orientation([x, y, z]: [f64; 3]) -> [f32; 9] {
    // Use the same trig implementation on every build host (ARCH-031).
    let (sx, cx) = libm::sincos(x);
    let (sy, cy) = libm::sincos(y);
    let (sz, cz) = libm::sincos(z);
    // Rz * Ry * Rx, in column-major order (FXR-003).
    [
        cz * cy,
        sz * cy,
        -sy,
        cz * sy * sx - sz * cx,
        sz * sy * sx + cz * cx,
        cy * sx,
        cz * sy * cx + sz * sx,
        sz * sy * cx - cz * sx,
        cy * cx,
    ]
    .map(as_f32)
}

fn mesh(t: &mut Table<'_, '_>, part: &Site, references: &mut BTreeMap<String, Site>) -> Parsed<MeshPart> {
    let field = t.required("shape")?;
    let id = field.string()?;
    let shape = asset_id(id, &field.site)?;
    references.insert(part.child("shape", 0).key, field.site);
    Ok(MeshPart {
        shape,
        shape_rate: t.number("shape_rate", SIZE)?,
        flags: bit(t.flag("loop_shape", false)?, 0) | bit(t.flag("blink_fade", false)?, 1),
        face_camera: t.choice(
            "face_camera",
            FaceCamera::None,
            &[
                ("none", FaceCamera::None),
                ("front", FaceCamera::Front),
                ("back", FaceCamera::Back),
            ],
        )?,
        uv_scroll: t.vector("uv_scroll", [0.0; 2], MOTION)?,
        base_scale: t.vector("base_scale", [0.0; 3], SIZE)?,
        grow: t.vector("grow", [0.0; 3], MOTION)?,
        grow_acceleration: t.vector("grow_acceleration", [0.0; 3], MOTION)?,
    })
}

fn ground(t: &mut Table<'_, '_>) -> Parsed<GroundPart> {
    Ok(GroundPart {
        size: t.vector("size", [0.0; 2], SIZE)?,
        grow: t.vector("grow", [0.0; 2], MOTION)?,
        lift: t.number("lift", -100.0..=100.0)?,
        flags: bit(t.flag("on_objects", false)?, 0),
    })
}

fn frames(field: &Field<'_, '_>, references: &mut BTreeMap<String, Site>) -> Parsed<Vec<Option<String>>> {
    if let DeValue::Table(_) = field.value.get_ref() {
        let mut table = field.table()?;
        let pattern = table.required("pattern")?;
        let count = table.required("count")?.integer(0..=MAX_FRAMES)?;
        table.finish()?;
        let name = pattern.string()?;
        let (prefix, run) = name
            .split_once('#')
            .ok_or_else(|| pattern.site.error("expected one run of # characters"))?;
        let rest = run.trim_start_matches('#');
        let width = run.len() - rest.len() + 1;
        if rest.contains('#') {
            return Err(pattern.site.error("expected one run of # characters"));
        }
        if name.len() > AssetId::MAX_BYTES {
            return Err(pattern.site.error("frame IDs exceed the PKG-010 length limit"));
        }
        if count.saturating_sub(1).to_string().len() > width {
            return Err(pattern
                .site
                .error("the # run is too short for the last frame index"));
        }

        let expand = |index| asset_id(&format!("{prefix}{index:0width$}{rest}"), &pattern.site);
        let frames = if count == 0 {
            expand(0)?;
            Vec::new()
        } else {
            (0..count)
                .map(|index| expand(index).map(Some))
                .collect::<Parsed<_>>()?
        };
        references.insert(field.site.key.clone(), pattern.site);
        Ok(frames)
    } else {
        field
            .array(0..=MAX_FRAMES)?
            .iter()
            .enumerate()
            .map(|(index, value)| {
                let frame = field.element(index, value);
                let id = frame.optional_asset()?;
                if id.is_some() {
                    references.insert(frame.site.key.clone(), frame.site);
                }
                Ok(id)
            })
            .collect()
    }
}

type Colour = [u8; 4];

fn colour_keys(field: &Field<'_, '_>) -> Parsed<Vec<Colour>> {
    if let DeValue::Table(_) = field.value.get_ref() {
        let mut table = field.table()?;
        let stops = table.required("stops")?;
        let count = table
            .take("count")
            .map_or(Ok(100), |count| count.integer(1..=MAX_KEYS))?;
        table.finish()?;
        let mut points = Vec::new();
        for (index, value) in stops.array(1..=usize::MAX)?.iter().enumerate() {
            let stop = stops.element(index, value);
            let [time, colour] = stop.array(2..=2)? else {
                return Err(stop.site.error("expected a time and a colour"));
            };
            let time = stop.element(0, time);
            let t = time.number(0.0..=1.0)?;
            if points.last().is_some_and(|&(previous, _)| previous >= t) {
                return Err(time.site.error("stop times must be strictly increasing"));
            }
            points.push((t, parse_colour(&stop.element(1, colour))?));
        }
        Ok(sample_gradient(&points, count))
    } else {
        field
            .array(0..=MAX_KEYS)?
            .iter()
            .enumerate()
            .map(|(index, value)| parse_colour(&field.element(index, value)))
            .collect()
    }
}

fn parse_colour(field: &Field<'_, '_>) -> Parsed<Colour> {
    if let DeValue::String(hex) = field.value.get_ref() {
        let digits = hex.strip_prefix('#').filter(|s| s.len() == 8);
        let packed = digits
            .and_then(|s| s.bytes().all(|b| b.is_ascii_hexdigit()).then_some(s))
            .and_then(|s| u32::from_str_radix(s, 16).ok())
            .ok_or_else(|| field.site.error("expected #rrggbbaa"))?;
        Ok(packed.to_be_bytes())
    } else {
        field.fixed(|component| component.integer(0..=255))
    }
}

fn sample_gradient(points: &[(f64, Colour)], count: usize) -> Vec<Colour> {
    let scale = count.saturating_sub(1).max(1) as f64;
    (0..count)
        .filter_map(|index| {
            let sample = index as f64;
            let end = points.partition_point(|&(time, _)| time * scale < sample);
            match (
                end.checked_sub(1).and_then(|start| points.get(start)),
                points.get(end),
            ) {
                (Some(&(t0, from)), Some(&(t1, to))) => {
                    // Work in sample-index units so half-byte ties between stops at 0 and 1
                    // stay exact even when i / (n - 1) has no exact floating-point representation.
                    let before = sample - t0 * scale;
                    let after = t1 * scale - sample;
                    let width = before + after;
                    let mut colour = [0; 4];
                    for ((channel, from), to) in colour.iter_mut().zip(from).zip(to) {
                        *channel = ((f64::from(from) * after + f64::from(to) * before) / width).round() as u8;
                    }
                    Some(colour)
                }
                (None, Some(&(_, colour))) | (Some(&(_, colour)), None) => Some(colour),
                (None, None) => None,
            }
        })
        .collect()
}

fn asset_id(id: &str, site: &Site) -> Parsed<String> {
    id.parse::<AssetId>().map_err(|error| site.error(error))?;
    Ok(id.to_owned())
}

fn as_f32(value: f64) -> f32 {
    let value = value as f32;
    if value == 0.0 { 0.0 } else { value }
}

#[derive(Debug, Clone)]
struct Site {
    key: String,
    offset: usize,
}

impl Site {
    fn root() -> Self {
        Self {
            key: "document".to_owned(),
            offset: 0,
        }
    }

    fn child(&self, key: &str, offset: usize) -> Self {
        let key = if self.key == "document" {
            key.to_owned()
        } else {
            format!("{}.{key}", self.key)
        };
        Self { key, offset }
    }

    fn error(&self, message: impl Display) -> Problem {
        Problem {
            site: self.clone(),
            message: message.to_string(),
        }
    }

    fn report(
        &self,
        path: &Path,
        line: impl Fn(usize) -> usize,
        error: impl Display,
    ) -> Box<dyn std::error::Error> {
        format!("{}:{}: {}: {error}", shown(path), line(self.offset), self.key).into()
    }
}

struct Problem {
    site: Site,
    message: String,
}

type Parsed<T> = Result<T, Problem>;

struct Table<'a, 'text> {
    fields: BTreeMap<&'a str, &'a Spanned<DeValue<'text>>>,
    site: Site,
}

impl<'a, 'text> Table<'a, 'text> {
    fn new(table: &'a DeTable<'text>, site: Site) -> Self {
        Self {
            fields: table
                .iter()
                .map(|(key, value)| (key.get_ref().as_ref(), value))
                .collect(),
            site,
        }
    }

    fn take(&mut self, key: &str) -> Option<Field<'a, 'text>> {
        self.fields.remove(key).map(|value| Field {
            site: self.site.child(key, value.span().start),
            value,
        })
    }

    fn required(&mut self, key: &str) -> Parsed<Field<'a, 'text>> {
        self.take(key)
            .ok_or_else(|| self.site.child(key, self.site.offset).error("required field"))
    }

    fn field_site(&self, key: &str) -> Site {
        let offset = self
            .fields
            .get(key)
            .map_or(self.site.offset, |value| value.span().start);
        self.site.child(key, offset)
    }

    fn subtable(&mut self, key: &str) -> Parsed<Self> {
        self.take(key).map_or_else(
            || {
                Ok(Self {
                    fields: BTreeMap::new(),
                    site: self.site.child(key, self.site.offset),
                })
            },
            |field| field.table(),
        )
    }

    fn number(&mut self, key: &str, bounds: RangeInclusive<f64>) -> Parsed<f32> {
        self.take(key)
            .map_or(Ok(0.0), |field| field.number(bounds).map(as_f32))
    }

    fn vector<const N: usize>(
        &mut self,
        key: &str,
        default: [f32; N],
        bounds: RangeInclusive<f64>,
    ) -> Parsed<[f32; N]> {
        self.take(key).map_or(Ok(default), |field| {
            field.fixed(|component| component.number(bounds.clone()).map(as_f32))
        })
    }

    fn flag(&mut self, key: &str, default: bool) -> Parsed<bool> {
        self.take(key)
            .map_or(Ok(default), |field| match field.value.get_ref() {
                DeValue::Boolean(value) => Ok(*value),
                _ => Err(field.site.error("expected a boolean")),
            })
    }

    fn choice<T: Copy>(&mut self, key: &str, default: T, values: &[(&str, T)]) -> Parsed<T> {
        self.take(key).map_or(Ok(default), |field| {
            let name = field.string()?;
            values
                .iter()
                .find_map(|&(key, value)| (name == key).then_some(value))
                .ok_or_else(|| field.site.error(format!("unknown value {name:?}")))
        })
    }

    fn finish(&self) -> Parsed<()> {
        if let Some((&key, value)) = self.fields.first_key_value() {
            return Err(self.site.child(key, value.span().start).error("unknown key"));
        }
        Ok(())
    }
}

struct Field<'a, 'text> {
    site: Site,
    value: &'a Spanned<DeValue<'text>>,
}

impl<'a, 'text> Field<'a, 'text> {
    fn table(&self) -> Parsed<Table<'a, 'text>> {
        match self.value.get_ref() {
            DeValue::Table(table) => Ok(Table::new(table, self.site.clone())),
            _ => Err(self.site.error("expected a table")),
        }
    }

    fn array(&self, lengths: RangeInclusive<usize>) -> Parsed<&'a [Spanned<DeValue<'text>>]> {
        let DeValue::Array(values) = self.value.get_ref() else {
            return Err(self.site.error("expected an array"));
        };
        if !lengths.contains(&values.len()) {
            return Err(self.site.error(format!(
                "invalid array length {} (expected {lengths:?})",
                values.len()
            )));
        }
        Ok(values)
    }

    fn element(&self, index: usize, value: &'a Spanned<DeValue<'text>>) -> Self {
        Self {
            site: Site {
                key: format!("{}[{index}]", self.site.key),
                offset: value.span().start,
            },
            value,
        }
    }

    fn fixed<T: Copy + Default, const N: usize>(&self, parse: impl Fn(&Self) -> Parsed<T>) -> Parsed<[T; N]> {
        let mut result = [T::default(); N];
        for (index, (slot, field)) in result.iter_mut().zip(self.array(N..=N)?).enumerate() {
            *slot = parse(&self.element(index, field))?;
        }
        Ok(result)
    }

    fn string(&self) -> Parsed<&'a str> {
        match self.value.get_ref() {
            DeValue::String(value) => Ok(value),
            _ => Err(self.site.error("expected a string")),
        }
    }

    fn optional_asset(&self) -> Parsed<Option<String>> {
        let id = self.string()?;
        if id.is_empty() {
            Ok(None)
        } else {
            asset_id(id, &self.site).map(Some)
        }
    }

    fn integer<T: TryFrom<i64> + PartialOrd + std::fmt::Debug>(
        &self,
        bounds: RangeInclusive<T>,
    ) -> Parsed<T> {
        let value = match self.value.get_ref() {
            DeValue::Integer(value) => i64::from_str_radix(value.as_str(), value.radix()),
            _ => return Err(self.site.error("expected an integer")),
        };
        value
            .ok()
            .and_then(|value| T::try_from(value).ok())
            .filter(|value| bounds.contains(value))
            .ok_or_else(|| self.site.error(format!("expected an integer in {bounds:?}")))
    }

    fn number(&self, bounds: RangeInclusive<f64>) -> Parsed<f64> {
        let value = match self.value.get_ref() {
            DeValue::Integer(value) => i64::from_str_radix(value.as_str(), value.radix())
                .ok()
                .map(|value| value as f64),
            DeValue::Float(value) => value.as_str().parse().ok(),
            _ => return Err(self.site.error("expected a number")),
        };
        value
            .filter(|value| bounds.contains(value))
            .ok_or_else(|| self.site.error(format!("expected a finite number in {bounds:?}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cs_pack_core::{AssetKind, BlobStore, Limits, PackageManifest, Role};
    use std::fs;

    const SOURCE: &str = "fx/embers.effect.toml";
    const BILLBOARD: &str =
        "[[part]]\nkind = 'billboard'\nframes = ['']\n[part.billboard]\nboard_count = 1\n";

    fn compiled(text: &str) -> Vec<u8> {
        compile(Path::new(SOURCE), text.as_bytes()).unwrap().0
    }

    #[test]
    fn t_fxf_04_documented_shorthands_equal_explicit_fields_and_repeat() {
        let docs = include_str!("../../../../docs/formats/effect.md");
        let (_, examples) = docs.split_once("```toml\n").unwrap();
        let (worked, _) = examples.split_once("```").unwrap();
        let written_out = worked
            .replace(
                r#"{ pattern = "fx/ember_##.ktx2", count = 3 }"#,
                r#"["fx/ember_00.ktx2", "fx/ember_01.ktx2", "fx/ember_02.ktx2"]"#,
            )
            .replace(
                r##"{ stops = [[0.25, "#ff4000ff"], [0.75, [0, 64, 255, 0]]], count = 5 }"##,
                r##"["#ff4000ff", [255, 64, 0, 255], "#80408080", "#0040ff00", [0, 64, 255, 0]]"##,
            )
            .replace(
                "orientation_euler = [0.3, -0.2, 0.4]",
                "orientation = [0.90270109637546, 0.3816559020950483, 0.19866933079506122, \
                 -0.4261017813090817, 0.8570601132100352, 0.28962947762551555, \
                 -0.059732759586093365, -0.3461022027384634, 0.9362933635841992]",
            );
        for shorthand in ["pattern =", "stops =", "orientation_euler ="] {
            assert!(worked.contains(shorthand));
            assert!(!written_out.contains(shorthand));
        }
        let bytes = compiled(worked);
        assert_eq!(bytes, compiled(&written_out));
        assert_eq!(bytes, compiled(worked));
        assert_eq!(effect::read(&bytes).unwrap().parts.len(), 2);
    }

    #[test]
    fn t_fxf_04_named_fields_and_defaults() {
        let source = r#"
            forward = "-z"
            scale_by_target = true
            [shake]
            delay = 2
            [[part]]
            kind = "mesh"
            two_sided = false
            lit = true
            depth_test = false
            depth_write = true
            fog = true
            address = "clamp"
            sort_group = "first"
            blend = ["dst_colour", "inv_dst_alpha"]
            [part.mesh]
            shape = "fx/shape.glb"
            loop_shape = true
            blink_fade = true
            face_camera = "front"
            [[part]]
            kind = "ground"
            [part.ground]
            on_objects = true
            lift = -0.2
        "#;
        let bundle = effect::read(&compiled(source)).unwrap();
        assert_eq!(bundle.forward, -1);
        assert_eq!(bundle.shake_delay, 2.0);
        assert_eq!(bundle.flags, 0b11);
        let [mesh, ground] = bundle.parts.as_slice() else {
            panic!("expected a mesh and ground part");
        };
        assert_eq!(mesh.common.state, 0b1110_1101);
        assert_eq!(mesh.common.src_factor, BlendFactor::DstColour);
        assert_eq!(mesh.common.dst_factor, BlendFactor::InvDstAlpha);
        let PartKind::Mesh(mesh) = &mesh.kind else {
            panic!("expected a mesh");
        };
        assert_eq!(mesh.face_camera, FaceCamera::Front);
        assert_eq!(mesh.flags, 0b11);
        assert_eq!(mesh.base_scale, [0.0; 3]);
        assert_eq!(ground.common.state, 0b0001_0011);
        let PartKind::Ground(ground) = &ground.kind else {
            panic!("expected a ground part");
        };
        assert_eq!(ground.flags, 1);
        assert_eq!(ground.lift, -0.2);
    }

    #[test]
    fn t_fxf_04_gradient_sample_counts_and_ties() {
        let source = "[[part]]\nkind = 'particle'\n[part.particle]\nmax_particles = 1\n";
        let keys = |gradient| {
            let bundle = effect::read(&compiled(&format!("{source}keys = {gradient}"))).unwrap();
            let PartKind::Particle(particle) = &bundle.parts[0].kind else {
                panic!("expected a particle part");
            };
            particle.keys.clone()
        };
        assert_eq!(
            keys(r##"{ stops = [[0.3, "#12345678"]] }"##),
            vec![[0x12, 0x34, 0x56, 0x78]; 100]
        );
        assert_eq!(
            keys(r##"{ count = 1, stops = [[0.3, "#12345678"], [0.6, "#ffffffff"]] }"##),
            [[0x12, 0x34, 0x56, 0x78]]
        );
        assert_eq!(
            keys(r##"{ count = 7, stops = [[0, "#000000ff"], [1, "#000003ff"]] }"##)
                .iter()
                .map(|colour| colour[2])
                .collect::<Vec<_>>(),
            [0, 1, 1, 2, 2, 3, 3]
        );
    }

    #[test]
    fn t_fxf_04_refuses_bad_values_with_actual_lines_and_keys() {
        let particle = "[[part]]\nkind = 'particle'\n[part.particle]\nmax_particles = 1\n";
        let mesh = "[[part]]\nkind = 'mesh'\nframes = ['']\n[part.mesh]\nshape = 'fx/shape.glb'\n";
        let long_pattern = format!(
            "[[part]]\nkind = 'ground'\nframes = {{ pattern = '{}###.ktx2', count = 256 }}",
            "a".repeat(247),
        );
        let many_parts = "[[part]]\nkind = 'ground'\n".repeat(33);
        let large_keys = format!("{particle}keys = [{}]", "'#01234567',".repeat(257));
        let large_frames = format!("[[part]]\nkind = 'ground'\nframes = [{}]", "'',".repeat(257));
        let cases = [
            ("forward = '-x'", 1, "forward"),
            ("life = 'soon'", 1, "life"),
            ("life = 3600.00000001", 1, "life"),
            ("\nlife = inf", 2, "life"),
            ("[shake]\ndelay = -1", 2, "shake.delay"),
            ("[shake]\nother = 1", 2, "shake.other"),
            ("[[part]]\nlife = 1", 1, "part[0].kind"),
            ("[[part]]\nkind = 'quad'", 2, "part[0].kind"),
            (
                "[[part]]\nkind = 'ground'\nblend = ['src_alpha', 'bad']",
                3,
                "part[0].blend[1]",
            ),
            (
                "[[part]]\nkind = 'ground'\n[part.billboard]\nwidth = 1",
                3,
                "part[0].billboard",
            ),
            ("[[part]]\nkind = 'ground'\noffset = [1, 2]", 3, "part[0].offset"),
            (
                "[[part]]\nkind = 'ground'\nframes = [\n'bad/../frame.ktx2'\n]",
                4,
                "part[0].frames[0]",
            ),
            (
                "[[part]]\nkind = 'ground'\nframes = { pattern = 'fx/#_#.ktx2', count = 1 }",
                3,
                "part[0].frames.pattern",
            ),
            (
                "[[part]]\nkind = 'ground'\nframes = { pattern = 'fx/#.ktx2', count = 11 }",
                3,
                "part[0].frames.pattern",
            ),
            (
                "[[part]]\nkind = 'ground'\nframes = { pattern = 'fx/###.ktx2', count = 257 }",
                3,
                "part[0].frames.count",
            ),
            (mesh, 3, "part[0].frames"),
            ("[[part]]\nkind = 'mesh'\n[part.mesh]", 3, "part[0].mesh.shape"),
            (&long_pattern, 3, "part[0].frames"),
            (&many_parts, 1, "part"),
            (&large_frames, 3, "part[0].frames"),
            (&large_keys, 5, "part[0].particle.keys"),
        ];
        let check = |source: &str, line, key: &str| {
            let error = compile(Path::new(SOURCE), source.as_bytes())
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(&format!("\"{SOURCE}\":{line}: {key}:")),
                "{source}\n{error}"
            );
        };
        for (source, line, key) in cases {
            check(source, line, key);
        }
        for (field, key) in [
            ("size_min = -1", "size_min"),
            ("emit = 'gather'\nburst = 0", "burst"),
            (r##"keys = ["#1234567g"]"##, "keys[0]"),
            ("keys = [[0, 256, 0, 1]]", "keys[0][1]"),
            (
                r##"keys = { stops = [[0, "#00000000"]], count = 0 }"##,
                "keys.count",
            ),
            (
                r##"keys = { stops = [[0.5, "#00000000"], [0.4, "#ffffffff"]] }"##,
                "keys.stops[1][0]",
            ),
            (r##"keys = { stops = [[1.5, "#00000000"]] }"##, "keys.stops[0][0]"),
            ("thin_near = -1", "thin_near"),
            ("thin_far = 10000.5", "thin_far"),
            ("thin_far = nan", "thin_far"),
        ] {
            check(
                &format!("{particle}{field}"),
                5 + field.matches('\n').count(),
                &format!("part[0].particle.{key}"),
            );
        }
        check(
            &format!("{BILLBOARD}orientation_euler = [0, nan, 0]"),
            6,
            "part[0].billboard.orientation_euler[1]",
        );
        check(
            &format!("{BILLBOARD}orientation = [1, 0, 0, 0, 1, 0, 0, 0, 1]\norientation_euler = [0, 0, 0]"),
            7,
            "part[0].billboard.orientation_euler",
        );
        let truncated = compile(Path::new(SOURCE), b"[[part]]\nframes = [")
            .unwrap_err()
            .to_string();
        assert!(truncated.contains("frames"));
        assert!(truncated.contains(&format!("\"{SOURCE}\":2:")));
        let bad_utf8 = compile(Path::new(SOURCE), b"# comment\n\xff")
            .unwrap_err()
            .to_string();
        assert!(bad_utf8.contains(&format!("\"{SOURCE}\":2:")));
    }

    #[test]
    fn t_fxf_05_folder_build_publishes_all_four_assets_with_compiled_ids() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("package");
        let fx = folder.join("fx");
        let out = temp.path().join("store");
        let store = BlobStore::new(&out, Limits::default());
        fs::create_dir_all(&fx).unwrap();
        let descriptor = folder.join("package.toml");
        let package = "name = 'fx'\nversion = '1.0.0'\n";
        fs::write(&descriptor, package).unwrap();
        fs::write(fx.join("embers.effect.toml"), BILLBOARD).unwrap();
        let binary = compiled("");
        fs::write(fx.join("prebuilt.cseffect"), &binary).unwrap();
        fs::write(
            fx.join("plug.csfxplug"),
            "[[entry]]\neffect = 'fx/embers.cseffect'\njoint = 0",
        )
        .unwrap();
        fs::write(fx.join("glow.csglow"), "effect = 'fx/embers.cseffect'").unwrap();

        let build =
            || super::super::package(&folder, &out, None, &store, &crate::progress::Progress::default());
        let hash = build().unwrap();
        // Repeat in an independent store so the blobs and manifest are generated twice.
        let second_out = temp.path().join("second-store");
        let second_store = BlobStore::new(&second_out, Limits::default());
        assert_eq!(
            hash,
            super::super::package(
                &folder,
                &second_out,
                None,
                &second_store,
                &crate::progress::Progress::default()
            )
            .unwrap()
        );
        let check_blob = |hash| {
            assert_eq!(
                fs::read(store.blob_path(hash)).unwrap(),
                fs::read(second_store.blob_path(hash)).unwrap()
            );
        };
        check_blob(hash);
        let manifest = PackageManifest::read(&store, hash).unwrap();
        assert_eq!(
            manifest
                .assets()
                .iter()
                .map(|asset| asset.id.as_str())
                .collect::<Vec<_>>(),
            [
                "fx/embers.cseffect",
                "fx/glow.csglow",
                "fx/plug.csfxplug",
                "fx/prebuilt.cseffect"
            ]
        );
        for asset in manifest.assets() {
            assert_eq!(asset.kind, AssetKind::Effect);
            assert_eq!(asset.role, Role::Client);
            assert_eq!(asset.format, u32::from(effect::BASE_FORMAT_VERSION));
            check_blob(asset.hash);
            let data = store.read_asset(asset).unwrap();
            match asset.id.as_str() {
                "fx/embers.cseffect" => assert_eq!(data, compiled(BILLBOARD)),
                "fx/prebuilt.cseffect" => assert_eq!(data, binary),
                _ => {}
            }
        }
        fs::write(
            &descriptor,
            format!("{package}[roles]\nboth = ['fx/*.effect.toml']\n"),
        )
        .unwrap();
        let manifest = PackageManifest::read(&store, build().unwrap()).unwrap();
        assert_eq!(manifest.assets()[0].role, Role::Both);

        fs::write(fx.join("embers.cseffect"), binary).unwrap();
        let collision = build().unwrap_err().to_string();
        assert!(
            collision.contains("both produce asset fx/embers.cseffect"),
            "{collision}"
        );
    }

    // FXF-010, FXR-032 (Q-1879): `[part.particle]` takes optional `thin_near` / `thin_far`; a source that sets
    // either compiles to effect format 2, one without them to format 1.
    #[test]
    fn t_fxf_04_particle_thinning_range_compiles_to_version_2() {
        let particle = "[[part]]\nkind = 'particle'\n[part.particle]\nmax_particles = 1\n";
        let plain = compiled(particle);
        assert_eq!(effect::bundle_version(&plain).unwrap(), 1);
        for (keys, range) in [
            ("thin_near = 4\nthin_far = 40.5", [4.0, 40.5]),
            ("thin_far = 12", [0.0, 12.0]),
            ("thin_near = 10000", [10000.0, 0.0]),
        ] {
            let bytes = compiled(&format!("{particle}{keys}"));
            assert_eq!(effect::bundle_version(&bytes).unwrap(), 2, "{keys}");
            let bundle = effect::read(&bytes).unwrap();
            let PartKind::Particle(part) = &bundle.parts[0].kind else {
                panic!("expected a particle part");
            };
            assert_eq!([part.thin_near, part.thin_far], range, "{keys}");
        }
        // Explicit zeros are the profile's range: still version 1, the same bytes as leaving them out.
        assert_eq!(compiled(&format!("{particle}thin_near = 0\nthin_far = 0")), plain);
    }

    // FXF-010, 19 §2.4 (Q-1881): a part setting both `thin_near` and `thin_far` needs near < far; the effect
    // validator refuses an equal or reversed pair, reported at the part's line. One side 0 is not ordered.
    #[test]
    fn t_fxf_04_refuses_an_unordered_particle_thinning_range() {
        let particle = "[[part]]\nkind = 'particle'\n[part.particle]\nmax_particles = 1\n";
        for (keys, message) in [
            (
                "thin_near = 5\nthin_far = 5",
                "thin_near 5 must be less than thin_far 5",
            ),
            (
                "thin_near = 6\nthin_far = 5",
                "thin_near 6 must be less than thin_far 5",
            ),
        ] {
            let error = compile(Path::new(SOURCE), format!("{particle}{keys}").as_bytes())
                .unwrap_err()
                .to_string();
            assert!(error.starts_with(&format!("\"{SOURCE}\":1: part[0]")), "{error}");
            assert!(
                error.contains(&format!("part[0]: section PART: {message}")),
                "{error}"
            );
        }
        compiled(&format!("{particle}thin_near = 50"));
        compiled(&format!("{particle}thin_near = 4\nthin_far = 5"));
    }

    // PKG-051 (Q-1879): a package records effect format 2 on all its effect assets only when a bundle has a part's
    // own thinning range; otherwise 1.
    #[test]
    fn pkg_051_a_package_records_effect_2_only_with_a_part_thinning_range() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("package");
        let fx = folder.join("fx");
        fs::create_dir_all(&fx).unwrap();
        fs::write(folder.join("package.toml"), "name = 'fx'\nversion = '1.0.0'\n").unwrap();
        fs::write(fx.join("embers.effect.toml"), BILLBOARD).unwrap();
        fs::write(fx.join("glow.csglow"), "effect = 'fx/embers.cseffect'").unwrap();
        let particle = "[[part]]\nkind = 'particle'\n[part.particle]\nmax_particles = 1\n";
        let formats = |out: &str| {
            let out = temp.path().join(out);
            let store = BlobStore::new(&out, Limits::default());
            let hash =
                super::super::package(&folder, &out, None, &store, &crate::progress::Progress::default())
                    .unwrap();
            PackageManifest::read(&store, hash)
                .unwrap()
                .assets()
                .iter()
                .map(|asset| (asset.id.as_str().to_owned(), asset.format))
                .collect::<Vec<_>>()
        };
        fs::write(fx.join("sparks.effect.toml"), particle).unwrap();
        assert_eq!(
            formats("plain"),
            [
                ("fx/embers.cseffect".to_owned(), 1),
                ("fx/glow.csglow".to_owned(), 1),
                ("fx/sparks.cseffect".to_owned(), 1),
            ]
        );
        fs::write(fx.join("sparks.effect.toml"), format!("{particle}thin_far = 25")).unwrap();
        assert_eq!(
            formats("ranged"),
            [
                ("fx/embers.cseffect".to_owned(), 2),
                ("fx/glow.csglow".to_owned(), 2),
                ("fx/sparks.cseffect".to_owned(), 2),
            ]
        );
    }

    #[test]
    fn t_fxf_04_wrong_local_reference_reports_the_authored_field() {
        let source = "[[part]]\nkind = 'ground'\nframes = { pattern = 'fx/spark_##.cseffect', count = 2 }";
        let file = Path::new(SOURCE);
        let (bytes, locations) = compile(file, source.as_bytes()).unwrap();
        let error = locations
            .validate(file, &bytes, |id| {
                (id == "fx/spark_01.cseffect").then_some(effect::Asset::Bundle(&[]))
            })
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(&format!("\"{SOURCE}\":3: part[0].frames.pattern:")),
            "{error}"
        );
        assert!(error.contains("fx/spark_01.cseffect"), "{error}");
    }
}
