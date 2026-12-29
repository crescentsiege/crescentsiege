//! Inputs to item dressing and its animation context (ENT-020, ENT-055, ENT-090).

use cs_profile::engine::entities::WeaponKind;

use super::{Entity, EntityStore, InvalidEntity, Outfit, Speeds, validate_wear};
use crate::{
    items::{
        EquipmentSlots, ItemCatalog, SlotRole,
        outfit::{WearBands, WornWear},
    },
    looks::{Appearance, FormLook, LookSource},
};

impl Entity {
    pub fn look_source(&self, form: Option<FormLook>) -> LookSource {
        if self.player.is_some() {
            LookSource::Player {
                race_class_look: self.traits.look,
                appearance: Appearance {
                    face: self.outfit.appearance.first().copied().map(u32::from),
                    hair: self.outfit.appearance.get(1).copied().map(u32::from),
                },
                form,
            }
        } else {
            LookSource::Npc {
                template_look: self.traits.look,
                scale: self.traits.scale,
            }
        }
    }

    /// What the client knows of this character's worn durability (ITM-077): the own player's from its
    /// inventory copy once the client sets it, any player's from `wear` (the own player's too until then,
    /// Q-1571), and nothing for other kinds.
    pub fn worn_wear(&self, own: bool) -> WornWear {
        if let Some(chosen) = self.own_wear.as_ref().filter(|_| own) {
            WornWear::Chosen(chosen.clone())
        } else if self.player.is_some() {
            WornWear::Percent(self.outfit.wear.clone().unwrap_or_default())
        } else {
            WornWear::Unknown
        }
    }
}

pub fn template_equipment(items: &ItemCatalog, right: Option<u32>, left: Option<u32>) -> Vec<(u8, u32)> {
    template_hands(items.slots(), right, left)
}

/// As [`template_equipment`], by the equipment slots `slots` alone.
pub fn template_hands(slots: &EquipmentSlots, right: Option<u32>, left: Option<u32>) -> Vec<(u8, u32)> {
    slots
        .iter()
        .filter_map(|slot| {
            let item = match slot.role {
                SlotRole::RightHand => right,
                SlotRole::LeftHand => left,
                _ => None,
            }?;
            Some((slot.id, item))
        })
        .collect()
}

pub fn weapon_kind(kinds: &[WeaponKind], right: Option<u16>, left: Option<u16>) -> &str {
    weapon_kind_with_weight(kinds, right, left, None)
}

pub(super) fn weapon_kind_with_weight(
    kinds: &[WeaponKind],
    right: Option<u16>,
    left: Option<u16>,
    right_weight: Option<u32>,
) -> &str {
    fn matches(classes: Option<&[u16]>, item: Option<u16>) -> bool {
        classes.is_none_or(|classes| item.map_or(classes.is_empty(), |kind| classes.contains(&kind)))
    }

    kinds
        .iter()
        .find(|kind| {
            matches(kind.right.as_deref(), right)
                && matches(kind.left.as_deref(), left)
                && kind
                    .min_weight
                    .is_none_or(|min| right_weight.is_some_and(|weight| weight >= min))
        })
        .map_or("none", |kind| kind.name.as_str())
}

impl EntityStore {
    pub fn set_social_tag(&mut self, id: super::EntityId, social: super::SocialTag, now: f64) {
        if let Some(record) = self.known(id)
            && record.social.as_ref() != Some(&social)
        {
            record.social = Some(social);
            record.looks_revision = record.looks_revision.wrapping_add(1);
            record.looks_changed = now;
        }
    }

    pub fn set_standing(&mut self, id: super::EntityId, standing: super::Standing, now: f64) {
        // Players carry titles and flags; an NPC (a siege monument) can carry the hostility override (WAR-106).
        if let Some(record) = self.known(id)
            && record.kind.is_character()
            && record.standing != Some(standing)
        {
            record.standing = Some(standing);
            record.looks_revision = record.looks_revision.wrapping_add(1);
            record.looks_changed = now;
        }
    }

    pub fn set_back_override(
        &mut self,
        id: super::EntityId,
        back: Option<crate::items::outfit::BackOverride>,
        now: f64,
    ) {
        if let Some(record) = self.known(id)
            && record.back_override != back
        {
            record.back_override = back;
            record.looks_revision = record.looks_revision.wrapping_add(1);
            record.looks_changed = now;
        }
    }

    /// Sets the own player's wear overlay choices from its inventory copy (ITM-077), as (slot,
    /// `looks.wear_overlays` index) from [crate::items::outfit::wear_overlay]. A change dresses the
    /// character again (ENT-090); the same choices do not.
    pub fn set_own_wear(&mut self, wear: Vec<(u8, u8)>, now: f64) {
        if let Some(id) = self.own
            && let Some(record) = self.records.get_mut(&id)
            && record.own_wear.as_ref() != Some(&wear)
        {
            record.own_wear = Some(wear);
            record.looks_revision = record.looks_revision.wrapping_add(1);
            record.looks_changed = now;
        }
    }

    /// Sets what decides whether a looks change that differs only in `wear` dresses a character again
    /// (ITM-077). Until it is set, every such change does.
    pub fn set_wear_bands(&mut self, bands: WearBands) {
        self.wear_bands = Some(bands);
    }

    /// Stores an `EntityLooks` outfit (ENT-090). A change dresses the character again, except that a change
    /// of `wear` alone does so only when it changes a part's chosen overlay (ITM-077).
    pub fn replace_outfit(
        &mut self,
        id: super::EntityId,
        outfit: Outfit,
        speeds: Option<Speeds>,
        now: f64,
    ) -> Result<(), InvalidEntity> {
        let own = self.own == Some(id);
        let Some(record) = self.records.get_mut(&id) else {
            self.known(id);
            return Ok(());
        };
        validate_wear(&outfit)?;
        if record.outfit != outfit {
            let redress = match &self.wear_bands {
                Some(bands) if same_but_wear(&record.outfit, &outfit) => {
                    // The own player dressed from its inventory copy does not read `wear`.
                    let chosen = own && record.own_wear.is_some();
                    let wear = |outfit: &Outfit| bands.choices(outfit.wear.as_deref().unwrap_or_default());
                    !chosen && wear(&record.outfit) != wear(&outfit)
                }
                _ => true,
            };
            record.outfit = outfit;
            if redress {
                record.looks_revision = record.looks_revision.wrapping_add(1);
                record.looks_changed = now;
            }
        }
        if let Some(speeds) = speeds {
            record.traits.speeds = speeds;
        }
        Ok(())
    }
}

/// Whether two outfits differ at most in their `wear` percentages.
fn same_but_wear(old: &Outfit, new: &Outfit) -> bool {
    let Outfit {
        appearance,
        equipment,
        form,
        wear: _,
    } = old;
    (appearance, equipment, form) == (&new.appearance, &new.equipment, &new.form)
}
