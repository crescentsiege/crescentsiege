//! REF-019 clock controls for a staged select scene.

use std::time::Duration;

use cs_formats::character::{Clip, LoopMode};
use cs_platform::window::PixelSize;
use cs_world::animation::StartOptions;

use crate::front_scene::{SelectScene, SelectVideo, render::Background};
use crate::{
    assets::{Assets, Result},
    scene::{Character, Preview, camera::Camera},
};

impl SelectScene {
    /// Phase the loops while holding the scripted camera and chosen clip still.
    pub fn phase_capture(&mut self, fraction: f64) -> Result<()> {
        for (actor, object) in self.actors.iter().zip(&mut self.objects) {
            if self.camera.chosen() != Some(actor.slot)
                && let Preview::Character(character) = &mut object.preview
            {
                character.phase_capture_loop(fraction)?;
            }
        }
        Ok(())
    }

    /// Step the background without filling a render target for an unsampled frame.
    pub fn settle_capture(
        &mut self,
        size: PixelSize,
        assets: &Assets,
        step: Duration,
        video: SelectVideo,
    ) -> Result<()> {
        if let Background::Zone(world) = &mut self.background {
            if let Some(zone) = &mut world.select {
                zone.update(&self.camera, video.view_distance);
            }
            world.set_weapon_effects(video.weapon_effects);
            world.settle_with(
                size,
                assets,
                &mut Camera::default(),
                (step, Some(step.as_secs_f32())),
                &mut self.objects,
            )?;
        } else {
            // The flat backdrop also runs character attachment effects.
            drop(self.prepare(size, assets, step, video)?);
        }
        Ok(())
    }
}

impl Character {
    /// Start the current idle clip at its REF-019 loop phase.
    pub fn phase_capture_loop(&mut self, fraction: f64) -> Result<()> {
        let index = self.main();
        let Some((elapsed, blend)) = self
            .clips()
            .get(index)
            .and_then(|clip| loop_phase(clip, fraction))
        else {
            return Ok(());
        };
        self.start_scene_clip(
            index,
            StartOptions {
                force: true,
                blend_time: Some(0.0),
                ..StartOptions::default()
            },
        )?;
        self.step_capture(elapsed)?;
        if let Some(blend) = blend {
            self.step_capture(blend)?;
        }
        Ok(())
    }
}

fn loop_phase(clip: &Clip, fraction: f64) -> Option<(f32, Option<f32>)> {
    if fraction <= 0.0
        || fraction >= 1.0
        || !fraction.is_finite()
        || clip.rate <= 0.0
        || clip.end <= clip.start
    {
        return None;
    }
    let start = f64::from(clip.start);
    let end = f64::from(clip.end);
    let rate = f64::from(clip.rate);
    let playback = (end - start) / rate;
    let blend = if clip.loop_mode == LoopMode::PauseBlend {
        f64::from(clip.blend_time)
    } else {
        0.0
    };
    let phase = fraction * (playback + blend);
    let seconds = |time: f64| time.min(f64::from(f32::MAX)) as f32;
    if blend > 0.0 && phase >= playback {
        // ANI-004 starts pause-blend after the frame has passed the end of the clip.
        let past_end = (f64::from(clip.end.next_up()) - start) / rate;
        Some((seconds(past_end), Some(seconds(phase - playback))))
    } else {
        Some((seconds(phase), None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_ref_01_idle_clips_span_their_own_periods() {
        let mut clip = Clip::new("idle", 12.0, 22.0);
        clip.rate = 8.0;
        assert_eq!(loop_phase(&clip, 0.5), Some((0.625, None)));
        clip.rate = 20.0;
        assert_eq!(loop_phase(&clip, 0.5), Some((0.25, None)));
        clip.rate = 10.0;
        clip.blend_time = 1.0;
        clip.loop_mode = LoopMode::PauseBlend;
        let (elapsed, blend) = loop_phase(&clip, 0.75).unwrap();
        assert!(elapsed > 1.0);
        assert_eq!(blend, Some(0.5));
    }
}
