//! Layer resolution and CPU posing (ANI-010, ANI-011, ANI-021, ANI-022, CHR-002, CHR-003).

use std::ops::RangeInclusive;

use cs_formats::character::descriptor::{JointIssue, JointRange, Layers, resolve_joint};
use cs_formats::character::plug::JointRef;
use cs_formats::character::skeleton;
use cs_formats::character::timeline::{JointSample, sample, slerp};
use cs_formats::character::{JointTransform, Skeleton, Timeline};
use glam::Mat4;

use super::{AnimationError, Controller, UpperClosing};

#[derive(Debug)]
pub(super) struct LayerRanges {
    lower: Option<RangeInclusive<usize>>,
    pub upper: Option<RangeInclusive<usize>>,
}

impl LayerRanges {
    pub fn resolve(layers: &Layers, skeleton: &Skeleton) -> Result<Self, AnimationError> {
        let resolve = |layer: &'static str, range: &JointRange| {
            let endpoint = |name, joint: &JointRef| {
                resolve_joint(joint, skeleton).map_err(|problem| {
                    AnimationError::LayerJoint(JointIssue {
                        key: format!("layers.{layer}.{name}"),
                        joint: joint.clone(),
                        problem,
                    })
                })
            };
            let first = endpoint("first", &range.first)?;
            let last = endpoint("last", &range.last)?;
            if first > last {
                return Err(AnimationError::ReversedLayer { layer, first, last });
            }
            Ok(first..=last)
        };
        let lower = layers.lower.as_ref().map(|r| resolve("lower", r)).transpose()?;
        let upper = layers.upper.as_ref().map(|r| resolve("upper", r)).transpose()?;
        if let (Some(lower), Some(upper)) = (&lower, &upper)
            && lower.start() <= upper.end()
            && upper.start() <= lower.end()
        {
            return Err(AnimationError::OverlappingLayers);
        }
        Ok(Self { lower, upper })
    }
}

/// The local pose and matrices, in skeleton joint order.
#[derive(Debug, PartialEq)]
pub struct Pose {
    local: Vec<JointTransform>,
    joints: Vec<Mat4>,
    skin: Vec<Mat4>,
}

impl Pose {
    /// The rest pose of `skeleton`: every joint at its rest transform (ENT-056), as an [`super::Animation`] holds it
    /// while its main controller has no clip ([`super::Controller::NO_CLIP`], an empty clip table).
    pub fn rest(skeleton: &Skeleton) -> Self {
        Self::new(skeleton)
    }

    pub(super) fn new(skeleton: &Skeleton) -> Self {
        let mut pose = Self {
            local: skeleton.rest_pose(),
            joints: vec![Mat4::IDENTITY; skeleton.len()],
            skin: vec![Mat4::IDENTITY; skeleton.len()],
        };
        for (index, joint) in skeleton.joints().iter().enumerate() {
            pose.build_matrices(index, joint, &joint.rest);
        }
        pose
    }

    /// Joint transforms relative to their parents.
    pub fn local(&self) -> &[JointTransform] {
        &self.local
    }

    /// Character-space joint matrices, for attachments.
    pub fn joint_matrices(&self) -> &[Mat4] {
        &self.joints
    }

    /// Character-space joint matrices times the stored inverse binds, for the renderer.
    pub fn skin_matrices(&self) -> &[Mat4] {
        &self.skin
    }

    pub(super) fn update(
        &mut self,
        skeleton: &Skeleton,
        timeline: &Timeline,
        layers: &LayerRanges,
        main: &Controller,
        upper: Option<(&Controller, UpperClosing)>,
        explicit_frame: Option<f32>,
    ) {
        for (index, joint) in skeleton.joints().iter().enumerate() {
            let (Some(node), Some(transform)) = (skeleton.joint_node(index), self.local.get_mut(index))
            else {
                continue;
            };
            let at = |frame| sample(timeline, node as usize, frame);
            let sampled = if let Some(frame) = explicit_frame {
                at(frame)
            } else if let Some((upper, closing)) = upper
                && joint.parent.is_some()
            {
                if layers.upper.as_ref().is_some_and(|r| r.contains(&index)) {
                    if upper.has_ended() {
                        // ANI-022 (Q-2293): the closing, from the end frame.
                        let source = at(upper.frame);
                        match (closing, upper.blend) {
                            (UpperClosing::Hold, _) => source,
                            (UpperClosing::Blend, Some(blend)) => {
                                mix(sample_controller(main, at), source, blend.weight())
                            }
                            (UpperClosing::Blend, None) => sample_controller(main, at),
                        }
                    } else {
                        sample_controller(upper, at)
                    }
                } else if layers.lower.as_ref().is_some_and(|r| r.contains(&index)) {
                    sample_controller(main, at)
                } else {
                    continue;
                }
            } else {
                sample_controller(main, at)
            };
            sampled.apply(transform);
            let transform = *transform;
            self.build_matrices(index, joint, &transform);
        }
    }

    fn build_matrices(&mut self, index: usize, joint: &skeleton::Joint, transform: &JointTransform) {
        let local = Mat4::from_cols_array(&skeleton::local_matrix(transform, joint.scale_in_parent_space));
        let character = joint
            .parent
            .and_then(|parent| self.joints.get(parent))
            .map_or(local, |parent| *parent * local);
        if let (Some(matrix), Some(skin)) = (self.joints.get_mut(index), self.skin.get_mut(index)) {
            *matrix = character;
            *skin = character * Mat4::from_cols_array(&joint.inverse_bind);
        }
    }
}

fn sample_controller(controller: &Controller, at: impl Fn(f32) -> JointSample) -> JointSample {
    let target = at(controller.frame);
    match controller.blend {
        Some(blend) => mix(target, at(blend.source_frame), blend.weight()),
        None => target,
    }
}

fn mix(target: JointSample, source: JointSample, weight: f32) -> JointSample {
    let linear = |(a, b): ([f32; 3], [f32; 3])| {
        let w = f64::from(weight);
        let mut value = a;
        for (output, (a, b)) in value.iter_mut().zip(a.into_iter().zip(b)) {
            *output = (w * f64::from(a) + (1.0 - w) * f64::from(b)) as f32;
        }
        value
    };
    JointSample {
        translation: target.translation.zip(source.translation).map(linear),
        scale: target.scale.zip(source.scale).map(linear),
        rotation: target
            .rotation
            .zip(source.rotation)
            .map(|(a, b)| slerp(a, b, 1.0 - weight)),
    }
}
