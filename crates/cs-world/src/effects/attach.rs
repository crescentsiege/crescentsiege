//! Owner-held effects on animated joints (FXR-080).

use std::sync::Arc;

use cs_formats::effect::{Effect, EffectPlug, EffectPlugEntry, PlugShow};
use glam::{Mat4, Vec3};

use super::instance::{CreateError, EffectRandom, EffectRuntime, Instance, InstanceLife, valid_delta};
use super::part::EffectFrame;
use super::{EffectSettings, PrimitiveSink};

#[derive(Debug, thiserror::Error)]
pub enum AttachError {
    #[error("effect plug entry {entry} could not resolve bundle {asset:?}")]
    MissingBundle { entry: usize, asset: String },
    #[error(transparent)]
    Create(#[from] CreateError),
}

/// One attached plug. Keep it with its owner and drop it when that owner is removed.
#[derive(Debug)]
pub struct EffectPlugInstance {
    entries: Vec<Entry>,
    elapsed: f64,
    gated: bool,
    stopped: bool,
}

#[derive(Debug)]
struct Entry {
    descriptor: EffectPlugEntry,
    instance: Instance,
    joint_present: bool,
}

impl EffectPlugInstance {
    /// Resolves the plug's bundles and starts its entries in descriptor order.
    pub fn new<R>(
        runtime: &mut EffectRuntime<R>,
        plug: &EffectPlug,
        gated: bool,
        resolve: impl FnMut(&str) -> Option<Arc<Effect>>,
    ) -> Result<Self, AttachError> {
        Self::new_with(runtime, plug, gated, resolve, |random| random)
    }

    /// Supplies the numeric verifier's random source before each entry's part pools initialize.
    pub fn new_with<R>(
        runtime: &mut EffectRuntime<R>,
        plug: &EffectPlug,
        gated: bool,
        mut resolve: impl FnMut(&str) -> Option<Arc<Effect>>,
        mut random: impl FnMut(EffectRandom) -> EffectRandom,
    ) -> Result<Self, AttachError> {
        let bundles = plug
            .entry
            .iter()
            .enumerate()
            .map(|(entry, descriptor)| {
                resolve(&descriptor.effect).ok_or_else(|| AttachError::MissingBundle {
                    entry,
                    asset: descriptor.effect.clone(),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut entries = Vec::with_capacity(plug.entry.len());
        for (descriptor, bundle) in plug.entry.iter().cloned().zip(bundles) {
            let mut instance = runtime.create_persistent_with(bundle, &mut random)?;
            instance.placement.plug_scale = descriptor.scale;
            instance.start();
            entries.push(Entry {
                descriptor,
                instance,
                joint_present: false,
            });
        }
        Ok(Self {
            entries,
            elapsed: 0.0,
            gated,
            stopped: false,
        })
    }

    /// The persistent instances in descriptor order, including expired entries.
    pub fn instances(&self) -> impl ExactSizeIterator<Item = &Instance> {
        self.entries.iter().map(|entry| &entry.instance)
    }

    /// Updates against the current owner-space joint matrices, before any inverse bind
    /// transforms are applied. For rigid objects, pass the corresponding local joint transforms.
    pub fn update(&mut self, dt: f32, frame: EffectFrame<'_>, world_from_owner: Mat4, joints: &[Mat4]) {
        if !valid_delta(dt) {
            return;
        }
        let previous = self.elapsed;
        self.elapsed += f64::from(dt);
        for entry in &mut self.entries {
            let descriptor = &entry.descriptor;
            let joint = joints.get(usize::from(descriptor.joint));
            entry.joint_present = joint.is_some();
            let Some(joint) = joint else {
                continue;
            };
            let world_from_joint = world_from_owner * joint;
            let instance = &mut entry.instance;
            instance.placement.position = world_from_joint.transform_point3(Vec3::from(descriptor.offset));
            instance
                .placement
                .set_direction(world_from_joint.transform_vector3(Vec3::from(descriptor.direction)));

            let period = f64::from(descriptor.period);
            // Start only changes readiness. One start suffices if a frame crosses several periods.
            if !self.stopped
                && descriptor.show == PlugShow::Periodic
                && period > 0.0
                && (self.elapsed / period).floor() > (previous / period).floor()
            {
                instance.start();
            }
            instance.update(dt, frame, f32::INFINITY);
        }
    }

    /// The draw pass's rebuild of the entries' draw data where the last update placed them (ENG-012, Q-1642).
    pub fn refresh(&mut self, frame: EffectFrame<'_>) {
        for entry in &mut self.entries {
            entry.instance.refresh(frame);
        }
    }

    /// Stops the entries normally at the owner's death and disables subsequent periodic starts.
    pub fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        for entry in &mut self.entries {
            if entry.instance.life() != InstanceLife::Dead {
                entry.instance.stop(false);
            }
        }
    }

    /// Submits entries in descriptor order when the owner draws. Movement and the weapon
    /// setting govern visibility and leave the simulation running.
    pub fn draw(
        &self,
        frame: EffectFrame<'_>,
        moving: bool,
        settings: EffectSettings,
        sink: &mut dyn PrimitiveSink,
    ) {
        if self.gated && !settings.weapon_effects {
            return;
        }
        for entry in &self.entries {
            if entry.joint_present && (entry.descriptor.show != PlugShow::Moving || moving) {
                entry.instance.draw(frame, sink);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::FRAC_PI_2;

    use cs_formats::{
        character::{
            Channel, ChannelKeys, Clip, ClipTable, Joint, JointTransform, Skeleton, Timeline,
            descriptor::Layers, skeleton::IDENTITY,
        },
        effect::plug,
    };
    use glam::Quat;

    use super::*;
    use crate::{
        animation::{Animation, Playback, SpeedLimits},
        effects::request::tests::{bundle, camera, frame},
    };

    #[test]
    fn t_fxr_09_plug_follows_clip_and_obeys_lifecycle() {
        let skeleton = Skeleton::new(vec![Joint {
            name: None,
            parent: None,
            rest: JointTransform::IDENTITY,
            inverse_bind: IDENTITY,
            scale_in_parent_space: false,
        }])
        .unwrap();
        let timeline = Timeline::for_skeleton(
            &skeleton,
            1.0,
            vec![
                Channel {
                    node: 0,
                    times: vec![0.0, 1.0],
                    keys: ChannelKeys::Translation(vec![[0.0; 3], [2.0, 0.0, 0.0]]),
                    keys_per_second: None,
                },
                Channel {
                    node: 0,
                    times: vec![0.0, 1.0],
                    keys: ChannelKeys::Rotation(vec![
                        Quat::IDENTITY.to_array(),
                        Quat::from_rotation_y(FRAC_PI_2).to_array(),
                    ]),
                    keys_per_second: None,
                },
            ],
        )
        .unwrap();
        let clips = ClipTable::new(vec![Clip::new("fixture", 0.0, 2.0)]).unwrap();
        let mut animation = Animation::new(
            &skeleton,
            &timeline,
            &clips,
            0,
            &Layers::default(),
            SpeedLimits::default(),
        )
        .unwrap();
        let owner = Mat4::from_scale_rotation_translation(
            Vec3::new(2.0, 3.0, 4.0),
            Quat::IDENTITY,
            Vec3::new(10.0, 0.0, 0.0),
        );
        let descriptor = plug::parse(
            "effects/joints.csfxplug",
            br#"
[[entry]]
effect = "effects/steady.cseffect"
joint = 0
offset = [1.0, 0.0, 0.0]
direction = [0.0, 0.0, 1.0]
scale = 2.0

[[entry]]
effect = "effects/steady.cseffect"
joint = 0
show = "moving"

[[entry]]
effect = "effects/pulse.cseffect"
joint = 0
show = "periodic"
period = 1.0

[[entry]]
effect = "effects/steady.cseffect"
joint = 1
"#,
        )
        .unwrap();
        let steady = Arc::new(bundle());
        let pulse = Arc::new(Effect {
            life: 0.375,
            ..bundle()
        });
        let mut runtime = EffectRuntime::<()>::new(7);
        let mut plug = EffectPlugInstance::new(&mut runtime, &descriptor, true, |id| match id {
            "effects/steady.cseffect" => Some(steady.clone()),
            "effects/pulse.cseffect" => Some(pulse.clone()),
            _ => None,
        })
        .unwrap();
        let serials: Vec<_> = plug.instances().map(Instance::serial).collect();
        assert_eq!(serials, [1, 2, 3, 4]);

        let camera = camera();
        let frame = frame(&camera);
        let enabled = EffectSettings::default();
        let disabled = EffectSettings {
            weapon_effects: false,
            ..enabled
        };
        let mut drawn = Vec::new();
        let count = |plug: &EffectPlugInstance, moving, settings| {
            let mut output = Vec::new();
            plug.draw(frame, moving, settings, &mut output);
            output.len()
        };

        animation.advance(Playback::PoseAt(0.0)).unwrap();
        plug.update(0.25, frame, owner, animation.pose().joint_matrices());
        let first = plug.instances().next().unwrap();
        assert_eq!(first.placement.position, Vec3::new(12.0, 0.0, 0.0));
        assert_eq!(first.placement.direction(), Vec3::Z);
        assert_eq!(first.placement.plug_scale, 2.0);
        assert_eq!(plug.instances().nth(3).unwrap().clock(), 0.0);
        assert_eq!(count(&plug, false, enabled), 2);
        assert_eq!(count(&plug, true, enabled), 3);
        assert_eq!(count(&plug, true, disabled), 0);

        animation.advance(Playback::PoseAt(1.0)).unwrap();
        let joints = animation.pose().joint_matrices();
        plug.update(0.25, frame, owner, joints);
        let first = plug.instances().next().unwrap();
        assert!(
            first
                .placement
                .position
                .abs_diff_eq(Vec3::new(14.0, 0.0, -4.0), 2e-6)
        );
        assert!(first.placement.direction().abs_diff_eq(Vec3::X, 2e-6));
        assert_eq!(plug.instances().nth(1).unwrap().clock(), 0.5);
        assert_eq!(plug.instances().nth(2).unwrap().life(), InstanceLife::Dead);
        assert_eq!(count(&plug, false, enabled), 1);
        assert_eq!(count(&plug, true, enabled), 2);

        plug.update(0.375, frame, owner, joints);
        assert_eq!(plug.instances().nth(2).unwrap().life(), InstanceLife::Dead);
        plug.update(0.125, frame, owner, joints);
        assert_eq!(plug.instances().nth(2).unwrap().clock(), 0.125);
        assert_eq!(plug.instances().nth(2).unwrap().life(), InstanceLife::Live);
        assert_eq!(count(&plug, true, enabled), 3);
        plug.update(0.0, frame, owner, &[]);
        assert_eq!(count(&plug, true, enabled), 0);
        assert_eq!(plug.instances().nth(2).unwrap().clock(), 0.125);

        plug.stop();
        plug.stop();
        assert_eq!(plug.instances().next().unwrap().life(), InstanceLife::Dying);
        assert_eq!(plug.instances().nth(2).unwrap().life(), InstanceLife::Dying);
        plug.update(0.875, frame, owner, joints);
        assert_eq!(count(&plug, true, enabled), 2);
        plug.update(0.125, frame, owner, joints);
        assert_eq!(plug.instances().nth(2).unwrap().life(), InstanceLife::Dead);
        plug.update(1.0, frame, owner, joints);
        plug.draw(frame, true, enabled, &mut drawn);
        assert!(drawn.is_empty());
        drop(plug);
        assert!(runtime.requests().is_empty());

        let mut ungated =
            EffectPlugInstance::new(&mut runtime, &descriptor, false, |_| Some(steady.clone())).unwrap();
        ungated.update(0.25, frame, Mat4::from_scale(Vec3::ZERO), joints);
        assert_eq!(
            ungated.instances().next().unwrap().placement.direction(),
            Vec3::NEG_Z
        );
        assert_eq!(count(&ungated, false, disabled), 2);
    }
}
