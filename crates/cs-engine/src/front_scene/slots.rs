//! Resolver-backed slot dressing and GST-093 clip playback. A host without a worker pool loads the slot models with
//! the scene, in place; one with a pool reads each on a task ([`SlotModel::read`]) and builds it from memory
//! ([`super::SelectScene::show_slot`], ENG-041).

use std::{sync::Arc, time::Duration};

use cs_formats::{
    character::{descriptor, plug::JointRef},
    table::Value,
};
use cs_pack_core::{AssetId, Resolver};
use cs_profile::{
    Profile,
    engine::looks::{DEFAULT_HAIR_SLOT, HAIR_SLOT},
};
use cs_world::{
    animation::StartOptions,
    items::{ItemCatalog, SlotRole, outfit::Outfit},
    looks::{Appearance, LookSource, LooksTable},
};
use glam::Vec3;

use super::{SelectCamera, SelectSlot, descriptor::HandJoints};
use crate::{
    assets::{Assets, LOAD_TIMEOUT, ReleaseProfile, Result, RuntimeProfile},
    scene::{
        Character, Object, Placement, Preview,
        character::{AnimationSource, OutfitReader, OutfitReads, PoseRequest},
    },
};

/// Model inputs from one used CharacterList slot.
#[derive(Debug, Clone, Copy)]
pub struct SlotSummary<'a> {
    pub slot: u8,
    pub race: u32,
    pub class: u32,
    pub appearance: &'a [u16],
    pub equipment: &'a [(u8, u32)],
    /// A slot just created in GST-123 starts on the in-view clip.
    pub created: bool,
}

impl SlotSummary<'_> {
    /// GST-091: the summary's `appearance` value 0 is the face number and value 1 the hair number.
    fn appearance(&self) -> Appearance {
        Appearance {
            face: self.appearance.first().copied().map(u32::from),
            hair: self.appearance.get(1).copied().map(u32::from),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    Waiting,
    InView,
    Chosen,
}

#[derive(Debug)]
pub(crate) struct SlotActor {
    pub slot: u8,
    clips: ClipIds,
    state: State,
}

/// The clip table indices of the scene's `clips`; `None` for a name the clip table lacks (GST-093, Q-2250).
#[derive(Debug)]
struct ClipIds {
    waiting: Option<usize>,
    in_view: Option<usize>,
    chosen: Option<usize>,
}

impl ClipIds {
    /// Looks the scene's clip names up with `index_of`, logging each missing one once per race and clip
    /// ([`warn_missing_clip`]).
    fn resolve(
        names: &super::descriptor::Clips,
        race: u32,
        character: &str,
        scene: &str,
        index_of: impl Fn(&str) -> Option<usize>,
    ) -> Self {
        let clip = |name: &str| {
            let index = index_of(name);
            if index.is_none() {
                warn_missing_clip(race, name, character, scene);
            }
            index
        };
        Self {
            waiting: clip(&names.waiting),
            in_view: clip(&names.in_view),
            chosen: clip(&names.chosen),
        }
    }
}

fn warned_clips() -> std::sync::MutexGuard<'static, std::collections::BTreeSet<(u32, String)>> {
    static WARNED: std::sync::OnceLock<std::sync::Mutex<std::collections::BTreeSet<(u32, String)>>> =
        std::sync::OnceLock::new();
    WARNED
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// GST-093 (Q-2250): logs that `race`'s select character lacks the scene clip `clip`, once per race and clip for the
/// process. Returns whether this call logged it.
fn warn_missing_clip(race: u32, clip: &str, character: &str, scene: &str) -> bool {
    let first = warned_clips().insert((race, clip.to_owned()));
    if first {
        tracing::warn!(
            race,
            clip,
            %character,
            %scene,
            "the select character has no such clip; it keeps its current clip or bind pose"
        );
    }
    first
}

impl SlotActor {
    /// The GST-093 clip state the actor is in.
    pub(super) fn state(&self) -> State {
        self.state
    }

    fn initial_state(slot: u8, camera: &SelectCamera, created: bool) -> State {
        if created {
            State::InView
        } else {
            Self::active_state(slot, camera)
        }
    }

    fn active_state(slot: u8, camera: &SelectCamera) -> State {
        if camera.chosen() == Some(slot) {
            State::Chosen
        } else if !camera.playing() && camera.in_view() == Some(slot) && camera.lit() {
            // GST-080B: with `light_on = "hover"` the character in view loops `in_view` only while lit.
            State::InView
        } else {
            State::Waiting
        }
    }

    /// Whether the handover waits for this actor's `chosen` clip (GST-140): not when its clip table lacks it
    /// (Q-2250).
    pub(super) fn has_chosen_clip(&self) -> bool {
        self.clips.chosen.is_some()
    }

    /// Starts the clip of the actor's state; without one the character keeps the clip it plays, or its bind pose
    /// (Q-2250).
    fn start(&self, character: &mut Character, chosen_blend: f32, initial: bool) -> Result<()> {
        match self.playback(chosen_blend, initial) {
            Some((index, options)) => character.start_scene_clip(index, options),
            None => Ok(()),
        }
    }

    fn playback(&self, chosen_blend: f32, initial: bool) -> Option<(usize, StartOptions)> {
        let index = match self.state {
            State::Waiting => self.clips.waiting,
            State::InView => self.clips.in_view,
            State::Chosen => self.clips.chosen,
        }?;
        Some((
            index,
            StartOptions {
                force: true,
                blend_time: if initial {
                    Some(0.0)
                } else {
                    (self.state == State::Chosen).then_some(chosen_blend)
                },
                once_and_hold: self.state == State::Chosen,
                ..StartOptions::default()
            },
        ))
    }

    pub(super) fn update(&mut self, object: &mut Object, camera: &SelectCamera, dt: Duration) -> Result<()> {
        let Preview::Character(character) = &mut object.preview else {
            return Ok(());
        };
        let next = Self::active_state(self.slot, camera);
        if next != self.state {
            self.state = next;
            self.start(character, camera.descriptor.data.chosen_blend, false)?;
        }
        character.step_capture(Self::advanced(self.slot, camera, dt).as_secs_f32())
    }

    /// GST-080B: with `light_on = "hover"` only the character in view advances, and none during a path; the others
    /// hold the frame they are on.
    fn advanced(slot: u8, camera: &SelectCamera, dt: Duration) -> Duration {
        let holds =
            camera.descriptor.light_on_hover() && (camera.playing() || camera.in_view() != Some(slot));
        if holds { Duration::ZERO } else { dt }
    }
}

/// One used slot's model to load (GST-091): the scene's slot, the race's select character, the look the race and
/// class wear, and the summary's appearance and equipment. Made from the CharacterList summaries without reading
/// anything ([`super::SelectScene::slot_models`]); a host with a worker pool reads it on a task
/// ([`Self::read`]) and builds it from memory ([`super::SelectScene::show_slot`]).
#[derive(Debug, Clone)]
pub struct SlotModel {
    place: SelectSlot,
    race: u32,
    character: AssetId,
    look: u32,
    appearance: Appearance,
    equipment: Vec<(u8, u32)>,
    created: bool,
    joints: HandJoints,
    /// GST-091A: the select rig's plugs, drawn on their own joints instead of the worn hand items; `None` for a model
    /// from the race's `select_character`.
    rig_plugs: Option<Vec<String>>,
}

impl SlotModel {
    /// The scene slot it stands in.
    pub fn slot(&self) -> u8 {
        self.place.index
    }

    /// Reads, on a pool task, what the model is built from (ENG-041, ENG-042): its descriptor (and the look's base
    /// character's parts and plugs), its animation, and every part and plug its outfit may draw. `None` when the
    /// look shows no model: the slot stays empty, as a scene loaded with its slot models leaves it.
    pub fn read(&self, catalog: &SlotCatalog, reader: &OutfitReader) -> Result<Option<SlotReads>> {
        let dressed = dress(
            catalog,
            &reader.profile().profile,
            self,
            |id| reader.descriptor(id),
            |descriptor| reader.animation(descriptor),
        )?;
        Ok(dressed.map(|(descriptor, animation, outfit)| {
            let reads = reader.outfit(&descriptor, &outfit);
            SlotReads {
                model: self.clone(),
                descriptor,
                animation: Arc::new(animation),
                outfit,
                reads,
            }
        }))
    }
}

/// The tables the slot models are dressed from (GST-091): the looks table and the client's item catalogue.
#[derive(Debug)]
pub struct SlotCatalog {
    looks: LooksTable,
    items: ItemCatalog,
}

impl SlotCatalog {
    /// Reads the tables through `reader`'s release and profile, on a pool task in a host with one.
    pub fn read(reader: &OutfitReader) -> Result<Self> {
        Self::open(reader.resolver(), reader.profile())
    }

    fn open(resolver: &Resolver, profile: &RuntimeProfile) -> Result<Self> {
        let source = ReleaseProfile(resolver);
        Ok(Self {
            looks: LooksTable::open_from(profile.profile.tables(), &source)?,
            items: profile.client_items(&source)?,
        })
    }
}

/// What a slot model's pool task read ([`SlotModel::read`]), which the frame thread builds it from without reading
/// the release ([`super::SelectScene::show_slot`]).
#[derive(Debug)]
pub struct SlotReads {
    model: SlotModel,
    descriptor: descriptor::Character,
    animation: Arc<AnimationSource>,
    outfit: Outfit,
    reads: OutfitReads,
}

impl SlotReads {
    /// The model these reads are of.
    pub fn model(&self) -> &SlotModel {
        &self.model
    }
}

/// The slot models `summaries` ask for, in summary order: those whose race names a select character and whose race
/// and class have a look. Reads nothing. Fails for a summary of a slot the scene lacks, or two of one slot.
pub(super) fn models(
    profile: &Profile,
    camera: &SelectCamera,
    summaries: &[SlotSummary<'_>],
) -> Result<Vec<SlotModel>> {
    let creation = &profile.front_data().creation;
    let mut present = std::collections::BTreeSet::new();
    let mut models = Vec::new();
    for summary in summaries {
        let slot = camera
            .descriptor
            .slot(summary.slot)
            .ok_or_else(|| format!("{}: missing slot {}", camera.descriptor.id, summary.slot))?;
        if !present.insert(summary.slot) {
            return Err(format!("duplicate character summary for slot {}", summary.slot).into());
        }
        let rig = creation.select_rig(summary.race, summary.class);
        let character = rig.as_ref().map(|rig| rig.character.as_str()).or_else(|| {
            creation
                .table("races")
                .and_then(|table| table.get(summary.race))
                .and_then(|row| match row.get("select_character") {
                    Some(Value::Asset(id) | Value::Str(id)) => Some(id),
                    _ => None,
                })
        });
        if let Some((id, look)) = character.zip(creation.looks(summary.race, summary.class)) {
            models.push(SlotModel {
                place: *slot,
                race: summary.race,
                character: id.parse()?,
                look,
                appearance: summary.appearance(),
                equipment: summary.equipment.to_vec(),
                created: summary.created,
                joints: camera.descriptor.data.plug_joints,
                rig_plugs: rig.map(|rig| rig.plugs),
            });
        }
    }
    Ok(models)
}

/// The descriptor, animation and outfit of `model` (GST-091), its descriptor and animation read by `descriptor` and
/// `animation`; `None` when the looks table lacks its look or the look dresses no outfit.
fn dress(
    catalog: &SlotCatalog,
    profile: &Profile,
    model: &SlotModel,
    descriptor: impl Fn(&AssetId) -> Result<descriptor::Character>,
    animation: impl FnOnce(&descriptor::Character) -> Result<AnimationSource>,
) -> Result<Option<(descriptor::Character, AnimationSource, Outfit)>> {
    let Some(look_row) = catalog.looks.get(model.look) else {
        return Ok(None);
    };
    let mut character = descriptor(&model.character)?;
    if look_row.character != model.character.as_str() {
        let base = descriptor(&look_row.character.parse()?)?;
        character.parts = base.parts;
        character.plugs = base.plugs;
    }
    if look_row.hair_pattern.is_none() {
        let hair_slot = profile.str(HAIR_SLOT).unwrap_or(DEFAULT_HAIR_SLOT);
        character.parts.remove(hair_slot);
    }
    let animation = animation(&character)?;
    let Some(mut outfit) = catalog.looks.dress(
        &catalog.items,
        LookSource::Player {
            race_class_look: Some(model.look),
            appearance: model.appearance,
            form: None,
        },
        &model.equipment,
        &character,
        animation.skeleton(),
    ) else {
        return Ok(None);
    };
    override_joints(&mut outfit, &catalog.items, &model.equipment, model.joints);
    if let Some(plugs) = &model.rig_plugs {
        rig_plugs(&mut outfit, plugs);
    }
    Ok(Some((character, animation, outfit)))
}

/// Poses `character`, the model of the scene slot `place`, on its GST-093 clip: the clip of `state`, else of the
/// state a slot starts in.
#[allow(clippy::too_many_arguments)]
fn place(
    camera: &SelectCamera,
    id: &AssetId,
    race: u32,
    place: &SelectSlot,
    created: bool,
    state: Option<State>,
    rig: bool,
    mut character: Character,
) -> Result<(SlotActor, Object)> {
    // GST-091 step 4 (Q-1588): LOD 0 whatever the distance; frustum culling still applies.
    character.set_lod_rule(crate::scene::character::LodRule::Slot);
    // GST-091A: a select rig's plugs draw with no weapon trail (and, with no worn item's visuals, no glow).
    if rig {
        character.trails = false;
    }
    let clips = ClipIds::resolve(
        &camera.descriptor.data.clips,
        race,
        id.as_str(),
        &camera.descriptor.id,
        |name| character.clips().index_of(name),
    );
    let actor = SlotActor {
        slot: place.index,
        clips,
        state: state.unwrap_or_else(|| SlotActor::initial_state(place.index, camera, created)),
    };
    actor.start(&mut character, camera.descriptor.data.chosen_blend, true)?;
    character.step_capture(0.0)?;
    let object = Object {
        placement: Placement {
            position: Vec3::from_array(place.position),
            heading: place.heading,
            ..Placement::default()
        },
        pose: Some(PoseRequest::CapturePlayback),
        ..Object::from(Preview::Character(Box::new(character)))
    };
    Ok((actor, object))
}

/// Loads the slot models of `summaries` in place (a host without a worker pool, and the start of one): reads them,
/// and waits for their textures.
pub(super) fn load(
    assets: &mut Assets,
    camera: &SelectCamera,
    summaries: &[SlotSummary<'_>],
) -> Result<(Vec<SlotActor>, Vec<Object>)> {
    let models = models(&assets.profile.profile, camera, summaries)?;
    if models.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let catalog = SlotCatalog::open(&assets.resolver, &assets.profile)?;
    assets.with_texture_quality(assets.texture_groups.characters, |assets| {
        let mut actors = Vec::new();
        let mut objects = Vec::new();
        for model in models {
            let dressed = dress(
                &catalog,
                &assets.profile.profile,
                &model,
                |id| Character::read_descriptor(assets, id),
                |descriptor| AnimationSource::load(&assets.resolver, &assets.profile, descriptor),
            )?;
            let Some((descriptor, animation, outfit)) = dressed else {
                continue;
            };
            let character = Character::load_outfit(assets, &model.character, descriptor, animation, outfit)?;
            let (actor, object) = place(
                camera,
                &model.character,
                model.race,
                &model.place,
                model.created,
                None,
                model.rig_plugs.is_some(),
                character,
            )?;
            actors.push(actor);
            objects.push(object);
        }
        assets.textures.finish_pending(LOAD_TIMEOUT)?;
        for object in &objects {
            if let Preview::Character(character) = &object.preview {
                character.check()?;
            }
        }
        Ok((actors, objects))
    })
}

/// Builds the slot model `reads` read from memory (ENG-041, ENG-071): it reads nothing and waits for no texture or
/// mesh, which stream in with stand-ins until uploaded. A piece listed in `failed` falls back to its slot's default
/// ([`Character::build_outfit`]). The model keeps the clip state `state` of the model it replaces, if any.
pub(super) fn build(
    assets: &mut Assets,
    camera: &SelectCamera,
    reads: &SlotReads,
    failed: &std::collections::BTreeSet<String>,
    state: Option<State>,
) -> Result<(SlotActor, Object)> {
    let SlotReads {
        model,
        descriptor,
        animation,
        outfit,
        reads,
    } = reads;
    let character = assets.with_texture_quality(assets.texture_groups.characters, |assets| {
        Character::build_outfit(
            assets,
            &model.character,
            descriptor.clone(),
            Arc::clone(animation),
            outfit.clone(),
            reads,
            failed,
        )
    })?;
    place(
        camera,
        &model.character,
        model.race,
        &model.place,
        model.created,
        state,
        model.rig_plugs.is_some(),
        character,
    )
}

/// A slot model built from its reads ([`super::SelectScene::stage_slot`]) but not yet shown: its textures and plug
/// meshes stream while the scene still shows the slots it replaces, and it is shown with the rest of its list in one
/// frame ([`super::SelectScene::swap_slots`], ENG-067).
#[derive(Debug)]
pub struct StagedSlot {
    actor: SlotActor,
    object: Object,
    created: bool,
}

impl StagedSlot {
    pub(super) fn new(actor: SlotActor, object: Object, reads: &SlotReads) -> Self {
        Self {
            actor,
            object,
            created: reads.model.created,
        }
    }

    /// The scene slot it stands in.
    pub fn slot(&self) -> u8 {
        self.actor.slot
    }

    /// `None` while its textures or plug meshes are loading; then the pieces whose textures or mesh failed
    /// ([`Character::failed_pieces`]).
    pub fn failed_pieces(&self) -> Option<std::collections::BTreeSet<String>> {
        match &self.object.preview {
            Preview::Character(character) => character.failed_pieces(),
            Preview::Geometry(_) => Some(std::collections::BTreeSet::new()),
        }
    }
}

/// Replaces the shown slot models, `actors` and `objects` (the slot models in slot order, then the create preview),
/// with `staged`, all at once. A staged model whose slot was shown keeps that model's clip state; one in a slot that
/// was empty starts as a newly loaded model does.
pub(super) fn swap(
    camera: &SelectCamera,
    actors: &mut Vec<SlotActor>,
    objects: &mut Vec<Object>,
    mut staged: Vec<StagedSlot>,
) -> Result<()> {
    staged.sort_by_key(StagedSlot::slot);
    let shown: std::collections::BTreeMap<u8, State> =
        actors.iter().map(|actor| (actor.slot, actor.state)).collect();
    let preview = objects.split_off(actors.len().min(objects.len()));
    actors.clear();
    objects.clear();
    for StagedSlot {
        mut actor,
        mut object,
        created,
    } in staged
    {
        let state = shown
            .get(&actor.slot)
            .copied()
            .unwrap_or_else(|| SlotActor::initial_state(actor.slot, camera, created));
        if state != actor.state
            && let Preview::Character(character) = &mut object.preview
        {
            actor.state = state;
            actor.start(character, camera.descriptor.data.chosen_blend, true)?;
            character.step_capture(0.0)?;
        }
        actors.push(actor);
        objects.push(object);
    }
    objects.extend(preview);
    Ok(())
}

/// GST-091A: a select rig's `plugs` are drawn on their own joints instead of the character's hand items, which are
/// not drawn, and with no weapon glow or trail.
fn rig_plugs(outfit: &mut Outfit, plugs: &[String]) {
    for map in [&mut outfit.plugs, &mut outfit.default_plugs] {
        map.remove("right");
        map.remove("left");
        for (index, asset) in plugs.iter().enumerate() {
            map.insert(
                format!("{RIG_PLUG}{index}"),
                cs_world::items::outfit::OutfitPlug {
                    asset: asset.clone(),
                    joint: None,
                    height_factor: None,
                    visuals: Default::default(),
                    cloak: None,
                    attached_effect: None,
                    emissive: None,
                },
            );
        }
    }
    outfit.right = Default::default();
    outfit.left = Default::default();
}

/// GST-091A: the plug slot name prefix of a select rig's plugs, numbered from 0 in the row's order.
pub(crate) const RIG_PLUG: &str = "select_rig_";

fn override_joints(outfit: &mut Outfit, items: &ItemCatalog, equipment: &[(u8, u32)], joints: HandJoints) {
    let left = equipment
        .iter()
        .rev()
        .find(|(slot, _)| {
            items
                .slots()
                .get(*slot)
                .is_some_and(|slot| slot.role == SlotRole::LeftHand)
        })
        .and_then(|&(_, number)| items.resolve_for_client(number));
    let shield = left
        .and_then(|item| item.get("category"))
        .and_then(|value| value.as_enum())
        == Some("shield");
    for (slot, joint) in hand_joints(joints, shield) {
        if let Some(joint) = joint {
            for plugs in [&mut outfit.plugs, &mut outfit.default_plugs] {
                if let Some(plug) = plugs.get_mut(slot) {
                    plug.joint = Some(JointRef::Index(joint));
                }
            }
        }
    }
}

/// GST-091 step 3: the right hand plugs on `plug_joints.right`; the left hand on `plug_joints.shield`
/// for a shield (falling back to `left` when unset), else on `plug_joints.left`.
fn hand_joints(joints: HandJoints, shield: bool) -> [(&'static str, Option<u32>); 2] {
    let left = if shield {
        joints.shield.or(joints.left)
    } else {
        joints.left
    };
    [("right", joints.right), ("left", left)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::front_scene::tests::motion;

    #[test]
    fn gst_093_slot_playback_follows_camera_creation_and_choice() {
        let mut camera = motion("opening = 'opening'\nchosen_blend = 0.75");
        let mut actor = SlotActor {
            slot: 0,
            clips: ClipIds {
                waiting: Some(3),
                in_view: Some(7),
                chosen: Some(9),
            },
            state: SlotActor::initial_state(0, &camera, false),
        };
        let (index, options) = actor
            .playback(camera.descriptor().data.chosen_blend, true)
            .unwrap();
        assert_eq!(index, 3);
        assert!(!options.once_and_hold);
        assert_eq!(SlotActor::active_state(1, &camera), State::Waiting);
        assert_eq!(SlotActor::initial_state(0, &camera, true), State::InView);

        assert!(camera.finish_path());
        actor.state = SlotActor::active_state(actor.slot, &camera);
        let (index, options) = actor
            .playback(camera.descriptor().data.chosen_blend, false)
            .unwrap();
        assert_eq!(index, 7);
        assert_eq!(options.blend_time, None);
        assert!(!options.once_and_hold);
        assert_eq!(SlotActor::active_state(1, &camera), State::Waiting);

        assert!(camera.choose());
        actor.state = SlotActor::active_state(actor.slot, &camera);
        let (index, options) = actor
            .playback(camera.descriptor().data.chosen_blend, false)
            .unwrap();
        assert_eq!(index, 9);
        assert_eq!(options.blend_time, Some(0.75));
        assert!(options.once_and_hold);
        assert_eq!(SlotActor::active_state(1, &camera), State::Waiting);
        assert!(actor.has_chosen_clip());
    }

    /// GST-093, GST-140 (Q-2250): a scene clip the select character's clip table lacks is logged once per race and
    /// clip; in that state the character starts nothing, so it keeps the clip it plays (or its bind pose), and the
    /// handover does not wait for a `chosen` clip it lacks.
    #[test]
    fn gst_093_q2250_a_missing_select_clip_is_logged_once_and_starts_nothing() {
        let mut camera =
            motion("opening = 'opening'\n[clips]\nwaiting = 'idle'\nin_view = 'idle'\nchosen = 'bow'");
        let names = &camera.descriptor().data.clips;
        let index_of = |name: &str| (name == "rest").then_some(2);
        let (race, other) = (93_001, 93_002);
        let clips = ClipIds::resolve(names, race, "characters/sample.cschr", "synthetic", index_of);
        assert_eq!((clips.waiting, clips.in_view, clips.chosen), (None, None, None));
        // `idle` (two roles) and `bow` were logged for this race by the resolve, so neither logs again; another
        // race logs its own.
        assert!(!warn_missing_clip(
            race,
            "idle",
            "characters/sample.cschr",
            "synthetic"
        ));
        assert!(!warn_missing_clip(
            race,
            "bow",
            "characters/sample.cschr",
            "synthetic"
        ));
        assert!(warn_missing_clip(
            other,
            "idle",
            "characters/sample.cschr",
            "synthetic"
        ));
        assert!(warned_clips().contains(&(race, "idle".to_owned())));
        assert!(!warned_clips().contains(&(race, "rest".to_owned())));

        let mut actor = SlotActor {
            slot: 0,
            clips: ClipIds {
                waiting: Some(2),
                in_view: None,
                chosen: None,
            },
            state: SlotActor::initial_state(0, &camera, false),
        };
        assert_eq!(actor.playback(0.6, true).map(|(index, _)| index), Some(2));
        assert!(camera.finish_path());
        actor.state = SlotActor::active_state(actor.slot, &camera);
        assert_eq!(actor.state, State::InView);
        assert!(actor.playback(0.6, false).is_none(), "keeps the waiting clip");
        assert!(camera.choose());
        actor.state = SlotActor::active_state(actor.slot, &camera);
        assert_eq!(actor.state, State::Chosen);
        assert!(actor.playback(0.6, false).is_none());
        assert!(!actor.has_chosen_clip(), "the handover does not wait");
    }

    // GST-080B: with `light_on = "hover"` the character in view loops `in_view` while lit and `waiting` while not;
    // only it advances, and no character does during a path.
    #[test]
    fn gst_080b_only_the_character_in_view_advances_and_loops_in_view_while_lit() {
        let dt = Duration::from_millis(40);
        let mut camera = motion(
            "light_on = 'hover'\nstart_region = [0, 0, 1, 1]\n[[moves]]\nfrom = 0\nto = 1\npath = 'move_a'",
        );
        assert_eq!(SlotActor::active_state(0, &camera), State::Waiting, "not lit");
        assert_eq!(
            SlotActor::advanced(0, &camera, dt),
            dt,
            "the character in view advances"
        );
        assert_eq!(
            SlotActor::advanced(1, &camera, dt),
            Duration::ZERO,
            "the others hold their frame"
        );
        camera.set_hover(true);
        assert_eq!(SlotActor::active_state(0, &camera), State::InView);
        assert_eq!(SlotActor::active_state(1, &camera), State::Waiting);
        assert!(camera.move_to(1));
        assert_eq!(
            SlotActor::active_state(1, &camera),
            State::Waiting,
            "not lit during a path"
        );
        for slot in [0, 1] {
            assert_eq!(
                SlotActor::advanced(slot, &camera, dt),
                Duration::ZERO,
                "held during a path"
            );
        }
        assert!(camera.finish_path());
        assert_eq!(SlotActor::active_state(1, &camera), State::InView);
        assert_eq!(SlotActor::advanced(1, &camera, dt), dt);
        assert!(camera.choose());
        assert_eq!(SlotActor::active_state(1, &camera), State::Chosen);
        assert_eq!(
            SlotActor::advanced(1, &camera, dt),
            dt,
            "the chosen character plays its clip"
        );

        // `light_on = "slot"`: every character advances, and the one in view loops `in_view` with no cursor.
        let camera = motion("");
        assert_eq!(SlotActor::active_state(0, &camera), State::InView);
        assert_eq!(SlotActor::advanced(1, &camera, dt), dt);
    }

    #[test]
    fn gst_091_slot_appearance_and_hand_joints_follow_the_summary_and_scene() {
        let summary = |appearance| SlotSummary {
            slot: 0,
            race: 1,
            class: 1,
            appearance,
            equipment: &[],
            created: false,
        };
        assert_eq!(
            summary(&[7, 9, 4]).appearance(),
            Appearance {
                face: Some(7),
                hair: Some(9)
            }
        );
        assert_eq!(
            summary(&[3]).appearance(),
            Appearance {
                face: Some(3),
                hair: None
            }
        );
        assert_eq!(summary(&[]).appearance(), Appearance::default());

        let joints = HandJoints {
            right: Some(2),
            left: Some(7),
            shield: Some(3),
        };
        assert_eq!(
            hand_joints(joints, false),
            [("right", Some(2)), ("left", Some(7))]
        );
        assert_eq!(hand_joints(joints, true), [("right", Some(2)), ("left", Some(3))]);
        let no_shield = HandJoints {
            shield: None,
            ..joints
        };
        assert_eq!(
            hand_joints(no_shield, true),
            [("right", Some(2)), ("left", Some(7))]
        );
        assert_eq!(
            hand_joints(HandJoints::default(), true),
            [("right", None), ("left", None)]
        );
    }
}
