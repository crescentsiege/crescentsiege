//! Logical asset identifiers used for references between assets.

use std::{fmt, str::FromStr};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A package asset's stable logical name. Use this type for references between assets.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct AssetId(String);

impl AssetId {
    pub const MAX_BYTES: usize = 255;

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AssetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why a string cannot serve as an asset ID.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum AssetIdError {
    #[error("asset ID is {0} bytes; the maximum is 255")]
    TooLong(usize),
    #[error("asset ID contains an empty segment")]
    EmptySegment,
    #[error("asset ID contains a '.' or '..' segment")]
    DotSegment,
    #[error("asset ID contains invalid character {0:?}")]
    InvalidCharacter(char),
}

impl FromStr for AssetId {
    type Err = AssetIdError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.len() > Self::MAX_BYTES {
            return Err(AssetIdError::TooLong(value.len()));
        }
        for segment in value.split('/') {
            match segment {
                "" => return Err(AssetIdError::EmptySegment),
                "." | ".." => return Err(AssetIdError::DotSegment),
                _ => {}
            }
            if let Some(ch) = segment
                .chars()
                .find(|ch| !matches!(ch, 'a'..='z' | '0'..='9' | '_' | '.' | '-'))
            {
                return Err(AssetIdError::InvalidCharacter(ch));
            }
        }
        Ok(Self(value.to_owned()))
    }
}

impl Serialize for AssetId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for AssetId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        crate::text::deserialize_parsed(deserializer, "a valid asset ID")
    }
}
