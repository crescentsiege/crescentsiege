//! Reference checks shared by packaging callers that supply the asset context.

use std::collections::{BTreeMap, BTreeSet};

use toml::{Table, Value};

use super::{Error, Event, EventSet};

/// A reference in an event set. The caller supplies the current zone and package scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reference<'a> {
    Event(u32),
    Quest(u32),
    Item(u32),
    Template(u32),
    Portrait(u32),
    String(&'a str),
    Bind(u32),
    Warp(u32),
}

impl EventSet {
    /// Checks every explicit reference in this set. Local event IDs are resolved first.
    pub fn check_references(&self, mut exists: impl FnMut(Reference<'_>) -> bool) -> Result<(), Error> {
        self.check()?;
        let ids: BTreeSet<_> = self.events.iter().map(|event| event.id).collect();
        for event in &self.events {
            let mut resolve = |reference| {
                if matches!(reference, Reference::Event(id) if ids.contains(&id)) || exists(reference) {
                    Ok(())
                } else {
                    Err(Error::Invalid(format!(
                        "event {}: missing {reference:?}",
                        event.id
                    )))
                }
            };
            if let Some(otherwise) = event.otherwise {
                resolve(Reference::Event(otherwise))?;
            }
            for operation in event.conditions.iter().chain(&event.actions) {
                references(operation, &mut resolve)?;
            }
        }
        Ok(())
    }

    /// Checks all events reachable from a schedule in the global set (NQS-113).
    pub fn check_world_event(&self, id: u32) -> Result<(), Error> {
        self.check()?;
        let events: BTreeMap<_, _> = self.events.iter().map(|event| (event.id, event)).collect();
        let mut visited = BTreeSet::new();
        let mut pending = vec![id];
        while let Some(id) = pending.pop() {
            if !visited.insert(id) {
                continue;
            }
            let event = events
                .get(&id)
                .ok_or_else(|| Error::Invalid(format!("missing global event {id}")))?;
            validate_world_operations(event)?;
            pending.extend(event.otherwise);
            for action in &event.actions {
                pending.extend(index(action, "event"));
                pending.extend(index(action, "on_fail"));
            }
        }
        Ok(())
    }
}

fn index(table: &Table, field: &str) -> Option<u32> {
    u32::try_from(table.get(field)?.as_integer()?).ok()
}

fn references<'a>(
    operation: &'a Table,
    resolve: &mut impl FnMut(Reference<'a>) -> Result<(), Error>,
) -> Result<(), Error> {
    for (field, reference) in [
        ("event", Reference::Event as fn(u32) -> _),
        ("on_fail", Reference::Event),
        ("quest", Reference::Quest),
        ("item", Reference::Item),
        ("portrait", Reference::Portrait),
        ("bind", Reference::Bind),
        ("warp", Reference::Warp),
    ] {
        if let Some(id) = index(operation, field).filter(|&id| field != "portrait" || id != 0) {
            resolve(reference(id))?;
        }
    }
    for field in ["text", "title", "label"] {
        if let Some(id) = operation.get(field).and_then(Value::as_str) {
            resolve(Reference::String(id))?;
        }
    }
    if operation.get("op").and_then(Value::as_str) == Some("npc")
        && let Some(templates) = operation.get("in").and_then(Value::as_array)
    {
        for template in templates {
            if let Some(id) = template.as_integer().and_then(|value| u32::try_from(value).ok()) {
                resolve(Reference::Template(id))?;
            }
        }
    }
    if let Some(announcement) = operation.get("announce").and_then(Value::as_table) {
        references(announcement, resolve)?;
    }
    for field in ["when", "any", "choices"] {
        if let Some(list) = operation.get(field).and_then(Value::as_array) {
            for entry in list.iter().filter_map(Value::as_table) {
                references(entry, resolve)?;
            }
        }
    }
    Ok(())
}

fn validate_world_operations(event: &Event) -> Result<(), Error> {
    for (operations, allowed) in [
        (
            &event.conditions,
            &["world_var", "time", "random", "always", "never"][..],
        ),
        (&event.actions, &["notice", "set_world_var", "run"][..]),
    ] {
        for op in operations
            .iter()
            .filter_map(|op| op.get("op").and_then(Value::as_str))
        {
            if !allowed.contains(&op) {
                return Err(Error::Invalid(format!(
                    "event {}: {op} is unavailable in world context",
                    event.id
                )));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_event_references_take_precedence_over_the_global_set() {
        let set =
            EventSet::from_slice(b"format=1\n[[event]]\nid=1\nelse=2\n[[event]]\nid=2\nelse=3").unwrap();
        assert!(
            set.check_references(|reference| reference == Reference::Event(3))
                .is_ok()
        );
        assert!(set.check_references(|_| false).is_err());
    }

    #[test]
    fn schedule_checks_fallbacks_and_allows_cycles() {
        let input = "format=1\n[[event]]\nid=1\nelse=2\n[[event]]\nid=2\ndo=[{op='run', event=1}]";
        let set = EventSet::from_slice(input.as_bytes()).unwrap();
        assert!(set.check_world_event(1).is_ok());
        let set = EventSet::from_slice(input.replace("op='run', event=1", "op='stop'").as_bytes()).unwrap();
        assert!(set.check_world_event(1).is_err());
    }
}
