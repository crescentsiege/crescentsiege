//! Cloak parameters (spec/specs/15-characters.md §5, CHR-040 to CHR-043): the `cloak` table of a plug
//! descriptor ([`super::plug`]). Data only; simulation is in `cs-world` and drawing is in `cs-render`.
//!
//! Documented in `docs/formats/character.md` (`## Cloaks`).

use std::collections::BTreeSet;

use super::plug::DescError;
use super::plug::toml_util::{self, Tbl, Writer};
use crate::mesh::{Address, Texture2Mode};

/// Most grid columns or rows.
pub const MAX_GRID_SIDE: u32 = 256;
/// Most character LODs (CHR-020, CHR-051).
pub const MAX_LODS: usize = 4;

/// Authored values for each cloak movement state (CHR-041, CHR-042).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PerState<T> {
    /// Standing.
    pub stand: T,
    /// Walking forward.
    pub walk: T,
    /// Running.
    pub run: T,
    /// Walking backward.
    pub back: T,
}

impl<T> PerState<T> {
    fn parse(t: &Tbl<'_>, parse_state: fn(&Tbl<'_>) -> Result<T, DescError>) -> Result<Self, DescError> {
        Ok(Self {
            stand: parse_state(&t.req_table("stand")?)?,
            walk: parse_state(&t.req_table("walk")?)?,
            run: parse_state(&t.req_table("run")?)?,
            back: parse_state(&t.req_table("back")?)?,
        })
    }

    /// The four states in descriptor order.
    pub fn iter(&self) -> impl Iterator<Item = (&'static str, &T)> {
        [
            ("stand", &self.stand),
            ("walk", &self.walk),
            ("run", &self.run),
            ("back", &self.back),
        ]
        .into_iter()
    }
}

/// The mesh columns and rows used at one character LOD (a subset of the grid).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LodGrid {
    /// Column indices, strictly increasing, at least 2.
    pub columns: Vec<u32>,
    /// Row indices (bottom row first, as stored), strictly increasing, at least 2.
    pub rows: Vec<u32>,
}

/// The simple model (CHR-041).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SimpleModel {
    /// `mass`: each particle's mass, above 0.
    pub mass: f32,
    /// `damping`: the velocity factor applied after each step.
    pub damping: f32,
    /// `spring_k`: the spring constant.
    pub spring_k: f32,
    /// `angle_base`: force angle is `(angle_base + angle_step × k) × angle_scale`, k random in 0..9.
    pub angle_base: f32,
    /// `angle_step`.
    pub angle_step: f32,
    /// Gravity and movement force for each state.
    pub states: PerState<SimpleState>,
}

/// Simple model parameters for one movement state (CHR-041).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SimpleState {
    /// `gravity`: acceleration per drawn frame.
    pub gravity: [f32; 3],
    /// `force`: movement force magnitude, with 0 disabling the force.
    pub force: f32,
    /// `angle_scale`: movement force angle multiplier.
    pub angle_scale: f32,
}

/// Cloth wind and movement rate for one movement state (CHR-042).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClothState {
    /// `interval`: seconds between re-rolls, above 0.
    pub interval: f32,
    /// `angle`: `[min, max]` of the random direction angle, radians.
    pub angle: [f32; 2],
    /// `speed`: `[min, max]` of the random speed.
    pub speed: [f32; 2],
    /// `z_offset`: added to the wind's z component.
    pub z_offset: f32,
    /// `z_clamp`: `[min, max]` the z component is clamped to.
    pub z_clamp: [f32; 2],
    /// `move_rate`: position += velocity × dt × `move_rate`.
    pub move_rate: f32,
}

/// The cloth model (CHR-042).
#[derive(Debug, Clone, PartialEq)]
pub struct ClothModel {
    /// `cloth_lods`: unique character LOD indices with grids where cloth runs.
    pub cloth_lods: Vec<u32>,
    /// `max_dt`: the largest time step, seconds, above 0.
    pub max_dt: f32,
    /// `damping_base`: velocity × `damping_base`^dt per frame; not negative.
    pub damping_base: f32,
    /// `link_k`: the link spring constant.
    pub link_k: f32,
    /// `gravity`: the constant part of gravity.
    pub gravity: [f32; 3],
    /// `locked_x`: vertex indices locked along x, unique, below the grid's vertex count.
    pub locked_x: Vec<u32>,
    /// Wind and movement rate for each state.
    pub states: PerState<ClothState>,
}

/// The cloak model (`model`).
#[derive(Debug, Clone, PartialEq)]
pub enum CloakModel {
    /// `simple` at every LOD with a grid.
    Simple,
    /// `cloth`, with the `[cloak.cloth]` table.
    Cloth(Box<ClothModel>),
}

/// A fixed directional light used to draw the cloak (CHR-043).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CloakLight {
    /// `direction` (not zero).
    pub direction: [f32; 3],
    /// `colour`: RGBA 0..1.
    pub colour: [f32; 4],
}

/// How the cloak is drawn (CHR-043): the `[cloak.render]` table, every field optional.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CloakRender {
    /// `lights`: the two fixed directional lights; `None` (the default) uses the engine's.
    pub lights: Option<[CloakLight; 2]>,
    /// `two_sided` [true].
    pub two_sided: bool,
    /// `address` [clamp].
    pub address: Address,
    /// `base_op`: how the base texture combines with the lit colour [add].
    pub base_op: Texture2Mode,
    /// `blend_op`: how the blend texture combines [blend_by_alpha].
    pub blend_op: Texture2Mode,
}

impl Default for CloakRender {
    fn default() -> Self {
        CloakRender {
            lights: None,
            two_sided: true,
            address: Address::Clamp,
            base_op: Texture2Mode::Add,
            blend_op: Texture2Mode::BlendByAlpha,
        }
    }
}

/// A plug's `cloak` table (CHR-040).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Cloak {
    /// `grid`: the mesh asset of `columns × rows` vertices in a regular grid, bottom row first.
    pub grid: String,
    /// `columns`: 2 to [`MAX_GRID_SIDE`].
    pub columns: u32,
    /// `rows`: 2 to [`MAX_GRID_SIDE`].
    pub rows: u32,
    /// `lod_grids`: per character LOD (1 to 4 entries), the grid subset used, or `None` (`"none"`: no
    /// cloak). LODs past the end have no cloak.
    pub lod_grids: Vec<Option<LodGrid>>,
    /// `fixed_rows`: how many top rows never move, 0 to `rows`.
    pub fixed_rows: u32,
    /// `anchor_row`: the row that anchors the simulation, counted from the top (0 = top row).
    pub anchor_row: u32,
    /// `model` and its parameters.
    pub model: CloakModel,
    /// `[cloak.simple]`: required for both model choices.
    pub simple: SimpleModel,
    /// `emblem_cells`: grid cells `[column, row]` (the quad from that vertex to the next column and row)
    /// drawn as a separate patch with the emblem texture; unique. Empty: no emblem.
    pub emblem_cells: Vec<[u32; 2]>,
    /// `render` (CHR-043).
    pub render: CloakRender,
}

const CLOAK_KEYS: &[&str] = &[
    "grid",
    "columns",
    "rows",
    "lod_grids",
    "fixed_rows",
    "anchor_row",
    "model",
    "simple",
    "cloth",
    "emblem_cells",
    "render",
];
const LOD_KEYS: &[&str] = &["columns", "rows"];
const SIMPLE_KEYS: &[&str] = &[
    "mass",
    "damping",
    "spring_k",
    "angle_base",
    "angle_step",
    "stand",
    "walk",
    "run",
    "back",
];
const SIMPLE_STATE_KEYS: &[&str] = &["gravity", "force", "angle_scale"];
const CLOTH_KEYS: &[&str] = &[
    "cloth_lods",
    "max_dt",
    "damping_base",
    "link_k",
    "gravity",
    "locked_x",
    "stand",
    "walk",
    "run",
    "back",
];
const CLOTH_STATE_KEYS: &[&str] = &["interval", "angle", "speed", "z_offset", "z_clamp", "move_rate"];
const RENDER_KEYS: &[&str] = &["lights", "two_sided", "address", "base_op", "blend_op"];
const LIGHT_KEYS: &[&str] = &["direction", "colour"];

fn names<T: Copy>(all: &[T], f: fn(T) -> &'static str) -> Vec<&'static str> {
    all.iter().map(|x| f(*x)).collect()
}

fn ordered_pair(t: &Tbl<'_>, k: &str) -> Result<[f32; 2], DescError> {
    let v = t.req_floats::<2>(k)?;
    if v[0] <= v[1] {
        Ok(v)
    } else {
        Err(t.err(k, "must be [min, max] with min ≤ max"))
    }
}

fn index_list(v: &toml::Value, key: &str, limit: u32) -> Result<Vec<u32>, DescError> {
    let a = toml_util::array(v, key, 2, limit as usize)?;
    let mut out = Vec::with_capacity(a.len());
    for (i, x) in a.iter().enumerate() {
        let n = toml_util::int_value(x, &format!("{key}[{i}]"), 0, limit.saturating_sub(1))?;
        if out.last().is_some_and(|p| *p >= n) {
            return Err(toml_util::field(
                format!("{key}[{i}]"),
                "indices must be strictly increasing",
            ));
        }
        out.push(n);
    }
    Ok(out)
}

impl Cloak {
    pub(crate) fn parse(t: &Tbl<'_>) -> Result<Cloak, DescError> {
        t.allow(CLOAK_KEYS)?;
        let grid = t.req_asset_id("grid")?;
        let columns = t.req_u32("columns", 2, MAX_GRID_SIDE)?;
        let rows = t.req_u32("rows", 2, MAX_GRID_SIDE)?;
        let vertices = columns * rows;

        let key = t.key("lod_grids");
        let lods = toml_util::array(
            t.get("lod_grids")
                .ok_or_else(|| t.err("lod_grids", "is required"))?,
            &key,
            1,
            MAX_LODS,
        )?;
        let mut lod_grids = Vec::with_capacity(lods.len());
        for (i, v) in lods.iter().enumerate() {
            let at = format!("{key}[{i}]");
            lod_grids.push(match v {
                toml::Value::String(s) if s == "none" => None,
                toml::Value::Table(lt) => {
                    let lt = Tbl::at(lt, at);
                    lt.allow(LOD_KEYS)?;
                    let c = lt
                        .get("columns")
                        .ok_or_else(|| lt.err("columns", "is required"))?;
                    let r = lt.get("rows").ok_or_else(|| lt.err("rows", "is required"))?;
                    Some(LodGrid {
                        columns: index_list(c, &lt.key("columns"), columns)?,
                        rows: index_list(r, &lt.key("rows"), rows)?,
                    })
                }
                _ => {
                    return Err(toml_util::field(
                        at,
                        "must be \"none\" or a table with `columns` and `rows`",
                    ));
                }
            });
        }

        let fixed_rows = t.req_u32("fixed_rows", 0, rows)?;
        let anchor_row = t.req_u32("anchor_row", 0, rows - 1)?;

        let model_name = t
            .choice("model", &["simple", "cloth"])?
            .ok_or_else(|| t.err("model", "is required"))?;
        let simple = t.table("simple")?;
        let cloth = t.table("cloth")?;
        if simple.as_ref().is_some_and(|s| {
            [
                "gravity_walk",
                "gravity_run",
                "force_walk",
                "force_run",
                "angle_scale",
            ]
            .iter()
            .any(|key| s.get(key).is_some())
        }) || cloth.as_ref().is_some_and(|c| {
            ["wind_walk", "wind_run", "move_rate"]
                .iter()
                .any(|key| c.get(key).is_some())
        }) {
            return Err(t.err("model", "plug format 1 cloak parameters must be migrated to format 2: provide [cloak.simple] and the stand, walk, run and back tables for each model, plus cloak.cloth.cloth_lods for cloth"));
        }
        let model = match (model_name, cloth) {
            ("simple", None) => CloakModel::Simple,
            ("simple", Some(_)) => return Err(t.err("cloth", "is only allowed with model = \"cloth\"")),
            (_, Some(cloth)) => CloakModel::Cloth(Box::new(parse_cloth(&cloth, vertices, &lod_grids)?)),
            (_, None) => return Err(t.err("cloth", "is required with model = \"cloth\"")),
        };
        let simple = parse_simple(&simple.ok_or_else(|| t.err("simple", "is required for every cloak"))?)?;

        let mut emblem_cells = Vec::new();
        if let Some(v) = t.get("emblem_cells") {
            let key = t.key("emblem_cells");
            let cells = (columns - 1) * (rows - 1);
            let a = toml_util::array(v, &key, 0, cells as usize)?;
            let mut seen = BTreeSet::new();
            emblem_cells.reserve(a.len());
            for (i, x) in a.iter().enumerate() {
                let at = format!("{key}[{i}]");
                let pair = toml_util::array(x, &at, 2, 2)?;
                let (Some(cx), Some(cy)) = (pair.first(), pair.get(1)) else {
                    return Err(toml_util::field(at, "must be [column, row]"));
                };
                let c = toml_util::int_value(cx, &format!("{at}[0]"), 0, columns - 2)?;
                let r = toml_util::int_value(cy, &format!("{at}[1]"), 0, rows - 2)?;
                if !seen.insert([c, r]) {
                    return Err(toml_util::field(at, format!("cell [{c}, {r}] is listed twice")));
                }
                emblem_cells.push([c, r]);
            }
        }

        let render = match t.table("render")? {
            None => CloakRender::default(),
            Some(rt) => parse_render(&rt)?,
        };

        Ok(Cloak {
            grid,
            columns,
            rows,
            lod_grids,
            fixed_rows,
            anchor_row,
            model,
            simple,
            emblem_cells,
            render,
        })
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        w.table("cloak");
        w.kv("grid", &toml_util::string(&self.grid));
        w.kv("columns", &self.columns.to_string());
        w.kv("rows", &self.rows.to_string());
        let lods: Vec<String> = self
            .lod_grids
            .iter()
            .map(|l| match l {
                None => "\"none\"".to_owned(),
                Some(g) => format!(
                    "{{ columns = {}, rows = {} }}",
                    toml_util::ints(&g.columns),
                    toml_util::ints(&g.rows)
                ),
            })
            .collect();
        w.kv("lod_grids", &format!("[{}]", lods.join(", ")));
        w.kv("fixed_rows", &self.fixed_rows.to_string());
        w.kv("anchor_row", &self.anchor_row.to_string());
        if !self.emblem_cells.is_empty() {
            let cells: Vec<String> = self.emblem_cells.iter().map(|c| toml_util::ints(c)).collect();
            w.kv("emblem_cells", &format!("[{}]", cells.join(", ")));
        }
        let f = toml_util::float;
        let fs = toml_util::floats;
        w.kv(
            "model",
            match self.model {
                CloakModel::Simple => "\"simple\"",
                CloakModel::Cloth(_) => "\"cloth\"",
            },
        );
        let s = &self.simple;
        w.table("cloak.simple");
        w.kv("mass", &f(s.mass));
        w.kv("damping", &f(s.damping));
        w.kv("spring_k", &f(s.spring_k));
        w.kv("angle_base", &f(s.angle_base));
        w.kv("angle_step", &f(s.angle_step));
        for (name, state) in s.states.iter() {
            w.table(&format!("cloak.simple.{name}"));
            w.kv("gravity", &fs(&state.gravity));
            w.kv("force", &f(state.force));
            w.kv("angle_scale", &f(state.angle_scale));
        }
        if let CloakModel::Cloth(c) = &self.model {
            w.table("cloak.cloth");
            w.kv("cloth_lods", &toml_util::ints(&c.cloth_lods));
            w.kv("max_dt", &f(c.max_dt));
            w.kv("damping_base", &f(c.damping_base));
            w.kv("link_k", &f(c.link_k));
            w.kv("gravity", &fs(&c.gravity));
            if !c.locked_x.is_empty() {
                w.kv("locked_x", &toml_util::ints(&c.locked_x));
            }
            for (name, state) in c.states.iter() {
                w.table(&format!("cloak.cloth.{name}"));
                w.kv("interval", &f(state.interval));
                w.kv("angle", &fs(&state.angle));
                w.kv("speed", &fs(&state.speed));
                w.kv("z_offset", &f(state.z_offset));
                w.kv("z_clamp", &fs(&state.z_clamp));
                w.kv("move_rate", &f(state.move_rate));
            }
        }
        let r = &self.render;
        if *r != CloakRender::default() {
            w.table("cloak.render");
            let d = CloakRender::default();
            if r.two_sided != d.two_sided {
                w.kv("two_sided", &r.two_sided.to_string());
            }
            if r.address != d.address {
                w.kv("address", &toml_util::string(r.address.as_str()));
            }
            if r.base_op != d.base_op {
                w.kv("base_op", &toml_util::string(r.base_op.as_str()));
            }
            if r.blend_op != d.blend_op {
                w.kv("blend_op", &toml_util::string(r.blend_op.as_str()));
            }
            if let Some(lights) = &r.lights {
                let items: Vec<String> = lights
                    .iter()
                    .map(|l| {
                        format!(
                            "{{ direction = {}, colour = {} }}",
                            fs(&l.direction),
                            fs(&l.colour)
                        )
                    })
                    .collect();
                w.kv("lights", &format!("[{}]", items.join(", ")));
            }
        }
    }
}

fn parse_simple(t: &Tbl<'_>) -> Result<SimpleModel, DescError> {
    t.allow(SIMPLE_KEYS)?;
    let mass = t.req_float("mass")?;
    if mass <= 0.0 {
        return Err(t.err("mass", "must be above 0"));
    }
    Ok(SimpleModel {
        mass,
        damping: t.req_float("damping")?,
        spring_k: t.req_float("spring_k")?,
        angle_base: t.req_float("angle_base")?,
        angle_step: t.req_float("angle_step")?,
        states: PerState::parse(t, |state| {
            state.allow(SIMPLE_STATE_KEYS)?;
            Ok(SimpleState {
                gravity: state.req_floats::<3>("gravity")?,
                force: state.req_float("force")?,
                angle_scale: state.req_float("angle_scale")?,
            })
        })?,
    })
}

fn parse_cloth_state(t: &Tbl<'_>) -> Result<ClothState, DescError> {
    t.allow(CLOTH_STATE_KEYS)?;
    let interval = t.req_float("interval")?;
    if interval <= 0.0 {
        return Err(t.err("interval", "must be above 0"));
    }
    Ok(ClothState {
        interval,
        angle: ordered_pair(t, "angle")?,
        speed: ordered_pair(t, "speed")?,
        z_offset: t.req_float("z_offset")?,
        z_clamp: ordered_pair(t, "z_clamp")?,
        move_rate: t.req_float("move_rate")?,
    })
}

fn parse_cloth(t: &Tbl<'_>, vertices: u32, lod_grids: &[Option<LodGrid>]) -> Result<ClothModel, DescError> {
    t.allow(CLOTH_KEYS)?;
    let max_dt = t.req_float("max_dt")?;
    if max_dt <= 0.0 {
        return Err(t.err("max_dt", "must be above 0"));
    }
    let damping_base = t.req_float("damping_base")?;
    if damping_base < 0.0 {
        return Err(t.err("damping_base", "must not be negative"));
    }
    let key = t.key("cloth_lods");
    let lods = t
        .get("cloth_lods")
        .ok_or_else(|| t.err("cloth_lods", "is required"))?;
    let lods = toml_util::array(lods, &key, 0, MAX_LODS)?;
    let mut cloth_lods = Vec::with_capacity(lods.len());
    for (i, lod) in lods.iter().enumerate() {
        let at = format!("{key}[{i}]");
        let lod = toml_util::int_value(lod, &at, 0, (lod_grids.len() - 1) as u32)?;
        if lod_grids.get(lod as usize).is_none_or(Option::is_none) {
            return Err(toml_util::field(at, "must select a character LOD with a grid"));
        }
        if cloth_lods.contains(&lod) {
            return Err(toml_util::field(at, "LOD is listed twice"));
        }
        cloth_lods.push(lod);
    }
    let mut locked_x = Vec::new();
    if let Some(v) = t.get("locked_x") {
        let key = t.key("locked_x");
        let a = toml_util::array(v, &key, 0, vertices as usize)?;
        let mut seen = BTreeSet::new();
        locked_x.reserve(a.len());
        for (i, x) in a.iter().enumerate() {
            let at = format!("{key}[{i}]");
            let n = toml_util::int_value(x, &at, 0, vertices - 1)?;
            if !seen.insert(n) {
                return Err(toml_util::field(at, format!("vertex {n} is listed twice")));
            }
            locked_x.push(n);
        }
    }
    Ok(ClothModel {
        cloth_lods,
        max_dt,
        damping_base,
        link_k: t.req_float("link_k")?,
        gravity: t.req_floats::<3>("gravity")?,
        locked_x,
        states: PerState::parse(t, parse_cloth_state)?,
    })
}

fn parse_render(t: &Tbl<'_>) -> Result<CloakRender, DescError> {
    t.allow(RENDER_KEYS)?;
    let d = CloakRender::default();
    let addresses = names(Address::ALL, Address::as_str);
    let modes = names(Texture2Mode::ALL, Texture2Mode::as_str);
    let address = t
        .choice("address", &addresses)?
        .and_then(Address::from_name)
        .unwrap_or(d.address);
    let base_op = t
        .choice("base_op", &modes)?
        .and_then(Texture2Mode::from_name)
        .unwrap_or(d.base_op);
    let blend_op = t
        .choice("blend_op", &modes)?
        .and_then(Texture2Mode::from_name)
        .unwrap_or(d.blend_op);
    let lights = match t.get("lights") {
        None => None,
        Some(v) => {
            let key = t.key("lights");
            let a = toml_util::array(v, &key, 2, 2)?;
            let mut out = [CloakLight {
                direction: [0.0, -1.0, 0.0],
                colour: [1.0; 4],
            }; 2];
            for (i, (o, x)) in out.iter_mut().zip(a).enumerate() {
                let at = format!("{key}[{i}]");
                let toml::Value::Table(lt) = x else {
                    return Err(toml_util::field(
                        at,
                        "must be a table with `direction` and `colour`",
                    ));
                };
                let lt = Tbl::at(lt, at);
                lt.allow(LIGHT_KEYS)?;
                let direction = lt.req_floats::<3>("direction")?;
                if direction == [0.0; 3] {
                    return Err(lt.err("direction", "must not be zero"));
                }
                let colour = lt.req_floats::<4>("colour")?;
                if colour.iter().any(|c| !(0.0..=1.0).contains(c)) {
                    return Err(lt.err("colour", "components must be in 0..1"));
                }
                *o = CloakLight { direction, colour };
            }
            Some(out)
        }
    };
    Ok(CloakRender {
        lights,
        two_sided: t.bool("two_sided")?.unwrap_or(d.two_sided),
        address,
        base_op,
        blend_op,
    })
}
