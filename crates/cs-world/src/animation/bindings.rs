//! Profile bindings and action lookup (ANI-040 to ANI-042).

use std::collections::{BTreeMap, BTreeSet};

use cs_formats::character::ClipTable;
use cs_formats::character::clips;
use cs_formats::character::descriptor::{JointRange, Layers};
use cs_formats::character::plug::JointRef;
use cs_profile::engine::animation::{
    BINDINGS, DEFAULT_SPEED_MAX, DEFAULT_SPEED_MIN, FALLBACK, LOWER, SPEED_MAX, SPEED_MIN, UPPER,
};
use cs_profile::{Profile, ProfileValue};

use super::{AnimationError, StartOptions};

/// Playback speed limits from the profile.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpeedLimits {
    min: f32,
    max: f32,
}

impl Default for SpeedLimits {
    fn default() -> Self {
        Self {
            min: DEFAULT_SPEED_MIN as f32,
            max: DEFAULT_SPEED_MAX as f32,
        }
    }
}

impl SpeedLimits {
    pub fn new(min: f32, max: f32) -> Result<Self, AnimationError> {
        if !min.is_finite() || !max.is_finite() || min <= 0.0 || min > max {
            return Err(AnimationError::SpeedLimits);
        }
        Ok(Self { min, max })
    }

    pub fn from_profile(profile: &Profile) -> Result<Self, AnimationError> {
        Self::new(
            profile.float(SPEED_MIN).unwrap_or(DEFAULT_SPEED_MIN) as f32,
            profile.float(SPEED_MAX).unwrap_or(DEFAULT_SPEED_MAX) as f32,
        )
    }

    pub(crate) fn clamp(self, speed: f32) -> f32 {
        speed.clamp(self.min, self.max)
    }

    pub(super) fn time_step(self, seconds: f32, speed: f32) -> Result<f64, AnimationError> {
        super::nonnegative(seconds, "elapsed seconds")?;
        super::nonnegative(speed, "speed factor")?;
        Ok(f64::from(seconds) * f64::from(self.clamp(speed)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CharacterKind {
    Player,
    Npc,
}

/// Use player profile ranges for entries absent from the descriptor.
pub fn layers_from_profile(
    profile: &Profile,
    kind: CharacterKind,
    descriptor: &Layers,
) -> Result<Layers, AnimationError> {
    layers_for_skeleton(profile, kind, descriptor, usize::MAX)
}

/// ANI-042 (Q-2291): a player character's layers. A range the descriptor names stands; otherwise
/// `anim.lower_range` and `anim.upper_range` give it, for a player only (an NPC, or a player in a form that does not
/// keep the player's animations, loads as [`CharacterKind::Npc`]), and a profile range whose last joint is past the
/// skeleton's last (of `joints` joints) is not applied.
pub fn layers_for_skeleton(
    profile: &Profile,
    kind: CharacterKind,
    descriptor: &Layers,
    joints: usize,
) -> Result<Layers, AnimationError> {
    let mut layers = descriptor.clone();
    if kind == CharacterKind::Player {
        let fits = |range: &JointRange| match range.last {
            JointRef::Index(last) => usize::try_from(last).is_ok_and(|last| last < joints),
            _ => true,
        };
        if layers.lower.is_none() {
            layers.lower = profile_range(profile, LOWER)?.filter(fits);
        }
        if layers.upper.is_none() {
            layers.upper = profile_range(profile, UPPER)?.filter(fits);
        }
    }
    Ok(layers)
}

fn profile_range(profile: &Profile, key: &'static str) -> Result<Option<JointRange>, AnimationError> {
    match profile.list(key).unwrap_or_default() {
        [] => Ok(None),
        [ProfileValue::Int(first), ProfileValue::Int(last)] => {
            let (Ok(first), Ok(last)) = (u32::try_from(*first), u32::try_from(*last)) else {
                return Err(AnimationError::ProfileRange { key });
            };
            if first > last {
                return Err(AnimationError::ProfileRange { key });
            }
            Ok(Some(JointRange {
                first: JointRef::Index(first),
                last: JointRef::Index(last),
            }))
        }
        _ => Err(AnimationError::ProfileRange { key }),
    }
}

/// A request from game code. Action and weapon names come from profile data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Action<'a> {
    pub kind: CharacterKind,
    pub name: &'a str,
    pub weapon: Option<&'a str>,
    pub variant: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ActionTarget {
    Main(StartOptions),
    Upper { hold_time: f32 },
}

/// The result of a game action request. Log the requested action if `report_unknown` is true.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionOutcome {
    pub started: bool,
    pub report_unknown: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum ClipBinding {
    Name(String),
    Index(usize),
}

type Variants = BTreeMap<u32, BTreeMap<String, ClipBinding>>;

/// Action bindings and their once-per-action diagnostic state. Share across characters using a profile.
#[derive(Debug, Default)]
pub struct ActionBindings {
    by_action: BTreeMap<String, BTreeMap<CharacterKind, Variants>>,
    fallback: Option<String>,
    reported: BTreeSet<String>,
}

impl ActionBindings {
    /// Read a loaded profile. An empty profile has no action bindings.
    pub fn from_profile(profile: &Profile) -> Result<Self, AnimationError> {
        let mut bindings = Self::default();
        if let Some(fallback) = profile.str(FALLBACK).filter(|s| !s.is_empty()) {
            if !valid_token(fallback) {
                return Err(AnimationError::FallbackAction);
            }
            bindings.fallback = Some(fallback.to_owned());
        }
        for (index, entry) in profile.list(BINDINGS).unwrap_or_default().iter().enumerate() {
            let invalid = |reason| AnimationError::ProfileBinding { index, reason };
            let ProfileValue::Str(entry) = entry else {
                return Err(invalid("expected a string"));
            };
            let fields = entry.splitn(5, ' ').collect::<Vec<_>>();
            let [kind, action, weapon, variant, clip] = fields.as_slice() else {
                return Err(invalid("expected kind, action, weapon, variant and clip"));
            };
            let kind = match *kind {
                "player" => CharacterKind::Player,
                "npc" => CharacterKind::Npc,
                _ => return Err(invalid("kind must be player or npc")),
            };
            if !valid_token(action) || !valid_token(weapon) {
                return Err(invalid("invalid action or weapon token"));
            }
            let weapon = if *weapon == "-" { "" } else { *weapon };
            let variant = variant.parse().map_err(|_| invalid("invalid variant"))?;
            let clip = if let Some(name) = clip.strip_prefix("name:") {
                if name.is_empty() || name.len() > clips::MAX_NAME_BYTES || name.chars().any(char::is_control)
                {
                    return Err(invalid("invalid clip name"));
                }
                ClipBinding::Name(name.to_owned())
            } else if let Some(value) = clip.strip_prefix("index:") {
                let index = value.parse().map_err(|_| invalid("invalid clip index"))?;
                ClipBinding::Index(index)
            } else {
                return Err(invalid("expected name:<clip> or index:<index>"));
            };
            let variants = bindings
                .by_action
                .entry((*action).to_owned())
                .or_default()
                .entry(kind)
                .or_default()
                .entry(variant)
                .or_default();
            if variants.insert(weapon.to_owned(), clip).is_some() {
                return Err(invalid("duplicate action binding"));
            }
        }
        Ok(bindings)
    }

    /// Find a clip index for an action. An empty table or absent overlay binding yields `None`.
    pub fn lookup(
        &self,
        clips: &ClipTable,
        action: Action<'_>,
        overlay: bool,
    ) -> Result<Option<usize>, AnimationError> {
        if clips.clips().is_empty() {
            return Ok(None);
        }
        let variants = self
            .by_action
            .get(action.name)
            .and_then(|kinds| kinds.get(&action.kind))
            .and_then(|variants| variants.get(&action.variant));
        let binding = variants
            .and_then(|weapons| {
                weapons
                    .get(action.weapon.unwrap_or(""))
                    .or_else(|| weapons.get(""))
            })
            .or_else(|| {
                if overlay {
                    return None;
                }
                let fallback = self.fallback.as_deref()?;
                self.by_action.get(fallback)?.get(&action.kind)?.get(&0)?.get("")
            });

        match binding {
            Some(ClipBinding::Name(name)) => clips
                .index_of(name)
                .map(Some)
                .ok_or_else(|| AnimationError::ClipName(name.clone())),
            Some(ClipBinding::Index(index)) => clips
                .get(*index)
                .map(|_| Some(*index))
                .ok_or(AnimationError::ClipIndex(*index)),
            None => Ok(None),
        }
    }

    pub(super) fn report_unknown(&mut self, action: &str) -> bool {
        self.fallback.as_deref() != Some(action)
            && !self.by_action.contains_key(action)
            && self.reported.insert(action.to_owned())
    }
}

fn valid_token(text: &str) -> bool {
    !text.is_empty() && text.len() <= 64 && !text.chars().any(|c| c.is_whitespace() || c.is_control())
}
