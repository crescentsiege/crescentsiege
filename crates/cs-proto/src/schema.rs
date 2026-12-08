//! In-memory compatibility check for release tooling (VER-006).

mod model;

use std::collections::BTreeSet;
use std::fmt;

pub use model::SchemaError;

use model::{Field, Schema, Type};

/// The canonical schema used to build this crate.
pub const MESSAGE_SCHEMA: &str = include_str!("../protocol/messages.toml");
pub use crate::OPERATOR_EXTENSION_IDS;

/// One schema edit that requires a major increase or makes the candidate invalid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompatibilityIssue {
    pub subject: String,
    pub detail: String,
}

impl fmt::Display for CompatibilityIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.subject, self.detail)
    }
}

/// Compare a candidate catalogue against the last released baseline.
///
/// Releases within a major may add messages, append variants to extensible enums, and append
/// trailing optional message fields. A new wire declaration must name a minor newer than the
/// baseline. Schema parse failures return an error; incompatible edits are collected as issues.
pub fn check_compatibility(baseline: &str, candidate: &str) -> Result<Vec<CompatibilityIssue>, SchemaError> {
    let baseline = Schema::parse(baseline)?;
    baseline.validate()?;
    let candidate = Schema::parse(candidate)?;
    let mut comparison = Comparison {
        baseline_minor: baseline.version.minor,
        candidate_minor: candidate.version.minor,
        issues: Vec::new(),
    };
    if candidate.version.major < baseline.version.major {
        comparison.issue("protocol", "major version went backwards");
    } else if candidate.version.major == baseline.version.major {
        if comparison.candidate_minor < comparison.baseline_minor {
            comparison.issue("protocol", "minor version went backwards");
        }
        comparison.compare(&baseline, &candidate);
    }
    if let Err(error) = candidate.validate() {
        comparison.issue("candidate schema", error.to_string());
    }
    Ok(comparison.issues)
}

struct Comparison {
    baseline_minor: u16,
    candidate_minor: u16,
    issues: Vec<CompatibilityIssue>,
}

impl Comparison {
    fn issue(&mut self, subject: impl Into<String>, detail: impl Into<String>) {
        self.issues.push(CompatibilityIssue {
            subject: subject.into(),
            detail: detail.into(),
        });
    }

    fn new_since(&mut self, subject: &str, since: u16) {
        if since <= self.baseline_minor || since > self.candidate_minor {
            self.issue(
                subject,
                format!("addition must use a minor newer than the baseline, found {since}"),
            );
        }
    }

    fn compare(&mut self, baseline: &Schema, candidate: &Schema) {
        for (name, value) in &baseline.entity_state_bits {
            if candidate.entity_state_bits.get(name) != Some(value) {
                self.issue(name, "entity state bit changed or removed");
            }
        }
        for old in &baseline.aliases {
            match candidate.aliases.iter().find(|new| new.name == old.name) {
                Some(new) if old.ty != new.ty => self.issue(&old.name, "alias type or bound changed"),
                None => self.issue(&old.name, "alias removed"),
                _ => {}
            }
        }
        for old in &baseline.structs {
            if let Some(new) = candidate.structs.iter().find(|new| new.name == old.name) {
                self.fields(&old.name, &old.fields, &new.fields, false);
            } else {
                self.issue(&old.name, "struct removed");
            }
        }
        for old in &baseline.enums {
            let Some(new) = candidate.enums.iter().find(|new| new.name == old.name) else {
                self.issue(&old.name, "enum removed");
                continue;
            };
            if old.repr != new.repr {
                self.issue(&old.name, "enum representation changed");
            }
            if old.extensible != new.extensible {
                self.issue(&old.name, "enum extensibility changed");
            }
            for (index, prior) in old.values.iter().enumerate() {
                let subject = format!("{}.{}", old.name, prior.name);
                if let Some((position, value)) = new
                    .values
                    .iter()
                    .enumerate()
                    .find(|(_, value)| value.name == prior.name)
                {
                    if position != index {
                        self.issue(&subject, "enum value reordered");
                    }
                    if prior.value != value.value {
                        self.issue(&subject, "enum discriminant changed");
                    }
                    if prior.since != value.since {
                        self.issue(&subject, "enum introduction version changed");
                    }
                    if prior.payload != value.payload {
                        self.issue(&subject, "enum payload changed");
                    }
                } else {
                    self.issue(&subject, "enum value removed");
                }
            }
            for (index, added) in new.values.iter().enumerate() {
                if old.values.iter().any(|value| value.name == added.name) {
                    continue;
                }
                let subject = format!("{}.{}", old.name, added.name);
                if !old.extensible {
                    self.issue(&subject, "value added to a closed enum");
                }
                if index < old.values.len() || old.values.iter().any(|prior| prior.value >= added.value) {
                    self.issue(
                        &subject,
                        "new enum value must append after existing values and discriminants",
                    );
                }
                self.new_since(&subject, added.since);
            }
        }
        for old in &baseline.messages {
            if let Some(reuse) = candidate
                .messages
                .iter()
                .find(|new| new.id == old.id && new.name != old.name)
            {
                self.issue(
                    &reuse.name,
                    format!("ID {:#06x} reused from {}", old.id, old.name),
                );
            }
            let Some(new) = candidate.messages.iter().find(|new| new.name == old.name) else {
                self.issue(&old.name, "message removed");
                continue;
            };
            if old.id != new.id {
                self.issue(&old.name, "message ID changed");
            }
            if old.direction != new.direction {
                self.issue(&old.name, "message direction changed");
            }
            if old.states.iter().collect::<BTreeSet<_>>() != new.states.iter().collect::<BTreeSet<_>>() {
                self.issue(&old.name, "valid states changed");
            }
            let server_states = |message: &model::Message| {
                message
                    .server_states
                    .as_ref()
                    .unwrap_or(&message.states)
                    .iter()
                    .copied()
                    .collect::<BTreeSet<_>>()
            };
            if server_states(old) != server_states(new)
                && (old.server_states.is_some() || new.server_states.is_some())
            {
                self.issue(&old.name, "valid server states changed");
            }
            if old.reliable != new.reliable {
                self.issue(&old.name, "reliability changed");
            }
            if old.class != new.class {
                self.issue(&old.name, "rate-limit class changed");
            }
            if old.transition != new.transition {
                self.issue(&old.name, "server state transition changed");
            }
            if old.check != new.check || old.client_check != new.client_check {
                self.issue(&old.name, "message validation changed");
            }
            if old.since != new.since {
                self.issue(&old.name, "message introduction version changed");
            }
            self.fields(&old.name, &old.fields, &new.fields, !old.fixed_minor_zero());
        }
        for new in &candidate.messages {
            if baseline.messages.iter().all(|old| old.name != new.name) {
                self.new_since(&new.name, new.since);
            }
        }
    }

    fn fields(&mut self, owner: &str, old: &[Field], new: &[Field], message: bool) {
        for (index, field) in old.iter().enumerate() {
            let subject = format!("{owner}.{}", field.name);
            if let Some((position, next)) = new.iter().enumerate().find(|(_, value)| value.name == field.name)
            {
                if index != position {
                    self.issue(&subject, "field reordered");
                }
                if field.ty != next.ty {
                    self.issue(&subject, "field type or bound changed");
                }
                if field.since != next.since {
                    self.issue(&subject, "field introduction version changed");
                }
                if field.trailing != next.trailing {
                    self.issue(&subject, "trailing encoding changed");
                }
                if field.range != next.range
                    || field.encode_range != next.encode_range
                    || field.check != next.check
                {
                    self.issue(&subject, "field validation changed");
                }
            } else {
                self.issue(&subject, "field removed");
            }
        }
        for (index, field) in new.iter().enumerate() {
            if old.iter().any(|prior| prior.name == field.name) {
                continue;
            }
            let subject = format!("{owner}.{}", field.name);
            if !message || index < old.len() || !field.trailing || !matches!(field.ty, Type::Optional(_)) {
                self.issue(&subject, "only a trailing optional message field may be added");
            }
            self.new_since(&subject, field.since);
        }
    }
}
