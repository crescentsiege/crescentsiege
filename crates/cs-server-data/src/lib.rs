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

/// Compiles a table from TOML rows against a TOML schema, for the unit tests' content.
#[cfg(test)]
pub(crate) fn test_table(schema: &str, rows: &str) -> cs_formats::table::Table {
    use cs_formats::table::{KeyRef, Lookup, Schema, Table, source};

    let schema = Schema::from_toml(schema).unwrap();
    let compiled = source::compile_with_schema(
        &schema,
        "tables/test.toml",
        rows.as_bytes(),
        &|_: &str, _: KeyRef<'_>| Lookup::Found,
        &Default::default(),
    )
    .unwrap();
    Table::from_bytes_expecting(&compiled.bytes, &schema).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svd_004_problems_name_their_asset_when_they_have_one() {
        let asset = ContentProblem::asset("tables/npc_combat.cstbl", "row key 1, column menu: missing 4");
        assert_eq!(asset.asset.as_deref(), Some("tables/npc_combat.cstbl"));
        assert_eq!(
            asset.to_string(),
            "tables/npc_combat.cstbl: row key 1, column menu: missing 4"
        );
        let release = ContentProblem::release("missing global event set");
        assert_eq!(release.asset, None);
        assert_eq!(release.to_string(), "missing global event set");
    }
}
