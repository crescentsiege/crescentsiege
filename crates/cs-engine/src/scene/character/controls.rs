//! UI-independent playback and appearance controls.

use std::collections::{BTreeMap, BTreeSet};

use cs_formats::character::descriptor::LOD_LEVELS;
use cs_formats::character::{Clip, ClipTable};
use cs_render::shading::Camera;
use cs_world::animation::{Animation, Playback, StartOptions};
use cs_world::character_runtime::lod::{LodPass, LodSelection};

use crate::assets::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LoopMode {
    #[default]
    Authored,
    Once,
}

#[derive(Debug)]
pub struct PlaybackControls {
    pub playing: bool,
    pub speed: f32,
    pub mode: LoopMode,
    scrub: Option<f32>,
    seek_speed: f32,
}

impl PlaybackControls {
    pub fn new(seek_speed: f32) -> Self {
        Self {
            playing: true,
            speed: 1.0,
            mode: LoopMode::Authored,
            scrub: None,
            seek_speed,
        }
    }

    pub fn frame(&self, animation: &Animation<'_>) -> f32 {
        self.scrub.unwrap_or(animation.main().frame)
    }

    pub fn select(&mut self, animation: &mut Animation<'_>, clip: usize) -> Result<()> {
        animation.start_main(
            clip,
            StartOptions {
                blend_time: (!self.playing).then_some(0.0),
                ..self.start_options()
            },
        )?;
        self.scrub = None;
        Ok(())
    }

    pub fn scrub(&mut self, clip: &Clip, frame: f32) {
        if frame.is_finite() {
            self.scrub = Some(frame.clamp(clip.start, clip.end.max(clip.start)));
            self.playing = false;
        }
    }

    pub fn advance(&mut self, animation: &mut Animation<'_>, clips: &ClipTable, seconds: f32) -> Result<()> {
        if self.playing {
            self.commit_scrub(animation, clips)?;
        }
        if let Some(frame) = self.scrub {
            animation.advance(Playback::PoseAt(frame))?;
            return Ok(());
        }
        if self.playing {
            animation.advance(Playback::Step {
                seconds,
                speed: self.speed,
            })?;
        }
        Ok(())
    }

    pub fn start_upper(
        &mut self,
        animation: &mut Animation<'_>,
        clips: &ClipTable,
        index: usize,
    ) -> Result<()> {
        self.commit_scrub(animation, clips)?;
        animation.start_upper(index, 0.0)?;
        // A rate-zero main clip keeps its authored frame when used under an upper layer.
        self.scrub = None;
        animation.advance(Playback::Step {
            seconds: 0.0,
            speed: self.speed,
        })?;
        Ok(())
    }

    fn commit_scrub(&mut self, animation: &mut Animation<'_>, clips: &ClipTable) -> Result<()> {
        let Some(frame) = self.scrub else { return Ok(()) };
        let index = animation.main().clip;
        let clip = clips.get(index).ok_or("selected clip is missing")?;
        let delta = f64::from((frame - clip.start).max(0.0));
        let seconds = if delta == 0.0 {
            0.0
        } else {
            (delta / (f64::from(clip.rate) * f64::from(self.seek_speed))) as f32
        };
        if seconds.is_finite() {
            animation.start_main(
                index,
                StartOptions {
                    blend_time: Some(0.0),
                    ..self.start_options()
                },
            )?;
            // Round towards the clip interior so seeking to the last frame cannot wrap.
            animation.advance(Playback::Step {
                seconds: seconds.next_down().max(0.0),
                speed: 1.0,
            })?;
            self.scrub = None;
        }
        Ok(())
    }

    pub fn set_mode(&mut self, animation: &mut Animation<'_>, mode: LoopMode) -> Result<()> {
        if self.mode != mode {
            self.mode = mode;
            self.restart_here(animation)?;
        }
        Ok(())
    }

    pub fn restart_here(&mut self, animation: &mut Animation<'_>) -> Result<()> {
        let frame = self.frame(animation);
        animation.start_main(
            animation.main().clip,
            StartOptions {
                blend_time: Some(0.0),
                ..self.start_options()
            },
        )?;
        self.scrub = Some(frame);
        Ok(())
    }

    fn start_options(&self) -> StartOptions {
        StartOptions {
            force: true,
            once_and_hold: self.mode == LoopMode::Once,
            ..Default::default()
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LodOverride(Option<usize>);

impl LodOverride {
    pub fn set(&mut self, index: Option<usize>) -> Result<()> {
        if index.is_some_and(|index| index >= LOD_LEVELS) {
            return Err(format!("LOD must be 0 through {}", LOD_LEVELS - 1).into());
        }
        self.0 = index;
        Ok(())
    }

    pub fn index(self) -> Option<usize> {
        self.0
    }

    pub fn select(
        self,
        automatic: Option<LodSelection>,
        visible: bool,
        full_detail: bool,
    ) -> Option<LodSelection> {
        if full_detail {
            return Some(LodSelection { index: 0, value: 0.0 });
        }
        if !visible {
            return None;
        }
        self.0.map_or(automatic, |index| {
            Some(LodSelection {
                index,
                // The explicit selection fixes progressive plug detail as well.
                value: if index == 0 {
                    0.0
                } else {
                    automatic.map_or(0.0, |lod| lod.value)
                },
            })
        })
    }
}

/// How a character's draw LOD is chosen (CHR-051).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum LodRule {
    /// The crowding level's row, or the next one with reduced detail.
    #[default]
    Crowded,
    /// The own entity: row 0 whatever the crowding, `finer` LODs finer (`lod.own_finer`, Q-1587).
    Own { finer: usize },
    /// A select-screen slot character: LOD 0 with frustum culling only (GST-091 step 4, Q-1588).
    Slot,
}

impl LodRule {
    /// The CHR-051 pass for this rule, or None when the rule fixes LOD 0.
    pub fn pass(self, nearby: usize, reduced_detail: bool) -> Option<LodPass> {
        match self {
            Self::Crowded => Some(LodPass::Draw {
                nearby,
                reduced_detail,
            }),
            Self::Own { finer } => Some(LodPass::Own { finer }),
            Self::Slot => None,
        }
    }
}

#[derive(Debug)]
pub struct Slots<T> {
    order: Vec<String>,
    values: BTreeMap<String, T>,
}

impl<T> Slots<T> {
    pub fn new<'a>(profile: &[String], authored: impl Iterator<Item = &'a String>) -> Self {
        // Profile slots first, in profile order; then any other slot the descriptor names, in name
        // order (spec#19 default: whole-character descriptors carry `part_NN` slots).
        let unlisted: BTreeSet<_> = authored.filter(|slot| !profile.contains(slot)).collect();
        Self {
            order: profile.iter().chain(unlisted).cloned().collect(),
            values: BTreeMap::new(),
        }
    }

    pub fn set(&mut self, slot: &str, load: impl FnOnce() -> Result<Option<T>>) -> Result<()> {
        if !self.order.iter().any(|name| name == slot) {
            return Err(format!("unknown part slot {slot}").into());
        }
        if let Some(value) = load()? {
            self.values.insert(slot.to_owned(), value);
        } else {
            self.values.remove(slot);
        }
        Ok(())
    }

    pub fn list(&self) -> impl Iterator<Item = (&str, Option<&T>)> {
        self.order
            .iter()
            .map(|slot| (slot.as_str(), self.values.get(slot)))
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.values.values_mut()
    }

    pub fn get_mut(&mut self, slot: &str) -> Option<&mut T> {
        self.values.get_mut(slot)
    }
}

pub fn visible(
    camera: Camera,
    position: glam::Vec3,
    radius: f32,
    settings: cs_render::shading::VisibilitySettings,
) -> bool {
    culling(settings).is_visible(
        position.into(),
        camera.eye.distance(position),
        radius,
        camera.far,
        |centre, r| camera.sphere_visible(centre.into(), r),
    )
}

/// [`visible`] without the far-plane distance test (GST-091 step 4).
pub fn in_frustum(
    camera: Camera,
    position: glam::Vec3,
    radius: f32,
    settings: cs_render::shading::VisibilitySettings,
) -> bool {
    culling(settings).in_frustum(position.into(), radius, |centre, r| {
        camera.sphere_visible(centre.into(), r)
    })
}

fn culling(settings: cs_render::shading::VisibilitySettings) -> cs_world::character_runtime::lod::Culling {
    cs_world::character_runtime::lod::Culling {
        far_radius_factor: settings.character_far_factor,
        sphere_radius_factor: settings.character_sphere_factor,
        sphere_radius_margin: settings.character_margin,
        upper_sphere_height: settings.character_height,
    }
}

#[cfg(test)]
mod tests {
    use cs_formats::character::descriptor::Layers;
    use cs_formats::character::skeleton::Joint;
    use cs_formats::character::{Channel, ChannelKeys, JointTransform, Skeleton, Timeline};
    use cs_world::animation::SpeedLimits;
    use glam::Mat4;

    use super::*;

    // M1 viewer acceptance. Clip controls use the real runtime, including a scrub followed by resume.
    #[test]
    fn m1_clip_play_pause_scrub_speed_and_once() {
        let skeleton = Skeleton::new(vec![Joint {
            name: None,
            parent: None,
            rest: JointTransform::IDENTITY,
            inverse_bind: Mat4::IDENTITY.to_cols_array(),
            scale_in_parent_space: false,
        }])
        .unwrap();
        let timeline = Timeline::for_skeleton(
            &skeleton,
            30.0,
            vec![Channel {
                node: 0,
                times: vec![0.0, 2.0],
                keys: ChannelKeys::Translation(vec![[0.0; 3], [2.0, 0.0, 0.0]]),
                keys_per_second: None,
            }],
        )
        .unwrap();
        let clips = ClipTable::new(vec![
            Clip::new("first", 0.0, 10.0),
            Clip::new("second", 10.0, 50.0),
        ])
        .unwrap();
        let mut animation = Animation::new(
            &skeleton,
            &timeline,
            &clips,
            0,
            &Layers::default(),
            SpeedLimits::default(),
        )
        .unwrap();
        let mut controls = PlaybackControls::new(1.0);
        controls.select(&mut animation, 1).unwrap();
        assert_eq!(animation.main().clip, 1);
        controls.speed = 2.0;
        controls.advance(&mut animation, &clips, 0.25).unwrap();
        assert_eq!(controls.frame(&animation), 25.0);
        controls.playing = false;
        controls.advance(&mut animation, &clips, 0.5).unwrap();
        assert_eq!(controls.frame(&animation), 25.0);
        controls.scrub(clips.get(1).unwrap(), 30.0);
        controls.advance(&mut animation, &clips, 0.5).unwrap();
        assert_eq!(
            animation.pose().local().first().unwrap().translation,
            [1.0, 0.0, 0.0]
        );
        controls.set_mode(&mut animation, LoopMode::Once).unwrap();
        controls.playing = true;
        controls.advance(&mut animation, &clips, 0.25).unwrap();
        assert!((controls.frame(&animation) - 45.0).abs() < 0.001);
        controls.advance(&mut animation, &clips, 0.25).unwrap();
        assert_eq!(controls.frame(&animation), 50.0);
        assert!(animation.main().once_and_hold);
    }

    // M1 viewer acceptance. Failed swaps preserve the previous part and profile order.
    #[test]
    fn m1_slot_swap_is_transactional() {
        let order = ["upper".into(), "head".into()];
        let mut slots = Slots::new(&order, std::iter::empty());
        slots.set("head", || Ok(Some("old"))).unwrap();
        assert!(slots.set("head", || Err("bad skeleton".into())).is_err());
        assert!(slots.set("other", || Ok(Some("wrong"))).is_err());
        assert_eq!(
            slots.list().collect::<Vec<_>>(),
            [("upper", None), ("head", Some(&"old"))]
        );
        slots.set("head", || Ok(Some("new"))).unwrap();
        assert_eq!(slots.list().last(), Some(("head", Some(&"new"))));
        slots.set("head", || Ok(None)).unwrap();
        assert_eq!(slots.list().last(), Some(("head", None)));
    }

    // CHR-023 / ITM-055 (spec#19 default).
    #[test]
    fn unlisted_part_slots_follow_profile_slots_in_name_order() {
        let profile = ["upper".into(), "lower".into(), "face".into()];
        let authored = ["part_01".into(), "lower".into(), "part_00".into(), "upper".into()];
        let slots = Slots::<()>::new(&profile, authored.iter());
        assert_eq!(
            slots.list().map(|(name, _)| name).collect::<Vec<_>>(),
            ["upper", "lower", "face", "part_00", "part_01"]
        );
    }

    // M1 viewer acceptance. Override works when the automatic threshold table culls detail.
    #[test]
    fn m1_lod_override_full_detail_and_reset() {
        let mut lod = LodOverride::default();
        let auto = LodSelection { index: 2, value: 5.0 };
        assert_eq!(lod.select(Some(auto), true, false), Some(auto));
        lod.set(Some(1)).unwrap();
        assert_eq!(lod.select(None, true, false).unwrap().index, 1);
        assert!(lod.select(Some(auto), false, false).is_none());
        assert_eq!(lod.select(None, true, true).unwrap().index, 0);
        assert!(lod.set(Some(4)).is_err());
        lod.set(None).unwrap();
        assert_eq!(lod.select(Some(auto), true, false), Some(auto));
    }
}
