//! Skill string IDs, named arguments and check message overrides (SKC-002, SKC-040, SKC-090).

use cs_formats::strings::{self, ArgKind, Catalog, Resolved};
use serde::Deserialize;

use crate::{
    Entry, Problem, ProblemKind, Profile, ProfileSchema, ProfileSource, ProfileValue, RegisterError,
    SourceError, ValueType as V,
    engine::{
        fonts,
        hud::StringDescriptor,
        profile_fields::{array, optional, read, record},
    },
};

use super::{U16, U32};

macro_rules! skill_strings {
    (
        [$($code:ident => $suffix:literal),* $(,)?],
        [$($variant:ident => $id:literal, [$($arg:literal: $($kind:ident)|+),*], $optional:literal;)*]
    ) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum SkillString { $($code,)* $($variant,)* }

        impl SkillString {
            pub const ALL: &[Self] = &[$(Self::$code,)* $(Self::$variant,)*];
            const CODES: &[Self] = &[$(Self::$code,)*];

            pub const fn descriptor(self) -> StringDescriptor {
                match self {
                    $(Self::$code => StringDescriptor {
                        id: concat!("skills.messages.", $suffix),
                        placeholders: &["name"],
                        kinds: &[&[ArgKind::Text]],
                        optional: true,
                    },)*
                    $(Self::$variant => StringDescriptor {
                        id: $id,
                        placeholders: &[$($arg),*],
                        kinds: &[$(&[$(ArgKind::$kind),+]),*],
                        optional: $optional,
                    },)*
                }
            }
        }
    };
}

skill_strings!(
    [
        Unknown => "unknown",
        NotKnown => "not_known",
        Dead => "dead",
        Stunned => "stunned",
        Silenced => "silenced",
        State => "state",
        Busy => "busy",
        Cooldown => "cooldown",
        Zone => "zone",
        Form => "form",
        Weapon => "weapon",
        NoMp => "no_mp",
        NoHp => "no_hp",
        NoItem => "no_item",
        NoTarget => "no_target",
        BadTarget => "bad_target",
        TooFar => "too_far",
        Already => "already",
        NotAllowed => "not_allowed",
        Other => "other",
        Known => "known",
        Mp => "mp",
        Hp => "hp",
        Item => "item",
        Target => "target",
        Range => "range",
        Sight => "sight",
        Repeat => "repeat",
        Rule => "rule",
        NoWeapon => "no_weapon",
        CooldownGroup => "cooldown_group",
    ],
    [
        Using => "skills.messages.using", ["name": Text], true;
        InterruptedMoved => "skills.messages.interrupted_moved", ["name": Text], true;
        InterruptedHit => "skills.messages.interrupted_hit", ["name": Text], true;
        InterruptedStunned => "skills.messages.interrupted_stunned", ["name": Text], true;
        InterruptedSilenced => "skills.messages.interrupted_silenced", ["name": Text], true;
        InterruptedTargetLost => "skills.messages.interrupted_target_lost", ["name": Text], true;
        InterruptedCancelled => "skills.messages.interrupted_cancelled", ["name": Text], true;
        InterruptedDied => "skills.messages.interrupted_died", ["name": Text], true;
        InterruptedZone => "skills.messages.interrupted_zone", ["name": Text], true;
        InterruptedFailed => "skills.messages.interrupted_failed", ["name": Text], true;
        PointsNone => "skills.points.none", [], true;
        PointsNotAvailable => "skills.points.not_available", [], true;
        PointsNoClass => "skills.points.no_class", [], true;
        PointsLevelCap => "skills.points.level_cap", [], true;
        PointsMax => "skills.points.max", [], true;
        ResetConfirm => "skills.reset.confirm", ["price": Int], true;
        ResetDone => "skills.reset.done", ["price": Int], true;
        ResetMoney => "skills.reset.money", ["price": Int], true;
        ResetNothing => "skills.reset.nothing", ["price": Int], true;
        ResetNotAllowed => "skills.reset.not_allowed", ["price": Int], true;
        ResetPriceChanged => "skills.reset.price_changed", ["price": Int], true;
        ClassOffer => "skills.class.offer", [], false;
        ClassTooLow => "skills.class.too_low", [], true;
        ClassNone => "skills.class.none", [], true;
        ClassNotAllowed => "skills.class.not_allowed", [], true;
        ClassWarning => "skills.class.warning", [], true;
        ClassRefused => "skills.class.refused", [], true;
        TooltipDrag => "skills.tooltip.drag", ["name": Text, "description": Text], true;
    ]
);

impl SkillString {
    pub const fn id(self) -> &'static str {
        self.descriptor().id
    }

    pub fn resolve<'a>(
        self,
        profile: &Profile,
        catalog: &'a Catalog,
        language: &str,
    ) -> Option<Resolved<'a>> {
        if self.descriptor().optional {
            catalog
                .get(&language.to_ascii_lowercase(), self.id())
                .or_else(|| catalog.get(&fonts::default_language(profile).to_ascii_lowercase(), self.id()))
        } else {
            Some(catalog.resolve(language, self.id()))
        }
    }

    /// The optional SKC-040 presentation override authored for this result or check.
    pub fn message(self, profile: &Profile) -> Option<CheckMessage> {
        read(profile, self.id())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CheckMessage {
    pub string: Option<String>,
    pub colour: Option<u32>,
    #[serde(default)]
    pub silent: bool,
    #[serde(default)]
    pub by_class: Vec<MessageByClass>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct MessageByClass {
    pub classes: Vec<u16>,
    pub string: String,
}

pub(super) fn register(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    let by_class = array(
        record(&[("classes", array(U16, 256)), ("string", V::StringId)], &[]),
        16,
    );
    let ty = optional(record(
        &[],
        &[
            ("string", optional(V::StringId)),
            ("colour", optional(U32)),
            ("silent", V::Bool),
            ("by_class", by_class),
        ],
    ));
    for code in SkillString::CODES {
        schema.register(Entry::binding(
            code.id(),
            ty.clone(),
            ProfileValue::Unset,
            "Skill check and failure message override.",
        ))?;
    }
    Ok(())
}

pub(super) fn validate(profile: &Profile, source: &dyn ProfileSource, problems: &mut Vec<Problem>) {
    if !source.is_complete() {
        return;
    }
    let language = fonts::default_language(profile).to_ascii_lowercase();
    let Ok(compiled) = strings::asset_path(&language, "skills") else {
        // The language tag is validated by the font settings loader.
        return;
    };
    let loose = format!("strings/{language}/skills.toml");
    let (file, result) = match source.read(&compiled, strings::MAX_FILE_BYTES) {
        Ok(bytes) => (
            &compiled,
            strings::read(bytes, &compiled)
                .map(|table| missing(|id| table.get(id).is_some()))
                .map_err(|err| err.to_string()),
        ),
        Err(SourceError::NotFound(_)) => match source.read(&loose, strings::MAX_FILE_BYTES) {
            Ok(bytes) => (
                &loose,
                strings::parse_source(&language, "skills", &bytes)
                    .map(|table| missing(|id| table.get(id).is_some()))
                    .map_err(|err| err.to_string()),
            ),
            Err(SourceError::NotFound(_)) => (&compiled, Ok(missing(|_| false))),
            Err(error) => (&loose, Err(error.to_string())),
        },
        Err(error) => (&compiled, Err(error.to_string())),
    };
    match result {
        Ok(ids) => {
            for id in ids {
                problems.push(Problem::key(
                    file,
                    id,
                    ProblemKind::Invalid("required skill string is missing from the default language".into()),
                ));
            }
        }
        Err(error) => problems.push(Problem::file(file, ProblemKind::Invalid(error))),
    }
}

fn missing(has: impl Fn(&str) -> bool) -> Vec<&'static str> {
    SkillString::ALL
        .iter()
        .filter(|id| !id.descriptor().optional && !has(id.id()))
        .map(|id| id.id())
        .collect()
}
