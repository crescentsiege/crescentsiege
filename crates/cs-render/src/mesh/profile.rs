use cs_profile::Profile;
use cs_profile::engine::render::MIN_OPAQUE_INDICES;

pub use cs_profile::engine::render::register_mesh as register_profile;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MeshProfileSettings {
    pub min_opaque_indices: u32,
}

impl MeshProfileSettings {
    /// Reads the registered constant, using the neutral default when absent.
    pub fn from_profile(profile: &Profile) -> Self {
        Self {
            min_opaque_indices: profile
                .int(MIN_OPAQUE_INDICES)
                .and_then(|value| u32::try_from(value).ok())
                .unwrap_or_default(),
        }
    }
}
