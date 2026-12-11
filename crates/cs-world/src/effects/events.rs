//! Profile event bindings and floating-digit requests (FXR-096, FXR-098).

use std::collections::BTreeMap;

use cs_profile::{
    Profile, ProfileValue,
    engine::effects::{EVENTS, profile_events},
};

use super::motion::Motion;
use super::random::Pcg32;
use super::request::{Destination, EffectRequest, EntityJoint};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Choice {
    #[default]
    First,
    Nation,
    Random,
}

#[derive(Debug)]
struct Binding {
    ids: Vec<u32>,
    choice: Choice,
    joint: EventJoint,
}

#[derive(Debug, Clone, Copy)]
enum EventJoint {
    Index(i16),
    Highest,
}

impl EventJoint {
    fn destination(self, entity: u32) -> Destination {
        match self {
            Self::Index(joint) => Destination::Entity(EntityJoint { entity, joint }),
            Self::Highest => Destination::HighestJoint(entity),
        }
    }
}

/// Presentation-event bindings (FXR-098): the engine events registered in the profile, which only the engine
/// starts, and the profile's own events (Q-1714), which only the server's `effect` event action starts.
#[derive(Debug, Default)]
pub struct EventTable {
    engine: BTreeMap<&'static str, Binding>,
    profile: BTreeMap<String, Binding>,
}

impl EventTable {
    pub fn from_profile(profile: &Profile) -> Self {
        Self {
            engine: EVENTS
                .into_iter()
                .filter_map(|name| Some((name, Binding::from_profile(profile, name)?)))
                .collect(),
            profile: profile_events(profile)
                .filter_map(|name| Some((name.to_owned(), Binding::from_profile(profile, name)?)))
                .collect(),
        }
    }

    /// Selects an effect ID for an engine event. Pass the zero-based nation index, using the owner's index for
    /// `familiar_level_up`. Use the client runtime's presentation stream for random choices.
    pub fn choose(&self, event: &str, nation_index: Option<usize>, random: &mut Pcg32) -> Option<u32> {
        self.engine.get(event)?.choose(nation_index, random)
    }

    /// Builds a request for an engine event with profile-selected motion at an entity or point. Pass the strike
    /// point for hit and critical events.
    pub fn request(
        &self,
        event: &str,
        destination: Destination,
        nation_index: Option<usize>,
        random: &mut Pcg32,
    ) -> Option<EffectRequest> {
        let motion = if matches!(event, "level_up" | "respawn" | "familiar_level_up") {
            Motion::Fixed
        } else {
            Motion::Unspecified
        };
        self.engine
            .get(event)?
            .request(destination, motion, nation_index, random)
    }

    /// Builds the request for an event the server's `effect` event action names on an entity (FXR-098,
    /// Q-1714): only a profile's own event starts, with the entity as source and destination at the event's
    /// joint and the profile's motion binding for the chosen effect. An engine event's name or an unbound
    /// name starts nothing. Pass the entity's zero-based nation index for the `nation` choice.
    pub fn action_request(
        &self,
        event: &str,
        entity: u32,
        nation_index: Option<usize>,
        random: &mut Pcg32,
    ) -> Option<EffectRequest> {
        self.profile.get(event)?.request(
            Destination::Entity(EntityJoint { entity, joint: -1 }),
            Motion::Unspecified,
            nation_index,
            random,
        )
    }
}

impl Binding {
    fn from_profile(profile: &Profile, name: &str) -> Option<Self> {
        let values = profile.list(&format!("effects.events.{name}.ids"))?;
        let ids: Vec<_> = values.iter().filter_map(as_u32).collect();
        if ids.is_empty() {
            return None;
        }
        let choice = match profile.str(&format!("effects.events.{name}.choice")) {
            Some("nation") => Choice::Nation,
            Some("random") => Choice::Random,
            _ => Choice::First,
        };
        let key = format!("effects.events.{name}.joint");
        let joint = if profile.str(&key) == Some("highest") {
            EventJoint::Highest
        } else {
            EventJoint::Index(profile.int(&key).unwrap_or(-1) as i16)
        };
        Some(Self { ids, choice, joint })
    }

    fn choose(&self, nation_index: Option<usize>, random: &mut Pcg32) -> Option<u32> {
        let index = match self.choice {
            Choice::First => 0,
            Choice::Nation => nation_index.unwrap_or(0),
            Choice::Random => random.integer(self.ids.len() as u32) as usize,
        };
        self.ids.get(index).or_else(|| self.ids.first()).copied()
    }

    fn request(
        &self,
        destination: Destination,
        motion: Motion,
        nation_index: Option<usize>,
        random: &mut Pcg32,
    ) -> Option<EffectRequest> {
        let destination = if let Destination::Entity(joint) = destination {
            self.joint.destination(joint.entity)
        } else {
            destination
        };
        let source = match destination {
            Destination::Entity(joint) => Some(joint),
            Destination::Point(_) | Destination::HighestJoint(_) => None,
        };
        Some(EffectRequest {
            effect_id: self.choose(nation_index, random)?,
            source,
            destination,
            motion,
            tag: None,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FloatingNumbers {
    pub default_enabled: bool,
    pub digit_base: u32,
    pub digit_stride: u32,
    pub digit_first_column: [f32; 9],
}

impl Default for FloatingNumbers {
    fn default() -> Self {
        Self {
            default_enabled: false,
            digit_base: 70_000,
            digit_stride: 10,
            digit_first_column: std::array::from_fn(|i| -(i as f32) * 0.5),
        }
    }
}

impl FloatingNumbers {
    pub fn from_profile(profile: &Profile) -> Self {
        let defaults = Self::default();
        let number = |key, default| {
            profile
                .int(key)
                .and_then(|value| u32::try_from(value).ok())
                .unwrap_or(default)
        };
        let mut config = Self {
            default_enabled: profile
                .bool("effects.damage_numbers")
                .unwrap_or(defaults.default_enabled),
            digit_base: number("effects.digit_base", defaults.digit_base),
            digit_stride: number("effects.digit_stride", defaults.digit_stride),
            ..defaults
        };
        if let Some(columns) = profile.list("effects.digit_first_column") {
            for (output, input) in config.digit_first_column.iter_mut().zip(columns) {
                if let ProfileValue::Float(value) = input {
                    *output = *value as f32;
                }
            }
        }
        config
    }

    /// Builds digit requests in display order. The HUD supplies the player setting, event kind
    /// and value after applying HUD-093's display rules.
    pub fn requests(&self, enabled: bool, kind: u32, value: u32, target: u32) -> Vec<EffectRequest> {
        if !enabled || value == 0 {
            return Vec::new();
        }
        let digits = value.to_string();
        let Some(&first) = self.digit_first_column.get(digits.len() - 1) else {
            return Vec::new();
        };
        let Some(base) = self
            .digit_stride
            .checked_mul(kind)
            .and_then(|kind| self.digit_base.checked_add(kind))
        else {
            return Vec::new();
        };
        digits
            .bytes()
            .enumerate()
            .map(|(i, digit)| {
                Some(EffectRequest {
                    effect_id: base.checked_add(u32::from(digit - b'0'))?,
                    source: None,
                    destination: Destination::Entity(EntityJoint {
                        entity: target,
                        joint: -1,
                    }),
                    motion: Motion::Float {
                        column: first + i as f32,
                    },
                    tag: None,
                })
            })
            .collect::<Option<Vec<_>>>()
            .unwrap_or_default()
    }
}

fn as_u32(value: &ProfileValue) -> Option<u32> {
    match value {
        ProfileValue::Int(value) => u32::try_from(*value).ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use cs_profile::{MemorySource, engine};
    use glam::Vec3;

    use super::*;

    #[test]
    fn selects_first_nation_and_random_effects() {
        let source = MemorySource::new()
            .with(
                "profile/profile.toml",
                "name = 'events'\nversion = '1.0.0'\nprofile_api = '1.0'\n[parts]\nvalues = ['effects']",
            )
            .with(
                "profile/effects.toml",
                r#"
damage_numbers = true
digit_base = 200
digit_stride = 20
digit_first_column = [0.0, -1.0, -2.0, -3.0, -4.0, -5.0, -6.0, -7.0, -8.0]
[events.hit]
ids = [11, 12]
[events.familiar_level_up]
ids = [21, 22]
choice = 'nation'
[events.critical]
ids = [31, 32, 33]
choice = 'random'
"#,
            );
        let profile = Profile::load(
            &source,
            &engine::profile_schema().unwrap(),
            &engine::engine_tables().unwrap(),
        )
        .unwrap();
        let events = EventTable::from_profile(&profile);
        let mut random = Pcg32::new(19, 0);
        let mut reference = random.clone();
        assert_eq!(events.choose("hit", Some(1), &mut random), Some(11));
        assert_eq!(events.choose("familiar_level_up", Some(1), &mut random), Some(22));
        assert_eq!(events.choose("familiar_level_up", Some(2), &mut random), Some(21));
        assert_eq!(events.choose("respawn", None, &mut random), None);
        let at = Destination::Point(Vec3::X);
        let request = events.request("critical", at, None, &mut random).unwrap();
        assert_eq!(request.effect_id, 31 + reference.integer(3));
        assert_eq!((request.destination, request.motion), (at, Motion::Unspecified));
        assert_eq!(random.next(), reference.next());

        let digits = FloatingNumbers::from_profile(&profile);
        assert!(digits.default_enabled);
        assert!(digits.requests(false, 1, 203, 7).is_empty());
        let requests = digits.requests(true, 1, 203, 7);
        assert_eq!(
            requests.iter().map(|r| r.effect_id).collect::<Vec<_>>(),
            [222, 220, 223]
        );
        for (request, column) in requests.iter().zip([-2.0, -1.0, 0.0]) {
            assert_eq!(request.motion, Motion::Float { column });
            assert_eq!(
                request.destination,
                Destination::Entity(EntityJoint { entity: 7, joint: -1 })
            );
        }
        assert!(digits.requests(true, u32::MAX, 7, 7).is_empty());
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod motion_binding_tests {
    use super::*;
    use cs_profile::{
        MemorySource,
        engine::{engine_tables, profile_schema},
    };

    #[test]
    fn fxr_090_event_motion_uses_the_profile_unless_the_request_names_motion() {
        let source = MemorySource::new()
            .with(
                cs_profile::MANIFEST_ID,
                "name='test'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['effects']",
            )
            .with(
                "profile/effects.toml",
                "
motion={'1'='sweep','2'='straight','3'='homing','4'='fixed'}
[events.hit]
ids=[1]
",
            );
        let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
        let request = EventTable::from_profile(&profile)
            .request(
                "hit",
                Destination::Point(glam::Vec3::ZERO),
                None,
                &mut Pcg32::new(1, 1),
            )
            .unwrap();
        assert_eq!(request.motion.resolve(&profile, request.effect_id), Motion::Sweep);
        assert_eq!(Motion::Unspecified.resolve(&profile, 2), Motion::Straight);
        assert_eq!(Motion::Unspecified.resolve(&profile, 3), Motion::Homing);
        assert_eq!(Motion::Unspecified.resolve(&profile, 4), Motion::Fixed);
        assert_eq!(Motion::Unspecified.resolve(&profile, 5), Motion::Fixed);
        for explicit in [
            Motion::Fixed,
            Motion::Homing,
            Motion::Arc { speed: 4.0 },
            Motion::Float { column: 0.5 },
        ] {
            assert_eq!(explicit.resolve(&profile, 1), explicit);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod profile_event_tests {
    use super::*;
    use cs_profile::{
        MemorySource,
        engine::{engine_tables, profile_schema},
    };

    fn table(effects: &str) -> EventTable {
        let source = MemorySource::new()
            .with(
                cs_profile::MANIFEST_ID,
                "name='test'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['effects']",
            )
            .with("profile/effects.toml", effects);
        let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
        EventTable::from_profile(&profile)
    }

    #[test]
    fn fxr_098_q_1714_the_effect_action_starts_a_bound_profile_event() {
        let events = table(
            "
[events.parade]
ids = [41, 42]
choice = 'nation'
joint = 3
[events.lantern]
ids = [51]
joint = 'highest'
[events.hit]
ids = [11]
",
        );
        let mut random = Pcg32::new(5, 0);
        let request = events.action_request("parade", 7, Some(1), &mut random).unwrap();
        let at = EntityJoint { entity: 7, joint: 3 };
        assert_eq!(request.effect_id, 42);
        assert_eq!(request.source, Some(at));
        assert_eq!(request.destination, Destination::Entity(at));
        assert_eq!(request.motion, Motion::Unspecified);
        let request = events.action_request("parade", 7, Some(9), &mut random).unwrap();
        assert_eq!(request.effect_id, 41);
        let request = events.action_request("lantern", 8, None, &mut random).unwrap();
        assert_eq!(
            (request.effect_id, request.source, request.destination),
            (51, None, Destination::HighestJoint(8))
        );
        // Engine events stay with the engine; profile events stay with the action.
        assert!(events.action_request("hit", 7, None, &mut random).is_none());
        assert_eq!(events.choose("hit", None, &mut random), Some(11));
        assert!(events.choose("parade", Some(1), &mut random).is_none());
        let point = Destination::Point(glam::Vec3::ZERO);
        assert!(events.request("parade", point, None, &mut random).is_none());
    }

    #[test]
    fn fxr_098_q_1714_an_unbound_action_event_starts_nothing() {
        let events = table(
            "
[events.parade]
ids = [41]
[events.lantern]
choice = 'random'
",
        );
        let mut random = Pcg32::new(5, 0);
        let reference = random.clone();
        assert!(events.action_request("missing", 7, None, &mut random).is_none());
        assert!(events.action_request("lantern", 7, None, &mut random).is_none());
        assert!(events.action_request("Parade", 7, None, &mut random).is_none());
        assert_eq!(random.next(), reference.clone().next());
        assert!(table("").action_request("parade", 7, None, &mut random).is_none());
    }
}
