//! Registration points for quest records, the party actor and object services.

use toml::Table;

use super::{Flow, Run, integer};
use crate::zone::events::conditions::range;

pub(super) fn condition(name: &str, run: &Run<'_>, op: &Table) -> bool {
    match name {
        "party" => {
            let id = run.character.id;
            let party = run
                .zone
                .simulation
                .parties(run.zone.world)
                .and_then(|parties| parties.snapshot(id));
            let matches = |key: &str, actual| {
                op.get(key)
                    .and_then(toml::Value::as_bool)
                    .is_none_or(|expected| expected == actual)
            };
            matches("member", party.is_some())
                && matches("leader", party.as_ref().is_some_and(|party| party.leader == id))
                && range(
                    party
                        .as_ref()
                        .and_then(|party| u8::try_from(party.members.len()).ok())
                        .unwrap_or_default(),
                    op,
                    "size_min",
                    "size_max",
                )
        }
        "quest" | "completions" => super::quests::condition(run, name, op),
        _ => false,
    }
}

pub(super) fn action(name: &str, run: &mut Run<'_>, op: &Table, depth: usize) -> Flow {
    match name {
        "bind" => {
            let Some(id) = integer(op, "bind") else {
                return Flow::Fail;
            };
            let zone = &run.zone.map.server;
            // ROM-004 (Q-2651): no binding in an event room.
            if run.zone.room != 0 || !zone.data.binds.iter().any(|bind| bind.id == id) {
                return Flow::Fail;
            }
            run.character.state.events.bind = Some((zone.id, id));
            Flow::Next
        }
        "quest_start" | "quest_set" | "quest_counter" | "quest_complete" | "quest_abandon" => {
            run.quest_action(name, op, depth)
        }
        _ => Flow::Fail,
    }
}
