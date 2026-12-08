//! Animation timelines (`*.timeline.glb`, kind `animation`, spec/specs/15-characters.md §2, CHR-010 and
//! CHR-011): one glTF animation whose channels target the nodes of a skeleton of the same structure, the
//! `CS_timeline` frame rate and per-sampler `keys_per_second`, and the pure sampling functions the
//! animation runtime (specs/23) poses characters with.

use std::collections::HashMap;
use std::fmt;

use crate::gltf::json::{Object, Value};
use crate::gltf::{
    AccessorData, AccessorSpec, Animation, AnimationSampler, CS_TIMELINE, Channel as GltfChannel,
    ChannelTarget, ElementType, GlbBuilder, Gltf, GltfError, Interpolation, Limits, Node, Scene, TargetPath,
};

use super::skeleton::{JointTransform, MAX_JOINTS, Skeleton, normalize_rotation};

/// The `animation` timeline format version.
pub const FORMAT_VERSION: u32 = 1;
/// The asset kind (PKG-082: `*.timeline.glb`).
pub const KIND: &str = "animation";
/// The frame rate when `CS_timeline` gives none (CHR-010).
pub const DEFAULT_FRAME_RATE: f32 = 30.0;
/// Highest `frame_rate` and `keys_per_second`.
pub const MAX_RATE: f32 = 1000.0;
/// Most nodes in a timeline (the skeleton maximum).
pub const MAX_NODES: usize = MAX_JOINTS;
/// Most keys in one channel.
pub const MAX_KEYS: usize = 1 << 18;
/// Most keys over all channels of a timeline.
pub const MAX_TOTAL_KEYS: usize = 1 << 22;
/// Largest key time, in seconds.
pub const MAX_TIME: f32 = 1_000_000.0;
/// How far a key time may lie from `index / keys_per_second`: this many seconds, plus a millionth of the
/// expected time.
pub const KEY_TIME_TOLERANCE: f32 = 1e-4;

/// The animated component of a joint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ChannelPath {
    /// Translation (interpolated linearly).
    Translation,
    /// Rotation (spherical linear interpolation along the shortest arc).
    Rotation,
    /// Scale (interpolated linearly).
    Scale,
}

impl ChannelPath {
    fn slot(self) -> usize {
        match self {
            ChannelPath::Translation => 0,
            ChannelPath::Rotation => 1,
            ChannelPath::Scale => 2,
        }
    }

    fn target(self) -> TargetPath {
        match self {
            ChannelPath::Translation => TargetPath::Translation,
            ChannelPath::Rotation => TargetPath::Rotation,
            ChannelPath::Scale => TargetPath::Scale,
        }
    }
}

/// The key values of a channel; the variant names the animated component.
#[derive(Debug, Clone, PartialEq)]
pub enum ChannelKeys {
    /// Translations.
    Translation(Vec<[f32; 3]>),
    /// Rotation quaternions `x, y, z, w`, as stored (normalised when sampled, CHR-003).
    Rotation(Vec<[f32; 4]>),
    /// Scales.
    Scale(Vec<[f32; 3]>),
}

impl ChannelKeys {
    /// The animated component.
    #[must_use]
    pub fn path(&self) -> ChannelPath {
        match self {
            ChannelKeys::Translation(_) => ChannelPath::Translation,
            ChannelKeys::Rotation(_) => ChannelPath::Rotation,
            ChannelKeys::Scale(_) => ChannelPath::Scale,
        }
    }

    /// Number of keys.
    #[must_use]
    pub fn len(&self) -> usize {
        match self {
            ChannelKeys::Translation(v) | ChannelKeys::Scale(v) => v.len(),
            ChannelKeys::Rotation(v) => v.len(),
        }
    }

    /// Whether there are no keys.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn all_finite(&self) -> bool {
        match self {
            ChannelKeys::Translation(v) | ChannelKeys::Scale(v) => v.iter().flatten().all(|x| x.is_finite()),
            ChannelKeys::Rotation(v) => v.iter().flatten().all(|x| x.is_finite()),
        }
    }
}

/// One channel: the keys of one component of one node.
#[derive(Debug, Clone, PartialEq)]
pub struct Channel {
    /// The target node index (a joint's node in the skeleton, CHR-010).
    pub node: u32,
    /// Key times in seconds: finite, at least 0, strictly increasing.
    pub times: Vec<f32>,
    /// Key values, one per time.
    pub keys: ChannelKeys,
    /// `keys_per_second` (CHR-010): the keys are evenly spaced at this rate from time 0, and the key is
    /// found by arithmetic.
    pub keys_per_second: Option<f32>,
}

impl Channel {
    /// The animated component.
    #[must_use]
    pub fn path(&self) -> ChannelPath {
        self.keys.path()
    }
}

/// A node of the timeline's hierarchy (which mirrors the skeleton's, CHR-010).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TimelineNode {
    /// `name`.
    pub name: Option<String>,
    /// Child node indices, in order.
    pub children: Vec<u32>,
}

/// One sampled value of a channel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sample {
    /// A translation.
    Translation([f32; 3]),
    /// A unit rotation quaternion.
    Rotation([f32; 4]),
    /// A scale.
    Scale([f32; 3]),
}

/// The sampled components of one node; `None` where no channel gives a value (CHR-011).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct JointSample {
    /// Translation.
    pub translation: Option<[f32; 3]>,
    /// Rotation, unit length.
    pub rotation: Option<[f32; 4]>,
    /// Scale.
    pub scale: Option<[f32; 3]>,
}

impl JointSample {
    /// Overwrites the components of `t` that have a value; the others keep their previous value
    /// (CHR-011).
    pub fn apply(&self, t: &mut JointTransform) {
        if let Some(v) = self.translation {
            t.translation = v;
        }
        if let Some(v) = self.rotation {
            t.rotation = v;
        }
        if let Some(v) = self.scale {
            t.scale = v;
        }
    }
}

/// Why a timeline was refused, or could not be written.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum TimelineError {
    /// The shared glTF layer refused the file, or the writer failed.
    Gltf(GltfError),
    /// A timeline rule is broken.
    Invalid {
        /// Where, for example `channels[2]`.
        at: String,
        /// What is wrong.
        reason: String,
    },
}

impl TimelineError {
    fn invalid(at: impl Into<String>, reason: impl Into<String>) -> Self {
        TimelineError::Invalid {
            at: at.into(),
            reason: reason.into(),
        }
    }
}

impl fmt::Display for TimelineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TimelineError::Gltf(e) => write!(f, "{e}"),
            TimelineError::Invalid { at, reason } => write!(f, "timeline: {at}: {reason}"),
        }
    }
}

impl std::error::Error for TimelineError {}

impl From<GltfError> for TimelineError {
    fn from(e: GltfError) -> Self {
        TimelineError::Gltf(e)
    }
}

/// A summary of a valid timeline, from [`validate`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct TimelineInfo {
    /// [`FORMAT_VERSION`].
    pub format_version: u32,
    /// Nodes.
    pub nodes: usize,
    /// Channels.
    pub channels: usize,
    /// Keys over all channels.
    pub keys: usize,
    /// Frames per second.
    pub frame_rate: f32,
    /// Length in frames (the last key time × the frame rate).
    pub length_frames: f32,
}

/// A validated timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct Timeline {
    nodes: Vec<TimelineNode>,
    frame_rate: f32,
    channels: Vec<Channel>,
    /// Channel index per node and component (translation, rotation, scale).
    by_node: Vec<[Option<usize>; 3]>,
    length_frames: f32,
}

/// Validates an animation timeline for `cs-pack build` (PKG-091).
///
/// # Errors
/// The first problem found.
pub fn validate(bytes: &[u8]) -> Result<TimelineInfo, TimelineError> {
    Ok(Timeline::from_slice(bytes)?.info())
}

fn check_rate(at: &str, what: &str, v: f32) -> Result<(), TimelineError> {
    if v.is_finite() && v > 0.0 && v <= MAX_RATE {
        Ok(())
    } else {
        Err(TimelineError::invalid(
            at,
            format!("{what} must be a number above 0 and at most {MAX_RATE}"),
        ))
    }
}

fn check_tree(nodes: &[TimelineNode]) -> Result<(), TimelineError> {
    let n = nodes.len();
    if n == 0 || n > MAX_NODES {
        return Err(TimelineError::invalid(
            "nodes",
            format!("{n} nodes; 1 to {MAX_NODES} allowed"),
        ));
    }
    let mut has_parent = vec![false; n];
    for (i, node) in nodes.iter().enumerate() {
        for &c in &node.children {
            match has_parent.get_mut(c as usize) {
                None => {
                    return Err(TimelineError::invalid(
                        format!("nodes[{i}]"),
                        format!("child {c} does not exist"),
                    ));
                }
                Some(seen) if *seen || c as usize == i => {
                    return Err(TimelineError::invalid(
                        format!("nodes[{i}]"),
                        format!("node {c} has two parents or is its own child"),
                    ));
                }
                Some(seen) => *seen = true,
            }
        }
    }
    let mut stack: Vec<usize> = (0..n)
        .filter(|&i| !has_parent.get(i).copied().unwrap_or(true))
        .collect();
    let mut reached = 0usize;
    while let Some(i) = stack.pop() {
        reached += 1;
        if let Some(node) = nodes.get(i) {
            stack.extend(node.children.iter().map(|&c| c as usize));
        }
    }
    if reached != n {
        return Err(TimelineError::invalid("nodes", "the hierarchy has a cycle"));
    }
    Ok(())
}

impl Timeline {
    /// A timeline from its node hierarchy, frame rate and channels, checking every rule a file must
    /// follow: 1 to [`MAX_NODES`] nodes forming a forest, a frame rate above 0 and at most [`MAX_RATE`],
    /// at most one channel per node and component, each channel with 1 to [`MAX_KEYS`] keys (at most
    /// [`MAX_TOTAL_KEYS`] together) at finite, non-negative, strictly increasing times of at most
    /// [`MAX_TIME`] seconds, finite values, and, with `keys_per_second`, times at `index /
    /// keys_per_second` within [`KEY_TIME_TOLERANCE`].
    ///
    /// # Errors
    /// The first broken rule.
    pub fn new(
        nodes: Vec<TimelineNode>,
        frame_rate: f32,
        channels: Vec<Channel>,
    ) -> Result<Timeline, TimelineError> {
        check_tree(&nodes)?;
        check_rate("frame_rate", "frame_rate", frame_rate)?;
        if channels.is_empty() || channels.len() > 3 * nodes.len() {
            return Err(TimelineError::invalid(
                "channels",
                format!("{} channels; 1 to 3 per node allowed", channels.len()),
            ));
        }
        let mut by_node = vec![[None; 3]; nodes.len()];
        let mut total = 0usize;
        let mut last_time = 0.0f32;
        for (ci, c) in channels.iter().enumerate() {
            let at = format!("channels[{ci}]");
            let slot = by_node
                .get_mut(c.node as usize)
                .and_then(|s| s.get_mut(c.path().slot()))
                .ok_or_else(|| TimelineError::invalid(&at, format!("node {} does not exist", c.node)))?;
            if slot.is_some() {
                return Err(TimelineError::invalid(
                    &at,
                    format!("node {} already has a {:?} channel", c.node, c.path()),
                ));
            }
            *slot = Some(ci);
            let k = c.times.len();
            if k == 0 || k > MAX_KEYS {
                return Err(TimelineError::invalid(
                    &at,
                    format!("{k} keys; 1 to {MAX_KEYS} allowed"),
                ));
            }
            total += k;
            if total > MAX_TOTAL_KEYS {
                return Err(TimelineError::invalid(
                    &at,
                    format!("more than {MAX_TOTAL_KEYS} keys in the timeline"),
                ));
            }
            if c.keys.len() != k {
                return Err(TimelineError::invalid(
                    &at,
                    format!("{k} key times but {} key values", c.keys.len()),
                ));
            }
            if !c.keys.all_finite() {
                return Err(TimelineError::invalid(&at, "key values must be finite"));
            }
            let mut prev: Option<f32> = None;
            for (i, &t) in c.times.iter().enumerate() {
                if !t.is_finite() || !(0.0..=MAX_TIME).contains(&t) {
                    return Err(TimelineError::invalid(
                        &at,
                        format!("key time {i} must be from 0 to {MAX_TIME} seconds"),
                    ));
                }
                if prev.is_some_and(|p| t <= p) {
                    return Err(TimelineError::invalid(
                        &at,
                        format!("key time {i} does not increase"),
                    ));
                }
                prev = Some(t);
            }
            if let Some(kps) = c.keys_per_second {
                check_rate(&at, "keys_per_second", kps)?;
                for (i, &t) in c.times.iter().enumerate() {
                    let expected = i as f64 / f64::from(kps);
                    let tol = f64::from(KEY_TIME_TOLERANCE) + expected * 1e-6;
                    if (f64::from(t) - expected).abs() > tol {
                        return Err(TimelineError::invalid(
                            &at,
                            format!(
                                "key {i} is at {t} s, not at {expected} s as keys_per_second {kps} states (CHR-010)"
                            ),
                        ));
                    }
                }
            }
            last_time = last_time.max(prev.unwrap_or(0.0));
        }
        let length_frames = (f64::from(last_time) * f64::from(frame_rate)) as f32;
        Ok(Timeline {
            nodes,
            frame_rate,
            channels,
            by_node,
            length_frames,
        })
    }

    /// A timeline whose node hierarchy (and node names) is `skeleton`'s, so that it targets its joints'
    /// nodes (CHR-010).
    ///
    /// # Errors
    /// As [`Timeline::new`].
    pub fn for_skeleton(
        skeleton: &Skeleton,
        frame_rate: f32,
        channels: Vec<Channel>,
    ) -> Result<Timeline, TimelineError> {
        let children = skeleton.node_children();
        let mut nodes: Vec<TimelineNode> = children
            .into_iter()
            .map(|children| TimelineNode { name: None, children })
            .collect();
        for (j, joint) in skeleton.joints().iter().enumerate() {
            if let Some(node) = skeleton.joint_node(j).and_then(|n| nodes.get_mut(n as usize)) {
                node.name.clone_from(&joint.name);
            }
        }
        Timeline::new(nodes, frame_rate, channels)
    }

    /// Reads and validates a timeline glb with default limits.
    ///
    /// # Errors
    /// The first problem found.
    pub fn from_slice(bytes: &[u8]) -> Result<Timeline, TimelineError> {
        Timeline::from_slice_with(bytes, &Limits::default())
    }

    /// Reads and validates a timeline glb.
    ///
    /// # Errors
    /// The first problem found.
    pub fn from_slice_with(bytes: &[u8], limits: &Limits) -> Result<Timeline, TimelineError> {
        Timeline::from_gltf(&Gltf::from_slice_with(bytes, limits)?)
    }

    /// Checks the timeline rules on an already-read glb (CHR-010, CHR-011): exactly one animation, no
    /// meshes or skins, nodes without `matrix`, `LINEAR` samplers, the `CS_timeline` objects, and
    /// everything [`Timeline::new`] checks.
    ///
    /// # Errors
    /// The first problem found.
    pub fn from_gltf(gltf: &Gltf) -> Result<Timeline, TimelineError> {
        let doc = gltf.document();
        if doc.animations.len() != 1 {
            return Err(TimelineError::invalid(
                "animations",
                format!(
                    "a timeline has exactly one animation (CHR-010); found {}",
                    doc.animations.len()
                ),
            ));
        }
        if !doc.meshes.is_empty() || !doc.skins.is_empty() {
            return Err(TimelineError::invalid(
                "meshes",
                "a timeline has nodes and one animation only: no meshes or skins",
            ));
        }
        if doc.nodes.len() > MAX_NODES {
            return Err(TimelineError::invalid(
                "nodes",
                format!("{} nodes; at most {MAX_NODES} allowed", doc.nodes.len()),
            ));
        }
        let anim = doc
            .animations
            .first()
            .ok_or_else(|| TimelineError::invalid("animations", "missing"))?;
        let frame_rate =
            read_ext_rate(&anim.extensions, "animations[0]", "frame_rate")?.unwrap_or(DEFAULT_FRAME_RATE);
        if anim.channels.len() > 3 * doc.nodes.len() {
            return Err(TimelineError::invalid(
                "animations[0].channels",
                format!("{} channels; at most 3 per node allowed", anim.channels.len()),
            ));
        }
        // Bound the keys before reading any of them.
        let mut total = 0u64;
        for (ci, c) in anim.channels.iter().enumerate() {
            let at = format!("animations[0].channels[{ci}]");
            let s = anim
                .samplers
                .get(c.sampler as usize)
                .ok_or_else(|| TimelineError::invalid(&at, "no such sampler"))?;
            let count = doc
                .accessors
                .get(s.input as usize)
                .map_or(0, |a| u64::from(a.count));
            if count > MAX_KEYS as u64 {
                return Err(TimelineError::invalid(
                    &at,
                    format!("{count} keys; at most {MAX_KEYS} allowed"),
                ));
            }
            total += count;
            if total > MAX_TOTAL_KEYS as u64 {
                return Err(TimelineError::invalid(
                    &at,
                    format!("more than {MAX_TOTAL_KEYS} keys in the timeline"),
                ));
            }
        }
        let mut nodes = Vec::with_capacity(doc.nodes.len());
        for (i, n) in doc.nodes.iter().enumerate() {
            if n.matrix.is_some() {
                return Err(TimelineError::invalid(
                    format!("nodes[{i}]"),
                    "an animated node has no matrix (CHR-003)",
                ));
            }
            nodes.push(TimelineNode {
                name: n.name.clone(),
                children: n.children.clone(),
            });
        }
        let mut channels = Vec::with_capacity(anim.channels.len());
        for (ci, c) in anim.channels.iter().enumerate() {
            let at = format!("animations[0].channels[{ci}]");
            let s = anim
                .samplers
                .get(c.sampler as usize)
                .ok_or_else(|| TimelineError::invalid(&at, "no such sampler"))?;
            let sat = format!("animations[0].samplers[{}]", c.sampler);
            if s.interpolation != Interpolation::Linear {
                return Err(TimelineError::invalid(
                    &sat,
                    "interpolation must be LINEAR: the engine interpolates positions and scales linearly and \
                     rotations spherically (CHR-011)",
                ));
            }
            let keys_per_second = read_ext_rate(&s.extensions, &sat, "keys_per_second")?;
            let node = c
                .target
                .node
                .ok_or_else(|| TimelineError::invalid(&at, "target.node is required"))?;
            let times = gltf.read_f32(s.input as usize)?;
            let out = s.output as usize;
            let keys = match c.target.path {
                TargetPath::Translation => ChannelKeys::Translation(gltf.read_vec::<3>(out)?),
                TargetPath::Rotation => ChannelKeys::Rotation(gltf.read_vec::<4>(out)?),
                TargetPath::Scale => ChannelKeys::Scale(gltf.read_vec::<3>(out)?),
                TargetPath::Weights => {
                    return Err(TimelineError::invalid(&at, "morph weights cannot be animated"));
                }
            };
            channels.push(Channel {
                node,
                times,
                keys,
                keys_per_second,
            });
        }
        Timeline::new(nodes, frame_rate, channels)
    }

    /// The node hierarchy.
    #[must_use]
    pub fn nodes(&self) -> &[TimelineNode] {
        &self.nodes
    }

    /// Frames per second (CHR-010); clip tables count in these frames.
    #[must_use]
    pub fn frame_rate(&self) -> f32 {
        self.frame_rate
    }

    /// The channels, in file order.
    #[must_use]
    pub fn channels(&self) -> &[Channel] {
        &self.channels
    }

    /// The channel of `node`'s `path`, if any.
    #[must_use]
    pub fn channel(&self, node: usize, path: ChannelPath) -> Option<&Channel> {
        let ci = self.by_node.get(node)?.get(path.slot()).copied().flatten()?;
        self.channels.get(ci)
    }

    /// The length in frames: the last key time of any channel × the frame rate.
    #[must_use]
    pub fn length_frames(&self) -> f32 {
        self.length_frames
    }

    /// Checks that `skeleton` has the same structure (CHR-010): the same number of nodes, each with the
    /// same children in the same order.
    ///
    /// # Errors
    /// The first difference.
    pub fn check_skeleton(&self, skeleton: &Skeleton) -> Result<(), TimelineError> {
        let theirs = skeleton.node_children();
        if theirs.len() != self.nodes.len() {
            return Err(TimelineError::invalid(
                "nodes",
                format!(
                    "{} nodes but the skeleton has {}; a timeline targets a skeleton of the same structure \
                     (CHR-010)",
                    self.nodes.len(),
                    theirs.len()
                ),
            ));
        }
        for (i, (mine, theirs)) in self.nodes.iter().zip(&theirs).enumerate() {
            if &mine.children != theirs {
                return Err(TimelineError::invalid(
                    format!("nodes[{i}]"),
                    format!(
                        "children {:?} differ from the skeleton's {theirs:?} (CHR-010)",
                        mine.children
                    ),
                ));
            }
        }
        Ok(())
    }

    /// A summary.
    #[must_use]
    pub fn info(&self) -> TimelineInfo {
        TimelineInfo {
            format_version: FORMAT_VERSION,
            nodes: self.nodes.len(),
            channels: self.channels.len(),
            keys: self.channels.iter().map(|c| c.times.len()).sum(),
            frame_rate: self.frame_rate,
            length_frames: self.length_frames,
        }
    }

    /// Writes the timeline as a glb: the nodes (names and children only) with a scene of the parentless
    /// nodes in index order, one animation with `CS_timeline.frame_rate`, one `LINEAR` sampler per channel
    /// in channel order with `CS_timeline.keys_per_second` when set; identical key-time arrays share one
    /// input accessor. The same timeline always gives the same bytes, and reading them gives an equal
    /// timeline.
    ///
    /// # Errors
    /// The writer's checks fail (not expected for a valid timeline).
    pub fn to_glb(&self) -> Result<Vec<u8>, TimelineError> {
        let mut b = GlbBuilder::new();
        let mut inputs: HashMap<Vec<u32>, u32> = HashMap::new();
        let mut samplers = Vec::with_capacity(self.channels.len());
        let mut channels = Vec::with_capacity(self.channels.len());
        for (i, c) in (0u32..).zip(&self.channels) {
            let bits: Vec<u32> = c.times.iter().map(|t| t.to_bits()).collect();
            let input = match inputs.get(&bits) {
                Some(&a) => a,
                None => {
                    let a = b.add_accessor(
                        AccessorSpec::new(AccessorData::F32(c.times.clone()), ElementType::Scalar).bounds(),
                    )?;
                    inputs.insert(bits, a);
                    a
                }
            };
            let output = match &c.keys {
                ChannelKeys::Translation(v) | ChannelKeys::Scale(v) => b.add_accessor(AccessorSpec::new(
                    AccessorData::F32(v.iter().flatten().copied().collect()),
                    ElementType::Vec3,
                ))?,
                ChannelKeys::Rotation(v) => b.add_accessor(AccessorSpec::new(
                    AccessorData::F32(v.iter().flatten().copied().collect()),
                    ElementType::Vec4,
                ))?,
            };
            let mut sampler = AnimationSampler {
                input,
                output,
                ..AnimationSampler::default()
            };
            if let Some(kps) = c.keys_per_second {
                sampler
                    .extensions
                    .insert(CS_TIMELINE.into(), rate_object("keys_per_second", kps));
            }
            samplers.push(sampler);
            channels.push(GltfChannel {
                sampler: i,
                target: ChannelTarget {
                    node: Some(c.node),
                    path: c.path().target(),
                    ..ChannelTarget::default()
                },
                ..GltfChannel::default()
            });
        }
        let mut has_parent = vec![false; self.nodes.len()];
        for c in self.nodes.iter().flat_map(|n| &n.children) {
            if let Some(p) = has_parent.get_mut(*c as usize) {
                *p = true;
            }
        }
        let doc = b.document_mut();
        doc.nodes = self
            .nodes
            .iter()
            .map(|n| Node {
                name: n.name.clone(),
                children: n.children.clone(),
                ..Node::default()
            })
            .collect();
        doc.scenes = vec![Scene {
            nodes: (0u32..)
                .zip(&has_parent)
                .filter(|(_, p)| !**p)
                .map(|(i, _)| i)
                .collect(),
            ..Scene::default()
        }];
        doc.scene = Some(0);
        let mut anim = Animation {
            channels,
            samplers,
            ..Animation::default()
        };
        anim.extensions
            .insert(CS_TIMELINE.into(), rate_object("frame_rate", self.frame_rate));
        doc.animations = vec![anim];
        Ok(b.finish()?)
    }
}

fn rate_object(key: &str, v: f32) -> Value {
    let mut o = Object::new();
    o.insert(key.into(), Value::float(f64::from(v)));
    Value::Object(o)
}

/// Reads `extensions.CS_timeline.<key>`: an object with only that key (plus `extensions`, `extras`).
fn read_ext_rate(ext: &Object, at: &str, key: &str) -> Result<Option<f32>, TimelineError> {
    let Some(v) = ext.get(CS_TIMELINE) else {
        return Ok(None);
    };
    let at = format!("{at}.extensions.{CS_TIMELINE}");
    let o = v
        .as_object()
        .ok_or_else(|| TimelineError::invalid(&at, "must be an object"))?;
    if let Some(k) = o
        .keys()
        .find(|k| !matches!(k.as_str(), "extensions" | "extras") && *k != key)
    {
        return Err(TimelineError::invalid(&at, format!("unknown field `{k}`")));
    }
    let Some(v) = o.get(key) else {
        return Ok(None);
    };
    let r = v
        .as_f64()
        .ok_or_else(|| TimelineError::invalid(&at, format!("{key} must be a number")))?;
    let r32 = r as f32;
    check_rate(&at, key, r32)?;
    Ok(Some(r32))
}

/// Relative distance from a whole key position within which an evenly spaced key is hit exactly (the
/// rounding of an `f32` frame).
const KEY_SNAP: f64 = 1e-6;

/// Where `frame` falls among a channel's keys: `None` before the first key, otherwise the key index and
/// the fraction towards the next key (0 at and after the last key).
fn locate(c: &Channel, frame_rate: f32, frame: f32) -> Option<(usize, f64)> {
    let n = c.times.len();
    let last = n.checked_sub(1)?;
    if frame.is_nan() {
        return None;
    }
    if let Some(kps) = c.keys_per_second {
        // Evenly spaced from time 0: the key position is arithmetic (CHR-010).
        let mut pos = f64::from(frame) * f64::from(kps) / f64::from(frame_rate);
        // A frame within `f32` rounding of a key time samples that key exactly.
        let nearest = pos.round();
        if (pos - nearest).abs() <= KEY_SNAP * nearest.abs().max(1.0) {
            pos = nearest;
        }
        if pos < 0.0 {
            return None;
        }
        // The stored last key may land slightly before its arithmetic position.
        if pos >= last as f64 || frame >= *c.times.last()? * frame_rate {
            return Some((last, 0.0));
        }
        let i = pos.floor();
        return Some((i as usize, pos - i));
    }
    // The key is found in the precision of the stored key times, so that a frame whose time is a key
    // time (as `f32`) samples exactly that key; the fraction is computed in `f64`.
    let t = frame / frame_rate;
    if t < *c.times.first()? {
        return None;
    }
    if t >= *c.times.last()? {
        return Some((last, 0.0));
    }
    let next = c.times.partition_point(|&k| k <= t);
    let i = next.checked_sub(1)?;
    let (t0, t1) = (f64::from(*c.times.get(i)?), f64::from(*c.times.get(next)?));
    let t = f64::from(frame) / f64::from(frame_rate);
    Some((i, ((t - t0) / (t1 - t0)).clamp(0.0, 1.0)))
}

fn lerp3(a: [f32; 3], b: [f32; 3], u: f64) -> [f32; 3] {
    if u == 0.0 {
        return a;
    }
    let mut out = a;
    for (o, (x, y)) in out.iter_mut().zip(a.iter().zip(b)) {
        let (x, y) = (f64::from(*x), f64::from(y));
        *o = (x + (y - x) * u) as f32;
    }
    out
}

/// Spherical linear interpolation from `a` to `b` by `u` along the shortest arc, after normalising both
/// (CHR-003, CHR-011). The result has unit length.
#[must_use]
pub fn slerp(a: [f32; 4], b: [f32; 4], u: f32) -> [f32; 4] {
    slerp64(a, b, f64::from(u))
}

fn slerp64(a: [f32; 4], b: [f32; 4], u: f64) -> [f32; 4] {
    let a = normalize_rotation(a).map(f64::from);
    let mut b = normalize_rotation(b).map(f64::from);
    if u == 0.0 {
        return a.map(|v| v as f32);
    }
    let mut dot: f64 = a.iter().zip(&b).map(|(x, y)| x * y).sum();
    if dot < 0.0 {
        dot = -dot;
        b = b.map(|v| -v);
    }
    let (wa, wb) = if dot > 0.9995 {
        // Nearly parallel: the arc is a straight line to within rounding.
        (1.0 - u, u)
    } else {
        let theta = dot.min(1.0).acos();
        let s = theta.sin();
        (((1.0 - u) * theta).sin() / s, (u * theta).sin() / s)
    };
    let mut q = [0.0f64; 4];
    for (o, (x, y)) in q.iter_mut().zip(a.iter().zip(&b)) {
        *o = wa * x + wb * y;
    }
    normalize_rotation(q.map(|v| v as f32))
}

/// Samples one channel at `frame` (time on the timeline in frames: seconds × the frame rate) (CHR-011):
/// positions and scales interpolate linearly, rotations spherically along the shortest arc; `None`
/// before the first key; the last key's value after the last key.
#[must_use]
pub fn sample_channel(channel: &Channel, frame_rate: f32, frame: f32) -> Option<Sample> {
    let (i, u) = locate(channel, frame_rate, frame)?;
    Some(match &channel.keys {
        ChannelKeys::Translation(v) => {
            let a = *v.get(i)?;
            Sample::Translation(lerp3(a, v.get(i + 1).copied().unwrap_or(a), u))
        }
        ChannelKeys::Scale(v) => {
            let a = *v.get(i)?;
            Sample::Scale(lerp3(a, v.get(i + 1).copied().unwrap_or(a), u))
        }
        ChannelKeys::Rotation(v) => {
            let a = *v.get(i)?;
            Sample::Rotation(slerp64(a, v.get(i + 1).copied().unwrap_or(a), u))
        }
    })
}

/// Samples every component of node `node` at `frame` (time on the timeline in frames) (CHR-011). A
/// component without a channel, or before its channel's first key, is `None`.
#[must_use]
pub fn sample(timeline: &Timeline, node: usize, frame: f32) -> JointSample {
    let get = |path| {
        timeline
            .channel(node, path)
            .and_then(|c| sample_channel(c, timeline.frame_rate, frame))
    };
    JointSample {
        translation: match get(ChannelPath::Translation) {
            Some(Sample::Translation(v)) => Some(v),
            _ => None,
        },
        rotation: match get(ChannelPath::Rotation) {
            Some(Sample::Rotation(v)) => Some(v),
            _ => None,
        },
        scale: match get(ChannelPath::Scale) {
            Some(Sample::Scale(v)) => Some(v),
            _ => None,
        },
    }
}

/// Samples every joint of `skeleton` at `frame` into `pose` (one entry per joint, joint order),
/// overwriting only the components that have a value: the others keep their previous value (CHR-011,
/// ANI-010). Joint `j` reads the channels of node [`Skeleton::joint_node`]`(j)`.
pub fn sample_pose_into(timeline: &Timeline, skeleton: &Skeleton, frame: f32, pose: &mut [JointTransform]) {
    for (j, t) in pose.iter_mut().enumerate() {
        if let Some(node) = skeleton.joint_node(j) {
            sample(timeline, node as usize, frame).apply(t);
        }
    }
}

/// The pose of every joint of `skeleton` at `frame` (time on the timeline in frames), starting from the
/// rest pose: a joint whose channels give no value keeps its rest value (CHR-011).
#[must_use]
pub fn sample_pose(timeline: &Timeline, skeleton: &Skeleton, frame: f32) -> Vec<JointTransform> {
    let mut pose = skeleton.rest_pose();
    sample_pose_into(timeline, skeleton, frame, &mut pose);
    pose
}
