//! Shared, read-only item resolution and equipment tables.

pub mod emissive;
pub mod outfit;
mod view;

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use cs_formats::table::{BindError, Elems, Nullable, RowRef, Str, Table, Value};
use cs_formats::typed_table;
use cs_profile::engine::items::{
    DEFAULT_LEFT_HAND, DEFAULT_RIGHT_HAND, EQUIPMENT_SLOTS, ITEM_LOOKS, ITEM_VARIANTS, ITEMS,
    ItemContentError, ItemTables, validate_tables,
};
use cs_profile::{ProfileSource, SourceError, TableOpenError};

pub use cs_profile::engine::items::{ItemAudience, ItemProfile};
pub use view::{ItemFlags, ItemValue, ItemView};

use crate::effects::glow::WeaponVisuals;
use outfit::{WeaponVisualsRule, builtin_weapon_visuals};

#[derive(Debug, thiserror::Error)]
pub enum ItemLoadError {
    #[error(transparent)]
    Open(#[from] TableOpenError),
    #[error(transparent)]
    Content(#[from] ItemContentError),
    #[error("tables/item_looks.cstbl: {0}")]
    LooksColumns(#[from] BindError),
}

/// The rows an item number resolves to (ITM-001).
#[derive(Debug, Clone, Copy)]
pub struct ItemRows<'t> {
    /// The `items` row of the base key.
    pub base: RowRef<'t>,
    /// The variant number and its `item_variants` row, when that row exists.
    pub variant: Option<(u32, RowRef<'t>)>,
    /// The base row has a variant set but the variant row is missing (`items.missing_variant` = `base`).
    pub missing_variant: bool,
}

impl<'t> ItemRows<'t> {
    /// Build the combined view using the profile that resolved these rows.
    pub fn view(self, profile: &'t ItemProfile, number: u32) -> ItemView<'t> {
        ItemView::new(profile, number, self.base, self.variant, self.missing_variant)
    }
}

/// Splits an item number into its base key and variant number and finds their rows (ITM-001). Returns
/// `None` for 0 and for unknown numbers (ITM-002). A pure function of the number and the tables (ITM-003).
pub fn resolve_rows<'t>(
    items: &'t Table,
    variants: Option<&'t Table>,
    divisor: u32,
    missing_variant_uses_base: bool,
    number: u32,
) -> Option<ItemRows<'t>> {
    let rows = cs_profile::engine::items::resolve_rows(
        Some(items),
        variants,
        divisor,
        missing_variant_uses_base,
        number,
    )
    .ok()?;
    Some(ItemRows {
        base: rows.base,
        variant: rows.variant,
        missing_variant: rows.missing_variant,
    })
}

/// Item tables from one profile. Missing base items and fallback equipment slots (ITM-102)
/// work the same way on the client and the server.
#[derive(Debug)]
pub struct ItemCatalog {
    profile: ItemProfile,
    audience: ItemAudience,
    items: Option<Table>,
    variants: Option<Table>,
    slots: EquipmentSlots,
    looks: Option<ItemLooksRows>,
    look_index: BTreeMap<(u32, u16), usize>,
    warned_unknown: Mutex<HashSet<u32>>,
    /// The profile's scripted `weapon_visuals` (FXR-086); `None` uses the built-in rule.
    weapon_visuals: Option<Arc<dyn WeaponVisualsRule>>,
}

impl ItemCatalog {
    /// Loads available tables against their effective schemas. Server loads omit client-only assets.
    pub fn open(
        profile: ItemProfile,
        source: &dyn ProfileSource,
        audience: ItemAudience,
    ) -> Result<Self, ItemLoadError> {
        let open = |name| match profile.profile().tables().open_from(source, name) {
            Ok(table) => Ok(Some(table)),
            Err(TableOpenError::Source {
                error: SourceError::NotFound(_),
                ..
            }) => Ok(None),
            Err(error) => Err(error),
        };
        let items = open(ITEMS)?;
        let variants = if profile.variant_divisor() > 0 {
            open(ITEM_VARIANTS)?
        } else {
            None
        };
        let slots = open(EQUIPMENT_SLOTS)?;
        let (looks, effects) = if audience == ItemAudience::Client {
            (open(ITEM_LOOKS)?, open("effects")?)
        } else {
            (None, None)
        };
        let look_index = validate_tables(
            &profile,
            ItemTables {
                items: items.as_ref(),
                variants: variants.as_ref(),
                equipment_slots: slots.as_ref(),
                item_looks: looks.as_ref(),
                effects: effects.as_ref(),
            },
            audience,
            |warning| tracing::warn!("{warning}"),
        )?;
        let slots = EquipmentSlots::from_table(slots.as_ref());
        Ok(Self {
            profile,
            audience,
            items,
            variants,
            slots,
            looks: looks.map(ItemLooksRows::bind).transpose()?,
            look_index,
            warned_unknown: Mutex::default(),
            weapon_visuals: None,
        })
    }

    /// Runs `rule` in place of the built-in `weapon_visuals` (FXR-086) for every hand item this catalog dresses;
    /// `None` restores the built-in rule. A client sets the profile's scripted rule here when it binds one.
    pub fn set_weapon_visuals(&mut self, rule: Option<Arc<dyn WeaponVisualsRule>>) {
        self.weapon_visuals = rule;
    }

    /// [Self::set_weapon_visuals], by value.
    #[must_use]
    pub fn with_weapon_visuals(mut self, rule: Option<Arc<dyn WeaponVisualsRule>>) -> Self {
        self.set_weapon_visuals(rule);
        self
    }

    /// The `weapon_visuals` rule's result for `item` (FXR-086, ITM-080): the scripted rule's when one is set and its
    /// result can be used, else the built-in rule's (the item's own columns).
    #[must_use]
    pub fn weapon_visuals(&self, item: ItemView<'_>) -> WeaponVisuals {
        self.weapon_visuals
            .as_ref()
            .and_then(|rule| rule.weapon_visuals(item))
            .unwrap_or_else(|| builtin_weapon_visuals(item))
    }

    pub fn profile(&self) -> &ItemProfile {
        &self.profile
    }

    pub fn slots(&self) -> &EquipmentSlots {
        &self.slots
    }

    /// Resolves the number with no side effects. Unknown items are absent.
    pub fn resolve(&self, number: u32) -> Option<ItemView<'_>> {
        let rows = resolve_rows(
            self.items.as_ref()?,
            self.variants.as_ref(),
            self.profile.variant_divisor(),
            self.profile.missing_variant_uses_base(),
            number,
        )?;
        Some(rows.view(&self.profile, number))
    }

    /// Resolves a client item and logs an unknown number once per catalog.
    pub fn resolve_for_client(&self, number: u32) -> Option<ItemView<'_>> {
        let item = self.resolve(number);
        if item.is_none()
            && number != 0
            && self
                .warned_unknown
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(number)
        {
            tracing::warn!(item = number, "unknown item number");
        }
        item
    }

    /// The `items` row with key `key` alone, without a variant (ITM-090, Q-2609: the item a costume slot's companion
    /// entry names). None when the row is missing.
    pub fn base_item(&self, key: u32) -> Option<ItemView<'_>> {
        let base = self.items.as_ref()?.get(key)?;
        Some(ItemView::new(&self.profile, key, base, None, false))
    }

    /// Looks up the exact body first and then the body-0 fallback.
    pub fn item_look(&self, model: u32, body: u16) -> Option<ItemLookRow<'_>> {
        let index = self
            .look_index
            .get(&(model, body))
            .or_else(|| self.look_index.get(&(model, 0)))?;
        self.looks.as_ref()?.row(*index)
    }

    /// Maps worn slot keys to views and omits unknown items and slots.
    pub fn equipment(&self, worn: impl IntoIterator<Item = (u8, u32)>) -> BTreeMap<&str, ItemView<'_>> {
        worn.into_iter()
            .filter_map(|(slot, item)| {
                let key = self.slots.get(slot)?.key.as_str();
                let view = match self.audience {
                    ItemAudience::Client => self.resolve_for_client(item),
                    ItemAudience::Server => self.resolve(item),
                }?;
                Some((key, view))
            })
            .collect()
    }
}

typed_table! {
    pub struct ItemLooksRows => ItemLookRow {
        id: u32 = "id",
        model: u32 = "model",
        body: u16 = "body",
        part: Nullable<Str> = "part",
        plug: Nullable<Str> = "plug",
        hides: Elems<Str> = "hides",
    }
}

/// Slot roles used by dressing, sound and equip rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotRole {
    Other,
    RightHand,
    LeftHand,
    Body,
    Back,
    Costume,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArmourSound {
    Upper,
    Lower,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EquipmentSlot {
    pub id: u8,
    pub key: String,
    pub label: Option<String>,
    pub role: SlotRole,
    pub part_slot: Option<String>,
    pub covers: Vec<u8>,
    /// ITM-030 (Q-2609): the further parts an item worn here brings, in order.
    pub companions: Vec<SlotCompanion>,
    pub shown: bool,
    pub armour_sound: Option<ArmourSound>,
}

/// One `companions` entry of a costume slot (ITM-030, ITM-090; Q-2609): the part slot it dresses with the part of
/// the item at the worn item's base + `offset`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotCompanion {
    pub part_slot: String,
    pub offset: u32,
}

#[derive(Debug)]
pub struct EquipmentSlots(BTreeMap<u8, EquipmentSlot>);

impl EquipmentSlots {
    /// Reads the `equipment_slots` table (ITM-030); without one, the two hands of ITM-102.
    pub fn from_table(table: Option<&Table>) -> Self {
        let Some(table) = table else {
            return Self(
                [
                    (DEFAULT_RIGHT_HAND, "right_hand", SlotRole::RightHand),
                    (DEFAULT_LEFT_HAND, "left_hand", SlotRole::LeftHand),
                ]
                .into_iter()
                .map(|(id, key, role)| {
                    (
                        id,
                        EquipmentSlot {
                            id,
                            key: key.to_owned(),
                            label: None,
                            role,
                            part_slot: None,
                            covers: Vec::new(),
                            companions: Vec::new(),
                            shown: true,
                            armour_sound: None,
                        },
                    )
                })
                .collect(),
            );
        };
        let rows = table.rows().filter_map(|row| {
            let cs_formats::table::KeyRef::U32(id) = row.key() else {
                return None;
            };
            let id = u8::try_from(id).ok()?;
            let Value::Str(key) = row.get("key")? else {
                return None;
            };
            let role = match row.get("role") {
                Some(Value::Enum {
                    name: "right_hand", ..
                }) => SlotRole::RightHand,
                Some(Value::Enum {
                    name: "left_hand", ..
                }) => SlotRole::LeftHand,
                Some(Value::Enum { name: "body", .. }) => SlotRole::Body,
                Some(Value::Enum { name: "back", .. }) => SlotRole::Back,
                Some(Value::Enum { name: "costume", .. }) => SlotRole::Costume,
                _ => SlotRole::Other,
            };
            let armour_sound = match row.get("armour_sound") {
                Some(Value::Enum { name: "upper", .. }) => Some(ArmourSound::Upper),
                Some(Value::Enum { name: "lower", .. }) => Some(ArmourSound::Lower),
                _ => None,
            };
            let label = match row.get("label") {
                Some(Value::Text(text)) => Some(text.to_owned()),
                _ => None,
            };
            let part_slot = match row.get("part_slot") {
                Some(Value::Str(name)) => Some(name.to_owned()),
                _ => None,
            };
            let covers = match row.get("covers") {
                Some(Value::List(slots)) => slots
                    .into_iter()
                    .filter_map(|slot| match slot {
                        Value::UInt(slot) => u8::try_from(slot).ok(),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            let companions = row
                .get("companions")
                .map(|value| {
                    cs_profile::engine::items::slot_companions(&value)
                        .into_iter()
                        .map(|(part_slot, offset)| SlotCompanion {
                            part_slot: part_slot.to_owned(),
                            offset,
                        })
                        .collect()
                })
                .unwrap_or_default();
            let shown = row.get("shown") == Some(Value::Bool(true));
            Some((
                id,
                EquipmentSlot {
                    id,
                    key: key.to_owned(),
                    label,
                    role,
                    part_slot,
                    covers,
                    companions,
                    shown,
                    armour_sound,
                },
            ))
        });
        Self(rows.collect())
    }

    pub fn get(&self, id: u8) -> Option<&EquipmentSlot> {
        self.0.get(&id)
    }

    pub fn by_key(&self, key: &str) -> Option<&EquipmentSlot> {
        self.0.values().find(|slot| slot.key == key)
    }

    /// Iterates in slot number order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &EquipmentSlot> {
        self.0.values()
    }

    /// Whether `slot` is or covers the left hand (ITM-081, Q-1878): its role is `left_hand`, or its `covers` holds a
    /// slot whose role is. An item worn there uses its `effect_plug_left` when that is not null.
    pub fn holds_left_hand(&self, slot: &EquipmentSlot) -> bool {
        slot.role == SlotRole::LeftHand
            || slot.covers.iter().any(|covered| {
                self.get(*covered)
                    .is_some_and(|covered| covered.role == SlotRole::LeftHand)
            })
    }
}

#[cfg(test)]
mod tests;
