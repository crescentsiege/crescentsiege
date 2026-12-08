//! Schema files `tables/<name>.schema.toml` (TBL-010). The format is documented in `docs/formats/table.md`.

use super::error::SchemaError;
use super::schema::{ColumnDef, ColumnType, KeyType, MAX_COLUMNS, MAX_UNIQUE_SETS, ScalarType, Schema};
use super::value::InputValue;

const COLUMN_KEYS: &[&str] = &[
    "name",
    "type",
    "key",
    "unique",
    "nullable",
    "default",
    "min",
    "max",
    "max_len",
    "max_items",
    "values",
    "kinds",
    "table",
    "key_type",
    "fields",
];

fn toml_to_input(v: &toml::Value) -> Option<InputValue> {
    Some(match v {
        toml::Value::String(s) => InputValue::Str(s.clone()),
        toml::Value::Integer(i) => InputValue::Int(i128::from(*i)),
        toml::Value::Float(f) => InputValue::Float(*f),
        toml::Value::Boolean(b) => InputValue::Bool(*b),
        toml::Value::Table(t) => InputValue::record(
            t.iter()
                .map(|(k, v)| Some((k.clone(), toml_to_input(v)?)))
                .collect::<Option<_>>()?,
        ),
        toml::Value::Array(a) => InputValue::List(a.iter().map(toml_to_input).collect::<Option<_>>()?),
        toml::Value::Datetime(_) => return None,
    })
}

struct Col<'a> {
    at: String,
    table: &'a toml::Table,
}

impl Col<'_> {
    fn wrong(&self, key: &str, expected: &'static str) -> SchemaError {
        SchemaError::WrongKeyType {
            at: self.at.clone(),
            key: key.to_owned(),
            expected,
        }
    }

    fn str(&self, key: &str) -> Result<Option<&str>, SchemaError> {
        match self.table.get(key) {
            None => Ok(None),
            Some(v) => v.as_str().map(Some).ok_or_else(|| self.wrong(key, "a string")),
        }
    }

    fn bool(&self, key: &str) -> Result<bool, SchemaError> {
        match self.table.get(key) {
            None => Ok(false),
            Some(v) => v.as_bool().ok_or_else(|| self.wrong(key, "a boolean")),
        }
    }

    fn u32(&self, key: &str) -> Result<Option<u32>, SchemaError> {
        match self.table.get(key) {
            None => Ok(None),
            Some(v) => v
                .as_integer()
                .and_then(|i| u32::try_from(i).ok())
                .map(Some)
                .ok_or_else(|| self.wrong(key, "a non-negative integer")),
        }
    }

    fn strs(&self, key: &str) -> Result<Option<Vec<String>>, SchemaError> {
        match self.table.get(key) {
            None => Ok(None),
            Some(v) => v
                .as_array()
                .and_then(|a| {
                    a.iter()
                        .map(|x| x.as_str().map(str::to_owned))
                        .collect::<Option<Vec<_>>>()
                })
                .map(Some)
                .ok_or_else(|| self.wrong(key, "an array of strings")),
        }
    }

    fn parts(&self, key: &str) -> Result<Option<Vec<String>>, SchemaError> {
        if let Some(value) = self.table.get(key)
            && !value
                .as_array()
                .is_some_and(|parts| (2..=4).contains(&parts.len()))
        {
            return Err(self.wrong(key, "an array of two to four column names"));
        }
        self.strs(key)
    }

    fn not_applicable(&self, attr: &str, ty: &ColumnType) -> SchemaError {
        SchemaError::AttributeNotApplicable {
            at: self.at.clone(),
            attr: attr.to_owned(),
            ty: ty.to_string(),
        }
    }
}

fn parse_column(index: usize, table: &toml::Table, field: bool) -> Result<(ColumnDef, bool), SchemaError> {
    let name_hint = table.get("name").and_then(toml::Value::as_str).unwrap_or("?");
    let col = Col {
        at: format!("column {} (`{name_hint}`)", index + 1),
        table,
    };
    if let Some(k) = table.keys().find(|k| !COLUMN_KEYS.contains(&k.as_str())) {
        return Err(SchemaError::UnknownKey {
            at: col.at.clone(),
            key: k.clone(),
        });
    }
    let missing = |key: &str| SchemaError::MissingKey {
        at: col.at.clone(),
        key: key.to_owned(),
    };
    let name = col.str("name")?.ok_or_else(|| missing("name"))?.to_owned();
    let ty_expr = col.str("type")?.ok_or_else(|| missing("type"))?;
    let mut ty = ColumnType::parse(ty_expr).map_err(|reason| SchemaError::InvalidType {
        at: col.at.clone(),
        ty: ty_expr.to_owned(),
        reason,
    })?;

    if field
        && (matches!(ty.item(), ScalarType::Record(_))
            || ["fields", "key", "unique"]
                .iter()
                .any(|key| table.contains_key(*key)))
    {
        return Err(col.wrong("type", "a scalar, scalar array or scalar list field"));
    }
    match (ty.item_mut(), table.get("fields")) {
        (ScalarType::Record(fields), Some(value)) => {
            let entries = value
                .as_array()
                .filter(|entries| (1..=super::schema::MAX_RECORD_FIELDS).contains(&entries.len()))
                .ok_or_else(|| col.wrong("fields", "an array of one to 32 field definitions"))?;
            for (i, entry) in entries.iter().enumerate() {
                let entry = entry
                    .as_table()
                    .ok_or_else(|| col.wrong("fields", "an array of field definitions"))?;
                fields.push(parse_column(i, entry, true)?.0);
            }
        }
        (ScalarType::Record(_), None) => return Err(missing("fields")),
        (_, Some(_)) => return Err(col.not_applicable("fields", &ty)),
        (_, None) => {}
    }

    // Attributes, each only where it applies.
    let display_ty = ty.clone();
    for attr in ["min", "max"] {
        let Some(v) = table.get(attr) else { continue };
        let bound_int = v.as_integer().map(i128::from);
        #[allow(clippy::cast_precision_loss)]
        let bound_float = v.as_float().or_else(|| v.as_integer().map(|i| i as f64));
        match ty.item_mut() {
            ScalarType::Int { min, max, .. } => {
                let b = bound_int.ok_or_else(|| col.wrong(attr, "an integer"))?;
                if attr == "min" {
                    *min = Some(b)
                } else {
                    *max = Some(b)
                }
            }
            ScalarType::Float { min, max, .. } => {
                let b = bound_float.ok_or_else(|| col.wrong(attr, "a number"))?;
                if attr == "min" {
                    *min = Some(b)
                } else {
                    *max = Some(b)
                }
            }
            _ => return Err(col.not_applicable(attr, &display_ty)),
        }
    }
    if let Some(n) = col.u32("max_len")? {
        match ty.item_mut() {
            ScalarType::String { max_len } => *max_len = n,
            _ => return Err(col.not_applicable("max_len", &display_ty)),
        }
    }
    if let Some(n) = col.u32("max_items")? {
        match &mut ty {
            ColumnType::List { max_items, .. } => *max_items = n,
            _ => return Err(col.not_applicable("max_items", &display_ty)),
        }
    }
    let values = col.strs("values")?;
    match (ty.item_mut(), values) {
        (ScalarType::Enum { values } | ScalarType::Flags { values }, Some(v)) => *values = v,
        (ScalarType::Enum { .. } | ScalarType::Flags { .. }, None) => return Err(missing("values")),
        (_, Some(_)) => return Err(col.not_applicable("values", &display_ty)),
        (_, None) => {}
    }
    if let Some(k) = col.strs("kinds")? {
        match ty.item_mut() {
            ScalarType::Asset { kinds } => *kinds = k,
            _ => return Err(col.not_applicable("kinds", &display_ty)),
        }
    }
    let target = col.str("table")?;
    let key_type = col.str("key_type")?;
    match ty.item_mut() {
        ScalarType::Ref {
            table: t,
            key_type: kt,
        } => {
            *t = target.ok_or_else(|| missing("table"))?.to_owned();
            if let Some(k) = key_type {
                *kt =
                    KeyType::from_name(k).ok_or_else(|| col.wrong("key_type", "u32, i32, u64 or string"))?;
            }
        }
        _ => {
            if target.is_some() {
                return Err(col.not_applicable("table", &display_ty));
            }
            if key_type.is_some() {
                return Err(col.not_applicable("key_type", &display_ty));
            }
        }
    }

    let default = match table.get("default") {
        None => None,
        Some(v) => {
            Some(toml_to_input(v).ok_or_else(|| col.wrong("default", "a value of the column's type"))?)
        }
    };
    Ok((
        ColumnDef {
            name,
            ty,
            key: col.bool("key")?,
            nullable: col.bool("nullable")?,
            default,
        },
        col.bool("unique")?,
    ))
}

pub(crate) fn parse(source: &str) -> Result<Schema, SchemaError> {
    if source.len() > super::DEFAULT_MAX_TABLE_BYTES {
        return Err(SchemaError::Malformed("schema source exceeds size limit"));
    }
    let doc: toml::Table = toml::from_str(source).map_err(|e| SchemaError::Toml(e.to_string()))?;
    if let Some(k) = doc
        .keys()
        .find(|k| !matches!(k.as_str(), "column" | "unique" | "key" | "ref"))
    {
        return Err(SchemaError::UnknownKey {
            at: "top level".to_owned(),
            key: k.clone(),
        });
    }
    let columns = match doc.get("column") {
        None => return Err(SchemaError::NoColumns),
        Some(toml::Value::Array(a)) => a,
        Some(_) => {
            return Err(SchemaError::WrongKeyType {
                at: "top level".to_owned(),
                key: "column".to_owned(),
                expected: "an array of tables (`[[column]]`)",
            });
        }
    };
    if columns.len() > MAX_COLUMNS {
        return Err(SchemaError::TooManyColumns {
            count: columns.len(),
            max: MAX_COLUMNS,
        });
    }
    let mut sets = Vec::new();
    if let Some(unique) = doc.get("unique") {
        let wrong = || SchemaError::WrongKeyType {
            at: "top level".to_owned(),
            key: "unique".to_owned(),
            expected: "an array of arrays of column names",
        };
        let entries = unique.as_array().ok_or_else(wrong)?;
        if entries.len() > MAX_UNIQUE_SETS {
            return Err(SchemaError::UniqueSet("too many sets".to_owned()));
        }
        for entry in entries {
            let names = entry.as_array().ok_or_else(wrong)?;
            if !(1..=4).contains(&names.len()) {
                return Err(SchemaError::UniqueSet("expected one to four columns".to_owned()));
            }
            sets.push(
                names
                    .iter()
                    .map(|name| name.as_str().map(str::to_owned).ok_or_else(wrong))
                    .collect::<Result<Vec<_>, _>>()?,
            );
        }
    }
    let mut defs = Vec::with_capacity(columns.len());
    for (i, c) in columns.iter().enumerate() {
        let t = c.as_table().ok_or_else(|| SchemaError::WrongKeyType {
            at: "top level".to_owned(),
            key: "column".to_owned(),
            expected: "an array of tables (`[[column]]`)",
        })?;
        let (def, unique) = parse_column(i, t, false)?;
        if unique {
            sets.push(vec![def.name.clone()]);
        }
        defs.push(def);
    }
    let root = Col {
        at: "top level".to_owned(),
        table: &doc,
    };
    let key = root.parts("key")?;
    let mut references = Vec::new();
    if let Some(value) = doc.get("ref") {
        let entries = value
            .as_array()
            .ok_or_else(|| root.wrong("ref", "an array of tables"))?;
        if entries.len() > super::MAX_COLUMNS {
            return Err(SchemaError::Malformed("too many multi-column references"));
        }
        for entry in entries {
            let table = entry
                .as_table()
                .ok_or_else(|| root.wrong("ref", "an array of tables"))?;
            let reference = Col {
                at: "multi-column reference".to_owned(),
                table,
            };
            if let Some(key) = table
                .keys()
                .find(|key| !matches!(key.as_str(), "columns" | "table"))
            {
                return Err(SchemaError::UnknownKey {
                    at: reference.at,
                    key: key.clone(),
                });
            }
            references.push(super::schema::MultiRef {
                columns: reference
                    .parts("columns")?
                    .ok_or(SchemaError::Malformed("reference needs columns"))?,
                table: reference
                    .str("table")?
                    .ok_or(SchemaError::Malformed("reference needs table"))?
                    .to_owned(),
            });
        }
    }
    Schema::with_constraints(defs, key, sets, references)
}
