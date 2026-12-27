//! Client entity records and interest lifetime. The caller supplies the frame clock,
//! resolved profile data and ground queries.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use cs_profile::{
    Profile,
    engine::entities::{CrowdingWeight, EntitySettings, NpcAttackWhileMoving, NpcPace},
};
use glam::Vec3;

use crate::{
    animation::{Animation, AnimationError, SpeedLimits, UpperClosing},
    effects::glow::WeaponVisuals,
    items::outfit::OutfitSounds,
    looks::LookDimensions,
    movement::{CharacterContact, Mode},
    zone::ObjectLink,
};

pub mod anim;
pub mod death;
pub mod looks;
mod motion;
pub mod sound;
pub mod strike;

pub use motion::{Displayed, MoveSample, RemoteMotion, Speeds};

pub type EntityId = u32;

pub mod state {
    pub const DEAD: u32 = 1 << 0;
    pub const SITTING: u32 = 1 << 1;
    pub const HIDDEN: u32 = 1 << 2;
    pub const GM: u32 = 1 << 3;
    pub const PROTECTED: u32 = 1 << 4;
    pub const STUNNED: u32 = 1 << 5;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Player,
    Npc,
    Monster,
    Item,
}

impl Kind {
    pub fn is_npc(self) -> bool {
        matches!(self, Self::Npc | Self::Monster)
    }

    pub fn is_character(self) -> bool {
        self != Self::Item
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Life {
    Alive,
    Doomed,
    Dying,
    Corpse,
    Removing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Despawn {
    OutOfRange,
    Left,
    Died,
    Zone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Player {
    pub race: u16,
    pub class: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Standing {
    pub title: u16,
    pub flags: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompanionRole {
    Familiar,
    Guard,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Companion {
    pub owner: EntityId,
    pub role: CompanionRole,
    pub kind: u16,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SocialTag {
    pub clan: Option<SocialClan>,
    pub mark: u16,
    pub room: Option<SocialRoom>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SocialClan {
    pub id: u32,
    pub name: String,
    pub duty: u8,
    pub tier: u8,
    pub grade: u8,
    pub alliance: u32,
    pub symbol: u16,
    pub cloak: u16,
    pub cloak_colour: u32,
    pub place: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SocialRoom {
    pub room: u32,
    pub title: String,
    pub locked: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Outfit {
    pub appearance: Vec<u16>,
    /// (Slot, item ID).
    pub equipment: Vec<(u8, u32)>,
    pub form: Option<u32>,
    /// (Slot, durability percent). An absent slot has full durability.
    pub wear: Option<Vec<(u8, u8)>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArrivalKind {
    Respawn,
    Enter,
}

#[derive(Debug)]
pub struct Spawn {
    pub id: EntityId,
    pub kind: Kind,
    pub template: u32,
    pub name: String,
    pub position: Vec3,
    pub heading: f32,
    pub nation: u8,
    pub level: u16,
    pub hp_pct: u8,
    pub state: u32,
    pub outfit: Outfit,
    pub player: Option<Player>,
    pub social: Option<SocialTag>,
    pub standing: Option<Standing>,
    pub companion: Option<Companion>,
    /// When present, overrides the template event ID.
    pub zone_object: Option<u32>,
    pub arrival: Option<ArrivalKind>,
}

/// Entity properties initialized at spawn from the server and active profile.
#[derive(Debug)]
pub struct Traits {
    pub speeds: Speeds,
    pub template_object: Option<u32>,
    pub turns: bool,
    pub look: Option<u32>,
    pub model: Option<String>,
    pub scale: f32,
    pub height: f32,
    pub look_height: Option<f32>,
    pub look_radius: Option<f32>,
    pub radius: f32,
    /// The server's body radius for NPC and monster strike reach (Q-1231).
    pub reach_radius: Option<f32>,
    pub death_effect: Option<u32>,
    pub remove_on_death: bool,
    pub sounds: OutfitSounds,
    pub look_opacity: f32,
    pub hostile: bool,
    pub platform: bool,
}

/// The clock of the entity fades and scale transitions (ENG-022, Q-1678): the frame time less the time lost to
/// clamped frames, so that it advances by each frame's clamped dt. Frame times are mapped onto it: a stamp at or
/// after the current frame keeps its distance from it; one inside the current frame advances by at most the
/// frame's clamped dt from the previous frame; an earlier one keeps the previous frame's offset. Until a clamped
/// frame it is the frame time itself.
#[derive(Debug, Clone, Copy, Default)]
struct FadeClock {
    /// The current frame's time, once a frame has begun.
    frame: Option<f64>,
    previous: f64,
    /// The time lost to clamped frames up to the current frame and up to the previous one.
    lost: f64,
    previous_lost: f64,
}

impl FadeClock {
    fn begin_frame(&mut self, now: f64, dt: f32, clamped: bool) {
        match self.frame {
            Some(frame) if now == frame => return,
            Some(frame) if now > frame => {
                self.previous = frame;
                self.previous_lost = self.lost;
                if clamped && dt.is_finite() {
                    self.lost += (now - frame - f64::from(dt)).max(0.0);
                }
            }
            _ => {
                self.previous = now;
                self.previous_lost = self.lost;
            }
        }
        self.frame = Some(now);
    }

    /// Maps a frame-time stamp onto the clock.
    fn at(&self, now: f64) -> f64 {
        let Some(frame) = self.frame else {
            return now;
        };
        if now >= frame || self.lost == self.previous_lost {
            now - self.lost
        } else if now >= self.previous {
            let previous = self.previous - self.previous_lost;
            (previous + (now - self.previous)).min(frame - self.lost)
        } else {
            now - self.previous_lost
        }
    }
}

/// A linear fade or scale transition, timed on the [`FadeClock`].
#[derive(Debug, Clone, Copy)]
struct Fade {
    from: f32,
    to: f32,
    start: f64,
    duration: f32,
}

impl Fade {
    fn new(from: f32, to: f32, clock: &FadeClock, now: f64, duration: f32) -> Self {
        Self {
            from,
            to,
            start: clock.at(now),
            duration,
        }
    }

    fn fixed(value: f32) -> Self {
        Self {
            from: value,
            to: value,
            start: 0.0,
            duration: 0.0,
        }
    }

    fn at(self, clock: &FadeClock, now: f64) -> f32 {
        let time = clock.at(now);
        if self.done_at(time) {
            return self.to;
        }
        let progress = ((time - self.start) / f64::from(self.duration)).max(0.0) as f32;
        self.from + (self.to - self.from) * progress
    }

    fn done(self, clock: &FadeClock, now: f64) -> bool {
        self.done_at(clock.at(now))
    }

    fn done_at(self, time: f64) -> bool {
        time >= self.start + f64::from(self.duration)
    }
}

/// Presentation terms resolved by the client from the active status rows.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusVisuals {
    pub scale: f32,
    pub scale_rate: f32,
    pub flicker: f32,
    pub hide_hands: bool,
    pub effects: Vec<StatusEffect>,
}

impl Default for StatusVisuals {
    fn default() -> Self {
        Self {
            scale: 1.0,
            scale_rate: 0.0,
            flicker: 1.0,
            hide_hands: false,
            effects: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusEffect {
    pub instance: u32,
    pub effect: u32,
    pub joint: Option<usize>,
}

fn transition(from: f32, to: f32, rate: f32, clock: &FadeClock, now: f64) -> Fade {
    if rate > 0.0 {
        Fade::new(from, to, clock, now, (from - to).abs() / rate)
    } else {
        Fade::fixed(to)
    }
}

#[derive(Debug)]
pub struct Entity {
    pub id: EntityId,
    pub kind: Kind,
    pub template: u32,
    pub name: String,
    pub nation: u8,
    pub level: u16,
    pub hp_pct: u8,
    pub state: u32,
    pub outfit: Outfit,
    pub back_override: Option<crate::items::outfit::BackOverride>,
    /// The own player's wear overlay choices from its inventory copy, as (slot, `looks.wear_overlays`
    /// index) (ITM-077). None until the client sets them; until then the own player's `wear` is used.
    pub own_wear: Option<Vec<(u8, u8)>>,
    pub player: Option<Player>,
    pub social: Option<SocialTag>,
    pub standing: Option<Standing>,
    pub companion: Option<Companion>,
    pub zone_object: Option<u32>,
    /// An NPC's or monster's type when it differs from its template's `type` (SVD-010's spawn `type`, Q-1749):
    /// every client type lookup prefers it. None, the template's type, after each spawn until the client sets it.
    pub npc_type: Option<u8>,
    pub life: Life,
    pub motion: RemoteMotion,
    pub traits: Traits,
    /// Changes on a replacement spawn, even when the ID is reused.
    pub generation: u64,
    pub looks_revision: u64,
    pub looks_changed: f64,
    pub bundle_corpse: Option<EntityId>,
    bundle_corpse_generation: Option<u64>,
    capped: Arc<AtomicBool>,
    anim: anim::State,
    death: death::State,
    death_effect: Option<u32>,
    remove_on_death: bool,
    load_fade: Fade,
    sounds: OutfitSounds,
    weapons: (WeaponVisuals, WeaponVisuals),
    fade: Fade,
    /// The hidden term's progress: 0 shown, 1 at its hidden value (ENT-080).
    hidden: Fade,
    hidden_opacity: f32,
    /// The hidden value the term returns from after the bit clears.
    revealed_from: f32,
    sight: Sight,
    pub status_visuals: StatusVisuals,
    status_scale: Fade,
    flicker: Flicker,
    form_scale: Fade,
    scaled_form: Option<u32>,
    loaded_dimensions: Option<(LookDimensions, f32)>,
    status_stunned: bool,
    attack_rate: f32,
    npc_attack_while_moving: NpcAttackWhileMoving,
    /// The store's fade clock as of the current frame.
    clock: FadeClock,
}

#[derive(Debug)]
struct Flicker {
    value: f32,
    changed: f64,
    on: f64,
    off: f64,
    low: f32,
}

impl Flicker {
    fn new(settings: &EntitySettings, now: f64) -> Self {
        Self {
            value: 1.0,
            changed: now,
            on: f64::from(settings.flicker_on),
            off: f64::from(settings.flicker_off),
            low: settings.flicker_low,
        }
    }

    fn at(&self, now: f64) -> f32 {
        if self.value < 1.0
            && self.off > 0.0
            && (now - self.changed).max(0.0) % (self.on + self.off) >= self.on
        {
            self.value * self.low
        } else {
            self.value
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    Body,
    Object(u32),
}

/// How the player sees a character whose `hidden` bit is set while it is an enemy (ENT-080).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Sight {
    /// Not drawn, no plate, not picked or selectable.
    #[default]
    Unseen,
    /// Through the player's GM level: drawn and plated, not picked or selectable.
    Gm,
    /// Through a held `detect` status in range: drawn, plated, picked and selectable.
    Detect,
}

impl Entity {
    pub fn sitting(&self) -> bool {
        self.state & state::SITTING != 0
    }

    /// A hidden enemy the player may not pick or select: seen through the GM level or not at all
    /// (ENT-080, HUD-051).
    pub fn hidden_enemy(&self) -> bool {
        self.hidden_from_player() && self.sight != Sight::Detect
    }

    /// A hidden enemy the player does not see: not drawn, no plate, no blocking and no sound (ENT-080).
    pub fn unseen_enemy(&self) -> bool {
        self.hidden_from_player() && self.sight == Sight::Unseen
    }

    pub fn sight(&self) -> Sight {
        self.sight
    }

    fn hidden_from_player(&self) -> bool {
        self.traits.hostile && self.state & state::HIDDEN != 0
    }

    fn hidden_value(&self) -> f32 {
        if self.state & state::HIDDEN == 0 {
            self.revealed_from
        } else if self.unseen_enemy() {
            0.0
        } else {
            self.hidden_opacity
        }
    }

    fn hidden_term(&self, now: f64) -> f32 {
        1.0 + (self.hidden_value() - 1.0) * self.hidden.at(&self.clock, now)
    }

    pub fn draw_scale(&self, now: f64) -> f32 {
        self.traits.scale * self.form_scale.at(&self.clock, now) * self.status_scale(now)
    }

    pub fn status_scale(&self, now: f64) -> f32 {
        self.status_scale.at(&self.clock, now)
    }

    pub fn form_scale(&self, now: f64) -> f32 {
        self.form_scale.at(&self.clock, now)
    }

    fn set_loaded_dimensions(&mut self, dimensions: LookDimensions, now: f64) {
        // The outfit dimensions include the form's final scale (ITM-053).
        let form_scale = if self.kind == Kind::Player && self.outfit.form.is_some() {
            self.form_scale.to
        } else {
            1.0
        };
        self.loaded_dimensions = Some((dimensions, form_scale));
        self.refresh_dimensions(now);
    }

    fn refresh_dimensions(&mut self, now: f64) {
        if let Some((dimensions, form_scale)) = self.loaded_dimensions {
            let scale = self.form_scale.at(&self.clock, now) / form_scale * self.status_scale(now);
            self.traits.height = dimensions.height * scale;
            self.traits.radius = dimensions.radius * scale;
        } else if self.traits.model.is_some() {
            let scale = self.draw_scale(now);
            if let Some(height) = self.traits.look_height {
                self.traits.height = height * scale;
            }
            if let Some(radius) = self.traits.look_radius {
                self.traits.radius = radius * scale;
            }
        }
    }

    pub fn stunned(&self) -> bool {
        self.status_stunned || self.state & state::STUNNED != 0
    }

    pub fn attack_rate(&self) -> f32 {
        self.attack_rate
    }

    fn refresh_flicker(&mut self, protected: f32, now: f64) {
        let status = self.status_visuals.flicker;
        let value = if protected > 0.0 && self.state & state::PROTECTED != 0 {
            status.min(protected)
        } else {
            status
        };
        if value != self.flicker.value {
            self.flicker.value = value;
            self.flicker.changed = now;
        }
    }

    pub fn opacity(&self, now: f64) -> f32 {
        self.traits.look_opacity * self.plug_opacity(now, false)
    }

    /// The opacity of the plugs (hand items, cloak): [`Self::opacity`], or without the looks row's
    /// term when `looks` (`entities.plug_looks_opacity`) is false (ENT-081, Q-1589).
    pub fn plug_opacity(&self, now: f64, looks: bool) -> f32 {
        let flicker = if self.death.fade.is_some() {
            1.0
        } else {
            self.flicker.at(now)
        };
        let looks = if looks { self.traits.look_opacity } else { 1.0 };
        looks
            * self.fade.at(&self.clock, now)
            * self.hidden_term(now)
            * flicker
            * self.load_fade.at(&self.clock, now)
            * self.corpse_opacity(now)
    }

    pub fn pick(&self) -> Option<Pick> {
        if self.life == Life::Removing || self.hidden_enemy() {
            return None;
        }
        self.zone_object.map(Pick::Object).or_else(|| {
            (!self.capped.load(Ordering::Relaxed))
                .then_some(self.traits.model.as_ref())
                .flatten()
                .map(|_| Pick::Body)
        })
    }

    /// ENT-120: a linked entity with a null look (an object NPC, MAP-553) has no character of its own: its zone
    /// object is all that is drawn of it, and nothing stands in for a model.
    pub fn drawn_through_object(&self) -> bool {
        self.zone_object.is_some() && self.traits.look.is_none() && self.outfit.form.is_none()
    }

    /// The scene updates this after applying the current frame's character cap.
    pub fn draw_cap_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.capped)
    }

    pub fn contact(&self) -> Option<CharacterContact<'static>> {
        if !self.kind.is_character()
            || self.unseen_enemy()
            || self.life != Life::Alive
            || self.zone_object.is_some()
        {
            return None;
        }
        Some(CharacterContact {
            position: self.motion.displayed.position,
            height: self.traits.height,
            nation: self.nation,
            look: self.traits.look.unwrap_or_default(),
            player: self.kind == Kind::Player,
            gm: self.state & state::GM != 0,
            alive: true,
            hostile: self.traits.hostile,
            linked_to_object: false,
            walk_on: false,
            platform: self.traits.platform,
            triangles: &[],
        })
    }

    pub fn posture_transition(&self) -> bool {
        self.anim.posture_transition()
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub unknown: u64,
    pub full: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InvalidEntity {
    #[error("invalid EntitySpawn field combination")]
    SpawnFields,
    #[error("invalid entity position or heading")]
    Placement,
    #[error("entity percent exceeds 100")]
    Percent,
    #[error("invalid entity movement speed")]
    Speed,
}

#[derive(Debug)]
pub struct EntityStore {
    own: Option<EntityId>,
    records: BTreeMap<EntityId, Entity>,
    bodies: BTreeMap<(EntityId, u64), Entity>,
    waiting_bundles: BTreeMap<EntityId, BTreeSet<EntityId>>,
    settings: EntitySettings,
    limits: SpeedLimits,
    /// `anim.upper_closing` (ANI-022, Q-2293), given to every runtime the store animates.
    upper_closing: UpperClosing,
    loading: bool,
    generation: u64,
    counts: Counts,
    full_since_log: u64,
    full_log_at: Option<f64>,
    bindings: anim::Bindings,
    own_attack_interval: Option<f32>,
    own_attack_result_at: Option<f64>,
    own_predicted_swing_at: Option<f64>,
    pending: BTreeMap<EntityId, strike::Pending>,
    strike_order: u64,
    impacts: Vec<strike::Impact>,
    sounds: Vec<sound::Event>,
    stunned_action: Option<Arc<str>>,
    death_effects: Vec<death::DeathEffect>,
    arrivals: Vec<(EntityId, u8)>,
    death_styles: Vec<cs_profile::engine::entities::DeathStyle>,
    form_sit_effect: Option<u32>,
    /// Decides whether a `wear`-only looks change dresses a character again (ITM-077). None until the
    /// client sets it: every change does.
    wear_bands: Option<crate::items::outfit::WearBands>,
    /// The largest `detect_range` of the player's held `detect` statuses (ENT-080).
    detect_range: Option<f32>,
    /// `LoginOk.gm_level`.
    viewer_gm_level: u8,
    clock: FadeClock,
}

impl EntityStore {
    pub fn new(settings: EntitySettings, limits: SpeedLimits) -> Self {
        Self {
            own: None,
            records: BTreeMap::new(),
            bodies: BTreeMap::new(),
            waiting_bundles: BTreeMap::new(),
            settings,
            limits,
            upper_closing: UpperClosing::default(),
            loading: true,
            generation: 0,
            counts: Counts::default(),
            full_since_log: 0,
            full_log_at: None,
            bindings: anim::Bindings::new(None, 0),
            own_attack_interval: None,
            own_attack_result_at: None,
            own_predicted_swing_at: None,
            pending: BTreeMap::new(),
            strike_order: 0,
            impacts: Vec::new(),
            sounds: Vec::new(),
            stunned_action: None,
            death_effects: Vec::new(),
            arrivals: Vec::new(),
            death_styles: Vec::new(),
            form_sit_effect: None,
            wear_bands: None,
            detect_range: None,
            viewer_gm_level: 0,
            clock: FadeClock::default(),
        }
    }

    /// Begins a frame for the entity fades and scale transitions (ENG-022, Q-1678): they integrate the frame's
    /// clamped dt, so a stall advances them by at most `engine.max_step`. Call once a frame, before anything
    /// else in the frame reaches the store, with the frame's unclamped time, its clamped dt and whether it was
    /// clamped. A store whose frames are never begun times its fades on the frame time.
    pub fn begin_frame(&mut self, now: f64, dt: f32, clamped: bool) {
        self.clock.begin_frame(now, dt, clamped);
        for entity in self.records.values_mut().chain(self.bodies.values_mut()) {
            entity.clock = self.clock;
        }
    }

    pub fn with_profile(profile: &Profile, seed: u64) -> Self {
        let mut store = Self::new(
            EntitySettings::from_profile(profile),
            SpeedLimits::from_profile(profile).unwrap_or_default(),
        );
        store.bindings = anim::Bindings::new(Some(profile), seed);
        store.upper_closing = UpperClosing::from_profile(profile);
        store.death_styles = cs_profile::engine::entities::death_styles(profile);
        store.form_sit_effect = cs_profile::engine::entities::form_sit_effect(profile);
        store.stunned_action = cs_profile::engine::skills_ui::Options::from_profile(profile)
            .stunned_action
            .map(Arc::from);
        store
    }

    pub fn settings(&self) -> &EntitySettings {
        &self.settings
    }

    pub fn entities(&self) -> impl Iterator<Item = &Entity> {
        self.records.values()
    }

    pub fn weapon_kind(&self, right: Option<u16>, left: Option<u16>) -> &str {
        looks::weapon_kind(&self.bindings.weapons, right, left)
    }

    pub fn dressed_weapon_kind(
        &self,
        right: crate::items::outfit::OutfitHand,
        left: crate::items::outfit::OutfitHand,
    ) -> &str {
        self.bindings.dressed_weapon_kind(right, left)
    }

    pub fn set_form_animations(&mut self, id: EntityId, form: bool) {
        if let Some(entity) = self.records.get_mut(&id) {
            entity.anim.set_form(form);
        }
    }

    pub fn form_sit_effect(&self, id: EntityId) -> Option<u32> {
        let entity = self.get(id)?;
        (entity.anim.form && entity.life == Life::Alive && entity.sitting())
            .then_some(self.form_sit_effect)
            .flatten()
    }

    pub fn attach_model(
        &mut self,
        id: EntityId,
        model: anim::Model,
        outfit: Option<&crate::items::outfit::Outfit>,
        preserve: bool,
        now: f64,
    ) {
        if let Some(entity) = self.records.get_mut(&id) {
            if !model.placeholder
                && entity.anim.model.as_ref().is_none_or(|model| model.placeholder)
                && entity.fade.done(&entity.clock, now)
            {
                entity.load_fade = Fade::new(0.0, 1.0, &entity.clock, now, self.settings.load_fade);
            }
            if let Some(outfit) = outfit {
                entity.traits.look = Some(outfit.looks_id);
                entity.traits.model = Some(outfit.character.clone());
                entity.traits.turns = model.turns;
                entity.traits.scale = model.scale;
                entity.remove_on_death = model.remove_on_death;
                entity.set_loaded_dimensions(outfit.dimensions, now);
                entity.traits.look_opacity = outfit.opacity;
                entity.death_effect = outfit.death_effect;
                entity.sounds = outfit.sounds;
                entity.weapons = (outfit.right.visuals, outfit.left.visuals);
            }
            if !model.placeholder {
                let (right, left) =
                    outfit.map_or_else(Default::default, |outfit| (outfit.right, outfit.left));
                let kinds = &self.bindings.skill_weapons;
                entity.anim.skill_weapon = (!kinds.is_empty()).then(|| {
                    Arc::from(looks::weapon_kind_with_weight(
                        kinds,
                        right.kind,
                        left.kind,
                        right.weight,
                    ))
                });
            }
            entity.attach_model(&mut self.bindings, model, preserve);
        }
    }

    /// Q-1749: sets the type an NPC's or monster's spawn assigned it (None: its template's type). A later spawn
    /// of the entity resets it; other kinds keep none.
    pub fn set_npc_type(&mut self, id: EntityId, npc_type: Option<u8>) {
        if let Some(entity) = self.records.get_mut(&id).filter(|entity| entity.kind.is_npc()) {
            entity.npc_type = npc_type;
        }
    }

    pub fn set_bundle_model(&mut self, id: EntityId, model: String) {
        if let Some(entity) = self
            .records
            .get_mut(&id)
            .filter(|entity| entity.kind == Kind::Item)
        {
            entity.traits.model = Some(model);
        }
    }

    pub fn set_bundle_corpse(&mut self, id: EntityId, corpse: EntityId) {
        let generation = self.get(corpse).map(|owner| owner.generation);
        if let Some(entity) = self
            .records
            .get_mut(&id)
            .filter(|entity| entity.kind == Kind::Item && entity.bundle_corpse.is_none())
        {
            entity.bundle_corpse = Some(corpse);
            entity.bundle_corpse_generation = generation;
            if generation.is_none() {
                self.waiting_bundles.entry(corpse).or_default().insert(id);
            }
        }
    }

    fn forget_waiting_bundle(&mut self, id: EntityId) {
        if let Some(bundle) = self.records.get(&id)
            && bundle.bundle_corpse_generation.is_none()
            && let Some(corpse) = bundle.bundle_corpse
            && let Some(bundles) = self.waiting_bundles.get_mut(&corpse)
        {
            bundles.remove(&id);
            if bundles.is_empty() {
                self.waiting_bundles.remove(&corpse);
            }
        }
    }

    pub fn bundle_owner(&self, bundle: &Entity) -> Option<&Entity> {
        let owner = self.get(bundle.bundle_corpse?)?;
        (bundle.bundle_corpse_generation == Some(owner.generation) && owner.life == Life::Corpse)
            .then_some(owner)
    }

    pub fn body(&self, id: EntityId, generation: u64) -> Option<&Entity> {
        self.bodies.get(&(id, generation))
    }

    pub fn detach_model(&mut self, id: EntityId, defaults: LookDimensions) {
        if let Some(entity) = self.records.get_mut(&id) {
            entity.traits.model = None;
            entity.traits.height = defaults.height;
            entity.traits.radius = defaults.radius;
            entity.loaded_dimensions = None;
            entity.anim.model = None;
            entity.anim.base_reset(true);
        }
    }

    pub fn animate(
        &mut self,
        id: EntityId,
        runtime: &mut Animation<'_>,
        now: f64,
        dt: f32,
    ) -> Result<(), AnimationError> {
        let frame = self.animation_frame(now, dt, self.own == Some(id));
        let Some(entity) = self.records.get_mut(&id) else {
            return Ok(());
        };
        let step = entity.advance_animation(
            &mut self.bindings,
            runtime,
            frame,
            &mut self.sounds,
            self.stunned_action.as_ref(),
        )?;
        if step.death_ended {
            entity.corpse(now);
        }
        if let Some(serial) = step.hit {
            self.strike_event(id, serial, step.hit_action, now);
        }
        if let Some(target) = step.melee_target {
            self.present_skill_strike(id, target, now);
        }
        Ok(())
    }

    pub fn animate_body(
        &mut self,
        id: EntityId,
        generation: u64,
        runtime: &mut Animation<'_>,
        now: f64,
    ) -> Result<(), AnimationError> {
        let frame = self.animation_frame(now, 0.0, false);
        if let Some(body) = self.bodies.get_mut(&(id, generation)) {
            body.advance_animation(&mut self.bindings, runtime, frame, &mut self.sounds, None)?;
        }
        Ok(())
    }

    fn animation_frame(&self, now: f64, dt: f32, own: bool) -> anim::AnimationFrame {
        anim::AnimationFrame {
            now,
            dt,
            attack_speed: self.settings.attack_speed,
            limits: self.limits,
            upper_closing: self.upper_closing,
            stance_time: self.settings.combat_stance_time,
            stance_when: self.settings.stance_when,
            idle_judge: self.settings.idle_judge,
            own,
        }
    }

    pub fn finish_presentation(&mut self, now: f64) {
        self.advance_death(now);
    }

    pub fn drain_sounds(&mut self) -> impl Iterator<Item = sound::Event> + '_ {
        self.sounds.drain(..)
    }

    pub fn own(&self) -> Option<EntityId> {
        self.own
    }

    pub fn own_entity(&self) -> Option<&Entity> {
        self.get(self.own?)
    }

    pub fn get(&self, id: EntityId) -> Option<&Entity> {
        self.records.get(&id)
    }

    pub fn remote(&self) -> impl Iterator<Item = &Entity> {
        self.records.values().filter(|record| Some(record.id) != self.own)
    }

    pub fn counts(&self) -> Counts {
        self.counts
    }

    pub fn loading(&self) -> bool {
        self.loading
    }

    pub fn entered(&mut self) {
        self.loading = false;
    }

    pub fn change_zone(&mut self) {
        self.records.retain(|id, _| Some(*id) == self.own);
        self.bodies.clear();
        self.waiting_bundles.clear();
        self.pending.clear();
        self.impacts.clear();
        self.sounds.clear();
        self.death_effects.clear();
        self.arrivals.clear();
        self.loading = true;
    }

    pub fn enter(&mut self, spawn: Spawn, traits: Traits, now: f64) -> Result<(), InvalidEntity> {
        validate_spawn(&spawn)?;
        self.records.clear();
        self.change_zone();
        self.own_attack_interval = None;
        self.own_attack_result_at = None;
        self.own_predicted_swing_at = None;
        self.own = Some(spawn.id);
        self.loading = true;
        self.insert(spawn, traits, now, true);
        Ok(())
    }

    pub fn spawn(&mut self, spawn: Spawn, traits: Traits, now: f64) -> Result<(), InvalidEntity> {
        if self.own == Some(spawn.id) {
            return Ok(());
        }
        validate_spawn(&spawn)?;
        let replacement = self.records.contains_key(&spawn.id);
        if !replacement && self.records.len() - usize::from(self.own.is_some()) >= self.settings.max as usize
        {
            self.counts.full = self.counts.full.saturating_add(1);
            self.full_since_log = self.full_since_log.saturating_add(1);
            self.log_full(now);
            return Ok(());
        }
        if self.settings.arrival_effect && spawn.arrival.is_some() && spawn.state & state::GM == 0 {
            self.arrivals.push((spawn.id, spawn.nation));
        }
        self.insert(spawn, traits, now, self.loading || replacement);
        Ok(())
    }

    /// Consumes the player arrival presentations queued by accepted remote spawns (ENT-013).
    pub fn drain_arrivals(&mut self) -> impl Iterator<Item = (EntityId, u8)> + '_ {
        self.arrivals.drain(..)
    }

    fn log_full(&mut self, now: f64) {
        if self.full_since_log > 0 && self.full_log_at.is_none_or(|last| now - last >= 60.0) {
            let refused = std::mem::take(&mut self.full_since_log);
            self.full_log_at = Some(now);
            tracing::warn!(refused, limit = self.settings.max, "remote entity store is full");
        }
    }

    fn insert(&mut self, spawn: Spawn, traits: Traits, now: f64, immediate: bool) {
        self.forget_waiting_bundle(spawn.id);
        self.generation = self.generation.wrapping_add(1);
        self.pending
            .retain(|&attacker, strike| attacker != spawn.id && strike.attack.target != spawn.id);
        let dead = spawn.kind.is_character() && spawn.state & state::DEAD != 0;
        let hidden = hidden_target(spawn.state);
        let mut entity = Entity {
            id: spawn.id,
            kind: spawn.kind,
            template: spawn.template,
            name: spawn.name,
            nation: spawn.nation,
            level: spawn.level,
            hp_pct: spawn.hp_pct,
            state: spawn.state,
            outfit: spawn.outfit,
            back_override: None,
            own_wear: None,
            player: spawn.player,
            social: spawn.social,
            standing: spawn.standing,
            companion: spawn.companion,
            zone_object: spawn.zone_object.or(traits.template_object).filter(|&id| id != 0),
            npc_type: None,
            life: if dead { Life::Corpse } else { Life::Alive },
            motion: RemoteMotion::new(spawn.position, spawn.heading),
            death_effect: traits.death_effect,
            sounds: traits.sounds,
            remove_on_death: traits.remove_on_death,
            traits,
            anim: anim::State::default(),
            death: death::State::spawned(dead.then_some(now)),
            load_fade: Fade::fixed(1.0),
            weapons: Default::default(),
            looks_revision: 0,
            looks_changed: now,
            bundle_corpse: None,
            bundle_corpse_generation: None,
            capped: Arc::default(),
            generation: self.generation,
            fade: if immediate {
                Fade::fixed(1.0)
            } else {
                Fade::new(0.0, 1.0, &self.clock, now, self.settings.fade_in)
            },
            hidden: Fade::fixed(hidden),
            hidden_opacity: self.settings.hidden_opacity,
            revealed_from: self.settings.hidden_opacity,
            sight: Sight::Unseen,
            status_visuals: StatusVisuals::default(),
            status_scale: Fade::fixed(1.0),
            flicker: Flicker::new(&self.settings, now),
            form_scale: Fade::fixed(1.0),
            scaled_form: None,
            loaded_dimensions: None,
            status_stunned: false,
            attack_rate: 1.0,
            npc_attack_while_moving: self.settings.npc_attack_while_moving,
            clock: self.clock,
        };
        entity.refresh_flicker(self.settings.protected_flicker, now);
        entity.sight = self.sight_of(&entity);
        if entity.kind.is_character()
            && let Some(bundles) = self.waiting_bundles.remove(&entity.id)
        {
            for id in bundles {
                if let Some(bundle) = self.records.get_mut(&id) {
                    bundle.bundle_corpse_generation = Some(entity.generation);
                }
            }
        }
        self.records.insert(entity.id, entity);
    }

    fn known(&mut self, id: EntityId) -> Option<&mut Entity> {
        let record = self.records.get_mut(&id);
        if record.is_none() {
            self.counts.unknown = self.counts.unknown.saturating_add(1);
        }
        record
    }

    pub fn move_remote(&mut self, id: EntityId, sample: MoveSample) -> Result<(), InvalidEntity> {
        if self.own == Some(id) {
            return Ok(());
        }
        let pace = (self.settings.npc_pace == NpcPace::Distance)
            .then_some(self.settings.pace_factor / self.settings.pace_interval);
        let Some(record) = self.known(id) else {
            return Ok(());
        };
        validate_placement(sample.position, sample.heading)?;
        if sample
            .speed
            .is_some_and(|speed| !speed.is_finite() || speed.abs() > 100.0)
        {
            return Err(InvalidEntity::Speed);
        }
        if !matches!(record.life, Life::Removing | Life::Doomed) {
            record.motion.receive(
                sample,
                record.traits.speeds,
                record.life == Life::Alive,
                pace.filter(|_| record.kind.is_npc()),
            );
        }
        Ok(())
    }

    pub fn request_heading(&mut self, id: EntityId, heading: f32) {
        if Some(id) != self.own
            && let Some(record) = self.records.get_mut(&id)
        {
            record.motion.request_heading(heading);
        }
    }

    pub fn place_own(&mut self, position: Vec3, heading: f32, mode: Mode, animation_rate: f32) {
        if let Some(record) = self.own.and_then(|id| self.records.get_mut(&id))
            && record.life == Life::Alive
            && validate_placement(position, heading).is_ok()
        {
            record.motion.displayed = Displayed {
                position,
                heading,
                movement: mode,
                animation_rate,
            };
        }
    }

    /// INP-093 (Q-2330): `mode`, a moving state the own player's movement set and took back to `stopped` in this frame
    /// (a held key's command against an obstacle), or `None`. The own entity's next animation update starts that
    /// moving base action and then the stopped one (ANI-002), so the figure shows the moving clip's first frame.
    pub fn pass_own_movement(&mut self, mode: Option<Mode>) {
        if let Some(record) = self.own.and_then(|id| self.records.get_mut(&id)) {
            record.anim.passed_moving = mode;
        }
    }

    pub fn update_state(&mut self, id: EntityId, bits: u32, hp: u8, now: f64) -> Result<(), InvalidEntity> {
        let duration = self.settings.hidden_fade;
        let protected = self.settings.protected_flicker;
        if let Some(record) = self.known(id) {
            validate_percent(hp)?;
            if (record.state ^ bits) & state::HIDDEN != 0 {
                record.revealed_from = record.hidden_value();
                let clock = record.clock;
                record.hidden = Fade::new(
                    record.hidden.at(&clock, now),
                    hidden_target(bits),
                    &clock,
                    now,
                    duration,
                );
            }
            record.state = bits;
            record.refresh_flicker(protected, now);
            record.hp_pct = hp;
            if record.kind.is_character() && record.life != Life::Removing {
                if bits & state::DEAD != 0 {
                    record.mark_dead(now);
                } else if record.life != Life::Alive {
                    record.revive(false);
                }
            }
        }
        self.advance_death(now);
        Ok(())
    }

    pub fn set_status_visuals(&mut self, id: EntityId, visuals: StatusVisuals, now: f64) {
        if let Some(entity) = self.records.get_mut(&id) {
            if entity.status_visuals.scale != visuals.scale {
                let rate = if visuals.scale_rate > 0.0 || visuals.scale != 1.0 {
                    visuals.scale_rate
                } else {
                    entity.status_visuals.scale_rate
                };
                let clock = entity.clock;
                entity.status_scale = transition(
                    entity.status_scale.at(&clock, now),
                    visuals.scale,
                    rate,
                    &clock,
                    now,
                );
            }
            entity.status_visuals = visuals;
            entity.refresh_flicker(self.settings.protected_flicker, now);
        }
    }

    pub fn set_form_scale(&mut self, id: EntityId, from: f32, to: f32, rate: f32, now: f64) {
        if let Some(entity) = self.records.get_mut(&id)
            && entity.scaled_form != entity.outfit.form
        {
            entity.scaled_form = entity.outfit.form;
            entity.form_scale = transition(from, to, rate, &entity.clock, now);
        }
    }

    pub fn set_own_status_stunned(&mut self, stunned: bool) {
        if let Some(entity) = self.own.and_then(|id| self.records.get_mut(&id)) {
            entity.status_stunned = stunned;
        }
    }

    pub fn set_platform(&mut self, id: EntityId, platform: bool) {
        if let Some(entity) = self.records.get_mut(&id) {
            entity.traits.platform = platform;
        }
    }

    pub fn set_own_attack_rate(&mut self, rate: f32) {
        if let Some(entity) = self.own.and_then(|id| self.records.get_mut(&id)) {
            entity.attack_rate = rate;
        }
    }

    pub fn set_loaded_dimensions(&mut self, id: EntityId, dimensions: LookDimensions, now: f64) {
        if let Some(record) = self.records.get_mut(&id) {
            record.set_loaded_dimensions(dimensions, now);
        }
    }

    pub fn refresh_dimensions(&mut self, now: f64) {
        for record in self.records.values_mut() {
            record.refresh_dimensions(now);
        }
    }

    pub fn set_posture(&mut self, id: EntityId, sitting: bool) {
        if let Some(record) = self.known(id) {
            record.state &= !state::SITTING;
            if sitting {
                record.state |= state::SITTING;
            }
        }
    }

    pub fn set_hp(&mut self, id: EntityId, hp: u8) -> Result<(), InvalidEntity> {
        if let Some(record) = self.known(id) {
            validate_percent(hp)?;
            record.hp_pct = hp;
        }
        Ok(())
    }

    /// Applies a server-authored name to the existing entity.
    pub fn set_name(&mut self, id: EntityId, name: &str) {
        if let Some(entity) = self.records.get_mut(&id) {
            name.clone_into(&mut entity.name);
        }
    }

    /// Replaces a player's server-authored social tag without respawning them.
    pub fn set_social(&mut self, id: EntityId, social: SocialTag) {
        if let Some(entity) = self
            .records
            .get_mut(&id)
            .filter(|entity| entity.kind == Kind::Player)
        {
            entity.social = Some(social);
        }
    }

    pub fn set_level(&mut self, id: EntityId, level: u16) {
        if let Some(record) = self.known(id) {
            record.level = level;
        }
    }

    pub fn set_class(&mut self, id: EntityId, class: u16) {
        if let Some(player) = self.known(id).and_then(|entity| entity.player.as_mut()) {
            player.class = class;
        }
    }

    pub fn respawn(&mut self, hp_pct: u8) {
        if let Some(record) = self.own.and_then(|id| self.records.get_mut(&id)) {
            record.state &= !(state::DEAD | state::SITTING);
            record.revive(true);
            record.hp_pct = hp_pct.min(100);
        }
        if self.settings.respawn_clears_corpses {
            self.records
                .retain(|_, entity| !matches!(entity.life, Life::Doomed | Life::Dying | Life::Corpse));
            self.bodies.clear();
        }
        self.pending.retain(|_, strike| {
            self.records
                .get(&strike.attack.target)
                .is_some_and(|target| matches!(target.life, Life::Alive | Life::Doomed))
                && Some(strike.attack.target) != self.own
        });
    }

    pub fn despawn(&mut self, id: EntityId, reason: Despawn, now: f64) {
        if self.own == Some(id) {
            return;
        }
        self.forget_waiting_bundle(id);
        let duration = self.settings.fade_out;
        let corpse_fade = self.settings.corpse_fade;
        if reason != Despawn::Died
            && self.settings.corpse_players
            && self.records.get(&id).is_some_and(|record| {
                record.kind == Kind::Player
                    && matches!(record.life, Life::Doomed | Life::Dying | Life::Corpse)
            })
        {
            if let Some(mut body) = self.records.remove(&id) {
                let visible = body.corpse_opacity(now) > 0.0;
                if visible && corpse_fade > 0.0 {
                    if body.life != Life::Corpse {
                        body.anim.reset_for_corpse();
                    }
                    body.corpse(now);
                    let clock = body.clock;
                    body.fade = Fade::fixed(body.fade.at(&clock, now));
                    body.load_fade = Fade::fixed(body.load_fade.at(&clock, now));
                    body.hidden = Fade::fixed(body.hidden.at(&clock, now));
                    body.death.started.get_or_insert(now);
                    body.death.fade =
                        Some(Fade::new(body.corpse_opacity(now), 0.0, &clock, now, corpse_fade));
                    self.bodies.insert((id, body.generation), body);
                    if self.bodies.len() > self.settings.max as usize
                        && let Some(oldest) = self
                            .bodies
                            .keys()
                            .min_by_key(|(_, generation)| *generation)
                            .copied()
                    {
                        self.bodies.remove(&oldest);
                    }
                }
            }
            return;
        }
        if let Some(record) = self.known(id)
            && record.life != Life::Removing
        {
            if reason == Despawn::Died && record.kind.is_character() {
                record.mark_dead(now);
                record.death.despawn = true;
                if record.life == Life::Corpse && record.death.fade.is_some() {
                    let clock = record.clock;
                    record.death.fade = Some(Fade::new(
                        record.corpse_opacity(now),
                        0.0,
                        &clock,
                        now,
                        corpse_fade,
                    ));
                }
                self.advance_death(now);
                return;
            }
            record.life = Life::Removing;
            let clock = record.clock;
            record.fade = Fade::new(record.fade.at(&clock, now), 0.0, &clock, now, duration);
            if duration == 0.0 {
                self.records.remove(&id);
            }
        }
    }

    pub fn advance(&mut self, now: f64, dt: f32, ground: impl Fn(Vec3) -> Option<f32>) {
        self.advance_with_corpse_ground(now, dt, &ground, &ground);
    }

    pub fn advance_with_corpse_ground(
        &mut self,
        now: f64,
        dt: f32,
        ground: impl Fn(Vec3) -> Option<f32>,
        corpse_ground: impl Fn(Vec3) -> Option<f32>,
    ) {
        self.log_full(now);
        self.expire_strikes(now);
        self.advance_death(now);
        if !dt.is_finite() || dt < 0.0 {
            self.refresh_sight();
            return;
        }
        for record in self.records.values_mut() {
            record.refresh_dimensions(now);
            if Some(record.id) != self.own && record.life == Life::Alive {
                let threshold_scale = if record.kind.is_npc() {
                    let pace = if self.settings.npc_pace == NpcPace::Distance {
                        self.settings.pace_factor
                    } else {
                        1.0
                    };
                    record.traits.radius * pace
                } else {
                    1.0
                };
                record.motion.advance(
                    dt,
                    record.traits.turns,
                    &self.settings,
                    self.limits,
                    self.settings.run_threshold * threshold_scale,
                    &ground,
                );
                record.anim.reset |= record.motion.snapped;
            }
            record.advance_death_push(now, &self.settings, &corpse_ground);
        }
        self.refresh_sight();
    }

    /// The latest spawn owns a shared event ID until it is removed. A still-interested
    /// older entity then resumes driving the event.
    pub fn object_links(&self) -> BTreeMap<u32, ObjectLink> {
        let mut links: BTreeMap<u32, (&Entity, u64)> = BTreeMap::new();
        for record in self.remote() {
            if let Some(event) = record.zone_object
                && links
                    .get(&event)
                    .is_none_or(|(_, generation)| *generation < record.generation)
            {
                links.insert(event, (record, record.generation));
            }
        }
        links
            .into_iter()
            .map(|(event, (record, _))| {
                (
                    event,
                    ObjectLink {
                        entity: u64::from(record.id),
                        state: record.state,
                    },
                )
            })
            .collect()
    }

    pub fn object_entity(&self, event: u32) -> Option<EntityId> {
        let entity = self
            .remote()
            .filter(|record| record.zone_object == Some(event))
            .max_by_key(|record| record.generation)?;
        (entity.pick() == Some(Pick::Object(event))).then_some(entity.id)
    }

    /// ENT-110's crowding sum over the other characters (alive, dying or corpses, not removing).
    /// With `count` each adds 1; with `detail` each adds 4 − its update-step LOD (row 0 of CHR-051),
    /// which `update_lod` gives, None for a character culled or matching no threshold (Q-1586).
    pub fn crowding_count(
        &self,
        weight: CrowdingWeight,
        mut update_lod: impl FnMut(&Entity) -> Option<usize>,
    ) -> usize {
        use cs_formats::character::descriptor::LOD_LEVELS;
        self.remote()
            .filter(|record| record.kind.is_character() && record.life != Life::Removing)
            .map(|record| match weight {
                CrowdingWeight::Count => 1,
                CrowdingWeight::Detail => update_lod(record).map_or(0, |lod| LOD_LEVELS.saturating_sub(lod)),
            })
            .sum()
    }

    pub fn crowding(
        &self,
        thresholds: &[usize],
        weight: CrowdingWeight,
        update_lod: impl FnMut(&Entity) -> Option<usize>,
    ) -> usize {
        let nearby = self.crowding_count(weight, update_lod);
        thresholds.partition_point(|&threshold| nearby >= threshold)
    }

    /// The player's `detect` reach (the largest `detect_range` of its held `detect` statuses) and
    /// its `LoginOk.gm_level`, for seeing hidden enemies (ENT-080, Q-1584).
    pub fn set_viewer(&mut self, detect_range: Option<f32>, gm_level: u8) {
        self.detect_range = detect_range.filter(|range| range.is_finite() && *range >= 0.0);
        self.viewer_gm_level = gm_level;
        self.refresh_sight();
    }

    pub fn detect_range(&self) -> Option<f32> {
        self.detect_range
    }

    pub fn viewer_gm_level(&self) -> u8 {
        self.viewer_gm_level
    }

    /// Tests every character against the player's `detect` range and GM level; runs each frame.
    pub fn refresh_sight(&mut self) {
        let sights: Vec<_> = self
            .records
            .values()
            .map(|record| (record.id, self.sight_of(record)))
            .collect();
        for (id, sight) in sights {
            if let Some(record) = self.records.get_mut(&id) {
                record.sight = sight;
            }
        }
    }

    fn sight_of(&self, entity: &Entity) -> Sight {
        let own = self
            .own
            .filter(|&own| own != entity.id)
            .and_then(|own| self.records.get(&own))
            .map(|own| own.motion.displayed.position);
        let detected = own.zip(self.detect_range).is_some_and(|(own, range)| {
            let offset = entity.motion.displayed.position - own;
            offset.x.hypot(offset.z) <= range
        });
        let gm = self.settings.hidden_gm_level;
        if detected {
            Sight::Detect
        } else if gm != 0 && self.viewer_gm_level >= gm {
            Sight::Gm
        } else {
            Sight::Unseen
        }
    }

    pub fn draw_limit(&self, setting: usize) -> Option<usize> {
        [usize::from(self.settings.draw_max), setting]
            .into_iter()
            .filter(|&limit| limit != 0)
            .min()
    }
}

/// The hidden term's progress target: 1 while the `hidden` bit is set (ENT-080).
fn hidden_target(bits: u32) -> f32 {
    if bits & state::HIDDEN == 0 { 0.0 } else { 1.0 }
}

fn validate_spawn(spawn: &Spawn) -> Result<(), InvalidEntity> {
    let player = spawn.kind == Kind::Player;
    if player != spawn.player.is_some()
        || player != spawn.social.is_some()
        || (!player && spawn.standing.is_some())
        || (!player && spawn.arrival.is_some())
        || (spawn.kind != Kind::Npc && spawn.companion.is_some())
    {
        return Err(InvalidEntity::SpawnFields);
    }
    validate_placement(spawn.position, spawn.heading)?;
    validate_percent(spawn.hp_pct)?;
    validate_wear(&spawn.outfit)
}

fn validate_placement(position: Vec3, heading: f32) -> Result<(), InvalidEntity> {
    if position.is_finite() && heading.is_finite() {
        Ok(())
    } else {
        Err(InvalidEntity::Placement)
    }
}

fn validate_percent(percent: u8) -> Result<(), InvalidEntity> {
    if percent <= 100 {
        Ok(())
    } else {
        Err(InvalidEntity::Percent)
    }
}

fn validate_wear(outfit: &Outfit) -> Result<(), InvalidEntity> {
    for &(_, percent) in outfit.wear.iter().flatten() {
        validate_percent(percent)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
