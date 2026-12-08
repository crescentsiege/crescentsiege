//! The window icon (PLAT-013, Q-1567).
//!
//! `client.window_icon` names a texture asset: RGBA, square, each side 1 to [`MAX_ICON_SIDE`] px. When it is
//! unset the window has no icon. The client sets the icon once the profile loads; an icon that breaks these
//! rules is a content error, reported, and the window keeps no icon.

use super::cursors::{CursorPixels, decode_rgba, read_texture};
use super::profile_fields::optional;
use crate::{Entry, Profile, ProfileSchema, ProfileSource, ProfileValue, RegisterError, ValueType};

/// The profile key naming the window icon's texture asset.
pub const WINDOW_ICON: &str = "client.window_icon";

/// The largest side of a window icon, in pixels.
pub const MAX_ICON_SIDE: u32 = 256;

pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    schema.register(Entry::binding(
        WINDOW_ICON,
        optional(ValueType::asset_id()),
        ProfileValue::Unset,
        "Texture asset shown as the window icon: RGBA, square, each side at most 256 px. Unset: no icon.",
    ))
}

/// The icon's texture asset, or `None` when the profile names none.
#[must_use]
pub fn icon_asset(profile: &Profile) -> Option<&str> {
    profile.str(WINDOW_ICON)
}

/// Checks decoded icon pixels: square, each side 1 to [`MAX_ICON_SIDE`] px, four bytes (RGBA) per pixel.
pub fn check_icon(pixels: &CursorPixels) -> Result<(), String> {
    let CursorPixels { width, height, rgba } = pixels;
    if width != height {
        return Err(format!(
            "the icon is {width}x{height} px, expected a square image"
        ));
    }
    if *width == 0 || *width > MAX_ICON_SIDE {
        return Err(format!(
            "the icon is {width}x{height} px, expected each side 1 to {MAX_ICON_SIDE} px"
        ));
    }
    let expected = u64::from(*width) * u64::from(*height) * 4;
    if u64::try_from(rgba.len()).ok() != Some(expected) {
        return Err(format!(
            "the icon has {} bytes of pixel data for {width}x{height} px, expected {expected} (RGBA)",
            rgba.len()
        ));
    }
    Ok(())
}

/// Decodes a window icon texture into RGBA and checks it ([`check_icon`]).
pub fn decode_icon(asset: &str, bytes: &[u8]) -> Result<CursorPixels, String> {
    let pixels = decode_rgba(asset, bytes, MAX_ICON_SIDE)?;
    check_icon(&pixels).map_err(|reason| format!("image {asset}: {reason}"))?;
    Ok(pixels)
}

/// The profile's window icon in RGBA: `Ok(None)` when `client.window_icon` is unset, an error naming the key
/// when the asset is missing, is not a texture with an RGBA payload, is not square or is too large.
pub fn load_icon(profile: &Profile, source: &dyn ProfileSource) -> Result<Option<CursorPixels>, String> {
    let Some(asset) = icon_asset(profile) else {
        return Ok(None);
    };
    read_texture(source, asset)
        .and_then(|bytes| decode_icon(asset, &bytes))
        .map(Some)
        .map_err(|error| format!("{WINDOW_ICON}: {error}"))
}

#[cfg(test)]
mod tests {
    use cs_formats::texture::{
        self, ColorSpace, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape, WriteTexture,
    };

    use super::*;
    use crate::engine::{engine_tables, profile_schema};
    use crate::{EntryKind, MemorySource, PROFILE_API};

    fn texture(width: u32, height: u32, format: PixelFormat) -> Vec<u8> {
        let (_, _, bytes) = format.block_layout();
        texture::write(&WriteTexture {
            info: TextureInfo {
                width,
                height,
                shape: TextureShape::D2,
                payload: Payload::Native(format),
                color_space: ColorSpace::Srgb,
                color_primaries: 1,
                premultiplied_alpha: false,
                metadata: texture::Metadata::default(),
            },
            supercompression: Supercompression::None,
            levels: &[&vec![7; (width * height * bytes) as usize]],
            global_data: &[],
        })
        .unwrap()
    }

    fn load_profile(client: Option<&str>) -> (MemorySource, Profile) {
        let parts = if client.is_some() { "[\"client\"]" } else { "[]" };
        let mut source = MemorySource::new().with(
            "profile/profile.toml",
            format!("name = \"icon\"\nversion = \"1.0.0\"\nprofile_api = \"{PROFILE_API}\"\n[parts]\nvalues = {parts}\n"),
        );
        if let Some(client) = client {
            source.insert("profile/client.toml", client);
        }
        let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
        (source, profile)
    }

    #[test]
    fn plat_013_window_icon_key_is_an_optional_texture_binding_unset_by_default() {
        let schema = profile_schema().unwrap();
        let entry = schema.entries().find(|entry| entry.name == WINDOW_ICON).unwrap();
        assert_eq!(entry.kind, EntryKind::Binding);
        assert_eq!(entry.ty, optional(ValueType::asset_id()));
        assert_eq!(entry.default, ProfileValue::Unset);
        assert_eq!(entry.file(), "profile/client.toml");
        // The key arrived with profile API 1.28.
        assert_eq!(PROFILE_API, crate::ApiVersion { major: 1, minor: 28 });

        let (source, profile) = load_profile(None);
        assert_eq!(icon_asset(&profile), None);
        assert_eq!(load_icon(&profile, &source), Ok(None));

        let (_, profile) = load_profile(Some("window_icon = \"ui/icon.ktx2\"\n"));
        assert_eq!(icon_asset(&profile), Some("ui/icon.ktx2"));
        let (_, profile) = load_profile(Some("window_icon = \"\"\n"));
        assert_eq!(icon_asset(&profile), None);
    }

    #[test]
    fn plat_013_icon_check_wants_square_rgba_at_most_256_px() {
        let pixels = |width: u32, height: u32| CursorPixels {
            width,
            height,
            rgba: vec![0; (width * height * 4) as usize],
        };
        assert_eq!(check_icon(&pixels(1, 1)), Ok(()));
        assert_eq!(check_icon(&pixels(256, 256)), Ok(()));
        assert!(check_icon(&pixels(32, 16)).unwrap_err().contains("square"));
        assert!(check_icon(&pixels(257, 257)).unwrap_err().contains("1 to 256 px"));
        assert!(check_icon(&pixels(0, 0)).is_err());
        let rgb = CursorPixels {
            width: 2,
            height: 2,
            rgba: vec![0; 2 * 2 * 3],
        };
        assert!(check_icon(&rgb).unwrap_err().contains("RGBA"));
    }

    #[test]
    fn plat_013_load_icon_decodes_the_named_texture_and_refuses_bad_ones() {
        let (mut source, profile) = load_profile(Some("window_icon = \"ui/icon.ktx2\"\n"));
        let missing = load_icon(&profile, &source).unwrap_err();
        assert!(
            missing.starts_with("client.window_icon: image ui/icon.ktx2"),
            "{missing}"
        );

        source.insert("ui/icon.ktx2", texture(4, 4, PixelFormat::Bgra8));
        let icon = load_icon(&profile, &source).unwrap().unwrap();
        assert_eq!((icon.width, icon.height), (4, 4));
        assert_eq!(icon.rgba, [7, 7, 7, 7].repeat(16));

        for (bytes, reason) in [
            (texture(8, 4, PixelFormat::Rgba8), "square"),
            (texture(257, 257, PixelFormat::Rgba8), "1 to 256 px"),
            (texture(4, 4, PixelFormat::R8), "RGBA8"),
            (b"not a texture".to_vec(), "ui/icon.ktx2"),
        ] {
            source.insert("ui/icon.ktx2", bytes);
            let error = load_icon(&profile, &source).unwrap_err();
            assert!(error.starts_with("client.window_icon: "), "{error}");
            assert!(error.contains(reason), "{reason}: {error}");
        }
    }
}
