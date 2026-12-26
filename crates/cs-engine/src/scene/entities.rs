//! Live store entities, from outfit requests to the world character drawer.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use cs_formats::{
    character::{descriptor, part::PartData},
    mesh::Bounds,
    table::{Table, Value},
};
use cs_pack_core::AssetId;
use cs_profile::engine::{
    entities::{self, DeathEffectSource, Placeholder},
    items::{GROUND_LOOK, GROUND_MODEL, GROUND_MODEL_OFFSET, GROUND_MODEL_SCALE},
    npcs::NPC_TEMPLATES,
};
use cs_world::{
    animation::CharacterKind,
    character_runtime::cloak::Movement,
    effects::{
        events::EventTable,
        glow::melee_hit_request,
        hit::{EffectEntity, EntityKind},
        motion::{Motion, centre_strike_point, weapon_strike_point},
        random::{Pcg32, streams},
        request::{Destination, EntityJoint, HighestJoint},
    },
    entities::{
        Entity, EntityId, EntityStore, Kind, Life,
        looks::template_equipment,
        strike::{AttackKind, Outcome},
    },
    items::{
        ItemCatalog,
        outfit::{BackOverride, ClanGradePlug, Outfit, WornWear},
    },
    looks::{FormLook, LookSource, LooksTable},
    movement::MovementWorld,
};
use glam::{Mat4, Vec3};

use super::{
    Character, Object, Preview, WorldCharacterDraw, WorldScene,
    camera::Aabb,
    character::{AnimationSource, LodRule, PartAsset, PickGeometry, PieceReads, PoseRequest},
    draw::{Placement, View},
};
use crate::{
    assets::{Assets, ReleaseProfile, ReleaseReader, Result, RuntimeProfile},
    tasks::TaskClass,
};
use loader::{Loads, OutfitTasks, keep_cached, load_order};

pub(super) mod loader;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::scene) struct Revision(u64, u64);

impl From<&Entity> for Revision {
    fn from(entity: &Entity) -> Self {
        Self(entity.generation, entity.looks_revision)
    }
}

#[derive(Debug, Clone)]
pub(super) struct LoadPlan {
    pub asset: AssetId,
    pub descriptor: descriptor::Character,
    pub animation: Arc<AnimationSource>,
    pub outfit: Option<Outfit>,
    /// Every part and plug the outfit may draw, its slots' defaults included, read and parsed by the load
    /// ([`LoadPlan::read_pieces`]), so that the frame thread builds the character, and rebuilds it after a fallback
    /// (ENT-092), from memory alone (ENG-041, ENG-042). Empty until then.
    pub reads: Arc<PieceReads>,
    binding_look: Option<u32>,
    form_animations: bool,
    pub turns: bool,
    pub scale: f32,
    pub remove_on_death: bool,
}

impl LoadPlan {
    fn load(
        resolver: &cs_pack_core::Resolver,
        profile: &RuntimeProfile,
        id: AssetId,
        kind: CharacterKind,
    ) -> Result<Self> {
        let descriptor = Character::read_descriptor_from(resolver, profile, &id)?;
        let animation = AnimationSource::load_for_kind(resolver, profile, &descriptor, kind)?;
        Ok(Self {
            asset: id,
            descriptor,
            animation: Arc::new(animation),
            outfit: None,
            reads: Arc::default(),
            binding_look: None,
            form_animations: false,
            turns: true,
            scale: 1.0,
            remove_on_death: false,
        })
    }

    /// Reads and parses every part and plug the dressed plan may draw (ENG-042), on the calling thread: the load's
    /// worker for a live entity's outfit.
    fn read_pieces(mut self, reader: &ReleaseReader, profile: &RuntimeProfile) -> Self {
        self.reads = Arc::new(PieceReads::outfit(
            reader.clone(),
            profile.speed,
            &self.descriptor,
            self.outfit.as_ref(),
        ));
        self
    }

    fn dress(
        self,
        dress: &Dressing,
        source: LookSource,
        worn: &[(u8, u32)],
        back: Option<&BackOverride>,
        grade: Option<ClanGradePlug>,
    ) -> Self {
        let outfit = dress.looks.dress_with_social(
            &dress.items,
            source,
            worn,
            &self.descriptor,
            self.animation.skeleton(),
            back,
            grade,
        );
        Self { outfit, ..self }
    }
}

#[derive(Debug)]
struct Dressing {
    looks: LooksTable,
    items: ItemCatalog,
    forms: Option<Table>,
    templates: Option<Table>,
}

impl Dressing {
    fn load(resolver: &cs_pack_core::Resolver, profile: &RuntimeProfile) -> Result<Self> {
        let source = ReleaseProfile(resolver);
        let tables = profile.profile.tables();
        Ok(Self {
            looks: LooksTable::open_from(tables, &source)?,
            items: profile.client_items(&source)?,
            forms: tables.open_from(&source, "forms").ok(),
            templates: tables.open_from(&source, NPC_TEMPLATES).ok(),
        })
    }

    fn form(&self, id: Option<u32>) -> Option<FormLook> {
        self.forms.as_ref()?.get(id?).map(FormLook::from_row)
    }
}

fn number(value: Option<Value<'_>>) -> Option<u32> {
    match value {
        Some(Value::UInt(value)) => u32::try_from(value).ok(),
        _ => None,
    }
}

#[derive(Debug)]
struct Request {
    source: LookSource,
    kind: Kind,
    template: u32,
    form: Option<u32>,
    equipment: Vec<(u8, u32)>,
    back: Option<BackOverride>,
    grade: Option<ClanGradePlug>,
    wear: WornWear,
}

impl Request {
    fn load(
        self,
        reader: &ReleaseReader,
        profile: &RuntimeProfile,
        dress: &Dressing,
        cache: &PlanCache,
        now: f64,
    ) -> Result<Option<LoadPlan>> {
        let resolver = reader.resolver();
        let form = dress.form(self.form);
        let base_source = self.source;
        let source = match base_source {
            LookSource::Player {
                race_class_look,
                appearance,
                ..
            } => LookSource::Player {
                race_class_look,
                appearance,
                form,
            },
            other => other,
        };
        let Some(look) = dress.looks.select(source) else {
            return Ok(None);
        };
        let (kind, equipment) = if self.kind == Kind::Player {
            let kind = if form.is_some_and(|form| !form.keep_animations) {
                CharacterKind::Npc
            } else {
                CharacterKind::Player
            };
            (kind, self.equipment)
        } else {
            let row = dress
                .templates
                .as_ref()
                .and_then(|table| table.get(self.template));
            let hand = |key| row.and_then(|row| number(row.get(key)));
            (
                CharacterKind::Npc,
                template_equipment(&dress.items, hand("weapon_right"), hand("weapon_left")),
            )
        };
        let asset = look.character.parse()?;
        let plan = loader::cached(
            cache,
            (asset, kind == CharacterKind::Player),
            now,
            |(asset, _)| LoadPlan::load(resolver, profile, asset.clone(), kind),
        )?;
        let mut plan = plan.dress(dress, source, &equipment, self.back.as_ref(), self.grade);
        if let Some(outfit) = &mut plan.outfit {
            outfit.apply_wear(dress.items.profile().wear_overlays(), &self.wear);
        }
        if form.is_some_and(|form| form.keep_animations)
            && let Some(base) = dress.looks.select(base_source)
        {
            let descriptor = Character::read_descriptor_from(resolver, profile, &base.character.parse()?)?;
            if descriptor.skeleton == plan.descriptor.skeleton
                && (descriptor.timeline != plan.descriptor.timeline
                    || descriptor.clips != plan.descriptor.clips)
            {
                plan.animation = Arc::new(AnimationSource::load_for_kind(
                    resolver,
                    profile,
                    &descriptor,
                    kind,
                )?);
                plan.descriptor.timeline = descriptor.timeline;
                plan.descriptor.clips = descriptor.clips;
            }
            plan.binding_look = Some(base.id);
        }
        plan.form_animations = form.is_some_and(|form| !form.keep_animations);
        plan.scale = match source {
            LookSource::Player { .. } => 1.0,
            LookSource::Npc { scale, .. } => scale,
        };
        plan.turns = look.turns;
        plan.remove_on_death = look.remove_on_death;
        Ok(Some(plan.read_pieces(reader, profile)))
    }
}

type PlanCache = Mutex<BTreeMap<(AssetId, bool), (f64, LoadPlan)>>;

#[derive(Debug, Default)]
struct PartsCache {
    used: f64,
    parts: HashMap<AssetId, Arc<PartAsset>>,
}

#[derive(Debug)]
struct Staged {
    revision: Revision,
    plan: LoadPlan,
    character: Character,
    fallback: bool,
}

#[derive(Debug)]
struct Visual {
    revision: Revision,
    object: Option<Object>,
    placeholder: bool,
    drawn: bool,
    skeleton: String,
    timeline: String,
    clips: String,
    stopped_effects: bool,
    removing: bool,
}

/// Holds one render instance per entity. CPU outfit requests run as tasks of the worker pool, independently of
/// the frame (ENT-022, ENG-042).
#[derive(Debug)]
pub struct EntityScene {
    visuals: BTreeMap<EntityId, Visual>,
    bodies: BTreeMap<(EntityId, u64), Visual>,
    bundle_positions: BTreeMap<EntityId, (u64, Vec3)>,
    loads: Loads<Option<LoadPlan>>,
    tasks: OutfitTasks,
    staged: BTreeMap<EntityId, Staged>,
    plans: Arc<PlanCache>,
    parts: BTreeMap<String, PartsCache>,
    dressing: Arc<OnceLock<std::result::Result<Dressing, String>>>,
    failures: BTreeSet<String>,
    placeholder: Option<LoadPlan>,
    bundle_asset: Option<String>,
    hide_other_characters: bool,
    bundle_scale: f32,
    bundle_offset: f32,
    events: EventTable,
    /// FXR-004's client generator (stream 0, ENG-100), which the event effects' `random` choices draw from
    /// (FXR-087, FXR-098).
    random: Pcg32,
    /// The selected entity at the last presentation, whose outfit is `high` (ENG-067).
    selected: Option<EntityId>,
}

/// ENG-067: the own and the selected entity's outfits are `high`, the rest `normal`.
fn outfit_class(own: Option<EntityId>, selected: Option<EntityId>, id: EntityId) -> TaskClass {
    if own == Some(id) || selected == Some(id) {
        TaskClass::High
    } else {
        TaskClass::Normal
    }
}

/// ENT-023's placeholder character, drawn for an entity whose model is not ready when `entities.placeholder` is
/// `character`: the world set's (ENG-063). Its plan is read once, at the first zone entry after entering the world,
/// and one model built from it requests its textures and meshes `blocking` (ENG-067) and keeps them referenced, so
/// that they stay resident through zone changes until the world set is dropped (ENG-076). Each entity drawn with it
/// builds its own instance from the plan, sharing those assets by ID (ENT-022).
#[derive(Debug)]
pub struct EntityPlaceholder {
    plan: LoadPlan,
    /// Holds the placeholder's textures and meshes; never drawn.
    _model: Character,
}

impl EntityPlaceholder {
    /// Reads the profile's placeholder character and builds the model that holds its assets; `None` when the
    /// profile draws no placeholder or it cannot load, which is logged.
    pub fn load(assets: &mut Assets) -> Option<Self> {
        let plan = placeholder_plan(assets)?;
        let (mut failures, mut parts) = (BTreeSet::new(), HashMap::new());
        let model = assets.with_request_class(TaskClass::Blocking, |assets| {
            assets.with_texture_quality(assets.texture_groups.characters, |assets| {
                Character::build_entity(assets, &plan, &mut failures, &mut parts)
            })
        });
        match model {
            Ok(model) => Some(Self { plan, _model: model }),
            Err(error) => {
                tracing::warn!(asset = %plan.asset, %error, "entity placeholder could not load");
                None
            }
        }
    }

    /// The placeholder character's asset.
    pub fn asset(&self) -> &AssetId {
        &self.plan.asset
    }
}

/// The plan of ENT-023's placeholder character, when the profile draws one (`entities.placeholder = character`);
/// `None` otherwise or when it cannot be read, which is logged. Its parts and plugs are read with it, at zone entry,
/// so that each entity drawn with it builds its instance without reading (ENG-041).
fn placeholder_plan(assets: &Assets) -> Option<LoadPlan> {
    let profile = &assets.profile.profile;
    let asset = (entities::EntitySettings::from_profile(profile).placeholder == Placeholder::Character)
        .then(|| entities::placeholder_character(profile))
        .flatten()?;
    let loaded = (|| {
        LoadPlan::load(
            &assets.resolver,
            &assets.profile,
            asset.parse()?,
            CharacterKind::Npc,
        )
    })();
    match loaded {
        Ok(plan) => Some(plan.read_pieces(&assets.reader(), &assets.profile)),
        Err(error) => {
            tracing::warn!(%asset, %error, "entity placeholder could not load");
            None
        }
    }
}

impl EntityScene {
    /// An entity scene that reads the profile's placeholder character itself, for a host without a world set.
    pub fn new(assets: &mut Assets) -> Self {
        let placeholder = placeholder_plan(assets);
        Self::with_plan(assets, placeholder)
    }

    /// An entity scene whose placeholder character is the world set's (ENT-023, ENG-063): it reads nothing, and
    /// draws no placeholder when the world set holds none.
    pub fn with_world_placeholder(assets: &mut Assets, placeholder: Option<&EntityPlaceholder>) -> Self {
        Self::with_plan(assets, placeholder.map(|placeholder| placeholder.plan.clone()))
    }

    fn with_plan(assets: &mut Assets, placeholder: Option<LoadPlan>) -> Self {
        let profile = &assets.profile.profile;
        Self {
            visuals: BTreeMap::new(),
            bodies: BTreeMap::new(),
            bundle_positions: BTreeMap::new(),
            loads: Loads::default(),
            tasks: OutfitTasks::new(assets.tasks.clone()),
            staged: BTreeMap::new(),
            plans: Arc::default(),
            parts: BTreeMap::new(),
            dressing: Arc::new(OnceLock::new()),
            failures: BTreeSet::new(),
            placeholder,
            bundle_asset: profile.str(GROUND_MODEL).map(str::to_owned),
            hide_other_characters: false,
            bundle_scale: profile.float(GROUND_MODEL_SCALE).unwrap_or(1.0) as f32,
            bundle_offset: profile.float(GROUND_MODEL_OFFSET).unwrap_or(0.0) as f32,
            events: EventTable::from_profile(profile),
            selected: None,
            random: Pcg32::new(assets.presentation_seed, streams::CLIENT),
        }
    }

    pub fn character(&self, id: EntityId) -> Option<&Character> {
        let object = self.visuals.get(&id)?.object.as_ref()?;
        match &object.preview {
            Preview::Character(character) => Some(character),
            _ => None,
        }
    }

    pub fn joint_world_position(&mut self, id: EntityId, joint: i16) -> Option<Vec3> {
        let object = self.visuals.get_mut(&id)?.object.as_mut()?;
        let Preview::Character(character) = &mut object.preview else {
            return None;
        };
        character.joint_world_position(object.placement, usize::try_from(joint).ok()?)
    }

    /// FXR-098: `Pending` until the entity's own model is loaded (a placeholder doesn't count);
    /// a model without a skeleton, such as a ground bundle, has `NoJoints`.
    pub fn highest_joint(&mut self, id: EntityId) -> HighestJoint {
        let Some(visual) = self.visuals.get_mut(&id).filter(|visual| !visual.placeholder) else {
            return HighestJoint::Pending;
        };
        let Some(object) = visual.object.as_mut() else {
            return HighestJoint::Pending;
        };
        match &mut object.preview {
            Preview::Character(character) => character.highest_joint(object.placement),
            Preview::Geometry(_) => HighestJoint::NoJoints,
        }
    }

    pub fn effect_entity(&self, entity: &Entity, scene: &WorldScene, now: f64) -> EffectEntity {
        let pose = entity.motion.displayed;
        let radius = entity.traits.radius;
        let height = entity.traits.height;
        let object_bounds = entity.zone_object.and_then(|id| {
            let placements = scene.zone_objects().placements();
            let (_, object) = linked_object(placements, id)?;
            super::geometry::transformed_bounds(object.shape_bounds(), object.root_matrix()).ok()
        });
        let bounds = object_bounds.or_else(|| self.character(entity.id).map(Character::bounds));
        EffectEntity {
            id: entity.id,
            kind: if object_bounds.is_some() {
                EntityKind::Object
            } else {
                match entity.kind {
                    Kind::Player => EntityKind::Player,
                    Kind::Monster => EntityKind::Monster,
                    Kind::Npc => EntityKind::Npc,
                    Kind::Item => EntityKind::Other,
                }
            },
            position: pose.position,
            heading: pose.heading,
            scale: Vec3::splat(entity.draw_scale(now)),
            bounds: bounds.map_or(
                Bounds {
                    min: [-radius, 0.0, -radius],
                    max: [radius, height, radius],
                },
                |bounds| Bounds {
                    min: bounds.min.to_array(),
                    max: bounds.max.to_array(),
                },
            ),
            radius,
            height,
        }
    }

    pub fn with_pick_geometry<T>(
        &mut self,
        entity: &Entity,
        query: impl FnOnce(PickGeometry<'_>) -> T,
    ) -> Option<T> {
        let visual = self.visuals.get_mut(&entity.id)?;
        if !visual.drawn || visual.placeholder || visual.revision.0 != entity.generation {
            return None;
        }
        let object = visual.object.as_mut()?;
        let Preview::Character(character) = &mut object.preview else {
            return None;
        };
        character.with_pick_geometry(object.placement, query)
    }

    /// Collision parts follow the displayed pose even when the character is outside the view.
    pub fn with_collision_geometry<T>(
        &mut self,
        entity: &Entity,
        now: f64,
        query: impl FnOnce(&PartData, &[Mat4], Mat4) -> T,
    ) -> Option<T> {
        let visual = self.visuals.get_mut(&entity.id)?;
        if visual.placeholder || visual.revision.0 != entity.generation {
            return None;
        }
        let Preview::Character(character) = &mut visual.object.as_mut()?.preview else {
            return None;
        };
        let pose = entity.motion.displayed;
        character.with_collision_geometry(
            Placement {
                position: pose.position,
                heading: pose.heading,
                scale: Vec3::splat(entity.draw_scale(now)),
            },
            query,
        )
    }

    /// The active main and upper controllers of the loaded entity model.
    pub fn active_clips(&self, id: EntityId) -> Option<(usize, Option<usize>)> {
        let visual = self.visuals.get(&id).filter(|visual| !visual.placeholder)?;
        let Preview::Character(character) = &visual.object.as_ref()?.preview else {
            return None;
        };
        Some(character.active_entity_clips())
    }

    /// Q-2029 (REF-035): the main controller of entity `id`'s loaded character; `None` while only a placeholder
    /// stands in.
    pub fn main_controller(&self, id: EntityId) -> Option<cs_world::animation::Controller> {
        let visual = self.visuals.get(&id).filter(|visual| !visual.placeholder)?;
        let Preview::Character(character) = &visual.object.as_ref()?.preview else {
            return None;
        };
        Some(character.entity_main())
    }

    /// Q-2029 (REF-035): draws entity `id`'s loaded character with `main` as its main controller until its next
    /// update, as a capture replay's pose fit does; returns the controller replaced. `None` while only a placeholder
    /// stands in.
    pub fn replace_main(
        &mut self,
        id: EntityId,
        main: cs_world::animation::Controller,
    ) -> Option<Result<cs_world::animation::Controller>> {
        let visual = self.visuals.get_mut(&id).filter(|visual| !visual.placeholder)?;
        let Preview::Character(character) = &mut visual.object.as_mut()?.preview else {
            return None;
        };
        Some(character.replace_entity_main(main))
    }

    pub fn unloaded_pick_bounds(&self, entity: &Entity) -> Option<Aabb> {
        if !entity.kind.is_character() || entity.traits.model.is_none() || self.radius(entity).is_some() {
            return None;
        }
        let position = entity.motion.displayed.position;
        let radius = entity.traits.radius;
        Some(Aabb::new(
            position - Vec3::new(radius, 0.0, radius),
            position + Vec3::new(radius, entity.traits.height, radius),
        ))
    }

    /// ENT-110's crowding sum for this view, weighted by `lod.crowding_weight` (Q-1586).
    pub fn crowding(&self, store: &EntityStore, assets: &Assets, view: &View) -> usize {
        store.crowding_count(entities::lod_crowding_weight(&assets.profile.profile), |entity| {
            self.update_lod(entity, assets, view)
        })
    }

    /// ANI-050 (Q-1642): the entity update's cloak step, after the poses (F6.3). Each entity's and body's character
    /// chooses its update LOD from `view` (this frame's camera, row 0 of CHR-051) and simulates its cloak by one
    /// frame of `elapsed` with its facing and movement state; the draw (F9) only draws it.
    ///
    /// # Errors
    /// Returns an error when a cloak's step fails.
    pub fn update_cloaks(
        &mut self,
        store: &EntityStore,
        assets: &Assets,
        view: &View,
        elapsed: Duration,
    ) -> Result<()> {
        for (id, visual) in &mut self.visuals {
            let Some(entity) = store
                .get(*id)
                .filter(|entity| visual.revision.0 == entity.generation)
            else {
                continue;
            };
            if let Some(object) = &mut visual.object
                && let Preview::Character(character) = &mut object.preview
            {
                let movement = cloak_movement(entity.motion.displayed.movement);
                character.update_cloak(assets, view, object.placement, movement, elapsed)?;
            }
        }
        for visual in self.bodies.values_mut() {
            if let Some(object) = &mut visual.object
                && let Preview::Character(character) = &mut object.preview
            {
                character.update_cloak(assets, view, object.placement, Movement::Stand, elapsed)?;
            }
        }
        Ok(())
    }

    /// The entity's update-step LOD (row 0 of CHR-051) after its culling; None without a model.
    pub fn update_lod(&self, entity: &Entity, assets: &Assets, view: &View) -> Option<usize> {
        let visual = self.visuals.get(&entity.id)?;
        if visual.revision.0 != entity.generation {
            return None;
        }
        let object = visual.object.as_ref()?;
        let Preview::Character(character) = &object.preview else {
            return None;
        };
        character.update_lod(assets, view, object.placement)
    }

    pub fn radius(&self, entity: &Entity) -> Option<f32> {
        let visual = self.visuals.get(&entity.id)?;
        (visual.revision.0 == entity.generation && !visual.placeholder).then_some(entity.traits.radius)
    }

    /// Position and pose height for the character's name plate, including faded player bodies: the root joint's
    /// height while sitting, or a dead player's held body height (HUD-072, [`plate_pose`]).
    pub fn world_text_pose(&mut self, entity: &Entity) -> Option<(Vec3, Option<f32>)> {
        let visual = self.visuals.get_mut(&entity.id)?;
        let faded_player = entity.kind == Kind::Player
            && matches!(entity.life, Life::Dying | Life::Corpse)
            && !entity.unseen_enemy();
        if !visual.drawn && !faded_player
            || visual.revision.0 != entity.generation
            || visual.drawn
                && entity
                    .draw_cap_handle()
                    .load(std::sync::atomic::Ordering::Relaxed)
        {
            return None;
        }
        let object = visual.object.as_mut()?;
        let Preview::Character(character) = &mut object.preview else {
            return None;
        };
        let placement = object.placement;
        let height = match plate_pose(entity, visual.placeholder) {
            PlatePose::Standing => None,
            PlatePose::Sitting => character.root_height().map(|height| height * placement.scale.y),
            PlatePose::HeldBody => character.held_body_height(placement),
        };
        Some((placement.position, height))
    }

    pub fn own_root_height(&mut self, id: EntityId) -> Option<f32> {
        let visual = self.visuals.get_mut(&id)?;
        if visual.placeholder {
            return None;
        }
        let object = visual.object.as_mut()?;
        match &mut object.preview {
            Preview::Character(character) => character.model_root_height(),
            _ => None,
        }
    }

    /// Publishes the model dimensions before input and the camera use the entity store.
    pub fn prepare_outfits(&mut self, store: &mut EntityStore, assets: &mut Assets, now: f64) {
        let keep = f64::from(store.settings().keep_assets);
        self.plans
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|_, (last, plan)| keep_cached(last, loader::in_use(&plan.animation), now, keep));
        self.parts.retain(|_, entry| {
            let in_use = entry.parts.values().any(loader::in_use);
            keep_cached(&mut entry.used, in_use, now, keep)
        });
        self.tasks.drain();
        for (id, revision, value) in self.loads.finished() {
            let Some(entity) = store.get(id).filter(|entity| Revision::from(*entity) == revision) else {
                continue;
            };
            match value {
                Ok(Some(plan)) => {
                    let dimensions = plan.outfit.as_ref().map(|outfit| outfit.dimensions);
                    let class = outfit_class(store.own(), self.selected, id);
                    match self.build(assets, &plan, now, class) {
                        Ok(character) => {
                            if let Some(dimensions) = dimensions {
                                store.set_loaded_dimensions(id, dimensions, now);
                            }
                            self.staged.insert(
                                id,
                                Staged {
                                    revision,
                                    plan,
                                    character,
                                    fallback: false,
                                },
                            );
                        }
                        Err(error) => self.report(entity, error),
                    }
                }
                Ok(None) => {
                    self.visuals.remove(&id);
                    store.detach_model(
                        id,
                        cs_world::looks::LookDimensions::defaults(&assets.profile.profile),
                    );
                }
                Err(error) => self.report(entity, error),
            }
        }
        store.refresh_dimensions(now);
    }

    /// Collects outfit completions and advances presentation for a supplied camera.
    pub fn update(
        &mut self,
        store: &mut EntityStore,
        scene: &mut WorldScene,
        assets: &mut Assets,
        frame: EntityFrame,
        mixer: Option<&mut cs_audio::mixer::Mixer>,
    ) -> Result<()> {
        self.prepare_outfits(store, assets, frame.now);
        self.present(store, scene, assets, frame, mixer)
    }

    /// Advances presentation after collecting outfit completions and building the camera.
    pub fn present(
        &mut self,
        store: &mut EntityStore,
        scene: &mut WorldScene,
        assets: &mut Assets,
        frame: EntityFrame,
        mixer: Option<&mut cs_audio::mixer::Mixer>,
    ) -> Result<()> {
        let EntityFrame {
            now,
            dt,
            eye,
            selected,
        } = frame;
        self.selected = selected;
        self.bodies
            .retain(|&(id, generation), _| store.body(id, generation).is_some());
        let detached: Vec<_> = self
            .visuals
            .iter()
            .filter_map(|(&id, visual)| {
                let generation = visual.revision.0;
                store.body(id, generation).map(|_| (id, generation))
            })
            .collect();
        for (id, generation) in detached {
            if let Some(visual) = self.visuals.remove(&id) {
                self.bodies.insert((id, generation), visual);
            }
        }
        self.visuals.retain(|id, _| store.get(*id).is_some());
        self.bundle_positions.retain(|&id, (generation, _)| {
            store
                .get(id)
                .is_some_and(|entity| entity.generation == *generation)
        });
        self.loads.retain_requests(
            |id| store.get(id).is_some(),
            |task| {
                self.tasks.cancel(task);
            },
        );
        self.staged.retain(|id, staged| {
            store
                .get(*id)
                .is_some_and(|entity| Revision::from(entity) == staged.revision)
        });
        if !self.staged.is_empty() || !self.visuals.is_empty() {
            // Within what the frame's other uploads have left of its one upload budget (Assets::begin_upload_frame_with).
            assets.with_texture_quality(assets.texture_groups.characters, Assets::upload_pending)?;
        }
        let timeout = f64::from(store.settings().swap_timeout);
        for (id, mut staged) in std::mem::take(&mut self.staged) {
            let Some(entity) = store.get(id) else { continue };
            let loading = staged.character.entity_assets_loading();
            if loading {
                if loader::timed_swap_due(
                    now,
                    entity.looks_changed,
                    timeout,
                    staged.fallback,
                    self.visuals.contains_key(&id),
                ) {
                    staged.fallback = true;
                    let mut plan = staged.plan.clone();
                    if staged
                        .character
                        .entity_asset_fallbacks(&mut plan, &mut self.failures)
                    {
                        let class = outfit_class(store.own(), selected, id);
                        let character = self.build(assets, &plan, now, class)?;
                        self.install(
                            store,
                            scene,
                            assets,
                            id,
                            staged.revision,
                            &plan,
                            character,
                            now,
                            false,
                        );
                    }
                }
                self.staged.insert(id, staged);
                continue;
            }
            if staged
                .character
                .entity_asset_fallbacks(&mut staged.plan, &mut self.failures)
            {
                let class = outfit_class(store.own(), selected, id);
                staged.character = self.build(assets, &staged.plan, now, class)?;
                if staged.character.entity_assets_loading() {
                    self.staged.insert(id, staged);
                    continue;
                }
            }
            self.install(
                store,
                scene,
                assets,
                id,
                staged.revision,
                &staged.plan,
                staged.character,
                now,
                false,
            );
        }
        let own = store.own();
        let load_slots = self
            .loads
            .slots(store.settings().load_concurrency, self.staged.len());
        if load_slots > 0 {
            let mut candidates: Vec<_> = store
                .entities()
                .filter(|entity| {
                    entity.life != Life::Removing
                        && (entity.traits.look.is_some()
                            || entity.outfit.form.is_some()
                            || entity.kind == Kind::Item
                                && (entity.template != 0
                                    || self.bundle_asset.is_some()
                                    || assets.profile.profile.int(GROUND_LOOK).unwrap_or(0) != 0))
                        && self.loads.wants(entity.id, Revision::from(*entity))
                })
                .collect();
            load_order(
                &mut candidates,
                |entity| (entity.id, entity.motion.displayed.position),
                own,
                selected,
                eye,
            );
            let mut bundles = Vec::new();
            for entity in candidates.into_iter().take(load_slots) {
                if entity.kind == Kind::Item && self.bundle_asset.is_some() {
                    bundles.push((entity.id, Revision::from(entity)));
                } else {
                    // ENG-067: the own and the selected entity's outfits are `high`, the rest `normal` by
                    // distance from the camera, in centimetres.
                    let class = outfit_class(own, selected, entity.id);
                    let key = (entity.motion.displayed.position.distance(eye) * 100.0) as u64;
                    let concurrency = store.settings().load_concurrency;
                    self.schedule(
                        assets,
                        entity,
                        own == Some(entity.id),
                        (class, key, concurrency),
                        now,
                    );
                }
            }
            for (id, revision) in bundles {
                self.load_bundle(store, assets, id, revision);
            }
        }
        if self.placeholder.is_some() {
            let placeholders: Vec<_> = store
                .entities()
                .filter(|entity| {
                    entity.traits.model.is_some()
                        && entity.life != Life::Removing
                        && !self.visuals.contains_key(&entity.id)
                })
                .map(|entity| (entity.id, Revision::from(entity)))
                .collect();
            let plan = self.placeholder.take().ok_or("missing entity placeholder plan")?;
            for (id, revision) in placeholders.into_iter().take(load_slots) {
                // ENG-067: the entity placeholder is the world set's, `blocking` as at zone entry.
                if let Ok(character) = self.build(assets, &plan, now, TaskClass::Blocking) {
                    self.install(store, scene, assets, id, revision, &plan, character, now, true);
                }
            }
            self.placeholder = Some(plan);
        }
        let plug_looks = store.settings().plug_looks_opacity;
        let own_lod = LodRule::Own {
            finer: entities::lod_own_finer(&assets.profile.profile),
        };
        let pulse_timing = assets.profile.items.emissive_timing();
        scene.effects_mut().begin_status_frame();
        for (&id, visual) in &mut self.visuals {
            let Some(entity) = store.get(id) else { continue };
            let Some(object) = &mut visual.object else {
                continue;
            };
            visual.removing = entity.life == Life::Removing;
            let pose = entity.motion.displayed;
            let bundle = entity.kind == Kind::Item;
            let bundle_position = self.bundle_positions.get(&id).map(|&(_, position)| position);
            let corpse = store.bundle_owner(entity);
            let bundle_fade = if entity.bundle_corpse.is_some() {
                corpse.map_or(0.0, |corpse| corpse.corpse_opacity(now))
            } else {
                1.0
            };
            let opacity = entity.opacity(now) * bundle_fade;
            object.placement.heading = pose.heading;
            object.placement.scale = Vec3::splat(entity.draw_scale(now));
            visual.drawn = opacity > 0.0;
            if let Preview::Geometry(shape) = &mut object.preview {
                object.placement.heading = 0.0;
                object.placement.scale = Vec3::splat(self.bundle_scale);
                shape.set_bundle_opacity(opacity);
                visual.drawn &= shape.bundle_ready();
            }
            object.placement.position = if let Some(position) = bundle_position {
                position
            } else if let Some(corpse) = corpse.filter(|_| visual.drawn) {
                let pose = corpse.motion.displayed;
                let right = glam::Quat::from_rotation_y(pose.heading) * Vec3::X;
                let position = pose.position + self.bundle_offset * corpse.traits.radius * right;
                let world = scene.movement_geometry(eye, &[], false);
                let position = world
                    .corpse_ground(position)
                    .map_or(position, |height| position.with_y(height));
                self.bundle_positions.insert(id, (entity.generation, position));
                position
            } else {
                pose.position
            };
            let Preview::Character(character) = &mut object.preview else {
                continue;
            };
            if visual.placeholder {
                let (height, _) = character.motion_dimensions();
                object.placement.scale = Vec3::splat(entity.traits.height / height.max(f32::EPSILON));
            } else {
                // ITM-087 (Q-1625): the pulse clock runs every frame once the look is loaded, drawn or not; a
                // placeholder stands in while the look is still queued, and the clock does not run then.
                character.advance_entity_pulse(dt, pulse_timing);
            }
            character.set_entity_opacity(opacity, visual.placeholder, bundle);
            character.set_entity_plug_opacity(entity.plug_opacity(now, plug_looks) * bundle_fade);
            character.set_lod_rule(if own == Some(id) {
                own_lod
            } else {
                LodRule::Crowded
            });
            character.set_hidden_hands(entity.status_visuals.hide_hands);
            if !visual.stopped_effects && (entity.death_playing() || entity.life == Life::Removing) {
                character.stop_entity_effects();
                visual.stopped_effects = true;
            } else if visual.stopped_effects && entity.life == Life::Alive {
                if let Err(error) = character.restart_entity_effects(scene.effects_mut()) {
                    tracing::warn!(id, %error, "entity effect restart failed");
                }
                visual.stopped_effects = false;
            }
            character.gate_entity_effects(visual.drawn && !entity.unseen_enemy());
            if !bundle && visual.revision.0 == entity.generation {
                let statuses = entity.status_visuals.effects.clone();
                let visible = visual.drawn && !entity.unseen_enemy();
                let generation = entity.generation;
                let alive = entity.life == Life::Alive;
                let sit_effect = store.form_sit_effect(id);
                character.animate_entity(store, id, now, dt)?;
                let attachments = statuses
                    .into_iter()
                    .filter(|_| alive)
                    .map(|status| (Some(status.instance), status.effect, status.joint))
                    .chain(sit_effect.map(|effect| (None, effect, None)));
                for (instance, effect, joint) in attachments {
                    let position = character.status_joint(object.placement, joint);
                    if let Err(error) = scene.effects_mut().status_attachment(
                        assets,
                        (id, generation, instance),
                        effect,
                        position,
                        pose.heading,
                        visible,
                    ) && self.failures.insert(format!("status effect {effect}"))
                    {
                        tracing::warn!(effect, %error, "entity attachment effect could not play");
                    }
                }
            }
            // ANI-050 (Q-1642): the pose is taken here, in the update, so that the effects attached to it advance at
            // this frame's pose in the effect step.
            character.take_effect_pose(object.placement)?;
        }
        for (&(id, generation), visual) in &mut self.bodies {
            let Some(body) = store.body(id, generation) else {
                continue;
            };
            let Some(object) = &mut visual.object else {
                continue;
            };
            let Preview::Character(character) = &mut object.preview else {
                continue;
            };
            if !visual.placeholder {
                character.advance_entity_pulse(dt, pulse_timing);
            }
            let opacity = body.opacity(now);
            visual.drawn = opacity > 0.0;
            object.placement.position = body.motion.displayed.position;
            object.placement.heading = body.motion.displayed.heading;
            character.set_entity_opacity(opacity, visual.placeholder, false);
            character.set_entity_plug_opacity(body.plug_opacity(now, plug_looks));
            if !visual.stopped_effects {
                character.stop_entity_effects();
                visual.stopped_effects = true;
            }
            character.gate_entity_effects(visual.drawn && !body.unseen_enemy());
            character.animate_entity_body(store, id, generation, now)?;
            character.take_effect_pose(object.placement)?;
        }
        scene.effects_mut().finish_status_frame();
        store.finish_presentation(now);
        self.dispatch_effects(store, scene, assets, now);
        scene.update_entity_sounds(store, mixer);
        Ok(())
    }

    fn dispatch_effects(
        &mut self,
        store: &mut EntityStore,
        scene: &mut WorldScene,
        assets: &mut Assets,
        now: f64,
    ) {
        let death_source = store.settings().death_effect_source;
        let own = store.own();
        for effect in store.drain_death_effects().collect::<Vec<_>>() {
            let target_present = store.get(effect.entity).is_some();
            let request = effect.request(death_source, own, target_present);
            if !target_present && death_source == DeathEffectSource::SelfEntity {
                // A look can remove the dying entity immediately, leaving only its final pose.
                let effects = scene.effects_mut();
                let result = effects.load_point_effect(assets, effect.id).and_then(|asset| {
                    if let Some(asset) = asset {
                        effects.place_point_effect_with(&asset, |placement| {
                            placement.position = effect.position;
                            placement.set_direction(Vec3::new(
                                effect.heading.sin(),
                                0.0,
                                effect.heading.cos(),
                            ));
                        })?;
                    }
                    Ok(())
                });
                if let Err(error) = result
                    && self.failures.insert(format!("effect {}", effect.id))
                {
                    tracing::warn!(effect = effect.id, %error, "death effect could not play");
                }
            } else {
                scene.effects_mut().pending_gameplay_effects.push(request);
            }
        }
        let weapon = assets.profile.profile.str("effects.strike_point") == Some("weapon");
        for impact in store.drain_impacts().collect::<Vec<_>>() {
            let attacker = store.get(impact.attack.attacker);
            let target = store.get(impact.attack.target);
            let point = if let Some(target) = target {
                let target_effect = self.effect_entity(target, scene, now);
                if let Some(attacker) = attacker.filter(|_| weapon) {
                    let mut pose = self
                        .visuals
                        .get_mut(&attacker.id)
                        .and_then(|visual| visual.object.as_mut())
                        .and_then(|object| match &mut object.preview {
                            Preview::Character(character) => {
                                Some(character.strike_attacker_pose(object.placement))
                            }
                            Preview::Geometry(_) => None,
                        })
                        .unwrap_or_default();
                    pose.target_root_offset = self
                        .visuals
                        .get_mut(&target.id)
                        .and_then(|visual| visual.object.as_mut())
                        .and_then(|object| match &mut object.preview {
                            Preview::Character(character) => character.model_root_joint(),
                            Preview::Geometry(_) => None,
                        });
                    weapon_strike_point(
                        self.effect_entity(attacker, scene, now),
                        target_effect,
                        pose,
                        |origin, direction| {
                            let placements = scene.zone_objects().placements();
                            let (index, _) = linked_object(placements, target.zone_object?)?;
                            let ray = cs_world::collision::Ray { origin, direction };
                            placements
                                .collision_triangles(index)
                                .filter_map(|triangle| {
                                    ray.hit(triangle, cs_world::collision::FaceTest::TwoSided, 0.0)
                                })
                                .filter(|hit| hit.t <= 256.0)
                                .min_by(|a, b| a.t.total_cmp(&b.t))
                                .map(|hit| hit.point)
                        },
                    )
                } else {
                    centre_strike_point(target_effect)
                }
            } else {
                impact.position
            };
            if impact.attack.kind == AttackKind::Strike
                && let Some(mut request) = melee_hit_request(
                    impact.right,
                    impact.left,
                    point,
                    &self.events,
                    None,
                    &mut self.random,
                )
            {
                request.motion = Motion::Fixed;
                request.source = if weapon {
                    Some(EntityJoint {
                        entity: impact.attack.target,
                        joint: 0,
                    })
                } else {
                    Some(EntityJoint {
                        entity: impact.attack.attacker,
                        joint: -1,
                    })
                };
                scene.effects_mut().pending_gameplay_effects.push(request);
            }
            if impact.attack.result == Outcome::Critical
                && let Some(request) =
                    self.events
                        .request("critical", Destination::Point(point), None, &mut self.random)
            {
                scene.effects_mut().pending_gameplay_effects.push(request);
            }
        }
    }

    fn report(&mut self, entity: &Entity, error: Box<dyn std::error::Error + Send + Sync>) {
        let asset = entity
            .traits
            .model
            .clone()
            .unwrap_or_else(|| format!("look {:?}", entity.traits.look));
        if self.failures.insert(asset.clone()) {
            tracing::warn!(%asset, %error, "entity outfit could not load");
        }
    }

    pub fn pick_bundle(&self, ray: cs_world::collision::Ray) -> Option<(EntityId, cs_world::collision::Hit)> {
        self.visuals
            .iter()
            .filter_map(|(&id, visual)| Some((id, bundle_shape_hit(visual, ray)?)))
            .min_by(|(_, a), (_, b)| a.t.total_cmp(&b.t))
    }

    pub fn bundle_shape_hit(&self, entity: &Entity, ray: cs_world::collision::Ray) -> Option<Vec3> {
        let visual = self.visuals.get(&entity.id)?;
        if visual.revision.0 != entity.generation {
            return None;
        }
        bundle_shape_hit(visual, ray).map(|hit| hit.point)
    }

    fn load_bundle(
        &mut self,
        store: &mut EntityStore,
        assets: &mut Assets,
        id: EntityId,
        revision: Revision,
    ) {
        let Some(asset) = self.bundle_asset.as_ref() else {
            return;
        };
        self.loads.mark(id, revision);
        if self.failures.contains(asset) {
            return;
        }
        let result = (|| -> Result<_> {
            let shape = assets.with_texture_quality(assets.texture_groups.characters, |assets| {
                super::geometry::Geometry::load_bundle(assets, &asset.parse()?)
            })?;
            if !shape.is_shape() {
                return Err("ground bundle model is not a shape".into());
            }
            Ok(shape)
        })();
        match result {
            Ok(shape) => {
                store.set_bundle_model(id, asset.clone());
                self.visuals.insert(
                    id,
                    Visual {
                        revision,
                        object: Some(Preview::Geometry(Box::new(shape)).into()),
                        placeholder: false,
                        drawn: false,
                        skeleton: String::new(),
                        timeline: String::new(),
                        clips: String::new(),
                        stopped_effects: false,
                        removing: false,
                    },
                );
            }
            Err(error) => {
                tracing::warn!(%asset, %error, "ground bundle model could not load");
                self.failures.insert(asset.clone());
            }
        }
    }

    /// Queues the entity's outfit load on the pool with its class, sort key and group cap (ENG-045, ENG-067).
    fn schedule(
        &mut self,
        assets: &Assets,
        entity: &Entity,
        own: bool,
        (class, key, concurrency): (TaskClass, u64, u8),
        now: f64,
    ) {
        let mut source = entity.look_source(None);
        if let (Some(player), LookSource::Player { race_class_look, .. }) = (entity.player, &mut source) {
            *race_class_look = assets
                .profile
                .profile
                .front_data()
                .creation
                .looks(u32::from(player.race), u32::from(player.class));
        }
        if entity.kind == Kind::Item {
            let look = (entity.template != 0).then_some(entity.template).or_else(|| {
                assets
                    .profile
                    .profile
                    .int(GROUND_LOOK)
                    .and_then(|id| u32::try_from(id).ok())
                    .filter(|&id| id != 0)
            });
            source = LookSource::Npc {
                template_look: look,
                scale: 1.0,
            };
        }
        let request = Request {
            source,
            kind: entity.kind,
            template: entity.template,
            form: entity.outfit.form,
            equipment: entity.outfit.equipment.clone(),
            back: entity.back_override.clone(),
            grade: entity
                .social
                .as_ref()
                .and_then(|tag| tag.clan.as_ref())
                .and_then(|clan| ClanGradePlug::select(&assets.profile.profile, clan)),
            wear: entity.worn_wear(own),
        };
        let reader = assets.reader();
        let resolver = Arc::clone(reader.resolver());
        let profile = assets.profile.clone();
        let dressing = Arc::clone(&self.dressing);
        let cache = Arc::clone(&self.plans);
        let revision = Revision::from(entity);
        self.loads.mark(entity.id, revision);
        let submitted = self.tasks.submit(
            format!("entity {} outfit", entity.id),
            class,
            key,
            concurrency,
            move || {
                dressing
                    .get_or_init(|| Dressing::load(&resolver, &profile).map_err(|error| error.to_string()))
                    .as_ref()
                    .map_err(|error| error.clone().into())
                    .and_then(|dress| request.load(&reader, &profile, dress, &cache, now))
            },
        );
        match submitted {
            Ok((id, task)) => self.loads.start(entity.id, revision, task, Some(id)),
            Err(error) => self.report(entity, error),
        }
    }

    /// Builds `plan`'s character, its textures and meshes requested as `class` (ENG-067).
    fn build(
        &mut self,
        assets: &mut Assets,
        plan: &LoadPlan,
        now: f64,
        class: TaskClass,
    ) -> Result<Character> {
        let cache = self.parts.entry(plan.descriptor.skeleton.clone()).or_default();
        cache.used = now;
        assets.with_request_class(class, |assets| {
            assets.with_texture_quality(assets.texture_groups.characters, |assets| {
                Character::build_entity(assets, plan, &mut self.failures, &mut cache.parts)
            })
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn install(
        &mut self,
        store: &mut EntityStore,
        scene: &mut WorldScene,
        assets: &mut Assets,
        id: EntityId,
        revision: Revision,
        plan: &LoadPlan,
        mut character: Character,
        now: f64,
        placeholder: bool,
    ) {
        // ITM-087 (Q-1625): the pulse clock is the entity's. Every re-install of the same entity's look keeps it,
        // whatever the new look's skeleton, timeline or clips; a new entity (generation) starts at 0, and so does
        // a look that replaces a placeholder, whose clock never ran.
        if let Some(old) = self.visuals.get(&id)
            && old.revision.0 == revision.0
            && !old.placeholder
            && let Some(Object {
                preview: Preview::Character(old),
                ..
            }) = &old.object
        {
            character.keep_entity_pulse(old);
        }
        let mut preserve = false;
        if let Some(old) = self.visuals.get_mut(&id)
            && old.revision.0 == revision.0
            && old.placeholder == placeholder
            && old.skeleton == plan.descriptor.skeleton
            && old.timeline == plan.descriptor.timeline
            && old.clips == plan.descriptor.clips
            && let Some(Object {
                preview: Preview::Character(old),
                ..
            }) = &mut old.object
        {
            preserve = true;
            character.preserve_entity_playback(old);
        }
        let [right, left] = plan
            .outfit
            .as_ref()
            .map_or_else(Default::default, |outfit| [outfit.right, outfit.left]);
        let weapon = Arc::from(store.dressed_weapon_kind(right, left));
        let look = plan.outfit.as_ref().map(|outfit| outfit.looks_id);
        if let Some(entity) = store.get(id) {
            character.bind_entity_draw_cap(entity.draw_cap_handle());
        }
        let mut model = character.entity_model(plan.binding_look.or(look), weapon, placeholder);
        model.scale = plan.scale;
        model.turns = plan.turns;
        model.remove_on_death = plan.remove_on_death;
        store.set_form_animations(id, !placeholder && plan.form_animations);
        store.attach_model(id, model, plan.outfit.as_ref(), preserve, now);
        let mut object = Object::from(Preview::Character(Box::new(character)));
        if !placeholder
            && let Err(error) = scene
                .effects_mut()
                .add_characters(assets, std::slice::from_ref(&object))
                .and_then(|()| match &mut object.preview {
                    Preview::Character(character) => character.attach_world_effect(scene.effects_mut()),
                    _ => Ok(()),
                })
            && self.failures.insert(format!("{} effects", plan.asset))
        {
            tracing::warn!(asset = %plan.asset, %error, "entity attachments could not load");
        }
        if !placeholder
            && let Some(previous) = self.visuals.get_mut(&id)
            && let (
                Preview::Character(character),
                Some(Object {
                    preview: Preview::Character(old),
                    ..
                }),
            ) = (&mut object.preview, &mut previous.object)
        {
            character.inherit_entity_effects(old, previous.stopped_effects);
        }
        object.pose = Some(PoseRequest::CapturePlayback);
        self.visuals.insert(
            id,
            Visual {
                revision,
                placeholder,
                object: Some(object),
                drawn: false,
                stopped_effects: false,
                removing: false,
                skeleton: plan.descriptor.skeleton.clone(),
                timeline: plan.descriptor.timeline.clone(),
                clips: plan.descriptor.clips.clone(),
            },
        );
    }

    pub fn set_hide_other_characters(&mut self, hide: bool) {
        self.hide_other_characters = hide;
    }

    /// Supplies the visible candidates and their priorities to the shared world draw.
    /// A draw may append scene objects for the duration of the callback. Restore the
    /// original object list before returning so the entity visuals recover their objects.
    pub fn with_draws<T>(
        &mut self,
        own: Option<EntityId>,
        draw_own: bool,
        selected: Option<EntityId>,
        draw: impl FnOnce(&mut Vec<Object>, Option<usize>, Option<usize>) -> T,
    ) -> T {
        self.with_draws_and_ids(own, draw_own, selected, |objects, own, selected, _| {
            draw(objects, own, selected)
        })
    }

    /// The sorted IDs correspond to the active-entity prefix of the draw list. Detached
    /// bodies follow that prefix and have no current entity ID for world text.
    pub fn with_draws_and_ids<T>(
        &mut self,
        own: Option<EntityId>,
        draw_own: bool,
        selected: Option<EntityId>,
        draw: impl FnOnce(&mut Vec<Object>, Option<usize>, Option<usize>, &[EntityId]) -> T,
    ) -> T {
        let hide_others = self.hide_other_characters;
        self.with_objects(
            own,
            selected,
            |id, visual| {
                visual.drawn
                    && if Some(id) == own {
                        draw_own
                    } else {
                        !hide_others
                            || visual
                                .object
                                .as_ref()
                                .is_some_and(|object| match &object.preview {
                                    Preview::Geometry(_) => true,
                                    Preview::Character(character) => character.is_bundle(),
                                })
                    }
            },
            draw,
        )
    }

    pub fn with_effects<T>(&mut self, update: impl FnOnce(&mut Vec<Object>) -> T) -> T {
        self.with_objects(None, None, |_, _| true, |objects, _, _, _| update(objects))
    }

    fn with_objects<T>(
        &mut self,
        own: Option<EntityId>,
        selected: Option<EntityId>,
        mut include: impl FnMut(EntityId, &Visual) -> bool,
        apply: impl FnOnce(&mut Vec<Object>, Option<usize>, Option<usize>, &[EntityId]) -> T,
    ) -> T {
        let mut ids = Vec::with_capacity(self.visuals.len());
        let mut objects = Vec::with_capacity(self.visuals.len());
        let mut own_index = None;
        let mut selected_index = None;
        for (&id, visual) in &mut self.visuals {
            if include(id, visual)
                && let Some(object) = visual.object.take()
            {
                if Some(id) == own {
                    own_index = Some(objects.len());
                }
                if Some(id) == selected {
                    selected_index = Some(objects.len());
                }
                ids.push(id);
                objects.push(object);
            }
        }
        let mut body_keys = Vec::new();
        for (&key, visual) in &mut self.bodies {
            if include(key.0, visual)
                && let Some(object) = visual.object.take()
            {
                body_keys.push(key);
                objects.push(object);
            }
        }
        let result = apply(&mut objects, own_index, selected_index, &ids);
        let mut objects = objects.into_iter();
        for (id, object) in ids.into_iter().zip(&mut objects) {
            if let Some(visual) = self.visuals.get_mut(&id) {
                visual.object = Some(object);
            }
        }
        for (key, object) in body_keys.into_iter().zip(objects) {
            if let Some(visual) = self.bodies.get_mut(&key) {
                visual.object = Some(object);
            }
        }
        result
    }
}

/// The cloak's movement state (CHR-041, CHR-042) for the entity's displayed movement.
fn cloak_movement(mode: cs_world::movement::Mode) -> Movement {
    use cs_world::movement::Mode;
    match mode {
        Mode::Stopped => Movement::Stand,
        Mode::Walk => Movement::Walk,
        Mode::Run => Movement::Run,
        Mode::Back => Movement::Back,
    }
}

fn linked_object<'a, 'zone>(
    placements: &'a cs_world::zone::PlacedObjects<'zone>,
    id: u32,
) -> Option<(usize, &'a cs_world::zone::PlacedObject<'zone>)> {
    placements
        .objects()
        .iter()
        .enumerate()
        .find(|(_, object)| object.placement().event_id == id && object.is_visible())
}

fn bundle_shape_hit(visual: &Visual, ray: cs_world::collision::Ray) -> Option<cs_world::collision::Hit> {
    if !visual.drawn || visual.removing {
        return None;
    }
    let object = visual.object.as_ref()?;
    let Preview::Geometry(shape) = &object.preview else {
        return None;
    };
    shape.bundle_hit(object.placement, ray)
}

#[derive(Debug)]
pub struct EntityFrame {
    pub now: f64,
    pub dt: f32,
    pub eye: Vec3,
    pub selected: Option<EntityId>,
}

pub(super) fn character_culling(
    assets: &Assets,
    view: &View,
    objects: &[Object],
    limits: WorldCharacterDraw,
) -> Vec<bool> {
    let mut skipped = vec![true; objects.len()];
    let mut visible = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        let priority = limits.own == Some(index) || limits.selected == Some(index);
        if let Preview::Character(character) = &object.preview {
            character.set_entity_capped(false);
            if !priority && !character.can_draw(assets, view, object.placement) {
                continue;
            }
            if character.is_bundle() {
                if let Some(skipped) = skipped.get_mut(index) {
                    *skipped = false;
                }
            } else {
                visible.push((
                    index,
                    priority,
                    object.placement.position.distance_squared(view.camera.eye),
                ));
            }
        }
    }
    if let Some(limit) = limits.limit {
        visible.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.2.total_cmp(&b.2)));
        let priority = visible.iter().take_while(|(_, priority, _)| *priority).count();
        let count = limit.max(priority);
        for &(index, _, _) in visible.iter().skip(count) {
            if let Some(Object {
                preview: Preview::Character(character),
                ..
            }) = objects.get(index)
            {
                character.set_entity_capped(true);
            }
        }
        visible.truncate(count);
    }
    for (index, _, _) in visible {
        if let Some(skipped) = skipped.get_mut(index) {
            *skipped = false;
        }
    }
    skipped
}

/// HUD-072 (Q-2305): whether a character's name plate follows its body: a player whose death clip has ended (a
/// corpse, holding the clip's final pose), until it stands again. While the clip still plays it does not.
#[must_use]
pub fn plate_follows_body(entity: &Entity) -> bool {
    entity.kind == Kind::Player && entity.life == Life::Corpse
}

/// Which pose height a name plate's anchor uses (HUD-072).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlatePose {
    /// None: the standing anchor.
    Standing,
    /// The root joint's height in the current pose.
    Sitting,
    /// The held body height of a dead player ([`held_body_height`], Q-2305).
    HeldBody,
}

/// HUD-072: a dead player's held body once its plate follows the body (Q-2305), else the root joint while sitting with
/// a sitting clip (ENT-056), else the standing anchor. A placeholder model has no skeleton of its own: standing.
fn plate_pose(entity: &Entity, placeholder: bool) -> PlatePose {
    if placeholder {
        PlatePose::Standing
    } else if plate_follows_body(entity) {
        PlatePose::HeldBody
    } else if entity.sitting() && entity.has_sitting_pose() {
        PlatePose::Sitting
    } else {
        PlatePose::Standing
    }
}

/// HUD-072 (Q-2305): a dead player's plate height from its held pose: the highest joint's height above `position_y`,
/// plus 0.25 m when the joints span less than 0.5 m vertically; none without joints. `joints` are character-space joint
/// matrices, placed in the world by `world`.
pub(super) fn held_body_height(world: Mat4, position_y: f32, joints: &[Mat4]) -> Option<f32> {
    let (low, high) = joints
        .iter()
        .map(|joint| (world * *joint).transform_point3(Vec3::ZERO).y)
        .fold(None, |span: Option<(f32, f32)>, y| {
            Some(span.map_or((y, y), |(low, high)| (low.min(y), high.max(y))))
        })?;
    let lift = if high - low < HELD_BODY_FLAT_SPAN {
        HELD_BODY_FLAT_LIFT
    } else {
        0.0
    };
    Some(high - position_y + lift)
}

/// HUD-072 (Q-2305): a held pose whose joints span less than this vertically (m) lies flat...
const HELD_BODY_FLAT_SPAN: f32 = 0.5;
/// ...and its plate rises this much more (m) above the highest joint.
const HELD_BODY_FLAT_LIFT: f32 = 0.25;

#[cfg(test)]
mod plate_tests;

#[cfg(test)]
#[cfg(feature = "gpu")]
mod tests;
