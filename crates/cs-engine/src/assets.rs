//! Resolver-backed loading for scene assembly.
//!
//! Load a [`RuntimeProfile`] from a mounted release before building the GPU
//! caches in [`Assets`].

pub mod classes;
mod loading;
pub mod manager;
pub mod meshes;
mod profile_overrides;
pub mod textures;

pub use loading::{
    Assets, LOAD_TIMEOUT, PrerequisiteMissing, ReleaseProfile, Result, RuntimeProfile, TextureGroup,
    TextureGroups, Textures, audio_config, load_item_profile, read_kind,
};
pub(crate) use loading::{SharedRelease, check_kind};

/// The asset kinds and format versions every reader admits: the shared table `cs_formats::admitted::ADMITTED`,
/// which the packer writes from too (spec#60). The viewer, the client and the server resolve releases with it.
pub fn supported_formats() -> cs_pack_core::SupportedFormats {
    cs_pack_core::SupportedFormats::from_admitted(
        cs_formats::admitted::ADMITTED
            .iter()
            .map(|entry| (entry.kind, entry.oldest, entry.current)),
    )
    .unwrap_or_default()
}
