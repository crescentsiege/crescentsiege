//! Size and count limits for content packages.

use std::fmt;

use crate::Error;

/// Configurable limits. Byte limits apply to uncompressed data and are inclusive.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limits {
    pub max_asset_size: u64,
    pub max_manifest_size: u64,
    pub max_assets_per_package: usize,
    pub max_packages_per_release: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_asset_size: 256 * 1024 * 1024,
            max_manifest_size: 64 * 1024 * 1024,
            max_assets_per_package: 1_000_000,
            max_packages_per_release: 64,
        }
    }
}

/// The limit that was exceeded.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Limit {
    AssetSize,
    ManifestSize,
    AssetsPerPackage,
    PackagesPerRelease,
}

impl Limit {
    pub(crate) fn check(self, actual: u64, maximum: u64) -> Result<(), Error> {
        if actual > maximum {
            return Err(Error::LimitExceeded {
                limit: self,
                actual,
                maximum,
            });
        }
        Ok(())
    }
}

impl fmt::Display for Limit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::AssetSize => "asset byte size",
            Self::ManifestSize => "manifest byte size",
            Self::AssetsPerPackage => "assets per package",
            Self::PackagesPerRelease => "packages per release",
        })
    }
}
