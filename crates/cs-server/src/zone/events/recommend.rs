//! HLS-010: stage recommendation effects in the target's event transaction.

use cs_formats::events::{Event, EventSet, FORMAT_VERSION};
use cs_proto::EntityId;
use cs_script::{Value, ValueType as T};
use toml::Table;

use super::{Answer, Audience, Flow, Invocation, Program, Run, Zone, actions, text};

pub(in crate::zone) fn recommend_output() -> T {
    let variable = |field: &str| {
        T::Record(vec![
            (
                "op".into(),
                T::Enum(vec!["set_var".into(), "set_world_var".into()]),
            ),
            ("name".into(), T::string_max(32)),
            (field.into(), T::int()),
        ])
    };
    let notice = T::Record(vec![
        ("op".into(), T::Enum(vec!["notice".into()])),
        ("kind".into(), T::string_max(32)),
        ("text".into(), T::StringId),
        ("args".into(), T::optional(T::list_max(T::string_max(64), 8))),
        (
            "to".into(),
            T::optional(T::Enum(vec!["self".into(), "target".into(), "sender".into()])),
        ),
    ]);
    T::optional(T::list_max(
        T::OneOf(vec![variable("value"), variable("add"), notice]),
        64,
    ))
}

pub(super) struct Recommendation {
    sender: EntityId,
    actions: Vec<Table>,
}

impl Zone {
    pub(in crate::zone) fn start_recommendation(
        &mut self,
        sender: EntityId,
        target: EntityId,
        actions: Vec<Value>,
    ) {
        let Some(actions) = actions
            .into_iter()
            .map(actions::script_action)
            .collect::<Option<Vec<_>>>()
        else {
            return;
        };
        // Direct recipients are specific to recommendations. Validate the remaining fields
        // and string references with the same checks as a generated event action.
        let mut event = Event {
            id: 0,
            otherwise: None,
            conditions: Vec::new(),
            actions: actions.clone(),
        };
        for action in &mut event.actions {
            action.remove("to");
        }
        let set = EventSet {
            format: FORMAT_VERSION,
            events: vec![event],
        };
        if let Err(error) = self
            .simulation
            .data
            .events
            .validate_generated(&set, &self.map.server.data)
        {
            tracing::warn!(%error, "invalid recommendation actions");
            return;
        }
        if self
            .event_queue
            .get(&target)
            .is_some_and(|queue| queue.len() >= self.simulation.data.events.max_runs)
        {
            tracing::debug!(target, "recommendation target event queue is full");
            return;
        }
        self.queue_event(
            target,
            Invocation {
                npc: None,
                program: Program::Recommend(Recommendation { sender, actions }),
                answer: Answer::default(),
                gm_reply: None,
                result: None,
            },
        );
    }
}

impl Recommendation {
    pub(super) fn stage(&self, run: &mut Run<'_>) -> Result<(), Flow> {
        for action in &self.actions {
            run.step()?;
            match text(action, "op") {
                Some("notice") => {
                    let recipient = if text(action, "to") == Some("sender") {
                        self.sender
                    } else {
                        run.player.spawn.id
                    };
                    run.effects
                        .push(actions::notice(action, Audience::Player(recipient)));
                }
                Some("set_var" | "set_world_var") => {
                    let flow = run.variable(action, text(action, "op") == Some("set_world_var"));
                    if flow != Flow::Next {
                        return Err(flow);
                    }
                }
                _ => return Err(Flow::Fail),
            }
        }
        Ok(())
    }
}
