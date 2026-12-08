//! Renderer profile declarations.

use cs_formats::mesh::MaterialDefaults;

use crate::{Entry, ProfileSchema, ProfileValue, RegisterError, ValueType};

pub const COLOR_PIPELINE: &str = "render.color_pipeline";
pub const PIXEL_CENTER_OFFSET: &str = "render.pixel_center_offset";
pub const NORMALIZE_NORMALS: &str = "render.normalize_normals";
pub const MULTISAMPLING: &str = "render.multisampling";
pub const REDUCE_MIN_SIDE: &str = "textures.reduce_min_side";
const DEFAULT_COLOR_PIPELINE: &str = "gamma";
pub const DEFAULT_NORMALIZE_NORMALS: bool = true;
const DEFAULT_MULTISAMPLING: &str = "off";
const SAMPLE_MODES: &[&str] = &["off", "2x", "4x"];

/// Registers the renderer's switches and defaults with the engine profile schema.
pub fn register_settings(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    schema.register(Entry::constant(
        REDUCE_MIN_SIDE,
        ValueType::int(0, u16::MAX.into()),
        1,
        "Smallest side in pixels for a reduced texture's top mip level.",
    ))?;
    schema.register(Entry::switch(
        COLOR_PIPELINE,
        ValueType::enumeration(&["gamma", "linear"]),
        DEFAULT_COLOR_PIPELINE,
        "Select stored-value or linear-light rendering.",
    ))?;
    schema.register(Entry::switch(
        NORMALIZE_NORMALS,
        ValueType::Bool,
        DEFAULT_NORMALIZE_NORMALS,
        "Normalize transformed normals before lighting.",
    ))?;
    schema.register(Entry::constant(
        PIXEL_CENTER_OFFSET,
        ValueType::float(-1.0, 1.0),
        0.0,
        "3D projection offset in physical pixels, positive right and down.",
    ))?;
    schema.register(Entry::switch(
        MULTISAMPLING,
        ValueType::enumeration(SAMPLE_MODES),
        DEFAULT_MULTISAMPLING,
        "Default multisampling when the player leaves this setting to the profile.",
    ))
}

pub const MAX_LIGHTS: usize = 8;
pub const LIGHT_LIMIT: &str = "render.light_limit";

/// Registers classic shading, camera, material and pass settings.
pub fn register_shading(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    schema.register(Entry::constant(
        LIGHT_LIMIT,
        ValueType::int(0, MAX_LIGHTS as i64),
        MAX_LIGHTS as i64,
        "Maximum active lights per classic draw.",
    ))?;
    register_camera(schema)?;
    register_material(schema)?;
    register_passes(schema)
}

pub const FOV: &str = "camera.fov";
pub const NEAR: &str = "camera.near";
pub const FAR: &str = "view.distance_max";
pub const SHAPE_FAR: &str = "cull.shape_far_factor";
pub const SHAPE_SPHERE: &str = "cull.shape_sphere_factor";
pub const SHAPE_SPHERE_SCALE: &str = "cull.shape_sphere_scale";
pub const CHARACTER_FAR: &str = "cull.character_far_factor";
pub const CHARACTER_SPHERE: &str = "cull.character_sphere_factor";
pub const CHARACTER_MARGIN: &str = "cull.character_sphere_margin";
pub const CHARACTER_HEIGHT: &str = "cull.character_sphere_height";

pub const DEFAULT_FOV_Y: f32 = 65.0_f32.to_radians();
pub const DEFAULT_NEAR: f32 = 0.5;
pub const DEFAULT_FAR: f32 = 512.0;
pub const DEFAULT_SHAPE_FAR_FACTOR: f32 = 3.0;
pub const DEFAULT_SHAPE_SPHERE_FACTOR: f32 = 2.0;
pub const DEFAULT_CHARACTER_FAR_FACTOR: f32 = 2.0;
pub const DEFAULT_CHARACTER_SPHERE_FACTOR: f32 = 3.0;
pub const DEFAULT_CHARACTER_MARGIN: f32 = 2.0;
pub const DEFAULT_CHARACTER_HEIGHT: f32 = 1.8;

fn register_camera(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    schema.register(Entry::constant(
        SHAPE_SPHERE_SCALE,
        ValueType::enumeration(&["max", "y"]),
        "max",
        "Scale the shape frustum sphere by its largest or its y axis.",
    ))?;
    for (name, bounds, default, description) in [
        (
            FOV,
            (f32::MIN_POSITIVE, std::f32::consts::PI.next_down()),
            DEFAULT_FOV_Y,
            "Vertical camera field of view in radians.",
        ),
        (
            NEAR,
            (f32::MIN_POSITIVE, f32::MAX),
            DEFAULT_NEAR,
            "Camera near plane in metres.",
        ),
        (
            FAR,
            (f32::MIN_POSITIVE, f32::MAX),
            DEFAULT_FAR,
            "Default far plane in metres.",
        ),
        (
            SHAPE_FAR,
            (0.0, f32::MAX),
            DEFAULT_SHAPE_FAR_FACTOR,
            "Shape radius multiplier for far culling.",
        ),
        (
            SHAPE_SPHERE,
            (0.0, f32::MAX),
            DEFAULT_SHAPE_SPHERE_FACTOR,
            "Shape radius multiplier for frustum culling.",
        ),
        (
            CHARACTER_FAR,
            (0.0, f32::MAX),
            DEFAULT_CHARACTER_FAR_FACTOR,
            "Character radius multiplier for far culling.",
        ),
        (
            CHARACTER_SPHERE,
            (0.0, f32::MAX),
            DEFAULT_CHARACTER_SPHERE_FACTOR,
            "Character radius multiplier for frustum culling.",
        ),
        (
            CHARACTER_MARGIN,
            (0.0, f32::MAX),
            DEFAULT_CHARACTER_MARGIN,
            "Margin in metres for character frustum culling.",
        ),
        (
            CHARACTER_HEIGHT,
            (0.0, f32::MAX),
            DEFAULT_CHARACTER_HEIGHT,
            "Height of the upper character culling sphere in metres.",
        ),
    ] {
        let (min, max) = bounds;
        schema.register(Entry::constant(
            name,
            ValueType::float(f64::from(min), f64::from(max)),
            default,
            description,
        ))?;
    }
    Ok(())
}

pub const ALPHA_TEST: &str = "render.alpha_test";
pub const FILTER: &str = "render.filter";
pub const MIP_FILTER: &str = "render.mip_filter";
pub const LOD_BIAS: &str = "render.lod_bias";
pub const ADDRESS: &str = "render.address";

fn register_material(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    let defaults = MaterialDefaults::default();
    for entry in [
        Entry::constant(
            ALPHA_TEST,
            ValueType::string(64),
            "none",
            "Default classic alpha test.",
        ),
        Entry::constant(
            FILTER,
            ValueType::enumeration(&["point", "linear"]),
            defaults.filter.as_str(),
            "Default classic texture filter.",
        ),
        Entry::constant(
            MIP_FILTER,
            ValueType::enumeration(&["none", "point", "linear"]),
            defaults.mip_filter.as_str(),
            "Default classic mip filter.",
        ),
        Entry::constant(
            LOD_BIAS,
            ValueType::float(-f64::from(f32::MAX), f64::from(f32::MAX)),
            defaults.lod_bias,
            "Default classic mip LOD bias.",
        ),
        Entry::constant(
            ADDRESS,
            ValueType::enumeration(&["wrap", "clamp", "mirror"]),
            defaults.address.as_str(),
            "Default classic texture addressing.",
        ),
    ] {
        schema.register(entry)?;
    }
    Ok(())
}

pub const PASS_ORDER: &str = "render.pass_order";
pub const SHARED_TRANSPARENT: &str = "effects.shared_transparent_pass";
pub const MIDDLE_NAMES: [&str; 5] = ["opaque", "water", "transparent", "effects", "weather"];

fn register_passes(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    schema.register(Entry::constant(
        PASS_ORDER,
        ValueType::list(ValueType::enumeration(&MIDDLE_NAMES), 5, 5),
        ProfileValue::List(MIDDLE_NAMES.into_iter().map(ProfileValue::from).collect()),
        "Order of the opaque, water, transparent, effects and weather passes.",
    ))?;
    schema.register(Entry::switch(
        SHARED_TRANSPARENT,
        ValueType::Bool,
        false,
        "Sort effect primitives in the shared transparent pass.",
    ))
}

pub const MIN_OPAQUE_INDICES: &str = "render.min_opaque_indices";

/// Registers the MESH-015 constant for opaque progressive draws.
pub fn register_mesh(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    schema.register(Entry::constant(
        MIN_OPAQUE_INDICES,
        ValueType::int(0, i64::from(u32::MAX)),
        0_i64,
        "Suppress opaque progressive draws at or below this active index count.",
    ))
}
