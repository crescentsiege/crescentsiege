use cs_proto::{
    QuestAction, QuestCode, QuestCounter, QuestResult, QuestReward, QuestRewardEntry, QuestRewardKind,
    QuestUpdateReason, ServerMessage,
};
use cs_storage::{ItemLogKind, QuestRecord, QuestStatus};
use toml::Table;

use super::{Work, state};
use crate::{
    data::quests::{Quest, Reward, Step},
    inventory::{
        AreaKind, ItemError, ItemOutcome, ItemPlayer, balance, check_weight, initial_item, log, take,
    },
    zone::events::{Audience, Effect, Flow, Program, Run, Trigger, boolean, integer, text, values},
};

pub(in crate::zone::events) fn condition(run: &Run<'_>, name: &str, op: &Table) -> bool {
    let record = integer::<u32>(op, "quest").and_then(|id| run.character.state.events.quests.get(&id));
    let range = super::super::conditions::range;
    if name == "completions" {
        return range(record.map_or(0, |record| record.completions), op, "min", "max");
    }
    let status = record.map_or("none", |record| record.status.name());
    values(op, "status").any(|entry| entry.as_str() == Some(status))
        && range(
            record.map_or(0, |record| u32::from(record.step)),
            op,
            "step_min",
            "step_max",
        )
}

impl Run<'_> {
    pub(in crate::zone::events) fn quest_work(&mut self, work: Work) -> Result<(), QuestCode> {
        match work {
            Work::Request {
                seq,
                action,
                quest,
                pick,
                session_required,
            } => {
                let allowed = self.player.alive() && !self.player.inventory.trading();
                let result = if !allowed && matches!(action, QuestAction::Start | QuestAction::Complete) {
                    Err(QuestCode::NotAllowed)
                } else {
                    match action {
                        QuestAction::Start => self.quest_start(quest, false, session_required, 0),
                        QuestAction::Check => self.quest_check(quest),
                        QuestAction::Complete => self.quest_complete(quest, pick, 0),
                        QuestAction::Abandon => self.quest_abandon(quest, 0),
                    }
                };
                self.quest_message(ServerMessage::QuestResult(QuestResult {
                    seq,
                    quest,
                    code: result.err().unwrap_or(QuestCode::Ok),
                    detail: None,
                }));
            }
            Work::Kill { template } => self.quest_kill(template),
            Work::Automatic => self.automatic_offer(),
            Work::Set { quest, status, step } => {
                self.quest_set(quest, status, step, QuestUpdateReason::Gm)?;
            }
            Work::Counter { quest, index, value } => {
                self.quest_counter(quest, index, Some(value), 0)?;
            }
        }
        Ok(())
    }

    pub(in crate::zone::events) fn quest_action(&mut self, name: &str, op: &Table, depth: usize) -> Flow {
        let Some(id) = integer(op, "quest") else {
            return Flow::Fail;
        };
        let result = match name {
            "quest_start" => self.quest_start(id, boolean(op, "force"), false, depth),
            "quest_set" => self.quest_set(
                id,
                text(op, "status").and_then(QuestStatus::parse),
                integer(op, "step"),
                QuestUpdateReason::Set,
            ),
            "quest_counter" => self.quest_counter(
                id,
                integer(op, "index").unwrap_or(u8::MAX),
                integer(op, "set"),
                integer(op, "add").unwrap_or_default(),
            ),
            "quest_complete" => {
                let pick = integer(op, "pick").or(match self.invocation.program {
                    Program::Event {
                        trigger: Trigger::Dialogue { pick },
                        ..
                    }
                    | Program::Quest(Work::Request { pick, .. }) => pick,
                    _ => None,
                });
                self.quest_complete(id, pick, depth)
            }
            "quest_abandon" => self.quest_abandon(id, depth),
            _ => return Flow::Fail,
        };
        if result.is_ok() { Flow::Next } else { Flow::Fail }
    }

    pub(super) fn quest_start(
        &mut self,
        id: u32,
        force: bool,
        session_required: bool,
        depth: usize,
    ) -> Result<(), QuestCode> {
        let quest = self.quest(id)?;
        let now = state::now(&self.zone.simulation);
        let variant =
            state::start_variant(&self.zone.simulation.data, &self.character, quest, id, force, now)?;
        if session_required
            && !quest.start_anywhere
            && !quest.givers.is_empty()
            && !self.quest_npc().is_some_and(|npc| {
                state::giver_matches(&self.zone.simulation.data, &self.character, quest, npc)
            })
        {
            return Err(QuestCode::TooFar);
        }
        let hook = quest.scripts.start;
        let records = &mut self.character.state.events.quests;
        let record = records
            .entry(id)
            .or_insert_with(|| state::blank(1, variant, QuestStatus::Active));
        *record = QuestRecord {
            completions: record.completions,
            completed_at: record.completed_at,
            started_at: Some(now),
            ..state::blank(1, variant, QuestStatus::Active)
        };
        let started = *record;
        let position = self.effects.len();
        self.quest_hook(hook, depth);
        let started = if let Some(record) = self.character.state.events.quests.get(&id).copied() {
            if record.step == started.step && record.variant == started.variant && record.status.in_progress()
            {
                self.evaluate(id, false);
                self.character
                    .state
                    .events
                    .quests
                    .get(&id)
                    .copied()
                    .unwrap_or(started)
            } else {
                started
            }
        } else {
            started
        };
        self.effects.insert(
            position,
            Effect::Message(
                Audience::SelfOnly,
                ServerMessage::QuestUpdate(state::update(id, started, QuestUpdateReason::Start, false)),
            ),
        );
        Ok(())
    }

    fn quest_check(&mut self, id: u32) -> Result<(), QuestCode> {
        let now = self.zone.protection_clock();
        let mut live = self.player.session.live();
        live.quest_checks
            .retain(|_, last| now.saturating_duration_since(*last).as_secs() < 1);
        if live.quest_checks.contains_key(&id) {
            return Ok(());
        }
        live.quest_checks.insert(id, now);
        drop(live);
        if self.evaluate(id, true) {
            Ok(())
        } else {
            Err(QuestCode::Requirements)
        }
    }

    fn quest_abandon(&mut self, id: u32, depth: usize) -> Result<(), QuestCode> {
        let quest = self.quest(id)?;
        let mut record = self.quest_record(id)?;
        if !record.status.in_progress() {
            return Err(QuestCode::WrongState);
        }
        if !quest.abandon {
            return Err(QuestCode::NotAllowed);
        }
        let hook = quest.scripts.abandon;
        let deleted = record.completions == 0;
        if deleted {
            self.character.state.events.quests.remove(&id);
        } else {
            record.status = QuestStatus::Done;
            self.character.state.events.quests.insert(id, record);
        }
        self.quest_update(id, record, QuestUpdateReason::Abandon, deleted);
        self.quest_hook(hook, depth);
        Ok(())
    }

    fn quest_set(
        &mut self,
        id: u32,
        status: Option<QuestStatus>,
        step: Option<u8>,
        reason: QuestUpdateReason,
    ) -> Result<(), QuestCode> {
        if status.is_none() {
            if let Some(record) = self.character.state.events.quests.remove(&id) {
                self.quest_update(id, record, reason, true);
            }
            return Ok(());
        }
        let quest = self.quest(id)?;
        let Some(status) = status else { return Ok(()) };
        let old = self.character.state.events.quests.get(&id).copied();
        if (old.is_none()
            && self.character.state.events.quests.len()
                >= self.zone.simulation.data.quests.config.max_records)
            || (!(1..=32).contains(&step.unwrap_or(1)))
        {
            return Err(QuestCode::TooMany);
        }
        let step = step.or(old.map(|record| record.step)).unwrap_or(1);
        let variant = old
            .filter(|record| record.step == step)
            .map(|record| record.variant)
            .or_else(|| state::variant(&self.zone.simulation.data, &self.character, quest, step, true))
            .unwrap_or_default();
        let mut record = old.unwrap_or_else(|| state::blank(step, variant, status));
        if (record.step, record.variant) != (step, variant) {
            record.counters = [0; 4];
        }
        record.step = step;
        record.variant = variant;
        record.status = status;
        if self.zone.simulation.data.quests.config.offer_requires == Some((id, QuestStatus::Done))
            && status == QuestStatus::Done
            && old.is_none_or(|record| record.status != QuestStatus::Done)
        {
            self.quest_offers += 1;
        }
        self.character.state.events.quests.insert(id, record);
        self.evaluate(id, false);
        if let Some(record) = self.character.state.events.quests.get(&id).copied() {
            self.quest_update(id, record, reason, false);
        }
        Ok(())
    }

    fn quest_counter(&mut self, id: u32, index: u8, set: Option<u32>, add: u32) -> Result<(), QuestCode> {
        let quest = self.quest(id)?;
        let mut record = self.quest_record(id)?;
        if !record.status.in_progress() {
            return Err(QuestCode::WrongState);
        }
        let index_usize = usize::from(index);
        let max = quest
            .step(record.step, record.variant)
            .and_then(|step| step.kills.get(index_usize))
            .map_or(0, |kill| kill.count);
        let counter = record
            .counters
            .get_mut(index_usize)
            .ok_or(QuestCode::NotAllowed)?;
        let value = set.unwrap_or_else(|| counter.saturating_add(add)).min(max);
        if *counter != value {
            *counter = value;
            self.character.state.events.quests.insert(id, record);
            self.quest_message(ServerMessage::QuestCounter(QuestCounter {
                quest: id,
                index,
                value,
            }));
            self.evaluate(id, true);
        }
        Ok(())
    }

    fn quest_kill(&mut self, template: u32) {
        let mut changes = Vec::new();
        state::kill_progress(
            &self.zone.simulation.data,
            &self.zone.simulation.inventory,
            &self.places,
            self.character.state.money,
            &mut self.character.state.events.quests,
            template,
            |message| changes.push(message),
        );
        for message in changes {
            self.quest_message(message);
        }
    }

    fn quest_complete(&mut self, id: u32, pick: Option<u8>, depth: usize) -> Result<(), QuestCode> {
        let mut record = self.quest_record(id)?;
        let zone = self.zone;
        let quest = zone
            .simulation
            .data
            .quests
            .entries
            .get(&id)
            .ok_or(QuestCode::NotAllowed)?;
        let step = quest
            .step(record.step, record.variant)
            .ok_or(QuestCode::WrongState)?;
        if record.status != QuestStatus::Ready && (record.status != QuestStatus::Active || step.auto_ready) {
            return Err(QuestCode::WrongState);
        }
        if !state::met(
            &zone.simulation.inventory,
            &self.places,
            self.character.state.money,
            step,
            &record,
        ) {
            return Err(QuestCode::Requirements);
        }
        if !self.completion_npc(step) {
            return Err(QuestCode::TooFar);
        }
        if step.rewards.iter().any(|reward| reward.pick)
            && !pick
                .and_then(|index| step.rewards.get(usize::from(index)))
                .is_some_and(|reward| reward.pick)
        {
            return Err(QuestCode::Choose);
        }
        let next = quest
            .steps
            .range((std::ops::Bound::Excluded(record.step), std::ops::Bound::Unbounded))
            .next()
            .map(|(&step, _)| {
                state::variant(&zone.simulation.data, &self.character, quest, step, false)
                    .map(|variant| (step, variant))
                    .ok_or(QuestCode::Class)
            })
            .transpose()?;
        let previous = self.character.state.inventory.clone();
        let old_money = self.character.state.money;
        let rewards = self.quest_payment(step, pick).map_err(payment_error)?;
        let reason = if let Some((step, variant)) = next {
            record.status = QuestStatus::Active;
            record.step = step;
            record.variant = variant;
            record.counters = [0; 4];
            QuestUpdateReason::Step
        } else {
            record.status = QuestStatus::Done;
            record.completions = record.completions.saturating_add(1);
            record.completed_at = Some(state::now(&self.zone.simulation));
            self.quest_offers += 1;
            QuestUpdateReason::Complete
        };
        self.character.state.events.quests.insert(id, record);
        self.evaluate(id, false);
        if let Some(record) = self.character.state.events.quests.get(&id).copied() {
            self.quest_update(id, record, reason, false);
        }
        self.quest_message(ServerMessage::QuestReward(QuestReward { quest: id, rewards }));
        self.quest_inventory = true;
        self.recheck_quest_inventory(&previous, old_money);
        self.quest_hook(quest.scripts.complete, depth);
        Ok(())
    }

    fn quest_payment(&mut self, step: &Step, pick: Option<u8>) -> ItemOutcome<Vec<QuestRewardEntry>> {
        let zone = self.zone;
        let profile = &zone.simulation.inventory;
        let mut money = self.character.state.money;
        let mut places = self.places.clone();
        let mut logs = Vec::new();
        let now = zone.simulation.quest_time();
        let entry =
            |item, money, received| log(&self.character, ItemLogKind::Quest, item, money, received, now);
        for need in step.needs.iter().filter(|need| need.consume) {
            let Some(item) = need.item else {
                money = money.checked_sub(need.count).ok_or(ItemError::Funds)?;
                logs.push(entry(None, need.count, false));
                continue;
            };
            let mut remaining = need.count;
            for bag in [true, false] {
                for (&place, _) in self.places.iter().rev().filter(|(place, slot)| {
                    slot.item == item
                        && profile
                            .areas
                            .get(&place.area)
                            .is_some_and(|area| area.kind.carried() && (area.kind == AreaKind::Bag) == bag)
                }) {
                    if remaining == 0 {
                        break;
                    }
                    if self.player.inventory.place_locked(place) || !profile.exists(place, &places, false) {
                        continue;
                    }
                    let Some(slot) = places.get(&place) else { continue };
                    let count = u32::try_from(remaining.min(u64::from(slot.count))).unwrap_or(slot.count);
                    if count == slot.count && !profile.can_remove(place, &places) {
                        continue;
                    }
                    let serial = slot.serial;
                    let removed = take(&mut places, place, serial, count)?;
                    remaining -= u64::from(removed.count);
                    logs.push(entry(Some(removed), 0, false));
                }
            }
            if remaining != 0 {
                return Err(ItemError::Requirements);
            }
        }
        let mut rewards = Vec::new();
        let mut national_points = Vec::new();
        for (_, reward) in step
            .rewards
            .iter()
            .enumerate()
            .filter(|(index, reward)| !reward.pick || pick.map(usize::from) == Some(*index))
        {
            let count = self.reward_amount(reward);
            if count != 0 {
                match reward.kind {
                    QuestRewardKind::Item => {
                        let view = profile
                            .catalog
                            .resolve(reward.item)
                            .ok_or(ItemError::NotAllowed)?;
                        let template = initial_item(view, u64::try_from(now).unwrap_or_default());
                        let input = ItemPlayer {
                            familiar: None,
                            character: &self.character,
                            rule_view: self.character_view(),
                            rules: Some(&zone.rules),
                        };
                        let next = profile.put(
                            &places,
                            &template,
                            u32::try_from(count).map_err(|_| ItemError::Space)?,
                            &input,
                            |count| {
                                let serials =
                                    zone.simulation.serials.get(&zone.world).ok_or(ItemError::Other)?;
                                serials.refill(&zone.simulation.storage, zone.world);
                                serials.allocate(zone.world, count)
                            },
                        )?;
                        for (&place, slot) in &next {
                            let added = slot
                                .count
                                .saturating_sub(places.get(&place).map_or(0, |old| old.count));
                            if added != 0 {
                                if self.player.inventory.place_locked(place) {
                                    return Err(ItemError::Busy);
                                }
                                let mut slot = slot.clone();
                                slot.count = added;
                                logs.push(entry(Some(slot), 0, true));
                            }
                        }
                        places = next;
                    }
                    QuestRewardKind::Money => {
                        money = balance(money, i128::from(count), profile.money_max)?;
                        logs.push(entry(None, count, true));
                    }
                    QuestRewardKind::NationalPoints => {
                        national_points.push(national_points_delta(count).ok_or(ItemError::Other)?);
                    }
                    _ => {}
                }
            }
            rewards.push(QuestRewardEntry {
                kind: reward.kind,
                item: reward.item,
                count,
            });
        }
        if money < self.player.inventory.reserved_money() {
            return Err(ItemError::Funds);
        }
        check_weight(profile.weight(&places, false), self.capacity())?;
        self.places = places;
        self.character.state.money = money;
        self.item_log.extend(logs);
        if !national_points.is_empty() {
            // NQS-047: WAR-042 on the run's own standing, stored by the completion's event commit.
            zone.simulation.wars.apply_quest_points(
                zone.world,
                &mut self.character.state.standing,
                &national_points,
            );
            self.national_points.extend(national_points);
        }
        self.refresh_items();
        for reward in &rewards {
            let points = i64::try_from(reward.count).unwrap_or(i64::MAX);
            match reward.kind {
                QuestRewardKind::Experience => self.experience(reward.count),
                QuestRewardKind::StatPoints => self.points(points, 0),
                QuestRewardKind::SkillPoints => self.points(0, points),
                _ => {}
            }
        }
        Ok(rewards)
    }

    fn reward_amount(&self, reward: &Reward) -> u64 {
        u64::try_from(reward.count).unwrap_or_else(|_| {
            self.zone
                .rules
                .call_override(
                    "quest_reward_amount",
                    &[
                        self.character_rule_view().into_value(),
                        cs_script::Value::enum_name(reward.name()),
                        cs_script::Value::Int(reward.count),
                    ],
                )
                .and_then(|value| value.as_int())
                .and_then(|value| u64::try_from(value).ok())
                .unwrap_or_default()
        })
    }

    fn completion_npc(&self, step: &Step) -> bool {
        !self.zone.simulation.data.quests.config.complete_needs_npc
            || step.npc.is_none_or(|template| self.quest_npc() == Some(template))
    }

    fn quest_npc(&self) -> Option<u32> {
        let npc = self.invocation.npc?;
        (self.player.dialogue.npc == Some(npc) && self.zone.npc_in_range(self.player, npc))
            .then(|| self.zone.npcs.entities.get(&npc).map(|npc| npc.template))
            .flatten()
    }

    fn quest(&self, id: u32) -> Result<&Quest, QuestCode> {
        self.zone
            .simulation
            .data
            .quests
            .entries
            .get(&id)
            .ok_or(QuestCode::NotAllowed)
    }

    fn quest_record(&self, id: u32) -> Result<QuestRecord, QuestCode> {
        self.character
            .state
            .events
            .quests
            .get(&id)
            .copied()
            .ok_or(QuestCode::WrongState)
    }

    fn evaluate(&mut self, id: u32, send: bool) -> bool {
        let Ok(mut record) = self.quest_record(id) else {
            return false;
        };
        let Some(step) = self
            .quest(id)
            .ok()
            .and_then(|quest| quest.step(record.step, record.variant))
        else {
            return false;
        };
        if !record.status.in_progress() {
            return false;
        }
        let profile = &self.zone.simulation.inventory;
        let money = self.character.state.money;
        let met = state::met(profile, &self.places, money, step, &record);
        if let Some(reason) = state::readiness(profile, &self.places, money, step, &mut record) {
            self.character.state.events.quests.insert(id, record);
            if send {
                self.quest_update(id, record, reason, false);
            }
        }
        met
    }

    fn quest_hook(&mut self, hook: Option<u32>, depth: usize) {
        if let Some(event) = hook {
            self.event(event, depth + 1);
        }
    }

    pub(in crate::zone::events) fn recheck_quest_inventory(
        &mut self,
        previous: &[cs_storage::InventorySlot],
        old_money: u64,
    ) {
        for update in state::inventory_readiness(
            &self.zone.simulation.data,
            &self.zone.simulation.inventory,
            previous,
            old_money,
            &self.places,
            self.character.state.money,
            &mut self.character.state.events.quests,
        ) {
            self.quest_message(ServerMessage::QuestUpdate(update));
        }
    }

    pub(in crate::zone::events) fn quest_message(&mut self, message: ServerMessage) {
        self.effects.push(Effect::Message(Audience::SelfOnly, message));
    }

    fn quest_update(&mut self, id: u32, record: QuestRecord, reason: QuestUpdateReason, deleted: bool) {
        self.quest_message(ServerMessage::QuestUpdate(state::update(
            id, record, reason, deleted,
        )));
    }
}

/// WAR-042 applies an `i32` delta per entry. Q: a `national_points` reward above `i32::MAX` (only reachable
/// through `quest_reward_amount`) refuses the completion with `failed` rather than being cut to fit.
fn national_points_delta(count: u64) -> Option<i32> {
    i32::try_from(count).ok()
}

fn payment_error(error: ItemError) -> QuestCode {
    match error {
        ItemError::Heavy => QuestCode::TooHeavy,
        ItemError::Space | ItemError::Stack => QuestCode::NoSpace,
        ItemError::MoneyLimit => QuestCode::MoneyLimit,
        ItemError::Funds | ItemError::Requirements => QuestCode::Requirements,
        _ => QuestCode::Failed,
    }
}
