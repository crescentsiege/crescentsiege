use std::ops::RangeInclusive;

use crate::character::plug::{
    DescError,
    toml_util::{self, Tbl},
};

use super::{BUNDLE_SUFFIX, ReferenceError};

/// Maximum accepted TOML descriptor size, including whitespace and comments.
pub const MAX_DESCRIPTOR_BYTES: usize = 64 * 1024;

/// A TOML descriptor error with its source file and, for field errors, the offending key.
#[derive(Debug, thiserror::Error)]
#[error("{file}: {source}")]
pub struct DescriptorError {
    pub file: String,
    #[source]
    pub source: DescError,
}

impl DescriptorError {
    pub fn key(&self) -> Option<&str> {
        self.source.key()
    }

    pub(super) fn new(file: &str, source: DescError) -> Self {
        Self {
            file: file.to_owned(),
            source,
        }
    }

    pub(super) fn reference(file: &str, error: ReferenceError) -> Self {
        Self::new(
            file,
            toml_util::field(error.key, format!("{:?} {}", error.id, error.reason)),
        )
    }
}

pub(super) fn parse<T>(
    file: &str,
    bytes: &[u8],
    read: impl FnOnce(&Tbl<'_>) -> Result<T, DescError>,
) -> Result<T, DescriptorError> {
    toml_util::parse_root(bytes, MAX_DESCRIPTOR_BYTES)
        .and_then(|root| read(&Tbl::root(&root)))
        .map_err(|source| DescriptorError::new(file, source))
}

pub(super) fn tables<'a>(t: &Tbl<'a>, key: &str, max: usize) -> Result<Option<&'a [toml::Value]>, DescError> {
    t.get(key)
        .map(|values| toml_util::array(values, &t.key(key), 1, max))
        .transpose()
}

pub(super) fn table_item<'a>(value: &'a toml::Value, at: String) -> Result<Tbl<'a>, DescError> {
    let Some(table) = value.as_table() else {
        return Err(toml_util::field(at, "must be a table"));
    };
    Ok(Tbl::at(table, at))
}

pub(super) fn bundle(t: &Tbl<'_>, key: &str) -> Result<Option<String>, DescError> {
    let id = t.asset_id(key)?;
    if id.as_deref().is_some_and(|id| !id.ends_with(BUNDLE_SUFFIX)) {
        return Err(t.err(key, "must name a .cseffect bundle"));
    }
    Ok(id)
}

pub(super) fn required_bundle(t: &Tbl<'_>, key: &str) -> Result<String, DescError> {
    bundle(t, key)?.ok_or_else(|| t.err(key, "is required"))
}

pub(super) fn float(
    t: &Tbl<'_>,
    key: &str,
    default: f32,
    bounds: RangeInclusive<f32>,
) -> Result<f32, DescError> {
    t.get(key).map_or(Ok(default), |value| {
        let key = t.key(key);
        check_float(toml_util::float_value(value, &key)?, &key, &bounds)
    })
}

pub(super) fn vector<const N: usize>(
    t: &Tbl<'_>,
    key: &str,
    default: [f32; N],
    bounds: RangeInclusive<f32>,
) -> Result<[f32; N], DescError> {
    let Some(values) = t.floats(key)? else {
        return Ok(default);
    };
    for (index, value) in values.iter().copied().enumerate() {
        if !bounds.contains(&value) {
            check_float(value, &format!("{}[{index}]", t.key(key)), &bounds)?;
        }
    }
    Ok(values)
}

fn check_float(value: f32, key: &str, bounds: &RangeInclusive<f32>) -> Result<f32, DescError> {
    if bounds.contains(&value) {
        Ok(value)
    } else {
        Err(toml_util::field(
            key,
            format!("{value} is outside {}..={}", bounds.start(), bounds.end()),
        ))
    }
}

pub(super) fn integer(t: &Tbl<'_>, key: &str, default: u32, min: u32, max: u32) -> Result<u32, DescError> {
    t.get(key).map_or(Ok(default), |value| {
        toml_util::int_value(value, &t.key(key), min, max)
    })
}
