//! Instance lifecycle, random streams and the request instance limit (FXR-004, FXR-010 to FXR-016, FXR-122).

use std::num::NonZeroU32;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use cs_formats::effect::{Effect, PartKind};
use cs_profile::{Profile, engine::effects as profile_keys};
use glam::Vec3;

use super::PrimitiveSink;
use super::math::{forward_axis, unit_or_zero};
use super::part::{EffectFrame, Part, PartFactories, PartLife};
use super::random::{Pcg32, stepped_pick};

/// Resolves the developer seed once at startup (FXR-004, FXR-120).
pub fn resolve_seed(configured: u64, startup: SystemTime) -> u64 {
    if configured == 0 {
        startup.duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos() as u64
    } else {
        configured
    }
}

/// The instance's stepped random source (FXR-004).
pub struct EffectRandom {
    pcg: Pcg32,
    steps: NonZeroU32,
    replay: Option<DrawReplay>,
    draws: u64,
}

type DrawReplay = Box<dyn FnMut(NonZeroU32) -> u32>;

impl std::fmt::Debug for EffectRandom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EffectRandom")
            .field("pcg", &self.pcg)
            .field("steps", &self.steps)
            .field("replaying", &self.replay.is_some())
            .field("draws", &self.draws)
            .finish()
    }
}

impl EffectRandom {
    pub fn new(seed: u64, stream: u64, steps: NonZeroU32) -> Self {
        Self {
            pcg: Pcg32::new(seed, stream),
            steps,
            replay: None,
            draws: 0,
        }
    }

    /// How many numbers the source has drawn.
    pub fn draws(&self) -> u64 {
        self.draws
    }

    /// Feeds numeric comparisons the same integer draws as the reference evaluator (MAP-166).
    /// The callback receives the exclusive upper bound of each draw.
    pub fn with_replay(mut self, replay: impl FnMut(NonZeroU32) -> u32 + 'static) -> Self {
        self.replay = Some(Box::new(replay));
        self
    }

    pub fn rand_int(&mut self, bound: NonZeroU32) -> u32 {
        self.draws += 1;
        let generated = self.pcg.integer(bound.get());
        self.replay
            .as_mut()
            .map_or(generated, |draw| draw(bound).min(bound.get() - 1))
    }

    pub fn pick(&mut self, low: f32, high: f32) -> f32 {
        let draw = self.rand_int(self.steps);
        stepped_pick(low, high, draw, self.steps)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    pub position: Vec3,
    direction: Vec3,
    forward: Vec3,
    pub plug_scale: f32,
    pub target_scale: f32,
    scale_by_target: bool,
}

impl Placement {
    fn new(asset: &Effect) -> Self {
        let forward = forward_axis(asset.forward);
        Self {
            position: Vec3::ZERO,
            direction: forward,
            forward,
            plug_scale: 1.0,
            target_scale: 1.0,
            scale_by_target: asset.flags & 1 != 0,
        }
    }

    /// A placement made before its bundle is loaded (ENG-067: an effect row without `preload` starts once its
    /// meshes are resident). Its forward axis is unknown, so a direction left unset or set to zero stays zero
    /// until [`Self::resolve`] gives it the bundle's forward axis.
    pub fn deferred() -> Self {
        Self {
            position: Vec3::ZERO,
            direction: Vec3::ZERO,
            forward: Vec3::ZERO,
            plug_scale: 1.0,
            target_scale: 1.0,
            scale_by_target: false,
        }
    }

    /// The placement `asset` starts with, carrying the position, scales and direction set on this deferred one.
    pub fn resolve(self, asset: &Effect) -> Self {
        let mut placement = Self::new(asset);
        placement.position = self.position;
        placement.plug_scale = self.plug_scale;
        placement.target_scale = self.target_scale;
        placement.set_direction(self.direction);
        placement
    }

    pub fn direction(self) -> Vec3 {
        self.direction
    }

    pub fn forward(self) -> Vec3 {
        self.forward
    }

    /// A zero direction falls back to the instance's forward axis.
    pub fn set_direction(&mut self, direction: Vec3) {
        let unit = unit_or_zero(direction);
        self.direction = if unit == Vec3::ZERO { self.forward } else { unit };
    }

    pub fn scale_applies(self) -> bool {
        self.scale_by_target || self.plug_scale != 1.0
    }

    pub fn scale(self) -> f32 {
        if self.scale_by_target {
            self.target_scale
        } else {
            self.plug_scale
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum InstanceLife {
    #[default]
    Dead,
    Live,
    Dying,
}

/// Simulation of one bundle. A request payload is present only for gameplay requests.
#[derive(Debug)]
pub struct Instance<R = ()> {
    pub placement: Placement,
    asset: Arc<Effect>,
    life: InstanceLife,
    clock: f32,
    serial: u64,
    parts: Vec<Part>,
    random: EffectRandom,
    request: Option<R>,
}

impl<R> Instance<R> {
    fn new(
        asset: Arc<Effect>,
        serial: u64,
        mut random: EffectRandom,
        request: Option<R>,
        factories: &PartFactories,
    ) -> Self {
        let parts = asset
            .parts
            .iter()
            .map(|part| Part::new(part, factories, &mut random))
            .collect();
        Self {
            placement: Placement::new(&asset),
            asset,
            life: InstanceLife::Dead,
            clock: 0.0,
            serial,
            parts,
            random,
            request,
        }
    }

    pub fn asset(&self) -> &Effect {
        &self.asset
    }

    pub fn life(&self) -> InstanceLife {
        self.life
    }

    pub fn clock(&self) -> f32 {
        self.clock
    }

    /// How many random numbers the instance has drawn (FXR-004).
    pub fn random_draws(&self) -> u64 {
        self.random.draws()
    }

    pub fn serial(&self) -> u64 {
        self.serial
    }

    pub fn parts(&self) -> &[Part] {
        &self.parts
    }

    /// Gets a part for caller-owned operations such as glow jitter.
    pub fn part_mut(&mut self, index: usize) -> Option<&mut Part> {
        self.parts.get_mut(index)
    }

    pub fn random(&mut self) -> &mut EffectRandom {
        &mut self.random
    }

    pub fn request(&self) -> Option<&R> {
        self.request.as_ref()
    }

    pub fn request_mut(&mut self) -> Option<&mut R> {
        self.request.as_mut()
    }

    pub fn start(&mut self) {
        self.life = InstanceLife::Live;
        for part in &mut self.parts {
            part.ready();
        }
    }

    pub fn stop(&mut self, immediate: bool) {
        if immediate {
            self.reset();
        } else {
            self.life = InstanceLife::Dying;
            for (part, asset) in self.parts.iter_mut().zip(&self.asset.parts) {
                part.stop(&asset.common);
            }
        }
    }

    fn reset(&mut self) {
        self.life = InstanceLife::Dead;
        self.clock = 0.0;
        for (part, asset) in self.parts.iter_mut().zip(&self.asset.parts) {
            part.reset(&asset.common, &mut self.random);
        }
    }

    /// Advances one caller-supplied simulation step. A dead owner-held instance can be started again.
    pub fn update(&mut self, dt: f32, frame: EffectFrame<'_>, dying_timeout: f32) {
        if !valid_delta(dt) || self.life == InstanceLife::Dead {
            return;
        }
        self.clock += dt;
        if self.parts.iter().all(|part| part.state().life == PartLife::Dead)
            || (self.asset.life > 0.0 && self.clock > self.asset.life)
            || (self.request.is_some()
                && self.life == InstanceLife::Dying
                && self.asset.life == 0.0
                && self.clock > dying_timeout)
        {
            self.reset();
            return;
        }

        for (part, asset) in self.parts.iter_mut().zip(&self.asset.parts) {
            if part.state().life == PartLife::Ready && asset.common.start_time <= self.clock {
                part.start();
            }
        }
        for (part, asset) in self.parts.iter_mut().zip(&self.asset.parts) {
            part.advance(&asset.common, self.placement, frame, dt, &mut self.random);
        }
    }

    /// The draw pass's rebuild of the instance's draw data from its current state and the frame's camera (ENG-012,
    /// Q-1642): unlike an [`Self::update`] by 0 it advances no clock, draws no random number, emits, grows and starts
    /// nothing, so an instance started since its last step stays unstarted until the next.
    pub fn refresh(&mut self, frame: EffectFrame<'_>) {
        if self.life == InstanceLife::Dead {
            return;
        }
        for (part, asset) in self.parts.iter_mut().zip(&self.asset.parts) {
            part.refresh(&asset.common, self.placement, frame);
        }
    }

    pub fn draw(&self, frame: EffectFrame<'_>, sink: &mut dyn PrimitiveSink) {
        for (part, asset) in self.parts.iter().zip(&self.asset.parts) {
            part.draw(&asset.common, self.placement, frame, sink);
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CreateError {
    #[error("effect forward axis must be -1 or +1")]
    Forward,
    #[error("effect exceeds the runtime limit for {0}")]
    AssetLimit(&'static str),
    #[error("too many active effect requests")]
    RequestLimit,
    #[error("effect instance serial numbers exhausted")]
    SerialLimit,
}

fn check_asset(asset: &Effect) -> Result<(), CreateError> {
    if !matches!(asset.forward, -1 | 1) {
        return Err(CreateError::Forward);
    }
    if asset.parts.len() > 32 {
        return Err(CreateError::AssetLimit("parts"));
    }
    for part in &asset.parts {
        if part.common.frames.len() > 256 {
            return Err(CreateError::AssetLimit("frames"));
        }
        match &part.kind {
            PartKind::Particle(kind) if kind.max_particles > 1024 => {
                return Err(CreateError::AssetLimit("particles"));
            }
            PartKind::Particle(kind) if kind.keys.len() > 256 => {
                return Err(CreateError::AssetLimit("colour keys"));
            }
            PartKind::Billboard(kind) if kind.board_count > 16 => {
                return Err(CreateError::AssetLimit("boards"));
            }
            _ => {}
        }
    }
    Ok(())
}

pub(super) fn valid_delta(dt: f32) -> bool {
    dt.is_finite() && dt >= 0.0
}

/// The client run's one instance-serial counter (FXR-004, Q-1688): serials count from 1 for every instance created
/// in the run, attachments and glows included. Clones share the counter, so every effect runtime given a clone (the
/// zone and gameplay runtimes, and those of later zones) draws from the same count, which a zone load never resets.
#[derive(Debug, Clone)]
pub struct EffectSerials(Arc<AtomicU64>);

impl EffectSerials {
    /// A counter whose first serial is 1.
    #[must_use]
    pub fn new() -> Self {
        Self(Arc::new(AtomicU64::new(1)))
    }

    fn reserve(&self) -> Result<u64, CreateError> {
        self.0
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |serial| {
                serial.checked_add(1)
            })
            .map_err(|_| CreateError::SerialLimit)
    }
}

impl Default for EffectSerials {
    fn default() -> Self {
        Self::new()
    }
}

/// Client-session serials, presentation random stream, and gameplay request instances.
/// Owners retain attachments and glows created with `create_persistent`.
#[derive(Debug)]
pub struct EffectRuntime<R = ()> {
    seed: u64,
    serials: EffectSerials,
    presentation: Pcg32,
    steps: NonZeroU32,
    max_instances: usize,
    dying_timeout: f32,
    refused_requests: u64,
    requests: Vec<Instance<R>>,
    factories: PartFactories,
}

impl<R> EffectRuntime<R> {
    /// Uses the engine's tuning defaults and a seed resolved at client startup.
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            serials: EffectSerials::new(),
            presentation: Pcg32::new(seed, 0),
            steps: NonZeroU32::new(profile_keys::DEFAULT_RANDOM_STEPS).unwrap_or(NonZeroU32::MIN),
            max_instances: profile_keys::DEFAULT_MAX_INSTANCES as usize,
            dying_timeout: profile_keys::DEFAULT_DYING_TIMEOUT,
            refused_requests: 0,
            requests: Vec::new(),
            factories: PartFactories::default(),
        }
    }

    pub fn from_profile(seed: u64, profile: &Profile) -> Result<Self, String> {
        profile_keys::validate_profile(profile)?;
        let mut runtime = Self::new(seed);
        runtime.factories.particle = super::particle::ParticleTuning::from_profile(profile)?.point_factory();
        if let Some(steps) = profile
            .int(profile_keys::RANDOM_STEPS)
            .and_then(|value| u32::try_from(value).ok())
            .and_then(NonZeroU32::new)
        {
            runtime.steps = steps;
        }
        if let Some(max) = profile
            .int(profile_keys::MAX_INSTANCES)
            .and_then(|value| usize::try_from(value).ok())
        {
            runtime.max_instances = max;
        }
        if let Some(timeout) = profile.float(profile_keys::DYING_TIMEOUT) {
            runtime.dying_timeout = timeout as f32;
        }
        Ok(runtime)
    }

    /// Takes its serials from `serials`, the run's shared counter (FXR-004), instead of a counter of its own.
    #[must_use]
    pub fn with_serials(mut self, serials: EffectSerials) -> Self {
        self.serials = serials;
        self
    }

    pub fn with_factories(mut self, factories: PartFactories) -> Self {
        self.factories = factories;
        self
    }

    pub fn presentation_random(&mut self) -> &mut Pcg32 {
        &mut self.presentation
    }

    pub fn refused_requests(&self) -> u64 {
        self.refused_requests
    }

    pub fn requests(&self) -> &[Instance<R>] {
        &self.requests
    }

    pub fn request_mut(&mut self, serial: u64) -> Option<&mut Instance<R>> {
        self.requests
            .iter_mut()
            .find(|instance| instance.serial == serial)
    }

    fn next_random(&mut self, asset: &Effect) -> Result<(u64, EffectRandom), CreateError> {
        check_asset(asset)?;
        let serial = self.reserve_serial()?;
        Ok((serial, EffectRandom::new(self.seed, serial, self.steps)))
    }

    /// Takes the next instance serial now for an instance created later, whose bundle is still loading (ENG-067):
    /// the serial seeds its random stream (FXR-004), so the order of the calls, not of the loads, decides it.
    pub fn reserve_serial(&mut self) -> Result<u64, CreateError> {
        self.serials.reserve()
    }

    /// The random stream of a reserved serial ([`Self::reserve_serial`]).
    fn reserved_random(&self, asset: &Effect, serial: u64) -> Result<EffectRandom, CreateError> {
        check_asset(asset)?;
        Ok(EffectRandom::new(self.seed, serial, self.steps))
    }

    pub fn create_persistent(&mut self, asset: Arc<Effect>) -> Result<Instance, CreateError> {
        self.create_persistent_with(asset, |random| random)
    }

    /// Allows the numeric verifier to provide draws before part pools are initialized.
    pub fn create_persistent_with(
        &mut self,
        asset: Arc<Effect>,
        random: impl FnOnce(EffectRandom) -> EffectRandom,
    ) -> Result<Instance, CreateError> {
        let (serial, rng) = self.next_random(&asset)?;
        Ok(Instance::new(asset, serial, random(rng), None, &self.factories))
    }

    /// As [`Self::create_persistent`], with a serial taken earlier by [`Self::reserve_serial`].
    pub fn create_persistent_as(&mut self, serial: u64, asset: Arc<Effect>) -> Result<Instance, CreateError> {
        let rng = self.reserved_random(&asset, serial)?;
        Ok(Instance::new(asset, serial, rng, None, &self.factories))
    }

    /// Creates, places and starts a request, preserving creation order.
    pub fn spawn_request(
        &mut self,
        asset: Arc<Effect>,
        request: R,
        place: impl FnOnce(&mut Placement),
    ) -> Result<&mut Instance<R>, CreateError> {
        self.spawn(None, asset, request, place)
    }

    /// As [`Self::spawn_request`], with a serial taken earlier by [`Self::reserve_serial`]. The request limit
    /// applies now, when the instance is created.
    pub fn spawn_request_as(
        &mut self,
        serial: u64,
        asset: Arc<Effect>,
        request: R,
        place: impl FnOnce(&mut Placement),
    ) -> Result<&mut Instance<R>, CreateError> {
        self.spawn(Some(serial), asset, request, place)
    }

    fn spawn(
        &mut self,
        reserved: Option<u64>,
        asset: Arc<Effect>,
        request: R,
        place: impl FnOnce(&mut Placement),
    ) -> Result<&mut Instance<R>, CreateError> {
        if self
            .requests
            .iter()
            .filter(|instance| instance.life != InstanceLife::Dead)
            .count()
            >= self.max_instances
        {
            self.refused_requests = self.refused_requests.saturating_add(1);
            return Err(CreateError::RequestLimit);
        }
        let (serial, rng) = match reserved {
            Some(serial) => (serial, self.reserved_random(&asset, serial)?),
            None => self.next_random(&asset)?,
        };
        let mut instance = Instance::new(asset, serial, rng, Some(request), &self.factories);
        place(&mut instance.placement);
        instance.start();
        Ok(self.requests.push_mut(instance))
    }

    /// Removes dead requests at the start of the frame. The callback handles per-request
    /// destination, hit and motion before advancing the instance (FXR-072).
    pub fn update_requests(
        &mut self,
        dt: f32,
        frame: EffectFrame<'_>,
        mut before_update: impl FnMut(&mut Instance<R>),
    ) {
        if !valid_delta(dt) {
            return;
        }
        self.requests
            .retain(|instance| instance.life != InstanceLife::Dead);
        for instance in &mut self.requests {
            before_update(instance);
            instance.update(dt, frame, self.dying_timeout);
        }
    }

    /// [`Instance::refresh`] for every request (ENG-012, Q-1642).
    pub fn refresh_requests(&mut self, frame: EffectFrame<'_>) {
        for instance in &mut self.requests {
            instance.refresh(frame);
        }
    }

    pub fn draw_requests(&self, frame: EffectFrame<'_>, sink: &mut dyn PrimitiveSink) {
        for instance in &self.requests {
            instance.draw(frame, sink);
        }
    }
}
