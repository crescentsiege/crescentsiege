//! Shared part lifecycle and dispatch (FXR-020 to FXR-022).

use std::sync::Arc;

use cs_formats::effect::{BillboardPart, EffectPart, MeshPart, PartCommon, PartKind, ParticlePart};
use glam::Vec3;

use super::ground::Ground;
use super::instance::{EffectRandom, Placement};
use super::math::alpha_byte;
use super::{EffectCamera, EffectDetail, EffectSurface, GroundQuery, PrimitiveSink};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum PartLife {
    #[default]
    Dead,
    Ready,
    Live,
    Dying,
}

impl PartLife {
    fn active(self) -> bool {
        matches!(self, Self::Live | Self::Dying)
    }
}

/// A part's common simulation state in the effect frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PartState {
    pub life: PartLife,
    pub clock: f32,
    pub blink_clock: f32,
    pub shown: bool,
    pub position: Vec3,
    pub velocity: Vec3,
}

impl PartState {
    fn reset(common: &PartCommon) -> Self {
        Self {
            life: PartLife::Dead,
            clock: 0.0,
            blink_clock: 0.0,
            shown: true,
            position: Vec3::from(common.offset),
            velocity: Vec3::from(common.velocity),
        }
    }

    /// Semi-implicit Euler translation used by all four kinds.
    pub fn move_by(&mut self, common: &PartCommon, dt: f32) {
        self.velocity += Vec3::from(common.acceleration) * dt;
        self.position += self.velocity * dt;
    }

    /// The common fade as an RGBA vertex alpha byte (FXR-005, FXR-022).
    pub fn alpha(self, common: &PartCommon) -> u8 {
        let fraction = if self.life == PartLife::Dying {
            let end = fade_end(common);
            if self.clock >= end || common.fade_out == 0.0 {
                0.0
            } else {
                (end - self.clock) / common.fade_out
            }
        } else if self.clock < common.fade_in {
            self.clock / common.fade_in
        } else {
            1.0
        };
        alpha_byte(fraction)
    }
}

/// Time at which a part using the common fade completes its death.
pub fn fade_end(common: &PartCommon) -> f32 {
    common.fade_in + common.life + common.fade_out
}

/// Billboard and ground frame selection. An expired non-looping sequence has no frame.
pub fn board_frame(common: &PartCommon, clock: f32) -> Option<usize> {
    let frame = (clock * common.frame_rate).floor();
    let count = common.frames.len();
    if count == 0 {
        return None;
    }
    if common.frame_flags & 1 != 0 {
        Some(frame.rem_euclid(count as f32) as usize)
    } else {
        (frame < count as f32).then_some(frame as usize)
    }
}

/// Inputs for one effect frame, after the camera has moved (FXR-007).
#[derive(Clone, Copy)]
pub struct EffectFrame<'a> {
    pub camera: &'a EffectCamera,
    pub ground: &'a dyn GroundQuery,
    pub detail: EffectDetail,
}

impl std::fmt::Debug for EffectFrame<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EffectFrame")
            .field("camera", &self.camera)
            .field("detail", &self.detail)
            .finish_non_exhaustive()
    }
}

/// Context shared by a kind's simulation and draw methods.
#[derive(Debug, Clone, Copy)]
pub struct PartContext<'a> {
    pub common: &'a PartCommon,
    pub placement: Placement,
    pub frame: EffectFrame<'a>,
    pub textures: &'a [Option<Arc<str>>],
}

impl PartContext<'_> {
    pub fn surface(self, frame: usize, sort_distance: f32) -> EffectSurface {
        EffectSurface {
            texture: self.textures.get(frame).cloned().flatten(),
            state: self.common.state,
            src_factor: self.common.src_factor,
            dst_factor: self.common.dst_factor,
            sort_distance,
        }
    }
}

/// Per-kind simulation. Constructors run in part order.
pub trait PartBehavior: std::fmt::Debug {
    fn reset(&mut self, _random: &mut EffectRandom) {}

    fn step(&mut self, state: &mut PartState, context: PartContext<'_>, dt: f32, _random: &mut EffectRandom) {
        state.move_by(context.common, dt);
    }

    fn ended(&self, state: PartState, common: &PartCommon) -> bool {
        state.clock >= fade_end(common)
    }

    fn draw(&self, _state: PartState, _context: PartContext<'_>, _sink: &mut dyn PrimitiveSink) {}

    /// Rebuilds the draw data a step leaves from the part's current state and the frame's camera, without advancing
    /// time, drawing random numbers, emitting or growing (ENG-012, Q-1642). Kinds that build their draw data in
    /// [`Self::draw`] have nothing to do.
    fn refresh(&mut self, _state: PartState, _context: PartContext<'_>) {}
}

#[derive(Debug)]
struct PendingKind;

impl PartBehavior for PendingKind {}

/// Each kind's factory accepts its typed asset. The default factories are placeholders.
pub struct PartFactories {
    pub particle: ParticleFactory,
    pub billboard: BillboardFactory,
    pub mesh_part: MeshFactory,
}

pub type ParticleFactory = Box<dyn Fn(&PartCommon, &ParticlePart) -> Box<dyn PartBehavior>>;
pub type BillboardFactory = Box<dyn Fn(&PartCommon, &BillboardPart) -> Box<dyn PartBehavior>>;
pub type MeshFactory = Box<dyn Fn(&PartCommon, &MeshPart) -> Box<dyn PartBehavior>>;

impl std::fmt::Debug for PartFactories {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PartFactories").finish_non_exhaustive()
    }
}

impl Default for PartFactories {
    fn default() -> Self {
        Self {
            particle: super::particle::ParticleTuning::default().point_factory(),
            billboard: Box::new(|_, _| Box::new(PendingKind)),
            mesh_part: Box::new(|_, _| Box::new(PendingKind)),
        }
    }
}

#[derive(Debug)]
pub struct Part {
    state: PartState,
    textures: Vec<Option<Arc<str>>>,
    kind: Box<dyn PartBehavior>,
}

impl Part {
    pub(super) fn new(asset: &EffectPart, factories: &PartFactories, random: &mut EffectRandom) -> Self {
        let state = PartState::reset(&asset.common);
        let mut kind = match &asset.kind {
            PartKind::Particle(kind) => (factories.particle)(&asset.common, kind),
            PartKind::Billboard(kind) => (factories.billboard)(&asset.common, kind),
            PartKind::Mesh(kind) => (factories.mesh_part)(&asset.common, kind),
            PartKind::Ground(kind) => Box::new(Ground::new(*kind)),
        };
        kind.reset(random);
        Self {
            state,
            textures: asset
                .common
                .frames
                .iter()
                .map(|frame| frame.as_deref().map(Arc::from))
                .collect(),
            kind,
        }
    }

    pub fn state(&self) -> PartState {
        self.state
    }

    /// Sets the skin part clock for FXR-085's start jitter.
    pub fn set_clock(&mut self, clock: f32) {
        self.state.clock = clock.max(0.0);
    }

    pub(super) fn ready(&mut self) {
        self.state.life = PartLife::Ready;
    }

    pub(super) fn start(&mut self) {
        self.state.life = PartLife::Live;
        self.state.shown = true;
        self.state.blink_clock = 0.0;
    }

    pub(super) fn stop(&mut self, common: &PartCommon) {
        self.state.life = PartLife::Dying;
        self.set_clock(common.life + common.fade_in);
    }

    pub(super) fn reset(&mut self, common: &PartCommon, random: &mut EffectRandom) {
        self.state = PartState::reset(common);
        self.kind.reset(random);
    }

    pub(super) fn advance(
        &mut self,
        common: &PartCommon,
        placement: Placement,
        frame: EffectFrame<'_>,
        dt: f32,
        random: &mut EffectRandom,
    ) {
        if !self.state.life.active() {
            return;
        }
        self.state.clock += dt;
        self.state.blink_clock += dt;
        if common.life > 0.0
            && self.state.life == PartLife::Live
            && self.state.clock >= common.life + common.fade_in
        {
            self.stop(common);
        }
        if self.state.life == PartLife::Live {
            let period = if self.state.shown {
                common.show_time
            } else {
                common.hide_time
            };
            if period > 0.0 && self.state.blink_clock >= period {
                self.state.shown = !self.state.shown;
                self.state.blink_clock = 0.0;
            }
        }
        if self.state.life == PartLife::Dying && self.kind.ended(self.state, common) {
            self.reset(common, random);
            return;
        }
        let context = PartContext {
            common,
            placement,
            frame,
            textures: &self.textures,
        };
        self.kind.step(&mut self.state, context, dt, random);
    }

    /// The draw pass's rebuild of an active part's draw data (ENG-012, Q-1642): no time passes and nothing starts.
    pub(super) fn refresh(&mut self, common: &PartCommon, placement: Placement, frame: EffectFrame<'_>) {
        if self.state.life.active() {
            let context = PartContext {
                common,
                placement,
                frame,
                textures: &self.textures,
            };
            self.kind.refresh(self.state, context);
        }
    }

    pub(super) fn draw(
        &self,
        common: &PartCommon,
        placement: Placement,
        frame: EffectFrame<'_>,
        sink: &mut dyn PrimitiveSink,
    ) {
        if self.state.life.active() {
            let context = PartContext {
                common,
                placement,
                frame,
                textures: &self.textures,
            };
            self.kind.draw(self.state, context, sink);
        }
    }
}
