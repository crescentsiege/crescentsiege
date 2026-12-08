//! Helpers for profile entries shared by the HUD and entity registrars.

use serde::de::DeserializeOwned;

use crate::{Profile, ProfileValue, RecordField, ValueType};

pub(super) fn optional(ty: ValueType) -> ValueType {
    ValueType::Optional(Box::new(ty))
}

pub(super) fn record(required: &[(&str, ValueType)], optional: &[(&str, ValueType)]) -> ValueType {
    ValueType::Record(
        [(required, false), (optional, true)]
            .into_iter()
            .flat_map(|(fields, optional)| {
                fields.iter().map(move |(name, ty)| RecordField {
                    name: (*name).to_owned(),
                    ty: ty.clone(),
                    optional,
                })
            })
            .collect(),
    )
}

pub(super) fn map(key: ValueType, value: ValueType, max_items: u32) -> ValueType {
    ValueType::Map {
        key: Box::new(key),
        value: Box::new(value),
        max_items,
    }
}

pub(super) fn numeric_key(min: u16, max: u16) -> ValueType {
    ValueType::Enum {
        values: (min..=max).map(|id| id.to_string()).collect(),
    }
}

pub(super) fn symbol(max_len: u32) -> ValueType {
    ValueType::Symbol { max_len }
}

pub(super) fn array(item: ValueType, max: u32) -> ValueType {
    ValueType::list(item, 0, max)
}

/// Read a value previously normalized by the schema. Omitted fields use their serde defaults.
pub(super) fn read<T: DeserializeOwned>(profile: &Profile, key: &str) -> Option<T> {
    to_toml(profile.get(key)?)?.try_into().ok()
}

fn to_toml(value: &ProfileValue) -> Option<toml::Value> {
    use ProfileValue as V;
    Some(match value {
        V::Unset => return None,
        V::Bool(value) => toml::Value::Boolean(*value),
        V::Int(value) => toml::Value::Integer(*value),
        V::Float(value) => toml::Value::Float(*value),
        V::Str(value) => toml::Value::String(value.clone()),
        V::Duration(value) => toml::Value::String(crate::value::format_duration(*value)),
        V::List(values) => toml::Value::Array(values.iter().map(to_toml).collect::<Option<_>>()?),
        V::Record(fields) => toml::Value::Table(
            fields
                .iter()
                .filter_map(|(name, value)| Some((name.clone(), to_toml(value)?)))
                .collect(),
        ),
    })
}

macro_rules! scalar_settings {
    ($name:ident, $register:ident, {
        $($field:ident: $type:ty = $default:expr, $key:literal, $kind:ident($value_type:expr), $description:literal;)*
    }) => {
        #[derive(Debug, Clone, PartialEq)]
        pub struct $name {
            $(pub $field: $type,)*
        }

        impl Default for $name {
            fn default() -> Self {
                Self { $($field: $default,)* }
            }
        }

        impl $name {
            pub fn from_profile(profile: &crate::Profile) -> Self {
                Self { $($field: crate::engine::profile_fields::read(profile, $key).unwrap_or_else(|| $default),)* }
            }
        }

        fn $register(schema: &mut crate::ProfileSchema) -> Result<(), crate::RegisterError> {
            $(schema.register(crate::Entry::$kind($key, $value_type, $default, $description))?;)*
            Ok(())
        }
    }
}

pub(super) use scalar_settings;

pub(super) fn check_asset(
    source: &dyn crate::ProfileSource,
    file: &str,
    key: &str,
    id: &str,
    kind: &str,
    problems: &mut Vec<crate::Problem>,
) {
    if !source.is_complete() {
        return;
    }
    let message = match source.asset_kind(id) {
        Some(actual) if actual.as_str() == kind => return,
        Some(actual) => format!("expected {kind} asset, found {} for {id:?}", actual.as_str()),
        None => match source.list("") {
            Ok(ids) if ids.iter().any(|asset| asset == id) => return,
            Ok(_) => format!("unknown {kind} asset {id:?}"),
            Err(error) => error.to_string(),
        },
    };
    problems.push(crate::Problem::key(
        file,
        key,
        crate::ProblemKind::Invalid(message),
    ));
}
