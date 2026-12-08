//! The classic material (MESH-020 to MESH-023): the typed `CS_material` model, its strict parser and
//! writer, profile defaults, the pass a material is drawn in, and frame-texture timing.

use std::fmt;

use crate::gltf::json::{Object, Value};
use crate::table::ids::is_valid_asset_id;

/// Most entries in `texture_frames`.
pub const MAX_TEXTURE_FRAMES: usize = 1024;

/// Why a `CS_material` was refused: the field and the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterialError {
    /// The field (`CS_material` key), or empty for the object itself.
    pub field: String,
    /// What is wrong.
    pub reason: String,
}

impl fmt::Display for MaterialError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.field.is_empty() {
            write!(f, "CS_material: {}", self.reason)
        } else {
            write!(f, "CS_material.{}: {}", self.field, self.reason)
        }
    }
}

impl std::error::Error for MaterialError {}

fn bad(field: &str, reason: impl Into<String>) -> MaterialError {
    MaterialError {
        field: field.to_owned(),
        reason: reason.into(),
    }
}

macro_rules! names {
    ($(#[$m:meta])* $name:ident { $($(#[$vm:meta])* $v:ident = $s:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name { $($(#[$vm])* $v),+ }

        impl $name {
            /// Every value, in declaration order.
            pub const ALL: &'static [$name] = &[$($name::$v),+];

            /// The JSON name.
            #[must_use]
            pub fn as_str(self) -> &'static str {
                match self { $($name::$v => $s),+ }
            }

            /// Parses the JSON name.
            #[must_use]
            pub fn from_name(s: &str) -> Option<$name> {
                match s { $($s => Some($name::$v),)+ _ => None }
            }

            fn expected() -> String {
                [$($s),+].join(", ")
            }
        }
    };
}

names!(
    /// How the second texture stage combines (`texture2_mode`).
    Texture2Mode {
        /// `modulate`: multiply.
        Modulate = "modulate",
        /// `modulate2x`: multiply, then double.
        Modulate2x = "modulate2x",
        /// `add`.
        Add = "add",
        /// `blend_by_alpha`: blend by the second texture's alpha.
        BlendByAlpha = "blend_by_alpha",
    }
);

names!(
    /// Texture coordinates of the second stage (`texture2_uv`).
    Texture2Uv {
        /// `uv0`: `TEXCOORD_0`.
        Uv0 = "uv0",
        /// `uv1`: `TEXCOORD_1`.
        Uv1 = "uv1",
        /// `reflection`: generated reflection vectors.
        Reflection = "reflection",
    }
);

names!(
    /// Colour operation (`colour_op`).
    ColourOp {
        /// `modulate`: lit colour × texture.
        Modulate = "modulate",
        /// `modulate2x`: twice the product of lit colour and texture.
        Modulate2x = "modulate2x",
        /// `add`: lit colour + texture.
        Add = "add",
        /// `add_signed`: lit colour + texture − 0.5.
        AddSigned = "add_signed",
        /// `modulate_add`: lit colour × texture + lit colour.
        ModulateAdd = "modulate_add",
        /// `texture`: texture only.
        Texture = "texture",
        /// `texture_squared`: texture × texture.
        TextureSquared = "texture_squared",
        /// `diffuse`: lit colour only.
        Diffuse = "diffuse",
    }
);

names!(
    /// Where alpha comes from (`alpha_source`).
    AlphaSource {
        /// `texture`.
        Texture = "texture",
        /// `vertex`.
        Vertex = "vertex",
        /// `vertex_x_texture`.
        VertexTimesTexture = "vertex_x_texture",
    }
);

names!(
    /// A blend factor.
    BlendFactor {
        /// `zero`.
        Zero = "zero",
        /// `one`.
        One = "one",
        /// `src_colour`.
        SrcColour = "src_colour",
        /// `inv_src_colour`.
        InvSrcColour = "inv_src_colour",
        /// `src_alpha`.
        SrcAlpha = "src_alpha",
        /// `inv_src_alpha`.
        InvSrcAlpha = "inv_src_alpha",
        /// `dst_colour`.
        DstColour = "dst_colour",
        /// `inv_dst_colour`.
        InvDstColour = "inv_dst_colour",
        /// `dst_alpha`.
        DstAlpha = "dst_alpha",
        /// `inv_dst_alpha`.
        InvDstAlpha = "inv_dst_alpha",
    }
);

names!(
    /// An alpha-test comparison.
    Comparison {
        /// `never`.
        Never = "never",
        /// `less`.
        Less = "less",
        /// `equal`.
        Equal = "equal",
        /// `less_equal`.
        LessEqual = "less_equal",
        /// `greater`.
        Greater = "greater",
        /// `not_equal`.
        NotEqual = "not_equal",
        /// `greater_equal`.
        GreaterEqual = "greater_equal",
        /// `always`.
        Always = "always",
    }
);

names!(
    /// Texture filter (`filter`).
    Filter {
        /// `linear`.
        Linear = "linear",
        /// `point`.
        Point = "point",
    }
);

names!(
    /// Mipmap filter (`mip_filter`).
    MipFilter {
        /// `linear`.
        Linear = "linear",
        /// `point`.
        Point = "point",
        /// `none`: no mipmaps.
        None = "none",
    }
);

names!(
    /// Texture addressing (`address`).
    Address {
        /// `wrap`.
        Wrap = "wrap",
        /// `clamp`.
        Clamp = "clamp",
        /// `mirror`.
        Mirror = "mirror",
    }
);

names!(
    /// Transparent pass group (`sort_group`).
    SortGroup {
        /// `first`: drawn before the `normal` group.
        First = "first",
        /// `normal`.
        Normal = "normal",
    }
);

/// Blending (`blend`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Blend {
    /// `"opaque"`.
    #[default]
    Opaque,
    /// `{"src": …, "dst": …}`.
    Factors {
        /// Source factor.
        src: BlendFactor,
        /// Destination factor.
        dst: BlendFactor,
    },
}

/// Alpha test (`alpha_test`): `"none"` or `"<comparison> <reference>"`, the reference a number from 0 to 1
/// compared with the fragment's alpha (0..1).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum AlphaTest {
    /// `"none"`.
    #[default]
    Disabled,
    /// A comparison against a reference.
    Compare(Comparison, f32),
}

/// The texture source of the first stage.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum TextureSource {
    /// No texture.
    #[default]
    None,
    /// `texture`: a texture or texture-sequence asset ID.
    Single(String),
    /// `texture_frames` with `texture_fps` (MESH-022); `None` entries draw no texture on that frame.
    Frames {
        /// Frames per second.
        fps: f32,
        /// Frame textures.
        frames: Vec<Option<String>>,
    },
}

/// The optional second texture stage.
#[derive(Debug, Clone, PartialEq)]
pub struct SecondStage {
    /// `texture2`: asset ID.
    pub texture: String,
    /// `texture2_mode` (default: modulate).
    pub mode: Texture2Mode,
    /// `texture2_uv` (default: uv0).
    pub uv: Texture2Uv,
}

/// A classic material (MESH-020). Fields that default to the profile are `None` when not set.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Material {
    /// Diffuse RGBA (default: 1, 1, 1, 1).
    pub diffuse: [f32; 4],
    /// Ambient RGBA (default: 1, 1, 1, 1).
    pub ambient: [f32; 4],
    /// Specular RGBA (default: 0, 0, 0, 1).
    pub specular: [f32; 4],
    /// Emissive RGBA (default: 0, 0, 0, 1).
    pub emissive: [f32; 4],
    /// Specular exponent (default: 0: no specular).
    pub specular_power: f32,
    /// Lit by scene lights (default: true).
    pub lit: bool,
    /// First texture stage (default: none).
    pub texture: TextureSource,
    /// Second texture stage (default: none).
    pub texture2: Option<SecondStage>,
    /// Colour operation (default: modulate).
    pub colour_op: ColourOp,
    /// Alpha source (default: texture).
    pub alpha_source: AlphaSource,
    /// Blending (default: opaque).
    pub blend: Blend,
    /// Alpha test (default: profile default).
    pub alpha_test: Option<AlphaTest>,
    /// Depth test (default: true).
    pub depth_test: bool,
    /// Depth write (default: true).
    pub depth_write: bool,
    /// Two-sided (default: false).
    pub two_sided: bool,
    /// Affected by fog (default: true).
    pub fog: bool,
    /// Texture filter (default: profile default).
    pub filter: Option<Filter>,
    /// Mipmap filter (default: profile default).
    pub mip_filter: Option<MipFilter>,
    /// Mipmap LOD bias (default: profile default).
    pub lod_bias: Option<f32>,
    /// Addressing (default: profile default).
    pub address: Option<Address>,
    /// Transparent pass group (default: normal).
    pub sort_group: SortGroup,
}

/// Default diffuse and ambient: white.
pub const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
/// Default specular and emissive: opaque black.
pub const BLACK: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
/// Default `texture_fps`.
pub const DEFAULT_TEXTURE_FPS: f32 = 10.0;

impl Default for Material {
    fn default() -> Self {
        Material {
            diffuse: WHITE,
            ambient: WHITE,
            specular: BLACK,
            emissive: BLACK,
            specular_power: 0.0,
            lit: true,
            texture: TextureSource::None,
            texture2: None,
            colour_op: ColourOp::Modulate,
            alpha_source: AlphaSource::Texture,
            blend: Blend::Opaque,
            alpha_test: None,
            depth_test: true,
            depth_write: true,
            two_sided: false,
            fog: true,
            filter: None,
            mip_filter: None,
            lod_bias: None,
            address: None,
            sort_group: SortGroup::Normal,
        }
    }
}

/// The render pass a material is drawn in (MESH-021).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Pass {
    /// The opaque pass.
    Opaque,
    /// The sorted transparent pass.
    Transparent,
}

/// Profile defaults for the fields a material may leave to the profile (MESH-023). The engine defaults,
/// used when a profile sets nothing: no alpha test, linear filtering, linear mipmaps, bias 0, wrap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MaterialDefaults {
    /// Alpha test.
    pub alpha_test: AlphaTest,
    /// Texture filter.
    pub filter: Filter,
    /// Mipmap filter.
    pub mip_filter: MipFilter,
    /// Mipmap LOD bias.
    pub lod_bias: f32,
    /// Addressing.
    pub address: Address,
}

impl Default for MaterialDefaults {
    fn default() -> Self {
        MaterialDefaults {
            alpha_test: AlphaTest::Disabled,
            filter: Filter::Linear,
            mip_filter: MipFilter::Linear,
            lod_bias: 0.0,
            address: Address::Wrap,
        }
    }
}

/// Sampling state after applying profile defaults.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sampling {
    /// Texture filter.
    pub filter: Filter,
    /// Mipmap filter.
    pub mip_filter: MipFilter,
    /// Mipmap LOD bias.
    pub lod_bias: f32,
    /// Addressing.
    pub address: Address,
}

const KEYS: &[&str] = &[
    "diffuse",
    "ambient",
    "specular",
    "emissive",
    "specular_power",
    "lit",
    "texture",
    "texture_fps",
    "texture_frames",
    "texture2",
    "texture2_mode",
    "texture2_uv",
    "colour_op",
    "alpha_source",
    "blend",
    "alpha_test",
    "depth_test",
    "depth_write",
    "two_sided",
    "fog",
    "filter",
    "mip_filter",
    "lod_bias",
    "address",
    "sort_group",
    // glTF property members every extension object may carry; ignored.
    "extensions",
    "extras",
];

fn colour(v: &Value, field: &str) -> Result<[f32; 4], MaterialError> {
    let a = v
        .as_array()
        .filter(|a| a.len() == 4)
        .ok_or_else(|| bad(field, "must be an array of 4 numbers (RGBA)"))?;
    let mut out = [0.0f32; 4];
    for (o, x) in out.iter_mut().zip(a) {
        let f = x
            .as_f64()
            .ok_or_else(|| bad(field, "must be an array of 4 numbers (RGBA)"))?;
        if !(0.0..=1.0).contains(&f) {
            return Err(bad(field, format!("component {f} is outside 0..1")));
        }
        *o = f as f32;
    }
    Ok(out)
}

fn boolean(v: &Value, field: &str) -> Result<bool, MaterialError> {
    v.as_bool().ok_or_else(|| bad(field, "must be true or false"))
}

fn number(v: &Value, field: &str) -> Result<f32, MaterialError> {
    let f = v.as_f64().ok_or_else(|| bad(field, "must be a number"))? as f32;
    if f.is_finite() {
        Ok(f)
    } else {
        Err(bad(field, "must be a finite 32-bit number"))
    }
}

fn asset_id(v: &Value, field: &str) -> Result<String, MaterialError> {
    let s = v
        .as_str()
        .ok_or_else(|| bad(field, "must be an asset ID string"))?;
    if is_valid_asset_id(s) {
        Ok(s.to_owned())
    } else {
        Err(bad(field, format!("`{s}` is not a valid asset ID (PKG-010)")))
    }
}

fn name<T>(v: &Value, field: &str, parse: fn(&str) -> Option<T>, expected: &str) -> Result<T, MaterialError> {
    let s = v
        .as_str()
        .ok_or_else(|| bad(field, format!("must be one of: {expected}")))?;
    parse(s).ok_or_else(|| bad(field, format!("`{s}` is not one of: {expected}")))
}

fn alpha_test(v: &Value) -> Result<AlphaTest, MaterialError> {
    const F: &str = "alpha_test";
    let s = v
        .as_str()
        .ok_or_else(|| bad(F, "must be \"none\" or \"<comparison> <reference>\""))?;
    if s == "none" {
        return Ok(AlphaTest::Disabled);
    }
    let (cmp, reference) = s.split_once(' ').ok_or_else(|| {
        bad(
            F,
            format!("`{s}` is not \"none\" or \"<comparison> <reference>\""),
        )
    })?;
    let cmp = Comparison::from_name(cmp)
        .ok_or_else(|| bad(F, format!("`{cmp}` is not one of: {}", Comparison::expected())))?;
    let r: f32 = reference
        .parse()
        .ok()
        .filter(|r: &f32| r.is_finite() && reference.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
        .ok_or_else(|| bad(F, format!("reference `{reference}` is not a decimal number")))?;
    if !(0.0..=1.0).contains(&r) {
        return Err(bad(F, format!("reference {r} is outside 0..1")));
    }
    Ok(AlphaTest::Compare(cmp, r))
}

fn blend(v: &Value) -> Result<Blend, MaterialError> {
    const F: &str = "blend";
    if v.as_str() == Some("opaque") {
        return Ok(Blend::Opaque);
    }
    let o = v
        .as_object()
        .ok_or_else(|| bad(F, "must be \"opaque\" or an object with `src` and `dst`"))?;
    if let Some(k) = o.keys().find(|k| *k != "src" && *k != "dst") {
        return Err(bad(F, format!("unknown key `{k}` (only `src` and `dst`)")));
    }
    let factor = |key: &str| -> Result<BlendFactor, MaterialError> {
        let field = format!("blend.{key}");
        let x = o.get(key).ok_or_else(|| bad(&field, "is required"))?;
        name(x, &field, BlendFactor::from_name, &BlendFactor::expected())
    };
    Ok(Blend::Factors {
        src: factor("src")?,
        dst: factor("dst")?,
    })
}

impl Material {
    /// Parses a `CS_material` extension object. Unknown keys and every invalid value are refused.
    ///
    /// # Errors
    /// The first field in error, with the reason.
    pub fn from_json(v: &Value) -> Result<Material, MaterialError> {
        let o = v.as_object().ok_or_else(|| bad("", "must be a JSON object"))?;
        if let Some(k) = o.keys().find(|k| !KEYS.contains(&k.as_str())) {
            return Err(bad(k, "unknown field"));
        }
        let mut m = Material::default();
        let get = |k: &str| o.get(k);
        for (key, slot) in [
            ("diffuse", &mut m.diffuse),
            ("ambient", &mut m.ambient),
            ("specular", &mut m.specular),
            ("emissive", &mut m.emissive),
        ] {
            if let Some(x) = get(key) {
                *slot = colour(x, key)?;
            }
        }
        if let Some(x) = get("specular_power") {
            m.specular_power = number(x, "specular_power")?;
            if m.specular_power < 0.0 {
                return Err(bad("specular_power", "must not be negative"));
            }
        }
        if let Some(x) = get("lit") {
            m.lit = boolean(x, "lit")?;
        }
        m.texture = match (get("texture"), get("texture_frames"), get("texture_fps")) {
            (Some(_), Some(_), _) => {
                return Err(bad("texture_frames", "cannot be combined with `texture`"));
            }
            (_, None, Some(_)) => return Err(bad("texture_fps", "applies only with `texture_frames`")),
            (Some(t), None, None) => TextureSource::Single(asset_id(t, "texture")?),
            (None, Some(frames), fps) => {
                let fps = match fps {
                    Some(f) => number(f, "texture_fps")?,
                    None => DEFAULT_TEXTURE_FPS,
                };
                if fps < 0.0 {
                    return Err(bad("texture_fps", "must not be negative"));
                }
                let list = frames
                    .as_array()
                    .ok_or_else(|| bad("texture_frames", "must be an array of asset IDs or empty strings"))?;
                if list.is_empty() || list.len() > MAX_TEXTURE_FRAMES {
                    return Err(bad(
                        "texture_frames",
                        format!("must hold 1 to {MAX_TEXTURE_FRAMES} entries"),
                    ));
                }
                let frames = list
                    .iter()
                    .enumerate()
                    .map(|(i, f)| {
                        let field = format!("texture_frames[{i}]");
                        match f.as_str() {
                            Some("") => Ok(None),
                            _ => asset_id(f, &field).map(Some),
                        }
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                TextureSource::Frames { fps, frames }
            }
            (None, None, None) => TextureSource::None,
        };
        m.texture2 = match get("texture2") {
            Some(t) => Some(SecondStage {
                texture: asset_id(t, "texture2")?,
                mode: match get("texture2_mode") {
                    Some(x) => name(
                        x,
                        "texture2_mode",
                        Texture2Mode::from_name,
                        &Texture2Mode::expected(),
                    )?,
                    None => Texture2Mode::Modulate,
                },
                uv: match get("texture2_uv") {
                    Some(x) => name(x, "texture2_uv", Texture2Uv::from_name, &Texture2Uv::expected())?,
                    None => Texture2Uv::Uv0,
                },
            }),
            None => {
                for k in ["texture2_mode", "texture2_uv"] {
                    if get(k).is_some() {
                        return Err(bad(k, "applies only with `texture2`"));
                    }
                }
                None
            }
        };
        if let Some(x) = get("colour_op") {
            m.colour_op = name(x, "colour_op", ColourOp::from_name, &ColourOp::expected())?;
        }
        if let Some(x) = get("alpha_source") {
            m.alpha_source = name(
                x,
                "alpha_source",
                AlphaSource::from_name,
                &AlphaSource::expected(),
            )?;
        }
        if let Some(x) = get("blend") {
            m.blend = blend(x)?;
        }
        if let Some(x) = get("alpha_test") {
            m.alpha_test = Some(alpha_test(x)?);
        }
        for (key, slot) in [
            ("depth_test", &mut m.depth_test),
            ("depth_write", &mut m.depth_write),
            ("two_sided", &mut m.two_sided),
            ("fog", &mut m.fog),
        ] {
            if let Some(x) = get(key) {
                *slot = boolean(x, key)?;
            }
        }
        if let Some(x) = get("filter") {
            m.filter = Some(name(x, "filter", Filter::from_name, &Filter::expected())?);
        }
        if let Some(x) = get("mip_filter") {
            m.mip_filter = Some(name(
                x,
                "mip_filter",
                MipFilter::from_name,
                &MipFilter::expected(),
            )?);
        }
        if let Some(x) = get("lod_bias") {
            m.lod_bias = Some(number(x, "lod_bias")?);
        }
        if let Some(x) = get("address") {
            m.address = Some(name(x, "address", Address::from_name, &Address::expected())?);
        }
        if let Some(x) = get("sort_group") {
            m.sort_group = name(x, "sort_group", SortGroup::from_name, &SortGroup::expected())?;
        }
        Ok(m)
    }

    /// The `CS_material` object, writing only fields that differ from their defaults (so
    /// `from_json(to_json(m)) == m`).
    #[must_use]
    pub fn to_json(&self) -> Value {
        let d = Material::default();
        let mut o = Object::new();
        let mut put = |k: &str, v: Value| {
            o.insert(k.to_owned(), v);
        };
        let rgba = |c: &[f32; 4]| Value::Array(c.iter().map(|x| Value::float(f64::from(*x))).collect());
        for (k, c, dc) in [
            ("diffuse", &self.diffuse, &d.diffuse),
            ("ambient", &self.ambient, &d.ambient),
            ("specular", &self.specular, &d.specular),
            ("emissive", &self.emissive, &d.emissive),
        ] {
            if c != dc {
                put(k, rgba(c));
            }
        }
        if self.specular_power != d.specular_power {
            put("specular_power", Value::float(f64::from(self.specular_power)));
        }
        if self.lit != d.lit {
            put("lit", Value::Bool(self.lit));
        }
        match &self.texture {
            TextureSource::None => {}
            TextureSource::Single(t) => put("texture", Value::string(t)),
            TextureSource::Frames { fps, frames } => {
                if *fps != DEFAULT_TEXTURE_FPS {
                    put("texture_fps", Value::float(f64::from(*fps)));
                }
                put(
                    "texture_frames",
                    Value::Array(
                        frames
                            .iter()
                            .map(|f| Value::string(f.as_deref().unwrap_or("")))
                            .collect(),
                    ),
                );
            }
        }
        if let Some(s) = &self.texture2 {
            put("texture2", Value::string(&s.texture));
            if s.mode != Texture2Mode::Modulate {
                put("texture2_mode", Value::string(s.mode.as_str()));
            }
            if s.uv != Texture2Uv::Uv0 {
                put("texture2_uv", Value::string(s.uv.as_str()));
            }
        }
        if self.colour_op != d.colour_op {
            put("colour_op", Value::string(self.colour_op.as_str()));
        }
        if self.alpha_source != d.alpha_source {
            put("alpha_source", Value::string(self.alpha_source.as_str()));
        }
        if let Blend::Factors { src, dst } = self.blend {
            let mut b = Object::new();
            b.insert("src".into(), Value::string(src.as_str()));
            b.insert("dst".into(), Value::string(dst.as_str()));
            put("blend", Value::Object(b));
        }
        match self.alpha_test {
            None => {}
            Some(AlphaTest::Disabled) => put("alpha_test", Value::string("none")),
            Some(AlphaTest::Compare(c, r)) => put("alpha_test", Value::string(format!("{} {r}", c.as_str()))),
        }
        for (k, v, dv) in [
            ("depth_test", self.depth_test, d.depth_test),
            ("depth_write", self.depth_write, d.depth_write),
            ("two_sided", self.two_sided, d.two_sided),
            ("fog", self.fog, d.fog),
        ] {
            if v != dv {
                put(k, Value::Bool(v));
            }
        }
        if let Some(f) = self.filter {
            put("filter", Value::string(f.as_str()));
        }
        if let Some(f) = self.mip_filter {
            put("mip_filter", Value::string(f.as_str()));
        }
        if let Some(b) = self.lod_bias {
            put("lod_bias", Value::float(f64::from(b)));
        }
        if let Some(a) = self.address {
            put("address", Value::string(a.as_str()));
        }
        if self.sort_group != d.sort_group {
            put("sort_group", Value::string(self.sort_group.as_str()));
        }
        Value::Object(o)
    }

    /// The pass this material is drawn in (MESH-021): transparent when `blend` is not opaque.
    #[must_use]
    pub fn pass(&self) -> Pass {
        match self.blend {
            Blend::Opaque => Pass::Opaque,
            Blend::Factors { .. } => Pass::Transparent,
        }
    }

    /// The alpha test after profile defaults (MESH-023).
    #[must_use]
    pub fn alpha_test_or(&self, defaults: &MaterialDefaults) -> AlphaTest {
        self.alpha_test.unwrap_or(defaults.alpha_test)
    }

    /// The sampling state after profile defaults (MESH-023).
    #[must_use]
    pub fn sampling(&self, defaults: &MaterialDefaults) -> Sampling {
        Sampling {
            filter: self.filter.unwrap_or(defaults.filter),
            mip_filter: self.mip_filter.unwrap_or(defaults.mip_filter),
            lod_bias: self.lod_bias.unwrap_or(defaults.lod_bias),
            address: self.address.unwrap_or(defaults.address),
        }
    }
}

/// Frame-texture timing (MESH-022): the index advances by elapsed time × fps; when it reaches the frame
/// count it restarts at 0, dropping any fraction; the frame drawn is its integer part.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FrameClock {
    index: f32,
}

impl FrameClock {
    /// Advances by `elapsed` seconds.
    pub fn advance(&mut self, elapsed: f32, fps: f32, frames: usize) {
        self.index += elapsed * fps;
        if !self.index.is_finite() || self.index < 0.0 || self.index >= frames as f32 {
            self.index = 0.0;
        }
    }

    /// The frame to draw.
    #[must_use]
    pub fn frame(&self) -> usize {
        self.index as usize
    }

    /// The fractional frame index.
    #[must_use]
    pub fn index(&self) -> f32 {
        self.index
    }
}
