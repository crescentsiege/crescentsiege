//! WLD-110 value mapping and the host boundary for WLD-111.
//! Zone actors and session stat derivation use the engine registry’s view types.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use cs_formats::table::{RowRef, Value as Cell};
use cs_proto::{
    EntityId, ItemCode,
    entity_state_bits::{IN_PARTY, PARTY_LEADER, PROTECTED, SITTING},
};
use cs_script::{
    CallError, DefaultRule, LoadError, MAX_SAFE_INTEGER, Rng, RuleSignature, ScriptHost, Value, View,
};
use cs_storage::{CharId, ZoneId};

use crate::content::RuleSource;
use crate::data::{NpcDefinition, NpcKind};
use crate::inventory::InventoryProfile;

use super::entity::{EntityRef, Vitals};
use super::npc::State;
use super::{Zone, npc::Npc};

/// Values that the wire SelfStats view may round, filter or omit.
#[derive(Clone, Debug)]
pub(crate) struct PlayerRuleStats {
    // Rule views can outlive stat derivation. Use the current inventory when building them.
    pub(crate) inventory_profile: Option<Arc<InventoryProfile>>,
    pub(crate) hp_max: u32,
    pub(crate) mp_max: u32,
    pub(crate) attack_interval: f64,
    pub(crate) attack_reach: f64,
    pub(crate) attack_centre_limit: f64,
    pub(crate) base: BTreeMap<String, Value>,
    pub(crate) derived: BTreeMap<String, Value>,
    pub(crate) equipment: BTreeMap<String, Value>,
    pub(crate) base_values: BTreeMap<String, Value>,
    pub(crate) statuses: Vec<Value>,
    pub(crate) states: Value,
}

#[derive(Debug)]
pub(crate) struct Rules {
    // Zone rules are synchronous and bounded. A cross-zone respawn may call the
    // destination host while its actor continues to run.
    host: Mutex<ScriptHost>,
    #[cfg(feature = "test-hooks")]
    test_inputs: Mutex<Option<RecordedRuleInputs>>,
}

#[cfg(feature = "test-hooks")]
type RecordedRuleInputs = BTreeMap<String, Vec<Vec<Value>>>;

impl Rules {
    pub(crate) fn new(source: &RuleSource) -> Result<Self, LoadError> {
        Ok(Self::from_host(source.load()?))
    }

    pub(crate) fn with_clans(
        source: &RuleSource,
        clans: Option<crate::clans::api::ClanService>,
    ) -> Result<Self, LoadError> {
        Ok(Self::from_host(source.load_with_clans(clans)?))
    }

    fn from_host(host: ScriptHost) -> Self {
        Self {
            host: Mutex::new(host),
            #[cfg(feature = "test-hooks")]
            test_inputs: Mutex::new(None),
        }
    }

    /// ScriptHost validates registered arguments and applies the profile fallback.
    pub(super) fn call(&self, call: M6Call<'_>, rng: &Rng) -> Result<Option<Value>, RuleError> {
        let (name, args) = call.arguments(rng);
        self.call_registered(name, &args)
    }

    pub(crate) fn level_rewards(
        &self,
        character: &CharacterRuleView,
        new_level: u16,
        rng: &Rng,
    ) -> Result<Option<Value>, RuleError> {
        self.call(M6Call::LevelRewards { character, new_level }, rng)
    }

    pub(crate) fn is_scripted(&self, name: &str) -> bool {
        self.host.lock().is_ok_and(|host| host.is_scripted(name))
    }

    pub(crate) fn call_override(&self, name: &str, args: &[Value]) -> Option<Value> {
        let mut host = self.host.lock().ok()?;
        if !host.is_scripted(name) {
            return None;
        }
        #[cfg(feature = "test-hooks")]
        if name != "seal_code_check" {
            self.record_test_inputs(name, args);
        }
        match host.call(name, args) {
            Ok(result) if host.consecutive_failures(name) == 0 && !host.is_disabled(name) => Some(result),
            Ok(_) => None,
            Err(error) => {
                if name == "seal_code_check" {
                    tracing::warn!(rule = name, "rule call failed");
                } else {
                    tracing::warn!(rule = name, %error, "rule call failed");
                }
                None
            }
        }
    }

    pub(super) fn experience_gain(&self, amount: u64, character: impl FnOnce() -> CharacterRuleView) -> u64 {
        // ARCH-055, WLD-111: the rule sees every award up to 2^53 - 1 inclusive (`MAX_SAFE_INTEGER` is the
        // exclusive bound 2^53); larger ones pass through.
        if amount == 0 || amount >= MAX_SAFE_INTEGER as u64 || !self.is_scripted("experience_gain") {
            return amount;
        }
        match self.call_override("experience_gain", &[character().0, Value::Int(amount as i64)]) {
            Some(Value::Int(result)) => result as u64,
            _ => amount,
        }
    }

    pub(crate) fn call_registered(&self, name: &str, args: &[Value]) -> Result<Option<Value>, RuleError> {
        let mut host = self.host.lock().map_err(|_| RuleError::Unavailable)?;
        if !host.signatures().any(|signature| signature.name == name) {
            return Ok(None);
        }
        #[cfg(feature = "test-hooks")]
        self.record_test_inputs(name, args);
        Ok(Some(host.call(name, args)?))
    }

    #[cfg(feature = "test-hooks")]
    pub(in crate::zone) fn watch_test_inputs(&self, names: Vec<String>) {
        if let Ok(mut watched) = self.test_inputs.lock() {
            *watched = Some(names.into_iter().map(|name| (name, Vec::new())).collect());
        }
    }

    #[cfg(feature = "test-hooks")]
    pub(in crate::zone) fn take_test_inputs(&self) -> RecordedRuleInputs {
        self.test_inputs
            .lock()
            .ok()
            .and_then(|mut watched| {
                Some(
                    watched
                        .as_mut()?
                        .iter_mut()
                        .filter(|(_, calls)| !calls.is_empty())
                        .map(|(name, calls)| (name.clone(), std::mem::take(calls)))
                        .collect(),
                )
            })
            .unwrap_or_default()
    }

    #[cfg(feature = "test-hooks")]
    fn record_test_inputs(&self, name: &str, args: &[Value]) {
        if let Ok(mut watched) = self.test_inputs.lock()
            && let Some(calls) = watched.as_mut().and_then(|rules| rules.get_mut(name))
        {
            // A test supplies its own RNG at call time. No live RNG or rule result leaves the host.
            calls.push(
                args.iter()
                    .map(|arg| match arg {
                        Value::Rng(_) => Value::Nil,
                        arg => arg.clone(),
                    })
                    .collect(),
            );
        }
    }
}

pub(crate) fn item_rule(rules: Option<&Rules>, name: &str, args: &[Value]) -> Option<Value> {
    rules?
        .call_registered(name, args)
        .inspect_err(|error| {
            tracing::warn!(%error, rule = name, "item rule failed");
        })
        .ok()
        .flatten()
}

pub(crate) fn item_rule_code(output: Option<&Value>) -> ItemCode {
    match output.and_then(Value::as_str) {
        None | Some("ok") => ItemCode::Ok,
        Some("stale") => ItemCode::Stale,
        Some("busy") => ItemCode::Busy,
        Some("not_allowed") => ItemCode::NotAllowed,
        Some("requirements") => ItemCode::Requirements,
        Some("too_heavy") => ItemCode::TooHeavy,
        Some("no_space") => ItemCode::NoSpace,
        Some("stack_limit") => ItemCode::StackLimit,
        Some("not_enough_money") => ItemCode::NotEnoughMoney,
        Some("money_limit") => ItemCode::MoneyLimit,
        Some("too_far") => ItemCode::TooFar,
        Some("dead") => ItemCode::Dead,
        Some("trading") => ItemCode::Trading,
        Some("cooldown") => ItemCode::Cooldown,
        Some("wrong_state") => ItemCode::WrongState,
        Some("no_target") => ItemCode::NoTarget,
        Some("price_changed") => ItemCode::PriceChanged,
        Some("declined") => ItemCode::Declined,
        Some("failed") => ItemCode::Failed,
        Some("unavailable") => ItemCode::Unavailable,
        Some(_) => ItemCode::Other,
    }
}

fn includes(value: &Value, key: &str, number: i64, empty_matches: bool) -> bool {
    matches!(value.field(key), Some(Value::List(list))
        if (empty_matches && list.is_empty()) || list.contains(&Value::Int(number)))
}

fn item_character_requirements(character: &Value, item: &Value) -> bool {
    let number = |value: &Value, key| value.field(key).and_then(|n| n.as_int()).unwrap_or_default();
    let level = number(character, "level");
    let max = number(item, "level_max");
    includes(item, "races", number(character, "race"), true)
        && includes(item, "classes", number(character, "class"), true)
        && level >= number(item, "level_min")
        && (max == 0 || level <= max)
}

pub(crate) fn install_transfer_defaults(
    signatures: &mut [RuleSignature],
    tables: &dyn cs_script::TableSource,
    storage_fee: i64,
    cross_nation: bool,
) {
    let zones = tables.table(cs_profile::engine::zone::ZONES);
    for signature in signatures {
        match signature.name.as_str() {
            "storage_open" => {
                use cs_script::ValueType as T;
                signature.outputs.push((
                    "detail".into(),
                    T::optional(T::record(&[
                        ("text", T::StringId),
                        ("args", T::list_max(T::string_max(64), 8)),
                    ])),
                ));
                signature.default = DefaultRule::constant(Value::record([
                    ("code", Value::enum_name("ok")),
                    ("fee", Value::Int(storage_fee)),
                ]));
            }
            "trade_allowed" => {
                let zones = zones.clone();
                signature.default = DefaultRule::new(move |args| {
                    let [a, b] = args else { return Value::Bool(false) };
                    Value::Bool(
                        cross_nation
                            || a.field("nation") == b.field("nation")
                            || [a, b].into_iter().any(|player| {
                                let Some((zones, zone)) = zones.as_ref().zip(player.field("zone")) else {
                                    return false;
                                };
                                zones.get(&[zone]).is_some_and(|row| {
                                    matches!(
                                        zones.cell(row, "trade_other_nations"),
                                        Ok(Some(Value::Bool(true)))
                                    )
                                })
                            }),
                    )
                });
            }
            _ => {}
        }
    }
}

pub(crate) fn default_can_equip(args: &[Value], requirements: &BTreeMap<String, String>) -> Value {
    let [character, item, Value::Int(slot)] = args else {
        return Value::Bool(false);
    };
    let base = character.field("base_stats");
    Value::Bool(
        includes(item, "slots", *slot, false)
            && item_character_requirements(character, item)
            && requirements.iter().all(|(stat, column)| {
                let needed = item.field(column).and_then(|n| n.as_real()).unwrap_or_default();
                let actual = base
                    .as_ref()
                    .and_then(|base| base.field(stat))
                    .and_then(|n| n.as_real())
                    .unwrap_or_default();
                actual >= needed
            }),
    )
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum RuleError {
    #[error(transparent)]
    Call(#[from] CallError),
    #[error("zone rule host is unavailable")]
    Unavailable,
}

/// Read-only entity input distinct from arbitrary records passed to the generic host.
#[derive(Debug, Clone)]
pub(crate) struct EntityView(View);

impl EntityView {
    pub(super) fn from_value(value: Value) -> Option<Self> {
        if let Value::View(view) = value {
            Some(Self(view))
        } else {
            None
        }
    }

    pub(crate) fn value(&self) -> Value {
        Value::View(self.0.clone())
    }

    /// WLD-110 `areas` (Q-1604): the codes of the zone areas at the entity's horizontal position
    /// (ZON-062 on the server), at most 64.
    fn with_areas(self, codes: impl Iterator<Item = u16>) -> Self {
        let mut fields: BTreeMap<_, _> = self
            .0
            .fields()
            .map(|(name, value)| (name.to_owned(), value.clone()))
            .collect();
        fields.insert(
            "areas".into(),
            Value::List(
                codes
                    .take(super::areas::VIEW_AREAS_MAX)
                    .map(|code| Value::Int(code.into()))
                    .collect(),
            ),
        );
        Self(View::new(fields))
    }

    fn with_social(self, tag: Option<&cs_proto::SocialTag>) -> Self {
        let mut fields: BTreeMap<_, _> = self
            .0
            .fields()
            .map(|(name, value)| (name.to_owned(), value.clone()))
            .collect();
        fields.insert(
            "rank_mark".into(),
            Value::Int(i64::from(tag.map_or(0, |tag| tag.mark))),
        );
        let clan = tag.and_then(|tag| tag.clan.as_ref()).map_or(Value::Nil, |clan| {
            Value::record([
                ("id", Value::Int(i64::from(clan.id))),
                ("duty", Value::Int(i64::from(clan.duty))),
                ("tier", Value::Int(i64::from(clan.tier))),
                ("grade", Value::Int(i64::from(clan.grade))),
                ("alliance", Value::Int(i64::from(clan.alliance))),
            ])
        });
        fields.insert("clan".into(), clan);
        Self(View::new(fields))
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ViewError {
    #[error("missing NPC template {0}")]
    Template(u32),
}

impl Zone {
    pub(super) fn call_rule(&self, call: M6Call<'_>) -> Result<Option<Value>, RuleError> {
        self.rules.call(call, &self.npcs.rng)
    }

    /// Build from live residency and the resolved server data.
    pub(super) fn entity_view(&self, id: EntityId) -> Result<Option<EntityView>, ViewError> {
        self.entity_ref(id)
            .map(|source| {
                let [x, _, z] = source.position();
                let template = match source {
                    EntityRef::Npc(npc) => Some(
                        self.simulation
                            .data
                            .npc(npc.template)
                            .ok_or(ViewError::Template(npc.template))?,
                    ),
                    EntityRef::Player(_) => None,
                };
                entity_view(
                    source,
                    template,
                    self.map.server.id,
                    &self.simulation.data.skills,
                    self.hz,
                )
                .map(|view| {
                    EntityView(
                        self.simulation
                            .wars
                            .entity_view(self.world, self.map.server.id, view.0),
                    )
                    .with_areas(self.map.areas().codes([x, z]))
                })
            })
            .transpose()
    }
}

/// WLD-111 defaults whose registry entries use engine-computed placeholders.
/// Install them in the host so fallback and nested rule calls share the same behavior.
pub(crate) fn install_world_defaults(signatures: &mut [RuleSignature], share_range: f64) {
    for signature in signatures {
        signature.default = match signature.name.as_str() {
            "report_authority" => {
                DefaultRule::new(|args| Value::Bool(args.first().is_some_and(default_report_authority)))
            }
            "hit_chance" => DefaultRule::new(|args| {
                let roll = match args.get(3) {
                    Some(Value::Rng(rng)) => rng.real(),
                    _ => 1.0,
                };
                Value::enum_name(if roll < 0.1 {
                    "miss"
                } else if roll < 0.15 {
                    "critical"
                } else {
                    "normal"
                })
            }),
            "attack_result" => DefaultRule::new(|args| {
                Value::enum_name(match args.get(3).and_then(Value::as_str) {
                    Some("miss") => "miss",
                    Some("critical") => "critical",
                    _ => "hit",
                })
            }),
            "damage" => DefaultRule::new(|args| {
                let grade = args.get(2).and_then(|v| v.field("grade"));
                let stat = |entity: Option<&Value>, key| {
                    entity
                        .and_then(|e| {
                            e.field("stats")
                                .and_then(|v| v.field(key))
                                .or_else(|| e.field("template").and_then(|v| v.field(key)))
                        })
                        .and_then(|v| v.as_real())
                        .unwrap_or(0.0)
                };
                let hp = match grade.as_ref().and_then(Value::as_str) {
                    Some("miss") => 0.0,
                    grade => {
                        let base =
                            (stat(args.first(), "attack") - stat(args.get(1), "defence") / 2.0).max(1.0);
                        base * if grade == Some("critical") { 1.5 } else { 1.0 }
                    }
                };
                Value::record([
                    ("hp", Value::Int(hp.clamp(0.0, 1_000_000_000.0) as i64)),
                    ("mp", Value::Int(0)),
                    ("attacker_hp", Value::Int(0)),
                    ("attacker_mp", Value::Int(0)),
                    ("attacker_hp_loss", Value::Int(0)),
                    ("stun", Value::Real(0.0)),
                ])
            }),
            "regen" => DefaultRule::new(|args| {
                let gain = |key| {
                    let max = args
                        .first()
                        .and_then(|v| v.field(key))
                        .and_then(|v| v.as_int())
                        .unwrap_or(0);
                    Value::Int((max / 50).max(1))
                };
                Value::record([("hp", gain("hp_max")), ("mp", gain("mp_max"))])
            }),
            "experience" => DefaultRule::new(move |args| default_experience(args, share_range)),
            "npc_action" => DefaultRule::new(|args| {
                if let [npc, _, Value::Rng(rng)] = args {
                    default_npc_action(npc, rng)
                } else {
                    Value::record([("kind", Value::enum_name("strike"))])
                }
            }),
            "npc_heal" => DefaultRule::new(|args| {
                let max = args
                    .get(1)
                    .and_then(|target| target.field("hp_max"))
                    .and_then(|hp| hp.as_int())
                    .unwrap_or(0);
                Value::Int(max / 10)
            }),
            _ => continue,
        };
    }
}

pub(crate) fn default_report_authority(character: &Value) -> bool {
    character
        .field("gm")
        .and_then(|value| value.as_int())
        .is_some_and(|gm| gm >= i64::from(cs_storage::GmLevel::GameMaster.as_u8()))
        || character.field("is_ruler").and_then(|value| value.as_bool()) == Some(true)
}

pub(in crate::zone) fn default_npc_action(npc: &Value, rng: &Rng) -> Value {
    if let Some(template) = npc.field("template")
        && let Some(skill) = template.field("special_skill").and_then(|value| value.as_int())
        && let Some(chance) = template.field("special_chance").and_then(|value| value.as_int())
        && rng.int_in(1, 10_000).is_some_and(|roll| roll <= chance)
    {
        return Value::record([
            ("kind", Value::enum_name("skill")),
            ("skill", Value::Int(skill)),
            (
                "area",
                template.field("special_area").unwrap_or(Value::Bool(false)),
            ),
            (
                "extra_delay",
                template.field("special_delay").unwrap_or(Value::Real(0.0)),
            ),
        ]);
    }
    Value::record([("kind", Value::enum_name("strike"))])
}

/// ITM-041 and ISV-140 extend the registry defaults with this release's slot roles and capacity.
pub(crate) fn install_item_defaults(
    signatures: &mut [RuleSignature],
    tables: &dyn cs_script::TableSource,
    capacity: u32,
    requirements: &BTreeMap<String, String>,
) {
    use cs_profile::engine::items::{DEFAULT_LEFT_HAND, DEFAULT_RIGHT_HAND, EQUIPMENT_SLOTS};
    let hands = if let Some(slots) = tables.table(EQUIPMENT_SLOTS) {
        let find = |role| {
            (0..slots.len()).find_map(|row| {
                let value = slots.cell(row, "role").ok()??;
                if value.as_str() != Some(role) {
                    return None;
                }
                let id = slots.cell(row, "id").ok()??.as_int()?;
                let Value::Str(key) = slots.cell(row, "key").ok()?? else {
                    return None;
                };
                Some((key, id))
            })
        };
        (find("right_hand"), find("left_hand"))
    } else {
        (
            Some(("right_hand".into(), i64::from(DEFAULT_RIGHT_HAND))),
            Some(("left_hand".into(), i64::from(DEFAULT_LEFT_HAND))),
        )
    };
    for signature in signatures {
        match signature.name.as_str() {
            "can_equip" => {
                let requirements = requirements.clone();
                signature.default = DefaultRule::new(move |args| default_can_equip(args, &requirements));
            }
            "can_use" => {
                signature.default = DefaultRule::new(|args| {
                    let allowed =
                        matches!(args, [character, item, _] if item_character_requirements(character, item));
                    Value::enum_name(if allowed { "ok" } else { "requirements" })
                })
            }
            "use_item" => {
                signature.default = DefaultRule::new(|args| {
                    let item = args.get(1);
                    let skill = item
                        .and_then(|item| item.field("use_skill"))
                        .filter(|skill| skill.as_int().is_some());
                    let code = if skill.is_some() { "ok" } else { "unavailable" };
                    Value::record([
                        ("skill", skill.unwrap_or(Value::Nil)),
                        (
                            "consume",
                            item.and_then(|item| item.field("use_consume"))
                                .unwrap_or(Value::Int(0)),
                        ),
                        ("code", Value::enum_name(code)),
                    ])
                })
            }
            "carry_capacity" => signature.default = DefaultRule::constant(Value::Int(capacity.into())),
            "service_outcome" => {
                signature.default = DefaultRule::new(|args| {
                    let success = match args {
                        [_, recipe, _, _, Value::Rng(rng)] => {
                            let chance = recipe.field("chance").and_then(|v| v.as_int()).unwrap_or(0);
                            rng.int_in(1, 1_000_000).is_some_and(|roll| roll <= chance)
                        }
                        _ => false,
                    };
                    Value::record([("success", Value::Bool(success))])
                });
            }
            "derive_stats" => {
                let neutral = signature.default.clone();
                let hands = hands.clone();
                signature.default = DefaultRule::new(move |inputs| {
                    let Value::Record(mut result) = neutral.call(inputs) else {
                        return Value::Nil;
                    };
                    let Some(Value::Map(equipment)) = inputs.first().and_then(|v| v.field("equipment"))
                    else {
                        return Value::Record(result);
                    };
                    if let Some(Value::Map(values)) = result.get_mut("values") {
                        for key in ["attack", "defence"] {
                            let added: i64 = equipment
                                .values()
                                .filter_map(|item| item.field(key)?.as_int())
                                .sum();
                            if let Some(Value::Int(base)) = values.get_mut(key) {
                                *base = base.saturating_add(added);
                            }
                        }
                    }
                    let right = hands.0.as_ref().and_then(|(key, _)| equipment.get(key));
                    let left = hands.1.as_ref().and_then(|(key, _)| equipment.get(key));
                    let number = |item: Option<&Value>, key| {
                        item.and_then(|item| item.field(key)?.as_real())
                            .filter(|&n| n > 0.0)
                    };
                    if let Some(interval) = number(right, "attack_interval") {
                        result.insert("attack_interval".into(), Value::Real(interval.max(0.1)));
                    }
                    let blocking_left = hands.0.as_ref().and_then(|(_, id)| {
                        left.filter(|left| matches!(left.field("blocks"), Some(Value::List(blocks)) if blocks.contains(&Value::Int(*id))))
                    });
                    if let Some(reach) = number(right, "reach").or_else(|| number(blocking_left, "reach")) {
                        result.insert("attack_reach".into(), Value::Real(reach));
                    }
                    Value::Record(result)
                });
            }
            _ => {}
        }
    }
}

fn default_experience(args: &[Value], share_range: f64) -> Value {
    let [
        victim,
        Value::Int(total_damage),
        Value::List(entries),
        Value::List(parties),
    ] = args
    else {
        return Value::List(Vec::new());
    };
    let experience = victim
        .field("template")
        .and_then(|template| template.field("experience"))
        .and_then(|experience| experience.as_int())
        .unwrap_or_default();
    if experience <= 0 || *total_damage <= 0 {
        return Value::List(Vec::new());
    }

    // Use exact, two-stage rounding for the party share and each member's award.
    let ceil = |a: i128, b: i128, divisor: i128| (a * b + divisor - 1) / divisor;
    let share = |damage| ceil(experience.into(), damage, i128::from(*total_damage));
    let award = |id, amount: i128| {
        Value::record([
            ("player", id),
            (
                "amount",
                Value::Int(amount.min(i128::from(MAX_SAFE_INTEGER - 1)) as i64),
            ),
        ])
    };
    let mut awards = Vec::new();
    let mut party_damage = BTreeMap::<i64, i128>::new();
    for entry in entries {
        let damage = entry.field("damage").and_then(|v| v.as_int()).unwrap_or_default();
        if damage <= 0 {
            continue;
        }
        if let Some(id) = entry.field("party").and_then(|v| v.as_int()) {
            *party_damage.entry(id).or_default() += i128::from(damage);
        } else if let Some(id) = entry.field("id") {
            awards.push(award(id, share(damage.into())));
        }
    }
    for party in parties {
        let Some(damage) = party
            .field("id")
            .and_then(|v| v.as_int())
            .and_then(|id| party_damage.get(&id))
        else {
            continue;
        };
        let Some(Value::List(members)) = party.field("members") else {
            continue;
        };
        let eligible: Vec<_> = members
            .iter()
            .filter_map(|member| {
                let flag = |name| member.field(name).and_then(|v| v.as_bool()) == Some(true);
                let distance = member.field("distance")?.as_real()?;
                let level = member.field("level")?.as_int()?;
                (flag("online") && flag("alive") && flag("same_zone") && distance <= share_range && level > 0)
                    .then_some((member.field("id")?, i128::from(level)))
            })
            .collect();
        let levels: i128 = eligible.iter().map(|(_, level)| level).sum();
        let party_share = share(*damage);
        awards.extend(
            eligible
                .into_iter()
                .map(|(id, level)| award(id, ceil(party_share, level, levels))),
        );
    }
    Value::List(awards)
}

/// The player snapshot common to character records and entity views.
pub(crate) struct CharacterRuleInput<'a> {
    pub(crate) name: &'a str,
    pub(crate) money: u64,
    pub(crate) bag_free: Option<u16>,
    pub(crate) character_id: Option<CharId>,
    pub(crate) race: u16,
    pub(crate) class: u16,
    pub(crate) level: u16,
    pub(crate) zone: ZoneId,
    pub(crate) hp: Option<u32>,
    pub(crate) base_stats: &'a BTreeMap<String, Value>,
    pub(crate) skill_points: Option<&'a cs_storage::SkillPoints>,
    pub(crate) quests: Option<&'a BTreeMap<u32, cs_storage::QuestRecord>>,
    pub(crate) form: Option<u32>,
    pub(crate) state_bits: u32,
    pub(crate) equipment: BTreeMap<String, Value>,
}

#[derive(Debug)]
pub(crate) struct CharacterRuleView(Value);

impl CharacterRuleView {
    pub(crate) fn into_value(self) -> Value {
        self.0
    }
}

impl CharacterRuleInput<'_> {
    pub(crate) fn for_derivation(&self) -> CharacterRuleView {
        self.view(self.base_stats.clone())
    }

    pub(crate) fn for_status_derivation(
        &self,
        effects: &super::skills::statuses::StatusEffects,
    ) -> CharacterRuleView {
        let mut fields = self.fields(effects.base_inputs(self.base_stats));
        fields.retain(|(name, _)| !matches!(*name, "statuses" | "states"));
        fields.push(("statuses", Value::List(effects.statuses.clone())));
        fields.push(("states", effects.state_value()));
        CharacterRuleView(Value::record(fields))
    }

    pub(crate) fn for_player_rule(&self, stats: &PlayerRuleStats) -> CharacterRuleView {
        let mut fields = self.player_fields(&stats.derived);
        fields.retain(|(name, _)| !matches!(*name, "statuses" | "states"));
        fields.push(("statuses", Value::List(stats.statuses.clone())));
        fields.push(("states", stats.states.clone()));
        CharacterRuleView(Value::record(fields))
    }

    fn view(&self, stats: BTreeMap<String, Value>) -> CharacterRuleView {
        CharacterRuleView(Value::record(self.fields(stats)))
    }

    fn player_fields(&self, derived: &BTreeMap<String, Value>) -> Vec<(&'static str, Value)> {
        let mut stats = self.base_stats.clone();
        stats.extend(derived.iter().map(|(name, value)| (name.clone(), value.clone())));
        self.fields(stats)
    }

    fn fields(&self, stats: BTreeMap<String, Value>) -> Vec<(&'static str, Value)> {
        let mut fields = Vec::from(player_fields(
            Some(self.name),
            Some(self.money),
            self.character_id,
            Some(self.base_stats),
            self.skill_points,
            self.form,
            self.state_bits,
        ));
        if let Some(quests) = self.quests {
            fields.retain(|(name, _)| *name != "quest_events");
            fields.push((
                "quest_events",
                Value::map(
                    quests
                        .iter()
                        .map(|(&id, record)| (id.to_string(), Value::enum_name(record.status.name()))),
                ),
            ));
        }
        fields.extend([
            (
                "bag_free",
                self.bag_free.map_or(Value::Nil, |free| Value::Int(free.into())),
            ),
            ("race", Value::Int(self.race.into())),
            ("class", Value::Int(self.class.into())),
            ("level", Value::Int(self.level.into())),
            ("zone", Value::Int(self.zone.into())),
            ("hp", self.hp.map_or(Value::Nil, |hp| Value::Int(hp.into()))),
            ("stats", Value::Map(stats)),
            ("equipment", Value::Map(self.equipment.clone())),
            ("statuses", Value::List(Vec::new())),
        ]);
        fields
    }
}

impl<'a> CharacterRuleInput<'a> {
    pub(crate) fn live(
        character: &'a cs_storage::Character,
        base_stats: &'a BTreeMap<String, Value>,
        form: Option<u32>,
        state_bits: u32,
        equipment: BTreeMap<String, Value>,
        inventory: Option<&InventoryProfile>,
    ) -> Self {
        Self {
            name: &character.name,
            money: character.state.money,
            bag_free: inventory.map(|profile| profile.bag_free(&character.state.inventory)),
            character_id: Some(character.id),
            race: character.race,
            class: character.class,
            level: character.state.level,
            zone: character.state.zone,
            hp: Some(character.state.hp),
            base_stats,
            skill_points: Some(&character.state.skill_points),
            quests: Some(&character.state.events.quests),
            form,
            state_bits,
            equipment,
        }
    }
}

fn player_fields(
    name: Option<&str>,
    money: Option<u64>,
    character_id: Option<CharId>,
    base: Option<&BTreeMap<String, Value>>,
    skill_points: Option<&cs_storage::SkillPoints>,
    form: Option<u32>,
    state_bits: u32,
) -> [(&'static str, Value); 10] {
    // The registry maps NamedMap to an open view with these two typed pools.
    let base_stats = base.map_or(Value::Nil, |base| {
        let mut values = base.clone();
        for pool in ["free_stat_points", "free_skill_points"] {
            values.entry(pool.to_owned()).or_insert(Value::Int(0));
        }
        Value::View(View::new(values))
    });
    [
        ("name", name.map_or(Value::Nil, Value::str)),
        // ISV-022 caps the carried balance at 2^53 - 1, within the range of a rule integer; a larger one
        // is left out (ARCH-055, Q-1626).
        (
            "money",
            money
                .and_then(|money| i64::try_from(money).ok())
                .filter(|money| *money <= MAX_SAFE_INTEGER)
                .map_or(Value::Nil, Value::Int),
        ),
        (
            "character_id",
            character_id.map_or(Value::Nil, |id| Value::Str(id.to_string())),
        ),
        ("base_stats", base_stats),
        (
            "skill_pages",
            Value::map(
                skill_points
                    .into_iter()
                    .flatten()
                    .map(|(page, points)| (page.to_string(), Value::Int(i64::from(*points)))),
            ),
        ),
        ("quest_events", Value::map::<&str>([])),
        (
            "form",
            form.filter(|&form| form != 0)
                .map_or(Value::Nil, |form| Value::Int(form.into())),
        ),
        ("states", Value::flags(&[])),
        ("in_party", Value::Bool(state_bits & IN_PARTY != 0)),
        ("party_leader", Value::Bool(state_bits & PARTY_LEADER != 0)),
    ]
}

struct EntityRuleState {
    id: EntityId,
    kind: &'static str,
    nation: u8,
    gm: u8,
    protected: bool,
    posture: &'static str,
    position: [f32; 3],
    vitals: Vitals,
}

impl EntityRuleState {
    fn player(self, input: CharacterRuleInput<'_>, stats: &PlayerRuleStats) -> EntityView {
        let mut fields = input.player_fields(&stats.derived);
        fields.retain(|(name, _)| !matches!(*name, "statuses" | "states"));
        fields.extend([
            ("template", Value::Nil),
            ("state", Value::Nil),
            ("base_values", Value::Map(stats.base_values.clone())),
            ("statuses", Value::List(stats.statuses.clone())),
            ("states", stats.states.clone()),
        ]);
        self.view(fields)
    }

    fn npc(
        self,
        zone: ZoneId,
        level: u16,
        template: Value,
        state: State,
        effects: &super::skills::statuses::StatusEffects,
        companion: Option<&super::familiars::Companion>,
    ) -> EntityView {
        let name = companion.map(|companion| companion.name.as_str());
        let mut fields = Vec::from(player_fields(name, None, None, None, None, None, 0));
        fields.push(("bag_free", Value::Nil));
        fields.retain(|(name, _)| *name != "states");
        let Value::View(template) = template else {
            return self.view(fields);
        };
        let mut base_values: BTreeMap<_, _> = template
            .fields()
            .filter(|(_, value)| value.as_real().is_some())
            .map(|(key, value)| (key.to_owned(), value.clone()))
            .take(64)
            .collect();
        if let Some(companion) = companion {
            let stats = &companion.stats;
            base_values.insert("attack".into(), Value::Int(stats.attack.into()));
            base_values.insert("defence".into(), Value::Int(stats.defence.into()));
            if !stats.resists.is_empty() {
                fields.push((
                    "resists",
                    Value::List(stats.resists.iter().map(|&n| Value::Int(n.into())).collect()),
                ));
            }
        }
        let stats: BTreeMap<_, _> = base_values
            .iter()
            .map(|(key, value)| {
                let base_key = format!("base.{key}");
                let adjusted = if effects
                    .modifiers
                    .iter()
                    .any(|modifier| modifier.value == *key || modifier.value == base_key)
                {
                    let base = effects.value(&base_key, value.as_real().unwrap_or_default());
                    Value::Real(effects.value(key, base))
                } else {
                    value.clone()
                };
                (key.clone(), adjusted)
            })
            .collect();
        let template = Value::View(View::new(
            template
                .fields()
                .map(|(key, value)| (key, stats.get(key).unwrap_or(value).clone())),
        ));
        fields.extend([
            ("template", template),
            ("level", Value::Int(level.into())),
            ("zone", Value::Int(zone.into())),
            ("race", Value::Nil),
            ("class", Value::Nil),
            ("hp", Value::Int(self.vitals.hp.into())),
            ("equipment", Value::map::<&str>([])),
            ("statuses", Value::List(effects.statuses.clone())),
            ("stats", Value::Map(stats)),
            ("base_values", Value::Map(base_values)),
            ("states", effects.state_value()),
            ("state", Value::enum_name(state.name())),
        ]);
        self.view(fields)
    }

    fn view(self, details: Vec<(&'static str, Value)>) -> EntityView {
        let fields = [
            ("id", Value::Int(self.id.into())),
            ("kind", Value::enum_name(self.kind)),
            ("nation", Value::Int(self.nation.into())),
            ("hp_max", Value::Int(self.vitals.hp_max.into())),
            ("mp", Value::Int(self.vitals.mp.into())),
            ("mp_max", Value::Int(self.vitals.mp_max.into())),
            (
                "position",
                Value::List(
                    self.position
                        .into_iter()
                        .map(|n| Value::Real(f64::from(n)))
                        .collect(),
                ),
            ),
            ("gm", Value::Int(self.gm.into())),
            ("protected", Value::Bool(self.protected)),
            ("posture", Value::enum_name(self.posture)),
            ("clan", Value::Nil),
            ("rank_mark", Value::Int(0)),
            ("counters", Value::map::<&str>([])),
            ("points", Value::Int(0)),
            ("points_month", Value::Int(0)),
            ("title", Value::Int(0)),
            ("commander", Value::Bool(false)),
            ("is_ruler", Value::Bool(false)),
            ("in_enemy_home", Value::Bool(false)),
            ("in_own_home", Value::Bool(false)),
            ("war", Value::Nil),
            ("wars", Value::int_map([])),
            ("nation_events", Value::Nil),
            // WLD-110 `areas`: a zone's live views fill it (`Zone::entity_view`, Q-1604); views built
            // away from a zone leave the optional field nil.
            ("areas", Value::Nil),
        ];
        EntityView(View::new(fields.into_iter().chain(details)))
    }
}

fn entity_view(
    entity: EntityRef<'_>,
    template: Option<NpcDefinition<'_>>,
    zone: ZoneId,
    tables: &crate::data::skills::SkillTables,
    hz: u16,
) -> Result<EntityView, ViewError> {
    Ok(match entity {
        EntityRef::Player(player) => player_view(
            &player.character,
            &player.spawn,
            &player.rule_stats,
            player.gm_level,
            posture(player),
        ),
        EntityRef::Npc(npc) => {
            let definition = template.ok_or(ViewError::Template(npc.template))?;
            npc_view(npc, definition, zone, tables, hz)?
        }
    })
}

pub(super) fn npc_view(
    npc: &Npc,
    definition: NpcDefinition<'_>,
    zone: ZoneId,
    tables: &crate::data::skills::SkillTables,
    hz: u16,
) -> Result<EntityView, ViewError> {
    let mut template = template_view(definition.template.columns(), definition.combat.columns());
    // REF-020A: a replay placement's NPC type stands in for the template's.
    if let (Some(npc_type), Value::View(view)) = (npc.type_override(), &template) {
        template = Value::View(View::new(view.fields().map(|(key, value)| {
            let value = if key == "type" {
                Value::Int(npc_type.into())
            } else {
                value.clone()
            };
            (key, value)
        })));
    }
    let posture = if matches!(npc.state, State::Moving | State::Tracing) {
        "moving"
    } else {
        "standing"
    };
    Ok(EntityRuleState {
        id: npc.id,
        kind: npc_kind(npc),
        nation: npc.nation,
        gm: 0,
        protected: false,
        posture,
        position: npc.position,
        vitals: npc.vitals,
    }
    .npc(
        zone,
        npc.level,
        template,
        npc.state,
        &npc.skill_timers.effects(tables, hz, npc.requires_npc_effect()),
        npc.companion.as_ref(),
    ))
}

pub(super) fn posture(player: &super::Resident) -> &'static str {
    if player.spawn.state & SITTING != 0 {
        "sitting"
    } else if player.movement.moving() {
        "moving"
    } else {
        "standing"
    }
}

pub(crate) fn player_view(
    character: &cs_storage::Character,
    spawn: &cs_proto::EntitySpawn,
    stats: &PlayerRuleStats,
    gm: cs_storage::GmLevel,
    posture: &'static str,
) -> EntityView {
    let state = &character.state;
    let view = EntityRuleState {
        id: spawn.id,
        kind: "player",
        nation: character.nation,
        gm: gm.as_u8(),
        protected: spawn.state & PROTECTED != 0,
        posture,
        position: spawn.position,
        vitals: Vitals {
            hp: state.hp,
            hp_max: stats.hp_max,
            mp: state.mp,
            mp_max: stats.mp_max,
        },
    }
    .player(
        CharacterRuleInput::live(
            character,
            &stats.base,
            spawn.form,
            spawn.state,
            stats.equipment.clone(),
            stats.inventory_profile.as_deref(),
        ),
        stats,
    )
    .with_social(spawn.social.as_ref());
    EntityView(crate::war::standing_view(view.0, state.standing))
}

fn npc_kind(npc: &Npc) -> &'static str {
    match npc.kind {
        NpcKind::Npc => "npc",
        NpcKind::Monster => "monster",
    }
}

/// The NPC's template and combat rows as one view. A column [`cell_value`] cannot carry (an integer beyond
/// ±2^53, or a list or record holding one) is left out, so rules read `nil` for it (ARCH-055, Q-1626).
fn template_view(template: RowRef<'_>, combat: RowRef<'_>) -> Value {
    let mut fields = BTreeMap::new();
    // Preserve the template row on a duplicate name, matching NpcDefinition::column.
    for row in [combat, template] {
        for (index, column) in row.table().schema().columns().iter().enumerate() {
            if let Some(value) = row.value(index).and_then(cell_value) {
                fields.insert(column.name.clone(), value);
            }
        }
    }
    Value::View(View::new(fields))
}

pub(crate) fn cell_value(cell: Cell<'_>) -> Option<Value> {
    if let Some(fields) = cell.record_fields() {
        return Some(Value::Record(
            fields
                .map(|(key, value)| Some((key.to_owned(), cell_value(value.clone())?)))
                .collect::<Option<_>>()?,
        ));
    }
    Some(match cell {
        Cell::Null => Value::Nil,
        Cell::Bool(value) => Value::Bool(value),
        Cell::Int(value) if (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&value) => Value::Int(value),
        Cell::UInt(value) if value <= MAX_SAFE_INTEGER as u64 => Value::Int(value as i64),
        Cell::Int(_) | Cell::UInt(_) => return None,
        Cell::F32(value) => Value::Real(f64::from(value)),
        Cell::F64(value) => Value::Real(value),
        Cell::Str(value) | Cell::Text(value) | Cell::Asset(value) => Value::Str(value.to_owned()),
        Cell::Enum { name, .. } => Value::enum_name(name),
        Cell::Flags(set) => Value::Flags(set.names().map(str::to_owned).collect()),
        Cell::List(items) => Value::List(items.into_iter().map(cell_value).collect::<Option<_>>()?),
    })
}

#[derive(Debug, Clone, Copy)]
#[allow(dead_code, reason = "M6 attack and death hooks will use these values")]
pub(super) enum StrikeKind {
    Strike,
    Ranged,
    Special,
    Skill,
}

impl StrikeKind {
    pub(super) fn value(self) -> Value {
        Value::enum_name(match self {
            Self::Strike => "strike",
            Self::Ranged => "ranged",
            Self::Special => "special",
            Self::Skill => "skill",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HitGrade {
    Miss,
    Normal,
    Success,
    Critical,
}

impl HitGrade {
    pub(super) fn from_value(value: &Value) -> Option<Self> {
        Some(match value.as_str()? {
            "miss" => Self::Miss,
            "normal" => Self::Normal,
            "success" => Self::Success,
            "critical" => Self::Critical,
            _ => return None,
        })
    }

    pub(super) fn value(self) -> Value {
        Value::enum_name(match self {
            Self::Miss => "miss",
            Self::Normal => "normal",
            Self::Success => "success",
            Self::Critical => "critical",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DeathCause {
    Strike,
    Skill,
    Other,
}

impl DeathCause {
    fn value(self) -> Value {
        Value::enum_name(match self {
            Self::Strike => "strike",
            Self::Skill => "skill",
            Self::Other => "other",
        })
    }
}

/// The arguments shared by WLD-093 `experience` and WAR-044 `npc_points`.
#[derive(Debug)]
pub(super) struct ExperienceInput {
    pub victim: EntityView,
    pub total_damage: i64,
    pub damage_list: Value,
    pub parties: Value,
}

impl ExperienceInput {
    pub(super) fn args(&self) -> Vec<Value> {
        vec![
            self.victim.value(),
            Value::Int(self.total_damage),
            self.damage_list.clone(),
            self.parties.clone(),
        ]
    }
}

/// WLD-111 calls in profile registry order. Experience lists and warp views use
/// the registry's structured value types. Outputs remain script values, including
/// optional `damage.attacker_hp_loss`, `damage.defence_wear_amount` and
/// `respawn_vitals.protect_seconds`.
#[allow(dead_code, reason = "the M6 hooks will call these rules")]
pub(super) enum M6Call<'a> {
    /// `action` is the action number; for kind `skill` it is the skill ID (WLD-111, Q-800).
    HitChance {
        attacker: &'a EntityView,
        target: &'a EntityView,
        kind: StrikeKind,
        action: u32,
    },
    Damage {
        attacker: &'a EntityView,
        target: &'a EntityView,
        kind: StrikeKind,
        grade: HitGrade,
        action: u32,
    },
    AttackResult {
        attacker: &'a EntityView,
        target: &'a EntityView,
        kind: StrikeKind,
        action: u32,
        grade: HitGrade,
        hp_lost: u32,
    },
    Regen {
        entity: &'a EntityView,
        in_combat: bool,
    },
    Experience(&'a ExperienceInput),
    LevelRewards {
        character: &'a CharacterRuleView,
        new_level: u16,
    },
    DeathPenalty {
        victim: &'a EntityView,
        killer: Option<&'a EntityView>,
        cause: DeathCause,
    },
    RespawnRedirect(&'a EntityView),
    RespawnVitals(&'a EntityView),
    Retarget {
        npc: &'a EntityView,
        current_target: &'a EntityView,
        attacker: &'a EntityView,
    },
    NpcAction {
        npc: &'a EntityView,
        target: &'a EntityView,
    },
    NpcHeal {
        healer: &'a EntityView,
        target: &'a EntityView,
    },
    WarpAllowed {
        character: &'a EntityView,
        warp: Value,
    },
}

impl M6Call<'_> {
    fn arguments(self, rng: &Rng) -> (&'static str, Vec<Value>) {
        match self {
            Self::HitChance {
                attacker,
                target,
                kind,
                action,
            } => (
                "hit_chance",
                vec![
                    attacker.value(),
                    target.value(),
                    Value::record([("kind", kind.value()), ("action", Value::Int(action.into()))]),
                    Value::Rng(rng.clone()),
                ],
            ),
            Self::Damage {
                attacker,
                target,
                kind,
                grade,
                action,
            } => (
                "damage",
                vec![
                    attacker.value(),
                    target.value(),
                    Value::record([
                        ("kind", kind.value()),
                        ("grade", grade.value()),
                        ("action", Value::Int(action.into())),
                    ]),
                    Value::Rng(rng.clone()),
                ],
            ),
            Self::AttackResult {
                attacker,
                target,
                kind,
                action,
                grade,
                hp_lost,
            } => (
                "attack_result",
                vec![
                    attacker.value(),
                    target.value(),
                    Value::record([("kind", kind.value()), ("action", Value::Int(action.into()))]),
                    grade.value(),
                    Value::Int(hp_lost.into()),
                ],
            ),
            Self::Regen { entity, in_combat } => (
                "regen",
                vec![
                    entity.value(),
                    Value::record([
                        ("posture", entity.0.get("posture").cloned().unwrap_or(Value::Nil)),
                        ("in_combat", Value::Bool(in_combat)),
                    ]),
                ],
            ),
            Self::Experience(input) => ("experience", input.args()),
            Self::LevelRewards { character, new_level } => (
                "level_rewards",
                vec![character.0.clone(), Value::Int(new_level.into())],
            ),
            Self::DeathPenalty {
                victim,
                killer,
                cause,
            } => (
                "death_penalty",
                vec![
                    victim.value(),
                    killer.map_or(Value::Nil, EntityView::value),
                    cause.value(),
                ],
            ),
            Self::RespawnRedirect(character) => ("respawn_redirect", vec![character.value()]),
            Self::RespawnVitals(character) => ("respawn_vitals", vec![character.value()]),
            Self::Retarget {
                npc,
                current_target,
                attacker,
            } => (
                "retarget",
                vec![
                    npc.value(),
                    current_target.value(),
                    attacker.value(),
                    Value::Rng(rng.clone()),
                ],
            ),
            Self::NpcAction { npc, target } => (
                "npc_action",
                vec![npc.value(), target.value(), Value::Rng(rng.clone())],
            ),
            Self::NpcHeal { healer, target } => ("npc_heal", vec![healer.value(), target.value()]),
            Self::WarpAllowed { character, warp } => ("warp_allowed", vec![character.value(), warp]),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use cs_formats::table::{
        NoResolver, Table,
        source::{SourceFormat, SourceOptions, compile_format},
    };
    use cs_profile::{
        MemorySource, Profile, ProfileSchema,
        engine::{
            engine_tables,
            npcs::{NPC_COMBAT, NPC_TEMPLATES},
        },
        rules::{self as registry, RuleType},
    };
    use cs_script::{
        CompiledTables, ScriptConfig, Side, ValueType, check,
        profile::{self, RuleLoader},
    };
    use std::{collections::BTreeSet, sync::Arc};

    use super::*;

    #[test]
    fn arch_052_wld_111_zone_rule_hosts_are_independent() {
        let source = MemorySource::new()
            .with(
                "profile/profile.toml",
                "name = 'test'\nversion = '1.0.0'\nprofile_api = '1.0'\n",
            )
            .with(
                "profile/rules/derive_stats.luau",
                r#"
return { derive_stats = function(c)
    return { hp_max = c.zone + 100, mp_max = 50, attack_interval = 1.5,
             attack_reach = 2, values = { attack = 10 } }
end }
"#,
            );
        let mut loader = RuleLoader::new(Side::Server);
        Profile::load_with_rule_exports(
            &source,
            &ProfileSchema::new(),
            &cs_profile::EngineTables::new(),
            |profile, path, bytes| loader.exports(profile, path, bytes),
        )
        .unwrap();
        let input = RuleSource::new(
            ScriptConfig::default(),
            Arc::new(CompiledTables::new()),
            loader.take_chunks(),
        );
        let first = Rules::new(&input).unwrap();
        let second = Rules::new(&input).unwrap();
        let held = first.host.try_lock().unwrap();
        {
            let second_host = second.host.try_lock().unwrap();
            assert!(!std::ptr::eq(&*held, &*second_host));
        }
        let base = BTreeMap::new();
        let arguments = [character_input(&base).for_derivation().into_value()];
        let output = second
            .call_registered("derive_stats", &arguments)
            .unwrap()
            .unwrap();
        assert_eq!(output.field("hp_max"), Some(Value::Int(102)));
        drop(held);
    }

    #[test]
    fn wld_111_experience_gain_sees_awards_up_to_the_exact_integer_bound() {
        let source = MemorySource::new()
            .with(
                "profile/profile.toml",
                "name = 'test'\nversion = '1.0.0'\nprofile_api = '1.0'\n",
            )
            .with(
                "profile/rules/experience.luau",
                "return { experience_gain = function(_, amount) return amount - 1 end }",
            );
        let mut loader = RuleLoader::new(Side::Server);
        Profile::load_with_rule_exports(
            &source,
            &ProfileSchema::new(),
            &cs_profile::EngineTables::new(),
            |profile, path, bytes| loader.exports(profile, path, bytes),
        )
        .unwrap();
        let rules = Rules::new(&RuleSource::new(
            ScriptConfig::default(),
            Arc::new(CompiledTables::new()),
            loader.take_chunks(),
        ))
        .unwrap();
        let base = BTreeMap::new();
        let view = || character_input(&base).for_derivation();
        // The largest exact integer, 2^53 - 1, reaches the rule; 2^53 passes through unchanged.
        let exact_max = MAX_SAFE_INTEGER as u64 - 1;
        assert_eq!(rules.experience_gain(10, view), 9);
        assert_eq!(rules.experience_gain(exact_max, view), exact_max - 1);
        assert_eq!(rules.experience_gain(exact_max + 1, view), exact_max + 1);
        assert_eq!(rules.experience_gain(0, view), 0);
    }

    #[test]
    fn t_sks_02_rule_host_applies_skill_and_quest_overrides() {
        use crate::data::skills::{SkillTables, test_table};
        use crate::skills::{SkillPointValues, SpendCode, skill_known, skill_point_spend};

        let mut problems = Vec::new();
        let tables = SkillTables::load(
            &BTreeMap::from([
                (
                    "skills".into(),
                    test_table(
                        "skills",
                        "
[[row]]
id=1
name='skill.override'
required=8
[[row]]
id=2
name='skill.quest'
quest=5
[[row]]
id=3
name='skill.default'
required=7
",
                    ),
                ),
                (
                    "skill_pages".into(),
                    test_table(
                        "skill_pages",
                        "
[[row]]
id=1
key='page'
classes=[20]
",
                    ),
                ),
            ]),
            &mut problems,
        );
        assert!(problems.is_empty(), "{problems:?}");
        let skills = tables.skills.as_ref().unwrap();
        let base = BTreeMap::new();
        let points = SkillPointValues {
            free: 10,
            pages: [(1, 4)].into(),
        };
        let mut input = character_input(&base);
        input.skill_points = Some(&points.pages);
        let character = entity_state(1, "player")
            .player(input, &test_stats(&base))
            .value();

        let source = |chunk: &str| {
            Rules::new(&RuleSource::new(
                ScriptConfig::default(),
                Arc::new(CompiledTables::new()),
                vec![("profile/rules/skills.luau".to_owned(), chunk.to_owned())],
            ))
            .unwrap()
        };
        let rules = source(
            r#"
return {
    skill_known = function(c, skill)
        return skill.id == 1 and c.skill_pages["1"] == 4
    end,
    skill_point_spend = function(c, page, n)
        return if c.class == 20 and page == 1 and n == 2 then "refused" else "ok"
    end,
}
"#,
        );
        let rule_override = |name: &str, args: &[Value]| rules.call_override(name, args);
        assert!(skill_known(&character, skills.get(1).unwrap(), rule_override));
        assert!(!skill_known(&character, skills.get(3).unwrap(), rule_override));
        assert_eq!(
            skill_point_spend(&character, &points, &tables, 1, 2, rule_override).code,
            SpendCode::Refused,
        );
        let rules =
            source(r#"return { quest_done = function(c, quest) return c.level == 7 and quest == 5 end }"#);
        let rule_override = |name: &str, args: &[Value]| rules.call_override(name, args);
        assert!(skill_known(&character, skills.get(2).unwrap(), rule_override));
        assert!(skill_known(&character, skills.get(3).unwrap(), rule_override));
        assert!(!skill_known(&character, skills.get(1).unwrap(), rule_override));
    }

    /// A `skills` table with two profile columns, `big` (`u64`) and `wide` (`list<u64>`), and a host whose
    /// rules fail for good after two consecutive failed calls.
    fn q_1626_skills(rows: &str, chunk: &str) -> (crate::data::skills::SkillTables, Rules) {
        use cs_formats::table::{ColumnDef, ColumnType, Schema};

        let engine = engine_tables().unwrap();
        let mut columns = engine.get("skills").unwrap().columns().to_vec();
        columns.push(ColumnDef::new("big", ColumnType::parse("u64").unwrap()).nullable());
        columns.push(ColumnDef::new("wide", ColumnType::parse("list<u64>").unwrap()).nullable());
        let schema = Schema::new(columns).unwrap();
        let bytes = compile_format(
            &schema,
            "tables/skills.toml",
            rows.as_bytes(),
            SourceFormat::Toml,
            &NoResolver,
            &SourceOptions::default(),
        )
        .unwrap()
        .bytes;
        let table = Arc::new(Table::from_bytes_expecting(&bytes, &schema).unwrap());
        let mut problems = Vec::new();
        let tables = crate::data::skills::SkillTables::load(
            &BTreeMap::from([("skills".into(), table)]),
            &mut problems,
        );
        assert!(problems.is_empty(), "{problems:?}");
        let config = ScriptConfig {
            disable_after: 2,
            ..ScriptConfig::default()
        };
        let rules = Rules::new(&RuleSource::new(
            config,
            Arc::new(CompiledTables::new()),
            vec![("profile/rules/skills.luau".to_owned(), chunk.to_owned())],
        ))
        .unwrap();
        (tables, rules)
    }

    fn q_1626_character() -> Value {
        let base = BTreeMap::new();
        entity_state(1, "player")
            .player(character_input(&base), &test_stats(&base))
            .value()
    }

    // ARCH-055, Q-1626: a `u64` column beyond 2^53 is left out of the skill view; the rule reads `nil` for it,
    // reads the column at exactly 2^53, and the call succeeds.
    #[test]
    fn q_1626_skill_known_reads_nil_for_a_u64_column_beyond_2_pow_53() {
        use crate::skills::skill_known;

        let (tables, rules) = q_1626_skills(
            "[[row]]\nid=1\nname='skill.big'\nrequired=99\nbig=9007199254740993\n\
             [[row]]\nid=2\nname='skill.edge'\nrequired=99\nbig=9007199254740992\n",
            "return { skill_known = function(c, skill)
                if skill.id == 1 then return skill.big == nil and skill.required == 99 end
                return skill.big == 2^53
            end }",
        );
        let skills = tables.skills.as_ref().unwrap();
        let character = q_1626_character();
        let host = || rules.host.lock().unwrap();
        for id in [1, 2] {
            // The default refuses (level 7 < 99), so `true` is the rule's own answer.
            let known = skill_known(&character, skills.get(id).unwrap(), |name, args| {
                rules.call_override(name, args)
            });
            assert!(known, "skill {id}");
            assert_eq!(host().consecutive_failures("skill_known"), 0, "skill {id}");
        }
        assert!(!host().is_disabled("skill_known"));
    }

    // ARCH-055, Q-1626: a list column holding an integer beyond 2^53 is left out as a whole.
    #[test]
    fn q_1626_skill_known_reads_nil_for_a_list_holding_a_u64_beyond_2_pow_53() {
        use crate::skills::skill_known;

        let (tables, rules) = q_1626_skills(
            "[[row]]\nid=1\nname='skill.wide'\nrequired=99\nwide=[1, 9007199254740993]\n\
             [[row]]\nid=2\nname='skill.narrow'\nrequired=99\nwide=[1, 9007199254740992]\n",
            "return { skill_known = function(c, skill)
                if skill.id == 1 then return skill.wide == nil and skill.required == 99 end
                return #skill.wide == 2 and skill.wide[2] == 2^53
            end }",
        );
        let skills = tables.skills.as_ref().unwrap();
        let character = q_1626_character();
        for id in [1, 2] {
            let known = skill_known(&character, skills.get(id).unwrap(), |name, args| {
                rules.call_override(name, args)
            });
            assert!(known, "skill {id}");
            assert_eq!(rules.host.lock().unwrap().consecutive_failures("skill_known"), 0);
        }
    }

    // ARCH-055, Q-1626: an integer beyond 2^53 that is an input itself still fails the call, and the failure
    // counts towards `disable_after` (2 here).
    #[test]
    fn q_1626_a_direct_input_beyond_2_pow_53_fails_the_call() {
        let (_, rules) = q_1626_skills(
            "[[row]]\nid=1\nname='skill.one'\n",
            "return { quest_done = function(c, quest) return true end }",
        );
        let character = q_1626_character();
        let host = || rules.host.lock().unwrap();
        let call = |quest: i64| rules.call_override("quest_done", &[character.clone(), Value::Int(quest)]);
        assert_eq!(call(5), Some(Value::Bool(true)));
        for (quest, failures) in [(MAX_SAFE_INTEGER + 1, 1), (-MAX_SAFE_INTEGER - 1, 2)] {
            assert_eq!(call(quest), None, "{quest}");
            assert_eq!(host().consecutive_failures("quest_done"), failures, "{quest}");
        }
        assert!(host().is_disabled("quest_done"));
        assert_eq!(call(5), None);
    }

    // ARCH-055, Q-1626: the character record leaves out a balance beyond 2^53 (ISV-022 caps it below, so only
    // a damaged record holds one) instead of passing a wrapped or unsafe integer.
    #[test]
    fn q_1626_character_record_leaves_out_money_beyond_2_pow_53() {
        let base = BTreeMap::new();
        let mut input = character_input(&base);
        for (money, expected) in [
            (MAX_SAFE_INTEGER as u64, Value::Int(MAX_SAFE_INTEGER)),
            (MAX_SAFE_INTEGER as u64 + 1, Value::Nil),
            (u64::MAX, Value::Nil),
        ] {
            input.money = money;
            let record = input.for_derivation().into_value();
            assert_eq!(record.field("money"), Some(expected), "{money}");
        }
    }

    // ARCH-055, Q-1626, WLD-110: the entity view's template leaves a `u64` column beyond 2^53 out (and a list
    // holding one), so a rule reads `nil` for it instead of the view failing to build.
    #[test]
    fn q_1626_template_view_leaves_out_integers_beyond_2_pow_53() {
        let schema = include_str!("../../tests/server_data/npc_templates.schema.toml").replace(
            "{ name = \"affinity\", type = \"u16\" },",
            "{ name = \"affinity\", type = \"u16\" },\n    \
             { name = \"bounty\", type = \"u64\", nullable = true },\n    \
             { name = \"marks\", type = \"list<u64>\", nullable = true },",
        );
        let source = MemorySource::new()
            .with(
                "profile/profile.toml",
                "name = 'test'\nversion = '1.0.0'\nprofile_api = '1.0'\n[parts]\ntables = ['npc_templates']\n",
            )
            .with("profile/tables/npc_templates.schema.toml", schema.as_str());
        let profile = Profile::load(&source, &ProfileSchema::new(), &engine_tables().unwrap()).unwrap();
        let compile = |name, csv: &str| {
            let schema = profile.tables().schema(name).unwrap();
            let output = compile_format(
                schema,
                name,
                csv.as_bytes(),
                SourceFormat::Csv,
                &NoResolver,
                &SourceOptions::default(),
            )
            .unwrap();
            Table::from_bytes_expecting(&output.bytes, schema).unwrap()
        };
        let templates = compile(
            NPC_TEMPLATES,
            "id,name,affinity,bounty,marks\n\
             7,npc.big,42,9007199254740993,1;9007199254740993\n\
             8,npc.edge,42,9007199254740992,1;9007199254740992\n",
        );
        let combat = compile(NPC_COMBAT, "id,hp_max\n7,345\n8,345\n");
        let view = |id: u32| template_view(templates.get(id).unwrap(), combat.get(id).unwrap());
        let big = view(7);
        assert_eq!(big.field("bounty"), None);
        assert_eq!(big.field("marks"), None);
        assert_eq!(big.field("affinity"), Some(Value::Int(42)));
        assert_eq!(big.field("hp_max"), Some(Value::Int(345)));
        let edge = view(8);
        assert_eq!(edge.field("bounty"), Some(Value::Int(MAX_SAFE_INTEGER)));
        assert_eq!(
            edge.field("marks"),
            Some(Value::List(vec![Value::Int(1), Value::Int(MAX_SAFE_INTEGER)]))
        );
    }

    fn character_input(base_stats: &BTreeMap<String, Value>) -> CharacterRuleInput<'_> {
        CharacterRuleInput {
            name: "Viewer",
            money: 0,
            bag_free: None,
            character_id: None,
            race: 1,
            class: 20,
            level: 7,
            zone: 2,
            hp: None,
            base_stats,
            skill_points: None,
            quests: None,
            form: None,
            state_bits: 0,
            equipment: BTreeMap::new(),
        }
    }

    fn test_stats(derived: &BTreeMap<String, Value>) -> PlayerRuleStats {
        PlayerRuleStats {
            inventory_profile: None,
            hp_max: 100,
            mp_max: 50,
            attack_interval: 1.5,
            attack_centre_limit: 0.0,
            attack_reach: 2.0,
            base: BTreeMap::new(),
            derived: derived.clone(),
            equipment: BTreeMap::new(),
            base_values: derived.clone(),
            statuses: Vec::new(),
            states: Value::flags(&[]),
        }
    }

    fn entity_state(id: EntityId, kind: &'static str) -> EntityRuleState {
        EntityRuleState {
            id,
            kind,
            nation: 1,
            gm: 0,
            protected: false,
            posture: "standing",
            position: [1.0, 2.0, 3.0],
            vitals: Vitals {
                hp: 90,
                hp_max: 100,
                mp: 35,
                mp_max: 50,
            },
        }
    }

    fn rule(name: &str) -> &'static registry::RuleSignature {
        registry::engine_rules()
            .iter()
            .find(|rule| rule.name == name)
            .unwrap()
    }

    #[test]
    fn wld_110_rule_views_match_the_engine_registry() {
        let base = BTreeMap::from([
            ("power".into(), Value::Int(12)),
            ("free_stat_points".into(), Value::Int(3)),
        ]);
        let mut input = character_input(&base);
        let creation = input.for_derivation().into_value();
        assert_eq!(creation.field("money"), Some(Value::Int(0)));
        assert_eq!(creation.field("character_id"), Some(Value::Nil));
        let money = MAX_SAFE_INTEGER - 1;
        input.money = money as u64;
        input.bag_free = Some(4);
        input.character_id = Some(CharId(u64::MAX));
        input.hp = Some(90);
        input.form = Some(32);
        input.state_bits = IN_PARTY | PARTY_LEADER;
        let record = input.for_derivation().into_value();
        let character_type = |name| profile::signature(rule(name)).unwrap().inputs.remove(0).1;
        check(&character_type("derive_stats"), &record).unwrap();
        check(&character_type("level_rewards"), &record).unwrap();
        assert_eq!(record.field("money"), Some(Value::Int(money)));
        let character_id = Value::str("18446744073709551615");
        assert_eq!(record.field("character_id"), Some(character_id.clone()));

        let derived = BTreeMap::from([("attack".to_owned(), Value::Int(17))]);
        let player = entity_state(7, "player").player(input, &test_stats(&derived));
        let npc = entity_state(8, "monster").npc(
            2,
            9,
            Value::View(View::new([("attack", Value::Int(12))])),
            State::Standing,
            &super::super::skills::statuses::StatusEffects::default(),
            None,
        );
        let target_rule = rule("hit_chance");
        let [_, target, ..] = target_rule.inputs.as_slice() else {
            panic!("hit_chance has no target")
        };
        let RuleType::OpenView {
            fields,
            untyped_fields,
        } = &target.ty
        else {
            panic!("hit_chance target must use an open view")
        };
        let expected: BTreeSet<_> = fields
            .iter()
            .map(|field| field.name.as_str())
            .chain(untyped_fields.iter().map(String::as_str))
            .collect();
        let target_type = profile::value_type(&target.ty);
        for view in [&player, &npc] {
            check(&target_type, &view.value()).unwrap();
            assert_eq!(
                view.0.fields().map(|(name, _)| name).collect::<BTreeSet<_>>(),
                expected
            );
        }

        assert_eq!(player.0.get("name"), Some(&Value::str("Viewer")));
        assert_eq!(player.0.get("money"), Some(&Value::Int(money)));
        assert_eq!(player.0.get("bag_free"), Some(&Value::Int(4)));
        assert_eq!(player.0.get("character_id"), Some(&character_id));
        assert_eq!(player.0.get("hp"), Some(&Value::Int(90)));
        assert_eq!(player.0.get("form"), Some(&Value::Int(32)));
        assert_eq!(player.0.get("in_party"), Some(&Value::Bool(true)));
        assert_eq!(player.0.get("party_leader"), Some(&Value::Bool(true)));
        let base_stats = player.0.get("base_stats").unwrap();
        assert_eq!(base_stats.field("power"), Some(Value::Int(12)));
        assert_eq!(base_stats.field("free_stat_points"), Some(Value::Int(3)));
        assert_eq!(base_stats.field("free_skill_points"), Some(Value::Int(0)));
        assert_eq!(
            player.0.get("stats").unwrap().field("attack"),
            Some(Value::Int(17))
        );
        assert_eq!(
            player.0.get("base_values").unwrap().field("attack"),
            Some(Value::Int(17))
        );
        assert_eq!(npc.0.get("state"), Some(&Value::enum_name("standing")));
        assert_eq!(npc.0.get("money"), Some(&Value::Nil));
        assert_eq!(npc.0.get("bag_free"), Some(&Value::Nil));
        assert_eq!(npc.0.get("character_id"), Some(&Value::Nil));
        assert_eq!(npc.0.get("base_stats"), Some(&Value::Nil));
        assert_eq!(npc.0.get("states"), Some(&Value::flags(&[])));
    }

    #[test]
    fn wld_111_combat_and_respawn_arguments_match_the_profile_contract() {
        let base = BTreeMap::new();
        let character = character_input(&base).for_derivation();
        let player = entity_state(7, "player").player(character_input(&base), &test_stats(&base));
        let current_target = entity_state(6, "player").player(character_input(&base), &test_stats(&base));
        let npc = entity_state(8, "npc").npc(
            2,
            9,
            Value::View(View::new([("hp_max", Value::Int(100))])),
            State::Standing,
            &super::super::skills::statuses::StatusEffects::default(),
            None,
        );
        let rng = Rng::seeded(1);
        let random = || Some(Value::Rng(rng.clone()));
        let awards_damage = Value::List(vec![Value::record([
            ("id", Value::str("9007199254740993")),
            ("player", player.value()),
            ("damage", Value::Int(10)),
            ("distance", Value::Nil),
            ("party", Value::Nil),
        ])]);
        let parties = Value::List(Vec::new());
        let warp = Value::View(View::new([
            ("id", Value::Int(1)),
            ("group", Value::Int(2)),
            ("price", Value::Int(0)),
            ("to_zone", Value::Int(2)),
            ("spread", Value::Real(0.0)),
            ("min_level", Value::Int(1)),
        ]));
        // Select expected values by the registry's argument names. This also
        // catches swaps between arguments of the same type.
        let experience = ExperienceInput {
            victim: npc.clone(),
            total_damage: 10,
            damage_list: awards_damage.clone(),
            parties: parties.clone(),
        };
        let cases = [
            (
                "hit_chance",
                M6Call::HitChance {
                    attacker: &player,
                    target: &npc,
                    kind: StrikeKind::Skill,
                    action: 70_000,
                },
                vec![
                    ("attacker", Some(player.value())),
                    ("target", Some(npc.value())),
                    ("action", None),
                    ("rng", random()),
                ],
            ),
            (
                "damage",
                M6Call::Damage {
                    attacker: &npc,
                    target: &player,
                    kind: StrikeKind::Skill,
                    grade: HitGrade::Critical,
                    action: 70_000,
                },
                vec![
                    ("attacker", Some(npc.value())),
                    ("target", Some(player.value())),
                    ("action", None),
                    ("rng", random()),
                ],
            ),
            (
                "regen",
                M6Call::Regen {
                    entity: &npc,
                    in_combat: true,
                },
                vec![("entity", Some(npc.value())), ("context", None)],
            ),
            (
                "experience",
                M6Call::Experience(&experience),
                vec![
                    ("victim", Some(npc.value())),
                    ("total_damage", Some(Value::Int(10))),
                    ("damage_list", Some(awards_damage)),
                    ("parties", Some(parties)),
                ],
            ),
            (
                "level_rewards",
                M6Call::LevelRewards {
                    character: &character,
                    new_level: 8,
                },
                vec![
                    ("character", Some(character.0.clone())),
                    ("new_level", Some(Value::Int(8))),
                ],
            ),
            (
                "death_penalty",
                M6Call::DeathPenalty {
                    victim: &player,
                    killer: Some(&npc),
                    cause: DeathCause::Skill,
                },
                vec![
                    ("victim", Some(player.value())),
                    ("killer", Some(npc.value())),
                    ("cause", Some(Value::enum_name("skill"))),
                ],
            ),
            (
                "death_penalty",
                M6Call::DeathPenalty {
                    victim: &player,
                    killer: None,
                    cause: DeathCause::Other,
                },
                vec![
                    ("victim", Some(player.value())),
                    ("killer", Some(Value::Nil)),
                    ("cause", Some(Value::enum_name("other"))),
                ],
            ),
            (
                "respawn_redirect",
                M6Call::RespawnRedirect(&player),
                vec![("character", Some(player.value()))],
            ),
            (
                "respawn_vitals",
                M6Call::RespawnVitals(&player),
                vec![("character", Some(player.value()))],
            ),
            (
                "retarget",
                M6Call::Retarget {
                    npc: &npc,
                    current_target: &current_target,
                    attacker: &player,
                },
                vec![
                    ("npc", Some(npc.value())),
                    ("current_target", Some(current_target.value())),
                    ("attacker", Some(player.value())),
                    ("rng", random()),
                ],
            ),
            (
                "npc_action",
                M6Call::NpcAction {
                    npc: &npc,
                    target: &player,
                },
                vec![
                    ("npc", Some(npc.value())),
                    ("target", Some(player.value())),
                    ("rng", random()),
                ],
            ),
            (
                "npc_heal",
                M6Call::NpcHeal {
                    healer: &npc,
                    target: &player,
                },
                vec![("healer", Some(npc.value())), ("target", Some(player.value()))],
            ),
            (
                "warp_allowed",
                M6Call::WarpAllowed {
                    character: &player,
                    warp: warp.clone(),
                },
                vec![("character", Some(player.value())), ("warp", Some(warp))],
            ),
        ];
        for (rule_name, call, by_name) in cases {
            let (name, values) = call.arguments(&rng);
            assert_eq!(name, rule_name);
            let signature = profile::signature(rule(name)).unwrap();
            assert_eq!(values.len(), signature.inputs.len(), "{name}");
            assert_eq!(by_name.len(), signature.inputs.len(), "{name}");
            for ((parameter, ty), value) in signature.inputs.iter().zip(values) {
                check(ty, &value).unwrap_or_else(|error| panic!("{name}.{parameter}: {error}"));
                let (_, expected) = by_name.iter().find(|(key, _)| *key == parameter).unwrap();
                if let Some(expected) = expected {
                    assert_eq!(&value, expected, "{name}.{parameter}");
                }
            }
        }

        // Check the full serialised enum domains against the registered types.
        let signatures = profile::engine_signatures().unwrap();
        for name in ["hit_chance", "damage"] {
            let sig = signatures.iter().find(|sig| sig.name == name).unwrap();
            let (_, ValueType::Record(action)) =
                sig.inputs.iter().find(|(name, _)| name == "action").unwrap()
            else {
                panic!("{name} must take an action record")
            };
            let (_, ValueType::Enum(kinds)) = action.iter().find(|(name, _)| name == "kind").unwrap() else {
                panic!("{name}.action must take a kind enum")
            };
            let bridged = [
                StrikeKind::Strike,
                StrikeKind::Ranged,
                StrikeKind::Special,
                StrikeKind::Skill,
            ]
            .map(|kind| kind.value());
            assert!(kinds.iter().map(|kind| Value::enum_name(kind)).eq(bridged));
        }
    }

    #[test]
    fn wld_110_template_view_includes_engine_and_profile_columns() {
        let source = MemorySource::new()
            .with(
                "profile/profile.toml",
                "name = 'test'\nversion = '1.0.0'\nprofile_api = '1.0'\n[parts]\ntables = ['npc_templates']\n",
            )
            .with(
                "profile/tables/npc_templates.schema.toml",
                include_str!("../../tests/server_data/npc_templates.schema.toml"),
            );
        let profile = Profile::load(&source, &ProfileSchema::new(), &engine_tables().unwrap()).unwrap();
        let compile = |name, csv: &str| {
            let schema = profile.tables().schema(name).unwrap();
            let output = compile_format(
                schema,
                name,
                csv.as_bytes(),
                SourceFormat::Csv,
                &NoResolver,
                &SourceOptions::default(),
            )
            .unwrap();
            Table::from_bytes_expecting(&output.bytes, schema).unwrap()
        };
        let templates = compile(
            NPC_TEMPLATES,
            "id,name,kind,type,affinity\n7,npc.observer,npc,3,42\n",
        );
        let combat = compile(
            NPC_COMBAT,
            "id,hp_max,attack,aggression,menu\n7,345,27,peaceful,9\n",
        );
        let value = template_view(templates.get(7_u32).unwrap(), combat.get(7_u32).unwrap());
        assert!(matches!(value, Value::View(_)));
        assert_eq!(value.field("id"), Some(Value::Int(7)));
        assert_eq!(value.field("name"), Some(Value::Str("npc.observer".to_owned())));
        assert_eq!(value.field("kind"), Some(Value::enum_name("npc")));
        assert_eq!(value.field("hp_max"), Some(Value::Int(345)));
        assert_eq!(value.field("attack"), Some(Value::Int(27)));
        assert_eq!(value.field("aggression"), Some(Value::enum_name("peaceful")));
        assert_eq!(value.field("affinity"), Some(Value::Int(42)));
        assert_eq!(value.field("type"), Some(Value::Int(3)));
        assert_eq!(value.field("menu"), Some(Value::Int(9)));
        assert_eq!(value.field("zone_object"), Some(Value::Nil));
    }

    #[test]
    fn menu_rule_reads_controls_in_row_choice_order() {
        let table = crate::data::skills::test_table(
            "npc_menus",
            r#"
[[row]]
id = 9
choices = [
    { control = "btn_first", action = "none", shown = false },
    { control = "btn_second", action = "close" },
]
"#,
        );
        let row = table.get(9_u32).unwrap();
        // Assemble the declared rule input for a direct host call.
        let Some(Value::List(choices)) = row.get("choices").and_then(cell_value) else {
            panic!("expected menu choices");
        };
        let choices = choices
            .iter()
            .map(|choice| Value::View(View::new([("control", choice.field("control").unwrap())])))
            .collect();
        let menu = Value::View(View::new([
            ("id", row.get("id").and_then(cell_value).unwrap()),
            ("choices", Value::List(choices)),
        ]));
        let rules = skill_test_rules(
            r#"
return {
    menu_allowed = function(character, npc, menu, choice)
        local controls = { "btn_first", "btn_second" }
        local matches = menu.id == 9 and menu.choices[choice + 1].control == controls[choice + 1]
        return { code = if matches then "not_allowed" else "ok" }
    end,
}
"#,
            ScriptConfig::default(),
        );
        let base = BTreeMap::new();
        let character = entity_state(7, "player")
            .player(character_input(&base), &test_stats(&base))
            .value();
        let npc = entity_state(9, "npc")
            .npc(
                2,
                1,
                Value::View(View::new(Vec::<(String, Value)>::new())),
                State::Standing,
                &Default::default(),
                None,
            )
            .value();
        for choice in 0..2 {
            let args = [character.clone(), npc.clone(), menu.clone(), Value::Int(choice)];
            let result = rules.call_override("menu_allowed", &args).unwrap();
            assert_eq!(result.field("code"), Some(Value::enum_name("not_allowed")));
        }
    }

    fn skill_test_character(extra: &[(&str, Value)]) -> Value {
        let base = BTreeMap::new();
        let Value::View(view) = entity_state(7, "player")
            .player(character_input(&base), &test_stats(&base))
            .value()
        else {
            panic!("player rule input must be a view");
        };
        Value::View(View::new(
            view.fields()
                .map(|(key, value)| (key, value.clone()))
                .chain(extra.iter().cloned()),
        ))
    }

    fn skill_test_rules(source: &str, config: ScriptConfig) -> Rules {
        Rules::new(&RuleSource::new(
            config,
            Arc::new(CompiledTables::new()),
            vec![("profile/rules/skills.luau".to_owned(), source.to_owned())],
        ))
        .unwrap()
    }

    fn skill_test_row() -> Value {
        Value::View(View::new([
            ("id", Value::Int(19)),
            ("cast_time", Value::Real(0.0)),
            ("cooldown", Value::Real(0.0)),
            ("hp_cost", Value::Int(0)),
            ("mp_cost", Value::Int(0)),
            ("item_count", Value::Int(1)),
            ("flight_speed", Value::Real(0.0)),
        ]))
    }

    #[test]
    fn t_sks_13_shared_reset_price_uses_a_last_winner_outside_the_war_zone() {
        let source = r#"
return {
    skill_reset_price = function(character)
        local war = if character.wars then character.wars[17] else nil
        if character.zone ~= 2 then return -1 end
        if war and war.state == "closed" and war.last_winner == character.nation then return 30 end
        return 75
    end,
}
"#;
        let chunks = vec![("profile/rules/shared.luau".to_owned(), source.to_owned())];
        let mut client = ScriptHost::load(
            &chunks,
            profile::engine_signatures().unwrap(),
            cs_script::HostOptions::default().with_side(Side::Client),
        )
        .unwrap();
        let server = skill_test_rules(source, ScriptConfig::default());
        // Zone 2 has no active war. The realm view still names the previous winner.
        let outside = skill_test_character(&[(
            "wars",
            Value::int_map([(
                17,
                Value::record([
                    ("state", Value::enum_name("closed")),
                    ("last_winner", Value::Int(1)),
                ]),
            )]),
        )]);
        let without_winner = skill_test_character(&[]);
        let invalid = skill_test_character(&[("zone", Value::Int(17))]);
        for (character, price) in [(outside, 30), (without_winner, 75), (invalid, 0)] {
            let args = [character];
            assert_eq!(
                client.call("skill_reset_price", &args).unwrap(),
                Value::Int(price)
            );
            assert_eq!(
                server.call_registered("skill_reset_price", &args).unwrap(),
                Some(Value::Int(price))
            );
        }
    }

    #[test]
    fn t_sks_13_client_rule_bridge_uses_its_own_inventory_and_form() {
        let mut client = ScriptHost::load(
            &[(
                "profile/rules/local.luau",
                r#"
return {
    skill_client_check = function(character, skill, target, point, stage)
        assert(skill.id == 19 and target == nil and point == nil and stage == "check")
        if character.form == 42 and character.carried_counts["9001"] == 8 then
            return {kind = "not_allowed"}
        end
        return {kind = "ok"}
    end,
}
"#,
            )],
            profile::engine_signatures().unwrap(),
            cs_script::HostOptions::default().with_side(Side::Client),
        )
        .unwrap();
        let local = skill_test_character(&[
            ("form", Value::Int(42)),
            ("carried_counts", Value::map([("9001", Value::Int(8))])),
        ]);
        let result = client
            .call(
                "skill_client_check",
                &[
                    local,
                    skill_test_row(),
                    Value::Nil,
                    Value::Nil,
                    Value::str("check"),
                ],
            )
            .unwrap();
        assert_eq!(result.field("kind"), Some(Value::enum_name("not_allowed")));
    }

    #[test]
    fn t_sks_13_arch_052_skill_rule_failures_fall_back_and_disable() {
        let rules = skill_test_rules(
            r#"
return {
    skill_reset_price = function(c)
        if c.level == 7 then
            while true do end
        end
        if c.level == 8 then
            return #string.rep("x", 64 * 1024 * 1024)
        end
        return 4
    end,
}
"#,
            ScriptConfig {
                budget: 500,
                memory_mb: 16,
                disable_after: 2,
                ..ScriptConfig::default()
            },
        );
        for level in [7, 8, 9] {
            let args = [skill_test_character(&[("level", Value::Int(level))])];
            assert_eq!(
                rules.call_registered("skill_reset_price", &args).unwrap(),
                Some(Value::Int(0))
            );
        }
        assert!(!rules.is_scripted("skill_reset_price"));
    }
}
