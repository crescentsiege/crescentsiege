//! NQS-020–026 event evaluation. Each run stages its changes and effects in order.

pub(super) mod actions;
mod conditions;
mod dialogue;
mod extensions;
pub(super) mod quests;
mod recommend;
mod world;

use std::{
    collections::{BTreeMap, VecDeque},
    time::Duration,
};

use cs_proto::{EntityId, InventoryReason, Notice, Role, ServerMessage, SkillPointsReason};
use cs_storage::{Character, EventCommit, EventLog, ItemLogEntry, ReplyError, StorageReply};
use toml::{Table, Value};

use super::{Placement, Resident, Zone, party_award::LevelGain, rules::PlayerRuleStats};
use crate::inventory::{Places, from_slots, into_slots};

pub(super) use dialogue::{Answer, Dialogue};
pub(super) use recommend::recommend_output;

#[derive(Clone, Copy, Debug)]
pub(super) enum Trigger {
    Talk,
    Menu,
    Dialogue { pick: Option<u8> },
    Prompt,
    Object,
    Area,
    Login,
    Level,
    Gm,
}

/// One external trigger. Nested run and fallback calls share its step budget and transaction.
pub(super) struct Invocation {
    npc: Option<EntityId>,
    program: Program,
    answer: Answer,
    gm_reply: Option<QuestGmReply>,
    result: Option<EventReply>,
}

enum Program {
    Event { id: u32, trigger: Trigger },
    Quest(quests::Work),
    Recommend(recommend::Recommendation),
}

pub(super) type EventReply = tokio::sync::oneshot::Sender<Result<&'static str, &'static str>>;

impl Invocation {
    fn event(&self) -> Option<u32> {
        match self.program {
            Program::Event { id, .. } => Some(id),
            Program::Quest(_) | Program::Recommend(_) => None,
        }
    }

    fn finish(self, result: Result<&'static str, &'static str>) {
        if let Some(reply) = self.result {
            let _ = reply.send(result);
        }
    }
}

type QuestGmReply = tokio::sync::oneshot::Sender<Result<Vec<String>, super::ZoneError>>;

struct Run<'a> {
    zone: &'a Zone,
    player: &'a Resident,
    invocation: &'a Invocation,
    character: Character,
    places: Places,
    stats: cs_proto::SelfStats,
    rule_stats: PlayerRuleStats,
    world_vars: BTreeMap<String, i64>,
    world_changes: BTreeMap<String, (Option<i64>, i64)>,
    item_log: Vec<ItemLogEntry>,
    script_log: Vec<EventLog>,
    effects: Vec<Effect>,
    steps: usize,
    exceeded: Option<Limit>,
    bound_events: Vec<u32>,
    quest_inventory: bool,
    quest_offers: usize,
    /// NQS-042 `national_points` deltas already applied to `character` as WAR-042 (NQS-047, Q-1498).
    national_points: Vec<i32>,
    /// The levels the run's experience reached, for NQS-071 once installed.
    level_gains: Vec<LevelGain>,
}

pub(super) enum Effect {
    Dialogue(cs_proto::NpcDialog, Vec<dialogue::Choice>),
    Prompt(cs_proto::NpcPrompt, u32),
    Message(Audience, ServerMessage),
    /// `EntityAction` with a numbered action on an entity (the `action` action).
    Entity(EntityId, u16),
    /// The `effect` action's event, by name, on an entity (FXR-098, Q-1714).
    Event(EntityId, String),
    /// An NPC window; `None` only for `class_change`, which opens without an NPC (Q-1527).
    Open(Option<EntityId>, Window, u32),
    Fortune(Option<EntityId>),
    Place(Placement, Option<std::sync::Arc<crate::war::Place>>),
}

#[derive(Clone, Copy)]
pub(super) enum Window {
    Shop,
    Repair,
    Storage,
    Service,
    Menu,
    ClassChange,
    WarpList,
    Quests,
}

#[derive(Clone, Copy)]
pub(super) enum Audience {
    SelfOnly,
    Player(EntityId),
    Zone,
    Nation,
    Party,
    World,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Limit {
    Depth,
    Steps,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Flow {
    Next,
    Stop,
    Fail,
}

pub(super) struct Pending {
    pub(super) experience: Vec<super::progression::ExperienceAward>,
    invocation: Invocation,
    outcome: &'static str,
    class: u16,
    state: cs_storage::CharacterState,
    vitals_changed: bool,
    quest_inventory: bool,
    quest_offers: usize,
    /// The committed `national_points` deltas, for WAR-042's war tally.
    national_points: Vec<i32>,
    level_gains: Vec<LevelGain>,
    world_changes: BTreeMap<String, (Option<i64>, i64)>,
    effects: Vec<Effect>,
    write: Write,
}

/// The event commit's result. With a WAR-074 clan share in the commit, the share is finished by a task
/// that awaits the write (`QuestShare::finish_with`), and the result arrives through it.
enum Write {
    Storage(StorageReply<()>),
    Shared(tokio::sync::oneshot::Receiver<Result<(), ReplyError>>),
}

impl Write {
    fn try_recv(&mut self) -> Result<Option<()>, ReplyError> {
        match self {
            Self::Storage(reply) => reply.try_recv(),
            Self::Shared(receiver) => match receiver.try_recv() {
                Ok(result) => result.map(Some),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty) => Ok(None),
                Err(tokio::sync::oneshot::error::TryRecvError::Closed) => Err(ReplyError::Canceled),
            },
        }
    }
}

impl Zone {
    pub(super) fn start_event(
        &mut self,
        entity: EntityId,
        npc: Option<EntityId>,
        event: u32,
        trigger: Trigger,
    ) {
        self.start_event_with_reply(entity, npc, event, trigger, None);
    }

    pub(super) fn start_event_with_reply(
        &mut self,
        entity: EntityId,
        npc: Option<EntityId>,
        event: u32,
        trigger: Trigger,
        result: Option<EventReply>,
    ) {
        let refuse = |reply: Option<EventReply>, error| {
            if let Some(reply) = reply {
                let _ = reply.send(Err(error));
            }
        };
        let now = self.protection_clock();
        let Some(player) = self
            .residents
            .get(&entity)
            .filter(|player| player.alive() && !player.frozen)
        else {
            refuse(result, "character is unavailable");
            return;
        };
        let answer = {
            let mut live = player.session.live();
            while live
                .event_runs
                .front()
                .is_some_and(|&time| now.saturating_duration_since(time) >= Duration::from_secs(1))
            {
                live.event_runs.pop_front();
            }
            let queue_full = self
                .event_queue
                .get(&entity)
                .is_some_and(|queue| queue.len() >= self.simulation.data.events.max_runs);
            if queue_full || live.event_runs.len() >= self.simulation.data.events.max_runs {
                live.dropped_event_runs = live.dropped_event_runs.saturating_add(1);
                tracing::debug!(character = %player.character.id, event, count = live.dropped_event_runs, "event trigger dropped");
                refuse(result, "event run limit reached");
                return;
            }
            live.event_runs.push_back(now);
            live.event_answer.clone()
        };
        let invocation = Invocation {
            npc,
            program: Program::Event { id: event, trigger },
            answer,
            gm_reply: None,
            result,
        };
        self.queue_event(entity, invocation);
    }

    pub(super) fn queue_quest(&mut self, entity: EntityId, npc: Option<EntityId>, work: quests::Work) {
        self.queue_quest_with_reply(entity, npc, work, None);
    }

    /// Unstarted credit follows a departing resident through transfer or final save.
    pub(super) fn stash_quest_kills(&mut self, entity: EntityId) {
        let Some(queue) = self.event_queue.get_mut(&entity) else {
            return;
        };
        let Some(player) = self.residents.get(&entity) else {
            return;
        };
        let mut kills = Vec::new();
        queue.retain(|invocation| {
            if let Program::Quest(quests::Work::Kill { template }) = invocation.program {
                kills.push(template);
                false
            } else {
                true
            }
        });
        if !kills.is_empty() {
            player.session.live().quest_kills.splice(..0, kills);
        }
    }

    pub(super) fn queue_quest_with_reply(
        &mut self,
        entity: EntityId,
        npc: Option<EntityId>,
        work: quests::Work,
        gm_reply: Option<QuestGmReply>,
    ) {
        let Some(player) = self.residents.get(&entity).filter(|player| !player.frozen) else {
            return;
        };
        let answer = player.session.live().event_answer.clone();
        let invocation = Invocation {
            npc,
            program: Program::Quest(work),
            answer,
            gm_reply,
            result: None,
        };
        self.queue_event(entity, invocation);
    }

    fn queue_event(&mut self, entity: EntityId, invocation: Invocation) {
        if self
            .residents
            .get(&entity)
            .is_some_and(|player| player.inventory.transfer_pending || player.inventory.quest_save_pending())
            || self
                .event_queue
                .get(&entity)
                .is_some_and(|queue| !queue.is_empty())
        {
            self.event_queue.entry(entity).or_default().push_back(invocation);
        } else {
            self.execute_event(entity, invocation);
        }
    }

    fn execute_event(&mut self, entity: EntityId, invocation: Invocation) {
        let quest = matches!(invocation.program, Program::Quest(_));
        let recommendation = matches!(invocation.program, Program::Recommend(_));
        let Some(player) = self
            .residents
            .get(&entity)
            .filter(|player| !player.frozen && (player.alive() || quest || recommendation))
        else {
            invocation.finish(Err("character is unavailable"));
            return;
        };
        if !quest && invocation.npc.is_some() && player.dialogue.npc != invocation.npc {
            invocation.finish(Err("event NPC session closed"));
            return;
        }
        let mut run = Run {
            zone: self,
            player,
            invocation: &invocation,
            character: player.character.clone(),
            places: from_slots(&player.character.state.inventory),
            stats: player.stats.clone(),
            rule_stats: player.rule_stats.clone(),
            world_vars: self
                .time
                .event_vars
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            world_changes: BTreeMap::new(),
            item_log: Vec::new(),
            script_log: Vec::new(),
            effects: Vec::new(),
            steps: 0,
            exceeded: None,
            bound_events: Vec::new(),
            quest_inventory: false,
            quest_offers: 0,
            national_points: Vec::new(),
            level_gains: Vec::new(),
        };
        let flow = match &invocation.program {
            Program::Event { id, .. } => run.event(*id, 1),
            Program::Quest(work) => {
                if let Err(code) = run.quest_work(*work) {
                    finish_quest_gm(invocation.gm_reply, Err(super::ZoneError::GmQuest(code)));
                    return;
                }
                Flow::Next
            }
            Program::Recommend(recommendation) => {
                if recommendation.stage(&mut run).is_err() {
                    tracing::warn!(character = %player.character.id, "recommendation could not stage its effects");
                    return;
                }
                Flow::Next
            }
        };
        let outcome = match (flow, run.exceeded) {
            (_, Some(Limit::Depth)) => "event reached its depth limit",
            (_, Some(Limit::Steps)) => "event reached its step limit",
            (Flow::Stop, _) => "event stopped",
            (Flow::Fail, _) => "event unavailable",
            _ => "event completed",
        };
        if flow == Flow::Fail
            && matches!(
                invocation.program,
                Program::Event {
                    trigger: Trigger::Gm,
                    ..
                }
            )
        {
            invocation.finish(Err("event unavailable"));
            return;
        }
        for update in quests::inventory_readiness(
            &self.simulation.data,
            &self.simulation.inventory,
            &player.character.state.inventory,
            player.character.state.money,
            &run.places,
            run.character.state.money,
            &mut run.character.state.events.quests,
        ) {
            let effect = Effect::Message(Audience::SelfOnly, ServerMessage::QuestUpdate(update));
            let position = run
                .effects
                .iter()
                .position(|effect| matches!(effect, Effect::Message(_, ServerMessage::QuestResult(_))));
            if let Some(position) = position {
                run.effects.insert(position, effect);
            } else {
                run.effects.push(effect);
            }
        }
        if let Some(bound) = run.exceeded {
            tracing::warn!(character = %player.character.id, event = invocation.event(), steps = run.steps, ?bound, "event run reached limit");
        }
        // NQS-047: WAR-074's clan share of the national points the run gave goes into the same commit.
        // Only a resident character completes a quest, so WAR-042's "offline or unknown character:
        // dropped and logged" case does not arise here.
        let planned = if run.national_points.iter().any(|&delta| delta > 0) {
            let view = run.character_view();
            crate::war::Wars::plan_quest_share(
                &self.simulation,
                self.world,
                player.character.id,
                &view,
                player.character.state.standing.points,
                &mut run.character.state.standing,
            )
        } else {
            Ok(None)
        };
        let (share, clan_change) = match planned {
            Ok(planned) => planned.map_or((None, None), |(share, change)| (Some(share), change)),
            Err(error) => {
                drop(run);
                self.event_failed(entity, invocation, &error);
                return;
            }
        };
        run.character.state.inventory = into_slots(run.places).into();
        let state = run.character.state;
        let class = run.character.class;
        let vitals_changed = state.hp != player.character.state.hp || state.mp != player.character.state.mp;
        if state == player.character.state
            && class == player.character.class
            && run.script_log.is_empty()
            && run.item_log.is_empty()
            && run.world_changes.is_empty()
        {
            let effects = run.effects;
            let mut invocation = invocation;
            finish_quest_gm(invocation.gm_reply.take(), Ok(vec!["Quest updated".to_owned()]));
            self.publish_event_effects(entity, effects);
            invocation.finish(Ok(outcome));
            return;
        }
        let Run {
            world_changes,
            item_log,
            script_log,
            effects,
            quest_inventory,
            quest_offers,
            national_points,
            level_gains,
            ..
        } = run;
        let mut durable_state = state.clone();
        super::strip_familiar_places(&mut durable_state, player.familiar.area);
        let commit = EventCommit {
            character: player.character.id,
            world: self.world,
            class,
            state: durable_state,
            world_vars: world_changes.clone(),
            item_log,
            script_log,
            log_days: self.simulation.data.events.log_days,
            clan_change,
        };
        match self.simulation.storage.commit_event(commit) {
            Ok(write) => {
                let write = match share {
                    Some(share) => Write::Shared(share.finish_with(write)),
                    None => Write::Storage(write),
                };
                let pending = Pending {
                    experience: Vec::new(),
                    invocation,
                    outcome,
                    class,
                    state,
                    vitals_changed,
                    quest_inventory,
                    quest_offers,
                    national_points,
                    level_gains,
                    world_changes,
                    effects,
                    write,
                };
                if let Some(player) = self.residents.get_mut(&entity) {
                    player.inventory.transfer_pending = true;
                }
                self.pending_events.insert(entity, pending);
            }
            Err(error) => self.event_failed(entity, invocation, &error),
        }
    }

    pub(super) fn complete_events(&mut self) {
        #[cfg(feature = "test-hooks")]
        if self.hold_event_writes {
            return;
        }
        for (entity, mut pending) in std::mem::take(&mut self.pending_events) {
            match pending.write.try_recv() {
                Ok(None) => {
                    self.pending_events.insert(entity, pending);
                }
                Ok(Some(())) => self.install_event(entity, pending),
                Err(error) => {
                    self.unlock_event(entity);
                    self.event_failed(entity, pending.invocation, &error);
                    for award in pending.experience {
                        self.apply_experience(entity, award);
                    }
                }
            }
        }
        let ready: Vec<_> = self
            .event_queue
            .keys()
            .copied()
            .filter(|entity| {
                self.residents.get(entity).is_none_or(|player| {
                    !player.inventory.transfer_pending && !player.inventory.quest_save_pending()
                })
            })
            .collect();
        for entity in ready {
            while let Some(invocation) = self.event_queue.get_mut(&entity).and_then(VecDeque::pop_front) {
                self.execute_event(entity, invocation);
                if self.pending_events.contains_key(&entity) {
                    break;
                }
            }
            if self.event_queue.get(&entity).is_some_and(VecDeque::is_empty) {
                self.event_queue.remove(&entity);
            }
        }
    }

    fn unlock_event(&mut self, entity: EntityId) {
        if let Some(player) = self.residents.get_mut(&entity) {
            player.inventory.transfer_pending = false;
            for freeze in player.inventory.after_transfer_freeze.drain(..) {
                let _ = freeze.send(());
            }
        }
    }

    fn install_event(&mut self, entity: EntityId, pending: Pending) {
        let Pending {
            class,
            state,
            vitals_changed,
            quest_inventory,
            quest_offers,
            national_points,
            level_gains,
            invocation,
            outcome,
            world_changes,
            effects,
            experience,
            ..
        } = pending;
        if !world_changes.is_empty() {
            let mut vars = self
                .time
                .event_vars
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            vars.extend(world_changes.into_iter().map(|(name, (_, value))| (name, value)));
        }
        self.tally_quest_points(entity, &national_points);
        let Some(player) = self.residents.get_mut(&entity) else {
            if matches!(invocation.program, Program::Recommend(_)) {
                self.publish_event_effects(entity, effects);
            }
            invocation.finish(Ok(outcome));
            return;
        };
        let old_level = player.character.state.level;
        let old_experience = player.character.state.experience;
        let old_skill_points = player.character.state.skill_points.clone();
        let old_class = player.character.class;
        let old_hp_pct = player.spawn.hp_pct;
        let old_stats = player.character.state.stats.clone();
        let old_inventory = player.character.state.inventory.clone();
        let old_standing = player.character.state.standing;
        let alive = player.alive();
        let live = &mut player.character.state;
        live.item_revision = state.item_revision + 1;
        live.level = state.level;
        live.experience = state.experience;
        live.stats = state.stats;
        live.skill_points = state.skill_points;
        live.money = state.money;
        live.events = state.events;
        live.standing = state.standing;
        if alive && vitals_changed {
            live.hp = state.hp;
            live.mp = state.mp;
        }
        player.character.class = class;
        if let Some(looks) = &mut player.spawn.player {
            looks.class = class;
        }
        let new_level = live.level;
        let gained_experience = old_level < new_level || live.experience > old_experience;
        let skill_points_changed = old_skill_points != live.skill_points;
        let stats = &self.simulation.stats;
        let points_changed = old_stats != live.stats;
        let show_stats =
            class != old_class || new_level != old_level || points_changed || skill_points_changed;
        if show_stats {
            player.rederive(stats, &self.rules);
        }
        // WAR-042's `points.stat` and `points.month_stat`, sent with the other SelfStats before the
        // run's QuestUpdate, QuestReward and QuestResult (NQS-047's order).
        let standing_changed = (old_standing.points, old_standing.points_month)
            != (state.standing.points, state.standing.points_month);
        if standing_changed && !show_stats {
            stats.refresh_point_stats(&player.character, &mut player.rule_stats, &mut player.stats);
        }
        let reason = if quest_inventory {
            InventoryReason::Quest
        } else {
            InventoryReason::Script
        };
        let worn_changed = if quest_inventory {
            player.character.state.inventory = state.inventory;
            let worn_changed = player.refresh_worn(
                stats,
                &self.rules,
                &self.simulation.inventory,
                &old_inventory,
                false,
            );
            player.publish_inventory(
                &self.simulation.inventory,
                &self.rules,
                &old_inventory,
                reason,
                None,
            );
            worn_changed
        } else {
            player.commit_inventory(
                &self.simulation.inventory,
                &self.rules,
                stats,
                &old_inventory,
                from_slots(&state.inventory),
                reason,
            );
            false
        };
        let moved_hp_pct = (player.spawn.hp_pct != old_hp_pct).then_some(player.spawn.position);
        if let Some(position) = moved_hp_pct {
            self.publish_state_at(entity, position);
        }
        self.unlock_event(entity);
        if old_class != class {
            self.publish_class(entity);
        }
        if new_level != old_level {
            self.publish_level(entity);
        }
        self.publish_inventory_looks(entity);
        if let Some(player) = self.residents.get(&entity)
            && (show_stats || worn_changed || standing_changed || (quest_inventory && gained_experience))
        {
            player.send_stats();
            if show_stats {
                player.send_skill_points(
                    &self.simulation.stats,
                    &self.simulation.data.skills,
                    if class != old_class {
                        SkillPointsReason::Class
                    } else {
                        SkillPointsReason::Level
                    },
                );
            }
        }
        if matches!(invocation.program, Program::Recommend(_))
            || self.residents.get(&entity).is_some_and(|player| !player.frozen)
        {
            let same_session = self.residents.get(&entity).is_some_and(|player| {
                player.alive() && (invocation.npc.is_none() || player.dialogue.npc == invocation.npc)
            });
            let effects = if same_session {
                effects
            } else {
                effects
                    .into_iter()
                    .filter(|effect| {
                        !matches!(
                            effect,
                            Effect::Dialogue(..) | Effect::Prompt(..) | Effect::Open(..)
                        )
                    })
                    .collect()
            };
            self.publish_event_effects(entity, effects);
        }
        let mut invocation = invocation;
        finish_quest_gm(invocation.gm_reply.take(), Ok(vec!["Quest updated".to_owned()]));
        invocation.finish(Ok(outcome));
        self.party_level_awards(entity, level_gains);
        self.event_levels(entity, old_level, new_level);
        if gained_experience && self.simulation.data.quests.config.offer_on_experience {
            self.automatic_quest(entity);
        }
        for _ in 0..quest_offers {
            self.automatic_quest(entity);
        }
        for award in experience {
            self.apply_experience(entity, award);
        }
    }

    /// WAR-042: committed positive quest deltas add to the character's tally in the open war of this
    /// zone, if any (in memory, saved with the war instance as kill awards are).
    fn tally_quest_points(&self, entity: EntityId, deltas: &[i32]) {
        let Some(player) = self.residents.get(&entity) else {
            return;
        };
        if deltas.is_empty() {
            return;
        }
        let wars = &self.simulation.wars;
        if let Some(war) = wars.open_id(self.world, self.map.server.id) {
            for &delta in deltas {
                wars.tally_points(
                    self.world,
                    war,
                    player.character.id,
                    player.character.nation,
                    delta,
                );
            }
        }
    }

    fn event_failed(&self, entity: EntityId, mut invocation: Invocation, error: &dyn std::fmt::Display) {
        if let Some(reply) = invocation.gm_reply.take() {
            finish_quest_gm(
                Some(reply),
                Err(super::ZoneError::GmQuest(cs_proto::QuestCode::Failed)),
            );
        } else if let Some(player) = self.residents.get(&entity) {
            match invocation.program {
                Program::Quest(quests::Work::Request { seq, quest, .. }) => {
                    tracing::error!(character = %player.character.id, quest, %error, "quest commit failed");
                    player.output.send(
                        Role::World,
                        ServerMessage::QuestResult(cs_proto::QuestResult {
                            seq,
                            quest,
                            code: cs_proto::QuestCode::Failed,
                            detail: None,
                        }),
                    );
                }
                Program::Quest(_) => {
                    tracing::error!(character = %player.character.id, %error, "quest commit failed");
                }
                Program::Recommend(_) => {
                    tracing::error!(character = %player.character.id, %error, "recommendation commit failed");
                }
                Program::Event { id, .. } => {
                    tracing::error!(character = %player.character.id, event = id, %error, "event commit failed");
                    player.output.send(
                        Role::World,
                        ServerMessage::Notice(Notice {
                            kind: "system".into(),
                            text: Some("events.failed".into()),
                            args: Vec::new(),
                            literal: None,
                            from: None,
                        }),
                    );
                }
            }
        }
        invocation.finish(Err("event commit failed"));
    }

    pub(super) fn event_login(&mut self, entity: EntityId) {
        let event = self.simulation.data.events.on_login;
        let Some(player) = self.residents.get(&entity) else {
            return;
        };
        let first = !std::mem::replace(&mut player.session.live().event_login, true);
        if first {
            if event != 0 {
                self.start_event(entity, None, event, Trigger::Login);
            }
            self.automatic_quest(entity);
        }
    }

    pub(super) fn event_levels(&mut self, entity: EntityId, old: u16, new: u16) {
        let event = self.simulation.data.events.on_level;
        for _ in old..new {
            if event != 0 {
                self.start_event(entity, None, event, Trigger::Level);
            }
            self.automatic_quest(entity);
        }
    }

    pub(super) fn area_events(&mut self, entity: EntityId, before: [f32; 3], after: [f32; 3]) {
        use cs_formats::zone_server::AreaTransition;
        if before == after || self.map.server.data.area_events.is_empty() {
            return;
        }
        let areas = self.map.areas();
        let codes = |[x, _, z]: [f32; 3]| areas.codes([x, z]).collect::<std::collections::BTreeSet<_>>();
        let before = codes(before);
        let after = codes(after);
        let events: Vec<_> = self
            .map
            .server
            .data
            .area_events
            .iter()
            .filter(|event| {
                let inside_before = before.contains(&event.code);
                let inside_after = after.contains(&event.code);
                match event.on {
                    AreaTransition::Enter => inside_after && !inside_before,
                    AreaTransition::Leave => inside_before && !inside_after,
                }
            })
            .map(|entry| entry.event)
            .collect();
        for event in events {
            self.start_event(entity, None, event, Trigger::Area);
        }
    }
}

fn finish_quest_gm(reply: Option<QuestGmReply>, result: Result<Vec<String>, super::ZoneError>) {
    if let Some(reply) = reply {
        let _ = reply.send(result);
    }
}

impl Run<'_> {
    fn step(&mut self) -> Result<(), Flow> {
        let max = self.zone.simulation.data.events.max_steps;
        if self.steps >= max {
            self.exceeded = Some(Limit::Steps);
            return Err(Flow::Stop);
        }
        self.steps += 1;
        Ok(())
    }

    fn event(&mut self, event: u32, depth: usize) -> Flow {
        if depth > self.zone.simulation.data.events.max_depth {
            self.exceeded = Some(Limit::Depth);
            return Flow::Stop;
        }
        let Some(entry) = self
            .zone
            .simulation
            .data
            .events
            .get(self.zone.map.server.data.events.as_deref(), event)
        else {
            if let Program::Event { trigger, .. } = self.invocation.program {
                tracing::debug!(character = %self.character.id, event, ?trigger, "event is unavailable");
            }
            return Flow::Fail;
        };
        match self.conditions(&entry.conditions) {
            Ok(true) => {}
            Ok(false) => {
                return entry
                    .otherwise
                    .map_or(Flow::Next, |event| self.event(event, depth + 1));
            }
            Err(flow) => return flow,
        }
        self.bound_events.push(event);
        let result = self.actions(&entry.actions, depth);
        self.bound_events.pop();
        result
    }

    fn actions(&mut self, operations: &[Table], depth: usize) -> Flow {
        for operation in operations {
            if let Err(flow) = self.step() {
                return flow;
            }
            match self.action(operation, depth) {
                Flow::Next => {}
                Flow::Stop => return Flow::Stop,
                Flow::Fail if text(operation, "on_fail") == Some("continue") => {}
                Flow::Fail => {
                    if let Some(event) = integer(operation, "on_fail") {
                        self.event(event, depth + 1);
                    }
                    return Flow::Stop;
                }
            }
        }
        Flow::Next
    }

    fn conditions(&mut self, conditions: &[Table]) -> Result<bool, Flow> {
        for condition in conditions {
            if !self.condition(condition)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn scripted(&self, operation: &Table) -> Option<cs_script::Value> {
        use cs_script::{Value, View};
        let Value::View(character) = self.character_view() else {
            return None;
        };
        let npc = self
            .invocation
            .npc
            .and_then(|npc| self.zone.entity_view(npc).ok().flatten())
            .map_or(Value::Nil, |view| view.value());
        let character = View::new(
            character
                .fields()
                .map(|(name, value)| (name.to_owned(), value.clone()))
                .chain([
                    (
                        "vars".to_owned(),
                        Value::Map(
                            self.character
                                .state
                                .events
                                .vars
                                .iter()
                                .map(|(name, &value)| (name.clone(), Value::Int(value)))
                                .collect(),
                        ),
                    ),
                    (
                        "quests".to_owned(),
                        Value::map(self.character.state.events.quests.iter().map(|(&id, record)| {
                            (
                                id.to_string(),
                                Value::record([
                                    ("status", Value::str(record.status.name())),
                                    ("step", Value::Int(record.step.into())),
                                    ("variant", Value::Int(record.variant.into())),
                                    ("completions", Value::Int(record.completions.into())),
                                    (
                                        "counters",
                                        Value::List(
                                            record
                                                .counters
                                                .into_iter()
                                                .map(|count| Value::Int(count.into()))
                                                .collect(),
                                        ),
                                    ),
                                ]),
                            )
                        })),
                    ),
                ]),
        );
        let args = values(operation, "args")
            .filter_map(toml::Value::as_integer)
            .map(Value::Int)
            .collect();
        let answer = if let Answer::Text(answer) = &self.invocation.answer {
            answer
        } else {
            ""
        };
        self.zone.rules.call_override(
            text(operation, "name")?,
            &[
                Value::View(character),
                npc,
                Value::List(args),
                Value::str(answer),
                Value::Rng(self.zone.npcs.rng.clone()),
            ],
        )
    }

    fn character_rule_view(&self) -> super::rules::CharacterRuleView {
        super::rules::CharacterRuleInput::live(
            &self.character,
            &self.rule_stats.base,
            self.player.spawn.form,
            self.player.spawn.state,
            self.rule_stats.equipment.clone(),
            self.rule_stats.inventory_profile.as_deref(),
        )
        .for_player_rule(&self.rule_stats)
    }

    fn character_view(&self) -> cs_script::Value {
        super::rules::player_view(
            &self.character,
            &self.player.spawn,
            &self.rule_stats,
            self.player.gm_level,
            super::rules::posture(self.player),
        )
        .value()
    }

    fn derive(&mut self) -> bool {
        let Ok(view) = self.zone.simulation.stats.live_view(
            &self.character,
            self.player.spawn.id,
            self.player.spawn.form,
            self.player.spawn.state,
            &self.zone.rules,
            &self.player.status_effects,
        ) else {
            return false;
        };
        self.character.state.hp = view.stats.hp;
        self.character.state.mp = view.stats.mp;
        self.stats = view.stats;
        self.rule_stats = view.rule_stats;
        true
    }
}

fn text<'a>(op: &'a Table, field: &str) -> Option<&'a str> {
    op.get(field)?.as_str()
}
fn integer<T: TryFrom<i64>>(op: &Table, field: &str) -> Option<T> {
    op.get(field)?.as_integer()?.try_into().ok()
}
fn boolean(op: &Table, field: &str) -> bool {
    op.get(field).and_then(Value::as_bool).unwrap_or_default()
}
fn values<'a>(op: &'a Table, field: &str) -> impl Iterator<Item = &'a Value> {
    op.get(field).and_then(Value::as_array).into_iter().flatten()
}
fn args(op: &Table) -> Vec<String> {
    // Event-authored arguments already use the wire's STR-012 convention.
    values(op, "args")
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}
