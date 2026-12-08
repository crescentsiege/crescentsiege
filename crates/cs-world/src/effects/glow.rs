//! Weapon glow simulation and weapon visual choices (FXR-085 to FXR-087).

use std::{num::NonZeroU32, sync::Arc};

use cs_formats::{
    effect::{DescriptorError, Effect, GLOW_SUFFIX, Glow, glow::check_skin},
    mesh::{BlendFactor, Bounds, MeshData},
};
use glam::{Mat4, Vec3};

use super::events::EventTable;
use super::instance::{CreateError, EffectRandom, EffectRuntime, Instance, valid_delta};
use super::motion::Motion;
use super::part::{EffectFrame, PartLife, board_frame};
use super::random::Pcg32;
use super::request::{Destination, EffectRequest};
use super::table::{EffectAsset, EffectLibrary, EffectTableError};
use super::{EffectSettings, EffectSurface, Primitive, PrimitiveSink};

/// The rule result for a weapon. An empty hand uses the default value.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct WeaponVisuals {
    pub glow_effect: Option<NonZeroU32>,
    pub trail_colour: Option<[u8; 4]>,
    pub hit_effect: Option<NonZeroU32>,
}

impl WeaponVisuals {
    /// The built-in weapon_visuals rule, given the three columns from the combined item view.
    pub fn from_item_columns(
        glow_effect: Option<u32>,
        trail_colour: Option<[u8; 4]>,
        hit_effect: Option<u32>,
    ) -> Self {
        Self {
            glow_effect: glow_effect.and_then(NonZeroU32::new),
            trail_colour,
            hit_effect: hit_effect.and_then(NonZeroU32::new),
        }
    }

    /// Resolves the rule's glow ID through the same table and cache as other effects.
    pub fn load_glow(self, library: &mut EffectLibrary<'_>) -> Result<Option<Arc<Glow>>, GlowError> {
        let Some(id) = self.glow_effect.map(NonZeroU32::get) else {
            return Ok(None);
        };
        let row = library.table().get(id).ok_or(EffectTableError::UnknownId(id))?;
        if row.effect.is_some_and(|asset| asset.ends_with(GLOW_SUFFIX))
            && let Some(EffectAsset::Glow(glow)) = library.row_asset(id)?
        {
            return Ok(Some(glow));
        }
        Err(GlowError::ExpectedGlow(id))
    }

    /// The colour for CHR-032's trail, with the weapon rule taking precedence.
    pub fn trail_colour(self, glow: Option<&Glow>, plug_colour: Option<[u8; 4]>) -> Option<[u8; 4]> {
        self.trail_colour
            .or_else(|| glow.and_then(|glow| glow.trail_colour))
            .or(plug_colour)
    }
}

/// Builds the fixed FXR-087 request at the strike point from [super::motion::strike_point].
/// Pass the event's nation index and the client runtime's presentation random stream.
pub fn melee_hit_request(
    right: WeaponVisuals,
    left: WeaponVisuals,
    strike_point: Vec3,
    events: &EventTable,
    nation_index: Option<usize>,
    random: &mut Pcg32,
) -> Option<EffectRequest> {
    let destination = Destination::Point(strike_point);
    if let Some(id) = right.hit_effect.or(left.hit_effect) {
        return Some(EffectRequest {
            effect_id: id.get(),
            source: None,
            destination,
            motion: Motion::Fixed,
            tag: None,
        });
    }
    events.request("hit", destination, nation_index, random)
}

/// Local-space metadata for the weapon plug's effect mesh.
#[derive(Debug, Clone)]
pub struct GlowMesh {
    pub asset: Arc<str>,
    /// Bounds in the mesh's model space (after its node transforms, MESH-004).
    pub bounds: Bounds,
    /// The mesh's node transforms from the scene root, dequantisation included (MESH-004).
    pub node: Mat4,
    /// The first vertex's normal multiplied by its MESH-006 normal scale.
    pub first_normal: Vec3,
}

impl GlowMesh {
    /// Extracts the metadata from the full-detail mesh. A missing normal gives zero layer push.
    pub fn from_mesh(asset: impl Into<Arc<str>>, mesh: &MeshData) -> Self {
        let first_normal = mesh
            .primitives
            .iter()
            .find(|primitive| !primitive.positions.is_empty())
            .and_then(|primitive| {
                let normal = primitive.normals.as_ref()?.first()?;
                let scale = primitive.normal_scales.as_ref().and_then(|scales| scales.first());
                Some(Vec3::from(*normal) * scale.copied().unwrap_or(1.0))
            })
            .unwrap_or(Vec3::ZERO);
        Self {
            asset: asset.into(),
            bounds: mesh.bounds,
            node: Mat4::IDENTITY,
            first_normal,
        }
    }

    /// Applies the mesh's node matrix (MESH-004): the drawn layers and the tail region use model space.
    pub fn with_node(mut self, node: Mat4) -> Self {
        let min = Vec3::from(self.bounds.min);
        let max = Vec3::from(self.bounds.max);
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = Vec3::splat(f32::NEG_INFINITY);
        for corner in 0..8 {
            let point = Vec3::new(
                if corner & 1 == 0 { min.x } else { max.x },
                if corner & 2 == 0 { min.y } else { max.y },
                if corner & 4 == 0 { min.z } else { max.z },
            );
            let moved = node.transform_point3(point);
            lo = lo.min(moved);
            hi = hi.max(moved);
        }
        self.bounds = Bounds {
            min: lo.into(),
            max: hi.into(),
        };
        // A normal follows the inverse transpose and keeps its MESH-006 length: the dequantising scale must not
        // change the layer push.
        let normal = glam::Mat3::from_mat4(node).inverse().transpose() * self.first_normal;
        self.first_normal = normal.normalize_or_zero() * self.first_normal.length();
        self.node = node;
        self
    }

    fn size(&self) -> Vec3 {
        Vec3::from(self.bounds.max) - Vec3::from(self.bounds.min)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum GlowError {
    #[error(transparent)]
    Table(#[from] EffectTableError),
    #[error("effect ID {0} must name a glow descriptor")]
    ExpectedGlow(u32),
    #[error("glow could not resolve bundle {0:?}")]
    MissingBundle(String),
    #[error(transparent)]
    Descriptor(#[from] DescriptorError),
    #[error("glow random bound {0} must be positive")]
    ZeroRandomBound(&'static str),
    #[error(transparent)]
    Create(#[from] CreateError),
}

/// A glow held by the owner of a weapon plug with an effect mesh.
#[derive(Debug)]
pub struct GlowInstance {
    descriptor: Arc<Glow>,
    mesh: GlowMesh,
    skin: Instance,
    textures: Vec<Option<Arc<str>>>,
    tails: Vec<Instance>,
    region_steps: NonZeroU32,
    world_from_plug: Mat4,
}

impl GlowInstance {
    /// Starts the skin and tails in that order using the client runtime's instance streams.
    pub fn new<R>(
        runtime: &mut EffectRuntime<R>,
        descriptor: Arc<Glow>,
        mesh: GlowMesh,
        resolve: impl FnMut(&str) -> Option<Arc<Effect>>,
    ) -> Result<Self, GlowError> {
        Self::new_with(runtime, descriptor, mesh, resolve, |random| random)
    }

    /// Supplies the numeric verifier's random source before instance creation, jitter and tails.
    pub fn new_with<R>(
        runtime: &mut EffectRuntime<R>,
        descriptor: Arc<Glow>,
        mesh: GlowMesh,
        mut resolve: impl FnMut(&str) -> Option<Arc<Effect>>,
        mut random: impl FnMut(EffectRandom) -> EffectRandom,
    ) -> Result<Self, GlowError> {
        let jitter_steps =
            NonZeroU32::new(descriptor.jitter_steps).ok_or(GlowError::ZeroRandomBound("jitter_steps"))?;
        let region_steps = NonZeroU32::new(descriptor.tail.region_steps)
            .ok_or(GlowError::ZeroRandomBound("tail.region_steps"))?;
        let mut bundle =
            |asset: &str| resolve(asset).ok_or_else(|| GlowError::MissingBundle(asset.to_owned()));
        let skin_asset = bundle(&descriptor.effect)?;
        check_skin(&mesh.asset, &descriptor, &skin_asset)?;
        let tail_asset = descriptor
            .tail
            .effect
            .as_deref()
            .filter(|_| descriptor.tail.count > 0)
            .map(bundle)
            .transpose()?;

        let mut skin = runtime.create_persistent_with(skin_asset, &mut random)?;
        skin.start();
        let jitter = skin.random().rand_int(jitter_steps) as f32 * descriptor.jitter_step;
        let skin_part = usize::from(descriptor.skin_part);
        if let Some(part) = skin.part_mut(skin_part) {
            part.set_clock(jitter);
        }
        let textures = skin
            .asset()
            .parts
            .get(skin_part)
            .into_iter()
            .flat_map(|part| &part.common.frames)
            .map(|frame| frame.as_deref().map(Arc::from))
            .collect();

        let mut tails = Vec::new();
        if let Some(asset) = tail_asset {
            let size = mesh.size();
            let scale = descriptor.tail.scale * (size.z + size.y);
            for _ in 0..descriptor.tail.count {
                let mut tail = runtime.create_persistent_with(asset.clone(), &mut random)?;
                tail.placement.target_scale = scale;
                tail.start();
                tails.push(tail);
            }
        }
        Ok(Self {
            descriptor,
            mesh,
            skin,
            textures,
            tails,
            region_steps,
            world_from_plug: Mat4::IDENTITY,
        })
    }

    pub fn skin(&self) -> &Instance {
        &self.skin
    }

    pub fn tails(&self) -> &[Instance] {
        &self.tails
    }

    /// Lets the skin and emitted tails expire when the weapon is taken off.
    pub fn stop(&mut self) {
        self.skin.stop(false);
        for tail in &mut self.tails {
            tail.stop(false);
        }
    }

    /// Advances the glow even when the weapon is hidden. Supply the current CHR-031 transform.
    pub fn update(&mut self, dt: f32, frame: EffectFrame<'_>, world_from_plug: Mat4) {
        if !valid_delta(dt) {
            return;
        }
        self.world_from_plug = world_from_plug;
        self.skin.placement.position = world_from_plug.transform_point3(Vec3::ZERO);
        self.skin.update(dt, frame, f32::INFINITY);

        let min = Vec3::from(self.mesh.bounds.min);
        let size = self.mesh.size();
        let region = &self.descriptor.tail;
        for tail in &mut self.tails {
            let [z, y, x] = std::array::from_fn(|_| tail.random().rand_int(self.region_steps) as f32);
            let fraction =
                Vec3::from(region.region_start) + Vec3::from(region.region_step) * Vec3::new(x, y, z);
            let point = min + fraction * size;
            tail.placement.position = world_from_plug.transform_point3(point);
            tail.update(dt, frame, f32::INFINITY);
        }
    }

    /// The draw pass's rebuild of the skin's and tails' draw data where the last update placed them: no tail is
    /// placed again and no random number is drawn (ENG-012, Q-1642).
    pub fn refresh(&mut self, frame: EffectFrame<'_>) {
        self.skin.refresh(frame);
        for tail in &mut self.tails {
            tail.refresh(frame);
        }
    }

    /// Draws the skin's mesh layers and then the tails, when enabled and the weapon is drawn.
    pub fn draw(
        &self,
        frame: EffectFrame<'_>,
        plug_drawn: bool,
        settings: EffectSettings,
        sink: &mut dyn PrimitiveSink,
    ) {
        if plug_drawn && settings.weapon_effects {
            self.draw_layers(frame, sink);
            for tail in &self.tails {
                tail.draw(frame, sink);
            }
        }
    }

    fn draw_layers(&self, frame: EffectFrame<'_>, sink: &mut dyn PrimitiveSink) {
        let index = usize::from(self.descriptor.skin_part);
        let Some((part, asset)) = self
            .skin
            .parts()
            .get(index)
            .zip(self.skin.asset().parts.get(index))
        else {
            return;
        };
        let state = part.state();
        if matches!(state.life, PartLife::Ready | PartLife::Dead) {
            return;
        }
        let common = &asset.common;
        let Some(frame_index) = board_frame(common, state.clock) else {
            return;
        };
        let distance = frame.camera.eye.distance(self.skin.placement.position);
        let lod = distance * frame.camera.vertical_fov;
        let sort_distance = distance + self.mesh.size().y;
        let pulse = self.descriptor.pulse;
        let push = self.mesh.first_normal
            * (pulse.amplitude * (self.skin.clock() * pulse.rate).fract() - pulse.offset);
        const BLEND: u8 = 1;
        const TWO_SIDED: u8 = 2;
        let (state, src_factor, dst_factor) = if common.state & BLEND != 0 {
            (common.state | TWO_SIDED, common.src_factor, common.dst_factor)
        } else {
            (TWO_SIDED, BlendFactor::One, BlendFactor::Zero)
        };
        for layer in &self.descriptor.layer {
            let index = (frame_index + usize::from(layer.frame_offset)) % self.textures.len();
            let texture = self.textures.get(index).cloned().flatten();
            let world_from_mesh = self.world_from_plug
                * Mat4::from_translation(push * f32::from(layer.push))
                * Mat4::from_rotation_y(layer.yaw)
                * self.mesh.node;
            sink.submit(Primitive::GlowLayer {
                mesh: self.mesh.asset.clone(),
                world_from_mesh,
                lod,
                surface: EffectSurface {
                    texture,
                    state,
                    src_factor,
                    dst_factor,
                    sort_distance,
                },
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::FRAC_PI_2;

    use cs_formats::{
        effect::{BillboardMode, BillboardPart, EffectPart, PartKind, glow},
        table::{
            NoResolver,
            source::{self, SourceFormat, SourceOptions},
        },
    };
    use cs_profile::{EffectiveTables, MemorySource, Profile, engine};
    use glam::Mat3;

    use super::*;
    use crate::effects::{
        billboard::BillboardTuning,
        part::PartFactories,
        request::tests::{bundle, camera, frame},
    };

    const SKIN: &str = "effects/skin.cseffect";
    const TAIL: &str = "effects/tail.cseffect";

    fn skin_bundle() -> Effect {
        let mut skin = bundle();
        let mut common = skin.parts[0].common.clone();
        common.state = 0b1101_1001;
        common.src_factor = BlendFactor::SrcAlpha;
        common.dst_factor = BlendFactor::One;
        common.frame_rate = 2.0;
        common.frames = [Some("a"), Some("b"), None]
            .map(|frame| frame.map(str::to_owned))
            .into();
        skin.parts.push(EffectPart {
            common,
            kind: PartKind::Billboard(BillboardPart {
                board_count: 1,
                mode: BillboardMode::Facing,
                flags: 0,
                width: 1.0,
                height: 1.0,
                camera_pull: 0.0,
                grow: [0.0; 2],
                grow_acceleration: [0.0; 2],
                orientation: Mat3::IDENTITY.to_cols_array(),
                turn_rate: 0.0,
                turn_axis: [0.0; 3],
            }),
        });
        skin
    }

    fn descriptor() -> Glow {
        glow::parse(
            "effects/weapon.csglow",
            br#"
effect = "effects/skin.cseffect"
skin_part = 1
jitter_steps = 4
jitter_step = 0.25
trail_colour = [4, 5, 6, 7]
[pulse]
amplitude = 0.8
offset = 0.1
rate = 2.0
[[layer]]
yaw = 1.5707963
push = 1
frame_offset = 0
[[layer]]
push = -1
frame_offset = 1
[[layer]]
frame_offset = 2
[tail]
effect = "effects/tail.cseffect"
count = 2
scale = 0.5
region_start = [0.25, 0.25, 0.75]
region_steps = 4
region_step = [0.125, 0.125, -0.125]
"#,
        )
        .unwrap()
    }

    fn mesh() -> GlowMesh {
        GlowMesh {
            asset: Arc::from("mesh/weapon.glb"),
            bounds: Bounds {
                min: [-1.0, -2.0, -3.0],
                max: [1.0, 2.0, 3.0],
            },
            node: Mat4::IDENTITY,
            first_normal: Vec3::X * 2.0,
        }
    }

    // MESH-004 / T-MESH-06: the dequantising node moves the bounds into model space and keeps the layer push.
    #[test]
    fn with_node_uses_model_space_bounds_and_keeps_the_normal_length() {
        let node = Mat4::from_translation(Vec3::new(0.5, -1.0, 2.0)) * Mat4::from_scale(Vec3::splat(4.0));
        let moved = mesh().with_node(node);
        assert_eq!(moved.bounds.min, [-3.5, -9.0, -10.0]);
        assert_eq!(moved.bounds.max, [4.5, 7.0, 14.0]);
        assert_eq!(moved.first_normal, Vec3::X * 2.0);
        assert_eq!(moved.node, node);
        let turned =
            mesh().with_node(Mat4::from_scale(Vec3::new(1.0, 2.0, 1.0)) * Mat4::from_rotation_z(FRAC_PI_2));
        assert!(
            turned.first_normal.abs_diff_eq(Vec3::Y * 2.0, 1e-6),
            "{}",
            turned.first_normal
        );
    }

    #[test]
    fn t_fxr_09_glow_jitter_layers_tail_regions_and_hidden_updates() {
        let skin = Arc::new(skin_bundle());
        let tail = Arc::new(bundle());
        let mut runtime = EffectRuntime::<()>::new(23).with_factories(PartFactories {
            billboard: BillboardTuning::default().factory(),
            ..PartFactories::default()
        });
        let mut draws = [vec![2], vec![0, 1, 2, 2, 1, 0], vec![3, 2, 1, 1, 2, 3]].into_iter();
        let mut glow = GlowInstance::new_with(
            &mut runtime,
            Arc::new(descriptor()),
            mesh(),
            |id| match id {
                SKIN => Some(skin.clone()),
                TAIL => Some(tail.clone()),
                _ => None,
            },
            |random| {
                let mut sequence = draws.next().unwrap().into_iter();
                random.with_replay(move |bound| {
                    assert_eq!(bound.get(), 4);
                    sequence.next().unwrap()
                })
            },
        )
        .unwrap();
        assert_eq!(glow.skin().serial(), 1);
        assert_eq!(glow.skin().parts()[1].state().clock, 0.5);
        assert_eq!(glow.skin().parts()[0].state().clock, 0.0);
        assert_eq!(
            glow.tails().iter().map(Instance::serial).collect::<Vec<_>>(),
            [2, 3]
        );

        let camera = camera();
        let frame = frame(&camera);
        let world_from_plug = Mat4::from_translation(Vec3::Z * 8.0)
            * Mat4::from_rotation_y(FRAC_PI_2)
            * Mat4::from_scale(Vec3::new(2.0, 3.0, 4.0));
        glow.update(0.25, frame, world_from_plug);
        assert_eq!(glow.skin().placement.position, Vec3::Z * 8.0);
        assert_eq!(glow.skin().placement.direction(), glow.skin().placement.forward());
        assert_eq!(glow.skin().clock(), 0.25);
        assert_eq!(glow.skin().parts()[1].state().clock, 0.75);
        for (tail, expected) in glow
            .tails()
            .iter()
            .zip([Vec3::new(6.0, -1.5, 8.0), Vec3::new(-3.0, 0.0, 8.5)])
        {
            assert!(tail.placement.position.abs_diff_eq(expected, 1e-6));
            assert_eq!(tail.placement.direction(), tail.placement.forward());
            assert_eq!(tail.placement.target_scale, 5.0);
            assert_eq!(tail.clock(), 0.25);
        }

        let enabled = EffectSettings::default();
        let disabled = EffectSettings {
            weapon_effects: false,
            ..enabled
        };
        let mut drawn = Vec::new();
        glow.draw(frame, false, enabled, &mut drawn);
        glow.draw(frame, true, disabled, &mut drawn);
        assert!(drawn.is_empty());
        glow.draw(frame, true, enabled, &mut drawn);
        assert_eq!(drawn.len(), 5);
        for (layer, (texture, displacement, yaw)) in drawn.iter().zip([
            (Some("b"), 0.6, FRAC_PI_2),
            (None, -0.6, 0.0),
            (Some("a"), 0.0, 0.0),
        ]) {
            let Primitive::GlowLayer {
                mesh,
                world_from_mesh,
                lod,
                surface,
            } = layer
            else {
                panic!("expected a glow layer");
            };
            let expected =
                world_from_plug * Mat4::from_translation(Vec3::X * displacement) * Mat4::from_rotation_y(yaw);
            assert!(world_from_mesh.abs_diff_eq(expected, 1e-6));
            assert_eq!(&**mesh, "mesh/weapon.glb");
            assert_eq!(*lod, 12.0);
            assert_eq!(surface.texture.as_deref(), texture);
            assert_eq!(surface.state, 0b1101_1011);
            assert_eq!(
                (surface.src_factor, surface.dst_factor),
                (BlendFactor::SrcAlpha, BlendFactor::One)
            );
            assert_eq!(surface.sort_distance, 16.0);
        }
        assert!(
            drawn[3..]
                .iter()
                .all(|primitive| matches!(primitive, Primitive::GroundFan { .. }))
        );

        drawn.clear();
        glow.update(0.75, frame, Mat4::IDENTITY);
        glow.draw(frame, true, disabled, &mut drawn);
        assert!(drawn.is_empty());
        assert_eq!(glow.skin().parts()[1].state().clock, 1.5);
        for (tail, expected) in glow
            .tails()
            .iter()
            .zip([Vec3::new(-0.5, -0.5, 0.0), Vec3::new(0.25, 0.0, 0.75)])
        {
            assert_eq!(tail.placement.position, expected);
            assert_eq!(tail.clock(), 1.0);
        }
        glow.draw(frame, true, enabled, &mut drawn);
        assert_eq!(drawn.len(), 2);
        assert!(
            drawn
                .iter()
                .all(|primitive| matches!(primitive, Primitive::GroundFan { .. }))
        );
    }

    // ENG-012 (Q-1642): a glow's tails draw their random placements in the glow's update only. The draw pass's
    // rebuild after each update places no tail again: the tails draw the same random sequence, and sit at the same
    // places, as those of a glow that is only updated.
    #[test]
    fn eng_012_a_glow_tail_draws_the_same_random_sequence_with_and_without_the_draw_pass() {
        let skin = Arc::new(skin_bundle());
        let tail = Arc::new(bundle());
        let new = || {
            let mut runtime = EffectRuntime::<()>::new(23).with_factories(PartFactories {
                billboard: BillboardTuning::default().factory(),
                ..PartFactories::default()
            });
            GlowInstance::new_with(
                &mut runtime,
                Arc::new(descriptor()),
                mesh(),
                |id| match id {
                    SKIN => Some(skin.clone()),
                    TAIL => Some(tail.clone()),
                    _ => None,
                },
                |random| random,
            )
            .unwrap()
        };
        let (mut refreshed, mut updated) = (new(), new());
        let camera = camera();
        let frame = frame(&camera);
        let tails = |glow: &GlowInstance| {
            glow.tails()
                .iter()
                .map(|tail| (tail.random_draws(), tail.placement.position))
                .collect::<Vec<_>>()
        };
        for step in 1..=4 {
            let world_from_plug = Mat4::from_translation(Vec3::X * step as f32);
            refreshed.update(0.25, frame, world_from_plug);
            refreshed.refresh(frame);
            updated.update(0.25, frame, world_from_plug);
            assert_eq!(tails(&refreshed), tails(&updated));
            // Each update places each tail with three draws, one per axis.
            assert!(tails(&refreshed).iter().all(|(draws, _)| *draws >= 3 * step));
        }
    }

    #[test]
    fn t_fxr_09_glow_uses_seeded_jitter_and_opaque_looping_frames() {
        let mut descriptor = descriptor();
        descriptor.tail.effect = None;
        let descriptor = Arc::new(descriptor);
        let mut asset = skin_bundle();
        let common = &mut asset.parts[1].common;
        common.state &= !1;
        common.frame_flags = 1;
        let asset = Arc::new(asset);
        let mut runtime = EffectRuntime::<()>::new(29);
        let mut glow = GlowInstance::new(&mut runtime, descriptor, mesh(), |_| Some(asset.clone())).unwrap();
        let jitter = Pcg32::new(29, 1).integer(4) as f32 * 0.25;
        assert_eq!(glow.skin().parts()[1].state().clock, jitter);

        let camera = camera();
        let frame = frame(&camera);
        glow.update(2.0 - jitter, frame, Mat4::IDENTITY);
        let mut drawn = Vec::new();
        glow.draw(frame, true, EffectSettings::default(), &mut drawn);
        let Some(Primitive::GlowLayer { surface, .. }) = drawn.first() else {
            panic!("expected a glow layer");
        };
        assert_eq!(surface.texture.as_deref(), Some("b"));
        assert_eq!(surface.state, 2);
        assert_eq!(
            (surface.src_factor, surface.dst_factor),
            (BlendFactor::One, BlendFactor::Zero)
        );
        assert!(glow.tails().is_empty());
    }

    #[test]
    fn t_fxr_09_weapon_visuals_and_trail_precedence() {
        let source = MemorySource::new().with(
            "effects/weapon.csglow",
            "effect = 'effects/skin.cseffect'\ntrail_colour = [4, 5, 6, 7]",
        );
        let tables = EffectiveTables::engine_only(&engine::engine_tables().unwrap());
        let bytes = source::compile_format(
            tables.schema("effects").unwrap(),
            "tables/effects.toml",
            br#"
[[row]]
id = 1
effect = "effects/weapon.csglow"

[[row]]
id = 2
effect = "effects/skin.cseffect"
preload = false
"#,
            SourceFormat::Toml,
            &NoResolver,
            &SourceOptions::default(),
        )
        .unwrap()
        .bytes;
        let source = source.with("tables/effects.cstbl", bytes);
        let mut library = EffectLibrary::load(&tables, &source).unwrap();
        let visual = WeaponVisuals::from_item_columns(Some(1), Some([8, 9, 10, 11]), Some(3));
        let glow = visual.load_glow(&mut library).unwrap().unwrap();
        assert_eq!(visual.glow_effect, NonZeroU32::new(1));
        assert_eq!(visual.hit_effect, NonZeroU32::new(3));
        let plug = Some([0, 1, 2, 3]);
        assert_eq!(visual.trail_colour(Some(&glow), plug), Some([8, 9, 10, 11]));
        let visual = WeaponVisuals::from_item_columns(Some(1), None, None);
        assert_eq!(visual.trail_colour(Some(&glow), plug), Some([4, 5, 6, 7]));
        assert_eq!(visual.trail_colour(None, plug), plug);
        let empty = WeaponVisuals::from_item_columns(Some(0), None, Some(0));
        assert_eq!(empty, WeaponVisuals::default());
        assert_eq!(empty.load_glow(&mut library).unwrap(), None);
        assert!(matches!(
            WeaponVisuals::from_item_columns(Some(2), None, None).load_glow(&mut library),
            Err(GlowError::ExpectedGlow(2))
        ));
    }

    #[test]
    fn t_fxr_09_hit_effect_prefers_right_then_left_then_event() {
        let source = MemorySource::new()
            .with(
                "profile/profile.toml",
                "name = 'hits'\nversion = '1.0.0'\nprofile_api = '1.0'\n[parts]\nvalues = ['effects']",
            )
            .with(
                "profile/effects.toml",
                "[events.hit]\nids = [30, 31]\nchoice = 'random'",
            );
        let profile = Profile::load(
            &source,
            &engine::profile_schema().unwrap(),
            &engine::engine_tables().unwrap(),
        )
        .unwrap();
        let events = EventTable::from_profile(&profile);
        let mut runtime = EffectRuntime::<()>::new(17);
        let mut reference = Pcg32::new(17, 0);
        let point = Vec3::new(3.0, 4.0, 5.0);
        let right = WeaponVisuals::from_item_columns(None, None, Some(10));
        let left = WeaponVisuals::from_item_columns(None, None, Some(20));
        let empty = WeaponVisuals::default();
        for (right, left, id, motion) in [
            (right, left, 10, Motion::Fixed),
            (empty, left, 20, Motion::Fixed),
            (empty, empty, 30 + reference.integer(2), Motion::Unspecified),
        ] {
            let request =
                melee_hit_request(right, left, point, &events, None, runtime.presentation_random()).unwrap();
            assert_eq!(request.effect_id, id);
            assert_eq!(request.destination, Destination::Point(point));
            assert_eq!(request.motion, motion);
            assert!(request.source.is_none() && request.tag.is_none());
        }
        assert_eq!(runtime.presentation_random().next(), reference.next());
        assert!(
            melee_hit_request(
                empty,
                empty,
                point,
                &EventTable::default(),
                None,
                runtime.presentation_random()
            )
            .is_none()
        );
    }
}
