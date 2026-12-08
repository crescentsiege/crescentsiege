//! Client entity settings and animation bindings (ENT-050 to ENT-059, ENT-130 to ENT-132).

mod bindings;
mod client;

pub use bindings::{
    AnimationBinding, AnimationKind, BINDINGS_FILE, BindingKind, ClipChoice, ClipReference, MAX_BINDINGS,
};
pub(crate) use bindings::{read as read_bindings, validate as validate_bindings};
pub use client::{
    AttackSpeed, CrowdingWeight, DeathEffectSource, DeathStyle, EntityKind, EntitySettings, Facing, Ground,
    IdleJudge, MappedAction, MissPresentation, MoveAction, MovingReaction, NpcAttackWhileMoving, NpcPace,
    OwnSwing, Placeholder, StanceWhen, WeaponKind, actions, death_styles, emote_allowed, form_sit_effect,
    lod_crowding, lod_crowding_weight, lod_own_finer, lod_thresholds, npc_cast_action, npc_heal_action,
    npc_talk_action, placeholder_character, skill_weapon_kinds, weapon_kinds,
};

use crate::{Entry, Problem, Profile, ProfileSchema, ProfileValue, RegisterError, ValueType};

pub const FILE: &str = "profile/entities/entities.toml";
const TEXTURE_SIZE: &str = "entities.shadow.texture_size";
const LOD_OFFSET: &str = "entities.shadow.lod_offset";
const LOD_MAX: &str = "entities.shadow.lod_max";
const QUAD_SIZE: &str = "entities.shadow.quad_size";
const ALPHA: &str = "entities.shadow.alpha";
const SCALE: &str = "entities.shadow.scale";
const LARGE_SCALE: &str = "entities.shadow.large_scale";
const LARGE_SIZE: &str = "entities.shadow.large_size";
const LIFT: &str = "entities.shadow.lift";
const ELEVATION: &str = "entities.shadow.elevation";
const MASK_FRAME: &str = "entities.shadow.mask_frame";
const LARGE_RASTER: &str = "entities.shadow.large_raster";
const ANGLE_RULE: &str = "entities.shadow.angle_rule";
const FOLD_KEEP: &str = "entities.shadow.fold_keep";
const MASK_FILL: &str = "entities.shadow.mask_fill";
const PASS: &str = "entities.shadow.pass";
const FADE: &str = "entities.shadow.fade";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShadowMaskFrame {
    Quad,
    Split,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShadowAngleRule {
    Clamp,
    Fold,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShadowMaskFill {
    Triangles,
    Vertices,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShadowPass {
    Sorted,
    AfterCharacter,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShadowSettings {
    pub texture_size: u16,
    pub lod_offset: u8,
    pub lod_max: u8,
    pub quad_size: f32,
    pub alpha: f32,
    pub scale: f32,
    pub large_scale: f32,
    pub large_size: f32,
    pub lift: f32,
    pub elevation: [f32; 2],
    pub mask_frame: ShadowMaskFrame,
    pub large_raster: f32,
    pub angle_rule: ShadowAngleRule,
    pub fold_keep: [f32; 2],
    pub mask_fill: ShadowMaskFill,
    pub pass: ShadowPass,
    /// Multiply the shadow's alpha by the character's opacity (ENT-114, Q-1590).
    pub fade: bool,
}

const DEFAULT_QUAD_SIZE: f64 = 4.6;
const DEFAULT_ALPHA: f64 = 0.7333;
const DEFAULT_SCALE: f64 = 0.5;
const DEFAULT_LARGE_SCALE: f64 = 1.804;
const DEFAULT_LARGE_SIZE: f64 = 6.6;
const DEFAULT_LIFT: f64 = 0.1;
const DEFAULT_ELEVATION: [f64; 2] = [0.6981, 2.4435];
const DEFAULT_LARGE_RASTER: f64 = 2.2;
const DEFAULT_FOLD_KEEP: [f64; 2] = [4.0, 6.1];

const DEFAULT: ShadowSettings = ShadowSettings {
    texture_size: 32,
    lod_offset: 2,
    lod_max: 2,
    quad_size: DEFAULT_QUAD_SIZE as f32,
    alpha: DEFAULT_ALPHA as f32,
    scale: DEFAULT_SCALE as f32,
    large_scale: DEFAULT_LARGE_SCALE as f32,
    large_size: DEFAULT_LARGE_SIZE as f32,
    lift: DEFAULT_LIFT as f32,
    elevation: [DEFAULT_ELEVATION[0] as f32, DEFAULT_ELEVATION[1] as f32],
    mask_frame: ShadowMaskFrame::Quad,
    large_raster: DEFAULT_LARGE_RASTER as f32,
    angle_rule: ShadowAngleRule::Clamp,
    fold_keep: [DEFAULT_FOLD_KEEP[0] as f32, DEFAULT_FOLD_KEEP[1] as f32],
    mask_fill: ShadowMaskFill::Triangles,
    pass: ShadowPass::Sorted,
    fade: true,
};

impl Default for ShadowSettings {
    fn default() -> Self {
        DEFAULT
    }
}

impl ShadowSettings {
    pub fn from_profile(profile: &Profile) -> Self {
        let number = |key, default| profile.float(key).map_or(default, |value| value as f32);
        Self {
            texture_size: profile
                .int(TEXTURE_SIZE)
                .and_then(|v| v.try_into().ok())
                .unwrap_or(DEFAULT.texture_size),
            lod_offset: profile
                .int(LOD_OFFSET)
                .and_then(|v| v.try_into().ok())
                .unwrap_or(DEFAULT.lod_offset),
            lod_max: profile
                .int(LOD_MAX)
                .and_then(|v| v.try_into().ok())
                .unwrap_or(DEFAULT.lod_max),
            quad_size: number(QUAD_SIZE, DEFAULT.quad_size),
            alpha: number(ALPHA, DEFAULT.alpha),
            scale: number(SCALE, DEFAULT.scale),
            large_scale: number(LARGE_SCALE, DEFAULT.large_scale),
            large_size: number(LARGE_SIZE, DEFAULT.large_size),
            lift: number(LIFT, DEFAULT.lift),
            elevation: angle_range(profile, ELEVATION)
                .map_or(DEFAULT.elevation, |range| range.map(|v| v as f32)),
            mask_frame: match profile.str(MASK_FRAME) {
                Some("split") => ShadowMaskFrame::Split,
                _ => ShadowMaskFrame::Quad,
            },
            large_raster: number(LARGE_RASTER, DEFAULT.large_raster),
            angle_rule: match profile.str(ANGLE_RULE) {
                Some("fold") => ShadowAngleRule::Fold,
                _ => ShadowAngleRule::Clamp,
            },
            fold_keep: angle_range(profile, FOLD_KEEP)
                .map_or(DEFAULT.fold_keep, |range| range.map(|v| v as f32)),
            mask_fill: match profile.str(MASK_FILL) {
                Some("vertices") => ShadowMaskFill::Vertices,
                _ => ShadowMaskFill::Triangles,
            },
            pass: match profile.str(PASS) {
                Some("after_character") => ShadowPass::AfterCharacter,
                _ => ShadowPass::Sorted,
            },
            fade: profile.bool(FADE).unwrap_or(DEFAULT.fade),
        }
    }

    /// ENT-114: the factor on a character's shadow alpha at character opacity `opacity` (ENT-081), or
    /// None when it casts no shadow. Without `fade` the alpha stays while the character fades (Q-1590).
    pub fn caster_opacity(&self, opacity: f32) -> Option<f32> {
        (opacity > 0.0).then_some(if self.fade { opacity } else { 1.0 })
    }

    /// Reads a validated GST-080 scene's optional shadow table, using ENT-130 for omitted values.
    pub fn for_select(profile: &Profile, scene: &str) -> Option<Self> {
        let row = profile.structured_file(scene)?.get("shadow")?.as_table()?;
        let base = Self::from_profile(profile);
        let integer = |key| row.get(key).and_then(toml::Value::as_integer);
        let number = |key, default| {
            row.get(key)
                .and_then(|v| v.as_float().or_else(|| v.as_integer().map(|n| n as f64)))
                .map_or(default, |v| v as f32)
        };
        Some(Self {
            texture_size: integer("texture_size")
                .and_then(|v| v.try_into().ok())
                .unwrap_or(base.texture_size),
            lod_offset: integer("lod_offset")
                .and_then(|v| v.try_into().ok())
                .unwrap_or(base.lod_offset),
            quad_size: number("quad_size", base.quad_size),
            alpha: number("alpha", base.alpha),
            ..base
        })
    }
}

pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    client::register(schema)?;
    schema.register(Entry::constant(
        TEXTURE_SIZE,
        ValueType::int(8, 256),
        i64::from(DEFAULT.texture_size),
        "Width and height of the character shadow mask in pixels.",
    ))?;
    schema.register(Entry::constant(
        LOD_OFFSET,
        ValueType::int(0, 3),
        i64::from(DEFAULT.lod_offset),
        "Shadow LOD offset from the drawn character LOD.",
    ))?;
    schema.register(Entry::constant(
        LOD_MAX,
        ValueType::int(0, 3),
        i64::from(DEFAULT.lod_max),
        "Highest character LOD that can be used for the shadow mask.",
    ))?;
    for (key, min, max, default, description) in [
        (
            QUAD_SIZE,
            0.1,
            50.0,
            DEFAULT_QUAD_SIZE,
            "Shadow quad half-width in metres.",
        ),
        (
            ALPHA,
            0.0,
            1.0,
            DEFAULT_ALPHA,
            "Alpha of covered shadow mask texels.",
        ),
        (
            SCALE,
            0.01,
            10.0,
            DEFAULT_SCALE,
            "Silhouette scale for ordinary characters.",
        ),
        (
            LARGE_SCALE,
            0.01,
            10.0,
            DEFAULT_LARGE_SCALE,
            "Silhouette scale for large characters.",
        ),
        (
            LARGE_SIZE,
            0.0,
            10_000.0,
            DEFAULT_LARGE_SIZE,
            "Height times radius above which a character uses the large silhouette scale.",
        ),
        (
            LIFT,
            0.0,
            1.0,
            DEFAULT_LIFT,
            "Distance above the ground along its normal in metres.",
        ),
        (
            LARGE_RASTER,
            1.0,
            10.0,
            DEFAULT_LARGE_RASTER,
            "Mask extent multiplier for large characters in a split mask frame.",
        ),
    ] {
        schema.register(Entry::constant(
            key,
            ValueType::float(min, max),
            default,
            description,
        ))?;
    }
    schema.register(Entry::constant(
        MASK_FRAME,
        ValueType::enumeration(&["quad", "split"]),
        "quad",
        "Project into the ground quad or an independently sized horizontal mask.",
    ))?;
    schema.register(Entry::constant(
        ELEVATION,
        ValueType::list(ValueType::float(0.0, std::f64::consts::PI), 2, 2),
        ProfileValue::List(DEFAULT_ELEVATION.into_iter().map(ProfileValue::Float).collect()),
        "Inclusive limits of the character shadow's sun angle in radians.",
    ))?;
    schema.register(Entry::constant(
        ANGLE_RULE,
        ValueType::enumeration(&["clamp", "fold"]),
        "clamp",
        "How the shadow folds the sun angle before clamping.",
    ))?;
    schema.register(Entry::constant(
        MASK_FILL,
        ValueType::enumeration(&["triangles", "vertices"]),
        "triangles",
        "Fill shadow masks with projected triangles or individual texel splats.",
    ))?;
    schema.register(Entry::constant(
        PASS,
        ValueType::enumeration(&["sorted", "after_character"]),
        "sorted",
        "Draw shadow quads in the sorted pass or directly after their characters.",
    ))?;
    schema.register(Entry::switch(
        FADE,
        ValueType::Bool,
        DEFAULT.fade,
        "Fade the character shadow with the character's opacity.",
    ))?;
    schema.register(Entry::constant(
        FOLD_KEEP,
        ValueType::list(ValueType::float(0.0, std::f64::consts::TAU), 2, 2),
        ProfileValue::List(DEFAULT_FOLD_KEEP.into_iter().map(ProfileValue::Float).collect()),
        "Inclusive range above pi in which the shadow keeps the unfolded sun angle.",
    ))
}

fn angle_range(profile: &Profile, key: &str) -> Option<[f64; 2]> {
    match profile.list(key)? {
        [ProfileValue::Float(min), ProfileValue::Float(max)] => Some([*min, *max]),
        _ => None,
    }
}

pub(crate) fn validate_values(profile: &Profile, problems: &mut Vec<Problem>) {
    if !lod_crowding(profile)
        .windows(2)
        .all(|pair| matches!(pair, [a, b] if a < b))
    {
        problems.push(super::front::key_error(
            "profile/lod.toml",
            "crowding",
            "crowding thresholds must increase",
        ));
    }

    if profile.float("entities.death_push.end") < profile.float("entities.death_push.hold") {
        problems.push(super::front::key_error(
            FILE,
            "death_push.end",
            "end precedes hold",
        ));
    }
    for key in [ELEVATION, FOLD_KEEP] {
        if angle_range(profile, key).is_some_and(|[min, max]| min > max) {
            problems.push(super::front::key_error(
                FILE,
                key.trim_start_matches("entities."),
                "minimum exceeds maximum",
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MANIFEST_ID, MemorySource, PROFILE_API};

    #[test]
    fn t_ent_14_shadow_keys_defaults_and_ranges() {
        let schema = super::super::profile_schema().unwrap();
        let tables = super::super::engine_tables().unwrap();
        let load = |values: &str| {
            let source = MemorySource::new()
                .with(MANIFEST_ID, format!("name = 'example'\nversion = '0.0.0'\nprofile_api = '{PROFILE_API}'\n[parts]\nvalues = ['entities']"))
                .with(FILE, values);
            Profile::load(&source, &schema, &tables)
        };
        let defaults = load("").unwrap();
        assert_eq!(ShadowSettings::from_profile(&defaults), ShadowSettings::default());

        let profile = load(
            "[shadow]\nlod_max = 3\nmask_frame = 'split'\nlarge_raster = 3\nangle_rule = 'fold'\nfold_keep = [4.2, 6.0]\nmask_fill = 'vertices'\npass = 'after_character'",
        ).unwrap();
        assert_eq!(
            ShadowSettings::from_profile(&profile),
            ShadowSettings {
                lod_max: 3,
                mask_frame: ShadowMaskFrame::Split,
                large_raster: 3.0,
                angle_rule: ShadowAngleRule::Fold,
                fold_keep: [4.2, 6.0],
                mask_fill: ShadowMaskFill::Vertices,
                pass: ShadowPass::AfterCharacter,
                ..ShadowSettings::default()
            }
        );

        let profile = load("[shadow]\ntexture_size = 256\nlod_offset = 0\nquad_size = 2\nalpha = 1\nscale = 0.75\nlarge_scale = 2\nlarge_size = 4\nlift = 0.12\nelevation = [0, 2]").unwrap();
        assert_eq!(
            ShadowSettings::from_profile(&profile),
            ShadowSettings {
                texture_size: 256,
                lod_offset: 0,
                lod_max: 2,
                quad_size: 2.0,
                alpha: 1.0,
                scale: 0.75,
                large_scale: 2.0,
                large_size: 4.0,
                lift: 0.12,
                elevation: [0.0, 2.0],
                ..ShadowSettings::default()
            }
        );
        for (key, bad) in [
            ("texture_size", "257"),
            ("lod_offset", "-1"),
            ("lod_max", "4"),
            ("mask_frame", "'other'"),
            ("large_raster", "0.9"),
            ("quad_size", "0"),
            ("alpha", "1.01"),
            ("scale", "nan"),
            ("large_scale", "0"),
            ("large_size", "10001"),
            ("lift", "-0.1"),
            ("elevation", "[0, 4]"),
            ("elevation", "[2, 1]"),
            ("elevation", "[1]"),
            ("angle_rule", "'other'"),
            ("fold_keep", "[6, 4]"),
            ("fold_keep", "[0, 7]"),
            ("mask_fill", "'other'"),
            ("pass", "'other'"),
            ("unknown", "0"),
        ] {
            let error = load(&format!("[shadow]\n{key} = {bad}")).unwrap_err();
            assert!(
                error.problems.iter().any(|problem| problem.file == FILE
                    && problem.key.as_deref() == Some(format!("shadow.{key}").as_str())),
                "{error}"
            );
        }
    }

    // Q-1584, Q-1586, Q-1587, Q-1589, Q-1590: the audit keys and their engine defaults.
    #[test]
    fn ent_130_audit_hidden_gm_plug_looks_shadow_fade_and_lod_rule_keys() {
        let schema = super::super::profile_schema().unwrap();
        let tables = super::super::engine_tables().unwrap();
        let load = |values: &str, lod: &str| {
            let source = MemorySource::new()
                .with(MANIFEST_ID, format!("name = 'example'\nversion = '0.0.0'\nprofile_api = '{PROFILE_API}'\n[parts]\nvalues = ['entities', 'lod']"))
                .with(FILE, values)
                .with(crate::value_file("lod"), lod);
            Profile::load(&source, &schema, &tables)
        };
        let defaults = load("", "").unwrap();
        let entities = EntitySettings::from_profile(&defaults);
        assert_eq!(entities.hidden_gm_level, 2);
        assert!(entities.plug_looks_opacity);
        assert!(ShadowSettings::from_profile(&defaults).fade);
        assert_eq!(lod_crowding_weight(&defaults), CrowdingWeight::Count);
        assert_eq!(lod_own_finer(&defaults), 0);

        let profile = load(
            "hidden_gm_level = 0\nplug_looks_opacity = false\n[shadow]\nfade = false",
            "crowding_weight = 'detail'\nown_finer = 3",
        )
        .unwrap();
        let entities = EntitySettings::from_profile(&profile);
        assert_eq!(entities.hidden_gm_level, 0);
        assert!(!entities.plug_looks_opacity);
        assert!(!ShadowSettings::from_profile(&profile).fade);
        assert_eq!(lod_crowding_weight(&profile), CrowdingWeight::Detail);
        assert_eq!(lod_own_finer(&profile), 3);

        for (values, lod, file, key) in [
            ("hidden_gm_level = 256", "", FILE, "hidden_gm_level"),
            ("plug_looks_opacity = 1", "", FILE, "plug_looks_opacity"),
            ("[shadow]\nfade = 'no'", "", FILE, "shadow.fade"),
            ("", "own_finer = 4", "profile/lod.toml", "own_finer"),
            (
                "",
                "crowding_weight = 'other'",
                "profile/lod.toml",
                "crowding_weight",
            ),
        ] {
            let error = load(values, lod).unwrap_err();
            assert!(
                error
                    .problems
                    .iter()
                    .any(|problem| problem.file == file && problem.key.as_deref() == Some(key)),
                "{error}"
            );
        }
    }

    // ENT-114 (Q-1590): without `fade` the shadow keeps the configured alpha; none at opacity 0.
    #[test]
    fn ent_114_shadow_fade_off_keeps_the_alpha_and_casts_nothing_at_zero() {
        let fading = ShadowSettings::default();
        assert_eq!(fading.caster_opacity(0.3), Some(0.3));
        assert_eq!(fading.caster_opacity(0.0), None);
        let steady = ShadowSettings {
            fade: false,
            ..ShadowSettings::default()
        };
        assert_eq!(steady.caster_opacity(0.3), Some(1.0));
        assert_eq!(steady.caster_opacity(1.0), Some(1.0));
        assert_eq!(steady.caster_opacity(0.0), None);
    }
}
