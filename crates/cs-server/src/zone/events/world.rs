//! Global event sets in the character-free context (NQS-113).

use std::collections::BTreeMap;

use cs_proto::{Notice, ServerMessage};
use cs_storage::world::{VariableChanges, WorldRequest};
use toml::{Table, Value};

use super::{Flow, Zone, args, boolean, conditions, integer, text, values};

struct Run<'a> {
    zone: &'a Zone,
    vars: BTreeMap<String, i64>,
    changes: VariableChanges,
    notices: Vec<Notice>,
    steps: usize,
    limit: Option<&'static str>,
    utc: i64,
    hour: u8,
}

impl Zone {
    pub(in crate::zone) async fn run_world_event(&self, event: u32) -> Result<&'static str, &'static str> {
        let mut run = Run {
            zone: self,
            vars: self
                .time
                .event_vars
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            changes: BTreeMap::new(),
            notices: Vec::new(),
            steps: 0,
            limit: None,
            utc: crate::login::now(),
            hour: self.time.game_hour(),
        };
        let outcome = run.event(event, 1);
        if outcome == Flow::Fail {
            return Err("world event unavailable");
        }
        if let Some(limit) = run.limit {
            tracing::warn!(%event, world = self.world, limit, "world event run reached limit");
        }
        if !run.changes.is_empty() {
            let updates = run
                .changes
                .iter()
                .map(|(name, (_, value))| (name.clone(), *value))
                .collect::<Vec<_>>();
            let reply = self
                .simulation
                .storage
                .world_request(WorldRequest::CommitVariables(self.world, run.changes))
                .map_err(|error| {
                    tracing::warn!(%event, %error, "could not submit world event");
                    "world event commit failed"
                })?;
            reply.await.map_err(|error| {
                tracing::warn!(%event, %error, "world event commit failed");
                "world event commit failed"
            })?;
            self.time
                .event_vars
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .extend(updates);
        }
        for notice in run.notices {
            for session in self.simulation.world_sessions(self.world) {
                session.send_if_resident(ServerMessage::Notice(notice.clone()));
            }
        }
        Ok(run.limit.unwrap_or(if outcome == Flow::Stop {
            "world event stopped"
        } else {
            "world event completed"
        }))
    }
}

impl Run<'_> {
    fn step(&mut self) -> Result<(), Flow> {
        if self.steps >= self.zone.simulation.data.events.max_steps {
            self.limit = Some("world event reached its step limit");
            return Err(Flow::Stop);
        }
        self.steps += 1;
        Ok(())
    }

    fn event(&mut self, event: u32, depth: usize) -> Flow {
        if depth > self.zone.simulation.data.events.max_depth {
            self.limit = Some("world event reached its depth limit");
            return Flow::Stop;
        }
        let Some(event) = self.zone.simulation.data.events.get(None, event) else {
            return Flow::Fail;
        };
        for condition in &event.conditions {
            match self.condition(condition) {
                Ok(true) => {}
                Ok(false) => {
                    return event
                        .otherwise
                        .map_or(Flow::Next, |event| self.event(event, depth + 1));
                }
                Err(flow) => return flow,
            }
        }
        for action in &event.actions {
            if let Err(flow) = self.step() {
                return flow;
            }
            match self.action(action, depth) {
                Flow::Next => {}
                Flow::Stop => return Flow::Stop,
                Flow::Fail if text(action, "on_fail") == Some("continue") => {}
                Flow::Fail => {
                    if let Some(fallback) = integer(action, "on_fail") {
                        self.event(fallback, depth + 1);
                    }
                    return Flow::Stop;
                }
            }
        }
        Flow::Next
    }

    fn condition(&mut self, op: &Table) -> Result<bool, Flow> {
        self.step()?;
        let matches = match text(op, "op") {
            Some("always") => true,
            Some("never") => false,
            Some("any") => {
                let mut matched = false;
                for condition in values(op, "any").filter_map(Value::as_table) {
                    if self.condition(condition)? {
                        matched = true;
                        break;
                    }
                }
                matched
            }
            Some("time") => conditions::time_condition(op, self.utc, self.hour),
            Some("random") => conditions::random_condition(op, &self.zone.npcs.rng),
            Some("world_var") => conditions::variable_condition(op, &self.vars),
            _ => return Err(Flow::Fail),
        };
        Ok(matches != boolean(op, "not"))
    }

    fn action(&mut self, op: &Table, depth: usize) -> Flow {
        match text(op, "op") {
            Some("notice") => {
                if text(op, "to") == Some("world") {
                    self.notices.push(Notice {
                        kind: text(op, "kind").unwrap_or_default().into(),
                        text: text(op, "text").map(str::to_owned),
                        args: args(op),
                        literal: None,
                        from: None,
                    });
                }
                Flow::Next
            }
            Some("set_world_var") => {
                let Some(name) = text(op, "name") else {
                    return Flow::Fail;
                };
                let before = self.vars.get(name).copied();
                if before.is_none() && self.vars.len() >= 1024 {
                    return Flow::Fail;
                }
                let next = integer(op, "value").unwrap_or_else(|| {
                    before
                        .unwrap_or_default()
                        .saturating_add(integer(op, "add").unwrap_or_default())
                });
                self.vars.insert(name.into(), next);
                self.changes
                    .entry(name.into())
                    .and_modify(|value| value.1 = next)
                    .or_insert((before, next));
                Flow::Next
            }
            Some("run") => integer(op, "event").map_or(Flow::Fail, |event| self.event(event, depth + 1)),
            _ => Flow::Fail,
        }
    }
}
