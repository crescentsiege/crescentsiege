//! Resolver-backed character assets and one editable runtime instance.

use std::{collections::HashMap, sync::Arc, time::Duration};

use cs_formats::character::descriptor::{self, Layers, PlugEntry};
use cs_formats::character::part::PartData;
use cs_formats::character::plug::Plug;
use cs_formats::character::skeleton::{JointTransform, mat4_inverse};
use cs_formats::character::{Clip, ClipTable, Skeleton, Timeline, clips, timeline};
use cs_formats::mesh::{Bounds, MeshAsset, PrimitiveData, SecondStage, Texture2Uv, TextureSource};
use cs_pack_core::{AssetId, AssetKind, Resolver};
use cs_profile::engine::items::{Emissive, EmissiveTiming};
use cs_profile::{
    ProfileValue,
    engine::{animation::BINDINGS, entities::ShadowMaskFill},
};
use cs_render::character::shadow::{ShadowCaster, ShadowDraw, ShadowProjection};
use cs_render::character::{
    CharacterBatch, CharacterDraw, CharacterDrawer, CharacterState, CharacterTexture, CloakDraw,
    CloakDressing, GpuCharacterPart, ItemEmissive, PartDraw, PlugDraw, PlugMesh,
};
use cs_render::material::{MaterialTexture, MaterialViews};
use cs_render::passes::{ClassicFrame, DrawKind};
use cs_world::animation::{
    Animation, CharacterKind, Playback, Pose, SpeedLimits, StartOptions, layers_for_skeleton,
};
use cs_world::character_runtime::cloak::{CloakFrame, CloakSimulation, Movement};
use cs_world::character_runtime::lod::{self, LodInput, LodPass, LodSelection};
use cs_world::character_runtime::plug::{self, TrailSettings};
use cs_world::character_runtime::skeletal::{self, ClipMap};
use cs_world::effects::random::{Pcg32, streams};
use cs_world::effects::{
    EffectSettings, Primitive,
    attach::EffectPlugInstance,
    glow::{GlowInstance, GlowMesh, WeaponVisuals},
    part::EffectFrame,
    request::HighestJoint,
};
use cs_world::items::emissive::PulseClock;
use cs_world::items::outfit::{Outfit, OutfitEffectPlug, OutfitPlug};
use cs_world::looks::LookDimensions;
use glam::{Mat4, Vec3};
use self_cell::self_cell;

use crate::assets::{Assets, LOAD_TIMEOUT, Result, RuntimeProfile, Textures, read_kind};
use crate::capture::model::{ClipRef, Play};
use crate::scene::benchmark::{BenchCharacter, CpuStage};
use crate::scene::camera::Aabb;
mod controls;
mod glow;
mod reads;
#[cfg(test)]
#[cfg(feature = "gpu")]
mod tests;

use crate::scene::debug_draw::{Lines, SOLID};
use crate::scene::draw::{Object, Placement, Preview, SceneShadows, View};
use crate::scene::entities::loader::{self, Piece, load_live_piece};
use crate::scene::geometry::{
    FullPlugMesh, MeshFrame, merge_bounds, mesh_node_matrix, model_normal, transformed_bounds,
};
use controls::{LodOverride, PlaybackControls, Slots, in_frustum, visible};
pub use controls::{LodRule, LoopMode};
pub use glow::{GlowFailure, glow_bundles, glow_warned, read_glow_mesh, warn_glow_unloadable};
pub(in crate::scene) use reads::PieceReads;
pub use reads::{OutfitReader, OutfitReads};

#[derive(Debug, Clone, Copy)]
pub enum PoseRequest {
    /// Every joint at its bind matrix, a skeleton's bind scale included (CHR-002).
    Bind,
    /// The rest pose (ENT-056): every joint at its rest transform, as a character with no clip (an empty clip
    /// table, `Controller::NO_CLIP`) is posed.
    Rest,
    Frame {
        clip: usize,
        frame: f32,
    },
    CapturePlayback,
}

#[derive(Debug)]
pub enum CharacterAction {
    PlayPause,
    Speed(f32),
    Clip(usize),
    Upper(usize),
    StopUpper,
    Scrub(f32),
    Loop(LoopMode),
    Part { slot: String, id: Option<AssetId> },
    Plug { slot: String, enabled: bool },
    Lod(Option<usize>),
}

/// Resolver-backed animation data for an authored character descriptor.
#[derive(Debug)]
pub struct AnimationSource {
    skeleton: Skeleton,
    timeline: Timeline,
    clips: Arc<ClipTable>,
    layers: Layers,
    speed: SpeedLimits,
    normal_speed: f32,
    death_clips: Vec<bool>,
    movement_clips: Vec<bool>,
}

impl AnimationSource {
    pub fn load(
        resolver: &Resolver,
        profile: &RuntimeProfile,
        descriptor: &descriptor::Character,
    ) -> Result<Self> {
        Self::load_for_kind(resolver, profile, descriptor, CharacterKind::Player)
    }

    pub(super) fn load_for_kind(
        resolver: &Resolver,
        profile: &RuntimeProfile,
        descriptor: &descriptor::Character,
        kind: CharacterKind,
    ) -> Result<Self> {
        let read = |id: &str, kind| read_kind(resolver, &id.parse()?, kind);
        let clips = clips::parse(&read(&descriptor.clips, AssetKind::Animation)?)?;
        let actions = profile.profile.list(BINDINGS).unwrap_or_default();
        let death_clips = matching_clips(&clips, actions, &["death", "die"]);
        let movement_clips = matching_clips(&clips, actions, &["walk", "run"]);
        let skeleton = Skeleton::from_slice(&read(&descriptor.skeleton, AssetKind::Skeleton)?)?;
        // The viewer descriptor has no player/NPC bit. Explicit ranges take priority (ANI-042).
        let layers = layers_for_skeleton(&profile.profile, kind, &descriptor.layers, skeleton.len())?;
        Ok(Self {
            skeleton,
            timeline: Timeline::from_slice(&read(&descriptor.timeline, AssetKind::Animation)?)?,
            clips: Arc::new(clips),
            death_clips,
            movement_clips,
            layers,
            speed: profile.speed,
            normal_speed: 1.0_f32.clamp(
                profile.profile.float("anim.speed_min").unwrap_or(0.01) as f32,
                profile.profile.float("anim.speed_max").unwrap_or(10.0) as f32,
            ),
        })
    }

    /// A skeletal plug's character (CHR-035): its skeleton, timeline and clips, with its own layer ranges only (it
    /// never plays an upper-body clip) and no death or movement clips.
    fn load_plug_character(
        resolver: &Resolver,
        speed: SpeedLimits,
        descriptor: &descriptor::Character,
    ) -> Result<Self> {
        let read = |id: &str, kind| read_kind(resolver, &id.parse()?, kind);
        let clips = clips::parse(&read(&descriptor.clips, AssetKind::Animation)?)?;
        Ok(Self {
            skeleton: Skeleton::from_slice(&read(&descriptor.skeleton, AssetKind::Skeleton)?)?,
            timeline: Timeline::from_slice(&read(&descriptor.timeline, AssetKind::Animation)?)?,
            death_clips: vec![false; clips.clips().len()],
            movement_clips: vec![false; clips.clips().len()],
            clips: Arc::new(clips),
            layers: descriptor.layers.clone(),
            speed,
            normal_speed: 1.0,
        })
    }

    pub fn skeleton(&self) -> &Skeleton {
        &self.skeleton
    }

    pub fn capture_playback(
        &self,
        clip: Option<&ClipRef>,
        frame: Option<f32>,
        play: Play,
    ) -> Result<Option<Animation<'_>>> {
        let (index, frame) = capture_pose(&self.clips, clip, frame, 0.0)?;
        let mut runtime = self.runtime()?;
        if start_capture_playback(&mut runtime, &self.clips, index, frame, play, self.normal_speed)? {
            Ok(Some(runtime))
        } else {
            Ok(None)
        }
    }

    pub fn benchmark_playback(&self) -> Result<BenchmarkPlayback<'_>> {
        Ok(BenchmarkPlayback {
            source: self,
            animation: self.runtime()?,
            controls: PlaybackControls::new(self.normal_speed),
        })
    }

    fn runtime(&self) -> std::result::Result<Animation<'_>, cs_world::animation::AnimationError> {
        Animation::new(
            &self.skeleton,
            &self.timeline,
            &self.clips,
            0,
            &self.layers,
            self.speed,
        )
    }
}

// The model viewer has clip selection in place of entity life and movement states.
fn matching_clips(clips: &ClipTable, bindings: &[ProfileValue], actions: &[&str]) -> Vec<bool> {
    let mut matches: Vec<_> = clips
        .clips()
        .iter()
        .map(|clip| actions.iter().any(|name| clip.name.eq_ignore_ascii_case(name)))
        .collect();
    for binding in bindings {
        let ProfileValue::Str(binding) = binding else {
            continue;
        };
        let mut fields = binding.splitn(5, ' ');
        let (Some(action), Some(clip)) = (fields.nth(1), fields.nth(2)) else {
            continue;
        };
        if actions.contains(&action) {
            let index = clip
                .strip_prefix("name:")
                .and_then(|name| clips.index_of(name))
                .or_else(|| clip.strip_prefix("index:").and_then(|index| index.parse().ok()));
            if let Some(found) = index.and_then(|index| matches.get_mut(index)) {
                *found = true;
            }
        }
    }
    matches
}

self_cell! {
    struct Animator {
        owner: Arc<AnimationSource>,
        #[covariant]
        dependent: Animation,
    }
    impl {Debug}
}

/// Steps a shared animation palette for identical-crowd benchmarks.
#[derive(Debug)]
pub struct BenchmarkPlayback<'a> {
    source: &'a AnimationSource,
    animation: Animation<'a>,
    controls: PlaybackControls,
}

/// Pose and trail inputs shared across a benchmark crowd for one frame.
#[derive(Clone, Copy, Debug)]
pub struct BenchmarkPose<'a> {
    pose: &'a Pose,
    trail_clip: Option<(&'a Clip, f32)>,
    main_clip: usize,
}

impl BenchmarkPlayback<'_> {
    pub fn advance(&mut self, elapsed: Duration) -> Result<BenchmarkPose<'_>> {
        let clips = &self.source.clips;
        self.controls
            .advance(&mut self.animation, clips, elapsed.as_secs_f32())?;
        let controller = self.animation.upper().unwrap_or(self.animation.main());
        let trail_clip = clips
            .get(controller.clip)
            .map(|clip| (clip, self.controls.frame(&self.animation)));
        let main_clip = self.animation.main().clip;
        Ok(BenchmarkPose {
            pose: self.animation.pose(),
            trail_clip,
            main_clip,
        })
    }
}

#[derive(Debug)]
struct Part {
    id: AssetId,
    asset: Arc<PartAsset>,
    /// The hold on the part's `part` entry, with a host's asset manager (Q-1657): kept, never read.
    _entry: Option<crate::assets::manager::Handle<()>>,
    textures: Vec<Textures>,
    views: Vec<MaterialViews>,
    /// The wear overlay (ITM-077), drawn as the second texture stage (CHR-022).
    overlay: Option<PartOverlay>,
    /// The worn item's `items.emissive` row (ITM-087).
    emissive: Option<Emissive>,
}

#[derive(Debug)]
struct PartOverlay {
    id: String,
    textures: Textures,
    /// The view to draw this frame; none while the texture loads or after it failed.
    view: Option<MaterialTexture>,
}

#[derive(Debug)]
pub(super) struct PartAsset {
    source: Arc<PartData>,
    gpu: GpuCharacterPart,
}

impl PartAsset {
    /// Uploads a parsed part's primitives (CHR-020).
    fn prepare(assets: &Assets, source: Arc<PartData>) -> Result<Self> {
        let gpu = GpuCharacterPart::with_colour_pipeline(
            &assets.gpu,
            &source,
            assets.profile.render.color_pipeline,
        )?;
        Ok(Self { source, gpu })
    }

    /// What its `part` entry is charged, to the `mesh` budget (ENG-060, Q-1657): the GPU memory its primitives'
    /// buffers were allocated with, and the CPU data it keeps once ready: its value, its part data (kept whole for
    /// picking and debug drawing) and the uploaded part's materials.
    fn charge(&self) -> u64 {
        [
            self.gpu.gpu_bytes(),
            size_of::<Self>() as u64,
            part_data_bytes(&self.source),
            cs_render::mesh::materials_bytes(self.gpu.materials()),
        ]
        .into_iter()
        .fold(0, u64::saturating_add)
    }

    /// The part `id` as `reads` read it, an entry of the host's asset manager when it has one (Q-1657), checked
    /// against `skeleton`. A part still alive is shared, not prepared again.
    fn load(
        assets: &mut Assets,
        reads: &PieceReads,
        id: &AssetId,
        skeleton: &Skeleton,
    ) -> Result<(Arc<Self>, Option<crate::assets::manager::Handle<()>>)> {
        let (asset, entry) = assets.part(id, reads.part(id)?, Self::prepare, Self::charge)?;
        let issues = asset.source.check_skeleton(skeleton);
        if !issues.is_empty() {
            return Err(format!("{id} does not match the character skeleton: {issues:?}").into());
        }
        Ok((asset, entry))
    }
}

/// What a part's data holds beyond its own size (ENG-060, Q-1657): its joints' names and records, its materials,
/// and every LOD's primitives' attribute, influence and index arrays.
fn part_data_bytes(part: &PartData) -> u64 {
    fn list<T>(values: &[T]) -> u64 {
        (values.len() as u64).saturating_mul(size_of::<T>() as u64)
    }
    fn optional<T>(values: Option<&Vec<T>>) -> u64 {
        values.map_or(0, |values| list(values))
    }
    let joints = list(&part.joints)
        + part
            .joints
            .iter()
            .map(|joint| joint.name.as_ref().map_or(0, |name| name.len() as u64))
            .sum::<u64>();
    let primitives = part.lods.iter().flatten().map(|primitives| {
        list(primitives)
            + primitives
                .iter()
                .map(|primitive| {
                    let indices = match &primitive.indices {
                        cs_formats::mesh::Indices::None => 0,
                        cs_formats::mesh::Indices::U16(indices) => list(indices),
                        cs_formats::mesh::Indices::U32(indices) => list(indices),
                    };
                    list(&primitive.positions)
                        + optional(primitive.normals.as_ref())
                        + optional(primitive.normal_scales.as_ref())
                        + optional(primitive.uv0.as_ref())
                        + optional(primitive.uv1.as_ref())
                        + optional(primitive.colors.as_ref())
                        + list(&primitive.joints)
                        + primitive.joints.iter().map(|set| list(set)).sum::<u64>()
                        + list(&primitive.weights)
                        + primitive.weights.iter().map(|set| list(set)).sum::<u64>()
                        + indices
                })
                .sum::<u64>()
    });
    [joints, cs_render::mesh::materials_bytes(&part.materials)]
        .into_iter()
        .chain(primitives)
        .fold(0, u64::saturating_add)
}

impl Part {
    fn load(assets: &mut Assets, reads: &PieceReads, id: AssetId, skeleton: &Skeleton) -> Result<Self> {
        let (asset, entry) = PartAsset::load(assets, reads, &id, skeleton)?;
        Self::with_asset(assets, id, asset, entry)
    }

    /// A part of a scene's shared cache (ENT-026), whose `part` entry is requested again for this holder (Q-1657).
    fn shared(assets: &mut Assets, id: AssetId, asset: Arc<PartAsset>) -> Result<Self> {
        let entry = assets.hold_part(&id, &asset, PartAsset::charge);
        Self::with_asset(assets, id, asset, entry)
    }

    fn with_asset(
        assets: &mut Assets,
        id: AssetId,
        asset: Arc<PartAsset>,
        entry: Option<crate::assets::manager::Handle<()>>,
    ) -> Result<Self> {
        let textures = asset
            .gpu
            .materials()
            .iter()
            .map(|m| Textures::load(m, assets))
            .collect::<Result<_>>()?;
        Ok(Self {
            id,
            asset,
            _entry: entry,
            textures,
            views: Vec::new(),
            overlay: None,
            emissive: None,
        })
    }

    /// Starts loading the wear overlay texture (ITM-077) with the part's first material's sampling.
    fn load_overlay(&mut self, assets: &mut Assets, id: &str) -> Result<()> {
        let mut material = self
            .asset
            .gpu
            .materials()
            .first()
            .ok_or("part has no material for its overlay")?
            .clone();
        material.texture = TextureSource::Single(id.to_owned());
        material.texture2 = None;
        self.overlay = Some(PartOverlay {
            id: id.to_owned(),
            textures: Textures::load(&material, assets)?,
            view: None,
        });
        Ok(())
    }

    fn check(&self) -> Result<()> {
        self.textures.iter().try_for_each(Textures::check)
    }

    fn advance(&mut self, view: &View) {
        self.views = self
            .textures
            .iter_mut()
            .map(|t| t.views(view.elapsed, view.fixed))
            .collect();
        if let Some(overlay) = &mut self.overlay {
            overlay.view = if overlay.textures.check().is_ok() {
                overlay.textures.views(view.elapsed, view.fixed).first
            } else {
                None
            };
        }
    }

    fn overlay(&self) -> Option<CharacterTexture<'_>> {
        let overlay = self.overlay.as_ref()?;
        Some(CharacterTexture {
            asset: &overlay.id,
            view: overlay.view.as_ref()?,
        })
    }

    fn debug(
        &self,
        lod: usize,
        palette: &[Mat4],
        model: Mat4,
        view: &View,
        lines: &mut Lines,
        collision: bool,
    ) -> Result<Option<Aabb>> {
        if !(view.debug.wireframe || view.debug.normals || view.debug.bounds || collision) {
            return Ok(None);
        }
        let mut bounds = None;
        for primitive in lod::part_primitives(&self.asset.source, lod) {
            let mut positions = Vec::with_capacity(primitive.positions.len());
            let mut normals = Vec::new();
            for (i, &position) in primitive.positions.iter().enumerate() {
                let position = Vec3::from(position);
                let normal = primitive
                    .normals
                    .as_ref()
                    .and_then(|normals| normals.get(i))
                    .copied()
                    .map(Vec3::from);
                let mut skinned_position = Vec3::ZERO;
                let mut skinned_normal = Vec3::ZERO;
                let mut influenced = false;
                for (joint, weight) in primitive.influences(i) {
                    if let Some(matrix) = palette.get(usize::from(joint)) {
                        influenced = true;
                        skinned_position += matrix.transform_point3(position) * weight;
                        if let Some(normal) = normal {
                            skinned_normal += matrix.transform_vector3(normal) * weight;
                        }
                    }
                }
                positions.push(if influenced { skinned_position } else { position }.to_array());
                if let Some(normal) = normal {
                    normals.push(
                        if influenced && !self.asset.source.static_normals {
                            skinned_normal
                        } else {
                            normal
                        }
                        .to_array(),
                    );
                }
            }
            if view.debug.wireframe || collision {
                lines.wire(
                    &positions,
                    &primitive.indices,
                    None,
                    model,
                    collision.then_some(SOLID),
                );
            }
            if view.debug.normals {
                lines.normals(&positions, &normals, model, positions.len(), view.normal_length);
            }
            if view.debug.bounds
                && let Some(next) = Bounds::of(&positions)
            {
                merge_bounds(&mut bounds, transformed_bounds(next, model)?);
            }
        }
        Ok(bounds)
    }
}

#[derive(Debug)]
struct CloakSource {
    plug: Plug,
    grid: PrimitiveData,
}

self_cell! {
    struct Cloak {
        owner: CloakSource,
        #[covariant]
        dependent: CloakSimulation,
    }
    impl {Debug}
}

impl CloakSource {
    fn simulation(&self) -> Result<CloakSimulation<'_>> {
        let descriptor = self.plug.cloak.as_ref().ok_or("missing cloak descriptor")?;
        Ok(CloakSimulation::new(
            descriptor,
            &self.grid.positions,
            self.grid.normals.as_deref(),
        )?)
    }
}

#[derive(Debug)]
enum Attachment {
    Mesh(Box<MeshAttachment>),
    Cloak(Cloak),
    /// A skeletal plug (CHR-035).
    Skeletal(Box<SkeletalAttachment>),
}

impl Attachment {
    /// The plug descriptor of a mesh or skeletal plug, whose transform, trail and effect mesh it draws with.
    fn descriptor(&self) -> Option<&Plug> {
        match self {
            Self::Mesh(mesh) => Some(&mesh.descriptor),
            Self::Skeletal(skeletal) => Some(&skeletal.descriptor),
            Self::Cloak(_) => None,
        }
    }

    fn descriptor_mut(&mut self) -> Option<&mut Plug> {
        match self {
            Self::Mesh(mesh) => Some(&mut mesh.descriptor),
            Self::Skeletal(skeletal) => Some(&mut skeletal.descriptor),
            Self::Cloak(_) => None,
        }
    }
}

/// A skeletal plug (CHR-035): a whole animated character carried on the joint, on its own clock, drawing its parts
/// only (no collision part, plug or effect plug of its own).
#[derive(Debug)]
struct SkeletalAttachment {
    descriptor: Plug,
    /// The plug character.
    character: AssetId,
    /// Its skeleton, timeline and clips, and its own playback.
    animation: Animator,
    map: ClipMap,
    /// Its parts, in slot name order.
    parts: Vec<Part>,
    /// Its descriptor's scale.
    scale: [f32; 3],
}

impl SkeletalAttachment {
    fn load(assets: &mut Assets, reads: &PieceReads, id: &str, descriptor: Plug) -> Result<Self> {
        let character: AssetId = descriptor
            .character
            .as_deref()
            .ok_or("plug has no character")?
            .parse()?;
        let inner = reads.character(&character)?;
        let map = ClipMap::resolve(&descriptor.clip_map, &inner.source.clips)
            .map_err(|error| format!("{id}: {error}"))?;
        let animation = Animator::try_new(Arc::clone(&inner.source), |source| source.runtime())?;
        let skeleton = &animation.borrow_owner().skeleton;
        let parts = skeletal::inner_parts(&inner.descriptor)
            .into_iter()
            .map(|(_, part)| Part::load(assets, reads, part.parse()?, skeleton))
            .collect::<Result<_>>()?;
        Ok(Self {
            descriptor,
            character,
            animation,
            map,
            parts,
            scale: inner.descriptor.scale,
        })
    }

    /// One update (CHR-035): the clip the wearer's clip `wearer` chooses, then `seconds` at rate 1.
    fn tick(&mut self, wearer: Option<usize>, seconds: f32) -> Result<()> {
        let map = &self.map;
        Ok(self
            .animation
            .with_dependent_mut(|_, animation| map.tick(animation, wearer, seconds))?)
    }

    fn check(&self) -> Result<()> {
        self.parts.iter().try_for_each(Part::check)
    }

    fn loading(&self) -> bool {
        self.parts
            .iter()
            .any(|part| part.textures.iter().any(Textures::loading))
    }
}

#[derive(Debug)]
struct MeshAttachment {
    descriptor: Plug,
    gpu: PlugMesh,
    full: FullPlugMesh,
    handle: cs_render::mesh::MeshHandle,
    source: Arc<MeshAsset>,
    /// The mesh's node matrix (MESH-004), which [PlugMesh] and [FullPlugMesh] also apply.
    node: Mat4,
}

#[derive(Debug)]
struct AttachmentSlot {
    id: String,
    enabled: bool,
    joint: usize,
    textures: Textures,
    cloak_emblem: Option<(String, Option<Textures>)>,
    cloak_dressed: bool,
    cloak_colour: [f32; 3],
    attachment: Attachment,
    /// The cloak simulation's draws (ENG-100's cloak stream, CHR-040 to CHR-043).
    cloak_random: Pcg32,
    visuals: WeaponVisuals,
    glow_mesh: Option<GlowMesh>,
    glow: Option<GlowInstance>,
    attached_effect: Option<(std::num::NonZeroU32, [f32; 3])>,
    world_from_plug: Mat4,
    drawn: bool,
    /// The hand item's `items.emissive` row (ITM-087).
    emissive: Option<Emissive>,
}

fn descriptor_plug(entry: &PlugEntry) -> OutfitPlug {
    OutfitPlug {
        asset: entry.plug.clone(),
        joint: entry.joint.clone(),
        height_factor: None,
        visuals: WeaponVisuals::default(),
        cloak: None,
        attached_effect: None,
        emissive: None,
    }
}

impl AttachmentSlot {
    fn loading(&self) -> bool {
        self.textures.loading()
            || match &self.attachment {
                Attachment::Mesh(mesh) => mesh.handle.state() == cs_render::mesh::MeshLoadState::Loading,
                Attachment::Skeletal(skeletal) => skeletal.loading(),
                Attachment::Cloak(_) => false,
            }
    }

    fn ready(&self) -> bool {
        self.check().is_ok()
            && !matches!(&self.attachment, Attachment::Mesh(mesh) if mesh.handle.asset().is_none())
    }

    /// Whether its textures, and a skeletal plug's parts' textures, loaded.
    fn check(&self) -> Result<()> {
        self.textures.check()?;
        match &self.attachment {
            Attachment::Skeletal(skeletal) => skeletal.check(),
            _ => Ok(()),
        }
    }

    /// The plug `entry`, from what `reads` read of it.
    fn load(
        assets: &mut Assets,
        reads: &PieceReads,
        entry: &OutfitPlug,
        skeleton: &Skeleton,
        dressed: bool,
        live: bool,
    ) -> Result<Option<Self>> {
        let id = entry.asset.clone();
        let descriptor = Plug::clone(&*reads.plug(&id)?);
        let (joint, mut descriptor) = match entry.resolve(&descriptor, skeleton) {
            Ok(resolved) => resolved,
            Err(error) if dressed => {
                tracing::warn!(target: "cs_viewer::character", %id, ?error, "could not resolve character plug joint");
                return Ok(None);
            }
            Err(error) => return Err(format!("{id} attachment joint: {error:?}").into()),
        };
        if let Some(trail) = &mut descriptor.trail {
            trail.colour = entry.visuals.trail_colour.unwrap_or(trail.colour);
        }
        // FXR-085 (Q-1877): the effect mesh is read only for a glowing hand, and one that is missing, unreadable or
        // empty leaves the plug without its glow (logged once per asset); the trail colour and hit effect still apply.
        let glow_mesh = match &descriptor.effect_mesh {
            Some(effect) if entry.glow_effect(&descriptor).is_some() => reads
                .glow(effect)
                .inspect_err(|failure| {
                    failure.warn();
                })
                .ok(),
            _ => None,
        };
        let mut cloak_colour = [0.0; 3];
        let mut cloak_emblem = None;
        if let Some(cloak) = &descriptor.cloak
            && let Some(material) = &entry.cloak
        {
            cloak_colour = material.diffuse();
            if let Some(base) = &material.base {
                descriptor.material.texture = TextureSource::Single(base.clone());
            }
            descriptor.material.texture2 = material.blend.as_ref().map(|blend| SecondStage {
                texture: blend.clone(),
                mode: cloak.render.blend_op,
                uv: Texture2Uv::Uv0,
            });
            if let Some(emblem) = &material.emblem {
                let texture = if emblem.starts_with('@') {
                    None
                } else {
                    let mut material = descriptor.material.clone();
                    material.texture = TextureSource::Single(emblem.clone());
                    material.texture2 = None;
                    Some(Textures::load(&material, assets)?)
                };
                cloak_emblem = Some((emblem.clone(), texture));
            }
        }
        let textures = Textures::load(&descriptor.material, assets)?;
        let attached_effect = entry.attached_effect.map(|effect| {
            let offset = Mat4::from_cols_array(&descriptor.matrix())
                .w_axis
                .truncate()
                .to_array();
            (effect, offset)
        });
        let attachment = if let Some(cloak) = &descriptor.cloak {
            let source = reads.mesh(&cloak.grid)?;
            let mut primitives = source.meshes().iter().flat_map(|mesh| &mesh.primitives);
            let grid = primitives
                .next()
                .filter(|_| primitives.next().is_none())
                .ok_or_else(|| format!("{} must contain one cloak grid primitive", cloak.grid))?
                .clone();
            // MESH-004: the grid's node transforms (dequantisation included) carry it into model space.
            let node = mesh_node_matrix(&source, 0)?;
            let mut grid = grid;
            if node != Mat4::IDENTITY {
                for position in &mut grid.positions {
                    *position = node.transform_point3((*position).into()).into();
                }
                if let Some(normals) = &mut grid.normals {
                    for normal in normals {
                        *normal = model_normal(node, (*normal).into()).into();
                    }
                }
            }
            let cloak = Cloak::try_new(
                CloakSource {
                    plug: descriptor,
                    grid,
                },
                CloakSource::simulation,
            )?;
            Attachment::Cloak(cloak)
        } else if descriptor.is_skeletal() {
            Attachment::Skeletal(Box::new(SkeletalAttachment::load(
                assets, reads, &id, descriptor,
            )?))
        } else {
            let mesh = descriptor.mesh.as_deref().ok_or("plug has no mesh")?;
            let source = reads.mesh(mesh)?;
            if source.meshes().is_empty() {
                return Err(format!("{id}: plug mesh {mesh} contains no geometry").into());
            }
            let handle = if live {
                assets.request_mesh(mesh.parse()?)?
            } else {
                assets.mesh(mesh.parse()?)?
            };
            // MESH-004 and CHR-031: the plug draws the mesh's model-space positions.
            let node = mesh_node_matrix(&source, 0)?;
            Attachment::Mesh(Box::new(MeshAttachment {
                descriptor,
                gpu: PlugMesh::new(handle.clone(), 0).with_node(node),
                full: FullPlugMesh::new(handle.clone()).with_node(node),
                handle,
                source,
                node,
            }))
        };
        Ok(Some(Self {
            id,
            enabled: true,
            joint,
            textures,
            cloak_emblem,
            cloak_dressed: entry.cloak.is_some(),
            cloak_colour,
            attachment,
            cloak_random: Pcg32::new(assets.presentation_seed, streams::CLOAK),
            visuals: entry.visuals,
            glow_mesh,
            glow: None,
            attached_effect,
            world_from_plug: Mat4::IDENTITY,
            drawn: false,
            emissive: entry.emissive,
        }))
    }
}

/// A skeletal plug a character carries (CHR-035), as it plays now.
#[derive(Debug, Clone, PartialEq)]
pub struct SkeletalPlugStatus {
    /// The plug slot.
    pub slot: String,
    /// The plug character.
    pub character: AssetId,
    /// The plug character's parts it draws, in slot name order (never a collision part or plug of its own).
    pub parts: Vec<AssetId>,
    /// The plug character's clip, by its index in that character's clip table.
    pub clip: usize,
    /// Its frame on the plug character's timeline.
    pub frame: f32,
    /// Whether the clip plays once and holds its end.
    pub once: bool,
}

/// Assembled character model, appearance, animation and attached visuals.
#[derive(Debug)]
pub struct Character {
    id: AssetId,
    descriptor: descriptor::Character,
    animation: Animator,
    parts: Slots<Part>,
    plugs: Vec<(String, Option<AttachmentSlot>)>,
    collision: Option<Part>,
    bounds: Aabb,
    base_only: bool,
    pick_lod: Option<usize>,
    effect_owner: Option<Arc<()>>,
    world_effect: Option<CharacterEffect>,
    retiring_effects: Vec<CharacterEffect>,
    retiring_glows: Vec<(GlowInstance, Mat4)>,
    outfit_effects: Option<Vec<OutfitEffectPlug>>,
    /// The entity's emissive pulse clock (ITM-087).
    pulse: PulseClock,
    shadow_dimensions: Option<LookDimensions>,
    shadow_opacity: f32,
    entity_opacity: f32,
    plug_opacity: f32,
    lod_rule: LodRule,
    hide_hands: bool,
    live_entity: bool,
    placeholder: bool,
    bundle: bool,
    entity_effects_visible: bool,
    entity_capped: Option<Arc<std::sync::atomic::AtomicBool>>,
    playback: PlaybackControls,
    lod: LodOverride,
    /// ANI-050 (Q-1642): the update step simulates the cloak (`update_cloak`); the draw only draws it.
    cloak_in_update: bool,
    /// ENG-012, ENG-013, ANI-050: a host's own update step advances this character's controllers and pulse clock
    /// (`update_preview`, or `update_staged` beside the host's own clip steps); the draw only poses it.
    preview_in_update: bool,
    pub cloaks: bool,
    pub trails: bool,
}

#[derive(Debug)]
struct CharacterEffect {
    plugs: Vec<EffectPlugInstance>,
    joints: Vec<Mat4>,
    placement: Mat4,
    moving: bool,
    drawn: bool,
    last_position: Option<Vec3>,
}

impl Character {
    /// Loads a character with its authored parts and attachments.
    pub fn load(assets: &mut Assets, id: &AssetId) -> Result<Self> {
        let descriptor = Self::read_descriptor(assets, id)?;
        let source = AnimationSource::load(&assets.resolver, &assets.profile, &descriptor)?;
        // Every piece is read, then built (ENG-042's split, run in place).
        let reads = PieceReads::outfit(assets.reader(), assets.profile.speed, &descriptor, None);
        Self::with_source(
            assets,
            id,
            descriptor,
            Arc::new(source),
            &reads,
            None,
            None,
            None,
            None,
        )
    }

    /// Assembles a character from its descriptor, animation data and resolved equipment.
    pub fn load_outfit(
        assets: &mut Assets,
        id: &AssetId,
        descriptor: descriptor::Character,
        source: AnimationSource,
        outfit: Outfit,
    ) -> Result<Self> {
        // A worn piece's slot default is read only when the worn piece fails.
        let reads = PieceReads::in_place(assets.reader(), assets.profile.speed);
        Self::with_source(
            assets,
            id,
            descriptor,
            Arc::new(source),
            &reads,
            None,
            Some(outfit),
            None,
            None,
        )
    }

    /// Builds a character of `descriptor` wearing `outfit` from what an [`OutfitReader`] read on a pool task
    /// (ENG-041, ENG-071): it reads nothing from the release and waits for nothing; its textures and plug meshes are
    /// requested and stream in like any managed texture, with stand-ins until uploaded. A worn piece that cannot be
    /// read, parsed or fitted, or that is listed in `failed`, falls back to its slot's default as
    /// [`Self::load_outfit`]'s does, and a default that fails leaves its slot empty; a piece with no other default fails
    /// the build. Once its textures and meshes finish, [`Self::failed_pieces`] lists those that failed, for a build
    /// again with them in `failed`.
    pub fn build_outfit(
        assets: &mut Assets,
        id: &AssetId,
        descriptor: descriptor::Character,
        source: Arc<AnimationSource>,
        outfit: Outfit,
        reads: &OutfitReads,
        failed: &std::collections::BTreeSet<String>,
    ) -> Result<Self> {
        Self::with_source(
            assets,
            id,
            descriptor,
            source,
            &reads.0,
            None,
            Some(outfit),
            None,
            Some(failed),
        )
    }

    pub fn load_benchmark_crowd(
        assets: &mut Assets,
        id: &AssetId,
        count: usize,
    ) -> Result<(Vec<Object>, Arc<AnimationSource>)> {
        assets.with_texture_quality(assets.texture_groups.characters, |assets| {
            let descriptor = Self::read_descriptor(assets, id)?;
            let source = Arc::new(AnimationSource::load(
                &assets.resolver,
                &assets.profile,
                &descriptor,
            )?);
            let reads = PieceReads::outfit(assets.reader(), assets.profile.speed, &descriptor, None);
            let mut parts = HashMap::new();
            let mut objects = Vec::new();
            objects.try_reserve_exact(count)?;
            for _ in 0..count {
                let character = Self::with_source(
                    assets,
                    id,
                    descriptor.clone(),
                    Arc::clone(&source),
                    &reads,
                    Some(&mut parts),
                    None,
                    None,
                    None,
                )?;
                assets.textures.finish_pending(LOAD_TIMEOUT)?;
                character.check()?;
                objects.push(Preview::Character(Box::new(character)).into());
            }
            Ok((objects, source))
        })
    }

    /// Reads a character descriptor and checks its plug slots against the profile.
    pub fn read_descriptor(assets: &Assets, id: &AssetId) -> Result<descriptor::Character> {
        Self::read_descriptor_from(&assets.resolver, &assets.profile, id)
    }

    pub(super) fn read_descriptor_from(
        resolver: &Resolver,
        profile: &RuntimeProfile,
        id: &AssetId,
    ) -> Result<descriptor::Character> {
        let descriptor = descriptor::parse(&read_kind(resolver, id, AssetKind::Character)?)?;
        // Part slots the profile does not list are allowed and drawn after the listed ones (spec#19
        // default), like plug slots that equipment leaves alone (ITM-055).
        if !profile.plug_slots.is_empty() {
            descriptor.check_plug_slots(&profile.plug_slots)?;
        }
        Ok(descriptor)
    }

    /// Builds a character from `reads` (ENG-041): it reads nothing from the release itself, unless `reads` reads in
    /// place. With `streamed` (a UI preview's build, [`Self::build_outfit`]) it waits for no texture or mesh, and a
    /// piece listed in it fails as one that cannot be read.
    #[allow(clippy::too_many_arguments)]
    fn with_source(
        assets: &mut Assets,
        id: &AssetId,
        descriptor: descriptor::Character,
        source: Arc<AnimationSource>,
        reads: &PieceReads,
        mut shared_parts: Option<&mut HashMap<AssetId, Arc<PartAsset>>>,
        outfit: Option<Outfit>,
        mut live: Option<&mut std::collections::BTreeSet<String>>,
        streamed: Option<&std::collections::BTreeSet<String>>,
    ) -> Result<Self> {
        let asynchronous = live.is_some() || streamed.is_some();
        // A piece whose textures or mesh failed in an earlier streamed build fails as an unreadable one.
        let refused = |id: &str| -> Result<()> {
            match streamed {
                Some(failed) if failed.contains(id) => {
                    Err(format!("{id}: its textures or mesh failed to load").into())
                }
                _ => Ok(()),
            }
        };
        let seek_speed = source.normal_speed;
        let animation = Animator::try_new(source, |source| source.runtime())?;
        let skeleton = &animation.borrow_owner().skeleton;
        let part_ids = outfit.as_ref().map_or(&descriptor.parts, |outfit| &outfit.parts);
        let mut parts = Slots::new(&assets.profile.part_slots, part_ids.keys());
        let mut load_part = |assets: &mut Assets, id: AssetId| {
            refused(id.as_str())?;
            let Some(shared) = shared_parts.as_deref_mut() else {
                return Part::load(assets, reads, id, skeleton);
            };
            let mut loaded = None;
            let asset = loader::shared(shared, &id, |id| {
                PartAsset::load(assets, reads, id, skeleton).map(|(asset, entry)| {
                    loaded = Some(entry);
                    asset
                })
            })?;
            match loaded {
                Some(entry) => Part::with_asset(assets, id, asset, entry),
                None => Part::shared(assets, id, asset),
            }
        };
        for (slot, part) in part_ids {
            parts.set(slot, || {
                if let Some(failures) = live.as_deref_mut() {
                    let default = outfit.as_ref().and_then(|outfit| outfit.default_parts.get(slot));
                    return Ok(load_live_piece(part, default.map(String::as_str), failures,
                        |id| load_part(assets, id.parse()?)));
                }
                let load = |assets: &mut Assets, id: &str| {
                    refused(id)?;
                    let part = Part::load(assets, reads, id.parse()?, skeleton)?;
                    // A streamed build's textures are checked once they finish (Self::failed_pieces).
                    if streamed.is_none() {
                        assets.textures.finish_pending(LOAD_TIMEOUT)?;
                        part.check()?;
                    }
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>(part)
                };
                if let Some(outfit) = &outfit {
                    let default = outfit.default_parts.get(slot);
                    if default != Some(part) {
                        let replacement = match load(assets, part) {
                            Ok(part) => return Ok(Some(part)),
                            Err(error) => {
                                tracing::warn!(target: "cs_viewer::character", %part, %error, "could not load equipped part");
                                default
                            }
                        };
                        return Ok(replacement.and_then(|id| match load(assets, id) {
                            Ok(part) => Some(part),
                            Err(error) => {
                                tracing::warn!(target: "cs_viewer::character", %id, %error, "could not load default part");
                                None
                            }
                        }));
                    }
                }
                Ok(Some(load_part(assets, part.parse()?)?))
            })?;
        }
        if let Some(outfit) = &outfit {
            for (slot, overlay) in &outfit.overlays {
                // A part that fell back to the slot's default is not the worn item's (ITM-077).
                let Some(part) = parts.get_mut(slot).filter(|part| {
                    loader::part_overlay(&outfit.overlays, &outfit.parts, slot, part.id.as_str()).is_some()
                }) else {
                    continue;
                };
                let loaded = part.load_overlay(assets, overlay).and_then(|()| {
                    if !asynchronous && let Some(overlay) = &part.overlay {
                        assets.textures.finish_pending(LOAD_TIMEOUT)?;
                        overlay.textures.check()?;
                    }
                    Ok(())
                });
                if let Err(error) = loaded {
                    part.overlay = None;
                    if live
                        .as_deref_mut()
                        .is_none_or(|failures| failures.insert(overlay.clone()))
                    {
                        tracing::warn!(target: "cs_viewer::character", %overlay, %error, "could not load wear overlay");
                    }
                }
            }
        }
        if let Some(outfit) = &outfit {
            // ITM-087: only the worn item's own part glows, not a default it fell back to.
            for (slot, worn) in &outfit.worn_parts {
                if let Some(part) = parts
                    .get_mut(slot)
                    .filter(|part| outfit.parts.get(slot).is_some_and(|id| id == part.id.as_str()))
                {
                    part.emissive = worn.emissive;
                }
            }
        }
        let descriptor_plugs = descriptor
            .plugs
            .iter()
            .map(|(slot, entry)| (slot.clone(), descriptor_plug(entry)))
            .collect::<std::collections::BTreeMap<_, _>>();
        let plug_ids = outfit.as_ref().map_or(&descriptor_plugs, |outfit| &outfit.plugs);
        let mut order = assets.profile.plug_slots.clone();
        for slot in plug_ids.keys() {
            if !order.contains(slot) {
                order.push(slot.clone());
            }
        }
        let plugs = order
            .into_iter()
            .map(|slot| {
                let load = |assets: &mut Assets, entry: &OutfitPlug| {
                    refused(&entry.asset)?;
                    AttachmentSlot::load(assets, reads, entry, skeleton, outfit.is_some(), asynchronous)
                };
                let Some(entry) = plug_ids.get(&slot) else {
                    return Ok((slot, None));
                };
                let plug = if let Some(failures) = live.as_deref_mut() {
                    let default = outfit.as_ref().and_then(|outfit| outfit.default_plugs.get(&slot));
                    load_live_piece(&entry.asset, default.map(|entry| entry.asset.as_str()), failures,
                        |id| load(assets, if id == entry.asset { entry } else { default.unwrap_or(entry) })).flatten()
                } else if let Some(outfit) = &outfit
                    && outfit.default_plugs.get(&slot).is_none_or(|default| default.asset != entry.asset)
                {
                    let checked = |assets: &mut Assets, entry| {
                        let plug = load(assets, entry)?;
                        if streamed.is_none() {
                            assets.textures.finish_pending(LOAD_TIMEOUT)?;
                            if let Some(plug) = &plug {
                                plug.check()?;
                            }
                        }
                        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(plug)
                    };
                    match checked(assets, entry) {
                        Ok(plug) => plug,
                        Err(error) => {
                            tracing::warn!(target: "cs_viewer::character", asset = %entry.asset, %error, "could not load equipped plug");
                            outfit.default_plugs.get(&slot).and_then(|default| match checked(assets, default) {
                                Ok(plug) => plug,
                                Err(error) => {
                                    tracing::warn!(target: "cs_viewer::character", asset = %default.asset, %error, "could not load default plug");
                                    None
                                }
                            })
                        }
                    }
                } else {
                    load(assets, entry)?
                };
                Ok((slot, plug))
            })
            .collect::<Result<_>>()?;
        let collision = descriptor
            .collision
            .as_ref()
            .map(|id| load_part(assets, id.parse()?))
            .transpose()?;
        let bounds = character_bounds(skeleton, &parts, descriptor.scale)?;
        let base_only = outfit.as_ref().is_none_or(|outfit| {
            parts.list().all(|(slot, part)| {
                part.is_none_or(|part| {
                    outfit
                        .default_parts
                        .get(slot)
                        .is_some_and(|id| id == part.id.as_str())
                })
            })
        });
        Ok(Self {
            id: id.clone(),
            descriptor,
            animation,
            parts,
            plugs,
            collision,
            bounds,
            base_only,
            pick_lod: None,
            effect_owner: None,
            world_effect: None,
            retiring_effects: Vec::new(),
            retiring_glows: Vec::new(),
            shadow_dimensions: outfit.as_ref().map(|outfit| outfit.dimensions),
            shadow_opacity: outfit.as_ref().map_or(1.0, |outfit| outfit.opacity),
            outfit_effects: outfit.map(|outfit| outfit.effect_plugs),
            pulse: PulseClock::default(),
            entity_opacity: 1.0,
            plug_opacity: 1.0,
            lod_rule: LodRule::default(),
            hide_hands: false,
            live_entity: live.is_some(),
            placeholder: false,
            bundle: false,
            entity_effects_visible: true,
            entity_capped: None,
            playback: PlaybackControls::new(seek_speed),
            lod: LodOverride::default(),
            cloak_in_update: false,
            preview_in_update: false,
            cloaks: true,
            trails: true,
        })
    }

    /// Builds a live entity's character on the frame thread from what its outfit load read on a worker
    /// ([`super::entities::LoadPlan::reads`], ENG-041, ENG-042): it only creates GPU resources and requests textures and
    /// meshes from their caches; it reads nothing from the release.
    pub(super) fn build_entity(
        assets: &mut Assets,
        plan: &super::entities::LoadPlan,
        failures: &mut std::collections::BTreeSet<String>,
        parts: &mut HashMap<AssetId, Arc<PartAsset>>,
    ) -> Result<Self> {
        Self::with_source(
            assets,
            &plan.asset,
            plan.descriptor.clone(),
            Arc::clone(&plan.animation),
            &plan.reads,
            Some(parts),
            plan.outfit.clone(),
            Some(failures),
            None,
        )
    }

    pub(super) fn entity_model(
        &self,
        look: Option<u32>,
        weapon: Arc<str>,
        placeholder: bool,
    ) -> cs_world::entities::anim::Model {
        let source = self.animation.borrow_owner();
        cs_world::entities::anim::Model {
            asset: Arc::from(self.id.as_str()),
            clips: Arc::clone(&source.clips),
            look,
            weapon,
            upper: source.layers.upper.is_some(),
            placeholder,
            turns: true,
            scale: 1.0,
            remove_on_death: false,
        }
    }

    /// Q-2029 (REF-035): the entity animation's main controller.
    pub(super) fn entity_main(&self) -> cs_world::animation::Controller {
        *self.animation.borrow_dependent().main()
    }

    /// Q-2029 (REF-035): replaces the entity animation's main controller until its next update, as a capture
    /// replay's pose fit draws it; returns the controller replaced.
    pub(super) fn replace_entity_main(
        &mut self,
        main: cs_world::animation::Controller,
    ) -> Result<cs_world::animation::Controller> {
        Ok(self.animation.with_dependent_mut(|_, runtime| {
            let replaced = *runtime.main();
            runtime.set_main(main).map(|()| replaced)
        })?)
    }

    pub(super) fn active_entity_clips(&self) -> (usize, Option<usize>) {
        let animation = self.animation.borrow_dependent();
        (animation.main().clip, animation.upper().map(|upper| upper.clip))
    }

    pub(super) fn animate_entity(
        &mut self,
        store: &mut cs_world::entities::EntityStore,
        id: u32,
        now: f64,
        dt: f32,
    ) -> Result<()> {
        self.animation
            .with_dependent_mut(|_, runtime| store.animate(id, runtime, now, dt))?;
        self.tick_skeletal_plugs(dt)
    }

    /// CHR-035: one update of each skeletal plug's character, beside the update that advanced the wearer: the clip
    /// the wearer's playing clip chooses, then `seconds` of the plug's own clock at rate 1.
    fn tick_skeletal_plugs(&mut self, seconds: f32) -> Result<()> {
        let wearer = skeletal::wearer_clip(self.animation.borrow_dependent());
        for (_, plug) in &mut self.plugs {
            if let Some(plug) = plug
                && let Attachment::Skeletal(skeletal) = &mut plug.attachment
            {
                skeletal.tick(wearer, seconds)?;
            }
        }
        Ok(())
    }

    /// The time a host's playback step gives skeletal plugs (CHR-035): `seconds` while the wearer's clip plays, none
    /// while the host pauses or scrubs it. Its speed factor does not stretch them.
    fn plug_seconds(&self, seconds: f32) -> f32 {
        if self.playback.playing { seconds } else { 0.0 }
    }

    /// The skeletal plugs the character carries (CHR-035), in plug order: each one's slot, character, parts and the
    /// clip it plays now.
    #[must_use]
    pub fn skeletal_plugs(&self) -> Vec<SkeletalPlugStatus> {
        self.plugs
            .iter()
            .filter_map(|(slot, plug)| match &plug.as_ref()?.attachment {
                Attachment::Skeletal(skeletal) => {
                    let main = skeletal.animation.borrow_dependent().main();
                    Some(SkeletalPlugStatus {
                        slot: slot.clone(),
                        character: skeletal.character.clone(),
                        parts: skeletal.parts.iter().map(|part| part.id.clone()).collect(),
                        clip: main.clip,
                        frame: main.frame,
                        once: main.once_and_hold,
                    })
                }
                _ => None,
            })
            .collect()
    }

    /// Each skeletal plug's character's current joint matrices (CHR-035), in plug order.
    #[cfg(all(test, feature = "gpu"))]
    pub(crate) fn skeletal_plug_joints(&mut self) -> Vec<Vec<Mat4>> {
        self.plugs
            .iter_mut()
            .filter_map(|(_, plug)| match &mut plug.as_mut()?.attachment {
                Attachment::Skeletal(skeletal) => Some(
                    skeletal
                        .animation
                        .with_dependent_mut(|_, animation| animation.pose().joint_matrices().to_vec()),
                ),
                _ => None,
            })
            .collect()
    }

    pub(super) fn animate_entity_body(
        &mut self,
        store: &mut cs_world::entities::EntityStore,
        id: u32,
        generation: u64,
        now: f64,
    ) -> Result<()> {
        Ok(self
            .animation
            .with_dependent_mut(|_, runtime| store.animate_body(id, generation, runtime, now))?)
    }

    /// Advances the entity's pulse clock by the frame time (ITM-087, Q-1625). The entity update step calls this
    /// every frame from the first frame the look is loaded, whether the character is drawn, culled or on screen.
    pub(super) fn advance_entity_pulse(&mut self, seconds: f32, timing: EmissiveTiming) {
        self.pulse.advance(seconds, timing);
    }

    /// The entity's pulse clock (ITM-087).
    #[cfg(test)]
    #[cfg(feature = "gpu")]
    pub(super) fn pulse(&self) -> PulseClock {
        self.pulse
    }

    /// Carries the entity's pulse clock over from its previous look (ITM-087): the clock is the entity's, not the
    /// outfit's, so a re-dress keeps it whether or not the skeleton, timeline or clips change.
    pub(super) fn keep_entity_pulse(&mut self, previous: &Self) {
        self.pulse = previous.pulse;
    }

    pub(super) fn preserve_entity_playback(&mut self, previous: &mut Self) {
        std::mem::swap(&mut self.animation, &mut previous.animation);
    }

    pub(super) fn inherit_entity_effects(&mut self, previous: &mut Self, stopped: bool) {
        let same_owner = self
            .effect_owner
            .as_ref()
            .zip(previous.effect_owner.as_ref())
            .is_some_and(|(new, old)| Arc::ptr_eq(new, old));
        if !same_owner {
            return;
        }
        self.retiring_effects.append(&mut previous.retiring_effects);
        self.retiring_glows.append(&mut previous.retiring_glows);
        if let Some(mut effect) = previous.world_effect.take() {
            if !stopped
                && self.outfit_effects == previous.outfit_effects
                && self.plug_effects().eq(previous.plug_effects())
                && self.descriptor.skeleton == previous.descriptor.skeleton
            {
                self.world_effect = Some(effect);
            } else {
                for plug in &mut effect.plugs {
                    plug.stop();
                }
                self.retiring_effects.push(effect);
            }
        }
        for (slot, old) in &mut previous.plugs {
            let Some(old) = old else { continue };
            let Some(mut glow) = old.glow.take() else { continue };
            let unchanged = self.plugs.iter_mut().find_map(|(name, plug)| {
                let plug = plug.as_mut()?;
                (slot == name && old.id == plug.id && old.joint == plug.joint && old.visuals == plug.visuals)
                    .then_some(plug)
            });
            if let Some(plug) = unchanged {
                plug.glow = Some(glow);
            } else {
                glow.stop();
                self.retiring_glows.push((glow, old.world_from_plug));
            }
        }
    }

    pub(super) fn stop_entity_effects(&mut self) {
        if let Some(effect) = &mut self.world_effect {
            for plug in &mut effect.plugs {
                plug.stop();
            }
        }
    }

    pub(super) fn restart_entity_effects(&mut self, effects: &mut crate::scene::WorldEffects) -> Result<()> {
        self.effect_owner = None;
        self.attach_world_effect(effects)
    }

    pub(super) fn set_entity_opacity(&mut self, opacity: f32, placeholder: bool, bundle: bool) {
        self.bundle = bundle;
        self.placeholder = placeholder;
        self.shadow_opacity = opacity;
        self.entity_opacity = opacity;
        self.plug_opacity = opacity;
    }

    /// The opacity of the plugs when it differs from the parts' (ENT-081, Q-1589).
    pub(super) fn set_entity_plug_opacity(&mut self, opacity: f32) {
        self.plug_opacity = opacity;
    }

    /// How the draw LOD is chosen: the own entity's and slot characters' rules (CHR-051, GST-091).
    pub fn set_lod_rule(&mut self, rule: LodRule) {
        self.lod_rule = rule;
    }

    pub fn lod_rule(&self) -> LodRule {
        self.lod_rule
    }

    pub(super) fn bind_entity_draw_cap(&mut self, capped: Arc<std::sync::atomic::AtomicBool>) {
        self.entity_capped = Some(capped);
    }

    pub(super) fn set_entity_capped(&self, capped: bool) {
        if let Some(flag) = &self.entity_capped {
            flag.store(capped, std::sync::atomic::Ordering::Relaxed);
        }
    }

    pub(super) fn is_bundle(&self) -> bool {
        self.bundle
    }

    pub(super) fn is_live_entity(&self) -> bool {
        self.live_entity
    }

    pub(super) fn set_hidden_hands(&mut self, hide: bool) {
        self.hide_hands = hide;
        if hide {
            for (slot, plug) in &mut self.plugs {
                if matches!(slot.as_str(), "right" | "left")
                    && let Some(plug) = plug
                {
                    plug.drawn = false;
                }
            }
        }
    }

    pub(super) fn status_joint(&mut self, mut placement: Placement, joint: Option<usize>) -> Vec3 {
        let Some(joint) = joint else {
            return placement.matrix().transform_point3(Vec3::new(
                (self.bounds.min[0] + self.bounds.max[0]) * 0.5,
                self.bounds.min[1],
                (self.bounds.min[2] + self.bounds.max[2]) * 0.5,
            ));
        };
        placement.scale *= Vec3::from_array(self.descriptor.scale);
        self.animation.with_dependent_mut(|_, animation| {
            animation
                .pose()
                .joint_matrices()
                .get(joint)
                .map_or(placement.position, |matrix| {
                    (placement.matrix() * *matrix).transform_point3(Vec3::ZERO)
                })
        })
    }

    /// FXR-098: the joint highest above the feet in the current pose; `NoJoints` for a joint-less model.
    pub(super) fn highest_joint(&mut self, mut placement: Placement) -> HighestJoint {
        placement.scale *= Vec3::from_array(self.descriptor.scale);
        let world = placement.matrix();
        self.animation
            .with_dependent_mut(|_, animation| HighestJoint::of(world, animation.pose().joint_matrices()))
    }

    /// HUD-072 (Q-2305): a dead player's plate height in the current (held) pose placed by `placement`
    /// ([`super::entities::held_body_height`]); none for a joint-less model.
    pub(super) fn held_body_height(&mut self, mut placement: Placement) -> Option<f32> {
        placement.scale *= Vec3::from_array(self.descriptor.scale);
        let world = placement.matrix();
        self.animation.with_dependent_mut(|_, animation| {
            super::entities::held_body_height(world, placement.position.y, animation.pose().joint_matrices())
        })
    }

    pub(super) fn strike_attacker_pose(
        &mut self,
        mut placement: Placement,
    ) -> cs_world::effects::motion::StrikePose {
        use cs_world::effects::motion::StrikePose;
        placement.scale *= Vec3::from_array(self.descriptor.scale);
        let world = placement.matrix();
        let plugs = &self.plugs;
        self.animation.with_dependent_mut(|_, animation| {
            let pose = animation.pose();
            let joints = pose.joint_matrices();
            let mut strike = StrikePose {
                attacker_root: joints
                    .first()
                    .map(|joint| (world * *joint).transform_point3(Vec3::ZERO)),
                ..StrikePose::default()
            };
            for (hand, segment) in ["right", "left"].into_iter().zip(&mut strike.trails) {
                let Some(plug) = plugs
                    .iter()
                    .find_map(|(name, plug)| (name == hand).then_some(plug.as_ref()).flatten())
                else {
                    continue;
                };
                let Some(descriptor) = plug.attachment.descriptor() else {
                    continue;
                };
                let (Some(joint), Some(trail)) = (joints.get(plug.joint), &descriptor.trail) else {
                    continue;
                };
                let matrix = world * *joint * Mat4::from_cols_array(&descriptor.matrix());
                let tip = matrix.transform_point3(Vec3::Y * trail.point_b);
                if hand == "right" {
                    strike.right_tip = Some(tip);
                }
                if trail.point_a < trail.point_b {
                    *segment = Some([matrix.transform_point3(Vec3::Y * trail.point_a), tip]);
                }
            }
            strike
        })
    }

    pub(super) fn model_root_joint(&mut self) -> Option<Vec3> {
        self.animation.with_dependent_mut(|_, animation| {
            animation
                .pose()
                .joint_matrices()
                .first()
                .map(|joint| joint.w_axis.truncate())
        })
    }

    pub(super) fn gate_entity_effects(&mut self, drawn: bool) {
        self.entity_effects_visible = drawn;
        if !drawn {
            if let Some(effect) = &mut self.world_effect {
                effect.drawn = false;
            }
            for (_, plug) in &mut self.plugs {
                if let Some(plug) = plug {
                    plug.drawn = false;
                }
            }
        }
    }

    pub(super) fn entity_assets_loading(&self) -> bool {
        self.parts.list().filter_map(|(_, part)| part).any(|part| {
            part.textures.iter().any(Textures::loading)
                || part
                    .overlay
                    .as_ref()
                    .is_some_and(|overlay| overlay.textures.loading())
        }) || self
            .plugs
            .iter()
            .filter_map(|(_, plug)| plug.as_ref())
            .any(AttachmentSlot::loading)
    }

    pub(super) fn entity_asset_fallbacks(
        &self,
        plan: &mut super::entities::LoadPlan,
        failures: &mut std::collections::BTreeSet<String>,
    ) -> bool {
        let Some(outfit) = &mut plan.outfit else {
            return false;
        };
        for part in self.parts.list().filter_map(|(_, part)| part) {
            // A failed overlay is not drawn; the part itself stays (ITM-079).
            if let Some(overlay) = &part.overlay
                && !overlay.textures.loading()
                && overlay.textures.check().is_err()
                && failures.insert(overlay.id.clone())
            {
                tracing::warn!(asset = %overlay.id, "entity wear overlay failed");
            }
        }
        let parts = || {
            self.parts.list().filter_map(|(slot, part)| {
                let part = part?;
                let piece = if part.check().is_ok() {
                    Piece::Ready
                } else if part.textures.iter().any(Textures::loading) {
                    Piece::Loading
                } else {
                    Piece::Failed
                };
                Some((slot, part.id.as_str(), piece))
            })
        };
        loader::drop_fallen_overlays(
            &mut outfit.overlays,
            parts().map(|(slot, _, piece)| (slot, piece)),
        );
        let parts = parts();
        let parts_changed = loader::fall_back(
            &mut outfit.parts,
            &outfit.default_parts,
            parts,
            String::as_str,
            failures,
            |asset| tracing::warn!(%asset, "entity part texture failed"),
        );
        let plugs = self.plugs.iter().filter_map(|(slot, plug)| {
            let plug = plug.as_ref()?;
            let piece = if plug.ready() {
                Piece::Ready
            } else if plug.loading() {
                Piece::Loading
            } else {
                Piece::Failed
            };
            Some((slot.as_str(), plug.id.as_str(), piece))
        });
        let plugs_changed = loader::fall_back(
            &mut outfit.plugs,
            &outfit.default_plugs,
            plugs,
            |entry| entry.asset.as_str(),
            failures,
            |asset| tracing::warn!(%asset, "entity plug assets failed"),
        );
        parts_changed || plugs_changed
    }

    /// Sets the effective character opacity (ENT-081) for subsequent ground shadows.
    pub fn set_shadow_opacity(&mut self, opacity: f32) {
        self.shadow_opacity = opacity;
    }

    pub fn outfit_effects(&self) -> Option<&[OutfitEffectPlug]> {
        self.outfit_effects.as_deref()
    }

    /// Whether a standalone scene needs to prepare equipped effect plugs or weapon glows.
    pub fn has_equipped_effects(&self) -> bool {
        self.outfit_effects().is_some_and(|plugs| !plugs.is_empty())
            || self.glow_specs().next().is_some()
            || self.plug_effects().next().is_some()
    }

    pub(crate) fn plug_effects(&self) -> impl Iterator<Item = (std::num::NonZeroU32, u16, [f32; 3])> {
        self.plugs.iter().filter_map(|(_, plug)| {
            let plug = plug.as_ref()?;
            let (effect, offset) = plug.attached_effect?;
            Some((effect, u16::try_from(plug.joint).ok()?, offset))
        })
    }

    pub(crate) fn glow_specs(&self) -> impl Iterator<Item = (WeaponVisuals, Option<&GlowMesh>)> {
        self.plugs.iter().filter_map(|(_, plug)| {
            let plug = plug.as_ref()?;
            plug.visuals
                .glow_effect
                .map(|_| (plug.visuals, plug.glow_mesh.as_ref()))
        })
    }

    /// Whether a weapon glow is attached to one of the character's plugs.
    #[cfg(test)]
    #[cfg(feature = "gpu")]
    pub(crate) fn has_attached_glow(&self) -> bool {
        self.plugs
            .iter()
            .any(|(_, plug)| plug.as_ref().is_some_and(|plug| plug.glow.is_some()))
    }

    /// The clocks of the effects the character's attached effect plugs show, in attachment order: empty while
    /// none is attached.
    #[must_use]
    pub fn effect_plug_clocks(&self) -> Vec<f32> {
        self.world_effect
            .iter()
            .flat_map(|effect| &effect.plugs)
            .flat_map(|plug| plug.instances().map(|instance| instance.clock()))
            .collect()
    }

    /// Attaches the character's effect plugs, plug effects and weapon glows to `effects`, once. In a hosted scene
    /// whose loads for them are still running (ENG-067) it attaches nothing yet, and the scene's settle step calls
    /// it again each frame; there a failure is reported once and not tried again.
    pub fn attach_world_effect(&mut self, effects: &mut crate::scene::WorldEffects) -> Result<()> {
        if self
            .effect_owner
            .as_ref()
            .is_some_and(|old| Arc::ptr_eq(old, &effects.owner))
        {
            return Ok(());
        }
        if !effects.character_ready(self) {
            return Ok(());
        }
        let attached = self.attach_ready_world_effect(effects);
        if attached.is_err() && effects.is_hosted() {
            self.effect_owner = Some(Arc::clone(&effects.owner));
        }
        attached
    }

    fn attach_ready_world_effect(&mut self, effects: &mut crate::scene::WorldEffects) -> Result<()> {
        let mut plugs = effects.attach_character(self.id.as_str(), self.outfit_effects.as_deref())?;
        for (effect, joint, offset) in self.plug_effects() {
            if let Some(attachment) = effects.attach_plug_effect(effect, joint, offset)? {
                plugs.push(attachment);
            }
        }
        self.world_effect = (!plugs.is_empty()).then(|| CharacterEffect {
            plugs,
            joints: Vec::new(),
            placement: Mat4::IDENTITY,
            moving: false,
            drawn: false,
            last_position: None,
        });
        for (_, plug) in &mut self.plugs {
            if let Some(plug) = plug
                && plug.visuals.glow_effect.is_some()
            {
                let (glow, colour) = effects.attach_glow(plug.visuals, plug.glow_mesh.as_ref())?;
                plug.glow = glow;
                if let Some(descriptor) = plug.attachment.descriptor_mut()
                    && let Some(trail) = &mut descriptor.trail
                {
                    trail.colour = colour.unwrap_or(trail.colour);
                }
            }
        }
        self.effect_owner = Some(Arc::clone(&effects.owner));
        Ok(())
    }

    pub fn sample_capture_effect_pose(
        &mut self,
        request: Option<PoseRequest>,
        placement: Placement,
    ) -> Result<()> {
        if self.world_effect.is_none()
            && !self
                .plugs
                .iter()
                .any(|(_, plug)| plug.as_ref().is_some_and(|plug| plug.glow.is_some()))
        {
            return Ok(());
        }
        let mut placement = placement;
        placement.scale *= Vec3::from(self.descriptor.scale);
        let source = self.animation.borrow_owner();
        let bind;
        let rest;
        let mut posed;
        let (joints, clip) = match request {
            Some(PoseRequest::Bind) => {
                bind = bind_matrices(&source.skeleton)?;
                (bind.as_slice(), None)
            }
            Some(PoseRequest::Rest) => {
                rest = Pose::rest(&source.skeleton);
                (rest.joint_matrices(), None)
            }
            Some(PoseRequest::Frame { clip, frame }) => {
                posed = source.runtime()?;
                posed.start_main(
                    clip,
                    StartOptions {
                        blend_time: Some(0.0),
                        ..Default::default()
                    },
                )?;
                posed.advance(Playback::PoseAt(frame))?;
                (posed.pose().joint_matrices(), Some(clip))
            }
            _ => {
                return self.animation.with_dependent_mut(|source, animation| {
                    let clip = animation.main().clip;
                    let joints = animation.pose().joint_matrices();
                    set_effect_pose(
                        source,
                        Some(clip),
                        placement,
                        joints,
                        self.world_effect.as_mut(),
                        &mut self.plugs,
                    );
                    set_effects_drawn(joints.len(), true, self.world_effect.as_mut(), &mut self.plugs);
                    Ok(())
                });
            }
        };
        set_effect_pose(
            source,
            clip,
            placement,
            joints,
            self.world_effect.as_mut(),
            &mut self.plugs,
        );
        set_effects_drawn(joints.len(), true, self.world_effect.as_mut(), &mut self.plugs);
        Ok(())
    }

    /// ANI-050 (Q-1642) for a live entity: takes the pose its update has just advanced to, at `placement`, for its
    /// effect attachments and weapon glows, so that they advance at this frame's pose in the effect step (F6.5). The
    /// draw then only marks them drawn or not.
    pub fn take_effect_pose(&mut self, placement: Placement) -> Result<()> {
        if self.world_effect.is_none()
            && !self
                .plugs
                .iter()
                .any(|(_, plug)| plug.as_ref().is_some_and(|plug| plug.glow.is_some()))
        {
            return Ok(());
        }
        let mut placement = placement;
        placement.scale *= Vec3::from(self.descriptor.scale);
        self.animation.with_dependent_mut(|source, animation| {
            set_effect_pose(
                source,
                Some(animation.main().clip),
                placement,
                animation.pose().joint_matrices(),
                self.world_effect.as_mut(),
                &mut self.plugs,
            );
        });
        Ok(())
    }

    /// How many random words each instance of the character's attached effect plugs has drawn, in attachment order.
    #[cfg(test)]
    #[cfg(feature = "gpu")]
    pub(crate) fn effect_plug_random_draws(&self) -> Vec<u64> {
        self.world_effect
            .iter()
            .flat_map(|effect| &effect.plugs)
            .flat_map(|plug| plug.instances().map(|instance| instance.random_draws()))
            .collect()
    }

    /// Where the character's effect attachments follow it: the placement of the pose they last took, if it has any.
    pub fn effect_pose(&self) -> Option<Mat4> {
        self.world_effect.as_ref().map(|effect| effect.placement)
    }

    /// The position of each started effect attachment instance, in plug order.
    pub fn effect_plug_positions(&self) -> Vec<Vec3> {
        self.world_effect
            .iter()
            .flat_map(|effect| &effect.plugs)
            .flat_map(|plug| plug.instances().map(|instance| instance.placement.position))
            .collect()
    }

    /// The draw pass's rebuild of the draw data of the character's effect attachments and weapon glows, where their
    /// last update left them (ENG-012, Q-1642): no time passes, nothing is placed again and nothing starts.
    pub fn refresh_effects(&mut self, frame: EffectFrame<'_>) {
        for effect in self.world_effect.iter_mut().chain(&mut self.retiring_effects) {
            for plug in &mut effect.plugs {
                plug.refresh(frame);
            }
        }
        for (glow, _) in &mut self.retiring_glows {
            glow.refresh(frame);
        }
        for (_, plug) in &mut self.plugs {
            if let Some(plug) = plug
                && let Some(glow) = &mut plug.glow
            {
                glow.refresh(frame);
            }
        }
    }

    pub fn advance_effects(&mut self, dt: f32, frame: EffectFrame<'_>) {
        for effect in self.world_effect.iter_mut().chain(&mut self.retiring_effects) {
            for plug in &mut effect.plugs {
                plug.update(dt, frame, effect.placement, &effect.joints);
            }
        }
        let alive = |instance: &cs_world::effects::instance::Instance| {
            instance.life() != cs_world::effects::instance::InstanceLife::Dead
        };
        self.retiring_effects
            .retain(|effect| effect.plugs.iter().any(|plug| plug.instances().any(alive)));
        self.retiring_glows.retain_mut(|(glow, placement)| {
            glow.update(dt, frame, *placement);
            alive(glow.skin()) || glow.tails().iter().any(alive)
        });
        for (_, plug) in &mut self.plugs {
            if let Some(plug) = plug
                && let Some(glow) = &mut plug.glow
            {
                glow.update(dt, frame, plug.world_from_plug);
            }
        }
    }

    pub fn live_effect_instances(&self) -> usize {
        let attached = self
            .world_effect
            .iter()
            .chain(&self.retiring_effects)
            .flat_map(|effect| &effect.plugs)
            .flat_map(EffectPlugInstance::instances);
        let glows = self
            .plugs
            .iter()
            .filter_map(|(_, plug)| plug.as_ref()?.glow.as_ref())
            .chain(self.retiring_glows.iter().map(|(glow, _)| glow))
            .flat_map(|glow| std::iter::once(glow.skin()).chain(glow.tails()));
        attached
            .chain(glows)
            .filter(|instance| instance.life() != cs_world::effects::instance::InstanceLife::Dead)
            .count()
    }

    pub fn draw_effects(&self, frame: EffectFrame<'_>, settings: EffectSettings, sink: &mut Vec<Primitive>) {
        if let Some(effect) = &self.world_effect
            && effect.drawn
        {
            for plug in &effect.plugs {
                plug.draw(frame, effect.moving, settings, sink);
            }
        }
        if self.entity_effects_visible {
            for effect in &self.retiring_effects {
                for plug in &effect.plugs {
                    plug.draw(frame, effect.moving, settings, sink);
                }
            }
            for (glow, _) in &self.retiring_glows {
                glow.draw(frame, true, settings, sink);
            }
        }
        for (_, plug) in &self.plugs {
            if let Some(plug) = plug
                && let Some(glow) = &plug.glow
            {
                glow.draw(frame, plug.drawn, settings, sink);
            }
        }
    }

    pub fn check(&self) -> Result<()> {
        for (_, part) in self.parts.list() {
            if let Some(part) = part {
                part.check()?;
            }
        }
        for (_, plug) in &self.plugs {
            if let Some(plug) = plug {
                plug.check()?;
            }
        }
        if let Some(part) = &self.collision {
            part.check()?;
        }
        Ok(())
    }

    /// After a streamed build ([`Self::build_outfit`]): `None` while any part's, plug's or wear overlay's texture or
    /// plug mesh is still loading; then the asset IDs of the parts (the collision part included) and plugs whose
    /// textures or mesh failed, empty when every piece is ready.
    pub fn failed_pieces(&self) -> Option<std::collections::BTreeSet<String>> {
        let collision_loading = self
            .collision
            .as_ref()
            .is_some_and(|part| part.textures.iter().any(Textures::loading));
        if self.entity_assets_loading() || collision_loading {
            return None;
        }
        let parts = self
            .parts
            .list()
            .filter_map(|(_, part)| part)
            .chain(&self.collision);
        let failed_parts = parts
            .filter(|part| part.check().is_err())
            .map(|part| part.id.to_string());
        let failed_plugs = self
            .plugs
            .iter()
            .filter_map(|(_, plug)| plug.as_ref())
            .filter(|plug| !plug.ready())
            .map(|plug| plug.id.clone());
        Some(failed_parts.chain(failed_plugs).collect())
    }

    /// [`Self::apply`]'s part change from what an [`OutfitReader`] read on a pool task (ENG-041, ENG-071): the part
    /// `id` (or none) in `slot`, built from `reads` without reading the release or waiting for its textures, which
    /// stream in with stand-ins until uploaded ([`Self::failed_pieces`] tells whether they failed).
    pub fn set_part(
        &mut self,
        assets: &mut Assets,
        slot: &str,
        id: Option<AssetId>,
        reads: &OutfitReads,
    ) -> Result<()> {
        let source = self.animation.borrow_owner();
        self.parts.set(slot, || {
            let Some(id) = id else { return Ok(None) };
            Ok(Some(Part::load(assets, &reads.0, id, &source.skeleton)?))
        })?;
        self.bounds = character_bounds(&source.skeleton, &self.parts, self.descriptor.scale)?;
        Ok(())
    }

    pub fn bounds(&self) -> Aabb {
        self.bounds
    }

    pub fn locomotion(&mut self, clip: usize, once: bool) -> Result<()> {
        self.animation
            .with_dependent_mut(|_, animation| animation.start_locomotion(clip, once))?;
        Ok(())
    }

    pub fn locomotion_finished(&self) -> bool {
        let main = self.animation.borrow_dependent().main();
        self.clips()
            .get(main.clip)
            .is_none_or(|clip| main.frame >= clip.end)
    }

    pub fn motion_dimensions(&self) -> (f32, f32) {
        let skeleton = &self.animation.borrow_owner().skeleton;
        let y = self.descriptor.scale[1];
        (skeleton.height(y), skeleton.radius() * y)
    }

    pub fn motion_height(&self, look_height: Option<f32>) -> f32 {
        let [_, y, _] = self.descriptor.scale;
        look_height.map_or_else(|| self.motion_dimensions().0, |height| height * y)
    }

    pub(crate) fn joint_world_position(&mut self, placement: Placement, joint: usize) -> Option<Vec3> {
        let mut placement = placement;
        placement.scale *= Vec3::from(self.descriptor.scale);
        self.animation.with_dependent_mut(|_, animation| {
            let matrix = animation.pose().joint_matrices().get(joint)?;
            Some(placement.matrix().transform_point3(matrix.w_axis.truncate()))
        })
    }

    pub fn root_height(&mut self) -> Option<f32> {
        let scale = self.descriptor.scale[1];
        self.model_root_height().map(|height| height * scale)
    }

    pub(crate) fn model_root_height(&mut self) -> Option<f32> {
        self.animation.with_dependent_mut(|_, animation| {
            animation
                .pose()
                .joint_matrices()
                .first()
                .map(|root| root.w_axis.y)
        })
    }

    pub fn benchmark_draw_distance(&self, assets: &Assets, fov: f32) -> f32 {
        let thresholds = self.descriptor.lod.as_ref().unwrap_or(&assets.profile.lod);
        let upper = thresholds
            .rows()
            .first()
            .into_iter()
            .flatten()
            .enumerate()
            .filter(|(lod, _)| {
                self.parts
                    .list()
                    .filter_map(|(_, part)| part)
                    .any(|part| lod::part_primitives(&part.asset.source, *lod).next().is_some())
            })
            .map(|(_, &threshold)| threshold)
            .fold(0.0_f32, f32::max);
        let radius = self.animation.borrow_owner().skeleton.radius();
        let [x, _, z] = self.descriptor.scale;
        upper * x.max(z) * radius / fov
    }

    pub fn clips(&self) -> &ClipTable {
        &self.animation.borrow_owner().clips
    }

    pub fn main(&self) -> usize {
        self.animation.borrow_dependent().main().clip
    }

    /// The main controller's frame and completed loops, for diagnostics.
    pub fn main_frame(&self) -> (f32, u64) {
        let main = self.animation.borrow_dependent().main();
        (main.frame, main.loop_count)
    }

    pub fn upper(&self) -> Option<usize> {
        self.animation.borrow_dependent().upper().map(|c| c.clip)
    }

    pub fn has_upper(&self) -> bool {
        self.animation.borrow_owner().layers.upper.is_some()
    }

    /// Whether the interactive animation is advancing.
    pub fn playing(&self) -> bool {
        self.playback.playing
    }

    /// Playback speed multiplier.
    pub fn speed(&self) -> f32 {
        self.playback.speed
    }

    /// Whether to use the authored loop or hold after one play.
    pub fn loop_mode(&self) -> LoopMode {
        self.playback.mode
    }

    /// Explicit LOD selected by the caller, if any.
    pub fn lod_override(&self) -> Option<usize> {
        self.lod.index()
    }

    pub fn frame(&self) -> f32 {
        self.playback.frame(self.animation.borrow_dependent())
    }

    pub fn part_slots(&self) -> impl Iterator<Item = (&str, Option<&AssetId>)> {
        self.parts
            .list()
            .map(|(slot, part)| (slot, part.map(|part| &part.id)))
    }

    /// The plug in `slot`, when one is attached: its trail colour (CHR-032, FXR-086; `None` for a plug without a
    /// trail) and whether a weapon glow is attached to it (FXR-085).
    pub fn plug_glow(&self, slot: &str) -> Option<(Option<[u8; 4]>, bool)> {
        let plug = self
            .plugs
            .iter()
            .find(|(name, _)| name.as_str() == slot)?
            .1
            .as_ref()?;
        let trail = plug
            .attachment
            .descriptor()
            .and_then(|descriptor| descriptor.trail.as_ref())
            .map(|trail| trail.colour);
        Some((trail, plug.glow.is_some()))
    }

    pub fn plug_slots(&self) -> impl Iterator<Item = (&str, Option<(&str, bool)>)> {
        self.plugs.iter().map(|(slot, plug)| {
            (
                slot.as_str(),
                plug.as_ref().map(|plug| (plug.id.as_str(), plug.enabled)),
            )
        })
    }

    pub fn seconds_per_frame(&self) -> f32 {
        self.animation.borrow_owner().timeline.frame_rate().recip()
    }

    pub fn apply(&mut self, assets: &mut Assets, action: CharacterAction) -> Result<()> {
        let source = self.animation.borrow_owner();
        match action {
            CharacterAction::PlayPause => self.playback.playing = !self.playback.playing,
            CharacterAction::Speed(speed) => self.playback.speed = speed,
            CharacterAction::Clip(index) => self
                .animation
                .with_dependent_mut(|_, animation| self.playback.select(animation, index))?,
            CharacterAction::Upper(index) => self.animation.with_dependent_mut(|source, animation| {
                self.playback.start_upper(animation, &source.clips, index)
            })?,
            CharacterAction::StopUpper => {
                self.animation
                    .with_dependent_mut(|_, animation| self.playback.restart_here(animation))?;
            }
            CharacterAction::Scrub(frame) => {
                let clip = source.clips.get(self.main()).ok_or("selected clip is missing")?;
                self.playback.scrub(clip, frame);
            }
            CharacterAction::Loop(mode) => self
                .animation
                .with_dependent_mut(|_, animation| self.playback.set_mode(animation, mode))?,
            CharacterAction::Part { slot, id } => {
                self.parts.set(&slot, || {
                    let Some(id) = id else { return Ok(None) };
                    let reads = PieceReads::in_place(assets.reader(), assets.profile.speed);
                    let part = Part::load(assets, &reads, id, &source.skeleton)?;
                    assets.textures.finish_pending(LOAD_TIMEOUT)?;
                    part.check()?;
                    Ok(Some(part))
                })?;
                self.bounds = character_bounds(&source.skeleton, &self.parts, self.descriptor.scale)?;
            }
            CharacterAction::Plug { slot, enabled } => {
                let plug = self
                    .plugs
                    .iter_mut()
                    .find(|(name, _)| name == &slot)
                    .and_then(|(_, plug)| plug.as_mut())
                    .ok_or_else(|| format!("no plug in {slot}"))?;
                plug.enabled = enabled;
            }
            CharacterAction::Lod(index) => self.lod.set(index)?,
        }
        Ok(())
    }

    pub fn capture_pose(
        &mut self,
        clip: Option<&ClipRef>,
        frame: Option<f32>,
        seconds: f32,
        play: Option<Play>,
    ) -> Result<PoseRequest> {
        let (clip, frame) = capture_pose(self.clips(), clip, frame, seconds)?;
        if let Some(play) = play
            && self.animation.with_dependent_mut(|source, runtime| {
                start_capture_playback(runtime, &source.clips, clip, frame, play, source.normal_speed)
            })?
        {
            return Ok(PoseRequest::CapturePlayback);
        }
        Ok(PoseRequest::Frame { clip, frame })
    }

    /// T-MESH-06 (CHR-031 after MESH-004): every enabled mesh plug's full-detail vertex positions in world space,
    /// posed at `clip` and `frame` as a capture frame poses the character, through the matrix the plug draw uses.
    pub fn plug_positions(
        &self,
        placement: Placement,
        clip: Option<&ClipRef>,
        frame: Option<f32>,
    ) -> Result<Vec<(String, Vec<Vec3>)>> {
        let source = self.animation.borrow_owner();
        let (clip, frame) = capture_pose(&source.clips, clip, frame, 0.0)?;
        let mut animation = source.runtime()?;
        animation.start_main(
            clip,
            StartOptions {
                blend_time: Some(0.0),
                ..Default::default()
            },
        )?;
        animation.advance(Playback::PoseAt(frame))?;
        let joints = animation.pose().joint_matrices();
        let mut placement = placement;
        placement.scale *= Vec3::from(self.descriptor.scale);
        let model = placement.matrix();
        let mut plugs = Vec::new();
        for (slot, plug) in &self.plugs {
            if let Some(plug) = plug.as_ref().filter(|plug| plug.enabled)
                && let Attachment::Mesh(mesh) = &plug.attachment
                && let Some(joint) = joints.get(plug.joint)
            {
                let matrix = mesh.gpu.model(&mesh.descriptor, joint, &model);
                let positions = mesh
                    .source
                    .meshes()
                    .first()
                    .into_iter()
                    .flat_map(|mesh| &mesh.primitives)
                    .flat_map(|primitive| &primitive.positions)
                    .map(|&position| matrix.transform_point3(position.into()))
                    .collect();
                plugs.push((slot.clone(), positions));
            }
        }
        Ok(plugs)
    }

    pub(crate) fn start_scene_clip(&mut self, clip: usize, options: StartOptions) -> Result<()> {
        self.animation
            .with_dependent_mut(|_, animation| animation.start_main(clip, options))?;
        Ok(())
    }

    #[cfg(test)]
    #[cfg(feature = "gpu")]
    pub(crate) fn scene_plug_joint(&self, slot: &str) -> Option<usize> {
        self.plugs
            .iter()
            .find(|(name, _)| name == slot)?
            .1
            .as_ref()
            .map(|plug| plug.joint)
    }

    pub(crate) fn scene_clip_ended(&self) -> bool {
        self.animation.borrow_dependent().main().has_ended()
    }

    /// Advances a live controller even when the scene will skip drawing its character.
    pub fn advance_locomotion(&mut self, seconds: f32, speed: f32) -> Result<()> {
        self.playback.speed = speed;
        self.animation
            .with_dependent_mut(|source, runtime| self.playback.advance(runtime, &source.clips, seconds))?;
        self.tick_skeletal_plugs(self.plug_seconds(seconds))
    }

    pub fn step_capture(&mut self, seconds: f32) -> Result<()> {
        self.animation
            .with_dependent_mut(|_, runtime| step_capture(runtime, seconds))?;
        self.tick_skeletal_plugs(seconds)
    }

    pub(super) fn can_draw(&self, assets: &Assets, view: &View, mut placement: Placement) -> bool {
        placement.scale *= Vec3::from(self.descriptor.scale);
        self.draw_lod(assets, view, placement).is_some()
    }

    fn lod_input(&self, view: &View, placement: Placement) -> LodInput {
        LodInput {
            vertical_fov: view.fov,
            distance: view.camera.eye.distance(placement.position),
            horizontal_scale: placement.scale.x.abs().max(placement.scale.z.abs()),
            radius: self.animation.borrow_owner().skeleton.radius(),
        }
    }

    pub(super) fn draw_lod(
        &self,
        assets: &Assets,
        view: &View,
        placement: Placement,
    ) -> Option<LodSelection> {
        let input = self.lod_input(view, placement);
        let settings = assets.profile.visibility;
        let (automatic, visible) = match self.lod_rule.pass(view.nearby_characters, view.reduced_detail) {
            Some(pass) => (
                lod::select_lod(&self.descriptor, &assets.profile.lod, &view.crowding, pass, input),
                visible(view.camera, placement.position, input.radius, settings),
            ),
            None => (
                Some(LodSelection { index: 0, value: 0.0 }),
                in_frustum(view.camera, placement.position, input.radius, settings),
            ),
        };
        self.lod.select(automatic, visible, view.full_detail)
    }

    /// ANI-050 (Q-1642), CHR-040 to CHR-042: the update step's cloak simulation. Chooses the update LOD from this
    /// frame's view (row 0 of CHR-051, after culling) and advances each enabled cloak by one frame of `elapsed` at
    /// that LOD, with the character's facing and movement state. From then on the draw only draws the cloak, at the
    /// draw's own LOD (its crowding row and detail setting): the grid that LOD lists, over the simulated vertices.
    /// Returns the update LOD; a culled character (None) simulates nothing.
    ///
    /// # Errors
    /// Returns an error when a cloak's frame is invalid or its step gives a non-finite result.
    pub fn update_cloak(
        &mut self,
        assets: &Assets,
        view: &View,
        placement: Placement,
        movement: Movement,
        elapsed: Duration,
    ) -> Result<Option<usize>> {
        self.cloak_in_update = true;
        let lod = self.update_lod(assets, view, placement);
        if !self.cloaks {
            return Ok(lod);
        }
        let frame = CloakFrame {
            lod,
            seconds: elapsed.as_secs_f32(),
            facing: placement.heading,
            movement,
        };
        for (_, plug) in &mut self.plugs {
            if let Some(plug) = plug
                && plug.enabled
                && let Attachment::Cloak(cloak) = &mut plug.attachment
            {
                let random = &mut plug.cloak_random;
                cloak.with_dependent_mut(|_, simulation| -> Result<()> {
                    simulation.advance(frame, &mut || random.word64())?;
                    Ok(())
                })?;
            }
        }
        Ok(lod)
    }

    /// Leaves the cloak to the update step from now on, so that a draw that only prepares draw data (ENG-012's F9)
    /// never simulates it, even for a character no update step has reached yet.
    pub(crate) fn hold_cloak(&mut self) {
        self.cloak_in_update = true;
    }

    /// ENG-013, ANI-050: the update step of a host that ticks a preview character itself (`cs-viewer` at F6), for a
    /// character no entity update reaches. Advances the animation controllers and the pulse clock (ITM-087) by
    /// `elapsed`, then simulates the cloak once at the update LOD (`update_cloak`). A preview character has no
    /// movement state; its cloak moves as a walking character's. From then on the draw only poses and draws it.
    /// Returns the update LOD; a culled character (None) simulates no cloak.
    ///
    /// # Errors
    /// Returns an error when the controllers cannot advance or a cloak's step fails.
    pub fn update_preview(
        &mut self,
        assets: &Assets,
        view: &View,
        placement: Placement,
        elapsed: Duration,
    ) -> Result<Option<usize>> {
        let seconds = elapsed.as_secs_f32();
        self.animation
            .with_dependent_mut(|source, runtime| self.playback.advance(runtime, &source.clips, seconds))?;
        self.tick_skeletal_plugs(self.plug_seconds(seconds))?;
        self.update_staged(assets, view, placement, elapsed)
    }

    /// ENG-012 (Q-1655), ANI-050: the update step of a scene that places a character and steps its clips itself
    /// (the character-selection scene, whose screen steps the slot and creation clips at F6): advances the pulse
    /// clock (ITM-087) by `elapsed`, then simulates the cloak once at the update LOD (`update_cloak`), with the
    /// character's facing. Such a character has no movement state; its cloak moves as a walking character's, as a
    /// preview's does. From then on the draw only poses and draws it. Returns the update LOD; a culled character
    /// (None) simulates no cloak.
    ///
    /// # Errors
    /// Returns an error when a cloak's step fails.
    pub fn update_staged(
        &mut self,
        assets: &Assets,
        view: &View,
        placement: Placement,
        elapsed: Duration,
    ) -> Result<Option<usize>> {
        self.hold_preview();
        self.pulse
            .advance(elapsed.as_secs_f32(), assets.profile.items.emissive_timing());
        self.update_cloak(assets, view, placement, Movement::Walk, elapsed)
    }

    /// Leaves the controllers, the pulse clock and the cloak to the host's update step (`update_preview` or
    /// `update_staged`) from now on, so that a draw advances none of them, even before that step has first reached
    /// the character.
    pub fn hold_preview(&mut self) {
        self.preview_in_update = true;
        self.cloak_in_update = true;
    }

    /// Each cloak's simulated vertex positions, in plug order.
    #[must_use]
    pub fn cloak_positions(&self) -> Vec<Vec<[f32; 3]>> {
        self.plugs
            .iter()
            .filter_map(|(_, plug)| match &plug.as_ref()?.attachment {
                Attachment::Cloak(cloak) => Some(cloak.borrow_dependent().positions().to_vec()),
                _ => None,
            })
            .collect()
    }

    /// Each cloak's simulation generator (ENG-100's cloak stream), in plug order.
    #[cfg(test)]
    #[cfg(feature = "gpu")]
    pub(crate) fn cloak_randoms(&self) -> Vec<Pcg32> {
        self.plugs
            .iter()
            .filter_map(|(_, plug)| {
                let plug = plug.as_ref()?;
                matches!(plug.attachment, Attachment::Cloak(_)).then(|| plug.cloak_random.clone())
            })
            .collect()
    }

    /// The update step's LOD (row 0 of CHR-051) after its culling, for ENT-110's crowding sum.
    pub(super) fn update_lod(&self, assets: &Assets, view: &View, mut placement: Placement) -> Option<usize> {
        placement.scale *= Vec3::from(self.descriptor.scale);
        let input = self.lod_input(view, placement);
        visible(
            view.camera,
            placement.position,
            input.radius,
            assets.profile.visibility,
        )
        .then(|| lod::select_lod(&self.descriptor, &assets.profile.lod, &[], LodPass::Update, input))
        .flatten()
        .map(|lod| lod.index)
    }

    pub(super) fn prepare(
        &mut self,
        assets: &Assets,
        drawer: &CharacterDrawer,
        view: &View,
        placement: Placement,
        request: Option<PoseRequest>,
        draw: CharacterDrawContext<'_, '_>,
    ) -> Result<Vec<CharacterFrameDraw>> {
        let CharacterDrawContext {
            lines,
            bench,
            shadow,
            force_visible,
        } = draw;
        let cpu = bench.as_ref().map(|bench| bench.cpu);
        let span = CpuStage::CharacterLod.start(cpu);
        // ITM-087 (Q-1625): an entity's pulse clock runs in the entity update step, drawn or not
        // (`advance_entity_pulse`), and a ticked preview's or scene character's in its host's (`update_preview`,
        // `update_staged`); a preview character with no update step runs it as it draws.
        if !self.live_entity && !self.preview_in_update {
            self.pulse
                .advance(view.elapsed.as_secs_f32(), assets.profile.items.emissive_timing());
        }
        let mut placement = placement;
        placement.scale *= Vec3::from(self.descriptor.scale);
        // ANI-050: a preview with no update step advances as it draws, and its skeletal plugs with it (CHR-035); a
        // ticked preview's controllers advanced in its host's update (`update_preview`).
        if !self.preview_in_update
            && request.is_none()
            && bench.as_ref().is_none_or(|bench| bench.pose.is_none())
        {
            let seconds = view.elapsed.as_secs_f32();
            self.animation.with_dependent_mut(|source, animation| {
                self.playback.advance(animation, &source.clips, seconds)
            })?;
            self.tick_skeletal_plugs(self.plug_seconds(seconds))?;
        }
        let source = self.animation.borrow_owner();
        let draw_lod = self
            .draw_lod(assets, view, placement)
            .or_else(|| force_visible.then_some(LodSelection { index: 0, value: 0.0 }));
        self.pick_lod = draw_lod.map(|lod| lod.index);
        drop(span);
        let shadow = shadow
            .filter(|_| !self.placeholder && !self.bundle)
            .and_then(|(scene, batch)| {
                let drawn = draw_lod?;
                let shadow_opacity = scene.settings.caster_opacity(self.shadow_opacity)?;
                let ground = (scene.ground)(placement.position)?;
                let skeleton = &source.skeleton;
                let (height, radius) = self.shadow_dimensions.map_or_else(
                    || {
                        (
                            skeleton.height(placement.scale.y.abs()),
                            skeleton.radius() * placement.scale.y.abs(),
                        )
                    },
                    |dimensions| {
                        let scale = placement.scale.y.abs() / dimensions.scale[1];
                        (dimensions.height * scale, dimensions.radius * scale)
                    },
                );
                let projection = ShadowProjection::new(
                    scene.settings,
                    ShadowCaster {
                        drawn_lod: Some(drawn.index),
                        position: placement.position,
                        height,
                        radius,
                        ground,
                        opacity: shadow_opacity,
                        sun_angle: scene.sun_angle,
                    },
                )?;
                let thresholds = self.descriptor.lod.as_ref().unwrap_or(&assets.profile.lod).rows();
                let row = thresholds
                    .get(usize::from(view.reduced_detail))
                    .or_else(|| thresholds.last());
                // CHR-051 selects the first threshold above v. Move v across the intervening
                // thresholds for progressive plugs when the shadow uses a coarser character LOD.
                let value = if projection.lod() == drawn.index {
                    drawn.value
                } else {
                    row.into_iter()
                        .flatten()
                        .take(projection.lod())
                        .copied()
                        .fold(drawn.value, f32::max)
                };
                let lod = LodSelection {
                    index: projection.lod(),
                    value,
                };
                Some(CharacterShadow {
                    projection,
                    lod,
                    batch,
                    casters: Vec::new(),
                })
            });
        let item = CharacterFrame {
            view,
            assets,
            drawer,
            placement,
            draw_lod,
            shadow,
            parts: &mut self.parts,
            plugs: &mut self.plugs,
            collision: self.collision.as_ref(),
            cloaks: self.cloaks,
            trails: self.trails,
            opacity: self.entity_opacity,
            plug_opacity: self.plug_opacity,
            hide_hands: self.hide_hands,
            pulse: self.pulse,
            effects_visible: self.entity_effects_visible,
            effect_pose_taken: self.live_entity,
            cloak_in_update: self.cloak_in_update,
            world_effect: self.world_effect.as_mut(),
            lines,
            bench,
        };
        if let Some(pose) = item.bench.as_ref().and_then(|bench| bench.pose) {
            return item.draw(source, pose.pose, pose.trail_clip, None, Some(pose.main_clip));
        }
        match request {
            Some(PoseRequest::Bind) => item.bind(source),
            Some(PoseRequest::Rest) => item.draw(source, &Pose::rest(&source.skeleton), None, None, None),
            Some(PoseRequest::Frame { clip, frame }) => {
                let mut animation = source.runtime()?;
                animation.start_main(
                    clip,
                    StartOptions {
                        blend_time: Some(0.0),
                        ..Default::default()
                    },
                )?;
                animation.advance(Playback::PoseAt(frame))?;
                item.draw(
                    source,
                    animation.pose(),
                    source.clips.get(clip).map(|clip| (clip, frame)),
                    None,
                    Some(clip),
                )
            }
            Some(PoseRequest::CapturePlayback) => self.animation.with_dependent_mut(|source, animation| {
                let controller = *animation.main();
                item.draw(
                    source,
                    animation.pose(),
                    source
                        .clips
                        .get(controller.clip)
                        .map(|clip| (clip, controller.frame)),
                    None,
                    Some(controller.clip),
                )
            }),
            None => self.animation.with_dependent_mut(|source, animation| {
                let clip = animation.upper().unwrap_or(animation.main()).clip;
                let frame = self.playback.frame(animation);
                let main_clip = animation.main().clip;
                item.draw(
                    source,
                    animation.pose(),
                    source.clips.get(clip).map(|clip| (clip, frame)),
                    None,
                    Some(main_clip),
                )
            }),
        }
    }
}

fn capture_pose(
    table: &ClipTable,
    clip: Option<&ClipRef>,
    frame: Option<f32>,
    seconds: f32,
) -> Result<(usize, f32)> {
    let index = match clip {
        Some(ClipRef::Index(index)) => *index,
        Some(ClipRef::Name(name)) => table
            .index_of(name)
            .ok_or_else(|| format!("unknown clip {name}"))?,
        None => 0,
    };
    let clip = table
        .get(index)
        .ok_or_else(|| format!("clip index {index} is out of range"))?;
    let frame = frame.unwrap_or_else(|| (clip.start + seconds * clip.rate).min(clip.end.max(clip.start)));
    if !frame.is_finite() || !clip.contains(frame) {
        return Err(format!("frame {frame} is outside clip {index}").into());
    }
    Ok((index, frame))
}

fn start_capture_playback(
    runtime: &mut Animation<'_>,
    table: &ClipTable,
    index: usize,
    frame: f32,
    play: Play,
    speed: f32,
) -> Result<bool> {
    let clip = table
        .get(index)
        .ok_or_else(|| format!("clip index {index} is out of range"))?;
    if clip.rate == 0.0 {
        // The runtime's explicit pose can hold any frame in a stopped clip.
        return Ok(false);
    }
    runtime.start_main(
        index,
        StartOptions {
            force: true,
            blend_time: Some(0.0),
            once_and_hold: play == Play::Once,
            ..StartOptions::default()
        },
    )?;

    // The runtime starts at the authored clip start. Seek without sampling poses or keeping
    // events so the initial pose is fresh and wraps still use the original clip bounds.
    let rate = f64::from(clip.rate) * f64::from(speed);
    for _ in 0..4 {
        let current = f64::from(runtime.main().frame);
        if current == f64::from(frame) {
            runtime.advance(Playback::PoseAt(frame))?;
            runtime.pose();
            return Ok(true);
        }
        let mut seconds = ((f64::from(frame) - current) / rate).min(f64::from(f32::MAX)) as f32;
        if (current + f64::from(seconds) * rate) as f32 > frame {
            seconds = seconds.next_down();
        }
        runtime.advance(Playback::Step { seconds, speed: 1.0 })?;
        if f64::from(runtime.main().frame) <= current {
            break;
        }
    }
    Err(format!("could not initialize clip {index} at frame {frame}").into())
}

pub fn step_capture(runtime: &mut Animation<'_>, seconds: f32) -> Result<()> {
    runtime.advance(Playback::Step { seconds, speed: 1.0 })?;
    runtime.pose();
    Ok(())
}

pub(super) struct CharacterDrawContext<'a, 'frame> {
    pub force_visible: bool,
    pub lines: &'a mut Lines,
    pub bench: Option<BenchCharacter<'a, 'frame>>,
    pub shadow: Option<(&'a SceneShadows<'a>, &'a mut CharacterBatch<'frame>)>,
}

struct CharacterShadow<'a, 'frame> {
    projection: ShadowProjection,
    lod: LodSelection,
    batch: &'a mut CharacterBatch<'frame>,
    casters: Vec<CharacterDraw>,
}

impl CharacterShadow<'_, '_> {
    fn capture(&mut self, mut state: CharacterState<'_, '_>) -> Result<()> {
        let fill = self.projection.mask_fill();
        // Point coverage takes attachments at their drawn detail and parts at the shadow LOD.
        if fill == ShadowMaskFill::Triangles || !state.parts.is_empty() {
            state.lod = Some(self.lod);
        }
        state.lights = &[];
        self.casters.push(self.batch.prepare_silhouette(state, fill)?);
        Ok(())
    }
}

struct CharacterFrame<'a, 'frame> {
    view: &'a View,
    assets: &'a Assets,
    drawer: &'a CharacterDrawer,
    placement: Placement,
    draw_lod: Option<LodSelection>,
    shadow: Option<CharacterShadow<'a, 'frame>>,
    parts: &'a mut Slots<Part>,
    plugs: &'a mut [(String, Option<AttachmentSlot>)],
    collision: Option<&'a Part>,
    cloaks: bool,
    trails: bool,
    opacity: f32,
    plug_opacity: f32,
    hide_hands: bool,
    pulse: PulseClock,
    effects_visible: bool,
    /// A live entity's update took the effect pose (ANI-050): the draw leaves it.
    effect_pose_taken: bool,
    /// The update step simulates the cloak (ANI-050): the draw only draws it.
    cloak_in_update: bool,
    world_effect: Option<&'a mut CharacterEffect>,
    lines: &'a mut Lines,
    bench: Option<BenchCharacter<'a, 'frame>>,
}

#[derive(Debug)]
pub(super) enum CharacterFrameDraw {
    Character(CharacterDraw),
    FullPlug(MeshFrame),
    Shadow(Box<ShadowDraw>),
}

impl CharacterFrameDraw {
    pub fn submit<'a>(&'a self, frame: &mut ClassicFrame<'a>, view: &View) -> Result<()> {
        match self {
            Self::Character(draw) => Ok(draw.submit(frame)?),
            Self::FullPlug(mesh) => mesh.submit(frame, view, DrawKind::Character),
            Self::Shadow(shadow) => Ok(shadow.submit(frame)?),
        }
    }
}

impl CharacterFrame<'_, '_> {
    fn bind(self, source: &AnimationSource) -> Result<Vec<CharacterFrameDraw>> {
        // The drawer takes an animation Pose. An identity pose yields the exact identity
        // skinning palette for inverse(bind) × bind, including authored non-unit weight sums.
        // Attachments receive each authoritative bind joint matrix as their placement instead.
        let mut joints = source.skeleton.joints().to_vec();
        let bind_joints = bind_matrices(&source.skeleton)?;
        for joint in &mut joints {
            joint.rest = JointTransform::IDENTITY;
            joint.inverse_bind = Mat4::IDENTITY.to_cols_array();
        }
        let skeleton = Skeleton::new(joints)?;
        let timeline = Timeline::for_skeleton(
            &skeleton,
            source.timeline.frame_rate(),
            vec![cs_formats::character::Channel {
                node: 0,
                times: vec![0.0],
                keys: cs_formats::character::ChannelKeys::Translation(vec![[0.0; 3]]),
                keys_per_second: None,
            }],
        )?;
        let clips = ClipTable::new(vec![Clip::new("bind", 0.0, 0.0)])?;
        let mut animation =
            Animation::new(&skeleton, &timeline, &clips, 0, &Layers::default(), source.speed)?;
        self.draw(source, animation.pose(), None, Some(&bind_joints), None)
    }

    fn draw(
        self,
        source: &AnimationSource,
        pose: &Pose,
        trail_clip: Option<(&Clip, f32)>,
        bind_joints: Option<&[Mat4]>,
        main_clip: Option<usize>,
    ) -> Result<Vec<CharacterFrameDraw>> {
        let Self {
            view,
            assets,
            drawer,
            placement,
            draw_lod,
            mut shadow,
            parts,
            plugs,
            collision,
            cloaks,
            trails,
            opacity,
            plug_opacity,
            effects_visible,
            effect_pose_taken,
            cloak_in_update,
            hide_hands,
            pulse,
            world_effect,
            lines,
            bench,
        } = self;
        let cpu = bench.as_ref().map(|bench| bench.cpu);
        let span = CpuStage::CloakUpdate.start(cpu);
        let model = placement.matrix();
        let joints = bind_joints.unwrap_or_else(|| pose.joint_matrices());
        // ANI-050 (Q-1642): a live entity's update took this frame's pose (`take_effect_pose`); the draw only
        // marks its attachments drawn or not.
        let mut world_effect = world_effect;
        if !effect_pose_taken {
            set_effect_pose(
                source,
                main_clip,
                placement,
                joints,
                world_effect.as_deref_mut(),
                plugs,
            );
        }
        set_effects_drawn(
            joints.len(),
            draw_lod.is_some() && effects_visible,
            world_effect,
            plugs,
        );
        for (_, plug) in plugs.iter_mut() {
            if let Some(plug) = plug
                && plug.enabled
                && cloaks
                && !cloak_in_update
                && let Attachment::Cloak(cloak) = &mut plug.attachment
            {
                let frame = CloakFrame {
                    lod: draw_lod.map(|lod| lod.index),
                    seconds: view.elapsed.as_secs_f32(),
                    facing: placement.heading,
                    movement: Movement::Walk,
                };
                cloak.with_dependent_mut(|source, simulation| -> Result<()> {
                    if view.fixed {
                        *simulation = source.simulation()?;
                        if view.elapsed.is_zero() || bind_joints.is_some() {
                            return Ok(());
                        }
                        let mut random = plug.cloak_random.clone();
                        simulation.advance(frame, &mut || random.word64())?;
                    } else {
                        simulation.advance(frame, &mut || plug.cloak_random.word64())?;
                    }
                    Ok(())
                })?;
            }
        }
        drop(span);
        let Some(lod) = draw_lod else {
            return Ok(Vec::new());
        };
        let span = CpuStage::SkinPrepare.start(cpu);
        for part in parts.values_mut() {
            part.advance(view);
        }
        let mut parts_draw = Vec::new();
        let mut bounds = None;
        for (_, part) in parts.list() {
            if let Some(part) = part {
                if let Some(next) = part.debug(lod.index, pose.skin_matrices(), model, view, lines, false)? {
                    merge_bounds(&mut bounds, next);
                }
                parts_draw.push(PartDraw {
                    part: &part.asset.gpu,
                    textures: &part.views,
                    overlay: part.overlay(),
                    emissive: part.emissive.map(|row| item_emissive(pulse, row)),
                });
            }
        }
        if view.debug.collision
            && let Some(collision) = collision
            && let Some(next) = collision.debug(lod.index, pose.skin_matrices(), model, view, lines, true)?
        {
            merge_bounds(&mut bounds, next);
        }
        let body_state = || CharacterState {
            pose,
            lod: Some(lod),
            placement: model,
            parts: &parts_draw,
            plugs: &mut [],
            cloak: None,
            lights: &view.lights,
            mesh_settings: assets.profile.mesh,
        };
        let mut body = match bench {
            Some(bench) => bench.batch.prepare(body_state(), Some(bench.timer))?,
            None => drawer.prepare(body_state())?,
        };
        if let Some(shadow) = &mut shadow {
            shadow.capture(body_state())?;
        }
        if let Some(cpu) = cpu
            && body.skinned_vertices().len() != 0
        {
            cpu.count_skinned();
        }
        body.set_opacity(opacity);
        let mut draws = vec![CharacterFrameDraw::Character(body)];
        drop(span);
        let _span = CpuStage::AttachmentPrep.start(cpu);
        let mut cloak_draws = Vec::new();
        for (slot, plug) in plugs {
            if hide_hands && matches!(slot.as_str(), "right" | "left") {
                if let Some(plug) = plug {
                    plug.drawn = false;
                }
                continue;
            }
            let Some(plug) = plug.as_mut().filter(|p| p.enabled) else {
                continue;
            };
            let (joint, placement) = if let Some(joints) = bind_joints {
                let Some(matrix) = joints.get(plug.joint) else {
                    continue;
                };
                (0, model * *matrix)
            } else {
                (plug.joint, model)
            };
            // GST-114A (Q-2278): a full-detail shot draws a hand item once its mesh has loaded; until then the
            // character draws without it, as the streamed draw shows nothing of a mesh still loading.
            if view.full_detail
                && let Attachment::Mesh(mesh) = &plug.attachment
                && mesh.handle.asset().is_none()
            {
                plug.drawn = false;
                continue;
            }
            let views = plug.textures.views(view.elapsed, view.fixed);
            let emissive = plug.emissive.map(|row| item_emissive(pulse, row));
            let emblem = plug.cloak_emblem.as_mut().and_then(|(id, textures)| {
                let texture = match textures {
                    Some(textures) if textures.check().is_ok() => {
                        textures.views(view.elapsed, view.fixed).first
                    }
                    Some(_) => None,
                    None => assets.runtime_texture(id),
                };
                texture.map(|view| (id.as_str(), view))
            });
            match &mut plug.attachment {
                Attachment::Mesh(mesh) => {
                    let span = CpuStage::TrailSample.start(cpu);
                    let MeshAttachment {
                        descriptor,
                        gpu,
                        full,
                        source: mesh,
                        node,
                        ..
                    } = mesh.as_mut();
                    let Some(&joint_matrix) = pose.joint_matrices().get(joint) else {
                        continue;
                    };
                    let world = placement * joint_matrix * Mat4::from_cols_array(&descriptor.matrix());
                    let trail = trail_clip
                        .filter(|_| trails)
                        .and_then(|(clip, frame)| {
                            plug::trail_vertices(
                                descriptor,
                                joint,
                                clip,
                                frame,
                                TrailSettings::default(),
                                |frame, joint| {
                                    let local =
                                        timeline::sample_pose(&source.timeline, &source.skeleton, frame);
                                    source.skeleton.pose_matrices(&local).get(joint).copied()
                                },
                            )
                        })
                        .unwrap_or_default();
                    drop(span);
                    let _span = CpuStage::PlugPrep.start(cpu);
                    if (view.debug.wireframe || view.debug.normals || view.debug.bounds)
                        && let Some(mesh) = mesh.meshes().first()
                    {
                        // MESH-004: the debug views place the mesh's model-space positions like the draws.
                        let world = world * *node;
                        if view.debug.bounds {
                            merge_bounds(&mut bounds, transformed_bounds(mesh.bounds, world)?);
                        }
                        for primitive in &mesh.primitives {
                            let active = primitive.progressive.as_ref().map(|mesh| {
                                let mut state = mesh.lowest();
                                if view.full_detail {
                                    state.go_to(mesh, i64::MAX);
                                } else {
                                    state.set_detail(mesh, lod.value);
                                }
                                state
                            });
                            if view.debug.wireframe {
                                lines.wire(
                                    &primitive.positions,
                                    &primitive.indices,
                                    active.as_ref().map(|s| s.active_indices()),
                                    world,
                                    None,
                                );
                            }
                            if view.debug.normals
                                && let Some(normals) = &primitive.normals
                            {
                                let count = active
                                    .map_or(primitive.positions.len(), |state| state.vertex_count() as usize);
                                lines.normals(
                                    &primitive.positions,
                                    normals,
                                    world,
                                    count,
                                    view.normal_length,
                                );
                            }
                        }
                    }
                    if view.full_detail {
                        let mut material = std::borrow::Cow::Borrowed(&descriptor.material);
                        if let Some(emissive) = emissive {
                            emissive.apply(material.to_mut());
                        }
                        draws.push(CharacterFrameDraw::FullPlug(full.prepare(
                            &assets.gpu,
                            world,
                            &material,
                            &views,
                        )?));
                    }
                    let state = CharacterState {
                        pose,
                        lod: Some(lod),
                        placement,
                        parts: &[],
                        plugs: &mut [],
                        cloak: None,
                        lights: &view.lights,
                        mesh_settings: assets.profile.mesh,
                    };
                    let mut draw = drawer.prepare(CharacterState {
                        plugs: &mut [PlugDraw {
                            plug: descriptor,
                            joint,
                            mesh: (!view.full_detail).then_some(&mut *gpu),
                            textures: &views,
                            trail: &trail,
                            emissive,
                        }],
                        ..state
                    })?;
                    draw.set_opacity(plug_opacity);
                    draws.push(CharacterFrameDraw::Character(draw));
                    if let Some(shadow) = &mut shadow {
                        shadow.capture(CharacterState {
                            plugs: &mut [PlugDraw {
                                plug: descriptor,
                                joint,
                                mesh: Some(gpu),
                                textures: &views,
                                trail: &[],
                                emissive: None,
                            }],
                            ..state
                        })?;
                    }
                }
                Attachment::Skeletal(skeletal) => {
                    let _span = CpuStage::PlugPrep.start(cpu);
                    let Some(&joint_matrix) = pose.joint_matrices().get(joint) else {
                        continue;
                    };
                    let SkeletalAttachment {
                        descriptor,
                        animation,
                        parts,
                        scale,
                        ..
                    } = skeletal.as_mut();
                    // CHR-035: plug matrix × current joint matrix × placement, then the plug character's scale.
                    let world = Mat4::from_cols_array(&skeletal::inner_placement(
                        descriptor,
                        &joint_matrix.to_cols_array(),
                        &placement.to_cols_array(),
                        *scale,
                    ));
                    for part in parts.iter_mut() {
                        part.advance(view);
                    }
                    // The plug's glow (ITM-087) shades every part of the plug character.
                    let parts_draw: Vec<PartDraw<'_>> = parts
                        .iter()
                        .map(|part| PartDraw {
                            part: &part.asset.gpu,
                            textures: &part.views,
                            overlay: None,
                            emissive,
                        })
                        .collect();
                    animation.with_dependent_mut(|_, inner| -> Result<()> {
                        let inner_pose = inner.pose();
                        let state = || CharacterState {
                            pose: inner_pose,
                            lod: Some(lod),
                            placement: world,
                            parts: &parts_draw,
                            plugs: &mut [],
                            cloak: None,
                            lights: &view.lights,
                            mesh_settings: assets.profile.mesh,
                        };
                        let mut draw = drawer.prepare(state())?;
                        draw.set_opacity(plug_opacity);
                        draws.push(CharacterFrameDraw::Character(draw));
                        if let Some(shadow) = &mut shadow {
                            shadow.capture(state())?;
                        }
                        Ok(())
                    })?;
                    // CHR-032 on the wearer's joint, as for a mesh plug.
                    let trail = trail_clip
                        .filter(|_| trails)
                        .and_then(|(clip, frame)| {
                            plug::trail_vertices(
                                descriptor,
                                joint,
                                clip,
                                frame,
                                TrailSettings::default(),
                                |frame, joint| {
                                    let local =
                                        timeline::sample_pose(&source.timeline, &source.skeleton, frame);
                                    source.skeleton.pose_matrices(&local).get(joint).copied()
                                },
                            )
                        })
                        .unwrap_or_default();
                    if !trail.is_empty() {
                        let mut draw = drawer.prepare(CharacterState {
                            pose,
                            lod: Some(lod),
                            placement,
                            parts: &[],
                            plugs: &mut [PlugDraw {
                                plug: descriptor,
                                joint,
                                mesh: None,
                                textures: &views,
                                trail: &trail,
                                emissive: None,
                            }],
                            cloak: None,
                            lights: &view.lights,
                            mesh_settings: assets.profile.mesh,
                        })?;
                        draw.set_opacity(plug_opacity);
                        draws.push(CharacterFrameDraw::Character(draw));
                    }
                }
                Attachment::Cloak(cloak) if cloaks => {
                    let _span = CpuStage::CloakGeometry.start(cpu);
                    let source = cloak.borrow_owner();
                    let simulation = cloak.borrow_dependent();
                    if view.debug.bounds
                        && simulation.lod_grid(lod.index).is_some()
                        && let Some(next) = Bounds::of(simulation.positions())
                        && let Some(matrix) = pose.joint_matrices().get(joint)
                    {
                        let world = placement * *matrix * Mat4::from_cols_array(&source.plug.matrix());
                        merge_bounds(&mut bounds, transformed_bounds(next, world)?);
                    }
                    let state = || CharacterState {
                        pose,
                        lod: Some(lod),
                        placement,
                        parts: &[],
                        plugs: &mut [],
                        cloak: Some(CloakDraw {
                            plug: &source.plug,
                            joint,
                            simulation,
                            grid: &source.grid,
                            dressing: CloakDressing {
                                base: views.first.as_ref(),
                                blend: source
                                    .plug
                                    .material
                                    .texture2
                                    .as_ref()
                                    .filter(|_| plug.cloak_dressed)
                                    .zip(views.second.as_ref())
                                    .map(|(stage, view)| CharacterTexture {
                                        asset: &stage.texture,
                                        view,
                                    }),
                                emblem: emblem
                                    .as_ref()
                                    .map(|(asset, view)| CharacterTexture { asset, view }),
                                colour: plug.cloak_colour,
                            },
                        }),
                        lights: &view.lights,
                        mesh_settings: assets.profile.mesh,
                    };
                    let mut draw = drawer.prepare(state())?;
                    draw.set_opacity(plug_opacity);
                    cloak_draws.push(CharacterFrameDraw::Character(draw));
                    if let Some(shadow) = &mut shadow {
                        shadow.capture(state())?;
                    }
                }
                Attachment::Cloak(_) => {}
            }
        }
        if view.debug.bounds {
            lines.bounds(bounds.unwrap_or(transformed_bounds(source.skeleton.bounds(), model)?));
        }
        draws.extend(cloak_draws);
        if let Some(shadow) = shadow
            && draws.iter().any(|draw| match draw {
                CharacterFrameDraw::Character(draw) => draw.has_geometry(),
                CharacterFrameDraw::FullPlug(_) => true,
                CharacterFrameDraw::Shadow(_) => false,
            })
            && let Some(draw) = drawer.prepare_shadow(shadow.projection, shadow.casters)?
        {
            draws.push(CharacterFrameDraw::Shadow(Box::new(draw)));
        }
        Ok(draws)
    }
}

/// The material change of a worn item's emissive row this frame (ITM-087).
fn item_emissive(pulse: PulseClock, row: Emissive) -> ItemEmissive {
    ItemEmissive {
        factor: pulse.emissive(row),
        brighten: row.brighten,
    }
}

fn bind_matrices(skeleton: &Skeleton) -> Result<Vec<Mat4>> {
    skeleton
        .joints()
        .iter()
        .map(|joint| {
            mat4_inverse(&joint.inverse_bind)
                .map(|matrix| Mat4::from_cols_array(&matrix))
                .ok_or_else(|| "inverse bind matrix is singular".into())
        })
        .collect()
}

/// The pose the character's effect attachments and weapon glows follow: its placement and joints, whether it moves,
/// and the stop of its effect plugs on a death clip (ANI-050).
fn set_effect_pose(
    source: &AnimationSource,
    clip: Option<usize>,
    placement: Placement,
    joints: &[Mat4],
    world_effect: Option<&mut CharacterEffect>,
    attachments: &mut [(String, Option<AttachmentSlot>)],
) {
    let model = placement.matrix();
    if let Some(effect) = world_effect {
        let active = |clips: &[bool]| clip.and_then(|clip| clips.get(clip)).copied() == Some(true);
        if active(&source.death_clips) {
            for plug in &mut effect.plugs {
                plug.stop();
            }
        }
        effect.placement = model;
        effect.joints.clear();
        effect.joints.extend_from_slice(joints);
        effect.moving = effect
            .last_position
            .replace(placement.position)
            .is_some_and(|previous| previous != placement.position)
            || active(&source.movement_clips);
    }
    for (_, plug) in attachments {
        if let Some(plug) = plug
            && plug.glow.is_some()
            && let Some(descriptor) = plug.attachment.descriptor()
            && let Some(matrix) = joints.get(plug.joint)
        {
            plug.world_from_plug = model * *matrix * Mat4::from_cols_array(&descriptor.matrix());
        }
    }
}

/// Whether the character's effect attachments and weapon glows draw this frame (ANI-050's draw).
fn set_effects_drawn(
    joints: usize,
    drawn: bool,
    world_effect: Option<&mut CharacterEffect>,
    attachments: &mut [(String, Option<AttachmentSlot>)],
) {
    if let Some(effect) = world_effect {
        effect.drawn = drawn;
    }
    for (_, plug) in attachments {
        if let Some(plug) = plug
            && plug.glow.is_some()
            && plug.attachment.descriptor().is_some()
            && plug.joint < joints
        {
            plug.drawn = plug.enabled && drawn;
        }
    }
}

fn character_bounds(skeleton: &Skeleton, parts: &Slots<Part>, scale: [f32; 3]) -> Result<Aabb> {
    let mut bounds = skeleton.bounds();
    for (_, part) in parts.list() {
        if let Some(part) = part {
            for primitive in lod::part_primitives(&part.asset.source, 0) {
                if let Some(next) = Bounds::of(&primitive.positions) {
                    bounds = bounds.union(&next);
                }
            }
        }
    }
    transformed_bounds(bounds, Mat4::from_scale(scale.into()))
}

/// The previous draw's detail level and current displayed skin pose.
#[derive(Debug)]
pub struct PickGeometry<'a> {
    pub local_bounds: Aabb,
    pub model: Mat4,
    pub lod: usize,
    pub base_only: bool,
    pub collision: Option<&'a PartData>,
    pub parts: Vec<&'a PartData>,
    pub palette: &'a [Mat4],
}

impl Character {
    pub(super) fn with_collision_geometry<T>(
        &mut self,
        placement: Placement,
        query: impl FnOnce(&PartData, &[Mat4], Mat4) -> T,
    ) -> Option<T> {
        let part = &self.collision.as_ref()?.asset.source;
        let model = placement.matrix() * Mat4::from_scale(self.descriptor.scale.into());
        Some(
            self.animation
                .with_dependent_mut(|_, animation| query(part, animation.pose().skin_matrices(), model)),
        )
    }

    pub(super) fn drawn_lod(&self) -> Option<usize> {
        self.pick_lod.filter(|_| !self.bundle)
    }

    pub(super) fn clear_pick_lod(&mut self) {
        self.pick_lod = None;
    }

    pub fn with_pick_geometry<T>(
        &mut self,
        placement: Placement,
        query: impl FnOnce(PickGeometry<'_>) -> T,
    ) -> Option<T> {
        let lod = self.pick_lod?;
        let model = placement.matrix() * Mat4::from_scale(self.descriptor.scale.into());
        let bounds = self.animation.borrow_owner().skeleton.bounds();
        let local_bounds = Aabb::new(bounds.min.into(), bounds.max.into());
        let parts = self
            .parts
            .list()
            .filter_map(|(_, part)| part.map(|part| &*part.asset.source))
            .collect();
        let collision = self.collision.as_ref().map(|part| &*part.asset.source);
        Some(self.animation.with_dependent_mut(|_, animation| {
            query(PickGeometry {
                local_bounds,
                model,
                lod,
                base_only: self.base_only,
                collision,
                parts,
                palette: animation.pose().skin_matrices(),
            })
        }))
    }
}
