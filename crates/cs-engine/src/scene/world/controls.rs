//! The interactive world controls apply at the next frame boundary.

use cs_formats::environment::Preset;
use cs_profile::Profile;
use cs_render::world::{
    objects::DebugViews,
    terrain::{ViewDistanceRange, view_distance},
};
use cs_world::environment::{ClockSettings, WeatherState};

use crate::front_scene::SelectVideo;

#[derive(Debug, Clone, Copy)]
/// Live scene settings used by the interactive world panel.
pub struct WorldControls {
    pub range: ViewDistanceRange,
    pub distance: f32,
    pub clock_scale: f64,
    pub collision: bool,
    pub wireframe: bool,
    pub weapon_effects: bool,
    pub shadows: bool,
    pub debug: DebugViews,
}

impl WorldControls {
    pub(super) fn from_profile(profile: &Profile) -> Self {
        let range = ViewDistanceRange::from_profile(profile);
        Self {
            range,
            distance: range.max,
            clock_scale: ClockSettings::from_profile(profile).scale,
            collision: false,
            wireframe: false,
            weapon_effects: true,
            shadows: profile
                .settings()
                .and_then(|settings| {
                    let key = "video.shadows";
                    settings
                        .locked
                        .get(key)
                        .or_else(|| settings.schema.get(key)?.default.as_ref())?
                        .as_bool()
                })
                .unwrap_or(true),
            debug: DebugViews::default(),
        }
    }

    pub(super) fn set_distance(&mut self, distance: Option<u16>) {
        self.distance = distance.map_or(self.range.max, f32::from);
    }

    /// Applies the player's `frame` video settings from the next frame (SET-003): the view
    /// distance, whose far plane, terrain detail radius and culling follow (SET-022, WRN-012),
    /// shadows (SET-023) and weapon effects (FXR-120).
    pub fn apply_video(&mut self, video: SelectVideo) {
        self.set_distance(video.view_distance);
        self.shadows = video.shadows;
        self.weapon_effects = video.weapon_effects;
    }

    pub(super) fn unscaled_far(self, factor: f32) -> f64 {
        f64::from(view_distance(Some(self.distance), self.range, factor, 1.0))
    }
}

/// Clock and weather values supplied to the world controls before an edit.
#[derive(Debug)]
pub struct WorldControlState<'a> {
    pub clock_locked: bool,
    pub hour: f64,
    pub weather_locked: bool,
    pub weather: WeatherState,
    pub presets: &'a [Preset],
}

/// Clock and weather changes to apply after the world controls have been edited.
#[derive(Debug, Default)]
pub struct WorldControlEdits {
    pub hour: Option<f64>,
    pub clock_scale_changed: bool,
    pub weather: Option<WeatherState>,
}

#[cfg(test)]
mod tests {
    use cs_profile::{Profile, engine};

    use super::*;

    #[test]
    fn set_022_a_view_distance_change_sets_the_next_frame_far_plane_in_the_current_zone() {
        let tables = engine::engine_tables().unwrap();
        let profile = Profile::defaults(&engine::profile_schema().unwrap(), &tables);
        let mut controls = WorldControls::from_profile(&profile);
        let [min, max] = [controls.range.min, controls.range.max];
        assert_eq!(controls.unscaled_far(1.5), f64::from((max * 1.5).trunc()));

        // The new value × the zone's view factor, truncated to whole metres (WRN-001).
        controls.apply_video(SelectVideo {
            view_distance: Some(201),
            shadows: false,
            weapon_effects: false,
            ..SelectVideo::default()
        });
        assert_eq!(controls.unscaled_far(1.5), 301.0);
        assert!(!controls.shadows && !controls.weapon_effects);

        // A value outside the profile range is held to it.
        controls.apply_video(SelectVideo {
            view_distance: Some(1),
            ..SelectVideo::default()
        });
        assert_eq!(controls.unscaled_far(1.0), f64::from(min));
        assert!(controls.shadows && controls.weapon_effects);
    }
}
