//! The window icon (PLAT-013, Q-1567): set once the profile loads, from `client.window_icon`.

use std::fmt::Display;

use cs_platform::window::RgbaImage;
use cs_profile::{Profile, ProfileSource, engine::window::load_icon};

/// Decodes the profile's window icon and hands it to `set_icon` (the window's `set_icon`). Returns whether an
/// icon was set. An unset key sets nothing. An icon that is missing, not an RGBA texture, not square or larger
/// than 256 px is a content error: it is logged and the window keeps no icon. A headless client has no window
/// and never calls this.
pub fn apply_window_icon<E: Display>(
    profile: &Profile,
    source: &dyn ProfileSource,
    set_icon: impl FnOnce(&RgbaImage) -> Result<(), E>,
) -> bool {
    let pixels = match load_icon(profile, source) {
        Ok(Some(pixels)) => pixels,
        Ok(None) => return false,
        Err(error) => {
            tracing::warn!(%error, "content error: the window has no icon");
            return false;
        }
    };
    let image = RgbaImage {
        width: pixels.width,
        height: pixels.height,
        rgba: pixels.rgba,
    };
    match set_icon(&image) {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(%error, "the window refused its icon");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use cs_formats::texture::{
        self, ColorSpace, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape, WriteTexture,
    };
    use cs_profile::{
        MemorySource, PROFILE_API,
        engine::{engine_tables, profile_schema},
    };

    use super::*;

    fn rgba_texture(width: u32, height: u32) -> Vec<u8> {
        let pixels: Vec<u8> = (0..width * height * 4).map(|i| (i % 251) as u8).collect();
        texture::write(&WriteTexture {
            info: TextureInfo {
                width,
                height,
                shape: TextureShape::D2,
                payload: Payload::Native(PixelFormat::Rgba8),
                color_space: ColorSpace::Srgb,
                color_primaries: 1,
                premultiplied_alpha: false,
                metadata: texture::Metadata::default(),
            },
            supercompression: Supercompression::None,
            levels: &[&pixels],
            global_data: &[],
        })
        .unwrap()
    }

    fn content(client: Option<&str>, icon: Option<Vec<u8>>) -> (MemorySource, Profile) {
        let parts = if client.is_some() { "[\"client\"]" } else { "[]" };
        let mut source = MemorySource::new().with(
            "profile/profile.toml",
            format!("name = \"icon\"\nversion = \"1.0.0\"\nprofile_api = \"{PROFILE_API}\"\n[parts]\nvalues = {parts}\n"),
        );
        if let Some(client) = client {
            source.insert("profile/client.toml", client);
        }
        if let Some(icon) = icon {
            source.insert("ui/icon.ktx2", icon);
        }
        let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
        (source, profile)
    }

    /// A fake window that records each `set_icon` call.
    fn apply(source: &MemorySource, profile: &Profile, calls: &mut Vec<RgbaImage>) -> bool {
        apply_window_icon(profile, source, |image| {
            calls.push(image.clone());
            Ok::<_, String>(())
        })
    }

    #[test]
    fn plat_013_client_sets_the_profile_icon_on_the_window() {
        let (source, profile) = content(
            Some("window_icon = \"ui/icon.ktx2\"\n"),
            Some(rgba_texture(16, 16)),
        );
        let mut calls = Vec::new();
        assert!(apply(&source, &profile, &mut calls));
        let [image] = calls.as_slice() else {
            panic!("expected one set_icon call, got {}", calls.len());
        };
        assert_eq!((image.width, image.height), (16, 16));
        let expected: Vec<u8> = (0..16 * 16 * 4).map(|i| (i % 251) as u8).collect();
        assert_eq!(image.rgba, expected);
    }

    #[test]
    fn plat_013_no_icon_when_unset_or_invalid() {
        let mut calls = Vec::new();
        let (source, profile) = content(None, Some(rgba_texture(16, 16)));
        assert!(!apply(&source, &profile, &mut calls));

        let icon = Some("window_icon = \"ui/icon.ktx2\"\n");
        for bad in [None, Some(rgba_texture(32, 16)), Some(rgba_texture(512, 512))] {
            let (source, profile) = content(icon, bad);
            assert!(!apply(&source, &profile, &mut calls));
        }
        assert!(calls.is_empty(), "set_icon must not be called");

        // A window that refuses the image leaves no icon.
        let (source, profile) = content(icon, Some(rgba_texture(16, 16)));
        assert!(!apply_window_icon(&profile, &source, |_| Err("refused")));
    }
}
