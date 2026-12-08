use std::collections::BTreeMap;

use cs_profile::items::condition::{Context, Value};
use cs_script::Value as RuleValue;
use cs_storage::{Character, InventorySlot, ItemInstance, ItemPlace};
use cs_world::items::{ItemValue, ItemView};

use crate::zone::rules::Rules;

use super::InventoryProfile;

pub(crate) fn wire_place(place: ItemPlace) -> cs_proto::Pos {
    cs_proto::Pos {
        area: place.area,
        index: place.index,
    }
}

pub(crate) fn wire_item(item: &ItemInstance) -> cs_proto::ItemInst {
    cs_proto::ItemInst {
        serial: item.serial,
        item: item.item,
        count: item.count,
        durability: item.durability,
        state: item.state,
        expires: item.expires,
        props: item
            .props
            .iter()
            .map(|prop| cs_proto::ItemProp {
                id: prop.id,
                value: prop.value,
            })
            .collect(),
    }
}

impl InventoryProfile {
    pub(crate) fn equipment(&self, inventory: &[InventorySlot]) -> BTreeMap<String, RuleValue> {
        inventory
            .iter()
            .filter_map(|slot| {
                let key = self.equipment_slot(slot, false)?.key.clone();
                Some((
                    key,
                    self.item_view(self.catalog.resolve(slot.item.item)?, &slot.item),
                ))
            })
            .collect()
    }

    pub(crate) fn equipment_visible(&self, inventory: &[InventorySlot]) -> Vec<cs_proto::EquipmentEntry> {
        self.equipment_entries(inventory, true)
    }

    pub(crate) fn equipment_entries(
        &self,
        inventory: &[InventorySlot],
        shown_only: bool,
    ) -> Vec<cs_proto::EquipmentEntry> {
        inventory
            .iter()
            .filter_map(|slot| {
                let equipment_slot = self.equipment_slot(slot, shown_only)?;
                Some(cs_proto::EquipmentEntry {
                    slot: equipment_slot.id,
                    item: slot.item.item,
                })
            })
            .collect()
    }

    pub(crate) fn shown_wear(&self, inventory: &[InventorySlot]) -> Option<Vec<cs_proto::WearEntry>> {
        if self.durability_look_bands.is_empty() {
            return None;
        }
        let wear: Vec<_> = inventory
            .iter()
            .filter_map(|slot| {
                let equipment_slot = self.equipment_slot(slot, true)?;
                let max = super::column(self.catalog.resolve(slot.item.item)?, "durability_max");
                let percent = durability_percent(slot.item.durability, max);
                (percent < 100).then_some(cs_proto::WearEntry {
                    slot: equipment_slot.id,
                    percent,
                })
            })
            .collect();
        (!wear.is_empty()).then_some(wear)
    }

    fn equipment_slot(&self, slot: &InventorySlot, shown: bool) -> Option<&cs_world::items::EquipmentSlot> {
        if slot.place.area != self.worn() {
            return None;
        }
        self.catalog
            .slots()
            .get(u8::try_from(slot.place.index).ok()?)
            .filter(|slot| !shown || slot.shown)
    }

    pub(crate) fn instance_view(&self, item: &ItemInstance) -> RuleValue {
        let exact = |value: u64| {
            if value <= cs_script::MAX_SAFE_INTEGER as u64 {
                RuleValue::Int(value as i64)
            } else {
                RuleValue::Str(value.to_string())
            }
        };
        RuleValue::View(cs_script::View::new([
            ("serial", exact(item.serial)),
            ("item", RuleValue::Int(item.item.into())),
            ("count", RuleValue::Int(item.count.into())),
            ("durability", RuleValue::Int(item.durability.into())),
            ("state", RuleValue::Int(item.state.into())),
            ("expiry", item.expires.map_or(RuleValue::Nil, exact)),
            ("props", self.rule_props(item)),
        ]))
    }

    fn rule_props(&self, item: &ItemInstance) -> RuleValue {
        RuleValue::map(item.props.iter().map(|prop| {
            let key = self
                .props
                .get(&prop.id)
                .cloned()
                .unwrap_or_else(|| prop.id.to_string());
            (key, RuleValue::Int(prop.value.into()))
        }))
    }

    pub(crate) fn item_view(&self, view: ItemView<'_>, item: &ItemInstance) -> RuleValue {
        let mut fields: BTreeMap<_, _> = view
            .columns()
            .filter_map(|(key, value)| Some((key.to_owned(), rule_value(condition_value(value)?))))
            .collect();
        fields.insert("id".into(), RuleValue::Int(view.id().into()));
        fields.insert("base".into(), RuleValue::Int(view.base().into()));
        fields.insert(
            "variant".into(),
            view.variant()
                .map_or(RuleValue::Nil, |number| RuleValue::Int(number.into())),
        );
        fields.insert("count".into(), RuleValue::Int(item.count.into()));
        fields.insert("durability".into(), RuleValue::Int(item.durability.into()));
        fields.insert("state".into(), RuleValue::Int(item.state.into()));
        fields.insert("props".into(), self.rule_props(item));
        if let Some(flags) = self.states.get(&item.state) {
            let combined = match view.get("flags") {
                Some(ItemValue::Flags(base)) => base
                    .names()
                    .map(str::to_owned)
                    .chain(flags.iter().cloned())
                    .collect(),
                _ => flags.clone(),
            };
            fields.insert("flags".into(), RuleValue::Flags(combined));
        } else if let Some(ItemValue::Flags(flags)) = view.get("flags") {
            fields.insert(
                "flags".into(),
                RuleValue::Flags(flags.names().map(str::to_owned).collect()),
            );
        }
        RuleValue::View(cs_script::View::new(fields))
    }
}

fn rule_value(value: Value<'_>) -> RuleValue {
    match value {
        Value::Null => RuleValue::Nil,
        Value::Bool(value) => RuleValue::Bool(value),
        Value::Int(value) => {
            i64::try_from(value).map_or_else(|_| RuleValue::Str(value.to_string()), RuleValue::Int)
        }
        Value::Float(value) => RuleValue::Real(value),
        Value::Name(value) => RuleValue::Str(value.to_owned()),
        Value::List(values) => RuleValue::List(values.into_iter().map(rule_value).collect()),
    }
}

fn condition_value(value: ItemValue<'_>) -> Option<Value<'_>> {
    Some(match value {
        ItemValue::Null => Value::Null,
        ItemValue::Bool(value) => Value::Bool(value),
        ItemValue::Int(value) => Value::Int(value.into()),
        ItemValue::UInt(value) => Value::Int(value.into()),
        ItemValue::F32(value) => Value::Float(value.into()),
        ItemValue::F64(value) => Value::Float(value),
        ItemValue::Str(value)
        | ItemValue::Asset(value)
        | ItemValue::Text(value)
        | ItemValue::Enum { name: value, .. } => Value::Name(value),
        ItemValue::Flags(value) => Value::List(value.names().map(Value::Name).collect()),
        ItemValue::List(values) => Value::List(
            values
                .into_iter()
                .map(Value::from_column)
                .collect::<Option<_>>()?,
        ),
    })
}

pub(crate) struct ItemPlayer<'a> {
    pub(crate) character: &'a Character,
    pub(crate) rule_view: RuleValue,
    pub(crate) rules: Option<&'a Rules>,
    pub(crate) familiar: Option<&'a dyn FamiliarItem>,
}

impl ItemPlayer<'_> {
    pub(crate) fn has_summoned_familiar(&self) -> bool {
        self.familiar.is_some_and(FamiliarItem::summoned)
    }
}

pub(crate) trait FamiliarItem: Sync {
    fn value(&self, item: &ItemInstance, key: &str) -> Option<Value<'_>>;
    fn has_contents(&self, item: &ItemInstance) -> bool;
    fn summoned(&self) -> bool;
}

pub(crate) fn check_familiar(
    familiar: Option<&dyn FamiliarItem>,
    item: &ItemInstance,
) -> Result<(), cs_proto::ItemDetail> {
    if familiar.is_some_and(|familiar| familiar.has_contents(item)) {
        return Err(cs_proto::ItemDetail {
            text: "familiars.not_empty".to_owned(),
            args: Vec::new(),
        });
    }
    Ok(())
}

pub(super) struct InstanceView<'a> {
    profile: &'a InventoryProfile,
    view: ItemView<'a>,
    item: &'a ItemInstance,
    player: &'a ItemPlayer<'a>,
    checks: Option<RuleValue>,
    familiar: Option<&'a dyn FamiliarItem>,
}

impl<'a> InstanceView<'a> {
    pub(super) fn new(
        profile: &'a InventoryProfile,
        view: ItemView<'a>,
        item: &'a ItemInstance,
        player: &'a ItemPlayer<'a>,
    ) -> Self {
        Self {
            profile,
            view,
            item,
            player,
            checks: None,
            familiar: player.familiar,
        }
    }

    pub(super) fn load_checks(&mut self) {
        let Some(rules) = self.player.rules else { return };
        self.checks = match rules.call_registered(
            "item_check_values",
            &[
                self.player.rule_view.clone(),
                self.profile.item_view(self.view, self.item),
            ],
        ) {
            Ok(values) => values,
            Err(error) => {
                tracing::warn!(%error, "inventory item checks failed");
                None
            }
        };
    }
}

impl Context for InstanceView<'_> {
    fn value(&self, field: &str) -> Option<Value<'_>> {
        let number = |value| Some(Value::Int(value));
        match field {
            "number" => number(self.item.item.into()),
            "base" => number(self.view.base().into()),
            "variant" => {
                let divisor = self.profile.catalog.profile().variant_divisor();
                number(self.item.item.checked_rem(divisor).unwrap_or(0).into())
            }
            "count" => number(self.item.count.into()),
            "durability" => number(self.item.durability.into()),
            "state" => number(self.item.state.into()),
            _ if let Some(key) = field.strip_prefix("prop.") => Some(
                self.item
                    .props
                    .iter()
                    .find(|prop| self.profile.props.get(&prop.id).is_some_and(|name| name == key))
                    .map_or(Value::Null, |prop| Value::Int(prop.value.into())),
            ),
            _ if let Some(key) = field.strip_prefix("check.") => Some(
                self.checks
                    .as_ref()
                    .and_then(|checks| checks.field(key))
                    .and_then(|value| value.as_real())
                    .map_or(Value::Null, Value::Float),
            ),
            _ if let Some(key) = field.strip_prefix("familiar.") => self.familiar?.value(self.item, key),
            _ if let Some(key) = field.strip_prefix("player.") => {
                if key == "nation" {
                    return number(self.player.character.nation.into());
                }
                let view = &self.player.rule_view;
                let value = if let Some(mark) = key.strip_prefix("mark.") {
                    if let Some(RuleValue::Bool(value)) = view.field(mark) {
                        return Some(Value::Bool(value));
                    }
                    return Some(Value::Bool(false));
                } else {
                    let field = if key == "rank" { "rank_mark" } else { key };
                    view.field(field).or_else(|| view.field("stats")?.field(key))
                }
                .unwrap_or(RuleValue::Nil);
                match value {
                    RuleValue::Int(value) => number(value.into()),
                    RuleValue::Real(value) => Some(Value::Float(value)),
                    RuleValue::Bool(value) => Some(Value::Bool(value)),
                    RuleValue::Nil => Some(Value::Null),
                    _ => None,
                }
            }
            "flags" => {
                let mut flags: Vec<_> = self
                    .profile
                    .states
                    .get(&self.item.state)
                    .into_iter()
                    .flatten()
                    .map(String::as_str)
                    .map(Value::Name)
                    .collect();
                if let Some(ItemValue::Flags(base)) = self.view.get(field) {
                    flags.extend(base.names().map(Value::Name));
                }
                Some(Value::List(flags))
            }
            _ => self.view.get(field).and_then(condition_value),
        }
    }

    fn has(&self, field: &str, flag: &str) -> bool {
        if field == "flags" {
            return self.profile.has_flag(self.item, flag);
        }
        matches!(self.value(field), Some(Value::List(flags)) if flags.contains(&Value::Name(flag)))
    }
}

pub(crate) fn durability_percent(durability: u32, max: u32) -> u8 {
    (u64::from(durability.min(max)) * 100)
        .checked_div(u64::from(max))
        .unwrap_or(100) as u8
}
