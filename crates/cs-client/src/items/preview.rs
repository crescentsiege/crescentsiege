//! Shared UI render targets for dressed characters.

pub(crate) mod pool;

use std::{collections::BTreeSet, f32::consts::PI, sync::Arc, time::Duration};

use cs_engine::{
    assets::{Assets, LOAD_TIMEOUT, ReleaseProfile, Result, ScriptedWeaponVisuals, read_kind},
    capture::model::{ClipRef, Play},
    scene::{
        Character, Object, Preview, SceneRenderer, View,
        camera::Camera,
        character::{AnimationSource, OutfitReader, OutfitReads, PoseRequest},
    },
};
use cs_formats::{
    character::{
        clips::{Clip, ClipTable},
        descriptor,
        skeleton::Skeleton,
    },
    table::Value,
};
use cs_pack_core::{AssetId, AssetKind};
use cs_platform::window::PixelSize;
use cs_profile::{
    Profile, ProfileSource,
    engine::{
        entities::AnimationKind,
        items_ui::{FamiliarPreview, InventoryPreview},
        merchant_profile::PreviewLight,
    },
};
use cs_render::{RenderOptions, ui::UiTextureView, wgpu};
use cs_world::{
    entities::anim::{Bindings, Model},
    environment::Light as WorldLight,
    items::{
        ItemAudience, ItemCatalog,
        outfit::{BackOverride, Outfit, WornWear},
    },
    looks::{Appearance, FormLook, LookDimensions, LookSource, LooksTable},
    movement::Vec3,
};

use crate::front::FrontRuntime;

/// The draw-list key for the live render target. This is outside the asset ID syntax.
pub const TEXTURE: &str = "@inventory-preview";
pub const CLOAK_TEXTURE: &str = "@cloak-preview";

pub const ITEM_TEXTURE: &str = "@item-preview";
/// FAM-032A (Q-2416): the own familiar's model in an area of a familiar page.
pub const FAMILIAR_TEXTURE: &str = "@familiar-preview";

/// How the UI shows an area model's own target: its colour is premultiplied, so it composites ONE/INVSRCALPHA and
/// shows as the model drawn straight over the window, its blended parts included (IWN-023, Q-2033).
pub fn area_model_ui_view(target: Option<wgpu::TextureView>) -> Option<UiTextureView> {
    target.map(UiTextureView::Premultiplied)
}

/// A character model an area control shows: its quad over the area `area` of the window whose root is `root`.
#[derive(Debug, Clone)]
pub(crate) struct AreaModel {
    pub root: cs_ui::NodeId,
    pub area: cs_ui::NodeId,
    pub quad: cs_ui::draw::UiQuad,
}

/// Draws `root`'s control tree (skipping `skip`) with `model`'s quad at its area's place in the layout's drawing
/// order (LAY-002, Q-1646): layout controls after the area draw over the model. Unlike run-time item and skill
/// icons (UIS-065), the model is not lifted over the window's controls. Nothing is shown for a hidden area.
pub(crate) fn draw_with_model(
    controls: &mut cs_ui::controls::Controls,
    tree: &cs_ui::tree::UiTree,
    (root, skip): (cs_ui::NodeId, &[cs_ui::NodeId]),
    model: Option<(cs_ui::NodeId, cs_ui::draw::UiQuad)>,
    list: &mut cs_ui::draw::UiDrawList,
) -> std::result::Result<(), cs_ui::text::TextError> {
    let place =
        controls.draw_control_tree_marked(tree, root, skip, model.as_ref().map(|(area, _)| *area), list)?;
    if let (Some((_, quad)), Some(place)) = (model, place) {
        list.quads.insert(place.min(list.quads.len()), quad);
    }
    Ok(())
}

#[derive(Debug)]
pub struct PreviewRequest {
    pub rect: cs_formats::layout::Rect,
    pub angle: f32,
    pub dressing: Dressing,
    pub portrait: Option<Portrait>,
}

#[derive(Debug, Clone, Copy)]
pub struct Portrait {
    pub height: f32,
    pub light: PreviewLight,
}

#[derive(Debug, PartialEq)]
pub struct Dressing {
    pub source: LookSource,
    pub equipment: Vec<(u8, u32)>,
    pub cloak: Option<BackOverride>,
    /// The worn durability whose overlays the parts show (ITM-077); [WornWear::Unknown] shows none.
    pub wear: WornWear,
}

impl Dressing {
    pub fn outfit(
        &self,
        catalog: &Catalog,
        descriptor: &descriptor::Character,
        skeleton: &Skeleton,
    ) -> Option<Outfit> {
        let mut outfit = catalog.looks.dress_with_back(
            &catalog.items,
            self.source,
            &self.equipment,
            descriptor,
            skeleton,
            self.cloak.as_ref(),
        )?;
        outfit.apply_wear(catalog.items.profile().wear_overlays(), &self.wear);
        Some(outfit)
    }

    /// The look's own scale on its model, as the world draws it and as the outfit's dimensions (which frame it) hold
    /// it: a form's (ITM-053), or an NPC look's template or entity scale (FAM-032A: the familiar's model is the one its
    /// look and scale give it in the world).
    fn look_scale(&self) -> f32 {
        match self.source {
            LookSource::Player { form: Some(form), .. } => form.scale,
            LookSource::Player { form: None, .. } => 1.0,
            LookSource::Npc { scale, .. } => scale,
        }
    }

    /// Model-space placement multiplier. The renderer applies the descriptor's own scale.
    pub fn portrait_scale(&self, portrait: Portrait, base_height: f32) -> f32 {
        portrait.normalization(base_height) * self.look_scale()
    }
}

impl Portrait {
    fn normalization(self, base_height: f32) -> f32 {
        self.height / base_height
    }
}

#[derive(Debug)]
pub struct Catalog {
    pub(crate) looks: LooksTable,
    pub(crate) items: ItemCatalog,
}

impl Catalog {
    /// Opens the looks and item tables; hands are dressed with `rules`' scripted `weapon_visuals` when it binds one
    /// (FXR-086).
    pub(crate) fn load(
        profile: &Profile,
        items: cs_profile::engine::items::ItemProfile,
        source: &dyn ProfileSource,
        rules: Option<&std::sync::Arc<std::sync::Mutex<cs_script::ScriptHost>>>,
    ) -> Result<Self> {
        Ok(Self {
            looks: LooksTable::open_from(profile.tables(), source)?,
            items: ItemCatalog::open(items, source, ItemAudience::Client)?
                .with_weapon_visuals(ScriptedWeaponVisuals::bind(rules)),
        })
    }
}

#[derive(Debug, Default)]
pub(crate) struct Renderer {
    catalog: Option<Catalog>,
    scene: Option<SceneRenderer>,
    actor: Option<Actor>,
    /// ENG-041 (ENG-071): the newest dressing's load, read on the worker pool while the previous model, if any, is
    /// still drawn. A newer dressing replaces it, and the replaced load's result is dropped unseen.
    loading: Option<Loading>,
    /// IWN-023 (Q-2040): the inventory preview's `idle` clock; `None` for the other area models (IXC-025, WKC-110),
    /// whose clip advances by the frame time as they draw.
    clock: Option<IdleClock>,
    /// The world's animation bindings (ENT-056), read for an area model's `idle` clip; made at the first load.
    bindings: Option<Bindings>,
    log: pool::LoadLog,
    /// FAM-032A (Q-2416): the model is a companion's, not the player's, so the player's form never frames it
    /// (IWN-023's `fit_form`).
    companion: bool,
}

#[derive(Debug)]
struct Actor {
    dressing: Dressing,
    object: Object,
    dimensions: LookDimensions,
    /// IWN-023 (Q-2040): the model's `idle` clip by the world's binding lookup ([`IdleBinding`]); `None` for a model
    /// with no clips.
    idle: Option<usize>,
    /// IWN-023 (Q-2040): the [`IdleClock`] restart or pin and clip time the model was last drawn at; `None` for a model
    /// not drawn yet (a new look), which is set to the clock's time rather than started at the clip's first frame.
    shown: Option<(u64, f64)>,
    /// A model built from pool reads whose textures and plug meshes are still streaming in: what it is built again
    /// from when some of them fail. `None` once every piece is ready, and for a model loaded in place.
    streaming: Option<Box<Streaming>>,
}

/// A dressing's load, step by step: the tables (once), the model, then its pieces (ENG-041).
#[derive(Debug)]
struct Loading {
    dressing: Dressing,
    portrait: Option<Portrait>,
    step: Step,
}

#[derive(Debug)]
enum Step {
    /// Nothing queued yet.
    Start,
    /// The looks and item tables, when the front has none.
    Catalog(pool::PoolLoad<Box<Catalog>>),
    /// The model's descriptor and animation, and a portrait's base model.
    Model(pool::PoolLoad<Box<ReadModel>>),
    /// Every part and plug the dressed model may draw.
    Pieces(Box<Dressed>, pool::PoolLoad<OutfitReads>),
}

/// The model a dressing shows, as read: its descriptor and animation, and for a portrait whose base look has another
/// character, that character's descriptor and skeleton (or why they could not be read).
#[derive(Debug)]
struct ReadModel {
    id: AssetId,
    descriptor: descriptor::Character,
    animation: AnimationSource,
    base: Option<Result<(descriptor::Character, Skeleton)>>,
}

/// A dressed model ready for its pieces to be read.
#[derive(Debug)]
struct Dressed {
    id: AssetId,
    descriptor: descriptor::Character,
    animation: AnimationSource,
    outfit: Outfit,
    dimensions: LookDimensions,
    scale: f32,
    binding: IdleBinding,
}

/// What a streamed model is built again from (ENG-041): its pieces as read, and the pieces that failed so far.
#[derive(Debug)]
struct Streaming {
    id: AssetId,
    descriptor: descriptor::Character,
    animation: Arc<AnimationSource>,
    outfit: Outfit,
    reads: OutfitReads,
    failed: BTreeSet<String>,
}

/// IWN-023 (Q-2040): what restarts the inventory preview's `idle` clip at its first frame: world entry and a zone change
/// (counted by [`FrontRuntime::preview_restarts`]) and a change of the own character's form. An equipment change is
/// not in it: the model dressed again goes on at the clock's time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RestartKey {
    pub entries: u64,
    pub form: Option<u32>,
}

impl RestartKey {
    pub(crate) fn of(front: &FrontRuntime) -> Self {
        Self {
            entries: front.preview_restarts(),
            form: front
                .world_entities()
                .and_then(|store| store.own_entity())
                .and_then(|own| own.outfit.form),
        }
    }
}

/// IWN-023 (Q-2040): the clock of the inventory preview's `idle` clip, run by the scene's update (one tick a frame):
/// it restarts at 0 when its [`RestartKey`] changes, and adds the frame time only on frames when the inventory window
/// is open; opening the window does not restart it. The draw shows the clip at the clock's time, wrapped by the clip's
/// length ([`idle_frame`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct IdleClock {
    /// The key at the last update; `None` before the first, which starts the clock.
    key: Option<RestartKey>,
    /// The clip time: seconds of open-window frames since the last restart, or since a pin.
    seconds: f64,
    /// Counts restarts and pins: a model last drawn at another count is set to the clock's time, not advanced to it.
    epoch: u64,
}

impl IdleClock {
    /// One frame's update: a changed `key` restarts the clip at its first frame; then the clock adds `dt` seconds when
    /// the window is `open`.
    pub(crate) fn tick(&mut self, key: RestartKey, open: bool, dt: f64) {
        if self.key != Some(key) {
            self.key = Some(key);
            self.seconds = 0.0;
            self.epoch = self.epoch.wrapping_add(1);
        }
        if open && dt.is_finite() && dt > 0.0 {
            self.seconds += dt;
        }
    }

    /// Q-2040 (REF-033): a capture's `[[preview_phase]]`: the clock set to `seconds`, whatever it had added up; the next
    /// draw shows the clip there, and the clock goes on from it.
    #[cfg(any(test, feature = "dev"))]
    pub(crate) fn pin(&mut self, seconds: f64) {
        self.seconds = seconds;
        self.epoch = self.epoch.wrapping_add(1);
    }

    /// The clip time, in seconds since the clip's first frame (not wrapped).
    #[cfg(any(test, feature = "dev"))]
    pub(crate) fn seconds(&self) -> f64 {
        self.seconds
    }

    /// How a model last drawn at `shown` (see [`Actor::shown`]) reaches the clock: `Ok(seconds)`, the time the clock
    /// added since, which its texture, pulse and plug clocks advance by; `Err(seconds)`, the clock's time, for a model
    /// whose other clocks do not advance (a restart, a pin, a model not drawn yet, or a clock behind it). Either way the
    /// draw shows the clip at the clock's time ([`follow_clock`]).
    pub(crate) fn reach(&self, shown: Option<(u64, f64)>) -> std::result::Result<f64, f64> {
        match shown {
            Some((epoch, seconds)) if epoch == self.epoch && self.seconds >= seconds => {
                Ok(self.seconds - seconds)
            }
            _ => Err(self.seconds),
        }
    }

    /// What [`Self::reach`] compares a model's draw with: the clock's restart or pin and its time.
    fn shown(&self) -> (u64, f64) {
        (self.epoch, self.seconds)
    }
}

/// IWN-023 (Q-2040): the frame `clip` shows `seconds` after its first frame, wrapped by its length ((`end` − `start`) ÷
/// `rate` seconds), as the looping clip plays (ANI-004's wrap); its first frame for a clip that does not advance.
pub(crate) fn idle_frame(clip: &Clip, seconds: f64) -> f32 {
    let (start, end, rate) = (f64::from(clip.start), f64::from(clip.end), f64::from(clip.rate));
    if !(rate > 0.0 && end > start && seconds.is_finite()) {
        return clip.start;
    }
    let length = (end - start) / rate;
    let frame = start + seconds.rem_euclid(length) * rate;
    (frame as f32).clamp(clip.start, clip.end)
}

/// IWN-023 (Q-2040): the inventory preview's `idle` clip as loaded: its frames and rate, for the replay's preview phase
/// fit.
#[cfg(feature = "dev")]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct IdleClip {
    pub start: f32,
    pub end: f32,
    pub rate: f32,
}

#[cfg(feature = "dev")]
impl IdleClip {
    /// The clip's length in seconds: (`end` − `start`) ÷ `rate`; 0 for a clip that does not advance.
    pub(crate) fn seconds(self) -> f64 {
        let (start, end, rate) = (f64::from(self.start), f64::from(self.end), f64::from(self.rate));
        if rate > 0.0 && end > start {
            (end - start) / rate
        } else {
            0.0
        }
    }
}

/// IWN-023 (Q-2040): what the world's binding lookup (ENT-056) reads for an area model: the kind it is drawn as, its
/// look and the weapon kind its hands hold. Its `idle` clip is that lookup's, not a clip named `idle`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct IdleBinding {
    pub kind: AnimationKind,
    pub look: Option<u32>,
    pub weapon: String,
}

impl IdleBinding {
    /// As the world binds a character of `source` dressed as `outfit` (whose look the world reads unless a form keeps
    /// its base look's animations), with the weapon kind of its hands (ENT-055).
    pub(crate) fn of(bindings: &Bindings, looks: &LooksTable, source: LookSource, outfit: &Outfit) -> Self {
        let base = match source {
            LookSource::Player {
                race_class_look,
                appearance,
                form: Some(_),
            } => looks
                .select(LookSource::Player {
                    race_class_look,
                    appearance,
                    form: None,
                })
                .map(|row| row.id),
            _ => None,
        };
        let (kind, look) = Self::kind_and_look(source, outfit.looks_id, base);
        Self {
            kind,
            look,
            weapon: bindings.dressed_weapon_kind(outfit.right, outfit.left).to_owned(),
        }
    }

    /// The kind and look a character of `source` is bound as, dressed in look `look`, whose look with no form is
    /// `base`: a player in a form that does not keep its animations is drawn as `form` (ENT-054) in the form's look; one
    /// in a form that keeps them as a player in its base look; any other player as a player, and an NPC as an NPC, in
    /// its look.
    fn kind_and_look(source: LookSource, look: u32, base: Option<u32>) -> (AnimationKind, Option<u32>) {
        match source {
            LookSource::Player { form: Some(form), .. } if !form.keep_animations => {
                (AnimationKind::Form, Some(look))
            }
            LookSource::Player { form: Some(_), .. } => (AnimationKind::Player, base.or(Some(look))),
            LookSource::Player { .. } => (AnimationKind::Player, Some(look)),
            LookSource::Npc { .. } => (AnimationKind::Npc, Some(look)),
        }
    }

    /// The `idle` clip of a model of `asset` whose clip table is `clips`: the world's lookup of action `idle`
    /// (ENT-056's steps 1 to 7). A row listing several clips gives its first: IWN-023 names no variant, so no draw
    /// among them is made. `None` for a model with no clips.
    pub(crate) fn idle(&self, bindings: &mut Bindings, asset: &str, clips: &ClipTable) -> Option<usize> {
        let model = Model {
            asset: Arc::from(asset),
            clips: Arc::new(clips.clone()),
            look: self.look,
            weapon: Arc::from(self.weapon.as_str()),
            upper: false,
            placeholder: false,
            turns: true,
            scale: 1.0,
            remove_on_death: false,
        };
        bindings.variant_clip(&model, self.kind, "idle", 0)
    }
}

/// Poses `object`'s character at its `idle` clip (clip `idle`, see [`IdleBinding::idle`]) at `seconds`
/// ([`idle_frame`]) with no blend, after stepping its skeletal plugs' own clocks (CHR-035) by `step` seconds as a
/// draw that advances it would. Returns the request that draws that pose as it is, with no advance of its own; `None`
/// (drawn as it plays) for a model with no `idle` clip.
fn show_idle_at(
    object: &mut Object,
    idle: Option<usize>,
    seconds: f64,
    step: f64,
) -> Result<Option<PoseRequest>> {
    let Preview::Character(character) = &mut object.preview else {
        return Ok(None);
    };
    let Some(idle) = idle else {
        return Ok(None);
    };
    let Some(clip) = character.clips().get(idle) else {
        return Ok(None);
    };
    let frame = idle_frame(clip, seconds);
    if step > 0.0 {
        character.step_capture(step as f32)?;
    }
    Ok(Some(character.capture_pose(
        Some(&ClipRef::Index(idle)),
        Some(frame),
        0.0,
        Some(Play::Loop),
    )?))
}

/// IWN-023 (Q-2040): readies `object`, last drawn at `shown`, to show `clock`'s time: every draw poses its `idle` clip
/// (clip `idle`) at the clock's frame ([`idle_frame`]) and draws that pose with no advance of its own, so the clip's
/// loop mode, blend, speed factor and the length of a frame never move it off the clock. Its texture and pulse clocks
/// (and its skeletal plugs') advance by what the clock added since a draw at the clock's last restart or pin, and not
/// at all on any other draw (a new look, a restart, a pin).
pub(crate) fn follow_clock(
    clock: &IdleClock,
    object: &mut Object,
    idle: Option<usize>,
    shown: &mut Option<(u64, f64)>,
) -> Result<()> {
    let step = clock.reach(*shown).unwrap_or(0.0);
    object.pose = show_idle_at(object, idle, clock.seconds, step)?;
    object.time = Some(Duration::from_secs_f64(step));
    *shown = Some(clock.shown());
    Ok(())
}

impl Renderer {
    /// IWN-023 (Q-2040): the inventory preview's renderer, which draws its `idle` clip by an [`IdleClock`].
    pub(crate) fn inventory() -> Self {
        Self {
            clock: Some(IdleClock::default()),
            ..Self::default()
        }
    }

    /// FAM-032A (Q-2416): the familiar pages' renderer: framed by IWN-023 with `fit`, whatever the player's form, and
    /// its clip advancing by the frame time as it draws, as the other area models do.
    pub(crate) fn companion() -> Self {
        Self {
            companion: true,
            ..Self::default()
        }
    }

    /// IWN-023 (Q-2040): one frame's update of the inventory preview's clock: restarts at world entry, a zone change
    /// and a change of form; adds the frame time while the inventory window is open in the world. Nothing for the
    /// other area models.
    pub(crate) fn tick_idle_clock(&mut self, front: &FrontRuntime) {
        if let Some(clock) = &mut self.clock {
            let open = front.screen() == crate::front::Screen::World && front.inventory_preview().is_some();
            clock.tick(RestartKey::of(front), open, f64::from(front.front_time().dt));
        }
    }

    /// Q-2040 (REF-033): pins the inventory preview's clock at `seconds` (a capture's `[[preview_phase]]`); `false`,
    /// changing nothing, for a renderer with no clock.
    #[cfg(feature = "dev")]
    pub(crate) fn pin_idle_clock(&mut self, seconds: f64) -> bool {
        self.clock.as_mut().map(|clock| clock.pin(seconds)).is_some()
    }

    /// Q-2040: the inventory preview's clock time, if it has one.
    #[cfg(feature = "dev")]
    pub(crate) fn idle_seconds(&self) -> Option<f64> {
        self.clock.as_ref().map(IdleClock::seconds)
    }

    /// Q-2040: the loaded model's `idle` clip ([`IdleBinding::idle`]), if a model with one is loaded.
    #[cfg(feature = "dev")]
    pub(crate) fn idle_clip(&self) -> Option<IdleClip> {
        let actor = self.actor.as_ref()?;
        let Preview::Character(character) = &actor.object.preview else {
            return None;
        };
        let clip = character.clips().get(actor.idle?)?;
        Some(IdleClip {
            start: clip.start,
            end: clip.end,
            rate: clip.rate,
        })
    }

    /// IWN-023: one frame of the area model `preview` asks for, lit by its light and the world's global `ambient`; the
    /// familiar pages' model (FAM-032A, Q-2567) by `fam.preview`'s light, and by the world's `support` light (ENV-051,
    /// as it is now; none without a world) too where `fam.preview.light.support` says so.
    pub(crate) fn prepare_preview(
        &mut self,
        front: &FrontRuntime,
        assets: &mut Assets,
        options: RenderOptions,
        preview: Option<PreviewRequest>,
        (ambient, support): ([f32; 3], Option<WorldLight>),
    ) -> Result<Option<wgpu::TextureView>> {
        let Some(PreviewRequest {
            rect: [l, t, r, b],
            dressing,
            angle,
            portrait,
        }) = preview
        else {
            return Ok(None);
        };
        let size = target_size([l, t, r, b]);
        if size.is_empty() {
            return Ok(None);
        }

        if matches!(
            dressing.source,
            LookSource::Player {
                race_class_look: None,
                form: None,
                ..
            }
        ) {
            return Ok(None);
        }
        let framing = area_framing(&front.content.profile, self.companion).ok_or("missing iwn.preview")?;
        // IXC-025 uses the live player's form for fit_form even when the portrait shows another look; a companion's
        // model (FAM-032A) is not the player's.
        let non_siege_form = !self.companion
            && front
                .player_preview_form()
                .is_some_and(|row| row.get("siege") == Some(Value::Bool(false)));
        let catalog = front.content.item_preview_catalog();
        if !self.update_model(&front.content.profile, catalog, assets, dressing, portrait)? {
            return Ok(None);
        }
        self.draw_model(
            assets,
            options,
            AreaDraw {
                size,
                angle,
                framing,
                non_siege_form,
                // IXC-025 lights its model with its own light.
                portrait_light: portrait.map(|portrait| portrait.light),
                ambient,
                support,
                elapsed: Duration::from_secs_f32(front.front_time().dt),
            },
        )
    }

    /// IWN-023: draws the model loaded for the newest dressing, if any, into its area's own target, framed and lit as
    /// [`AreaDraw::view`] says, whatever look it shows: a player's figure or an NPC's (FAM-032A) take the same light in
    /// the camera's frame.
    fn draw_model(
        &mut self,
        assets: &Assets,
        options: RenderOptions,
        draw: AreaDraw,
    ) -> Result<Option<wgpu::TextureView>> {
        let Some(actor) = &mut self.actor else {
            return Ok(None);
        };
        actor.object.placement.heading = draw.angle;
        // IWN-023 (Q-2040): the inventory preview shows its clock's time.
        if let Some(clock) = &self.clock {
            follow_clock(clock, &mut actor.object, actor.idle, &mut actor.shown)?;
        }
        let camera = preview_camera(actor.dimensions, draw.framing.inventory(), draw.non_siege_form);
        let view = draw.view(&camera, actor.dimensions.height);
        if self.scene.is_none() {
            self.scene = Some(SceneRenderer::new(&assets.gpu, options)?);
        }
        let Some(scene) = &mut self.scene else {
            return Ok(None);
        };
        Ok(Some(
            scene
                .prepare_lit(draw.size, assets, std::slice::from_mut(&mut actor.object), &view)?
                .into_texture(),
        ))
    }
}

/// IWN-023: an area model's framing and light: `iwn.preview`'s; for the familiar pages' model (`companion`)
/// `fam.preview`'s, or without it `iwn.preview`'s as it is (FAM-032A, Q-2567).
fn area_framing(profile: &Profile, companion: bool) -> Option<FamiliarPreview> {
    if companion {
        FamiliarPreview::for_familiar(profile)
    } else {
        InventoryPreview::from_profile(profile).map(FamiliarPreview::from)
    }
}

/// How an area model is drawn, past the model itself (IWN-023): its area's size, the angle it stands at, its framing
/// and light ([`area_framing`]) and whether the player's own non-siege form frames it (`fit_form`), a portrait's own
/// light in place of the framing's (IXC-025), the world's global ambient and its support light as it is now (none
/// without a world), and the frame time its clip advances by.
#[derive(Debug, Clone, Copy)]
struct AreaDraw {
    size: PixelSize,
    angle: f32,
    framing: FamiliarPreview,
    non_siege_form: bool,
    portrait_light: Option<PreviewLight>,
    ambient: [f32; 3],
    support: Option<WorldLight>,
    elapsed: Duration,
}

impl AreaDraw {
    /// The view of a model drawn `height` high (CHR-004 × its scale) through `camera`, sampling by the framing's
    /// `filter` (Q-2030): lit by the world's global ambient and by its one point light, a portrait's or the framing's,
    /// the latter raised by `by_height` × `height`; and by the world's support light too where the framing's light says
    /// `support` (FAM-032A, Q-2567).
    fn view(&self, camera: &Camera, height: f32) -> View {
        let own = self.framing.light;
        let light = self.portrait_light.unwrap_or_else(|| {
            let [x, y, z] = own.position;
            PreviewLight {
                position: [x, y + own.by_height * height, z],
                ..self.framing.inventory().light
            }
        });
        let view = View::area_model(
            camera,
            self.size,
            self.elapsed,
            self.ambient,
            light,
            self.framing.filter,
        );
        match self.support.filter(|_| own.support) {
            Some(support) => view.with_world_light(camera, &support),
            None => view,
        }
    }
}

impl Renderer {
    /// One frame's update of the model drawn for `dressing` (with `portrait`): the streamed model's uploads and
    /// fallbacks ([`Self::settle`]), then the newest dressing's load ([`Self::dress`]). `false`, changing nothing, for a
    /// portrait with no tables (`content`) to dress it by.
    fn update_model(
        &mut self,
        profile: &Profile,
        content: Option<&Catalog>,
        assets: &mut Assets,
        dressing: Dressing,
        portrait: Option<Portrait>,
    ) -> Result<bool> {
        // Before a new model is built this frame, so that its textures upload from the next frame on.
        self.settle(assets)?;
        if self
            .actor
            .as_ref()
            .is_some_and(|actor| actor.dressing == dressing)
        {
            // The model drawn is the newest dressing: a load of an older one is stale.
            self.loading = None;
            return Ok(true);
        }
        if portrait.is_some() && content.is_none() {
            return Ok(false);
        }
        self.dress(profile, content, assets, dressing, portrait)?;
        Ok(true)
    }

    /// Loads the model of `dressing` (with `portrait`'s base model) to replace the one drawn: on the worker pool when
    /// the host has one (ENG-041, ENG-042), as far as the loads' results are there, waiting for none of them
    /// (ENG-071); in place otherwise (captures and tools, whose set-up may wait), whole. Until the load finishes the
    /// previous model, if any, stays drawn, and nothing is drawn where there was none. A newer dressing drops an older
    /// one's load. A dressing that shows no model replaces the drawn one by none; an error leaves it.
    fn dress(
        &mut self,
        profile: &Profile,
        content: Option<&Catalog>,
        assets: &mut Assets,
        dressing: Dressing,
        portrait: Option<Portrait>,
    ) -> Result<()> {
        let mut loading = match self.loading.take() {
            Some(loading) if loading.dressing == dressing => loading,
            // An older dressing's load is dropped here, which cancels it.
            _ => Loading {
                dressing,
                portrait,
                step: Step::Start,
            },
        };
        let bindings = self
            .bindings
            .get_or_insert_with(|| Bindings::new(Some(profile), 0));
        match advance(
            &mut loading,
            &mut self.catalog,
            content,
            bindings,
            &self.log,
            assets,
        )? {
            None => self.loading = Some(loading),
            Some(shown) => {
                self.actor = shown.map(|shown| Actor {
                    dressing: loading.dressing,
                    object: shown.object,
                    dimensions: shown.dimensions,
                    idle: shown.idle,
                    shown: None,
                    streaming: shown.streaming,
                });
            }
        }
        Ok(())
    }

    /// A streamed model's pieces (ENG-041): uploads what has arrived within the frame's budget (REN-003, ENG-048) and,
    /// once every texture and plug mesh has finished, builds the model again from the same reads with the pieces that
    /// failed, which fall back to their slots' defaults as a model loaded in place does (a piece with no other default
    /// fails the preview, as it does there).
    fn settle(&mut self, assets: &mut Assets) -> Result<()> {
        let Some(actor) = &mut self.actor else {
            return Ok(());
        };
        let Some(streaming) = &mut actor.streaming else {
            return Ok(());
        };
        assets.upload_pending()?;
        let Preview::Character(character) = &actor.object.preview else {
            return Ok(());
        };
        let Some(failed) = character.failed_pieces() else {
            return Ok(());
        };
        if failed.is_empty() {
            actor.streaming = None;
            return Ok(());
        }
        streaming.failed.extend(failed);
        let mut character = assets.with_texture_quality(assets.texture_groups.characters, |assets| {
            Character::build_outfit(
                assets,
                &streaming.id,
                streaming.descriptor.clone(),
                Arc::clone(&streaming.animation),
                streaming.outfit.clone(),
                &streaming.reads,
                &streaming.failed,
            )
        })?;
        pose_idle(&mut character, actor.idle)?;
        actor.object.preview = Preview::Character(Box::new(character));
        actor.shown = None;
        Ok(())
    }
}

/// A model built for a dressing, before it is drawn.
#[derive(Debug)]
struct Shown {
    object: Object,
    dimensions: LookDimensions,
    idle: Option<usize>,
    streaming: Option<Box<Streaming>>,
}

/// Takes `loading` as far as its loads' results allow, without waiting for any: `None` while one is queued or
/// running; once it is done, the model to draw, or `None` when the dressing shows none. The tables are read once,
/// into `own`, when the front has none (`content`).
fn advance(
    loading: &mut Loading,
    own: &mut Option<Catalog>,
    content: Option<&Catalog>,
    bindings: &mut Bindings,
    log: &pool::LoadLog,
    assets: &mut Assets,
) -> Result<Option<Option<Shown>>> {
    let tasks = assets.tasks.clone();
    let tasks = tasks.as_ref();
    loop {
        loading.step = match std::mem::replace(&mut loading.step, Step::Start) {
            Step::Start if content.is_none() && own.is_none() => {
                let profile = assets.profile.clone();
                let resolver = Arc::clone(&assets.resolver);
                Step::Catalog(pool::PoolLoad::start(
                    tasks,
                    log,
                    "item preview tables",
                    move || {
                        Catalog::load(
                            &profile.profile,
                            (*profile.items).clone(),
                            &ReleaseProfile(&resolver),
                            profile.rules.as_ref(),
                        )
                        .map(Box::new)
                    },
                ))
            }
            Step::Start => {
                let Some(catalog) = content.or(own.as_ref()) else {
                    return Ok(Some(None));
                };
                let Some(row) = catalog.looks.select(loading.dressing.source) else {
                    return Ok(Some(None));
                };
                let id: AssetId = row.character.parse()?;
                // A portrait is sized by its base look's model (IXC-025), read with it when it is another character.
                let base = match (loading.portrait, loading.dressing.source) {
                    (
                        Some(_),
                        LookSource::Player {
                            race_class_look: Some(base),
                            ..
                        },
                    ) => catalog
                        .looks
                        .get(base)
                        .filter(|base| base.character != row.character)
                        .map(|base| base.character.to_string()),
                    _ => None,
                };
                let reader = OutfitReader::new(assets);
                Step::Model(pool::PoolLoad::start(
                    tasks,
                    log,
                    format!("preview model {id}"),
                    move || {
                        let descriptor = reader.descriptor(&id)?;
                        let animation = reader.animation(&descriptor)?;
                        let base = base.map(|base| -> Result<_> {
                            let descriptor = reader.descriptor(&base.parse()?)?;
                            let skeleton = Skeleton::from_slice(&read_kind(
                                reader.resolver(),
                                &descriptor.skeleton.parse()?,
                                AssetKind::Skeleton,
                            )?)?;
                            Ok((descriptor, skeleton))
                        });
                        Ok(Box::new(ReadModel {
                            id,
                            descriptor,
                            animation,
                            base,
                        }))
                    },
                ))
            }
            Step::Catalog(mut load) => match load.poll() {
                None => {
                    loading.step = Step::Catalog(load);
                    return Ok(None);
                }
                Some(catalog) => {
                    *own = Some(*catalog?);
                    Step::Start
                }
            },
            Step::Model(mut load) => {
                let Some(model) = load.poll() else {
                    loading.step = Step::Model(load);
                    return Ok(None);
                };
                let catalog = content.or(own.as_ref()).ok_or("missing item preview tables")?;
                let Some(dressed) =
                    dress_model(*model?, &loading.dressing, loading.portrait, catalog, bindings)?
                else {
                    return Ok(Some(None));
                };
                if tasks.is_none() {
                    return load_in_place(assets, *dressed, bindings).map(|shown| Some(Some(shown)));
                }
                let reader = OutfitReader::new(assets);
                let (descriptor, outfit) = (dressed.descriptor.clone(), dressed.outfit.clone());
                let description = format!("preview pieces {}", dressed.id);
                let load = pool::PoolLoad::start(tasks, log, description, move || {
                    Ok(reader.outfit(&descriptor, &outfit))
                });
                Step::Pieces(dressed, load)
            }
            Step::Pieces(dressed, mut load) => {
                let Some(reads) = load.poll() else {
                    loading.step = Step::Pieces(dressed, load);
                    return Ok(None);
                };
                return build_streamed(assets, *dressed, reads?, bindings).map(|shown| Some(Some(shown)));
            }
        };
    }
}

/// Dresses `model` as `dressing` with `catalog`'s tables, sized for `portrait` when there is one, on the frame thread
/// from memory; `None` for a dressing that shows no model.
fn dress_model(
    model: ReadModel,
    dressing: &Dressing,
    portrait: Option<Portrait>,
    catalog: &Catalog,
    bindings: &mut Bindings,
) -> Result<Option<Box<Dressed>>> {
    let ReadModel {
        id,
        descriptor,
        animation,
        base,
    } = model;
    let skeleton = animation.skeleton();
    let Some(outfit) = dressing.outfit(catalog, &descriptor, skeleton) else {
        return Ok(None);
    };
    let mut dimensions = outfit.dimensions;
    let scale = if let Some(portrait) = portrait {
        let LookSource::Player {
            race_class_look: Some(base_look),
            ..
        } = dressing.source
        else {
            return Ok(None);
        };
        let Some(base_row) = catalog.looks.get(base_look) else {
            return Ok(None);
        };
        let base_model = base.transpose()?;
        let (descriptor, skeleton) = base_model
            .as_ref()
            .map_or((&descriptor, skeleton), |(descriptor, skeleton)| {
                (descriptor, skeleton)
            });
        let height = skeleton.height(descriptor.scale[1]);
        if !height.is_finite() || height <= 0.0 {
            return Err(format!("{}: invalid preview model height {height}", base_row.character).into());
        }
        let normalization = portrait.normalization(height);
        dimensions.height *= normalization;
        dimensions.radius *= normalization;
        dressing.portrait_scale(portrait, height)
    } else {
        dressing.look_scale()
    };
    // IWN-023, IXC-025, WKC-110 (Q-2040): the model's `idle` clip is the world's binding lookup's.
    let binding = IdleBinding::of(bindings, &catalog.looks, dressing.source, &outfit);
    Ok(Some(Box::new(Dressed {
        id,
        descriptor,
        animation,
        outfit,
        dimensions,
        scale,
        binding,
    })))
}

/// The model of `dressed` loaded in place, its pieces read and their textures waited for, as a host with no worker
/// pool (captures, tools) loads it.
fn load_in_place(assets: &mut Assets, dressed: Dressed, bindings: &mut Bindings) -> Result<Shown> {
    let Dressed {
        id,
        descriptor,
        animation,
        outfit,
        dimensions,
        scale,
        binding,
    } = dressed;
    assets.with_texture_quality(assets.texture_groups.characters, |assets| {
        let character = Character::load_outfit(assets, &id, descriptor, animation, outfit)?;
        assets.textures.finish_pending(LOAD_TIMEOUT)?;
        character.check()?;
        let idle = binding.idle(bindings, id.as_str(), character.clips());
        shown(character, idle, scale, dimensions, None)
    })
}

/// The model of `dressed` built from `reads` on the frame thread (ENG-041): nothing is read or waited for, and its
/// textures and plug meshes stream in, drawn as stand-ins until uploaded.
fn build_streamed(
    assets: &mut Assets,
    dressed: Dressed,
    reads: OutfitReads,
    bindings: &mut Bindings,
) -> Result<Shown> {
    let Dressed {
        id,
        descriptor,
        animation,
        outfit,
        dimensions,
        scale,
        binding,
    } = dressed;
    let animation = Arc::new(animation);
    let failed = BTreeSet::new();
    let character = assets.with_texture_quality(assets.texture_groups.characters, |assets| {
        Character::build_outfit(
            assets,
            &id,
            descriptor.clone(),
            Arc::clone(&animation),
            outfit.clone(),
            &reads,
            &failed,
        )
    })?;
    let idle = binding.idle(bindings, id.as_str(), character.clips());
    let streaming = Streaming {
        id,
        descriptor,
        animation,
        outfit,
        reads,
        failed,
    };
    shown(character, idle, scale, dimensions, Some(Box::new(streaming)))
}

fn shown(
    mut character: Character,
    idle: Option<usize>,
    scale: f32,
    dimensions: LookDimensions,
    streaming: Option<Box<Streaming>>,
) -> Result<Shown> {
    pose_idle(&mut character, idle)?;
    let mut object: Object = Preview::Character(Box::new(character)).into();
    object.placement.scale = Vec3::splat(scale);
    Ok(Shown {
        object,
        dimensions,
        idle,
        streaming,
    })
}

/// Plays the model's `idle` clip, if it has one (IWN-023).
fn pose_idle(character: &mut Character, idle: Option<usize>) -> Result<()> {
    if let Some(idle) = idle
        && character.main() != idle
    {
        character.locomotion(idle, false)?;
    }
    Ok(())
}

impl FrontRuntime {
    pub(crate) fn player_preview_look(&self) -> Option<LookSource> {
        let character = &self.world_player()?.character.summary;
        let appearance = self
            .world_entities()
            .and_then(|store| store.own_entity())
            .map_or(character.appearance.as_slice(), |entity| {
                entity.outfit.appearance.as_slice()
            });
        let race_class_look = self
            .content
            .profile
            .front_data()
            .creation
            .looks(u32::from(character.race), u32::from(character.class));
        Some(LookSource::Player {
            race_class_look,
            appearance: Appearance {
                face: appearance.first().copied().map(u32::from),
                hair: appearance.get(1).copied().map(u32::from),
            },
            form: None,
        })
    }

    /// Model inputs for the inventory window, with its own configured turn.
    pub fn inventory_character_preview(&self) -> Option<PreviewRequest> {
        self.own_worn_preview(self.inventory_preview()?)
    }

    /// As [Self::equipped_preview], with the own player's wear overlays (ITM-077, Q-1571): the same
    /// worn durability the world dresses the own character with.
    pub(crate) fn own_worn_preview(
        &self,
        place: (cs_formats::layout::Rect, Vec<(u8, u32)>),
    ) -> Option<PreviewRequest> {
        let mut preview = self.equipped_preview(place)?;
        preview.dressing.wear = self
            .world_entities()
            .and_then(|store| store.own_entity())
            .map_or(WornWear::Unknown, |own| own.worn_wear(true));
        Some(preview)
    }

    pub(crate) fn equipped_preview(
        &self,
        (rect, equipment): (cs_formats::layout::Rect, Vec<(u8, u32)>),
    ) -> Option<PreviewRequest> {
        let settings = InventoryPreview::from_profile(&self.content.profile)?;
        let mut source = self.player_preview_look()?;
        if let LookSource::Player { form, .. } = &mut source {
            *form = self.player_preview_form().map(FormLook::from_row);
        }
        Some(PreviewRequest {
            rect,
            angle: settings.turn.to_radians(),
            dressing: Dressing {
                source,
                equipment,
                cloak: None,
                wear: WornWear::Unknown,
            },
            portrait: None,
        })
    }

    fn player_preview_form(&self) -> Option<cs_formats::table::RowRef<'_>> {
        let id = self.world_entities()?.own_entity()?.outfit.form?;
        self.content.tables.get("forms")?.get(id)
    }
}

/// IWN-023: the model renders into a target of exactly its area's size, composited over that area only, so
/// nothing of it reaches past the control's rectangle whatever the model's width.
fn target_size([l, t, r, b]: cs_formats::layout::Rect) -> PixelSize {
    PixelSize {
        width: r.saturating_sub(l).max(0) as u32,
        height: b.saturating_sub(t).max(0) as u32,
    }
}

pub(crate) fn turn_preview(angle: f32, delta: f32) -> f32 {
    (angle + delta + 180.0).rem_euclid(360.0) - 180.0
}

fn preview_camera(dimensions: LookDimensions, settings: InventoryPreview, non_siege_form: bool) -> Camera {
    let height = if non_siege_form {
        (dimensions.height * settings.fit_form).max(2.0 * dimensions.radius)
    } else {
        dimensions.height * settings.fit
    };
    let target = Vec3::Y * (height * 0.5);
    // The eye distance only sets depth. Leave room for the actor on both sides of the pivot.
    let distance = target.y + dimensions.radius + 1.0;
    Camera {
        target,
        distance,
        far: 2.0 * distance,
        yaw: PI,
        pitch: -settings.pitch.to_radians(),
        orthographic_height: Some(height),
        ..Camera::default()
    }
}

/// The world's animation bindings of a synthetic profile whose binding table (ENT-056) is `rows`.
#[cfg(test)]
pub(crate) fn bindings_with(rows: &str) -> Bindings {
    use cs_profile::{
        MemorySource,
        engine::{engine_tables, profile_schema},
    };
    let source = MemorySource::new()
        .with(
            "profile/profile.toml",
            "name='fixture'\nversion='1.0.0'\nprofile_api='3.0'\n",
        )
        .with("profile/entities/bindings.toml", rows)
        // Profile files only: the rows' looks name no looks table.
        .with_deferred_references();
    let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
    assert_eq!(
        profile.animation_bindings().len(),
        rows.matches("[[binding]]").count()
    );
    Bindings::new(Some(&profile), 0)
}

#[cfg(test)]
mod tests {
    use cs_render::shading::LightKind;

    use super::*;

    fn preview_settings() -> InventoryPreview {
        use cs_profile::engine::{engine_tables, profile_schema};
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        InventoryPreview::from_profile(&profile).unwrap()
    }

    #[test]
    fn t_iwn_023_preview_uses_the_fitted_height_and_control_aspect() {
        let settings = preview_settings();
        let dimensions = LookDimensions {
            height: 1.8,
            radius: 0.9,
            scale: [1.0; 3],
        };
        let size = PixelSize {
            width: 155,
            height: 270,
        };
        let camera = preview_camera(dimensions, settings, false);
        let view = View::preview(&camera, size, Duration::ZERO, Default::default());
        let project = |point: Vec3| view.clip().project_point3(point);
        let fitted = dimensions.height * settings.fit;
        let centre = Vec3::Y * (fitted * 0.5);
        let projected_centre = project(centre);
        assert!(projected_centre.x.abs() < 1e-6 && projected_centre.y.abs() < 1e-6);
        assert_eq!(camera.pitch, -settings.pitch.to_radians());
        assert!(camera.eye().z > 0.0);
        let left = cs_world::movement::facing(turn_preview(0.0, -20.0).to_radians());
        let right = cs_world::movement::facing(turn_preview(0.0, 20.0).to_radians());
        assert!(left.dot(camera.right()) < 0.0);
        assert!(right.dot(camera.right()) > 0.0);

        let projected_height = |up| {
            (project(centre + up * (dimensions.height * 0.5)).y
                - project(centre - up * (dimensions.height * 0.5)).y)
                * size.height as f32
                * 0.5
        };
        let pixels = size.height as f32 / settings.fit;
        assert!((projected_height(camera.up()) - pixels).abs() <= 1.0);
        assert!((projected_height(Vec3::Y) - pixels * camera.pitch.cos()).abs() < 1e-4);
        let half_width = fitted * size.width as f32 / size.height as f32 * 0.5;
        assert!((project(centre + camera.right() * half_width).x - 1.0).abs() < 1e-6);
    }

    #[test]
    fn t_iwn_023_a_wide_model_is_cut_at_its_area() {
        let settings = preview_settings();
        // A broad synthetic character: shoulders and shield reach 1.6 m either side, wider than its area.
        let dimensions = LookDimensions {
            height: 2.0,
            radius: 1.6,
            scale: [1.0; 3],
        };
        let rect = [195, 215, 402, 572];
        let size = target_size(rect);
        assert_eq!((size.width, size.height), (207, 357));
        let camera = preview_camera(dimensions, settings, false);
        // Only the height fits the view; the width does not widen it (F × the area's width ÷ height).
        assert_eq!(camera.orthographic_height, Some(dimensions.height * settings.fit));
        let view = View::preview(&camera, size, Duration::ZERO, Default::default());
        let project = |point: Vec3| view.clip().project_point3(point);
        let fitted = dimensions.height * settings.fit;
        let centre = Vec3::Y * (fitted * 0.5);
        let half_width = fitted * size.width as f32 / size.height as f32 * 0.5;
        // The view volume's sides are the area's sides...
        for side in [-1.0, 1.0] {
            let x = project(centre + camera.right() * (side * half_width)).x;
            assert!((x - side).abs() < 1e-5, "{x}");
        }
        // ...so the parts past them fall outside it and are clipped, not drawn over the neighbouring slots.
        for side in [-1.0, 1.0] {
            let x = project(centre + camera.right() * (side * dimensions.radius)).x;
            assert!(x.abs() > 1.0, "{x}");
        }
    }

    #[test]
    fn non_siege_form_fit_uses_the_larger_of_padded_height_and_diameter() {
        let settings = preview_settings();
        for (radius, expected) in [(1.0, 3.0), (2.0, 4.0)] {
            let dimensions = LookDimensions {
                height: 2.0,
                radius,
                scale: [1.0; 3],
            };
            let camera = preview_camera(dimensions, settings, true);
            assert_eq!(camera.orthographic_height, Some(expected));
            assert_eq!(camera.target.y, expected * 0.5);
        }
    }

    #[test]
    fn inventory_preview_light_uses_the_camera_s_horizontal_frame_from_the_model_origin() {
        let settings = preview_settings();
        let camera = preview_camera(
            LookDimensions {
                height: 1.8,
                radius: 0.9,
                scale: [1.0; 3],
            },
            settings,
            false,
        );
        let lamp = PreviewLight {
            position: [3.0, 2.0, 10.0],
            ..settings.light
        };
        let size = PixelSize::new(155, 270);
        let view = View::area_model(&camera, size, Duration::ZERO, [0.0; 3], lamp, settings.filter);
        let [light] = view.lights.as_slice() else {
            panic!("expected one light");
        };
        let LightKind::Point {
            position,
            attenuation,
            range,
        } = light.kind
        else {
            panic!("expected point light");
        };
        // Q-2017: the view is pitched, the light is not.
        assert!(settings.pitch.abs() > 1.0);
        assert!((camera.right() - Vec3::X).length() < 1e-5);
        let expected = Vec3::new(3.0, 2.0, 10.0);
        assert!((position - expected).length() < 1e-5, "{position:?}");
        assert_eq!(attenuation, [0.5, 0.0, 0.0]);
        assert_eq!(range, 100.0);
        // Q-2030: the colour is the light's diffuse only, with no specular or ambient term of its own.
        assert_eq!(light.diffuse, [220.0 / 255.0, 1.0, 220.0 / 255.0]);
        assert_eq!(light.specular, [0.0; 3]);
        assert_eq!(light.ambient, [0.0; 3]);
    }

    /// `fam.preview` as the familiar pages' layout sets it (Q-2567).
    const FAM_PREVIEW: &str = "[fam.preview]\nfit = 1.25\nfit_form = 1.25\npitch = 11.31\nturn = 0\n\
                               filter = 'point'\n[fam.preview.light]\nposition = [-2, 0, 5]\nby_height = 2\n\
                               colour = 0xFFFFFFFF\nattenuation = 0.3\nrange = 100\nsupport = true";

    /// The profile's defaults with `companions` as its familiar pages' file.
    fn companions_profile(companions: &str) -> Profile {
        use cs_profile::{
            MANIFEST_ID, MemorySource,
            engine::{engine_tables, familiar_profile, profile_schema},
        };
        let source = MemorySource::new()
            .with_deferred_references()
            .with(
                MANIFEST_ID,
                "name='preview-test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['companions_ui']",
            )
            .with(familiar_profile::FILE, companions);
        Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap()
    }

    /// A world's support light (ENV-051) at some moment.
    fn support_light() -> WorldLight {
        WorldLight {
            source: cs_world::environment::LightSource::Directional {
                direction: [0.0, -0.6, 0.8],
            },
            diffuse: [0.25, 0.5, 0.75],
            ambient: [0.1, 0.2, 0.3],
            specular: [0.0; 3],
        }
    }

    /// A model `height` high, as tall as it is wide.
    fn dimensions(height: f32) -> LookDimensions {
        LookDimensions {
            height,
            radius: height * 0.5,
            scale: [1.0; 3],
        }
    }

    /// The view an area model of `height` is drawn by with `framing`, the world's global ambient 0.1 and its support
    /// light `support`, through the camera that frames it.
    fn area_view(framing: FamiliarPreview, support: Option<WorldLight>, height: f32) -> (Camera, View) {
        let camera = preview_camera(dimensions(height), framing.inventory(), false);
        let draw = AreaDraw {
            size: PixelSize::new(155, 270),
            angle: framing.turn.to_radians(),
            framing,
            non_siege_form: false,
            portrait_light: None,
            ambient: [0.1; 3],
            support,
            elapsed: Duration::ZERO,
        };
        let view = draw.view(&camera, height);
        (camera, view)
    }

    /// A light's point placement: its position, attenuation and range.
    fn point(light: &cs_render::shading::Light) -> (Vec3, [f32; 3], f32) {
        let LightKind::Point {
            position,
            attenuation,
            range,
        } = light.kind
        else {
            panic!("expected a point light: {light:?}");
        };
        (position, attenuation, range)
    }

    /// FAM-032A (Q-2567): without `fam.preview` the familiar pages' model is framed and lit as by `iwn.preview`, as
    /// every other area model is: its one point light, unraised, and no support light though a world offers one. Set,
    /// `fam.preview` changes nothing for the other area models.
    #[test]
    fn fam_032a_q2567_without_fam_preview_the_familiar_area_is_drawn_as_by_iwn_preview() {
        let profile = companions_profile("");
        assert_eq!(FamiliarPreview::from_profile(&profile), None);
        let inventory = InventoryPreview::from_profile(&profile).unwrap();
        for companion in [false, true] {
            let framing = area_framing(&profile, companion).unwrap();
            assert_eq!(framing.inventory(), inventory, "companion: {companion}");
            for height in [1.8, 3.6] {
                let (camera, view) = area_view(framing, Some(support_light()), height);
                let expected = View::area_model(
                    &camera,
                    PixelSize::new(155, 270),
                    Duration::ZERO,
                    [0.1; 3],
                    inventory.light,
                    inventory.filter,
                );
                let [light] = view.lights.as_slice() else {
                    panic!("companion {companion}: one light, not {}", view.lights.len());
                };
                assert_eq!(point(light), point(&expected.lights[0]), "companion {companion}");
                assert_eq!(light.diffuse, expected.lights[0].diffuse);
                assert_eq!((light.ambient, light.specular), ([0.0; 3], [0.0; 3]));
                assert_eq!(view.ambient, [0.1; 3]);
                assert_eq!(view.fixed_sampling, expected.fixed_sampling);
            }
        }
        let set = companions_profile(FAM_PREVIEW);
        assert_eq!(
            area_framing(&set, false).unwrap().inventory(),
            InventoryPreview::from_profile(&set).unwrap()
        );
        assert_ne!(area_framing(&set, true), area_framing(&set, false));
    }

    /// FAM-032A (Q-2567): with `fam.preview` the familiar pages' model is framed by it and lit from its light's
    /// position, raised by `by_height` × the model's drawn height, in the camera's horizontal frame.
    #[test]
    fn fam_032a_q2567_fam_preview_lights_from_its_position_raised_by_the_model_s_height() {
        let profile = companions_profile(FAM_PREVIEW);
        let framing = area_framing(&profile, true).unwrap();
        assert_eq!(Some(framing), FamiliarPreview::from_profile(&profile));
        assert_eq!(
            [framing.fit, framing.fit_form, framing.pitch, framing.turn],
            [1.25, 1.25, 11.31, 0.0]
        );
        for height in [1.8, 3.6] {
            let (camera, view) = area_view(framing, None, height);
            assert_eq!(camera.orthographic_height, Some(height * 1.25));
            let [light] = view.lights.as_slice() else {
                panic!("one light, not {}", view.lights.len());
            };
            let (position, attenuation, range) = point(light);
            // The camera looks along the world's −z, so its frame is the world's.
            assert!((camera.right() - Vec3::X).length() < 1e-5);
            let expected = Vec3::new(-2.0, 2.0 * height, 5.0);
            assert!(
                (position - expected).length() < 1e-4,
                "height {height}: {position:?}, not {expected:?}"
            );
            assert_eq!((attenuation, range), ([0.3, 0.0, 0.0], 100.0));
            assert_eq!(light.diffuse, [1.0; 3]);
        }
    }

    /// FAM-032A (Q-2567): `fam.preview.light.support` adds the world's support light as it is at that moment, its
    /// colours (diffuse and ambient) as they are and its direction read with the camera looking along the world's −z;
    /// without a world, nothing.
    #[test]
    fn fam_032a_q2567_support_adds_the_world_s_support_light_as_it_is_now() {
        let framing = area_framing(&companions_profile(FAM_PREVIEW), true).unwrap();
        assert!(framing.light.support);
        let support = support_light();
        for moment in [
            support,
            WorldLight {
                diffuse: [1.0, 0.9, 0.8],
                ..support
            },
        ] {
            let (camera, view) = area_view(framing, Some(moment), 1.8);
            // The view is pitched; the light's frame is not (Q-2017).
            assert!(camera.pitch.abs() > 0.1);
            let [own, light] = view.lights.as_slice() else {
                panic!("its own light and the support light, not {}", view.lights.len());
            };
            point(own);
            assert_eq!(
                (light.diffuse, light.ambient, light.specular),
                (moment.diffuse, moment.ambient, moment.specular)
            );
            let LightKind::Directional { direction } = light.kind else {
                panic!("the support light is directional: {light:?}");
            };
            assert!(
                (direction - Vec3::new(0.0, -0.6, 0.8)).length() < 1e-5,
                "{direction:?}"
            );
        }
        let (_, view) = area_view(framing, None, 1.8);
        assert_eq!(view.lights.len(), 1, "no world, no support light");
    }

    #[test]
    fn itm_077_the_inventory_preview_shows_the_own_wear_the_world_uses() {
        use cs_proto as wire;
        let mut fixture = crate::front::social_test::Fixture::new("", &[], |_| {});
        let wear = |front: &FrontRuntime| {
            let world = front
                .world_entities()
                .unwrap()
                .own_entity()
                .unwrap()
                .worn_wear(true);
            let preview = front.own_worn_preview(([0, 0, 155, 270], Vec::new())).unwrap();
            assert_eq!(preview.dressing.wear, world);
            // Other previews of the own character show no overlays.
            let plain = front.equipped_preview(([0, 0, 155, 270], Vec::new())).unwrap();
            assert_eq!(plain.dressing.wear, WornWear::Unknown);
            world
        };
        // Before the inventory copy, the own player's `EntityLooks.wear` (Q-1571).
        assert_eq!(wear(&fixture.front), WornWear::Percent(Vec::new()));
        fixture.reply(wire::ServerMessage::EntityLooks(wire::EntityLooks {
            id: 1,
            appearance: vec![],
            equipment: vec![],
            form: 0,
            wear: Some(vec![wire::WearEntry { slot: 7, percent: 20 }]),
        }));
        assert_eq!(wear(&fixture.front), WornWear::Percent(vec![(7, 20)]));
        // Then the choices from the inventory copy, here with nothing worn.
        fixture.reply(wire::ServerMessage::Inventory(wire::Inventory {
            money: 0,
            weight: 0,
            capacity: 0,
            areas: vec![],
            slots: vec![],
        }));
        assert_eq!(wear(&fixture.front), WornWear::Chosen(Vec::new()));
    }

    const KEY: RestartKey = RestartKey {
        entries: 1,
        form: None,
    };

    /// IWN-023 (Q-2040): the preview's `idle` clock starts at the first update, adds the frame time only on frames when
    /// the window is open, and keeps its time while the window is closed and when it opens again.
    #[test]
    fn iwn_023_the_idle_clock_advances_only_while_the_window_is_open() {
        let mut clock = IdleClock::default();
        clock.tick(KEY, false, 0.05);
        assert_eq!(clock.seconds(), 0.0);
        for _ in 0..4 {
            clock.tick(KEY, true, 0.25);
        }
        assert_eq!(clock.seconds(), 1.0);
        // Closed: ten seconds of frames add nothing.
        for _ in 0..200 {
            clock.tick(KEY, false, 0.05);
        }
        assert_eq!(clock.seconds(), 1.0);
        // Opening again does not restart it; a long first frame counts whole.
        clock.tick(KEY, true, 0.5);
        assert_eq!(clock.seconds(), 1.5);
        // A frame time that is no time adds nothing.
        clock.tick(KEY, true, f64::NAN);
        clock.tick(KEY, true, -1.0);
        assert_eq!(clock.seconds(), 1.5);
    }

    /// IWN-023 (Q-2040): world entry and a zone change (each a new count of the front's restarts) and a change of form
    /// restart the clock at the clip's first frame, open or closed; nothing else does.
    #[test]
    fn iwn_023_the_idle_clock_restarts_at_world_entry_zone_change_and_form_change() {
        let mut clock = IdleClock::default();
        let run = |clock: &mut IdleClock, key| {
            clock.tick(key, true, 0.5);
            clock.tick(key, true, 0.5);
            clock.seconds()
        };
        assert_eq!(run(&mut clock, KEY), 1.0);
        let zone = RestartKey { entries: 2, ..KEY };
        // The restart frame's own time counts: a restart sets 0, then the open frame adds its time.
        assert_eq!(run(&mut clock, zone), 1.0);
        // Restarted while closed: the clip shows its first frame when the window opens.
        clock.tick(KEY, false, 0.5);
        assert_eq!(clock.seconds(), 0.0);
        let form = RestartKey { form: Some(4), ..KEY };
        assert_eq!(run(&mut clock, form), 1.0);
        assert_eq!(run(&mut clock, form), 2.0);
        let back = RestartKey { form: None, ..form };
        assert_eq!(run(&mut clock, back), 1.0);
    }

    /// IWN-023 (Q-2040): a model drawn at the clock's last restart advances by what the clock added since; a new model
    /// (dressed again for an equipment change) is set to the clock's time, not the clip's first frame; after a
    /// restart, a model already drawn is set back to 0.
    #[test]
    fn iwn_023_a_model_dressed_again_goes_on_at_the_clocks_time() {
        let mut clock = IdleClock::default();
        clock.tick(KEY, true, 0.75);
        let drawn = clock.shown();
        assert_eq!(clock.reach(Some(drawn)), Ok(0.0));
        clock.tick(KEY, true, 0.25);
        assert_eq!(clock.reach(Some(drawn)), Ok(0.25));
        // An equipment change loads a new model: it shows the clock's time.
        assert_eq!(clock.reach(None), Err(1.0));
        let drawn = clock.shown();
        clock.tick(RestartKey { entries: 2, ..KEY }, true, 0.25);
        assert_eq!(clock.reach(Some(drawn)), Err(0.25));
    }

    /// IWN-023 (Q-2040): the clip time shows the frame `start` + `rate` × the time wrapped by the clip's length; a clip
    /// that does not advance shows its first frame.
    #[test]
    fn iwn_023_idle_frame_wraps_by_the_clips_length() {
        let mut clip = Clip::new("idle", 10.0, 40.0);
        clip.rate = 20.0;
        for (seconds, frame) in [
            (0.0, 10.0),
            (0.5, 20.0),
            (1.49, 39.8),
            (1.5, 10.0),
            (2.3, 26.0),
            (31.5, 10.0),
        ] {
            assert!(
                (idle_frame(&clip, seconds) - frame).abs() < 1e-3,
                "{seconds}: {}",
                idle_frame(&clip, seconds)
            );
        }
        clip.rate = 0.0;
        assert_eq!(idle_frame(&clip, 2.3), 10.0);
        let one = Clip::new("idle", 5.0, 5.0);
        assert_eq!(idle_frame(&one, 2.3), 5.0);
    }

    /// Q-2040 (REF-033): a `[[preview_phase]]` pin sets the clock to its seconds whatever it had added up: the drawn
    /// model is set to the clip at that time (wrapped when drawn), and the clock goes on from it.
    #[test]
    fn q2040_a_pin_shows_the_clip_at_its_seconds_and_the_clock_goes_on() {
        let mut clock = IdleClock::default();
        clock.tick(KEY, true, 4.0);
        let drawn = clock.shown();
        clock.pin(2.3);
        assert_eq!(clock.seconds(), 2.3);
        assert_eq!(clock.reach(Some(drawn)), Err(2.3));
        let mut clip = Clip::new("idle", 10.0, 40.0);
        clip.rate = 20.0;
        assert!((idle_frame(&clip, clock.seconds()) - 26.0).abs() < 1e-3);
        let drawn = clock.shown();
        clock.tick(KEY, true, 0.05);
        assert!((clock.seconds() - 2.35).abs() < 1e-12);
        assert!(
            clock
                .reach(Some(drawn))
                .is_ok_and(|seconds| (seconds - 0.05).abs() < 1e-12)
        );
        // Pinning again at the same time still sets a model drawn since.
        let drawn = clock.shown();
        clock.pin(2.35);
        assert!(clock.reach(Some(drawn)).is_err());
        // The renderer with the clock pins it; the other area models have none.
        #[cfg(feature = "dev")]
        {
            let mut inventory = Renderer::inventory();
            assert!(inventory.pin_idle_clock(0.4));
            assert_eq!(inventory.idle_seconds(), Some(0.4));
            let mut other = Renderer::default();
            assert!(!other.pin_idle_clock(0.4));
            assert_eq!(other.idle_seconds(), None);
        }
    }

    /// IWN-023 (Q-2040): the front counts world entry (`EnterWorld`) and each `ZoneChange` in the preview's restart
    /// key, and the own character's form; a teleport within the zone and a look change keep the key.
    #[test]
    fn iwn_023_world_entry_zone_change_and_form_change_the_restart_key() {
        use cs_proto as wire;
        let mut fixture = crate::front::social_test::Fixture::new("", &[], |_| {});
        let entered = RestartKey::of(&fixture.front);
        assert_eq!(entered.entries, 1);
        fixture.reply(wire::ServerMessage::Teleport(wire::Teleport {
            position: [3.0, 0.0, 3.0],
            heading: 0.0,
        }));
        let looks = |form: u32| {
            wire::ServerMessage::EntityLooks(wire::EntityLooks {
                id: 1,
                appearance: vec![],
                equipment: vec![wire::EquipmentEntry { slot: 1, item: 200 }],
                form,
                wear: None,
            })
        };
        fixture.reply(looks(0));
        assert_eq!(RestartKey::of(&fixture.front), entered);
        fixture.reply(looks(3));
        let formed = RestartKey::of(&fixture.front);
        assert_eq!(formed.entries, 1);
        assert_ne!(formed.form, entered.form);
        fixture.reply(wire::ServerMessage::ZoneChange(wire::ZoneChange {
            zone: 8,
            position: [0.0; 3],
            heading: 0.0,
        }));
        assert_eq!(RestartKey::of(&fixture.front).entries, 2);
    }

    /// A synthetic clip table whose clips are named `names`, each of 30 frames.
    fn clip_table(names: &[&str]) -> ClipTable {
        ClipTable::new(
            names
                .iter()
                .enumerate()
                .map(|(index, name)| {
                    let start = 30.0 * index as f32;
                    Clip::new(*name, start, start + 30.0)
                })
                .collect(),
        )
        .unwrap()
    }

    /// The binding context of an unarmed player in look `look`.
    fn player(look: u32) -> IdleBinding {
        IdleBinding {
            kind: AnimationKind::Player,
            look: Some(look),
            weapon: "none".into(),
        }
    }

    /// IWN-023, ENT-056 (Q-2040): a model whose clips are numbered, not named, takes its `idle` clip from the binding
    /// row for `idle` (steps 1 to 4): the row for its look before the row for every look, and the kind it is drawn as.
    /// A row listing several clips gives its first (no draw among them), however often it is read.
    #[test]
    fn iwn_023_the_preview_idle_clip_is_the_binding_rows_clip() {
        let mut bindings = bindings_with(
            "[[binding]]\nkind = ['player']\naction = 'idle'\nclips = [2]\n\n\
             [[binding]]\nkind = ['player']\nlooks = [7]\naction = 'idle'\nclips = [3, 1]\nchoice = 'random'\n\n\
             [[binding]]\nkind = ['form']\naction = 'idle'\nclips = [1]\n",
        );
        let clips = clip_table(&["0", "1", "2", "3"]);
        assert_eq!(player(1).idle(&mut bindings, "synthetic", &clips), Some(2));
        for _ in 0..8 {
            assert_eq!(player(7).idle(&mut bindings, "synthetic", &clips), Some(3));
        }
        let form = IdleBinding {
            kind: AnimationKind::Form,
            ..player(1)
        };
        assert_eq!(form.idle(&mut bindings, "synthetic", &clips), Some(1));
        // The row wins over a clip named `idle`.
        let named = clip_table(&["idle", "1", "2", "3"]);
        assert_eq!(player(1).idle(&mut bindings, "synthetic", &named), Some(2));
    }

    /// IWN-023, ENT-056 step 5 (Q-2040): with no row for the model, a clip named `idle` is its `idle` clip.
    #[test]
    fn iwn_023_with_no_binding_row_a_clip_named_idle_is_the_preview_idle_clip() {
        let mut bindings = bindings_with(
            "[[binding]]\nkind = ['npc']\naction = 'idle'\nclips = [0]\n\n\
             [[binding]]\nkind = ['player']\naction = 'walk'\nclips = [0]\n",
        );
        let clips = clip_table(&["0", "walk", "idle"]);
        assert_eq!(player(1).idle(&mut bindings, "synthetic", &clips), Some(2));
    }

    /// IWN-023, ENT-056 step 7 (Q-2040): with neither a row nor a clip named `idle`, the `idle` clip is clip 0; a model
    /// with no clips has none.
    #[test]
    fn iwn_023_with_neither_row_nor_named_clip_the_preview_idle_clip_is_clip_zero() {
        let mut bindings = bindings_with("[[binding]]\nkind = ['player']\naction = 'walk'\nclips = [2]\n");
        let clips = clip_table(&["0", "1", "2"]);
        assert_eq!(player(1).idle(&mut bindings, "synthetic", &clips), Some(0));
        let rigid = ClipTable::new(Vec::new()).unwrap();
        assert_eq!(player(1).idle(&mut bindings, "synthetic", &rigid), None);
    }

    /// IWN-023, ENT-054 (Q-2040): the preview binds as the world does: a player as a player in its look; in a form that
    /// does not keep its animations as `form` in the form's look; in one that keeps them as a player in its base look
    /// (its look when it has none); an NPC as an NPC.
    #[test]
    fn iwn_023_the_preview_binds_a_form_as_the_world_does() {
        let form = |keep_animations| FormLook {
            look: Some(40),
            scale: 1.0,
            keep_animations,
            right_hand: None,
            left_hand: None,
        };
        let player = |form| LookSource::Player {
            race_class_look: Some(4),
            appearance: Appearance::default(),
            form,
        };
        assert_eq!(
            IdleBinding::kind_and_look(player(None), 4, Some(4)),
            (AnimationKind::Player, Some(4))
        );
        assert_eq!(
            IdleBinding::kind_and_look(player(Some(form(false))), 40, Some(4)),
            (AnimationKind::Form, Some(40))
        );
        assert_eq!(
            IdleBinding::kind_and_look(player(Some(form(true))), 40, Some(4)),
            (AnimationKind::Player, Some(4))
        );
        assert_eq!(
            IdleBinding::kind_and_look(player(Some(form(true))), 40, None),
            (AnimationKind::Player, Some(40))
        );
        let npc = LookSource::Npc {
            template_look: Some(9),
            scale: 1.0,
        };
        assert_eq!(
            IdleBinding::kind_and_look(npc, 9, None),
            (AnimationKind::Npc, Some(9))
        );
    }

    /// IWN-023, Q-2033: headless area model draws composited over a window as the UI shows them.
    #[cfg(all(feature = "gpu", feature = "dev"))]
    mod gpu {
        use cs_engine::assets::RuntimeProfile;
        use cs_formats::gltf::{
            AccessorData, AccessorSpec, CS_MATERIAL, ElementType, GlbBuilder, Mesh, Node, Primitive, Scene,
        };
        use cs_formats::mesh::{Blend, BlendFactor, Material};
        use cs_platform::config::{Player, Registry};
        use cs_profile::engine::items_ui::{FamiliarLight, PreviewFilter};
        use cs_render::settings::{RenderSettings, config_keys};
        use cs_render::{ColourPipeline, GpuDevice, OffscreenTarget, ui::UiRenderer};
        use cs_ui::draw::{UiDrawList, UiFilter, UiQuad, UiTexture};

        use std::time::Instant;

        use super::*;
        use crate::capture::Content;
        use cs_engine::tasks::{PoolConfig, TaskPool};

        /// Three 1 m columns, 10 pixels each.
        const SIZE: PixelSize = PixelSize::new(30, 10);
        /// The window under the area: packed ARGB, and its channels.
        const WINDOW: u32 = 0xFF20_40C0;
        const WINDOW_RGB: [f32; 3] = [32.0, 64.0, 192.0];

        /// A two-sided 1 m quad on the origin facing +z, drawn with `material`.
        fn quad(material: &Material) -> Vec<u8> {
            let mut builder = GlbBuilder::new();
            let corners = [[-0.5, -0.5], [0.5, -0.5], [0.5, 0.5], [-0.5, 0.5]];
            let positions = corners.iter().flat_map(|&[x, y]| [x, y, 0.0]).collect();
            let position = builder
                .add_accessor(
                    AccessorSpec::new(AccessorData::F32(positions), ElementType::Vec3)
                        .vertex()
                        .bounds(),
                )
                .unwrap();
            let normal = builder
                .add_accessor(
                    AccessorSpec::new(AccessorData::F32([0.0, 0.0, 1.0].repeat(4)), ElementType::Vec3)
                        .vertex(),
                )
                .unwrap();
            let indices = builder
                .add_accessor(
                    AccessorSpec::new(AccessorData::U16(vec![0, 1, 2, 0, 2, 3]), ElementType::Scalar).index(),
                )
                .unwrap();
            let mut primitive = Primitive::default();
            primitive.attributes.insert("POSITION".into(), position);
            primitive.attributes.insert("NORMAL".into(), normal);
            primitive.indices = Some(indices);
            let mut gltf_material = cs_formats::gltf::Material::default();
            gltf_material
                .extensions
                .insert(CS_MATERIAL.into(), material.to_json());
            builder.document_mut().materials.push(gltf_material);
            builder.require_extension(CS_MATERIAL);
            primitive.material = Some(0);
            let document = builder.document_mut();
            let mut mesh = Mesh::default();
            mesh.primitives.push(primitive);
            document.meshes.push(mesh);
            let mut node = Node::default();
            node.mesh = Some(0);
            document.nodes.push(node);
            let mut scene = Scene::default();
            scene.nodes.push(0);
            document.scenes.push(scene);
            builder.finish().unwrap()
        }

        /// A material whose colour is `rgb` whatever the light, with diffuse alpha `alpha`, blended by `blend`.
        fn flat(rgb: [f32; 3], alpha: f32, blend: Blend) -> Material {
            let [r, g, b] = rgb;
            let mut material = Material::default();
            material.diffuse = [0.0, 0.0, 0.0, alpha];
            material.ambient = [0.0, 0.0, 0.0, 1.0];
            material.emissive = [r, g, b, 1.0];
            material.blend = blend;
            material.two_sided = true;
            material
        }

        /// The direct draw of colour `rgb` (0–1) at alpha `alpha` over `under` (0–255): SRCALPHA/INVSRCALPHA.
        fn over(rgb: [f32; 3], alpha: f32, under: [f32; 3]) -> [f32; 3] {
            std::array::from_fn(|channel| alpha * rgb[channel] * 255.0 + (1.0 - alpha) * under[channel])
        }

        /// IWN-023, Q-2033: an area model drawn into its own target and composited over the window shows as the model
        /// drawn straight over the window: an opaque-blend part of alpha a as a·c + (1 − a)·window, and a blended part
        /// of alpha a over the empty area or over an opaque part of the model as SRCALPHA/INVSRCALPHA over what is
        /// behind it.
        #[test]
        fn iwn_023_the_area_model_composites_as_its_direct_draw_over_the_window() {
            let blended = Blend::Factors {
                src: BlendFactor::SrcAlpha,
                dst: BlendFactor::InvSrcAlpha,
            };
            let red = [0.8, 0.2, 0.2];
            let green = [0.1, 0.9, 0.1];
            let yellow = [0.9, 0.8, 0.1];
            let meshes = [
                ("meshes/area_opaque_half.glb", flat(red, 0.5, Blend::Opaque)),
                ("meshes/area_blended_half.glb", flat(yellow, 0.5, blended)),
                ("meshes/area_backing.glb", flat(green, 1.0, Blend::Opaque)),
            ];
            let folder = tempfile::tempdir().unwrap();
            cs_testdata::generate(folder.path()).unwrap();
            for (id, material) in &meshes {
                std::fs::write(folder.path().join(id), quad(material)).unwrap();
            }
            let resolver = Content::open(folder.path()).unwrap().resolver().unwrap();
            let profile = RuntimeProfile::load(&resolver, &[]).unwrap();
            let config = Registry::<Player>::new(config_keys())
                .unwrap()
                .load_with_env(Default::default(), &Default::default(), &[])
                .unwrap();
            let render = RenderSettings::from_config(&config).unwrap();
            let options = render.render_options(profile.render);
            assert_eq!(
                options.color_pipeline,
                ColourPipeline::Gamma,
                "the formulas blend stored values"
            );
            let mut assets = Assets::new(GpuDevice::headless().unwrap(), resolver, profile, &render).unwrap();

            // Left: the opaque-blend half; middle: the blended half alone; right: the blended half in front of the
            // opaque backing.
            let mut objects = [
                ("meshes/area_opaque_half.glb", [-1.0, 0.0, 0.0]),
                ("meshes/area_blended_half.glb", [0.0, 0.0, 0.0]),
                ("meshes/area_backing.glb", [1.0, 0.0, 0.0]),
                ("meshes/area_blended_half.glb", [1.0, 0.0, 0.25]),
            ]
            .map(|(id, [x, y, z])| {
                let preview = Preview::load(&mut assets, &id.parse().unwrap(), AssetKind::Mesh).unwrap();
                let mut object = Object::from(preview);
                object.placement.position = Vec3::new(x, y, z);
                object
            });
            let camera = Camera {
                target: Vec3::ZERO,
                distance: 3.0,
                far: 6.0,
                yaw: PI,
                pitch: 0.0,
                orthographic_height: Some(1.0),
                ..Camera::default()
            };
            let lamp = PreviewLight {
                position: [0.0, 2.0, 10.0],
                colour: 0xFFDC_FFDC,
                attenuation: 0.5,
                range: 100.0,
            };
            let view = View::area_model(
                &camera,
                SIZE,
                Duration::ZERO,
                [0.0; 3],
                lamp,
                PreviewFilter::Point,
            );
            let mut scene = SceneRenderer::new(&assets.gpu, options).unwrap();
            let target = scene
                .prepare_lit(SIZE, &assets, &mut objects, &view)
                .unwrap()
                .into_texture();

            let rect = [0.0, 0.0, SIZE.width as f32, SIZE.height as f32];
            let quad = |texture, colour| UiQuad {
                texture,
                rect,
                uv: rect,
                colour,
                filter: UiFilter::Point,
            };
            let list = UiDrawList {
                quads: vec![
                    quad(UiTexture::Solid, WINDOW),
                    quad(UiTexture::Asset(TEXTURE.into()), 0xFFFF_FFFF),
                ],
                ..UiDrawList::default()
            };
            let mut ui = UiRenderer::new(&assets.gpu, options).unwrap();
            let prepared = ui
                .prepare_with_textures(SIZE, &list, |id| {
                    assert_eq!(id, TEXTURE);
                    area_model_ui_view(Some(target.clone())).unwrap()
                })
                .unwrap();
            let mut output = OffscreenTarget::with_device(&assets.gpu, SIZE, options).unwrap();
            output
                .render_with_ui(wgpu::Color::BLACK, |_| {}, &prepared)
                .unwrap();
            let image = output.read_back().unwrap();

            for (column, expected) in [
                (0, over(red, 0.5, WINDOW_RGB)),
                (1, over(yellow, 0.5, WINDOW_RGB)),
                (2, over(yellow, 0.5, over(green, 1.0, WINDOW_RGB))),
            ] {
                let (x, y) = (column * 10 + 5, 5);
                let at = ((y * SIZE.width + x) * 4) as usize;
                let pixel = &image.rgba[at..at + 4];
                for channel in 0..3 {
                    assert!(
                        (f32::from(pixel[channel]) - expected[channel]).abs() <= 2.0,
                        "column {column}: {pixel:?}, expected {expected:?}"
                    );
                }
            }
        }

        /// IWN-023 (Q-2040): every frame the inventory preview draws shows its `idle` clip at the clock's frame
        /// ([`idle_frame`]), over a session that opens the window for 3.5 s, closes it for 38 s and opens it again
        /// for 3.3 s, each opening with a long first frame. The synthetic idle clip lasts 30 frames at 18 frames a
        /// second (1.667 s), so the clock wraps it several times; it is drawn looping by `pause_blend` (held at its
        /// end, then blended back to its start), at a speed factor other than 1 (`anim.speed_min` above 1), and with
        /// an opening frame longer than the whole clip. None of these changes the frame the clock shows.
        #[test]
        fn iwn_023_the_preview_draws_its_idle_clocks_frame_on_every_frame() {
            use cs_formats::character::clips::{self, LoopMode};

            let cases: [(&str, LoopMode, &[&str], f64); 4] = [
                ("wrap", LoopMode::Wrap, &[], 0.3),
                ("pause_blend", LoopMode::PauseBlend, &[], 0.3),
                ("speed factor 1.25", LoopMode::Wrap, &["anim.speed_min=1.25"], 0.3),
                ("an opening frame longer than the clip", LoopMode::Wrap, &[], 3.9),
            ];
            let mut drifts = Vec::new();
            for (case, loop_mode, overrides, reopening) in cases {
                let folder = tempfile::tempdir().unwrap();
                cs_testdata::generate(folder.path()).unwrap();
                let path = folder.path().join("characters/hero/hero.csclips");
                let table = clips::parse(&std::fs::read(&path).unwrap()).unwrap();
                let mut list = table.clips().to_vec();
                let idle = table.index_of("idle").unwrap();
                list[idle].start = 0.0;
                list[idle].end = 30.0;
                list[idle].rate = 18.0;
                list[idle].blend_time = 0.15;
                list[idle].loop_mode = loop_mode;
                let clip = list[idle].clone();
                std::fs::write(&path, ClipTable::new(list).unwrap().to_toml()).unwrap();

                let resolver = Content::open(folder.path()).unwrap().resolver().unwrap();
                let overrides: Vec<String> = overrides.iter().map(|&line| line.to_owned()).collect();
                let profile = RuntimeProfile::load(&resolver, &overrides).unwrap();
                let config = Registry::<Player>::new(config_keys())
                    .unwrap()
                    .load_with_env(Default::default(), &Default::default(), &[])
                    .unwrap();
                let render = RenderSettings::from_config(&config).unwrap();
                let options = render.render_options(profile.render);
                let mut assets =
                    Assets::new(GpuDevice::headless().unwrap(), resolver, profile, &render).unwrap();
                let character =
                    Character::load(&mut assets, &"characters/hero/hero.cschr".parse().unwrap()).unwrap();
                assert_eq!(character.clips().get(idle), Some(&clip), "{case}");
                let mut object = Object::from(Preview::Character(Box::new(character)));
                let camera = Camera {
                    target: Vec3::new(0.0, 1.0, 0.0),
                    distance: 4.0,
                    far: 10.0,
                    yaw: PI,
                    orthographic_height: Some(2.5),
                    ..Camera::default()
                };
                let lamp = preview_settings().light;
                let view = View::area_model(
                    &camera,
                    SIZE,
                    Duration::ZERO,
                    [0.0; 3],
                    lamp,
                    PreviewFilter::Point,
                );
                let mut scene = SceneRenderer::new(&assets.gpu, options).unwrap();

                // World entry, then: open 3.5 s, closed 38 s, open 3.3 s, at 60 frames a second after each long
                // first frame.
                let frame = 1.0 / 60.0;
                let mut frames = vec![(false, frame)];
                frames.push((true, 0.25));
                frames.extend(std::iter::repeat_n((true, frame), 195));
                frames.extend(std::iter::repeat_n((false, frame), 2280));
                frames.push((true, reopening));
                frames.extend(std::iter::repeat_n((true, frame), 198));

                let mut clock = IdleClock::default();
                let mut shown = None;
                // The first frame of the case drawn off the clock, if any.
                let mut drift = None;
                for (index, (open, dt)) in frames.into_iter().enumerate() {
                    clock.tick(KEY, open, dt);
                    if !open {
                        continue;
                    }
                    follow_clock(&clock, &mut object, Some(idle), &mut shown).unwrap();
                    scene
                        .prepare_lit(SIZE, &assets, std::slice::from_mut(&mut object), &view)
                        .unwrap();
                    let Preview::Character(character) = &object.preview else {
                        unreachable!("the preview is a character");
                    };
                    let expected = idle_frame(&clip, clock.seconds());
                    let (drawn, _) = character.main_frame();
                    if drift.is_none() && (character.main() != idle || (drawn - expected).abs() >= 1e-3) {
                        drift = Some(format!(
                            "{case}: frame {index} at {:.4} s drew clip {} frame {drawn}, the clock's is {expected}",
                            clock.seconds(),
                            character.main()
                        ));
                    }
                }
                drifts.extend(drift);
            }
            assert!(drifts.is_empty(), "{drifts:#?}");
        }

        /// Synthetic assets with the looks fixture whose loads run on a pool of two workers, as the client's do, and
        /// the looks and item tables.
        fn pooled() -> (tempfile::TempDir, TaskPool, Assets, Catalog) {
            let folder = tempfile::tempdir().unwrap();
            cs_testdata::generate_with_looks(folder.path()).unwrap();
            let resolver = Content::open(folder.path()).unwrap().resolver().unwrap();
            let profile = RuntimeProfile::load(&resolver, &[]).unwrap();
            let config = Registry::<Player>::new(config_keys())
                .unwrap()
                .load_with_env(Default::default(), &Default::default(), &[])
                .unwrap();
            let render = RenderSettings::from_config(&config).unwrap();
            let mut assets = Assets::new(GpuDevice::headless().unwrap(), resolver, profile, &render).unwrap();
            let pool = TaskPool::start(&PoolConfig::new(2, 65_536, 512).unwrap()).unwrap();
            assets.tasks = Some(pool.sender());
            let catalog = Catalog::load(
                &assets.profile.profile,
                (*assets.profile.items).clone(),
                &ReleaseProfile(&assets.resolver),
                None,
            )
            .unwrap();
            (folder, pool, assets, catalog)
        }

        /// Holds both of `pool`'s workers, for at most 30 s, until the returned sender is dropped.
        fn hold(pool: &TaskPool) -> std::sync::mpsc::Sender<()> {
            use cs_engine::tasks::{Next, Owner, Stage, Task, TaskClass};
            use std::sync::{Mutex, mpsc};

            let (release, wait) = mpsc::channel::<()>();
            let wait = Arc::new(Mutex::new(wait));
            let (started, running) = mpsc::channel();
            for _ in 0..2 {
                let (wait, started) = (Arc::clone(&wait), started.clone());
                let stage = Stage::new(move || {
                    started.send(()).unwrap();
                    let _ = wait.lock().unwrap().recv_timeout(Duration::from_secs(30));
                    Next::done(())
                });
                let task = Task::new(Owner("test hold"), TaskClass::Blocking, "hold", stage).detached();
                pool.submit(task).unwrap();
            }
            for _ in 0..2 {
                running.recv_timeout(Duration::from_secs(30)).unwrap();
            }
            release
        }

        /// The synthetic player with face `face` and hair `hair`, wearing nothing.
        fn dressed(face: u32, hair: u32) -> Dressing {
            Dressing {
                source: LookSource::Player {
                    race_class_look: Some(1),
                    appearance: Appearance {
                        face: Some(face),
                        hair: Some(hair),
                    },
                    form: None,
                },
                equipment: Vec::new(),
                cloak: None,
                wear: WornWear::Unknown,
            }
        }

        /// One frame's model update for `dressing`, which must not wait.
        fn frame(renderer: &mut Renderer, assets: &mut Assets, catalog: &Catalog, dressing: Dressing) {
            let profile = assets.profile.profile.clone();
            let started = Instant::now();
            assert!(
                renderer
                    .update_model(&profile, Some(catalog), assets, dressing, None)
                    .unwrap()
            );
            let took = started.elapsed();
            assert!(took < Duration::from_secs(5), "the frame waited {took:?}");
        }

        /// The drawn model's face and hair parts.
        fn shown(renderer: &Renderer) -> Option<[Option<String>; 2]> {
            let Preview::Character(character) = &renderer.actor.as_ref()?.object.preview else {
                return None;
            };
            let part = |slot: &str| {
                character
                    .part_slots()
                    .find(|(name, _)| *name == slot)
                    .and_then(|(_, id)| Some(id?.as_str().to_owned()))
            };
            Some([part("face"), part("hair")])
        }

        fn parts(face: &str, hair: &str) -> Option<[Option<String>; 2]> {
            Some([
                Some(format!("looks/parts/{face}.part.glb")),
                Some(format!("looks/parts/{hair}.part.glb")),
            ])
        }

        /// Frames of `dressing` until its model is drawn with every texture uploaded.
        fn settle(
            renderer: &mut Renderer,
            assets: &mut Assets,
            catalog: &Catalog,
            dressing: fn() -> Dressing,
        ) {
            let deadline = Instant::now() + Duration::from_secs(30);
            while renderer.loading.is_some()
                || renderer
                    .actor
                    .as_ref()
                    .is_none_or(|actor| actor.streaming.is_some())
            {
                assert!(Instant::now() < deadline, "the model did not load");
                std::thread::sleep(Duration::from_millis(2));
                frame(renderer, assets, catalog, dressing());
            }
        }

        fn worker_threads(renderer: &Renderer) -> Vec<String> {
            let threads = renderer.log.threads();
            assert!(
                threads.iter().all(|thread| thread.starts_with("cs-worker-")),
                "loads ran on {threads:?}"
            );
            threads
        }

        /// ENG-041, ENG-071, IWN-023: a dressing change reads the model's descriptor, animation, parts and plugs on
        /// the worker pool, never on the calling (frame) thread, and the frame does not wait for them: nothing is drawn
        /// where there was no model, and the previous model stays drawn where there was one, until the reads arrive.
        /// The new model is drawn in the frame they arrive, built from memory with its textures still streaming (no
        /// wait for them), which later frames upload.
        #[test]
        fn eng_041_iwn_023_a_dressing_change_is_read_on_the_pool_and_never_waited_for() {
            let (_folder, pool, mut assets, catalog) = pooled();
            let mut renderer = Renderer::default();
            let deadline = Instant::now() + Duration::from_secs(30);

            let release = hold(&pool);
            frame(&mut renderer, &mut assets, &catalog, dressed(0, 0));
            assert_eq!(shown(&renderer), None, "a model was drawn before its reads ran");
            assert!(renderer.log.threads().is_empty(), "{:?}", renderer.log.threads());
            drop(release);
            while renderer.actor.is_none() {
                assert!(Instant::now() < deadline, "the model did not load");
                std::thread::sleep(Duration::from_millis(2));
                frame(&mut renderer, &mut assets, &catalog, dressed(0, 0));
            }
            assert_eq!(shown(&renderer), parts("face00", "hair00"));
            let Preview::Character(character) = &renderer.actor.as_ref().unwrap().object.preview else {
                unreachable!("the preview is a character");
            };
            assert_eq!(
                character.failed_pieces(),
                None,
                "the frame waited for the model's textures"
            );
            assert!(
                assets.textures.has_pending_work(),
                "the frame waited for the model's textures"
            );
            let first = worker_threads(&renderer).len();
            assert!(
                first >= 2,
                "the tables, model and pieces were not read on the pool"
            );
            settle(&mut renderer, &mut assets, &catalog, || dressed(0, 0));

            // A new dressing: the previous model stays drawn while the new one is read.
            let release = hold(&pool);
            frame(&mut renderer, &mut assets, &catalog, dressed(7, 7));
            assert_eq!(shown(&renderer), parts("face00", "hair00"));
            assert_eq!(renderer.log.threads().len(), first);
            drop(release);
            while shown(&renderer) == parts("face00", "hair00") {
                assert!(Instant::now() < deadline, "the new model did not load");
                std::thread::sleep(Duration::from_millis(2));
                frame(&mut renderer, &mut assets, &catalog, dressed(7, 7));
            }
            assert_eq!(shown(&renderer), parts("face07", "hair07"));
            assert!(worker_threads(&renderer).len() >= first + 2);
            settle(&mut renderer, &mut assets, &catalog, || dressed(7, 7));
            let Preview::Character(character) = &renderer.actor.as_ref().unwrap().object.preview else {
                unreachable!("the preview is a character");
            };
            character.check().unwrap();
        }

        /// ENG-041, ENG-046, IWN-023: two dressing changes in a row show only the second: the first one's load, though
        /// it has finished reading, is dropped unseen when the second replaces it.
        #[test]
        fn eng_041_iwn_023_a_newer_dressing_supersedes_an_older_ones_load() {
            let (_folder, pool, mut assets, catalog) = pooled();
            let mut renderer = Renderer::default();
            settle(&mut renderer, &mut assets, &catalog, || dressed(0, 0));
            assert_eq!(shown(&renderer), parts("face00", "hair00"));

            let release = hold(&pool);
            frame(&mut renderer, &mut assets, &catalog, dressed(7, 0));
            let ran = renderer.log.threads().len();
            drop(release);
            // The first change's model is read on the pool, and no frame takes it.
            let deadline = Instant::now() + Duration::from_secs(30);
            while renderer.log.threads().len() == ran {
                assert!(Instant::now() < deadline, "the first change was not read");
                std::thread::sleep(Duration::from_millis(2));
            }
            std::thread::sleep(Duration::from_millis(200));
            let mut drawn = Vec::new();
            while renderer.loading.is_some() || shown(&renderer) == parts("face00", "hair00") {
                assert!(Instant::now() < deadline, "the second change did not load");
                frame(&mut renderer, &mut assets, &catalog, dressed(0, 7));
                drawn.push(shown(&renderer));
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(
                !drawn.contains(&parts("face07", "hair00")),
                "the first change was drawn: {drawn:?}"
            );
            assert_eq!(shown(&renderer), parts("face00", "hair07"));
            worker_threads(&renderer);
        }

        /// The synthetic area an area model is drawn into: 48 × 96 pixels.
        const AREA: PixelSize = PixelSize::new(48, 96);
        /// The window an area model is composited over to find the pixels it covers: magenta, which no part of the
        /// synthetic model shows.
        const MASK: u32 = 0xFFFF_00FF;
        /// The mean brightness (0 to 1) of its covered pixels above which an area model is lit rather than dark.
        const LIT: f32 = 0.2;
        /// The parts the synthetic figure (look 1, face 0 and hair 0) and the synthetic NPC look (look 2) draw: the same
        /// meshes.
        const LOOK_PARTS: [&str; 5] = [
            "characters/hero/upper.part.glb",
            "characters/hero/lower.part.glb",
            "characters/hero/head.part.glb",
            "looks/parts/face00.part.glb",
            "looks/parts/hair00.part.glb",
        ];

        /// The looks fixture's assets with `edit` applied to its folder first, and no worker pool (a dressing loads in
        /// place); its render options, and its looks and item tables.
        fn looks_assets(
            edit: impl FnOnce(&std::path::Path),
        ) -> (tempfile::TempDir, Assets, RenderOptions, Catalog) {
            let folder = tempfile::tempdir().unwrap();
            cs_testdata::generate_with_looks(folder.path()).unwrap();
            edit(folder.path());
            let resolver = Content::open(folder.path()).unwrap().resolver().unwrap();
            let profile = RuntimeProfile::load(&resolver, &[]).unwrap();
            let config = Registry::<Player>::new(config_keys())
                .unwrap()
                .load_with_env(Default::default(), &Default::default(), &[])
                .unwrap();
            let render = RenderSettings::from_config(&config).unwrap();
            let options = render.render_options(profile.render);
            let assets = Assets::new(GpuDevice::headless().unwrap(), resolver, profile, &render).unwrap();
            assert!(assets.tasks.is_none(), "a dressing loads in place");
            let catalog = Catalog::load(
                &assets.profile.profile,
                (*assets.profile.items).clone(),
                &ReleaseProfile(&assets.resolver),
                None,
            )
            .unwrap();
            (folder, assets, options, catalog)
        }

        /// Makes the part at `path` two-sided and turns each of its faces round: its corners in the reverse order and
        /// its normals reversed, so that the front of each face (and its normal) points the other way, and the camera
        /// that saw a face's front sees its back.
        fn turn_faces_round(path: &std::path::Path) {
            use cs_formats::{character::part, mesh::Indices};

            let mut data = part::read(&std::fs::read(path).unwrap()).unwrap();
            for material in &mut data.materials {
                material.two_sided = true;
            }
            for primitive in data.lods.iter_mut().flatten().flatten() {
                match &mut primitive.indices {
                    Indices::U16(indices) => {
                        for corners in indices.as_chunks_mut::<3>().0 {
                            corners.swap(1, 2);
                        }
                    }
                    Indices::U32(indices) => {
                        for corners in indices.as_chunks_mut::<3>().0 {
                            corners.swap(1, 2);
                        }
                    }
                    Indices::None => panic!("{}: the synthetic parts are indexed", path.display()),
                }
                for normal in primitive.normals.iter_mut().flatten() {
                    *normal = normal.map(|axis| -axis);
                }
            }
            std::fs::write(path, data.to_glb().unwrap()).unwrap();
        }

        /// The synthetic NPC look (look 2) at `scale`, its template's or entity's (FAM-032A), wearing nothing.
        fn npc_look(scale: f32) -> Dressing {
            Dressing {
                source: LookSource::Npc {
                    template_look: Some(2),
                    scale,
                },
                equipment: Vec::new(),
                cloak: None,
                wear: WornWear::Unknown,
            }
        }

        /// `iwn.preview`'s defaults lit by `light`, as the familiar pages take them without `fam.preview`.
        fn lit_by(light: PreviewLight) -> FamiliarPreview {
            FamiliarPreview::from(InventoryPreview {
                light,
                ..preview_settings()
            })
        }

        /// `renderer`'s area model of `dressing`, loaded in place and drawn into [`AREA`] as IWN-023 frames it by
        /// `framing`, turned by its `turn` and lit by its light and the world's `support` light where it takes it (no
        /// global ambient), at the first frame of its `idle` clip.
        fn draw_area(
            renderer: &mut Renderer,
            assets: &mut Assets,
            (options, catalog): (RenderOptions, &Catalog),
            dressing: Dressing,
            (framing, support): (FamiliarPreview, Option<WorldLight>),
        ) -> wgpu::TextureView {
            let profile = assets.profile.profile.clone();
            assert!(
                renderer
                    .update_model(&profile, Some(catalog), assets, dressing, None)
                    .unwrap()
            );
            assert!(
                renderer.loading.is_none() && renderer.actor.is_some(),
                "the model loads in place"
            );
            renderer
                .draw_model(
                    assets,
                    options,
                    AreaDraw {
                        size: AREA,
                        angle: framing.turn.to_radians(),
                        framing,
                        non_siege_form: false,
                        portrait_light: None,
                        ambient: [0.0; 3],
                        support,
                        elapsed: Duration::ZERO,
                    },
                )
                .unwrap()
                .expect("the model is drawn")
        }

        /// What an area model shows composited over a window as the UI shows it (Q-2033): the pixels it covers and its
        /// colours over a black window.
        struct Picture {
            covered: Vec<bool>,
            rgb: Vec<[u8; 3]>,
        }

        impl Picture {
            fn of(assets: &Assets, options: RenderOptions, target: &wgpu::TextureView) -> Self {
                let over = |window| {
                    let rect = [0.0, 0.0, AREA.width as f32, AREA.height as f32];
                    let quad = |texture, colour| UiQuad {
                        texture,
                        rect,
                        uv: rect,
                        colour,
                        filter: UiFilter::Point,
                    };
                    let list = UiDrawList {
                        quads: vec![
                            quad(UiTexture::Solid, window),
                            quad(UiTexture::Asset(TEXTURE.into()), 0xFFFF_FFFF),
                        ],
                        ..UiDrawList::default()
                    };
                    let mut ui = UiRenderer::new(&assets.gpu, options).unwrap();
                    let prepared = ui
                        .prepare_with_textures(AREA, &list, |_| {
                            area_model_ui_view(Some(target.clone())).unwrap()
                        })
                        .unwrap();
                    let mut output = OffscreenTarget::with_device(&assets.gpu, AREA, options).unwrap();
                    output
                        .render_with_ui(wgpu::Color::BLACK, |_| {}, &prepared)
                        .unwrap();
                    output.read_back().unwrap().rgba
                };
                let covered = over(MASK)
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|pixel| pixel[0] < 253 || pixel[1] > 2 || pixel[2] < 253)
                    .collect();
                let rgb = over(0xFF00_0000)
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|pixel| [pixel[0], pixel[1], pixel[2]])
                    .collect();
                Self { covered, rgb }
            }

            fn coverage(&self) -> usize {
                self.covered.iter().filter(|&&covered| covered).count()
            }

            /// The mean brightness (0 to 1) of the covered pixels over the black window.
            fn brightness(&self) -> f32 {
                let sum: f32 = self
                    .covered
                    .iter()
                    .zip(&self.rgb)
                    .filter(|(covered, _)| **covered)
                    .map(|(_, rgb)| {
                        rgb.iter().map(|&channel| f32::from(channel)).sum::<f32>() / (3.0 * 255.0)
                    })
                    .sum();
                sum / self.coverage().max(1) as f32
            }

            /// The share of the area's pixels where `self` and `other` differ: one covers it and the other not, or a
            /// colour channel differs by more than 6 levels.
            fn difference(&self, other: &Self) -> f32 {
                let differing = (0..self.covered.len())
                    .filter(|&at| {
                        self.covered[at] != other.covered[at]
                            || self.rgb[at]
                                .iter()
                                .zip(&other.rgb[at])
                                .any(|(a, b)| a.abs_diff(*b) > 6)
                    })
                    .count();
                differing as f32 / self.covered.len() as f32
            }
        }

        /// FAM-032A, IWN-023: an NPC look drawn by the familiar pages' renderer takes the inventory figure's light, in
        /// the camera's frame. The synthetic NPC look and the synthetic player look of the same parts show the same
        /// picture, lit: their mean brightness is above what the figure lit from behind shows. An NPC look at its
        /// template's scale 2 is drawn at that scale, so that it is framed and lit as the figure too.
        #[test]
        fn fam_032a_iwn_023_an_npc_look_is_drawn_and_lit_as_the_inventory_figure() {
            let (_folder, mut assets, options, catalog) = looks_assets(|_| {});
            let light = preview_settings().light;
            let target = draw_area(
                &mut Renderer::inventory(),
                &mut assets,
                (options, &catalog),
                dressed(0, 0),
                (lit_by(light), None),
            );
            let figure = Picture::of(&assets, options, &target);
            assert!(
                figure.coverage() * 20 > figure.covered.len(),
                "the figure covers {} pixels",
                figure.coverage()
            );
            assert!(
                figure.brightness() > LIT,
                "the figure is dark: {}",
                figure.brightness()
            );
            // The control: lit from behind (the light's z away from the camera), the figure shows no light.
            let behind = PreviewLight {
                position: [0.0, 2.0, -10.0],
                ..light
            };
            let target = draw_area(
                &mut Renderer::inventory(),
                &mut assets,
                (options, &catalog),
                dressed(0, 0),
                (lit_by(behind), None),
            );
            let back_lit = Picture::of(&assets, options, &target);
            assert!(
                back_lit.brightness() < LIT,
                "lit from behind, the figure shows {}",
                back_lit.brightness()
            );

            for scale in [1.0, 2.0] {
                let mut renderer = Renderer::companion();
                let target = draw_area(
                    &mut renderer,
                    &mut assets,
                    (options, &catalog),
                    npc_look(scale),
                    (lit_by(light), None),
                );
                let npc = Picture::of(&assets, options, &target);
                assert!(
                    npc.brightness() > LIT,
                    "the NPC look at scale {scale} is dark: {}",
                    npc.brightness()
                );
                let difference = npc.difference(&figure);
                assert!(
                    difference <= 0.01,
                    "the NPC look at scale {scale} differs from the figure in {:.1}% of the area \
                     (covering {} pixels, the figure {})",
                    difference * 100.0,
                    npc.coverage(),
                    figure.coverage()
                );
            }
        }

        /// The least rise in an area model's mean brightness (0 to 1) over the same model, framed alike, with no light
        /// reaching it, by which a light lights it.
        const REACHES: f32 = 0.05;

        /// FAM-032A (Q-2567): a two-sided part seen from inside, its faces turned away from the camera and lit by their
        /// authored normals, takes no light from `iwn.preview`'s light, which is in front of it, nor from
        /// `fam.preview`'s at the viewer's left; the world's support light from behind it, which `fam.preview` brings,
        /// lights it. No normal is reversed: the faces the camera sees take the light that reaches their normals. Each
        /// picture is measured against the same model and framing with its own light black and no support light.
        #[test]
        fn fam_032a_q2567_an_inside_out_two_sided_familiar_is_lit_by_fam_preview_and_the_support_light() {
            let (_folder, mut assets, options, catalog) = looks_assets(|folder| {
                for id in LOOK_PARTS {
                    turn_faces_round(&folder.join(id));
                }
            });
            // The world's support light as ENV-051 gives it, white, its direction away from the camera's side.
            let support = WorldLight {
                source: cs_world::environment::LightSource::Directional {
                    direction: [0.0, -0.6, 0.8],
                },
                diffuse: [1.0; 3],
                ambient: [0.0; 3],
                specular: [0.0; 3],
            };
            let draw = |assets: &mut Assets, lit: (FamiliarPreview, Option<WorldLight>)| {
                let target = draw_area(
                    &mut Renderer::companion(),
                    assets,
                    (options, &catalog),
                    npc_look(1.0),
                    lit,
                );
                Picture::of(assets, options, &target)
            };
            // The same framing with its own light black and no support light: what the model shows unlit.
            let unlit = |framing: FamiliarPreview| FamiliarPreview {
                light: FamiliarLight {
                    colour: 0xFF00_0000,
                    ..framing.light
                },
                ..framing
            };
            let rise = |assets: &mut Assets, lit: (FamiliarPreview, Option<WorldLight>)| {
                let picture = draw(assets, lit);
                assert!(
                    picture.coverage() * 20 > picture.covered.len(),
                    "the model covers {} pixels",
                    picture.coverage()
                );
                let floor = draw(assets, (unlit(lit.0), None));
                (picture.brightness() - floor.brightness(), picture.brightness())
            };
            // Without `fam.preview` the familiar pages take `iwn.preview` as it is, which takes no support light.
            let (alone, shown) = rise(&mut assets, (lit_by(preview_settings().light), Some(support)));
            assert!(
                alone < REACHES,
                "iwn.preview's light lights the inside-out model by {alone} (it shows {shown})"
            );
            let fam_preview = FamiliarPreview {
                fit: 1.25,
                fit_form: 1.25,
                pitch: 11.31,
                turn: 0.0,
                filter: PreviewFilter::Point,
                light: FamiliarLight {
                    position: [-2.0, 0.0, 5.0],
                    by_height: 2.0,
                    colour: 0xFFFF_FFFF,
                    attenuation: 0.3,
                    range: 100.0,
                    support: true,
                },
            };
            let (own, shown) = rise(&mut assets, (fam_preview, None));
            assert!(
                own < REACHES,
                "fam.preview's own light lights the inside-out model by {own} (it shows {shown})"
            );
            let (lit, shown) = rise(&mut assets, (fam_preview, Some(support)));
            assert!(
                lit > REACHES,
                "by fam.preview's light and the support light the inside-out model rises by {lit} only (it shows \
                 {shown}; iwn.preview's light {alone}, fam.preview's own {own})"
            );
        }
    }
}
