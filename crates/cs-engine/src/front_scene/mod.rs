//! Character select and creation scenes (GST-080 to GST-089).

mod camera;
mod descriptor;
mod music;
mod presentation;
pub(crate) mod render;
pub(crate) mod slots;

pub use camera::{CameraPose, SelectCamera};
pub use descriptor::{SelectDescriptor, SelectSlot};
pub use music::FrontMusic;
pub use render::{SelectScene, SelectVideo};
pub use slots::SlotSummary;

pub(crate) use presentation::SelectZone;

use std::time::Duration;

use cs_platform::window::PixelSize;
use cs_profile::Profile;
use cs_profile::engine::entities::ShadowSettings;
use cs_render::passes::PreparedScene;

use crate::assets::{Assets, Result};
use crate::scene::{CharacterShadows, WorldFrame, WorldScene, camera::Camera as WorldCamera};

/// Character-select shadow inputs resolved for this frame by the front end.
#[derive(Debug, Clone, Copy)]
pub struct SelectShadow<'a> {
    /// The profile asset ID of the current GST-080 scene.
    pub scene: &'a str,
    /// Index in `WorldFrame::objects` of the character in view, if any.
    pub in_view: Option<usize>,
    /// Effective player setting `video.shadows` for this frame.
    pub enabled: bool,
}

impl SelectShadow<'_> {
    fn character_shadows(self, profile: &Profile) -> CharacterShadows {
        if self.enabled
            && let Some(object_index) = self.in_view
            && let Some(settings) = ShadowSettings::for_select(profile, self.scene)
        {
            return CharacterShadows::Select {
                object_index,
                settings,
            };
        }
        CharacterShadows::Disabled
    }
}

/// Prepares an entered character-select zone and the posed characters at their slot placements.
/// GST-088 uses terrain at the in-view slot and the scene's shadow overrides.
pub fn prepare_select(
    world: &mut WorldScene,
    size: PixelSize,
    assets: &Assets,
    camera: &mut WorldCamera,
    dt: Duration,
    mut frame: WorldFrame<'_>,
    shadow: SelectShadow<'_>,
) -> Result<PreparedScene> {
    frame.character_shadows = shadow.character_shadows(&assets.profile.profile);
    world.prepare_with(size, assets, camera, dt, frame)
}

#[cfg(test)]
mod tests;
