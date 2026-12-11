use cs_formats::events::{Event, EventSet, FORMAT_VERSION};
use cs_proto::{
    DialogChoice, DialogQuest, DialogStyle, EntityAction, EntityId, EventEffect, Notice, NpcDialog,
    NpcPrompt, PromptKind, QuestMapOpen, Role, ServerMessage, StoryScene,
};
use cs_script::Value as ScriptValue;
use cs_storage::{EventLog, ItemLogKind};
use toml::{Table, Value};

use super::{Audience, Effect, Flow, Placement, Run, Window, Zone, args, boolean, integer, text, values};
use crate::inventory::{ItemError, ItemOutcome, ItemPlayer, balance, check_weight, initial_item, log, take};
use crate::zone::{ZoneSession, party_award::LevelGain};

impl Run<'_> {
    pub(super) fn action(&mut self, op: &Table, depth: usize) -> Flow {
        let name = text(op, "op").unwrap_or_default();
        if matches!(name, "give_item" | "take_item" | "give_money" | "take_money") {
            let previous = self.character.state.inventory.clone();
            let money = self.character.state.money;
            let result = self.apply_action(name, op, depth);
            if result == Flow::Next {
                self.recheck_quest_inventory(&previous, money);
            }
            return result;
        }
        self.apply_action(name, op, depth)
    }

    fn apply_action(&mut self, name: &str, op: &Table, depth: usize) -> Flow {
        match name {
            "say" | "menu" => return self.dialogue(op, name == "menu"),
            "prompt" => self.prompt(op),
            "run" => return integer(op, "event").map_or(Flow::Fail, |event| self.event(event, depth + 1)),
            "stop" => return Flow::Stop,
            "give_item" => return outcome(self.give_item(op)),
            "take_item" => return outcome(self.take_item(op)),
            "give_money" | "take_money" => return outcome(self.money(op, name == "give_money")),
            "give_experience" => self.experience(integer(op, "amount").unwrap_or_default()),
            "give_points" => self.points(
                integer(op, "stat_points").unwrap_or(0),
                integer(op, "skill_points").unwrap_or(0),
            ),
            "set_var" | "set_world_var" => return self.variable(op, name == "set_world_var"),
            "teleport" => {
                let Some(destination) = self.destination(op) else {
                    return Flow::Fail;
                };
                let place = match self.zone.war_reserve(self.player, destination.zone) {
                    Ok(place) => place,
                    Err(refusal) => {
                        refusal.send(&self.player.output);
                        return Flow::Fail;
                    }
                };
                self.character.state.position = destination.position;
                self.character.state.heading = destination.heading;
                self.effects.push(Effect::Place(destination, place));
            }
            "open" => return self.open(op),
            "notice" => self.notice(op),
            "story_scene" => self.effects.push(Effect::Message(
                audience(op),
                ServerMessage::StoryScene(StoryScene {
                    scene: integer(op, "scene").unwrap_or_default(),
                }),
            )),
            "action" | "effect" => {
                let entity = if text(op, "on") == Some("npc") {
                    self.invocation.npc
                } else {
                    Some(self.player.spawn.id)
                };
                // FXR-098 (Q-1714, Q-1718): `effect` sends its event by name; the load check accepted it.
                let effect = entity.and_then(|entity| {
                    if name == "effect" {
                        text(op, "event").map(|event| Effect::Event(entity, event.to_owned()))
                    } else {
                        integer(op, "action").map(|action| Effect::Entity(entity, action))
                    }
                });
                self.effects.extend(effect);
            }
            "class_change" => {
                let Some(class) = integer(op, "to") else {
                    return Flow::Fail;
                };
                let former = std::mem::replace(&mut self.character.class, class);
                if !self.derive() {
                    self.character.class = former;
                    return Flow::Fail;
                }
            }
            "log" => self.script_log.push(EventLog {
                event: self
                    .bound_events
                    .last()
                    .copied()
                    .or_else(|| self.invocation.event())
                    .unwrap_or_default(),
                tag: text(op, "tag").unwrap_or_default().to_owned(),
                values: values(op, "values").filter_map(Value::as_integer).collect(),
            }),
            "rule" => return self.action_rule(op, depth),
            "showcase" => {
                let item = integer(op, "item").unwrap_or_default();
                let delay = op
                    .get("delay")
                    .and_then(|delay| delay.as_float().or_else(|| delay.as_integer().map(|n| n as f64)))
                    .map(|delay| delay as f32);
                let replacement = text(op, "text").map(|text| cs_proto::ItemDetail {
                    text: text.to_owned(),
                    args: args(op),
                });
                self.effects.extend(self.zone.showcase_effects(
                    self.player.spawn.id,
                    item,
                    integer(op, "durability"),
                    delay,
                    replacement,
                    true,
                    op.get("announce").and_then(Value::as_table),
                ));
            }
            _ => return super::extensions::action(name, self, op, depth),
        }
        Flow::Next
    }

    fn dialogue(&mut self, op: &Table, menu: bool) -> Flow {
        let style = match text(op, "style") {
            Some("talk") => DialogStyle::Talk,
            Some("menu") => DialogStyle::Menu,
            Some("popup") => DialogStyle::Popup,
            Some("viewer") => DialogStyle::Viewer,
            Some("viewer_pick") => DialogStyle::ViewerPick,
            Some("story") => DialogStyle::Story,
            _ if menu => DialogStyle::Menu,
            _ => DialogStyle::Talk,
        };
        let mut choices = Vec::new();
        let mut events = Vec::new();
        for choice in values(op, "choices").filter_map(Value::as_table) {
            let mut shown = true;
            for condition in values(choice, "when").filter_map(Value::as_table) {
                match self.condition(condition) {
                    Ok(true) => {}
                    Ok(false) => {
                        shown = false;
                        break;
                    }
                    Err(flow) => return flow,
                }
            }
            if shown {
                choices.push(DialogChoice {
                    label: text(choice, "label").unwrap_or_default().to_owned(),
                    args: Vec::new(),
                });
                events.push(
                    integer(choice, "event")
                        .map_or(super::dialogue::Choice::Close, super::dialogue::Choice::Event),
                );
            }
        }
        let quest = integer(op, "quest")
            .zip(integer(op, "step"))
            .filter(|(_, step)| (1..=32).contains(step))
            .map(|(quest, step)| DialogQuest {
                quest,
                step,
                variant: 0,
            });
        self.effects.push(Effect::Dialogue(
            NpcDialog {
                npc: self.invocation.npc,
                token: 0,
                style,
                window: text(op, "window").map(str::to_owned),
                title: text(op, "title").map(str::to_owned),
                text: text(op, "text").unwrap_or_default().to_owned(),
                args: args(op),
                portrait: integer(op, "portrait").unwrap_or_default(),
                choices,
                quest,
                close_after: (style == DialogStyle::Popup)
                    .then(|| integer(op, "close_after"))
                    .flatten(),
                sound: integer(op, "sound").unwrap_or_default(),
                fallback_title: None,
            },
            events,
        ));
        Flow::Next
    }

    fn prompt(&mut self, op: &Table) {
        self.effects.push(Effect::Prompt(
            NpcPrompt {
                npc: self.invocation.npc,
                token: 0,
                text: text(op, "text").unwrap_or_default().to_owned(),
                args: args(op),
                kind: if text(op, "kind") == Some("number") {
                    PromptKind::Number
                } else {
                    PromptKind::Text
                },
                min: integer(op, "min").unwrap_or_default(),
                max: integer(op, "max").unwrap_or_default(),
                max_len: integer(op, "max_len").unwrap_or(64),
            },
            integer(op, "event").unwrap_or_default(),
        ));
    }

    pub(super) fn plan_item(&self, op: &Table) -> ItemOutcome<crate::inventory::PlacementPlan> {
        let profile = &self.zone.simulation.inventory;
        let item = integer(op, "item")
            .and_then(|id| profile.catalog.resolve(id))
            .ok_or(ItemError::NotAllowed)?;
        let mut template = initial_item(item, u64::try_from(crate::login::now()).unwrap_or_default());
        template.state = integer(op, "state").unwrap_or_default();
        let player = ItemPlayer {
            familiar: None,
            character: &self.character,
            rule_view: self.character_view(),
            rules: Some(&self.zone.rules),
        };
        profile.plan_put(
            &self.places,
            &template,
            integer(op, "count").unwrap_or(1),
            &player,
            None,
        )
    }

    fn give_item(&mut self, op: &Table) -> ItemOutcome<()> {
        let plan = self.plan_item(op)?;
        let profile = &self.zone.simulation.inventory;
        check_weight(profile.weight(&plan.places, false), self.capacity())?;
        let places = plan.finish(|count| {
            let zone = self.zone;
            let serials = zone.simulation.serials.get(&zone.world).ok_or(ItemError::Other)?;
            serials.refill(&zone.simulation.storage, zone.world);
            serials.allocate(zone.world, count)
        })?;
        if places.iter().any(|(&place, item)| {
            self.player.inventory.place_locked(place) && self.places.get(&place) != Some(item)
        }) {
            return Err(ItemError::Busy);
        }
        let now = crate::login::now();
        for (place, item) in &places {
            let count = item
                .count
                .saturating_sub(self.places.get(place).map_or(0, |item| item.count));
            if count > 0 {
                let mut item = item.clone();
                item.count = count;
                self.item_log.push(log(
                    &self.character,
                    ItemLogKind::Script,
                    Some(item),
                    0,
                    true,
                    now,
                ));
            }
        }
        self.places = places;
        self.refresh_items();
        let announce = op.get("announce").and_then(Value::as_table);
        let showcase = boolean(op, "showcase");
        if showcase || announce.is_some() {
            let item = integer(op, "item").unwrap_or_default();
            let durability = profile
                .catalog
                .resolve(item)
                .map(|view| crate::inventory::column(view, "durability_max"));
            self.effects.extend(self.zone.showcase_effects(
                self.player.spawn.id,
                item,
                durability,
                None,
                None,
                showcase,
                announce,
            ));
        }
        Ok(())
    }

    fn take_item(&mut self, op: &Table) -> ItemOutcome<()> {
        let mut count = integer(op, "count").unwrap_or(1u32);
        let mut places = self.places.clone();
        let mut removed = Vec::new();
        let profile = &self.zone.simulation.inventory;
        for (place, item) in self.carried(op, "bag").rev() {
            if self.player.inventory.place_locked(place) {
                return Err(ItemError::Busy);
            }
            let units = count.min(item.count);
            if units == item.count && !profile.can_remove(place, &places) {
                return Err(ItemError::NotAllowed);
            }
            removed.push(take(&mut places, place, item.serial, units)?);
            count -= units;
            if count == 0 {
                break;
            }
        }
        if count != 0 {
            return Err(ItemError::NotAllowed);
        }
        let now = crate::login::now();
        self.item_log.extend(
            removed
                .into_iter()
                .map(|item| log(&self.character, ItemLogKind::Script, Some(item), 0, false, now)),
        );
        self.places = places;
        self.refresh_items();
        Ok(())
    }

    pub(super) fn refresh_items(&mut self) {
        self.character.state.inventory = crate::inventory::into_slots(self.places.clone()).into();
        self.derive();
    }

    fn money(&mut self, op: &Table, give: bool) -> ItemOutcome<()> {
        let amount = integer::<u64>(op, "amount").unwrap_or_default();
        let current = self.character.state.money;
        let delta = i128::from(amount);
        let balance = balance(
            current,
            if give { delta } else { -delta },
            self.zone.simulation.inventory.money_max,
        )?;
        if balance < self.player.inventory.reserved_money() {
            return Err(ItemError::Busy);
        }
        self.character.state.money = balance;
        if amount > 0 {
            self.item_log.push(log(
                &self.character,
                ItemLogKind::Script,
                None,
                amount,
                give,
                crate::login::now(),
            ));
        }
        Ok(())
    }

    pub(super) fn experience(&mut self, amount: u64) {
        let amount = self
            .zone
            .rules
            .experience_gain(amount, || self.character_rule_view());
        let stats = &self.zone.simulation.stats;
        let previous_level = self.character.state.level;
        let amount =
            self.zone
                .simulation
                .wars
                .ruler_gain(self.character.world, self.character.nation, true, amount);
        self.character.state.experience = self.character.state.experience.saturating_add(amount);
        for _ in stats.level_steps(previous_level) {
            if !stats.advance_level(&mut self.character.state) {
                break;
            }
            self.derive();
            let level = self.character.state.level;
            if !stats.grants_level_rewards(&self.character.state) {
                self.level_gains.push(LevelGain {
                    level,
                    stat_points: false,
                });
                continue;
            }
            let character = self.character_rule_view();
            let call = super::super::rules::M6Call::LevelRewards {
                character: &character,
                new_level: level,
            };
            let mut stat_points = false;
            if let Ok(Some(rewards)) = self.zone.rules.call(call, &self.zone.npcs.rng) {
                stats.add_level_rewards(
                    &mut self.character,
                    &mut self.rule_stats,
                    &mut self.stats,
                    &rewards,
                );
                stat_points = crate::zone::progression::awards_stat_points(&rewards);
            }
            self.level_gains.push(LevelGain { level, stat_points });
            if stats.refill_on_level && self.player.alive() {
                self.character.state.hp = self.rule_stats.hp_max;
                self.character.state.mp = self.rule_stats.mp_max;
            }
        }
        stats.cap_experience(&mut self.character.state, previous_level);
    }

    pub(super) fn points(&mut self, stat_points: i64, skill_points: i64) {
        self.zone.simulation.stats.add_level_rewards(
            &mut self.character,
            &mut self.rule_stats,
            &mut self.stats,
            &ScriptValue::record([
                ("stat_points", ScriptValue::Int(stat_points)),
                ("skill_points", ScriptValue::Int(skill_points)),
            ]),
        );
    }

    pub(super) fn variable(&mut self, op: &Table, world: bool) -> Flow {
        let Some(name) = text(op, "name") else {
            return Flow::Fail;
        };
        let (vars, limit) = if world {
            (&mut self.world_vars, 1024)
        } else {
            (&mut self.character.state.events.vars, 256)
        };
        let old = vars.get(name).copied();
        if old.is_none() && vars.len() >= limit {
            return Flow::Fail;
        }
        let value = integer(op, "value").unwrap_or_else(|| {
            old.unwrap_or_default()
                .saturating_add(integer(op, "add").unwrap_or_default())
        });
        vars.insert(name.to_owned(), value);
        if world {
            self.world_changes
                .entry(name.to_owned())
                .and_modify(|change| change.1 = value)
                .or_insert((old, value));
        }
        Flow::Next
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    fn destination(&self, op: &Table) -> Option<Placement> {
        let state = &self.character.state;
        let mut seed = self.zone.npcs.rng.next_u64();
        let mut placement = if let Some(id) = integer::<u32>(op, "warp") {
            let warp = self
                .zone
                .map
                .server
                .data
                .warps
                .iter()
                .find(|warp| warp.id == id)?;
            super::super::warp::destination(warp, state.heading, &mut seed)
        } else {
            let number = |value: &Value| {
                value
                    .as_float()
                    .or_else(|| value.as_integer().map(|value| value as f64))
                    .map(|value| value as f32)
            };
            let position: Vec<_> = values(op, "position").filter_map(number).collect();
            let [x, y, z] = <[f32; 3]>::try_from(position).ok()?;
            let spread = op.get("spread").and_then(number).unwrap_or_default();
            let dx = super::super::warp::offset(&mut seed, spread);
            let dz = super::super::warp::offset(&mut seed, spread);
            Placement {
                zone: integer(op, "zone").unwrap_or(self.zone.map.server.id),
                position: [x + dx, y, z + dz],
                heading: op.get("heading").and_then(number).unwrap_or(state.heading),
            }
        };
        let map = self.zone.maps.get(&placement.zone)?;
        if !self
            .zone
            .simulation
            .zone(self.zone.world, placement.zone)
            .is_some_and(|zone| zone.available())
        {
            return None;
        }
        placement.position = map.correct_arrival(placement.position, placement.heading)?;
        Some(placement)
    }

    fn open(&mut self, op: &Table) -> Flow {
        let arg = integer::<u32>(op, "arg").unwrap_or_default();
        let window = match text(op, "window") {
            Some("preview" | "char_seal") => {
                let (window, arg) = if text(op, "window") == Some("preview") {
                    (
                        cs_proto::FeatureWindow::Preview,
                        u8::try_from(arg).unwrap_or_default(),
                    )
                } else {
                    (cs_proto::FeatureWindow::CharSeal, 0)
                };
                self.effects.push(Effect::Message(
                    Audience::SelfOnly,
                    ServerMessage::FeatureOpen(cs_proto::FeatureOpen {
                        window,
                        npc: self.invocation.npc,
                        arg,
                    }),
                ));
                return Flow::Next;
            }
            Some("fortune") => {
                if self.zone.check_fortune_open(self.player.spawn.id).is_err() {
                    return Flow::Fail;
                }
                self.effects.push(Effect::Fortune(self.invocation.npc));
                return Flow::Next;
            }
            Some("shop") => Window::Shop,
            Some("repair") => Window::Repair,
            Some("storage") => Window::Storage,
            Some("service") => Window::Service,
            Some("menu") => Window::Menu,
            Some("class_change") => Window::ClassChange,
            Some("warp_list") => Window::WarpList,
            Some("quests") => Window::Quests,
            Some("quest_map") if self.invocation.npc.is_some() => {
                self.effects.push(Effect::Message(
                    Audience::SelfOnly,
                    ServerMessage::QuestMapOpen(QuestMapOpen { location: arg }),
                ));
                return Flow::Next;
            }
            _ => return Flow::Fail,
        };
        // NQS-022 (Q-1527): `class_change` also opens without an NPC, answering as SKS-024's query.
        if self.invocation.npc.is_none() && !matches!(window, Window::ClassChange) {
            return Flow::Fail;
        }
        self.effects.push(Effect::Open(self.invocation.npc, window, arg));
        Flow::Next
    }

    fn notice(&mut self, op: &Table) {
        self.effects.push(notice(op, audience(op)));
    }

    fn action_rule(&mut self, op: &Table, depth: usize) -> Flow {
        let Some(ScriptValue::List(actions)) = self.scripted(op) else {
            return Flow::Fail;
        };
        let Some(event) = self.invocation.event() else {
            return Flow::Fail;
        };
        let Some(actions) = actions
            .into_iter()
            .map(|action| {
                let table = script_action(action)?;
                (text(&table, "op") != Some("rule")).then_some(table)
            })
            .collect::<Option<Vec<_>>>()
        else {
            return Flow::Fail;
        };
        let set = EventSet {
            format: FORMAT_VERSION,
            events: vec![Event {
                id: event,
                otherwise: None,
                conditions: Vec::new(),
                actions,
            }],
        };
        if let Err(error) = self
            .zone
            .simulation
            .data
            .events
            .validate_generated(&set, &self.zone.map.server.data)
        {
            tracing::warn!(event, rule = text(op, "name"), %error, "invalid generated event actions");
            return Flow::Fail;
        }
        set.events
            .first()
            .map_or(Flow::Fail, |event| self.actions(&event.actions, depth))
    }
}

pub(super) fn notice(op: &Table, audience: Audience) -> Effect {
    Effect::Message(
        audience,
        ServerMessage::Notice(Notice {
            kind: text(op, "kind").unwrap_or_default().to_owned(),
            text: text(op, "text").map(str::to_owned),
            args: args(op),
            literal: None,
            from: None,
        }),
    )
}

pub(super) fn script_action(value: ScriptValue) -> Option<Table> {
    if let Value::Table(table) = script_data(value)? {
        Some(table)
    } else {
        None
    }
}

fn script_data(value: ScriptValue) -> Option<Value> {
    Some(match value {
        ScriptValue::Bool(value) => Value::Boolean(value),
        ScriptValue::Int(value) => Value::Integer(value),
        ScriptValue::Real(value) => Value::Float(value),
        ScriptValue::Str(value) | ScriptValue::Enum(value) => Value::String(value),
        ScriptValue::List(values) => {
            Value::Array(values.into_iter().map(script_data).collect::<Option<_>>()?)
        }
        ScriptValue::Map(values) | ScriptValue::Record(values) => Value::Table(
            values
                .into_iter()
                .map(|(name, value)| Some((name, script_data(value)?)))
                .collect::<Option<_>>()?,
        ),
        _ => return None,
    })
}

fn outcome(result: ItemOutcome<()>) -> Flow {
    if result.is_ok() { Flow::Next } else { Flow::Fail }
}

fn audience(op: &Table) -> Audience {
    match text(op, "to") {
        Some("zone") => Audience::Zone,
        Some("nation") => Audience::Nation,
        Some("party") => Audience::Party,
        Some("world") => Audience::World,
        _ => Audience::SelfOnly,
    }
}

impl Zone {
    /// `message` about entity `id` to `id`'s view, `id` included when it is a player (as `EntityAction` goes).
    fn publish_to_view(&self, id: EntityId, message: ServerMessage) {
        self.send_entity_update(id, &self.neighbours(id), &message);
        if let Some(player) = self.residents.get(&id) {
            player.output.send(Role::World, message);
        }
    }

    pub(in crate::zone) fn publish_event_effects(&mut self, entity: EntityId, effects: Vec<Effect>) {
        // Retain the run's character for a scene ordered after a placement in this batch.
        let scene_source = self
            .residents
            .get(&entity)
            .filter(|_| {
                effects
                    .iter()
                    .any(|effect| matches!(effect, Effect::Message(_, ServerMessage::StoryScene(_))))
            })
            .map(|player| player.session.clone());
        for effect in effects {
            match effect {
                Effect::Dialogue(message, choices) => self.send_dialogue(entity, message, choices),
                Effect::Prompt(message, event) => self.send_prompt(entity, message, event),
                Effect::Entity(id, action) => self.publish_to_view(
                    id,
                    ServerMessage::EntityAction(EntityAction {
                        id,
                        action,
                        target: None,
                    }),
                ),
                // NQS-022 `effect` (FXR-098, Q-1718): the client applies the event's choice and joint.
                Effect::Event(id, event) => {
                    self.publish_to_view(id, ServerMessage::EventEffect(EventEffect { id, event }));
                }
                Effect::Message(audience, message @ ServerMessage::StoryScene(_)) => {
                    self.publish_story_scene(entity, scene_source.as_ref(), audience, message);
                }
                Effect::Message(audience, message) => match audience {
                    Audience::SelfOnly => {
                        if let Some(player) = self.residents.get(&entity) {
                            player.output.send(Role::World, message);
                        }
                    }
                    Audience::Player(recipient) => {
                        if let Some(player) = self.residents.get(&recipient).filter(|player| !player.frozen) {
                            player.output.send(Role::World, message);
                        }
                    }
                    Audience::Party => {
                        if let Some(player) = self.residents.get(&entity)
                            && let Some(parties) = self.simulation.parties(self.world)
                        {
                            parties.send_event(player.character.id, message);
                        }
                    }
                    Audience::Zone => self.broadcast(&message),
                    Audience::World | Audience::Nation => {
                        let nation = self.residents.get(&entity).map(|player| player.character.nation);
                        for session in self.simulation.world_sessions(self.world) {
                            if matches!(audience, Audience::World) || Some(session.nation) == nation {
                                session.send_if_resident(message.clone());
                            }
                        }
                    }
                },
                Effect::Open(npc, window, arg) => {
                    if self
                        .residents
                        .get(&entity)
                        .is_some_and(|player| player.inventory.stall.is_none())
                    {
                        match npc {
                            Some(npc) => self.open_script_window(entity, npc, window, arg),
                            // Only `class_change` is queued without an NPC (Q-1527); its offer
                            // stands in for the NPC check (Q-1529).
                            None => self.send_npcless_class_offer(entity),
                        }
                    }
                }
                Effect::Fortune(npc) => {
                    if self.check_fortune_open(entity).is_ok() {
                        self.open_fortune(entity, npc);
                    }
                }
                Effect::Place(destination, place) => {
                    self.event_placements.push((entity, destination, place));
                }
            }
        }
    }
}

impl Zone {
    fn publish_story_scene(
        &self,
        entity: EntityId,
        source: Option<&ZoneSession>,
        audience: Audience,
        message: ServerMessage,
    ) {
        match audience {
            Audience::SelfOnly => match self.residents.get(&entity) {
                Some(player) if !player.frozen && player.alive() => {
                    player.output.send(Role::World, message);
                }
                None => {
                    if let Some(session) = source.filter(|session| {
                        session.state.borrow().hp != 0 && message.states().contains(&session.output.state())
                    }) {
                        session.output.send(Role::World, message);
                    }
                }
                _ => {}
            },
            Audience::Party => {
                if let Some(party) =
                    source.and_then(|source| self.simulation.parties(self.world)?.snapshot(source.char_id))
                {
                    for member in party.members {
                        if let Some(player) = self
                            .resident_in_zone(cs_storage::CharId(member.id))
                            .filter(|player| player.alive())
                        {
                            player.output.send(Role::World, message.clone());
                        }
                    }
                }
            }
            Audience::Zone => {
                for player in self
                    .residents
                    .values()
                    .filter(|player| !player.frozen && player.alive())
                {
                    player.output.send(Role::World, message.clone());
                }
            }
            _ => {}
        }
    }
}
