use std::collections::{BTreeMap, BTreeSet};

use cs_formats::events::Event;

use super::EventAssets;
use crate::ContentProblem;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleKind {
    Condition,
    Actions,
}

pub type RuleNames = BTreeMap<String, RuleKind>;

pub fn event_rules(event: &Event, register: &mut impl FnMut(&str, RuleKind)) {
    fn visit(value: &toml::Value, action: bool, register: &mut impl FnMut(&str, RuleKind)) {
        match value {
            toml::Value::Table(table) => operation(table, action, register),
            toml::Value::Array(entries) => entries.iter().for_each(|value| visit(value, action, register)),
            _ => {}
        }
    }
    fn operation(table: &toml::Table, action: bool, register: &mut impl FnMut(&str, RuleKind)) {
        if table.get("op").and_then(toml::Value::as_str) == Some("rule")
            && let Some(name) = table.get("name").and_then(toml::Value::as_str)
        {
            register(
                name,
                if action {
                    RuleKind::Actions
                } else {
                    RuleKind::Condition
                },
            );
        }
        for (key, value) in table {
            visit(value, action && key != "when", register);
        }
    }
    for condition in &event.conditions {
        operation(condition, false, register);
    }
    for action in &event.actions {
        operation(action, true, register);
    }
}

pub fn warn_missing_rules(
    sets: &EventAssets,
    exports: &BTreeSet<String>,
    warnings: &mut Vec<ContentProblem>,
) {
    for (file, set) in sets {
        for event in &set.events {
            let mut reported = BTreeSet::new();
            event_rules(event, &mut |name, _| {
                if !exports.contains(name) && reported.insert(name.to_owned()) {
                    warnings.push(ContentProblem::asset(
                        file.to_string(),
                        format!("event {}: undefined rule {name}", event.id),
                    ));
                }
            });
        }
    }
}
