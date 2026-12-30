//! The shared item rules the client runs for its local checks, with the server's inputs:
//! - ISV-140's `item_check_values(character, item)`: the `check.<key>` fields of item conditions (ISV-081), such
//!   as MAP-406's equip refusal rows and the party and clan duty values, as the server's `load_checks` reads them. An
//!   unscripted, disabled or failing rule leaves every `check.*` null, as the rule's default empty map does.
//! - ITM-040's `can_equip(character, item, slot)` (Q-1580): IWN-012's `requirement_failed`, with the candidate
//!   equipment as the server's `check_equipment` passes it. An unscripted, disabled or failing rule leaves the
//!   built-in default checks to the caller, as the server falls back to its default rule.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, atomic::AtomicBool},
};

use cs_formats::table::Value as Column;
use cs_script::{ScriptHost, Value, View};
use cs_world::{
    entities::{Entity, SocialTag},
    items::{ItemValue, ItemView},
};

use super::core::Data;
use crate::{
    session::messages::{EntityId, ItemInst, state_bits as state},
    skills::window::rules::item_field,
};

const RULE: &str = "item_check_values";
const CAN_EQUIP: &str = "can_equip";

/// The character fields the rule view needs that the item player does not hold for other uses.
#[derive(Debug, Default)]
pub(crate) struct CheckInputs {
    pub host: Option<Arc<Mutex<ScriptHost>>>,
    pub own: EntityId,
    pub state: u32,
    pub hp_max: u32,
    pub mp: u32,
    pub mp_max: u32,
    pub zone: u16,
    pub social: Option<SocialTag>,
    /// The own entity's name: the view's `name`, nil while empty.
    pub name: String,
    /// Whether a shared price rule call has already been refused and logged at warning level.
    pub(super) prices_warned: AtomicBool,
}

impl CheckInputs {
    /// Takes the own entity's name, state bits and clan and rank marks (party and clan duty).
    pub(crate) fn observe_own(&mut self, own: Option<&Entity>) {
        self.own = own.map_or(0, |own| own.id);
        self.state = own.map_or(0, |own| own.state);
        self.social = own.and_then(|own| own.social.clone());
        match own {
            Some(own) => self.name.clone_from(&own.name),
            None => self.name.clear(),
        }
    }
}

impl Data<'_> {
    /// The rule's values for one item, or `None` when the profile does not script it or it fails.
    pub(crate) fn item_check_values(&self, inst: &ItemInst) -> Option<Value> {
        let view = self.item(inst.item)?;
        self.call_shared(RULE, || [self.check_character(None), self.check_item(view, inst)])
    }

    /// The scripted `can_equip` verdict for `inst` worn at `slot` of the candidate worn places, or `None` when the
    /// profile does not script the rule or it fails. As on the server, anything but `true` refuses.
    pub(crate) fn scripted_can_equip<'a>(
        &self,
        worn: impl Iterator<Item = (u16, &'a ItemInst)>,
        slot: u16,
        inst: &ItemInst,
    ) -> Option<bool> {
        let view = self.item(inst.item)?;
        let output = self.call_shared(CAN_EQUIP, || {
            [
                self.check_character(Some(self.check_equipment(worn))),
                self.check_item(view, inst),
                Value::Int(slot.into()),
            ]
        })?;
        Some(output == Value::Bool(true))
    }

    fn call_shared<const N: usize>(&self, rule: &str, inputs: impl FnOnce() -> [Value; N]) -> Option<Value> {
        let host = self.player.checks.host.as_ref()?;
        let scripted = host
            .lock()
            .is_ok_and(|host| host.is_scripted(rule) && !host.is_disabled(rule));
        if !scripted {
            return None;
        }
        let inputs = inputs();
        host.lock()
            .ok()?
            .call(rule, &inputs)
            .map_err(|error| tracing::warn!(%error, rule, "client item rule failed"))
            .ok()
    }

    fn table_key(&self, table: &str, id: u16) -> Option<&str> {
        let table = crate::front::roles::held_table(self.tables, self.profile, table)?;
        match table.get(u32::from(id))?.get("key")? {
            Column::Str(key) => Some(key),
            _ => None,
        }
    }

    /// The server's `equipment`: slot key → item view of each worn item, for the worn places given.
    pub(super) fn check_equipment<'a>(&self, worn: impl Iterator<Item = (u16, &'a ItemInst)>) -> Value {
        Value::map(worn.filter_map(|(slot, worn)| {
            let key = self.table_key("equipment_slots", slot)?;
            Some((key, self.check_item(self.item(worn.item)?, worn)))
        }))
    }

    /// The character as a rule view (WLD-110): the client's own values, stats and base stats by key, and the
    /// equipment when the caller has one.
    pub(super) fn check_character(&self, equipment: Option<Value>) -> Value {
        let player = self.player;
        let inputs = &player.checks;
        let bits = inputs.state;
        let stats: BTreeMap<String, Value> = player
            .stats
            .iter()
            .filter_map(|(&id, &value)| {
                Some((self.table_key("stats", id)?.to_owned(), Value::Int(value.into())))
            })
            .collect();
        // The server's `base_stats`: the stored stat values by key, with both point pools present.
        let mut base = stats.clone();
        for pool in ["free_stat_points", "free_skill_points"] {
            base.entry(pool.to_owned()).or_insert(Value::Int(0));
        }
        let states: Vec<String> = [
            (state::STUNNED, "stunned"),
            (state::ROOTED, "rooted"),
            (state::SILENCED, "silenced"),
        ]
        .into_iter()
        .filter(|(bit, _)| bits & bit != 0)
        .map(|(_, name)| name)
        .chain(player.disarmed.then_some("disarmed"))
        .map(str::to_owned)
        .collect();
        let social = inputs.social.as_ref();
        let clan = social
            .and_then(|tag| tag.clan.as_ref())
            .map_or(Value::Nil, |clan| {
                Value::record([
                    ("id", Value::Int(clan.id.into())),
                    ("duty", Value::Int(clan.duty.into())),
                    ("tier", Value::Int(clan.tier.into())),
                    ("grade", Value::Int(clan.grade.into())),
                    ("alliance", Value::Int(clan.alliance.into())),
                ])
            });
        Value::View(View::new([
            ("id", Value::Int(inputs.own.into())),
            (
                "name",
                if inputs.name.is_empty() {
                    Value::Nil
                } else {
                    Value::str(&inputs.name)
                },
            ),
            ("kind", Value::enum_name("player")),
            ("level", Value::Int(player.level.into())),
            ("nation", Value::Int(player.nation.into())),
            ("race", Value::Int(player.race.into())),
            ("class", Value::Int(player.class.into())),
            ("hp", Value::Int(player.hp.into())),
            ("hp_max", Value::Int(inputs.hp_max.max(player.hp).max(1).into())),
            ("mp", Value::Int(inputs.mp.into())),
            ("mp_max", Value::Int(inputs.mp_max.max(inputs.mp).into())),
            ("zone", Value::Int(inputs.zone.max(1).into())),
            ("gm", Value::Int(i64::from(bits & state::GM != 0))),
            ("protected", Value::Bool(bits & state::PROTECTED != 0)),
            (
                "posture",
                Value::enum_name(if bits & state::SITTING != 0 {
                    "sitting"
                } else {
                    "standing"
                }),
            ),
            ("stats", Value::Map(stats)),
            ("base_stats", Value::View(View::new(base))),
            ("equipment", equipment.unwrap_or(Value::Nil)),
            ("base_values", Value::map(Vec::<(String, Value)>::new())),
            (
                "form",
                if player.form == 0 {
                    Value::Nil
                } else {
                    Value::Int(player.form.into())
                },
            ),
            ("states", Value::Flags(states.into_iter().collect())),
            ("in_party", Value::Bool(bits & state::IN_PARTY != 0)),
            ("party_leader", Value::Bool(bits & state::PARTY_LEADER != 0)),
            (
                "title",
                player.title.map_or(Value::Nil, |title| Value::Int(title.into())),
            ),
            ("rank_mark", Value::Int(social.map_or(0, |tag| tag.mark).into())),
            ("clan", clan),
        ]))
    }

    /// The instance's props by `item_props` key, or by the decimal prop ID without a row, as the server keys them.
    pub(super) fn check_props(&self, inst: &ItemInst) -> Value {
        Value::map(inst.props.iter().map(|prop| {
            let key = self
                .table_key("item_props", prop.id)
                .map_or_else(|| prop.id.to_string(), str::to_owned);
            (key, Value::Int(prop.value.into()))
        }))
    }

    /// The item as the server's `item_view`: its columns, numbers, instance values, props by key and the
    /// item and state flags.
    pub(super) fn check_item(&self, view: ItemView<'_>, inst: &ItemInst) -> Value {
        let mut fields: BTreeMap<String, Value> = view
            .columns()
            .filter_map(|(key, value)| Some((key.to_owned(), item_field(value)?)))
            .collect();
        let mut flags: Vec<String> = match view.get("flags") {
            Some(ItemValue::Flags(flags)) => flags.names().map(str::to_owned).collect(),
            _ => Vec::new(),
        };
        if let Some(Column::Flags(state)) = self.state(inst).and_then(|row| row.get("flags")) {
            flags.extend(state.names().map(str::to_owned));
        }
        fields.extend([
            ("id".to_owned(), Value::Int(view.id().into())),
            ("base".to_owned(), Value::Int(view.base().into())),
            (
                "variant".to_owned(),
                view.variant()
                    .map_or(Value::Nil, |number| Value::Int(number.into())),
            ),
            ("count".to_owned(), Value::Int(inst.count.into())),
            ("durability".to_owned(), Value::Int(inst.durability.into())),
            ("state".to_owned(), Value::Int(inst.state.into())),
            ("props".to_owned(), self.check_props(inst)),
            ("flags".to_owned(), Value::Flags(flags.into_iter().collect())),
        ]);
        Value::View(View::new(fields))
    }
}
