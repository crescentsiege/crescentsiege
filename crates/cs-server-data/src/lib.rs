//! Contextual checks over decoded server content, used by the packer and the server.

use std::fmt;

use cs_formats::table::{RowRef, Value};

pub mod events;
pub mod mall;
pub mod profiles;
pub mod zones;

/// One problem or warning from content validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentProblem {
    pub asset: Option<String>,
    pub message: String,
}

impl ContentProblem {
    #[must_use]
    pub fn release(message: impl Into<String>) -> Self {
        Self {
            asset: None,
            message: message.into(),
        }
    }

    #[must_use]
    pub fn asset(asset: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            asset: Some(asset.into()),
            message: message.into(),
        }
    }
}

impl fmt::Display for ContentProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.asset {
            Some(asset) => write!(f, "{asset}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

#[derive(Debug, Default)]
pub struct ContentDiagnostics {
    pub problems: Vec<ContentProblem>,
    pub warnings: Vec<ContentProblem>,
}

fn uint(row: &RowRef<'_>, field: &str) -> Option<u64> {
    match row.get(field) {
        Some(Value::UInt(value)) => Some(value),
        _ => None,
    }
}
