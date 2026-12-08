//! CPU orchestration for the update and draw steps (ANI-050, ANI-051).

use cs_formats::character::descriptor::LodThresholds;

use super::{Animation, AnimationError, Playback, Pose, TrailWindow};

/// The character systems called during animation update. Camera, attachment and movement data belong
/// to the caller implementing these stages.
pub trait UpdateStages {
    /// Return true to cull the character. The LOD threshold may already have ruled it out.
    fn cull(&mut self, lod: Option<usize>) -> bool;
    fn update_plug_detail(&mut self, lod: usize, lod_value: f32);
    fn update_trails(&mut self, lod: usize, window: Option<TrailWindow>);
    fn update_effect_attachments(&mut self, lod: usize);
    fn update_cloak(&mut self, lod: usize);
}

/// Alpha multiplier for either the parts or the plugs in a draw.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Opacity(f32);

impl Default for Opacity {
    fn default() -> Self {
        Self(1.0)
    }
}

impl Opacity {
    pub fn new(value: f32) -> Result<Self, AnimationError> {
        if !(0.0..=1.0).contains(&value) {
            return Err(AnimationError::Opacity);
        }
        Ok(Self(value))
    }

    pub fn multiplier(self) -> f32 {
        self.0
    }

    /// The resulting alpha for source-alpha / inverse-source-alpha blending.
    pub fn apply(self, texture_alpha: f32) -> f32 {
        texture_alpha * self.0
    }
}

/// Draw inputs. Part and plug slots are supplied in the profile's draw order.
#[derive(Debug, Clone, Copy)]
pub struct DrawFrame<'a> {
    pub lod_value: f32,
    pub crowding_row: usize,
    pub reduced_detail: bool,
    pub part_slots: &'a [&'a str],
    pub has_collision_part: bool,
    pub plug_slots: &'a [&'a str],
    pub parts_opacity: Opacity,
    pub plugs_opacity: Opacity,
}

/// Draw stages consume CPU matrices. The implementation submits graphics work and skips any slot
/// without geometry at the selected LOD.
pub trait DrawStages {
    fn skin_part(&mut self, slot: &str, lod: usize, pose: &Pose);
    fn skin_collision_part(&mut self, lod: usize, pose: &Pose);
    fn draw_part(&mut self, slot: &str, lod: usize, opacity: Opacity);
    /// Draw the plug and queue its trail, if any.
    fn draw_plug(&mut self, slot: &str, lod: usize, pose: &Pose, opacity: Opacity);
    fn draw_effect_attachments(&mut self, lod: usize, pose: &Pose);
    fn draw_cloak(&mut self, lod: usize, pose: &Pose);
}

impl Animation<'_> {
    /// Select the update LOD, advance playback, then run the visible update stages in order.
    ///
    /// Returns the LOD if the character survived culling. Use that visibility result before drawing.
    pub fn update_frame(
        &mut self,
        thresholds: &LodThresholds,
        lod_value: f32,
        playback: Playback,
        stages: &mut impl UpdateStages,
    ) -> Result<Option<usize>, AnimationError> {
        super::nonnegative(lod_value, "LOD value")?;
        let lod = thresholds.lod(0, lod_value);
        self.advance(playback)?;
        if stages.cull(lod) {
            return Ok(None);
        }
        if let Some(lod) = lod {
            stages.update_plug_detail(lod, lod_value);
            stages.update_trails(lod, self.trail_window());
            stages.update_effect_attachments(lod);
            stages.update_cloak(lod);
        }
        Ok(lod)
    }

    /// Recompute LOD for crowding, pose, skin, then submit draw stages in order.
    pub fn draw_frame(
        &mut self,
        thresholds: &LodThresholds,
        frame: DrawFrame<'_>,
        stages: &mut impl DrawStages,
    ) -> Result<Option<usize>, AnimationError> {
        super::nonnegative(frame.lod_value, "LOD value")?;
        let row = frame
            .crowding_row
            .saturating_add(usize::from(frame.reduced_detail));
        let Some(lod) = thresholds.lod(row, frame.lod_value) else {
            return Ok(None);
        };
        let pose = self.pose();
        for slot in frame.part_slots {
            stages.skin_part(slot, lod, pose);
        }
        if frame.has_collision_part {
            stages.skin_collision_part(lod, pose);
        }
        for slot in frame.part_slots {
            stages.draw_part(slot, lod, frame.parts_opacity);
        }
        for slot in frame.plug_slots {
            stages.draw_plug(slot, lod, pose, frame.plugs_opacity);
        }
        stages.draw_effect_attachments(lod, pose);
        stages.draw_cloak(lod, pose);
        Ok(Some(lod))
    }
}
