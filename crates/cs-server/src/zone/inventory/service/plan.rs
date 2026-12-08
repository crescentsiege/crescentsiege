use cs_profile::items::condition::Context;
use cs_proto::{ItemCode, ServiceAction, ServiceItem, ServiceResult};
use cs_script::Value;
use cs_storage::{
    Character, ItemHoldings, ItemInstance, ItemLogEntry, ItemLogKind, ItemParty, ItemPlace, ItemTransfer,
};

use crate::inventory::services::{Branch, FamiliarAction, Service, Target};
use crate::inventory::{
    InventoryProfile, ItemError, ItemOutcome, ItemPlayer, Places, check_weight, column, initial_item,
    into_slots, log, take, wire_item, wire_place,
};
use crate::login::now;
use crate::zone::ground::GrantContext;
use crate::zone::npc::Npc;
use crate::zone::rules::item_rule;

use super::{CurrencyPayment, Refusal, Request, Selected, Staged, Zone};

pub(super) struct Input<'a, T> {
    pub(super) before: &'a Places,
    pub(super) staged: &'a [Staged<'a, T>],
    pub(super) profile: &'a InventoryProfile,
    pub(super) context: &'a ItemPlayer<'a>,
    pub(super) service: &'a Service,
    pub(super) request: &'a Request,
    pub(super) selected: Selected<'a>,
    pub(super) npc: Option<&'a Npc>,
    pub(super) capacity: u32,
}

struct BranchPlan {
    places: Places,
    result: Option<ItemPlace>,
    audit: Vec<(Option<ItemPlace>, ItemLogEntry)>,
    familiar: Option<cs_storage::FamiliarWrite>,
}

pub(super) type Commit = (
    ItemTransfer,
    Option<CurrencyPayment>,
    Option<cs_storage::FamiliarWrite>,
);

impl Zone {
    pub(super) fn plan_service(
        &self,
        input: Input<'_, impl Context>,
        reply: &mut ServiceResult,
    ) -> Result<Option<Commit>, Refusal> {
        let recipe = input.selected.recipe;
        let preview = input.request.action == ServiceAction::Preview;
        let character = input.context.character;
        let (money, stats) = if preview {
            (character.state.money, None)
        } else {
            input.payment()?
        };
        if preview && recipe.success.grant_table.is_some() {
            return Err(ItemCode::Unavailable.into());
        }
        let time = now();
        let mut plan = input.prepare(self, &recipe.success, time)?;
        if preview {
            reply.outcome = recipe.success.outcome;
            reply.result = plan.result.and_then(|place| plan.item_result(place, true));
            return Ok(None);
        }
        let failure = input.prepare(self, &recipe.failure, time)?;

        // Test both branches on private inventory plans before the outcome consumes randomness.
        for (branch, plan) in [(&recipe.success, &plan), (&recipe.failure, &failure)] {
            if let Some(table) = branch.grant_table {
                let drops = &self.simulation.rule_source.drops;
                let scripted_products =
                    if self.rules.is_scripted("produce_item") && drops.uses_production(table) {
                        Some(
                            input
                                .profile
                                .services
                                .scripted_products
                                .as_deref()
                                .ok_or(ItemCode::Unavailable)?,
                        )
                    } else {
                        None
                    };
                drops.plan_grants(
                    table,
                    GrantContext {
                        level: input.npc.map_or(character.state.level, |npc| npc.level),
                        nation: character.nation,
                        scripted_products,
                    },
                    plan.places.clone(),
                    |places, number, count| {
                        if number != 0 && count != 0 {
                            input.place_grant(places, number, count, time)?;
                            check_weight(input.profile.weight(places, false), input.capacity)?;
                        }
                        Ok(())
                    },
                )?;
            }
        }

        let args = [
            input.service.view.clone(),
            recipe.view.clone(),
            Value::List(
                input
                    .staged
                    .iter()
                    .map(|entry| {
                        let view = input
                            .profile
                            .catalog
                            .resolve(entry.item.item)
                            .ok_or(ItemCode::Unavailable)?;
                        let mut item = entry.item.clone();
                        item.count = entry.input.count;
                        Ok(Value::record([
                            ("role", Value::Int(entry.input.role.into())),
                            ("item", input.profile.item_view(view, &item)),
                        ]))
                    })
                    .collect::<Result<_, ItemCode>>()?,
            ),
            input.context.rule_view.clone(),
            Value::Rng(self.service_rng.clone()),
        ];
        let success = item_rule(Some(&self.rules), "service_outcome", &args)
            .and_then(|result| result.field("success"))
            .ok_or(ItemCode::Other)?
            == Value::Bool(true);
        let branch = if success {
            &recipe.success
        } else {
            plan = failure;
            &recipe.failure
        };
        if let Some(table) = branch.grant_table {
            self.roll_service_grant(&input, table, &mut plan, time)?;
        }
        let created = plan.places.values().filter(|item| item.serial == 0).count();
        if created > 0 {
            let serials = self.simulation.serials.get(&self.world).ok_or(ItemError::Other)?;
            serials.refill(&self.simulation.storage, self.world);
            let mut serials = serials.allocate(self.world, created)?.into_iter();
            for item in plan.places.values_mut().filter(|item| item.serial == 0) {
                item.serial = serials.next().ok_or(ItemError::Other)?;
            }
        }
        if recipe.cost > 0 || plan.audit.is_empty() {
            let coins = if input.service.currency == 0 {
                recipe.cost
            } else {
                0
            };
            plan.audit.push((
                None,
                service_log(character, input.request.service, None, coins, false, time),
            ));
        }
        reply.outcome = branch.outcome;
        reply.result = plan.result.and_then(|place| plan.item_result(place, false));
        let familiar = plan.familiar.take().map(|mut change| {
            if let Some(item) = plan.result.and_then(|place| plan.places.get(&place)) {
                change.record.serial = item.serial;
            }
            change
        });
        let audit = plan
            .audit
            .into_iter()
            .map(|(place, mut row)| {
                if let Some(item) = row.item.as_mut()
                    && item.serial == 0
                {
                    item.serial = place
                        .and_then(|pos| plan.places.get(&pos))
                        .map_or(0, |item| item.serial);
                }
                row
            })
            .collect();
        let transfer = ItemTransfer {
            quests: Default::default(),
            characters: vec![(
                character.id,
                ItemHoldings {
                    slots: into_slots(plan.places),
                    money,
                    revision: character.state.item_revision,
                },
            )],
            storage: None,
            log: audit,
        };
        Ok(Some((transfer, stats, familiar)))
    }

    fn roll_service_grant(
        &self,
        input: &Input<'_, impl Context>,
        table: u32,
        plan: &mut BranchPlan,
        time: i64,
    ) -> ItemOutcome<()> {
        let drops = &self.simulation.rule_source.drops;
        let character = input.context.character;
        let mut result = Ok(());
        let before_grant = plan.audit.len();
        let npc_view = input.npc.and_then(|npc| self.entity_view(npc.id).ok().flatten());
        let owner = Value::record([
            ("kind", Value::enum_name("character")),
            ("id", Value::Str(character.id.0.to_string())),
            ("representative", Value::Str(character.id.0.to_string())),
            ("nation", Value::Int(character.nation.into())),
        ]);
        drops.roll(
            table,
            1.0,
            &self.service_rng,
            |code| {
                item_rule(
                    Some(&self.rules),
                    "produce_item",
                    &[
                        Value::Int(code.into()),
                        npc_view.as_ref()?.value(),
                        owner.clone(),
                        Value::Rng(self.service_rng.clone()),
                    ],
                )
                .and_then(|item| u32::try_from(item.as_int()?).ok())
            },
            |number, count| {
                if result.is_ok() {
                    result = plan.add_grant(input, number, count, time);
                }
            },
        );
        result?;
        if plan.audit.len() != before_grant {
            check_weight(input.profile.weight(&plan.places, false), input.capacity)?;
        }
        Ok(())
    }
}

impl<T: Context> Input<'_, T> {
    fn payment(&self) -> Result<(u64, Option<CurrencyPayment>), ItemCode> {
        let state = &self.context.character.state;
        let cost = self.selected.recipe.cost;
        if self.service.currency == 0 {
            let money = state.money.checked_sub(cost).ok_or(ItemCode::NotEnoughMoney)?;
            return Ok((money, None));
        }
        if cost == 0 {
            return Ok((state.money, None));
        }
        let (stat, cost, stored) = self
            .profile
            .pay_currency(self.service.currency, &state.stats, cost)?;
        Ok((state.money, Some(CurrencyPayment { stat, cost, stored })))
    }

    fn prepare(&self, zone: &Zone, branch: &Branch, time: i64) -> Result<BranchPlan, Refusal> {
        let character = self.context.character;
        let service = self.request.service;
        let mut plan = BranchPlan {
            places: self.before.clone(),
            result: None,
            audit: Vec::new(),
            familiar: None,
        };
        let mut targets = self.staged.iter().filter(|entry| entry.input.role == 0);
        let target = targets.next();
        let hatch = branch.familiar == FamiliarAction::Hatch;
        let familiar = if branch.familiar == FamiliarAction::None {
            None
        } else {
            let target = target.ok_or(ItemCode::Requirements)?;
            let owner = zone.resident_in_zone(character.id).ok_or(ItemCode::Stale)?;
            let owner_id = owner.spawn.id;
            let view = self
                .profile
                .catalog
                .resolve(target.item.item)
                .ok_or(ItemCode::Unavailable)?;
            let role = view.get("familiar");
            let change = match branch.familiar {
                FamiliarAction::Hatch => {
                    let bad_kind = Refusal(ItemCode::Unavailable, Some("familiars.cannot_hatch"));
                    if !matches!(role, Some(cs_world::items::ItemValue::Enum { name: "egg", .. })) {
                        return Err(bad_kind);
                    }
                    let kind =
                        u16::try_from(column(view, "familiar_kind")).map_err(|_| ItemCode::Unavailable)?;
                    let number = zone
                        .familiar_kind_item(kind)
                        .ok_or(Refusal(ItemCode::Unavailable, Some("familiars.cannot_hatch")))?;
                    let name = zone
                        .familiar_name(owner_id, &self.request.text)
                        .map_err(|detail| Refusal(ItemCode::Requirements, Some(detail)))?;
                    if zone.familiar_limit_reached(owner) {
                        return Err(Refusal(ItemCode::NotAllowed, Some("familiars.limit")));
                    }
                    let mut item = initial_item(
                        self.profile
                            .catalog
                            .resolve(number)
                            .ok_or(ItemCode::Unavailable)?,
                        time as u64,
                    );
                    if let Some(state) = branch.set_state {
                        item.state = state;
                    }
                    let egg = take(&mut plan.places, target.place, target.item.serial, 1)?;
                    plan.audit
                        .push((None, service_log(character, service, Some(egg), 0, false, time)));
                    if plan.places.contains_key(&target.place) {
                        plan.put(self, &item, 1, time)?;
                    } else {
                        plan.audit.push((
                            Some(target.place),
                            service_log(character, service, Some(item.clone()), 0, true, time),
                        ));
                        plan.places.insert(target.place, item);
                        plan.result = Some(target.place);
                    }
                    check_weight(
                        self.profile
                            .weight(&plan.places, self.context.familiar.is_some_and(|f| f.summoned())),
                        self.capacity,
                    )?;
                    zone.make_familiar_record(character.id, kind, name)
                        .ok_or(ItemCode::Unavailable)?
                }
                FamiliarAction::Rename | FamiliarAction::Transform => {
                    let mut record = owner
                        .familiar
                        .records
                        .get(&target.item.serial)
                        .cloned()
                        .ok_or(ItemCode::Requirements)?;
                    let mut unique_name = false;
                    if branch.familiar == FamiliarAction::Rename {
                        record.name = zone
                            .familiar_name(owner_id, &self.request.text)
                            .map_err(|detail| Refusal(ItemCode::Requirements, Some(detail)))?;
                        record.name_key = cs_storage::fold_name(&record.name);
                        unique_name = zone.familiar_name_is_unique();
                        plan.result = Some(target.place);
                    } else if let Target::ChangeTo(number) = branch.target {
                        let view = self
                            .profile
                            .catalog
                            .resolve(number)
                            .ok_or(ItemCode::Unavailable)?;
                        record.kind = u16::try_from(column(view, "familiar_kind"))
                            .map_err(|_| ItemCode::Unavailable)?;
                    }
                    cs_storage::FamiliarWrite {
                        record,
                        unique_name,
                        places: None,
                    }
                }
                FamiliarAction::None => return Err(ItemCode::Other.into()),
            };
            Some(change)
        };
        plan.familiar = familiar;
        let modifies = !hatch && (branch.target != Target::Keep || branch.set_state.is_some());
        let mut replacement = None;
        if modifies {
            let target = target
                .filter(|_| targets.next().is_none())
                .ok_or(ItemCode::NotAllowed)?;
            if branch.target != Target::Remove {
                if branch.consume.contains(&0) {
                    return Err(ItemCode::NotAllowed.into());
                }
                let mut item = target.item.clone();
                item.count = target.input.count;
                item.item = match branch.target {
                    Target::Keep => item.item,
                    Target::ChangeTo(number) => number,
                    Target::ChangeBy(delta) => {
                        item.item.checked_add_signed(delta).ok_or(ItemCode::Unavailable)?
                    }
                    Target::Remove => return Err(ItemCode::Other.into()),
                };
                if let Some(state) = branch.set_state {
                    item.state = state;
                }
                if branch.target != Target::Keep {
                    let changed = self
                        .profile
                        .catalog
                        .resolve(item.item)
                        .ok_or(ItemCode::Unavailable)?;
                    let maximum = column(changed, "durability_max");
                    item.durability = if branch.full_durability {
                        maximum
                    } else {
                        item.durability.min(maximum)
                    };
                }
                replacement = Some(item);
            }
        }
        for entry in self.staged {
            if hatch && entry.input.role == 0 {
                continue;
            }
            if branch.consume.contains(&entry.input.role) || (modifies && entry.input.role == 0) {
                let item = take(
                    &mut plan.places,
                    entry.place,
                    entry.item.serial,
                    entry.input.count,
                )?;
                plan.audit
                    .push((None, service_log(character, service, Some(item), 0, false, time)));
            }
        }
        if let Some((mut item, target)) = replacement.zip(target) {
            let view = self
                .profile
                .catalog
                .resolve(item.item)
                .ok_or(ItemCode::Unavailable)?;
            if target.item.count == item.count && item.count <= column(view, "stack_max").max(1) {
                if !self
                    .profile
                    .accepts(target.place, &item, &plan.places, self.context)
                {
                    return Err(ItemCode::NotAllowed.into());
                }
                plan.audit.push((
                    Some(target.place),
                    service_log(character, service, Some(item.clone()), 0, true, time),
                ));
                plan.places.insert(target.place, item);
                plan.result = Some(target.place);
            } else {
                item.serial = 0;
                plan.put(self, &item, item.count, time)?;
            }
        }
        // A service can consume or replace the item enabling an extra bag in the same plan.
        if plan.places.keys().any(|place| {
            self.profile.exists(*place, self.before, false)
                && !self.profile.exists(*place, &plan.places, false)
        }) {
            return Err(ItemCode::NotAllowed.into());
        }
        Ok(plan)
    }

    fn place_grant(&self, places: &mut Places, item: u32, count: u32, time: i64) -> ItemOutcome<()> {
        if count != 0 && item != 0 {
            let view = self
                .profile
                .catalog
                .resolve(item)
                .ok_or(ItemError::Refused(ItemCode::Unavailable))?;
            let template = initial_item(view, u64::try_from(time).unwrap_or_default());
            *places = self.put(places, &template, count)?;
        }
        Ok(())
    }

    fn put(&self, places: &Places, template: &ItemInstance, count: u32) -> ItemOutcome<Places> {
        self.profile
            .put(places, template, count, self.context, |slots| Ok(vec![0; slots]))
    }
}

impl BranchPlan {
    fn item_result(&self, place: ItemPlace, preview: bool) -> Option<ServiceItem> {
        let item = self.places.get(&place)?;
        Some(ServiceItem {
            pos: (!preview).then(|| wire_place(place)),
            inst: wire_item(item),
        })
    }

    fn add_grant(
        &mut self,
        input: &Input<'_, impl Context>,
        number: u32,
        count: u32,
        time: i64,
    ) -> ItemOutcome<()> {
        if count != 0 && number != 0 {
            let view = input
                .profile
                .catalog
                .resolve(number)
                .ok_or(ItemError::Refused(ItemCode::Unavailable))?;
            self.put(
                input,
                &initial_item(view, u64::try_from(time).unwrap_or_default()),
                count,
                time,
            )?;
        }
        Ok(())
    }

    fn put(
        &mut self,
        input: &Input<'_, impl Context>,
        template: &ItemInstance,
        count: u32,
        time: i64,
    ) -> ItemOutcome<()> {
        let places = input.put(&self.places, template, count)?;
        for (&place, item) in &places {
            let existing = self.places.get(&place).map_or(0, |item| item.count);
            let delta = item.count.saturating_sub(existing);
            if delta != 0 {
                let mut added = item.clone();
                added.count = delta;
                self.audit.push((
                    Some(place),
                    service_log(
                        input.context.character,
                        input.request.service,
                        Some(added),
                        0,
                        true,
                        time,
                    ),
                ));
                self.result.get_or_insert(place);
            }
        }
        self.places = places;
        Ok(())
    }
}

fn service_log(
    character: &Character,
    service: u16,
    item: Option<ItemInstance>,
    money: u64,
    incoming: bool,
    time: i64,
) -> ItemLogEntry {
    let kind = if incoming {
        ItemLogKind::ServiceOut
    } else {
        ItemLogKind::ServiceIn
    };
    let mut entry = log(character, kind, item, money, incoming, time);
    if incoming {
        entry.from = Some(ItemParty::Service(service));
    } else {
        entry.to = Some(ItemParty::Service(service));
    }
    entry
}
