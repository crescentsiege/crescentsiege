//! The video and effects settings the scene applies while playing (SET-003): the `frame` keys
//! from the next frame, and the `reload` texture qualities, whose change prepares resident
//! textures again (SET-021, ENG-066).

use cs_engine::{assets::TextureGroups, front_scene::SelectVideo};
use cs_render::settings::Quality;
use toml::Value;

/// One frame's reading of the scene's video settings.
#[derive(Debug, Clone, Copy)]
pub struct SceneVideo {
    /// `video.view_distance`, `video.shadows`, `video.character_detail`, `effects.weapon_effects`.
    pub video: SelectVideo,
    /// `video.texture_quality`; `None` keeps the renderer's configured quality.
    pub texture_quality: Option<Quality>,
    /// `video.texture_quality_{characters,objects,terrain}`; `same` is `None`.
    pub groups: TextureGroups,
}

impl SceneVideo {
    pub fn read<'a>(setting: impl Fn(&str) -> Option<&'a Value>) -> Self {
        let quality = |key| match setting(key).and_then(Value::as_str) {
            Some("low") => Some(Quality::Low),
            Some("medium") => Some(Quality::Medium),
            Some("high") => Some(Quality::High),
            _ => None,
        };
        Self {
            video: SelectVideo {
                view_distance: setting("video.view_distance")
                    .and_then(Value::as_integer)
                    .and_then(|n| u16::try_from(n).ok()),
                shadows: setting("video.shadows").and_then(Value::as_bool).unwrap_or(true),
                reduced_character_detail: setting("video.character_detail").and_then(Value::as_str)
                    == Some("reduced"),
                weapon_effects: setting("effects.weapon_effects")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
            },
            texture_quality: quality("video.texture_quality"),
            groups: TextureGroups {
                characters: quality("video.texture_quality_characters"),
                objects: quality("video.texture_quality_objects"),
                terrain: quality("video.texture_quality_terrain"),
            },
        }
    }

    /// Copies into `target` each setting whose value differs between `previous` and this reading,
    /// so a committed change applies from the next frame and an unchanged key keeps the value the
    /// scene was started with (a capture's own settings, for one).
    pub fn apply_changes(&self, previous: &Self, target: &mut Self) {
        fn copy<T: PartialEq + Copy>(next: T, previous: T, target: &mut T) {
            if next != previous {
                *target = next;
            }
        }
        let (next, old, video) = (&self.video, &previous.video, &mut target.video);
        copy(next.view_distance, old.view_distance, &mut video.view_distance);
        copy(next.shadows, old.shadows, &mut video.shadows);
        copy(
            next.reduced_character_detail,
            old.reduced_character_detail,
            &mut video.reduced_character_detail,
        );
        copy(next.weapon_effects, old.weapon_effects, &mut video.weapon_effects);
        copy(
            self.texture_quality,
            previous.texture_quality,
            &mut target.texture_quality,
        );
        let (next, old, groups) = (&self.groups, &previous.groups, &mut target.groups);
        copy(next.characters, old.characters, &mut groups.characters);
        copy(next.objects, old.objects, &mut groups.objects);
        copy(next.terrain, old.terrain, &mut groups.terrain);
    }

    /// The texture qualities to apply when this reading follows one that gave `overall` and
    /// `groups`: `Some` only when a `reload` key changed. `frame` keys never re-prepare textures.
    pub fn texture_change(
        &self,
        overall: Quality,
        groups: TextureGroups,
    ) -> Option<(Quality, TextureGroups)> {
        let next = (self.texture_quality.unwrap_or(overall), self.groups);
        (next != (overall, groups)).then_some(next)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn read(values: &BTreeMap<&str, Value>) -> SceneVideo {
        SceneVideo::read(|key| values.get(key))
    }

    #[test]
    fn set_003_frame_keys_read_each_frame_and_only_reload_keys_prepare_textures_again() {
        let mut values = BTreeMap::from([
            ("video.view_distance", Value::Integer(512)),
            ("video.shadows", Value::Boolean(true)),
            ("video.character_detail", Value::String("normal".into())),
            ("effects.weapon_effects", Value::Boolean(true)),
            ("video.texture_quality", Value::String("high".into())),
            ("video.texture_quality_characters", Value::String("same".into())),
        ]);
        let before = read(&values);
        let overall = before.texture_quality.unwrap();
        assert_eq!(before.video.view_distance, Some(512));
        assert_eq!(before.texture_change(overall, before.groups), None);

        // `frame` keys: the next reading carries them, and nothing is prepared again.
        values.insert("video.view_distance", Value::Integer(200));
        values.insert("video.shadows", Value::Boolean(false));
        values.insert("video.character_detail", Value::String("reduced".into()));
        values.insert("effects.weapon_effects", Value::Boolean(false));
        let frame = read(&values);
        assert_eq!(frame.video.view_distance, Some(200));
        assert!(!frame.video.shadows && frame.video.reduced_character_detail && !frame.video.weapon_effects);
        assert_eq!(frame.texture_change(overall, before.groups), None);

        // `reload` keys: a group or the overall quality changes the textures to prepare.
        values.insert("video.texture_quality_characters", Value::String("low".into()));
        let group = read(&values);
        let expected = TextureGroups {
            characters: Some(Quality::Low),
            ..TextureGroups::default()
        };
        assert_eq!(
            group.texture_change(overall, before.groups),
            Some((Quality::High, expected))
        );
        values.insert("video.texture_quality", Value::String("medium".into()));
        let both = read(&values);
        assert_eq!(
            both.texture_change(overall, expected),
            Some((Quality::Medium, expected))
        );
    }

    #[test]
    fn set_003_a_committed_change_applies_and_unchanged_keys_keep_the_scene_values() {
        let mut values = BTreeMap::from([
            ("video.view_distance", Value::Integer(512)),
            ("video.shadows", Value::Boolean(true)),
            ("video.texture_quality", Value::String("high".into())),
        ]);
        let previous = read(&values);
        // The scene started from other values, as a capture's own settings.
        let mut scene = previous;
        scene.video.view_distance = Some(256);
        scene.texture_quality = Some(Quality::Low);

        let unchanged = read(&values);
        let mut target = scene;
        unchanged.apply_changes(&previous, &mut target);
        assert_eq!(target.video.view_distance, Some(256));
        assert_eq!(target.texture_quality, Some(Quality::Low));

        values.insert("video.view_distance", Value::Integer(300));
        values.insert("video.shadows", Value::Boolean(false));
        values.insert("video.texture_quality_terrain", Value::String("medium".into()));
        let changed = read(&values);
        changed.apply_changes(&previous, &mut target);
        assert_eq!(target.video.view_distance, Some(300));
        assert!(!target.video.shadows);
        assert_eq!(target.groups.terrain, Some(Quality::Medium));
        assert_eq!(target.texture_quality, Some(Quality::Low));
    }
}
