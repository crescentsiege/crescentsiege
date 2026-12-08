//! Synthetic mounted content and an independent pixel reference for T-LAY-04.

use cs_formats::{
    strings,
    texture::{
        self, ColorSpace, Metadata, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape,
        WriteTexture,
    },
};
use cs_pack_core::AssetKind;

const PROFILE: &str = r#"
name = "preview"
version = "1.0.0"
profile_api = "1.0"
[parts]
values = ["strings"]
"#;

const WINDOWS: &str = r#"
[login]
layout = "layouts/preview.cslayout"
place.centre.offset = [3, -2]
[attached]
layout = "layouts/anchor.cslayout"
place.anchor = { edge = "bottom-right", offset = [-1, 3], after = "login" }
[nation_confirm]
layout = "layouts/compact.cslayout"
place.by_width = [{ min_width = 160, layout = "layouts/wide.cslayout" }]
[unplaced]
layout = "layouts/preview.cslayout"
place = "file"
"#;

const SCREENS: &str = r#"
[login]
panel = "panelbinding"
account = "panelbinding/ACCOUNT_NAME"
submit = "panelbinding/missing_button"
password = ""
"notice.{k}" = "news_{kk}"
"notice.3" = ""
"#;

const PREVIEW: &str = r#"
format = 1
design_size = [96, 64]
[root]
kind = "window"
rect = [6, 8, 102, 72]

[[root.children]]
kind = "image"
id = "art"
rect = [4, 4, 12, 12]
texture = "textures/red.ktx2"
uv = [0, 0, 1, 1]

[[root.children]]
kind = "window"
id = "PanelBinding"
rect = [2, 2, 92, 59]

[[root.children.children]]
kind = "text"
id = "account_name"
rect = [14, 2, 54, 20]
font = { role = "fixture", size = 12 }
text = "preview.label"

[[root.children.children]]
kind = "button"
id = "action"
rect = [8, 23, 60, 42]

[[root.children.children.children]]
kind = "text"
rect = [9, 2, 49, 20]
font = { role = "fixture", size = 12 }
colour = 0xFF00FF00
text = "preview.button"

[[root.children.children]]
kind = "static"
rect = [12, 43, 67, 61]

[[root.children.children.children]]
kind = "text"
rect = [2, 0, 40, 18]
font = { role = "fixture", size = 12 }
colour = 0xFF0000FF
text = { literal = "A" }

[[root.children]]
kind = "static"
id = "hidden_box"
hidden = true
rect = [74, 4, 88, 16]

[[root.children]]
kind = "button"
id = "missing_button"
rect = [0, 0, 0, 0]
"#;

fn image_layout(root: [i32; 4], child: [i32; 4]) -> Vec<u8> {
    format!(
        r#"
format = 1
design_size = [96, 64]
[root]
kind = "window"
rect = {root:?}
[[root.children]]
kind = "image"
rect = {child:?}
texture = "textures/red.ktx2"
uv = [0, 0, 1, 1]
"#
    )
    .into_bytes()
}

pub const RED: [u8; 4] = [255, 0, 0, 255];
type Asset = (&'static str, AssetKind, Vec<u8>);

/// Assets for a synthetic release with a case-mixed default locale, font roles, and registry windows.
pub fn assets() -> Result<Vec<Asset>, Box<dyn std::error::Error>> {
    use AssetKind::{Font, Layout, Profile, Strings, Texture};
    let mut assets: Vec<_> = [
        ("profile/profile.toml", Profile, PROFILE),
        ("profile/ui/windows.toml", Profile, WINDOWS),
        ("profile/ui/screens.toml", Profile, SCREENS),
        ("profile/strings.toml", Profile, "default_language = 'de-DE'"),
        (
            "profile/ui/settings.toml",
            Profile,
            "[defaults]\n'ui.scale' = 1.25",
        ),
        (
            "profile/ui/fonts.toml",
            Profile,
            "[roles.fixture]\nregular = 'fonts/squares.ttf'\nmode = 'crisp'",
        ),
        ("layouts/preview.cslayout", Layout, PREVIEW),
    ]
    .into_iter()
    .map(|(id, kind, data)| (id, kind, data.as_bytes().to_vec()))
    .collect();
    assets.extend([
        (
            "layouts/anchor.cslayout",
            Layout,
            image_layout([2, 3, 14, 11], [1, 1, 5, 4]),
        ),
        (
            "layouts/compact.cslayout",
            Layout,
            image_layout([0, 0, 12, 8], [0, 0, 4, 3]),
        ),
        (
            "layouts/wide.cslayout",
            Layout,
            image_layout([0, 0, 200, 10], [0, 0, 4, 3]),
        ),
        (
            "fonts/squares.ttf",
            Font,
            include_bytes!("../../fixtures/layout-preview/squares.ttf").to_vec(),
        ),
        (
            "fonts/fallback.ttf",
            Font,
            include_bytes!("../../fixtures/layout-preview/fallback.ttf").to_vec(),
        ),
    ]);
    for (language, id, text) in [
        (
            "de-de",
            "strings/de-de/preview.csstr",
            "'preview.label' = 'A A'\n'preview.button' = 'A'",
        ),
        (
            "en",
            "strings/en/preview.csstr",
            "'preview.label' = 'A'\n'preview.button' = 'A A'",
        ),
    ] {
        let table = strings::parse_source(language, "preview", text.as_bytes())?;
        assets.push((id, Strings, strings::write(&table)?));
    }
    let texture = texture::write(&WriteTexture {
        info: TextureInfo {
            width: 1,
            height: 1,
            shape: TextureShape::D2,
            payload: Payload::Native(PixelFormat::Rgba8),
            color_space: ColorSpace::Srgb,
            color_primaries: 1,
            premultiplied_alpha: false,
            metadata: Metadata::default(),
        },
        supercompression: Supercompression::None,
        levels: &[&RED],
        global_data: &[],
    })?;
    assets.push(("textures/red.ktx2", Texture, texture));
    Ok(assets)
}

/// Expected RGBA for the 120×96 viewport at scale 1. The placed root is (15, 14).
/// At 12 pt the rendered glyph is 8×8 px, its baseline is 13 px below the text origin,
/// and a space advances 4 px. Each authored colour is opaque.
pub fn reference_rgba() -> Vec<u8> {
    let rectangles = [
        ([19, 18, 27, 26], RED),
        ([31, 23, 39, 31], [255; 4]),
        ([43, 23, 51, 31], [255; 4]),
        ([34, 46, 42, 54], [0, 255, 0, 255]),
        ([31, 64, 39, 72], [0, 0, 255, 255]),
    ];
    (0..96)
        .flat_map(|y| {
            (0..120).flat_map(move |x| {
                rectangles
                    .iter()
                    .find(|([l, t, r, b], _)| (*l..*r).contains(&x) && (*t..*b).contains(&y))
                    .map_or([0; 4], |(_, colour)| *colour)
            })
        })
        .collect()
}
