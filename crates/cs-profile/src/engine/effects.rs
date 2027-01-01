//! Effect profile keys (FXR-121) and their cross-key constraints.

use std::f64::consts::{FRAC_PI_2, FRAC_PI_3, FRAC_PI_4, FRAC_PI_6, PI, TAU};

use super::render::{PASS_ORDER, SHARED_TRANSPARENT};
use crate::{
    DeclareError, EngineTables, Entry, Profile, ProfileSchema, ProfileValue, RegisterError, ValueType,
};

pub const MOTION: &str = "effects.motion";
pub const RANDOM_STEPS: &str = "effects.random_steps";
pub const DYING_TIMEOUT: &str = "effects.dying_timeout";
pub const MAX_INSTANCES: &str = "effects.max_instances";
pub const TRANSPARENT_MAX: &str = "render.transparent_max";
pub const THIN_NEAR: &str = "effects.thin_near";
pub const THIN_FAR: &str = "effects.thin_far";

pub const DEFAULT_RANDOM_STEPS: u32 = 65536;
pub const DEFAULT_DYING_TIMEOUT: f32 = 60.0;
pub const DEFAULT_MAX_INSTANCES: u32 = 4096;
pub const DEFAULT_TRANSPARENT_MAX: u32 = 16384;
pub const MIN_TRANSPARENT_MAX: u32 = 64;
pub const MAX_TRANSPARENT_MAX: u32 = 1_048_576;

pub const SHAKE_AMPLITUDE: &str = "camera.shake.amplitude";
pub const SHAKE_FREQUENCY: &str = "camera.shake.frequency";
pub const SHAKE_OFFSET: &str = "camera.shake.offset";
pub const SHAKE_RATES: &str = "camera.shake.rates";
pub const SHAKE_BANDS: &str = "camera.shake.bands";
pub const SHAKE_END: &str = "camera.shake.end";
pub const SHAKE_LOOK_FACTOR: &str = "camera.shake.look_factor";

pub const DEFAULT_SHAKE_AMPLITUDE: f64 = 3.0;
pub const DEFAULT_SHAKE_FREQUENCY: f64 = 3.0;
pub const DEFAULT_SHAKE_OFFSET: f64 = FRAC_PI_3;
pub const DEFAULT_SHAKE_RATES: [f64; 3] = [TAU, PI, TAU];
pub const DEFAULT_SHAKE_BANDS: [f64; 2] = [FRAC_PI_6, FRAC_PI_2];
pub const DEFAULT_SHAKE_END: f64 = 3.0 * PI;
pub const DEFAULT_SHAKE_LOOK_FACTOR: f64 = 2.0;

const MAX_F32: f64 = f32::MAX as f64;
const POSITIVE_F32: f64 = f32::MIN_POSITIVE as f64;

/// Events declared by FXR-098. Each event has an independent list and choice rule in the profile.
pub const EVENTS: [&str; 9] = [
    "level_up",
    "respawn",
    "hit",
    "critical",
    "move_marker",
    "quest_available",
    "quest_active",
    "quest_ready",
    "familiar_level_up",
];

/// The group holding every event binding: `effects.events.<event>.<field>`.
pub const EVENTS_GROUP: &str = "effects.events";

/// The fields of one event binding, engine or profile event alike (FXR-098).
pub const EVENT_FIELDS: [&str; 3] = ["ids", "choice", "joint"];

/// The type and neutral default of one event binding field (FXR-098). Engine events and a profile's own events
/// use the same rules.
#[must_use]
pub fn event_field(field: &str) -> Option<(ValueType, ProfileValue)> {
    Some(match field {
        "ids" => (
            ValueType::list(ValueType::int(0, u32::MAX.into()), 0, 16),
            ProfileValue::List(Vec::new()),
        ),
        "choice" => (
            ValueType::enumeration(&["first", "nation", "random"]),
            ProfileValue::from("first"),
        ),
        "joint" => (
            ValueType::OneOf(vec![
                ValueType::int(i16::MIN.into(), i16::MAX.into()),
                ValueType::enumeration(&["highest"]),
            ]),
            ProfileValue::Int(-1),
        ),
        _ => return None,
    })
}

/// Whether `name` can be an event of the profile's own (FXR-098, Q-1714): a value-file key segment
/// `[a-z][a-z0-9_]*` of at most 64 bytes that is not an engine event's name. Only the server's `effect` event
/// action starts such an event.
#[must_use]
pub fn is_profile_event_name(name: &str) -> bool {
    crate::schema::is_valid_segment(name) && !EVENTS.contains(&name)
}

/// The names of the events a loaded profile binds of its own (FXR-098, Q-1714), sorted. Engine events are not
/// listed.
pub fn profile_events(profile: &Profile) -> impl Iterator<Item = &str> + '_ {
    profile.values().filter_map(|(key, _)| {
        let name = key
            .strip_prefix(EVENTS_GROUP)?
            .strip_prefix('.')?
            .strip_suffix(".ids")?;
        is_profile_event_name(name).then_some(name)
    })
}

pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    let skill_joint = ValueType::int(-1, 255);
    schema.register(Entry::constant(
        "effects.target_source_joint",
        skill_joint.clone(),
        -1i64,
        "Caster joint used to orient a skill's landing effect.",
    ))?;
    schema.register(Entry::constant(
        "effects.homing_joint",
        super::profile_fields::optional(skill_joint),
        ProfileValue::Unset,
        "Override joint for homing projectiles.",
    ))?;
    schema.register(Entry::switch(
        "effects.strike_point",
        ValueType::enumeration(&["centre", "weapon"]),
        "centre",
        "Placement of melee impact effects.",
    ))?;
    schema.register(Entry::binding(
        MOTION,
        super::profile_fields::map(
            ValueType::string(10),
            ValueType::enumeration(&["straight", "homing", "fixed", "sweep"]),
            256,
        ),
        ProfileValue::Record(Default::default()),
        "Motion bindings for requests that name no motion.",
    ))?;
    for (name, min, max, default, description) in [
        (
            "effects.turn_quantum",
            0.0,
            0.01,
            0.0,
            "Component quantum for marked effect turns.",
        ),
        (
            "effects.spread_roll_unit",
            0.0,
            1.0,
            PI / 180.0,
            "Radians per random spread roll step.",
        ),
        (
            THIN_NEAR,
            0.0,
            10000.0,
            10.0,
            "Distance below which particles retain their full limit.",
        ),
        (
            THIN_FAR,
            0.0,
            10000.0,
            30.0,
            "Distance at which the particle limit reaches zero.",
        ),
        (
            "effects.ground_lift",
            -10.0,
            10.0,
            0.1,
            "Lift above terrain for effect ground queries.",
        ),
        (
            "effects.target_scale_max",
            1.0,
            1000.0,
            16.0,
            "Maximum scale inherited from an effect target.",
        ),
        (
            DYING_TIMEOUT,
            1.0,
            3600.0,
            f64::from(DEFAULT_DYING_TIMEOUT),
            "Lifetime limit for dying requests with no bundle lifetime.",
        ),
        (
            "effects.mesh_cull_factor",
            1.0,
            100.0,
            3.0,
            "Multiplier for effect mesh culling spheres.",
        ),
        (
            "effects.screen_depth_factor",
            1.0,
            2.0,
            1.005,
            "Near-plane distance multiplier for screen billboards.",
        ),
        (
            "effects.pull_margin",
            0.0,
            10.0,
            0.1,
            "Extra distance to push a camera-overlapping billboard forward.",
        ),
        (
            "effects.arc_angle",
            0.0,
            FRAC_PI_2,
            FRAC_PI_4,
            "Projectile launch angle in radians.",
        ),
        (
            "effects.arc_gravity",
            0.0,
            100.0,
            9.8,
            "Downwards projectile acceleration in metres per second squared.",
        ),
        (
            "effects.float_spacing",
            0.0,
            10.0,
            0.52,
            "Spacing between floating number columns.",
        ),
        (
            "effects.sweep_ahead",
            -1000.0,
            1000.0,
            10.0,
            "Initial forward offset of a sweeping effect.",
        ),
        (
            "effects.sweep_side",
            -1000.0,
            1000.0,
            25.0,
            "Initial lateral distance and direction of a sweeping effect.",
        ),
        (
            "effects.area_show_margin",
            0.0,
            1000.0,
            11.0,
            "Extra radius for showing a filtered ground-area effect.",
        ),
        (
            "effects.area_repeat_margin",
            0.0,
            1000.0,
            1.0,
            "Extra radius for repeat filtering and enemy ground-area shakes.",
        ),
        (
            "effects.area_repeat_time",
            0.0,
            60.0,
            3.0,
            "Window in seconds for suppressing repeated ground-area effects.",
        ),
        (
            "projectile.local_range",
            0.0,
            1000.0,
            40.0,
            "Hit-test range for shots targeting the local player.",
        ),
        (
            "projectile.range",
            0.0,
            1000.0,
            16.0,
            "Hit-test range for other characters.",
        ),
        (
            "projectile.object_steps",
            0.0,
            100.0,
            1.7,
            "Object hit radius in segment lengths.",
        ),
        (
            "projectile.npc_lead",
            1.0,
            10.0,
            1.2,
            "Length of the segment tested against monsters and NPCs, in frame segments.",
        ),
        (
            "projectile.far_range",
            0.0,
            10000.0,
            200.0,
            "Maximum distance of a monster or NPC projectile from the local player.",
        ),
        (
            "projectile.arc_range",
            0.0,
            10000.0,
            35.0,
            "Maximum horizontal distance of an arc projectile from the local player.",
        ),
        (
            SHAKE_AMPLITUDE,
            0.0,
            MAX_F32,
            DEFAULT_SHAKE_AMPLITUDE,
            "Camera shake amplitude in metres.",
        ),
        (
            SHAKE_FREQUENCY,
            0.0,
            MAX_F32,
            DEFAULT_SHAKE_FREQUENCY,
            "Camera shake sinusoid frequency multiplier.",
        ),
        (
            SHAKE_OFFSET,
            POSITIVE_F32,
            MAX_F32,
            DEFAULT_SHAKE_OFFSET,
            "Phase offset in the camera shake falloff.",
        ),
        (
            SHAKE_END,
            POSITIVE_F32,
            MAX_F32,
            DEFAULT_SHAKE_END,
            "Phase in radians at which a camera shake ends.",
        ),
        (
            SHAKE_LOOK_FACTOR,
            -MAX_F32,
            MAX_F32,
            DEFAULT_SHAKE_LOOK_FACTOR,
            "Camera shake multiplier for the look-at point.",
        ),
    ] {
        schema.register(Entry::constant(
            name,
            ValueType::float(min, max),
            default,
            description,
        ))?;
    }
    for (name, min, max, default, description) in [
        (
            RANDOM_STEPS,
            1,
            1 << 30,
            DEFAULT_RANDOM_STEPS,
            "Number of steps in a random effect sample.",
        ),
        (
            TRANSPARENT_MAX,
            MIN_TRANSPARENT_MAX,
            MAX_TRANSPARENT_MAX,
            DEFAULT_TRANSPARENT_MAX,
            "Profile limit on primitives in a sorted pass.",
        ),
        (
            MAX_INSTANCES,
            16,
            65536,
            DEFAULT_MAX_INSTANCES,
            "Maximum number of active request effects.",
        ),
        (
            "effects.digit_base",
            0,
            u32::MAX,
            70000,
            "Base effect ID for floating digits.",
        ),
        (
            "effects.digit_stride",
            0,
            u32::MAX,
            10,
            "Effect ID stride per floating number kind.",
        ),
    ] {
        schema.register(Entry::constant(
            name,
            ValueType::int(min.into(), max.into()),
            i64::from(default),
            description,
        ))?;
    }
    for (name, default, description) in [
        (
            "effects.upright_double_roll",
            false,
            "Apply roll twice to scaled upright billboards.",
        ),
        (
            "effects.mesh_grow_clock",
            false,
            "Use the part clock when adding mesh growth acceleration.",
        ),
        (
            "effects.damage_numbers",
            false,
            "Default setting for floating damage numbers.",
        ),
    ] {
        schema.register(Entry::switch(name, ValueType::Bool, default, description))?;
    }
    for (name, variants, description) in [
        (
            "effects.turn_degenerate",
            ["half_turn", "negate"],
            "Fallback for degenerate effect turns.",
        ),
        (
            "effects.empty_frame",
            ["skip", "untextured"],
            "Drawing rule for effect frames with no texture.",
        ),
        (
            "effects.pull_forward",
            ["unit", "look_at"],
            "Direction used to push a camera-overlapping billboard.",
        ),
    ] {
        let [default, _] = variants;
        schema.register(Entry::switch(
            name,
            ValueType::enumeration(&variants),
            default,
            description,
        ))?;
    }
    for (name, item, min, max, default, description) in [
        (
            "effects.digit_first_column",
            ValueType::float(-16.0, 16.0),
            9,
            9,
            &[-0.0, -0.5, -1.0, -1.5, -2.0, -2.5, -3.0, -3.5, -4.0][..],
            "Starting column for each number of floating digits.",
        ),
        (
            SHAKE_RATES,
            ValueType::float(POSITIVE_F32, MAX_F32),
            1,
            8,
            &DEFAULT_SHAKE_RATES[..],
            "Phase advance rate for each camera shake band.",
        ),
        (
            SHAKE_BANDS,
            ValueType::float(0.0, MAX_F32),
            0,
            8,
            &DEFAULT_SHAKE_BANDS[..],
            "Upper phase boundary of each camera shake band.",
        ),
    ] {
        schema.register(Entry::constant(
            name,
            ValueType::list(item, min, max),
            ProfileValue::List(default.iter().copied().map(ProfileValue::Float).collect()),
            description,
        ))?;
    }
    for event in EVENTS {
        for (field, description) in [
            ("joint", "Entity joint for this presentation event."),
            ("ids", "Effect IDs for this presentation event."),
            ("choice", "Rule for selecting an effect ID from the event's list."),
        ] {
            let Some((ty, default)) = event_field(field) else {
                continue;
            };
            let name = format!("{EVENTS_GROUP}.{event}.{field}");
            schema.register(if field == "choice" {
                Entry::switch(&name, ty, default, description)
            } else {
                Entry::constant(&name, ty, default, description)
            })?;
        }
    }
    Ok(())
}

pub(crate) fn validate_motion(profile: &Profile, problems: &mut Vec<crate::Problem>) {
    if let Some(ProfileValue::Record(bindings)) = profile.get(MOTION) {
        for key in bindings.keys() {
            if !key.parse::<u32>().is_ok_and(|id| id.to_string() == *key) {
                problems.push(crate::Problem::key(
                    "profile/effects.toml",
                    &format!("motion.{key}"),
                    crate::ProblemKind::Invalid("expected an unsigned decimal effect ID".into()),
                ));
            }
        }
    }
}

/// Checks the constraints between independently typed FXR-072 and FXR-121 profile entries.
pub fn validate_profile(profile: &Profile) -> Result<(), String> {
    if profile.bool(SHARED_TRANSPARENT) == Some(true) {
        let passes = profile.list(PASS_ORDER).unwrap_or(&[]);
        let (effects, transparent) = ("effects".into(), "transparent".into());
        let effects = passes.iter().position(|entry| *entry == effects);
        let transparent = passes.iter().position(|entry| *entry == transparent);
        if !matches!((effects, transparent), (Some(e), Some(t)) if e < t) {
            return Err(format!(
                "profile/render.toml: {PASS_ORDER} must place effects before transparent when {SHARED_TRANSPARENT} is enabled"
            ));
        }
    }
    if let (Some(near), Some(far)) = (profile.float(THIN_NEAR), profile.float(THIN_FAR))
        && near as f32 >= far as f32
    {
        return Err(format!(
            "profile/effects.toml: {THIN_NEAR} must be less than {THIN_FAR}"
        ));
    }
    if let (Some(rates), Some(bands), Some(end)) = (
        profile.list(SHAKE_RATES),
        profile.list(SHAKE_BANDS),
        profile.float(SHAKE_END),
    ) {
        let mut previous = None;
        for band in bands {
            let ProfileValue::Float(band) = band else {
                return Err(format!(
                    "profile/camera.toml: {SHAKE_BANDS} must contain phase angles"
                ));
            };
            let band = *band as f32;
            if previous.is_some_and(|prev| prev >= band) || band >= end as f32 {
                return Err(format!(
                    "profile/camera.toml: {SHAKE_BANDS} must increase strictly below {SHAKE_END}"
                ));
            }
            previous = Some(band);
        }
        if rates.len() != bands.len() + 1 {
            return Err(format!(
                "profile/camera.toml: {SHAKE_RATES} must have one more entry than {SHAKE_BANDS}"
            ));
        }
    }
    Ok(())
}

pub fn register_tables(_tables: &mut EngineTables) -> Result<(), DeclareError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::{MANIFEST_ID, MemorySource, PROFILE_API, Profile};

    /// FXR-121, FXR-094 (Q-2673): `projectile.npc_lead` is read from `profile/projectile.toml`, 1.2 by default, and
    /// refused outside 1 to 10.
    #[test]
    fn fxr_121_q_2673_npc_lead_defaults_to_1_2_within_1_to_10() {
        let schema = super::super::profile_schema().unwrap();
        let tables = super::super::engine_tables().unwrap();
        let load = |values: &str| {
            let source = MemorySource::new()
                .with(
                    MANIFEST_ID,
                    format!(
                        "name = 'example'\nversion = '0.0.0'\nprofile_api = '{PROFILE_API}'\n[parts]\nvalues = \
                         ['projectile']"
                    ),
                )
                .with("profile/projectile.toml", values);
            Profile::load(&source, &schema, &tables)
        };
        let lead = |values: &str| load(values).unwrap().float("projectile.npc_lead");
        assert_eq!(lead(""), Some(1.2));
        assert_eq!(lead("npc_lead = 1.0"), Some(1.0));
        assert_eq!(lead("npc_lead = 10.0"), Some(10.0));
        assert_eq!(lead("npc_lead = 2.5"), Some(2.5));
        for refused in ["npc_lead = 0.99", "npc_lead = 10.01", "npc_lead = -1.2"] {
            assert!(load(refused).is_err(), "{refused}");
        }
    }
}
