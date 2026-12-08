//! `plug` assets (spec/specs/15-characters.md §4 and §5): the strict TOML plug descriptor (`*.csplug`,
//! CHR-030), its transform (CHR-031), its weapon trail parameters (CHR-032) and its optional `cloak` table
//! (CHR-040 to CHR-043, [`super::cloak`]).
//!
//! - [`parse`] reads and validates a descriptor; every unknown key and invalid value is refused with a
//!   [`DescError`] naming the key. [`validate`] is the kind validator for `cs-pack build`.
//! - [`Plug::to_toml`] writes a descriptor deterministically; parsing what it writes gives the same
//!   [`Plug`].
//! - [`Plug::matrix`] is the plug matrix of CHR-030; [`Trail::edge_colours`] the trail colours of CHR-032.
//!
//! The run time (drawing, trails, cloak simulation) is in `cs-world`. Format version [`FORMAT_VERSION`],
//! documented in `docs/formats/character.md` (`## Plugs`, `## Cloaks`). A change to this API or to the
//! data it accepts is a format change (ARCH-012).

use std::fmt;

use super::cloak::Cloak;
use crate::gltf::json::{self, Number};
use crate::mesh::{Material, MaterialError};
use crate::table::ids::is_valid_asset_id;

/// The `plug` format version.
pub const FORMAT_VERSION: u32 = 3;
/// The asset kind (PKG-082: `*.csplug`).
pub const KIND: &str = "plug";
/// Largest descriptor accepted, checked before parsing.
pub const MAX_PLUG_BYTES: usize = 1024 * 1024;
/// Most trail steps (`trail.steps`, CHR-032).
pub const MAX_TRAIL_STEPS: u32 = 256;
/// Largest joint index a descriptor may name (glTF skins in this crate hold at most 65,536 joints).
pub const MAX_JOINT_INDEX: u32 = 65_535;
/// Longest joint name, in bytes.
pub const MAX_JOINT_NAME_BYTES: usize = 255;
/// Profile default for `trail.step_frames` (CHR-032): frames between trail samples.
pub const DEFAULT_TRAIL_STEP_FRAMES: f32 = 1.0 / 3.0;
/// Profile default for `trail.inner_divisor` (CHR-032): the A edge's RGB divisor.
pub const DEFAULT_TRAIL_INNER_DIVISOR: u32 = 4;

/// Why a TOML descriptor (`*.csplug` or `*.cschr`) was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum DescError {
    /// The file is larger than the format allows.
    #[error("the file is larger than {max} bytes")]
    TooLarge {
        /// The maximum.
        max: usize,
    },
    /// The file is not UTF-8.
    #[error("the file is not UTF-8")]
    Utf8,
    /// The file is not valid TOML.
    #[error("TOML syntax: {0}")]
    Syntax(String),
    /// A key is unknown, missing or has an invalid value.
    #[error("{key}: {reason}")]
    Field {
        /// The key's dotted path, for example `trail.steps` or `cloak.lod_grids[1].rows`.
        key: String,
        /// What is wrong.
        reason: String,
    },
}

impl DescError {
    /// The key the error names, if any.
    #[must_use]
    pub fn key(&self) -> Option<&str> {
        match self {
            DescError::Field { key, .. } => Some(key),
            _ => None,
        }
    }
}

/// A reference to a skeleton joint: by index in the skin's `joints` array (CHR-001) or by node name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum JointRef {
    /// A joint index (TOML integer).
    Index(u32),
    /// A joint name (TOML string), resolved against the skeleton.
    Name(String),
}

impl fmt::Display for JointRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JointRef::Index(i) => write!(f, "joint {i}"),
            JointRef::Name(n) => write!(f, "joint `{n}`"),
        }
    }
}

/// A weapon trail (CHR-032).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Trail {
    /// `steps`: the number N of trail samples, 1 to [`MAX_TRAIL_STEPS`]. With N = 1 nothing is drawn.
    pub steps: u32,
    /// `point_a`: height of the inner edge along the plug's y axis.
    pub point_a: f32,
    /// `point_b`: height of the outer edge along the plug's y axis.
    pub point_b: f32,
    /// `colour`: RGBA8.
    pub colour: [u8; 4],
}

impl Trail {
    /// The colours of sample `j` (CHR-032): the B edge is the trail colour with RGB scaled by (N − j) / N
    /// in integer arithmetic; the A edge is that colour with RGB divided by `inner_divisor` (profile,
    /// default [`DEFAULT_TRAIL_INNER_DIVISOR`]; 0 is treated as 1). Alpha is unchanged. Returns `(a, b)`;
    /// `j` past the last step gives black RGB.
    #[must_use]
    pub fn edge_colours(&self, j: u32, inner_divisor: u32) -> ([u8; 4], [u8; 4]) {
        let n = self.steps.max(1);
        let k = n.saturating_sub(j);
        let [r, g, b, a] = self.colour;
        let scale = |c: u8| u8::try_from(u32::from(c) * k / n).unwrap_or(u8::MAX);
        let outer = [scale(r), scale(g), scale(b), a];
        let d = inner_divisor.max(1);
        let inner = |c: u8| u8::try_from(u32::from(c) / d).unwrap_or(u8::MAX);
        ([inner(outer[0]), inner(outer[1]), inner(outer[2]), a], outer)
    }
}

/// A plug descriptor (CHR-030).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Plug {
    /// `mesh`: the mesh asset drawn (usually progressive). Required unless the plug is a cloak, which must
    /// not have one (its mesh is `cloak.grid`).
    pub mesh: Option<String>,
    /// `material`: the inline classic material (MESH-020) [all defaults].
    pub material: Material,
    /// `joint`: the default joint it attaches to (the profile may override per slot).
    pub joint: JointRef,
    /// `offset` [0, 0, 0].
    pub offset: [f32; 3],
    /// `rotation`: quaternion `[x, y, z, w]` [0, 0, 0, 1]; used normalised, all zero meaning none (CHR-003).
    pub rotation: [f32; 4],
    /// `scale` [1, 1, 1].
    pub scale: [f32; 3],
    /// `trail`: optional weapon trail (CHR-032).
    pub trail: Option<Trail>,
    /// `effect_mesh`: optional mesh for attached glow effects (specs/24).
    pub effect_mesh: Option<String>,
    /// `cloak`: optional cloak parameters (CHR-040).
    pub cloak: Option<Cloak>,
}

impl Plug {
    /// A plug drawing `mesh` at `joint` with default material and transform.
    #[must_use]
    pub fn new(mesh: impl Into<String>, joint: JointRef) -> Plug {
        Plug {
            mesh: Some(mesh.into()),
            material: Material::default(),
            joint,
            offset: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
            trail: None,
            effect_mesh: None,
            cloak: None,
        }
    }

    /// The plug matrix (CHR-030), column-major like glTF, for column vectors: Scale, then Rotation, then a
    /// translation of `offset × scale` (component-wise). The rotation is normalised first; an all-zero
    /// quaternion is no rotation (CHR-003).
    #[must_use]
    pub fn matrix(&self) -> [f32; 16] {
        let [x, y, z, w] = normalised_rotation(self.rotation);
        let r = [
            [
                1.0 - 2.0 * (y * y + z * z),
                2.0 * (x * y + z * w),
                2.0 * (x * z - y * w),
            ],
            [
                2.0 * (x * y - z * w),
                1.0 - 2.0 * (x * x + z * z),
                2.0 * (y * z + x * w),
            ],
            [
                2.0 * (x * z + y * w),
                2.0 * (y * z - x * w),
                1.0 - 2.0 * (x * x + y * y),
            ],
        ];
        let [sx, sy, sz] = self.scale;
        let [ox, oy, oz] = self.offset;
        let [c0, c1, c2] = r;
        let col = |c: [f32; 3], s: f32| [c[0] * s, c[1] * s, c[2] * s];
        let (a, b, c) = (col(c0, sx), col(c1, sy), col(c2, sz));
        [
            a[0],
            a[1],
            a[2],
            0.0,
            b[0],
            b[1],
            b[2],
            0.0,
            c[0],
            c[1],
            c[2],
            0.0,
            ox * sx,
            oy * sy,
            oz * sz,
            1.0,
        ]
    }

    /// Writes the descriptor as TOML. Fields equal to their defaults are left out; the output depends
    /// only on the value (ARCH-031), and [`parse`] reads it back to an equal [`Plug`].
    #[must_use]
    pub fn to_toml(&self) -> String {
        let mut w = toml_util::Writer::default();
        if let Some(m) = &self.mesh {
            w.kv("mesh", &toml_util::string(m));
        }
        w.kv("joint", &toml_util::joint(&self.joint));
        if self.offset != [0.0; 3] {
            w.kv("offset", &toml_util::floats(&self.offset));
        }
        if self.rotation != [0.0, 0.0, 0.0, 1.0] {
            w.kv("rotation", &toml_util::floats(&self.rotation));
        }
        if self.scale != [1.0; 3] {
            w.kv("scale", &toml_util::floats(&self.scale));
        }
        if let Some(e) = &self.effect_mesh {
            w.kv("effect_mesh", &toml_util::string(e));
        }
        if self.material != Material::default() {
            w.json_table("material", &self.material.to_json());
        }
        if let Some(t) = &self.trail {
            w.table("trail");
            w.kv("steps", &t.steps.to_string());
            w.kv("point_a", &toml_util::float(t.point_a));
            w.kv("point_b", &toml_util::float(t.point_b));
            w.kv("colour", &toml_util::ints(&t.colour.map(u32::from)));
        }
        if let Some(c) = &self.cloak {
            c.write(&mut w);
        }
        w.finish()
    }
}

/// The rotation as used (CHR-003): normalised, or identity when all zero (or not finite).
#[must_use]
pub fn normalised_rotation(q: [f32; 4]) -> [f32; 4] {
    let len = q.iter().map(|c| c * c).sum::<f32>().sqrt();
    if len == 0.0 || !len.is_finite() {
        [0.0, 0.0, 0.0, 1.0]
    } else {
        q.map(|c| c / len)
    }
}

/// A summary of a valid plug, from [`validate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PlugInfo {
    /// [`FORMAT_VERSION`].
    pub format_version: u32,
    /// Whether the plug has a trail.
    pub trail: bool,
    /// Whether the plug is a cloak.
    pub cloak: bool,
}

/// Validates a `plug` asset for `cs-pack build` (PKG-091).
///
/// # Errors
/// The first problem found.
pub fn validate(bytes: &[u8]) -> Result<PlugInfo, DescError> {
    let p = parse(bytes)?;
    Ok(PlugInfo {
        format_version: FORMAT_VERSION,
        trail: p.trail.is_some(),
        cloak: p.cloak.is_some(),
    })
}

const PLUG_KEYS: &[&str] = &[
    "mesh",
    "material",
    "joint",
    "offset",
    "rotation",
    "scale",
    "trail",
    "effect_mesh",
    "cloak",
];
const TRAIL_KEYS: &[&str] = &["steps", "point_a", "point_b", "colour"];

/// Parses and validates a plug descriptor (`*.csplug`).
///
/// # Errors
/// The file is too large, not UTF-8 or not TOML, or a key is unknown, missing or invalid
/// ([`DescError::Field`] names it).
pub fn parse(bytes: &[u8]) -> Result<Plug, DescError> {
    let root = toml_util::parse_root(bytes, MAX_PLUG_BYTES)?;
    let t = toml_util::Tbl::root(&root);
    t.allow(PLUG_KEYS)?;
    let cloak = t.table("cloak")?.map(|c| Cloak::parse(&c)).transpose()?;
    let mesh = t.asset_id("mesh")?;
    match (&mesh, &cloak) {
        (None, None) => return Err(t.err("mesh", "is required (unless the plug has a `cloak` table)")),
        (Some(_), Some(_)) => {
            return Err(t.err(
                "mesh",
                "is not allowed with a `cloak` table (the cloak's mesh is `cloak.grid`)",
            ));
        }
        _ => {}
    }
    let material = match t.get("material") {
        None => Material::default(),
        Some(v) => {
            let json = toml_util::to_json(v, "material")?;
            Material::from_json(&json).map_err(|e| material_error(&e))?
        }
    };
    let joint = t
        .joint_ref("joint")?
        .ok_or_else(|| t.err("joint", "is required"))?;
    let offset = t.floats::<3>("offset")?.unwrap_or([0.0; 3]);
    let rotation = t.floats::<4>("rotation")?.unwrap_or([0.0, 0.0, 0.0, 1.0]);
    let scale = t.floats::<3>("scale")?.unwrap_or([1.0; 3]);
    let trail = t.table("trail")?.map(|tr| parse_trail(&tr)).transpose()?;
    let effect_mesh = t.asset_id("effect_mesh")?;
    Ok(Plug {
        mesh,
        material,
        joint,
        offset,
        rotation,
        scale,
        trail,
        effect_mesh,
        cloak,
    })
}

fn material_error(e: &MaterialError) -> DescError {
    DescError::Field {
        key: if e.field.is_empty() {
            "material".into()
        } else {
            format!("material.{}", e.field)
        },
        reason: e.reason.clone(),
    }
}

fn parse_trail(t: &toml_util::Tbl<'_>) -> Result<Trail, DescError> {
    t.allow(TRAIL_KEYS)?;
    let steps = t.req_u32("steps", 1, MAX_TRAIL_STEPS)?;
    let point_a = t.req_float("point_a")?;
    let point_b = t.req_float("point_b")?;
    let colour = t.req_ints::<4>("colour", 255)?;
    Ok(Trail {
        steps,
        point_a,
        point_b,
        colour: colour.map(|c| u8::try_from(c).unwrap_or(u8::MAX)),
    })
}

/// Strict TOML reading and deterministic TOML writing shared by the plug, cloak and character formats.
pub(crate) mod toml_util {
    use std::fmt::Write as _;

    use super::{
        DescError, JointRef, MAX_JOINT_INDEX, MAX_JOINT_NAME_BYTES, Number, is_valid_asset_id, json,
    };

    /// Parses the file's root table after checking its size and encoding.
    pub(crate) fn parse_root(bytes: &[u8], max: usize) -> Result<toml::Table, DescError> {
        if bytes.len() > max {
            return Err(DescError::TooLarge { max });
        }
        let text = std::str::from_utf8(bytes).map_err(|_| DescError::Utf8)?;
        text.parse::<toml::Table>()
            .map_err(|e| DescError::Syntax(e.to_string().trim_end().to_owned()))
    }

    fn type_name(v: &toml::Value) -> &'static str {
        match v {
            toml::Value::String(_) => "a string",
            toml::Value::Integer(_) => "an integer",
            toml::Value::Float(_) => "a float",
            toml::Value::Boolean(_) => "a boolean",
            toml::Value::Datetime(_) => "a date-time",
            toml::Value::Array(_) => "an array",
            toml::Value::Table(_) => "a table",
        }
    }

    /// A field error at `key`.
    pub(crate) fn field(key: impl Into<String>, reason: impl Into<String>) -> DescError {
        DescError::Field {
            key: key.into(),
            reason: reason.into(),
        }
    }

    /// A number as a finite `f32` (TOML integers accepted).
    pub(crate) fn float_value(v: &toml::Value, key: &str) -> Result<f32, DescError> {
        let f = match v {
            toml::Value::Float(f) => *f,
            toml::Value::Integer(i) => *i as f64,
            other => return Err(field(key, format!("must be a number, not {}", type_name(other)))),
        };
        let f32v = f as f32;
        if f32v.is_finite() {
            Ok(f32v)
        } else {
            Err(field(key, "must be a finite 32-bit number"))
        }
    }

    /// An integer in `min..=max`.
    pub(crate) fn int_value(v: &toml::Value, key: &str, min: u32, max: u32) -> Result<u32, DescError> {
        let toml::Value::Integer(i) = v else {
            return Err(field(key, format!("must be an integer, not {}", type_name(v))));
        };
        u32::try_from(*i)
            .ok()
            .filter(|i| (min..=max).contains(i))
            .ok_or_else(|| field(key, format!("{i} is outside {min}..={max}")))
    }

    /// An array of at most `max` values, checked before anything is converted.
    pub(crate) fn array<'v>(
        v: &'v toml::Value,
        key: &str,
        min: usize,
        max: usize,
    ) -> Result<&'v [toml::Value], DescError> {
        let toml::Value::Array(a) = v else {
            return Err(field(key, format!("must be an array, not {}", type_name(v))));
        };
        if a.len() < min || a.len() > max {
            return Err(field(
                key,
                format!("has {} entries; {min} to {max} are allowed", a.len()),
            ));
        }
        Ok(a)
    }

    /// A joint reference: an index or a name.
    pub(crate) fn joint_value(v: &toml::Value, key: &str) -> Result<JointRef, DescError> {
        match v {
            toml::Value::Integer(_) => Ok(JointRef::Index(int_value(v, key, 0, MAX_JOINT_INDEX)?)),
            toml::Value::String(s) => {
                if s.is_empty() || s.len() > MAX_JOINT_NAME_BYTES || s.chars().any(char::is_control) {
                    Err(field(
                        key,
                        format!(
                            "a joint name must be 1 to {MAX_JOINT_NAME_BYTES} bytes without control characters"
                        ),
                    ))
                } else {
                    Ok(JointRef::Name(s.clone()))
                }
            }
            other => Err(field(
                key,
                format!("must be a joint index or name, not {}", type_name(other)),
            )),
        }
    }

    /// An asset ID string (PKG-010, PKG-012).
    pub(crate) fn asset_id_value(v: &toml::Value, key: &str) -> Result<String, DescError> {
        let toml::Value::String(s) = v else {
            return Err(field(
                key,
                format!("must be an asset ID string, not {}", type_name(v)),
            ));
        };
        if is_valid_asset_id(s) {
            Ok(s.clone())
        } else {
            Err(field(key, format!("`{s}` is not a valid asset ID (PKG-010)")))
        }
    }

    /// A table being read, with its dotted path.
    #[derive(Debug, Clone)]
    pub(crate) struct Tbl<'a> {
        t: &'a toml::Table,
        at: String,
    }

    impl<'a> Tbl<'a> {
        /// The root table.
        pub(crate) fn root(t: &'a toml::Table) -> Tbl<'a> {
            Tbl { t, at: String::new() }
        }

        /// A table at `at`.
        pub(crate) fn at(t: &'a toml::Table, at: String) -> Tbl<'a> {
            Tbl { t, at }
        }

        /// The dotted path of `k`.
        pub(crate) fn key(&self, k: &str) -> String {
            if self.at.is_empty() {
                k.to_owned()
            } else {
                format!("{}.{k}", self.at)
            }
        }

        /// An error at `k`.
        pub(crate) fn err(&self, k: &str, reason: impl Into<String>) -> DescError {
            field(self.key(k), reason)
        }

        /// The underlying table.
        pub(crate) fn inner(&self) -> &'a toml::Table {
            self.t
        }

        /// Refuses any key outside `keys`.
        pub(crate) fn allow(&self, keys: &[&str]) -> Result<(), DescError> {
            match self.t.keys().find(|k| !keys.contains(&k.as_str())) {
                Some(k) => Err(self.err(k, format!("unknown key (allowed: {})", keys.join(", ")))),
                None => Ok(()),
            }
        }

        /// The value of `k`.
        pub(crate) fn get(&self, k: &str) -> Option<&'a toml::Value> {
            self.t.get(k)
        }

        fn req(&self, k: &str) -> Result<&'a toml::Value, DescError> {
            self.get(k).ok_or_else(|| self.err(k, "is required"))
        }

        /// An optional sub-table.
        pub(crate) fn table(&self, k: &str) -> Result<Option<Tbl<'a>>, DescError> {
            match self.get(k) {
                None => Ok(None),
                Some(toml::Value::Table(t)) => Ok(Some(Tbl::at(t, self.key(k)))),
                Some(other) => Err(self.err(k, format!("must be a table, not {}", type_name(other)))),
            }
        }

        /// A required sub-table.
        pub(crate) fn req_table(&self, k: &str) -> Result<Tbl<'a>, DescError> {
            self.table(k)?.ok_or_else(|| self.err(k, "is required"))
        }

        /// An optional boolean.
        pub(crate) fn bool(&self, k: &str) -> Result<Option<bool>, DescError> {
            match self.get(k) {
                None => Ok(None),
                Some(toml::Value::Boolean(b)) => Ok(Some(*b)),
                Some(other) => Err(self.err(k, format!("must be true or false, not {}", type_name(other)))),
            }
        }

        /// An optional string from `choices`.
        pub(crate) fn choice(
            &self,
            k: &str,
            choices: &[&'static str],
        ) -> Result<Option<&'static str>, DescError> {
            match self.get(k) {
                None => Ok(None),
                Some(toml::Value::String(s)) => choices
                    .iter()
                    .find(|c| **c == s.as_str())
                    .copied()
                    .map(Some)
                    .ok_or_else(|| self.err(k, format!("`{s}` is not one of: {}", choices.join(", ")))),
                Some(other) => Err(self.err(
                    k,
                    format!("must be one of: {}, not {}", choices.join(", "), type_name(other)),
                )),
            }
        }

        /// An optional asset ID.
        pub(crate) fn asset_id(&self, k: &str) -> Result<Option<String>, DescError> {
            self.get(k).map(|v| asset_id_value(v, &self.key(k))).transpose()
        }

        /// A required asset ID.
        pub(crate) fn req_asset_id(&self, k: &str) -> Result<String, DescError> {
            asset_id_value(self.req(k)?, &self.key(k))
        }

        /// An optional joint reference.
        pub(crate) fn joint_ref(&self, k: &str) -> Result<Option<JointRef>, DescError> {
            self.get(k).map(|v| joint_value(v, &self.key(k))).transpose()
        }

        /// A required finite `f32`.
        pub(crate) fn req_float(&self, k: &str) -> Result<f32, DescError> {
            float_value(self.req(k)?, &self.key(k))
        }

        /// An optional array of exactly `N` finite `f32`.
        pub(crate) fn floats<const N: usize>(&self, k: &str) -> Result<Option<[f32; N]>, DescError> {
            let Some(v) = self.get(k) else {
                return Ok(None);
            };
            let key = self.key(k);
            let a = array(v, &key, N, N)?;
            let mut out = [0.0; N];
            for (i, (o, x)) in out.iter_mut().zip(a).enumerate() {
                *o = float_value(x, &format!("{key}[{i}]"))?;
            }
            Ok(Some(out))
        }

        /// A required array of exactly `N` finite `f32`.
        pub(crate) fn req_floats<const N: usize>(&self, k: &str) -> Result<[f32; N], DescError> {
            self.floats::<N>(k)?.ok_or_else(|| self.err(k, "is required"))
        }

        /// A required integer in `min..=max`.
        pub(crate) fn req_u32(&self, k: &str, min: u32, max: u32) -> Result<u32, DescError> {
            int_value(self.req(k)?, &self.key(k), min, max)
        }

        /// A required array of exactly `N` integers in `0..=max`.
        pub(crate) fn req_ints<const N: usize>(&self, k: &str, max: u32) -> Result<[u32; N], DescError> {
            let key = self.key(k);
            let a = array(self.req(k)?, &key, N, N)?;
            let mut out = [0; N];
            for (i, (o, x)) in out.iter_mut().zip(a).enumerate() {
                *o = int_value(x, &format!("{key}[{i}]"), 0, max)?;
            }
            Ok(out)
        }
    }

    /// Converts a TOML value to the JSON model, for formats defined in JSON (the classic material).
    pub(crate) fn to_json(v: &toml::Value, key: &str) -> Result<json::Value, DescError> {
        Ok(match v {
            toml::Value::String(s) => json::Value::String(s.clone()),
            toml::Value::Integer(i) => json::Value::Number(match u64::try_from(*i) {
                Ok(u) => Number::UInt(u),
                Err(_) => Number::Int(*i),
            }),
            toml::Value::Float(f) => {
                if !f.is_finite() {
                    return Err(field(key, "must be finite"));
                }
                json::Value::Number(Number::Float(*f))
            }
            toml::Value::Boolean(b) => json::Value::Bool(*b),
            toml::Value::Datetime(_) => return Err(field(key, "a date-time is not allowed here")),
            toml::Value::Array(a) => json::Value::Array(
                a.iter()
                    .enumerate()
                    .map(|(i, x)| to_json(x, &format!("{key}[{i}]")))
                    .collect::<Result<_, _>>()?,
            ),
            toml::Value::Table(t) => json::Value::Object(
                t.iter()
                    .map(|(k, x)| Ok((k.clone(), to_json(x, &format!("{key}.{k}"))?)))
                    .collect::<Result<_, DescError>>()?,
            ),
        })
    }

    /// A TOML basic string.
    pub(crate) fn string(s: &str) -> String {
        let mut out = String::with_capacity(s.len() + 2);
        out.push('"');
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\t' => out.push_str("\\t"),
                '\r' => out.push_str("\\r"),
                c if c.is_control() => {
                    let _ = write!(out, "\\u{:04X}", u32::from(c));
                }
                c => out.push(c),
            }
        }
        out.push('"');
        out
    }

    /// A TOML key: bare when possible, quoted otherwise.
    pub(crate) fn key(k: &str) -> String {
        if !k.is_empty()
            && k.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            k.to_owned()
        } else {
            string(k)
        }
    }

    /// A float in its shortest round-trip form, always a TOML float (with a `.` or an exponent). A value
    /// that is exactly an `f32` is written in the `f32`'s shortest form when that text, read as `f64` (as
    /// the TOML parser does) and narrowed, gives the same `f32` back; otherwise in the exact `f64` form, so
    /// that reading always gives the written value (ARCH-031).
    pub(crate) fn float64(v: f64) -> String {
        let narrow = v as f32;
        let s = if f64::from(narrow).to_bits() == v.to_bits() {
            let short = format!("{narrow:?}");
            let same = short
                .parse::<f64>()
                .is_ok_and(|x| (x as f32).to_bits() == narrow.to_bits());
            if same { short } else { format!("{v:?}") }
        } else {
            format!("{v:?}")
        };
        if s.contains(['.', 'e', 'E']) || s.contains("inf") || s.contains("NaN") {
            s
        } else {
            format!("{s}.0")
        }
    }

    /// An `f32` value.
    pub(crate) fn float(v: f32) -> String {
        float64(f64::from(v))
    }

    /// An array of floats.
    pub(crate) fn floats(v: &[f32]) -> String {
        let items: Vec<String> = v.iter().map(|x| float(*x)).collect();
        format!("[{}]", items.join(", "))
    }

    /// An array of integers.
    pub(crate) fn ints(v: &[u32]) -> String {
        let items: Vec<String> = v.iter().map(u32::to_string).collect();
        format!("[{}]", items.join(", "))
    }

    /// A joint reference.
    pub(crate) fn joint(j: &JointRef) -> String {
        match j {
            JointRef::Index(i) => i.to_string(),
            JointRef::Name(n) => string(n),
        }
    }

    /// A JSON value as an inline TOML value.
    pub(crate) fn json_inline(v: &json::Value) -> String {
        match v {
            json::Value::Null => "\"\"".to_owned(),
            json::Value::Bool(b) => b.to_string(),
            json::Value::Number(Number::UInt(u)) => u.to_string(),
            json::Value::Number(Number::Int(i)) => i.to_string(),
            json::Value::Number(Number::Float(f)) => float64(*f),
            json::Value::String(s) => string(s),
            json::Value::Array(a) => {
                let items: Vec<String> = a.iter().map(json_inline).collect();
                format!("[{}]", items.join(", "))
            }
            json::Value::Object(o) => {
                let items: Vec<String> = o
                    .iter()
                    .map(|(k, x)| format!("{} = {}", key(k), json_inline(x)))
                    .collect();
                format!("{{ {} }}", items.join(", "))
            }
        }
    }

    /// Writes a TOML document line by line.
    #[derive(Debug, Default)]
    pub(crate) struct Writer {
        out: String,
    }

    impl Writer {
        /// `k = v` (v already formatted).
        pub(crate) fn kv(&mut self, k: &str, v: &str) {
            let _ = writeln!(self.out, "{} = {v}", key(k));
        }

        /// A `[path]` header (path segments already joined; each is written as a key).
        pub(crate) fn table(&mut self, path: &str) {
            self.header("[", path, "]");
        }

        fn header(&mut self, open: &str, path: &str, close: &str) {
            if !self.out.is_empty() {
                self.out.push('\n');
            }
            let _ = writeln!(self.out, "{open}{path}{close}");
        }

        /// A JSON object as a TOML table `[name]` of inline values.
        pub(crate) fn json_table(&mut self, name: &str, v: &json::Value) {
            self.table(name);
            if let Some(o) = v.as_object() {
                for (k, x) in o {
                    self.kv(k, &json_inline(x));
                }
            }
        }

        /// The document.
        pub(crate) fn finish(self) -> String {
            self.out
        }
    }
}
