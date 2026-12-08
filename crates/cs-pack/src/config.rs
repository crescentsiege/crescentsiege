use cs_pack_core::{AssetKind, BlobStore, Limits};
use cs_platform::config::{Config, Key, Kind, Registry, Value};
use serde::Deserialize;

use crate::{audio::OPUS_BITRATE_PER_CHANNEL, files::Result};

/// Settings from the package descriptor (AUF-002). Bitrates are in kbit/s per channel.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct AudioSettings {
    sound_bitrate: u16,
    music_bitrate: u16,
    pub(crate) encode_flac: bool,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            sound_bitrate: 32,
            music_bitrate: 64,
            encode_flac: false,
        }
    }
}

impl AudioSettings {
    pub(crate) fn validate(&self) -> Result<()> {
        for (key, value) in [
            ("sound_bitrate", self.sound_bitrate),
            ("music_bitrate", self.music_bitrate),
        ] {
            if !OPUS_BITRATE_PER_CHANNEL.contains(&value) {
                return Err(format!(
                    "audio.{key} must be in {}..={} kbit/s per channel",
                    OPUS_BITRATE_PER_CHANNEL.start(),
                    OPUS_BITRATE_PER_CHANNEL.end(),
                )
                .into());
            }
        }
        Ok(())
    }

    pub(crate) fn bitrate(&self, kind: AssetKind) -> u16 {
        if kind == AssetKind::Music {
            self.music_bitrate
        } else {
            self.sound_bitrate
        }
    }
}

pub(crate) fn registry() -> Result<Registry> {
    let level = zstd::compression_level_range();
    Ok(Registry::new([
        Key::new(
            "pack",
            "compression_level",
            Kind::Integer(i64::from(*level.start())..=i64::from(*level.end())),
            "19",
            "Zstd compression level for new asset and package manifest blobs.",
        ),
        Key::new(
            "pack",
            "max_asset_size",
            Kind::Integer(0..=max_allocation()),
            "268435456",
            "Largest uncompressed asset or table source in bytes.",
        ),
        Key::new(
            "pack",
            "max_manifest_size",
            Kind::Integer(0..=max_allocation()),
            "67108864",
            "Largest uncompressed manifest or package.toml in bytes.",
        ),
        Key::new(
            "pack",
            "max_assets_per_package",
            Kind::Integer(0..=max_allocation()),
            "1000000",
            "Maximum number of assets in one package.",
        ),
        Key::new(
            "pack",
            "max_packages_per_release",
            Kind::Integer(0..=max_allocation()),
            "64",
            "Maximum number of packages in one release.",
        ),
    ])?)
}

fn max_allocation() -> i64 {
    isize::MAX as i64
}

#[derive(Clone, Copy)]
pub(crate) struct Settings {
    pub(crate) limits: Limits,
    pub(crate) compression_level: i32,
}

impl Settings {
    pub(crate) fn load(config: &Config) -> Result<Self> {
        Ok(Self {
            compression_level: integer(config, "pack.compression_level")?,
            limits: Limits {
                max_asset_size: integer(config, "pack.max_asset_size")?,
                max_manifest_size: integer(config, "pack.max_manifest_size")?,
                max_assets_per_package: integer(config, "pack.max_assets_per_package")?,
                max_packages_per_release: integer(config, "pack.max_packages_per_release")?,
            },
        })
    }

    pub(crate) fn store(&self, root: &std::path::Path) -> Result<BlobStore> {
        Ok(BlobStore::new(root, self.limits).with_compression_level(self.compression_level)?)
    }
}

fn integer<T: TryFrom<i64>>(config: &Config, key: &str) -> Result<T> {
    if let Some(Value::Integer(value)) = config.get(key).map(|entry| entry.value())
        && let Ok(value) = T::try_from(*value)
    {
        return Ok(value);
    }
    Err(format!("invalid configuration integer {key}").into())
}
