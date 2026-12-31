//! Asset selection for character dressing (ITM-070 to ITM-086, ITM-090).

use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU32,
};

use cs_formats::{
    character::{
        Skeleton,
        descriptor::{Character, JointNames, JointProblem, resolve_joint},
        plug::{JointRef, Plug},
    },
    table::Value,
};
use cs_profile::{
    Profile, ProfileValue,
    engine::{
        audio::BLOW_SOUND,
        items::{Emissive, PLUG_REFERENCE_HEIGHT, WearOverlay},
        looks::DEFAULT_HAIR_SLOT,
    },
};

use super::{
    ArmourSound, EquipmentSlot, EquipmentSlots, ItemCatalog, ItemLookRow, ItemValue, ItemView, SlotRole,
};
use crate::{
    effects::glow::WeaponVisuals,
    looks::{Appearance, HAIR_SLOT, LookDimensions, LookSource, LooksRow, LooksTable},
};

/// A complete set of asset references and presentation choices for one look and equipment set.
///
/// The character descriptor still supplies the skeleton, clips, layer ranges and collision part.
/// Rebuild on an appearance or equipment change and use the default pieces while replacements load.
#[derive(Debug, Clone, PartialEq)]
pub struct Outfit {
    pub looks_id: u32,
    pub character: String,
    pub dimensions: LookDimensions,
    pub opacity: f32,
    pub parts: BTreeMap<String, String>,
    pub plugs: BTreeMap<String, OutfitPlug>,
    pub default_parts: BTreeMap<String, String>,
    pub default_plugs: BTreeMap<String, OutfitPlug>,
    pub effect_plugs: Vec<OutfitEffectPlug>,
    pub death_effect: Option<u32>,
    pub sounds: OutfitSounds,
    pub right: OutfitHand,
    pub left: OutfitHand,
    /// The parts that worn body-slot items gave (ITM-072), by part slot: the parts ITM-077 may overlay.
    pub worn_parts: BTreeMap<String, WornPart>,
    /// The wear overlay texture per part slot (ITM-077, CHR-022). Empty until [Outfit::apply_wear].
    pub overlays: BTreeMap<String, String>,
}

/// A part that a worn body-slot item put on the character (ITM-072).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WornPart {
    /// The item's equipment slot.
    pub slot: u8,
    /// The item's combined `durability_max`; 0 when the item has no durability.
    pub durability_max: u32,
    /// The item's `items.emissive` row (ITM-087); none while a form's model is drawn.
    pub emissive: Option<Emissive>,
}

/// What the client knows of a character's worn durability (ITM-077).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum WornWear {
    /// Nothing: no part gets an overlay.
    #[default]
    Unknown,
    /// Another player's `wear` of `EntitySpawn` and `EntityLooks` (ISV-041), as (slot, percent). A slot not
    /// listed is full.
    Percent(Vec<(u8, u8)>),
    /// The own player's choices from its inventory copy (IWN-003), as (slot, `looks.wear_overlays` index)
    /// from [wear_overlay]. A slot not listed has none.
    Chosen(Vec<(u8, u8)>),
}

/// ITM-077: the index of the first `looks.wear_overlays` entry whose `at_most` is at least
/// durability ÷ `durability_max`. An item without durability (`durability_max` 0) gets none.
#[must_use]
pub fn wear_overlay(overlays: &[WearOverlay], durability: u32, durability_max: u32) -> Option<usize> {
    if durability_max == 0 {
        return None;
    }
    let fraction = f64::from(durability) / f64::from(durability_max);
    overlays.iter().position(|overlay| fraction <= overlay.at_most)
}

/// ITM-077: the overlay a `wear` list (ISV-041) chooses for `slot`, its percentage used as received (p ÷ 100).
/// A slot not listed is full.
fn percent_overlay(overlays: &[WearOverlay], wear: &[(u8, u8)], slot: u8) -> Option<usize> {
    let percent = wear
        .iter()
        .find(|&&(listed, _)| listed == slot)
        .map_or(100, |&(_, percent)| percent);
    wear_overlay(overlays, u32::from(percent), 100)
}

/// What decides whether another player's `wear` change dresses the character again (ITM-077): the
/// `looks.wear_overlays` and the body slots, whose worn items give the parts that take overlays (costume
/// parts take none).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WearBands {
    overlays: Vec<WearOverlay>,
    body_slots: Vec<u8>,
}

impl WearBands {
    /// From `looks.wear_overlays` and the `equipment_slots` (ITM-030).
    #[must_use]
    pub fn new(overlays: &[WearOverlay], slots: &EquipmentSlots) -> Self {
        Self::with_body_slots(
            overlays,
            slots
                .iter()
                .filter(|slot| slot.role == SlotRole::Body)
                .map(|slot| slot.id),
        )
    }

    /// From `looks.wear_overlays` and the numbers of the body slots.
    #[must_use]
    pub fn with_body_slots(overlays: &[WearOverlay], body_slots: impl IntoIterator<Item = u8>) -> Self {
        Self {
            overlays: overlays.to_vec(),
            body_slots: body_slots.into_iter().collect(),
        }
    }

    /// The overlay each body slot's percentage in `wear` chooses, in slot order, as [Outfit::apply_wear]
    /// chooses it. Two `wear` lists with the same choices dress a character the same way.
    #[must_use]
    pub fn choices(&self, wear: &[(u8, u8)]) -> Vec<Option<usize>> {
        self.body_slots
            .iter()
            .map(|&slot| percent_overlay(&self.overlays, wear, slot))
            .collect()
    }
}

impl Outfit {
    /// ITM-077: gives each part from a worn body-slot item the overlay its durability chooses, and the
    /// other parts none. Call again when the wear changes; the parts stay as dressed.
    pub fn apply_wear(&mut self, overlays: &[WearOverlay], wear: &WornWear) {
        let listed = |list: &[(u8, u8)], slot| {
            list.iter()
                .find(|&&(listed, _)| listed == slot)
                .map(|&(_, value)| value)
        };
        self.overlays = self
            .worn_parts
            .iter()
            .filter(|(_, part)| part.durability_max != 0)
            .filter_map(|(part_slot, part)| {
                let index = match wear {
                    WornWear::Unknown => None,
                    WornWear::Percent(list) => percent_overlay(overlays, list, part.slot),
                    WornWear::Chosen(list) => listed(list, part.slot).map(usize::from),
                }?;
                Some((part_slot.clone(), overlays.get(index)?.texture.clone()))
            })
            .collect();
    }
}

/// One plug asset and the overrides to apply when its descriptor is ready.
#[derive(Debug, Clone, PartialEq)]
pub struct OutfitPlug {
    pub asset: String,
    /// None uses the plug asset's own joint.
    pub joint: Option<JointRef>,
    /// When present, multiply the asset's y scale by this factor and use it on all axes.
    pub height_factor: Option<f32>,
    pub visuals: WeaponVisuals,
    pub cloak: Option<CloakMaterial>,
    /// Effect bundle attached at the plug's position (FXR-080).
    pub attached_effect: Option<NonZeroU32>,
    /// The hand item's `items.emissive` row (ITM-087), when a worn item dressed this plug.
    pub emissive: Option<Emissive>,
}

/// A clan grade accessory and its optional rank effect (CSC-015).
#[derive(Debug, Clone, Copy)]
pub struct ClanGradePlug {
    model: u32,
    effect: Option<NonZeroU32>,
}

impl ClanGradePlug {
    pub fn select(profile: &Profile, clan: &crate::entities::SocialClan) -> Option<Self> {
        if clan.id == 0 {
            return None;
        }
        fn field<'a>(row: &'a ProfileValue, name: &str) -> Option<&'a ProfileValue> {
            let ProfileValue::Record(fields) = row else {
                return None;
            };
            fields.get(name)
        }
        let range = |row, key, value: u8| {
            let Some(ProfileValue::List(values)) = field(row, key) else {
                return false;
            };
            let [ProfileValue::Int(min), ProfileValue::Int(max)] = values.as_slice() else {
                return false;
            };
            (*min..=*max).contains(&i64::from(value))
        };
        let row = profile
            .list("clans.grade_plugs")?
            .iter()
            .find(|row| range(row, "tiers", clan.tier) && range(row, "grades", clan.grade))?;
        let number = |row, key| match field(row, key)? {
            ProfileValue::Int(value) => u32::try_from(*value).ok(),
            _ => None,
        };
        let effect = profile
            .get("clans.rank_effect")
            .filter(|row| {
                clan.place
                    .filter(|&place| place != 0)
                    .is_some_and(|place| range(row, "places", place))
            })
            .and_then(|row| NonZeroU32::new(number(row, "effect")?));
        Some(Self {
            model: number(row, "plug_model")?,
            effect,
        })
    }
}

/// A back-slot model with material supplied by the current presentation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackOverride {
    pub model: u32,
    pub replace_worn: bool,
    pub material: CloakMaterial,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloakMaterial {
    pub base: Option<String>,
    pub blend: Option<String>,
    pub emblem: Option<String>,
    /// RGB diffuse term, with zero for untinted textures.
    pub colour: u32,
}

impl CloakMaterial {
    pub fn diffuse(&self) -> [f32; 3] {
        [16, 8, 0].map(|shift| ((self.colour >> shift) & 0xff) as f32 / 255.0)
    }
}

impl OutfitPlug {
    /// Returns the resolved joint and a local copy of the plug for transforms and trails.
    /// An unresolved joint suppresses the plug (CHR-031).
    pub fn resolve(&self, plug: &Plug, skeleton: &dyn JointNames) -> Result<(usize, Plug), JointProblem> {
        let joint = resolve_joint(self.joint.as_ref().unwrap_or(&plug.joint), skeleton)?;
        let mut plug = plug.clone();
        if let Some(factor) = self.height_factor {
            let [_, y, _] = plug.scale;
            plug.scale = [factor * y; 3];
        }
        Ok((joint, plug))
    }

    /// The glow to attach to a loaded plug (FXR-085).
    #[must_use]
    pub fn glow_effect(&self, plug: &Plug) -> Option<NonZeroU32> {
        plug.effect_mesh.as_ref()?;
        self.visuals.glow_effect
    }
}

/// A persistent attachment to start with the owner and stop on death (FXR-080).
/// Pass `gated` to [`crate::effects::attach::EffectPlugInstance`] to control drawing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutfitEffectPlug {
    pub asset: String,
    pub gated: bool,
}

impl OutfitEffectPlug {
    /// A worn item's effect plug (ITM-081): its combined `effect_plug`, gated when its `effect_plug_gated` is true; in
    /// a slot that is or covers the left hand (`left`, [`super::EquipmentSlots::holds_left_hand`]) its combined
    /// `effect_plug_left` instead, when that is not null (Q-1878).
    pub fn worn(item: ItemView<'_>, left: bool) -> Option<Self> {
        let plug = |column| item.get(column).and_then(|value| value.as_asset());
        let asset = left
            .then(|| plug("effect_plug_left"))
            .flatten()
            .or_else(|| plug("effect_plug"))?;
        Some(Self {
            asset: asset.to_owned(),
            gated: item.get("effect_plug_gated") == Some(ItemValue::Bool(true)),
        })
    }
}

/// A profile's scripted `weapon_visuals(item)` rule (FXR-086, ITM-080), which dressing runs on each worn hand item's
/// combined view (ITM-027) in place of the built-in rule. cs-world has no script host: the client supplies one
/// backed by its profile's sandbox through [ItemCatalog::set_weapon_visuals].
///
/// Dressing calls it once per hand item each time an outfit is built (on an equipment or appearance change, ITM-078),
/// never per frame.
pub trait WeaponVisualsRule: Send + Sync + std::fmt::Debug {
    /// The rule's result for `item`, or `None` to use the built-in rule ([builtin_weapon_visuals]): when the profile
    /// does not script the rule, or its result could not be used.
    fn weapon_visuals(&self, item: ItemView<'_>) -> Option<WeaponVisuals>;
}

/// FXR-086's built-in `weapon_visuals` rule: the item view's combined `glow_effect`, `trail_colour` and `hit_effect`
/// columns, 0 and null meaning none.
#[must_use]
pub fn builtin_weapon_visuals(item: ItemView<'_>) -> WeaponVisuals {
    let number = |column| item.get(column)?.as_u32();
    let trail_colour = item.get("trail_colour").and_then(|value| {
        let ItemValue::List(values) = value else {
            return None;
        };
        let [Value::UInt(r), Value::UInt(g), Value::UInt(b), Value::UInt(a)] = values.as_slice() else {
            return None;
        };
        Some([
            u8::try_from(*r).ok()?,
            u8::try_from(*g).ok()?,
            u8::try_from(*b).ok()?,
            u8::try_from(*a).ok()?,
        ])
    });
    WeaponVisuals::from_item_columns(number("glow_effect"), trail_colour, number("hit_effect"))
}

/// The hand item's weapon class and the `weapon_visuals` rule's result (FXR-086: the profile's scripted rule when
/// the catalog has one, else the built-in rule), including its melee hit effect.
/// These follow the equipped item even when it has no visible plug.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct OutfitHand {
    /// None is an empty hand. Zero is a valid kind for a known item.
    pub kind: Option<u16>,
    pub weight: Option<u32>,
    pub visuals: WeaponVisuals,
}

/// Resolved AUD-030 sound IDs and the two looks death sounds. Zero means unbound.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct OutfitSounds {
    pub movement: u32,
    pub struck: u32,
    pub breathe: u32,
    pub blow: u32,
    pub attack: u32,
    pub upper_armour: u32,
    pub lower_armour: u32,
    pub shield: u32,
    pub death: [u32; 2],
}

impl LooksTable {
    /// Rebuilds the outfit from the current equipment. First use [Self::select] to find the
    /// descriptor and load it and its skeleton. A missing looks row produces no outfit
    /// and uses [LookDimensions::defaults] for collision.
    ///
    /// Pass the equipment pairs available to the viewer. For NPCs and monsters, map the
    /// template's hand items to the equipment table's hand roles.
    #[must_use]
    pub fn dress(
        &self,
        items: &ItemCatalog,
        source: LookSource,
        worn: &[(u8, u32)],
        descriptor: &Character,
        skeleton: &Skeleton,
    ) -> Option<Outfit> {
        self.dress_with_back(items, source, worn, descriptor, skeleton, None)
    }

    pub fn dress_with_back(
        &self,
        items: &ItemCatalog,
        source: LookSource,
        worn: &[(u8, u32)],
        descriptor: &Character,
        skeleton: &Skeleton,
        back: Option<&BackOverride>,
    ) -> Option<Outfit> {
        self.dress_with_social(items, source, worn, descriptor, skeleton, back, None)
    }

    #[expect(clippy::too_many_arguments)]
    pub fn dress_with_social(
        &self,
        items: &ItemCatalog,
        source: LookSource,
        worn: &[(u8, u32)],
        descriptor: &Character,
        skeleton: &Skeleton,
        back: Option<&BackOverride>,
        grade: Option<ClanGradePlug>,
    ) -> Option<Outfit> {
        let looks = self.select(source)?;
        let joints = self.resolve_joints(looks.id, skeleton)?;
        let profile = items.profile().profile();
        let (appearance, form) = match source {
            LookSource::Player { appearance, form, .. } => (appearance, form),
            LookSource::Npc { .. } => (Appearance::default(), None),
        };
        // ITM-087: a form's model, or a form's hands, keep their materials.
        let own_model = match source {
            LookSource::Player { form, .. } => {
                form.is_none_or(|form| form.look.is_none() && form.keep_animations)
            }
            LookSource::Npc { .. } => true,
        };
        let emissive_rows = if own_model {
            items.profile().emissive()
        } else {
            &[]
        };
        let emissive = |item: &ItemView<'_>| super::emissive::choose(emissive_rows, *item);
        let worn: BTreeMap<_, _> = worn.iter().copied().collect();
        let worn: Vec<_> = items
            .slots()
            .iter()
            .filter_map(|slot| {
                let number = match form.filter(|form| !form.keep_animations) {
                    Some(form) => match slot.role {
                        SlotRole::RightHand => form.right_hand,
                        SlotRole::LeftHand => form.left_hand,
                        _ => None,
                    },
                    None => worn.get(&slot.id).copied(),
                }?;
                let item = items.resolve_for_client(number)?;
                let look = item.model().and_then(|model| items.item_look(model, looks.body));
                Some(WornItem { slot, item, look })
            })
            .collect();
        let covered: BTreeSet<_> = worn
            .iter()
            .filter(|worn| worn.slot.role == SlotRole::Costume)
            .flat_map(|worn| worn.slot.covers.iter().copied())
            .collect();
        let visible = || worn.iter().filter(|worn| !covered.contains(&worn.slot.id));

        let default_parts = looks.dress_parts(descriptor, profile, appearance.face, appearance.hair);
        let mut parts = descriptor.parts.clone();
        let hair_slot = profile.str(HAIR_SLOT).unwrap_or(DEFAULT_HAIR_SLOT);
        let mut helmet = false;
        let mut worn_parts = BTreeMap::new();
        for worn in visible().filter(|worn| worn.slot.role == SlotRole::Body) {
            if let Some(slot) = worn.dress_part(&mut parts) {
                helmet |= slot == hair_slot;
                let part = WornPart {
                    slot: worn.slot.id,
                    durability_max: worn.number("durability_max").unwrap_or(0),
                    emissive: emissive(&worn.item),
                };
                if let Some(asset) = parts.get(slot) {
                    worn_parts.insert(slot, (asset.clone(), part));
                }
            }
        }
        looks.apply_appearance(&mut parts, profile, appearance, helmet);
        for worn in visible().filter(|worn| worn.slot.role == SlotRole::Costume) {
            worn.dress_part(&mut parts);
            // ITM-090 (Q-2609): each companion dresses its part slot with the part of the item at the worn item's
            // base + offset, without a variant; a missing item or part leaves the slot's default part.
            for companion in &worn.slot.companions {
                let part = worn
                    .item
                    .base()
                    .checked_add(companion.offset)
                    .and_then(|key| items.base_item(key))
                    .and_then(|item| item.model())
                    .and_then(|model| items.item_look(model, looks.body))
                    .and_then(|look| look.part)
                    .or_else(|| default_parts.get(&companion.part_slot).map(String::as_str));
                match part {
                    Some(asset) => parts.insert(companion.part_slot.clone(), asset.to_owned()),
                    None => parts.remove(&companion.part_slot),
                };
            }
        }
        for hides in visible().filter_map(|worn| worn.look.map(|look| look.hides)) {
            for slot in hides.iter() {
                parts.remove(slot);
            }
        }
        // A part that the face, hair, a costume or hiding replaced or removed is no longer the item's.
        let worn_parts = worn_parts
            .into_iter()
            .filter(|(slot, (asset, _))| parts.get(*slot) == Some(asset))
            .map(|(slot, (_, part))| (slot.to_owned(), part))
            .collect();

        let height_factor = (looks.plug_scale == 1).then(|| {
            // CHR-004's box top is in model space. Looks collision overrides do not change the box.
            skeleton.height(1.0) / profile.float(PLUG_REFERENCE_HEIGHT).unwrap_or(1.8) as f32
        });
        let default_plugs: BTreeMap<_, _> = descriptor
            .plugs
            .iter()
            .map(|(slot, entry)| {
                let plug = OutfitPlug {
                    asset: entry.plug.clone(),
                    joint: entry.joint.clone(),
                    height_factor: height_factor.filter(|_| matches!(slot.as_str(), "right" | "left")),
                    visuals: WeaponVisuals::default(),
                    cloak: None,
                    attached_effect: None,
                    emissive: None,
                };
                (slot.clone(), plug)
            })
            .collect();
        let mut plugs = default_plugs.clone();
        let mut right = OutfitHand::default();
        let mut left = OutfitHand::default();
        let mut worn_back = false;
        for worn in &worn {
            let (slot, joint, visuals) = match worn.slot.role {
                SlotRole::RightHand => {
                    right = worn.hand(items);
                    (
                        "right",
                        worn.hand_joint(joints.right, joints.right_shield),
                        right.visuals,
                    )
                }
                SlotRole::LeftHand => {
                    left = worn.hand(items);
                    (
                        "left",
                        worn.hand_joint(joints.left, joints.left_shield),
                        left.visuals,
                    )
                }
                SlotRole::Back => ("back", joints.back, WeaponVisuals::default()),
                _ => continue,
            };
            if covered.contains(&worn.slot.id) {
                continue;
            }
            if let Some(asset) = worn.look.and_then(|look| look.plug) {
                worn_back |= slot == "back";
                plugs.insert(
                    slot.to_owned(),
                    OutfitPlug {
                        asset: asset.to_owned(),
                        joint: u32::try_from(joint).ok().map(JointRef::Index),
                        height_factor: height_factor.filter(|_| slot != "back"),
                        visuals,
                        cloak: None,
                        attached_effect: None,
                        emissive: (slot != "back").then(|| emissive(&worn.item)).flatten(),
                    },
                );
            } else if let Some(plug) = plugs.get_mut(slot)
                && worn.slot.role != SlotRole::Back
            {
                plug.visuals = visuals;
            }
        }

        if let Some(back) = back.filter(|back| back.replace_worn || !worn_back)
            && let Some(plug) = items.item_look(back.model, looks.body).and_then(|look| look.plug)
        {
            plugs.insert(
                "back".into(),
                OutfitPlug {
                    asset: plug.to_owned(),
                    joint: u32::try_from(joints.back).ok().map(JointRef::Index),
                    height_factor: None,
                    visuals: WeaponVisuals::default(),
                    cloak: Some(back.material.clone()),
                    attached_effect: None,
                    emissive: None,
                },
            );
        }

        if let Some(grade) = grade.filter(|_| matches!(source, LookSource::Player { form: None, .. }))
            && let Some(asset) = items
                .item_look(grade.model, looks.body)
                .and_then(|look| look.plug)
        {
            plugs.insert(
                "clan_grade".into(),
                OutfitPlug {
                    asset: asset.to_owned(),
                    joint: None,
                    height_factor: None,
                    visuals: WeaponVisuals {
                        glow_effect: grade.effect,
                        ..WeaponVisuals::default()
                    },
                    cloak: None,
                    attached_effect: None,
                    emissive: None,
                },
            );
        }

        let effect_plugs = looks
            .effect_plug
            .map(|asset| OutfitEffectPlug {
                asset: asset.to_owned(),
                gated: false,
            })
            .into_iter()
            .chain(worn.iter().filter_map(|worn| {
                OutfitEffectPlug::worn(worn.item, items.slots().holds_left_hand(worn.slot))
            }))
            .collect();
        Some(Outfit {
            looks_id: looks.id,
            opacity: looks.opacity,
            character: looks.character.to_owned(),
            dimensions: looks.dimensions(descriptor, skeleton, source.scale()),
            parts,
            plugs,
            default_parts,
            default_plugs,
            effect_plugs,
            death_effect: looks.death_effect,
            sounds: sound_slots(looks, &worn, profile),
            right,
            left,
            worn_parts,
            overlays: BTreeMap::new(),
        })
    }
}

struct WornItem<'a> {
    slot: &'a EquipmentSlot,
    item: ItemView<'a>,
    look: Option<ItemLookRow<'a>>,
}

impl<'a> WornItem<'a> {
    fn dress_part(&self, parts: &mut BTreeMap<String, String>) -> Option<&'a str> {
        let slot = self.slot.part_slot.as_deref()?;
        let asset = self.look?.part?;
        parts.insert(slot.to_owned(), asset.to_owned());
        Some(slot)
    }

    fn shield(&self) -> bool {
        self.item.get("category").and_then(|value| value.as_enum()) == Some("shield")
    }

    fn hand_joint(&self, hand: i16, shield: i16) -> i16 {
        if shield >= 0 && self.shield() {
            shield
        } else {
            hand
        }
    }

    fn number(&self, column: &str) -> Option<u32> {
        self.item.get(column)?.as_u32()
    }

    fn hand(&self, items: &ItemCatalog) -> OutfitHand {
        OutfitHand {
            kind: self.number("kind").and_then(|kind| u16::try_from(kind).ok()),
            weight: self.number("weight"),
            visuals: items.weapon_visuals(self.item),
        }
    }
}

fn sound_slots(looks: LooksRow<'_>, worn: &[WornItem<'_>], profile: &Profile) -> OutfitSounds {
    let hand = |role| worn.iter().find(|worn| worn.slot.role == role);
    let right = hand(SlotRole::RightHand);
    let left = hand(SlotRole::LeftHand);
    let armour = |tag| {
        worn.iter()
            .find(|worn| worn.slot.armour_sound == Some(tag))
            .and_then(|worn| worn.number("struck_sound"))
            .unwrap_or_default()
    };
    OutfitSounds {
        movement: looks.sound_move.unwrap_or_default(),
        struck: looks.sound_struck.unwrap_or_default(),
        breathe: looks.sound_breathe.unwrap_or_default(),
        blow: profile
            .int(BLOW_SOUND)
            .and_then(|id| u32::try_from(id).ok())
            .unwrap_or_default(),
        attack: right.or(left).map_or_else(
            || looks.sound_attack.unwrap_or_default(),
            |item| item.number("swing_sound").unwrap_or_default(),
        ),
        upper_armour: armour(ArmourSound::Upper),
        lower_armour: armour(ArmourSound::Lower),
        shield: left
            .filter(|worn| worn.shield())
            .and_then(|worn| worn.number("struck_sound"))
            .unwrap_or_default(),
        death: [
            looks.sound_death_a.unwrap_or_default(),
            looks.sound_death_b.unwrap_or_default(),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cs_formats::table::{KeyRef, Lookup, RowInput, TableBuilder};
    use cs_profile::{
        MemorySource,
        engine::{engine_tables, profile_schema},
    };

    #[test]
    fn t_aud_04_equipped_item_owns_attack_slot_even_when_silent() {
        let tables = engine_tables().unwrap();
        let profile = Profile::defaults(&profile_schema().unwrap(), &tables);
        let resolver = |_: &str, _: KeyRef<'_>| Lookup::Found;
        let mut items = TableBuilder::new(tables.get("items").unwrap());
        items.push_row(
            RowInput::new(())
                .with("id", 1u32)
                .with("name", "fixture.bow")
                .with("category", "weapon"),
        );
        items.push_row(
            RowInput::new(())
                .with("id", 2u32)
                .with("name", "fixture.rod")
                .with("category", "weapon")
                .with("swing_sound", 42u32),
        );
        let source = MemorySource::new().with("tables/items.cstbl", items.finish(&resolver).unwrap().bytes());
        let items = ItemCatalog::open(
            cs_profile::engine::items::ItemProfile::from_profile(profile.clone(), &tables).unwrap(),
            &source,
            crate::items::ItemAudience::Client,
        )
        .unwrap();
        let mut looks = TableBuilder::new(tables.get("looks").unwrap());
        looks.push_row(
            RowInput::new(())
                .with("id", 1u32)
                .with("character", "fixture/actor.cschr")
                .with("sound_attack", 4u32),
        );
        let looks = LooksTable::open(profile.tables(), looks.finish(&resolver).unwrap().bytes()).unwrap();
        let worn = |slot, item| WornItem {
            slot: items.slots().get(slot).unwrap(),
            item: items.resolve(item).unwrap(),
            look: None,
        };
        let attack = |hands: &[WornItem<'_>]| sound_slots(looks.get(1).unwrap(), hands, &profile).attack;
        let [right, left] = [
            cs_profile::engine::items::DEFAULT_RIGHT_HAND,
            cs_profile::engine::items::DEFAULT_LEFT_HAND,
        ];
        assert_eq!(attack(&[]), 4);
        assert_eq!(attack(&[worn(left, 1)]), 0);
        assert_eq!(attack(&[worn(left, 2)]), 42);
        assert_eq!(attack(&[worn(right, 1), worn(left, 2)]), 0);
    }
}
