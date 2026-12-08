//! Resolver-backed slot dressing and GST-093 clip playback.

use std::time::Duration;

use cs_formats::{character::plug::JointRef, table::Value};
use cs_profile::engine::{
    items::ItemAudience,
    looks::{DEFAULT_HAIR_SLOT, HAIR_SLOT},
};
use cs_world::{
    animation::StartOptions,
    items::{ItemCatalog, SlotRole, outfit::Outfit},
    looks::{Appearance, LookSource, LooksTable},
};
use glam::Vec3;

use super::{SelectCamera, descriptor::HandJoints};
use crate::{
    assets::{Assets, LOAD_TIMEOUT, ReleaseProfile, Result},
    scene::{
        Character, Object, Placement, Preview,
        character::{AnimationSource, PoseRequest},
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
enum State {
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

#[derive(Debug)]
struct ClipIds {
    waiting: usize,
    in_view: usize,
    chosen: usize,
}

impl SlotActor {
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
        } else if !camera.playing() && camera.in_view() == Some(slot) {
            State::InView
        } else {
            State::Waiting
        }
    }

    fn start(&self, character: &mut Character, chosen_blend: f32, initial: bool) -> Result<()> {
        let (index, options) = self.playback(chosen_blend, initial);
        character.start_scene_clip(index, options)
    }

    fn playback(&self, chosen_blend: f32, initial: bool) -> (usize, StartOptions) {
        let index = match self.state {
            State::Waiting => self.clips.waiting,
            State::InView => self.clips.in_view,
            State::Chosen => self.clips.chosen,
        };
        (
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
        )
    }

    pub(super) fn update(
        &mut self,
        object: &mut Object,
        camera: &SelectCamera,
        dt: Duration,
        loop_phase: f64,
    ) -> Result<()> {
        let Preview::Character(character) = &mut object.preview else {
            return Ok(());
        };
        let next = Self::active_state(self.slot, camera);
        if next != self.state {
            self.state = next;
            self.start(character, camera.descriptor.data.chosen_blend, false)?;
            if next != State::Chosen {
                character.phase_capture_loop(loop_phase)?;
            }
        }
        character.step_capture(dt.as_secs_f32())
    }
}

pub(super) fn load(
    assets: &mut Assets,
    camera: &SelectCamera,
    summaries: &[SlotSummary<'_>],
) -> Result<(Vec<SlotActor>, Vec<Object>)> {
    let creation = &assets.profile.profile.front_data().creation;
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
        let character = creation
            .table("races")
            .and_then(|table| table.get(summary.race))
            .and_then(|row| match row.get("select_character") {
                Some(Value::Asset(id) | Value::Str(id)) => Some(id),
                _ => None,
            });
        if let Some((id, looks)) = character.zip(creation.looks(summary.race, summary.class)) {
            models.push((*summary, *slot, id.parse()?, looks));
        }
    }
    if models.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let source = ReleaseProfile(&assets.resolver);
    let looks = LooksTable::open_from(assets.profile.profile.tables(), &source)?;
    let items = ItemCatalog::open((*assets.profile.items).clone(), &source, ItemAudience::Client)?;
    assets.with_texture_quality(assets.texture_groups.characters, |assets| {
        let mut actors = Vec::new();
        let mut objects = Vec::new();
        for (summary, slot, id, look) in models {
            let Some(look_row) = looks.get(look) else { continue };
            let mut descriptor = Character::read_descriptor(assets, &id)?;
            if look_row.character != id.as_str() {
                let base = Character::read_descriptor(assets, &look_row.character.parse()?)?;
                descriptor.parts = base.parts;
                descriptor.plugs = base.plugs;
            }
            if look_row.hair_pattern.is_none() {
                let hair_slot = assets.profile.profile.str(HAIR_SLOT).unwrap_or(DEFAULT_HAIR_SLOT);
                descriptor.parts.remove(hair_slot);
            }
            let animation = AnimationSource::load(&assets.resolver, &assets.profile, &descriptor)?;
            let Some(mut outfit) = looks.dress(
                &items,
                LookSource::Player {
                    race_class_look: Some(look),
                    appearance: summary.appearance(),
                    form: None,
                },
                summary.equipment,
                &descriptor,
                animation.skeleton(),
            ) else {
                continue;
            };
            override_joints(
                &mut outfit,
                &items,
                summary.equipment,
                camera.descriptor.data.plug_joints,
            );
            let mut character = Character::load_outfit(assets, &id, descriptor, animation, outfit)?;
            // GST-091 step 4 (Q-1588): LOD 0 whatever the distance; frustum culling still applies.
            character.set_lod_rule(crate::scene::character::LodRule::Slot);
            let names = &camera.descriptor.data.clips;
            let clip = |name: &str| {
                character
                    .clips()
                    .index_of(name)
                    .ok_or_else(|| format!("{}: {id} has no clip {name:?}", camera.descriptor.id))
            };
            let actor = SlotActor {
                slot: slot.index,
                clips: ClipIds {
                    waiting: clip(&names.waiting)?,
                    in_view: clip(&names.in_view)?,
                    chosen: clip(&names.chosen)?,
                },
                state: SlotActor::initial_state(slot.index, camera, summary.created),
            };
            actor.start(&mut character, camera.descriptor.data.chosen_blend, true)?;
            character.step_capture(0.0)?;

            actors.push(actor);
            objects.push(Object {
                placement: Placement {
                    position: Vec3::from_array(slot.position),
                    heading: slot.heading,
                    ..Placement::default()
                },
                pose: Some(PoseRequest::CapturePlayback),
                ..Object::from(Preview::Character(Box::new(character)))
            });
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
                waiting: 3,
                in_view: 7,
                chosen: 9,
            },
            state: SlotActor::initial_state(0, &camera, false),
        };
        let (index, options) = actor.playback(camera.descriptor().data.chosen_blend, true);
        assert_eq!(index, 3);
        assert!(!options.once_and_hold);
        assert_eq!(SlotActor::active_state(1, &camera), State::Waiting);
        assert_eq!(SlotActor::initial_state(0, &camera, true), State::InView);

        assert!(camera.finish_path());
        actor.state = SlotActor::active_state(actor.slot, &camera);
        let (index, options) = actor.playback(camera.descriptor().data.chosen_blend, false);
        assert_eq!(index, 7);
        assert_eq!(options.blend_time, None);
        assert!(!options.once_and_hold);
        assert_eq!(SlotActor::active_state(1, &camera), State::Waiting);

        assert!(camera.choose());
        actor.state = SlotActor::active_state(actor.slot, &camera);
        let (index, options) = actor.playback(camera.descriptor().data.chosen_blend, false);
        assert_eq!(index, 9);
        assert_eq!(options.blend_time, Some(0.75));
        assert!(options.once_and_hold);
        assert_eq!(SlotActor::active_state(1, &camera), State::Waiting);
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
