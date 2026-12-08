//! Authored UI inputs and independent pixel oracles for T-REF-01.

use std::{fs, io, path::Path};

use cs_formats::texture::{
    ColorSpace, Metadata, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape, WriteTexture,
    write as write_texture,
};

pub const LOGO: [u8; 4] = [255, 0, 0, 255];
pub const LOGIN: [u8; 4] = [0, 0, 255, 255];
pub const BLACK: [u8; 4] = [0, 0, 0, 255];

pub const FONT_MANIFEST: &str = r#"
[text_face]
family = "Synthetic Squares"
regular = "Regular.ttf"
bold = "Bold.ttf"
licence = "LICENCE.txt"
"#;

pub const SCREENSHOT: &str = r#"
id = "synthetic/splash"
kind = "screenshot"
viewport = { width = 32, height = 24 }
[front]
state = { splash = { group = 1, opacity = 1.0 } }
"#;

pub const TEXT_SCREENSHOT: &str = r#"
id = "synthetic/text"
viewport = { width = 64, height = 48 }
camera = { position = [0, 0, 1], look_at = [0, 0, 0], up = [0, 1, 0], vertical_fov_deg = 55, near = 0.1, far = 10 }
weather = { preset = 0, percent = 0 }
time_of_day = 0
[front]
at = { event = "screen:login", dt = 0 }
[[front.actions]]
wait = 0.3
action = "splash.skip"
"#;

pub const MILESTONE_SEQUENCE: &str = r#"
id = "synthetic/milestones"
kind = "sequence"
milestone = "M4"
viewport = { width = 32, height = 24 }
[front]
[[frames]]
file = "splash.png"
t = 0
state = { splash = { group = 1, opacity = 1 } }
[[frames]]
file = "future.png"
t = 1
milestone = "M6"
align = { event = "window:unreachable", dt = 0 }
[[frames]]
file = "intro.png"
t = 2
state = { intro = { chars = 172 } }
"#;

pub const SEQUENCE: &str = r#"
id = "synthetic/sequence"
kind = "sequence"
viewport = { width = 1024, height = 768 }
camera = { position = [0, 0, 1], look_at = [0, 0, 0], up = [0, 1, 0], vertical_fov_deg = 55, near = 0.1, far = 10 }
weather = { preset = 0, percent = 0 }
time_of_day = 0
vary = { runs = 4, tile = 4, pixels = 1, why = "fixture animated image" }
[align]
event = "screen:login"
t = -0.033333333
[[frames]]
file = "solid.png"
t = 0.0
state = { splash = { group = 1, opacity = 1.0 } }
[[frames]]
file = "dark.png"
t = 0.071
state = { splash = { group = 1, opacity = 0.0 } }
[[frames]]
file = "half.png"
t = 0.12
state = { splash = { group = 1, opacity = 0.5 } }
[[frames]]
file = "ignored.png"
t = 0.205
state = { splash = { group = 1, opacity = 1.0 } }
mask = [[0, 0, 1024, 768]]
[[frames]]
file = "login.png"
t = 0.769
align = { event = "action", dt = 0.0, within = 0.067 }
mask = [[1, 1, 1, 1]]
[[frames]]
file = "anchored.png"
t = 0.901
[front]
[front.stub]
groups = [{ name = "Example group", worlds = ["Example world"] }]
notices = [["First notice", "Welcome"]]
[[front.actions]]
wait = 0.3
action = "splash.click"
input = "key Space"
"#;

pub const PLACEMENT: &str = r#"
id = "synthetic/placement"
kind = "screenshot"
viewport = { width = 1025, height = 768 }
[front]
at = { event = "action", dt = 0.033333333 }
[[front.actions]]
wait = 0.3
action = "splash.skip"
input = "move 0,0"
"#;

/// Sequence whose last UI button releases into a visible wait box.
pub fn connect_sequence() -> String {
    format!(
        r#"
kind = "sequence"
viewport = {{ width = 1024, height = 768 }}
[align]
event = "action"
t = 0.04
[[frames]]
file = "launch.png"
t = 0
align = {{ event = "launch", dt = 0 }}
[[frames]]
file = "screen.png"
t = 0.01
align = {{ event = "screen:login", dt = 0 }}
[[frames]]
file = "window.png"
t = 0.02
align = {{ event = "window:login", dt = 0 }}
[[frames]]
file = "before.png"
t = 0.03
align = {{ event = "action", dt = -0.033333333 }}
[[frames]]
file = "after.png"
t = 0.04
[[frames]]
file = "interval.png"
t = 0.05
align = {{ event = "action", dt = 0, within = 0.067 }}
[front]
[[front.actions]]
wait = 0.3
action = "splash.skip"
[[front.actions]]
wait = 0.2
action = "login.submit"
args = {{ account = "{}", password = "{}" }}
[[front.actions]]
wait = 1
action = "world_list.open_group"
[[front.actions]]
wait = 0.2
action = "world_list.connect_button"
input = "click 350,490; move 351,490"
"#,
        super::login::ACCOUNT,
        super::login::PASSWORD,
    )
}

/// The synthetic capture faces encode different glyph IDs for printable ASCII.
/// The regular face lacks Z, and only the profiled fallback has Hangul.
pub fn write_capture_glyph_content(content: &Path, references: &Path) -> io::Result<()> {
    write_capture_fonts(references)?;
    write(
        references,
        "fonts/Regular.ttf",
        include_bytes!("../../fixtures/captures/regular.ttf"),
    )?;
    write(
        references,
        "fonts/Bold.ttf",
        include_bytes!("../../fixtures/captures/bold.ttf"),
    )?;
    write_text_content(content, true)?;
    write(
        content,
        "fonts/fallback.ttf",
        include_bytes!("../../fixtures/captures/fallback.ttf"),
    )?;
    write(
        content,
        "profile/ui/fonts.toml",
        br#"
[roles.ui]
regular = "fonts/profile.ttf"
fallback = ["fixture"]
[roles.fixture]
regular = "fonts/profile.ttf"
shaping = "plain"
fallback = ["coverage"]
[roles.coverage]
regular = "fonts/fallback.ttf"
"#,
    )
}

pub fn write_capture_fonts(root: &Path) -> io::Result<()> {
    write(root, "fonts/fonts.toml", FONT_MANIFEST.as_bytes())?;
    write(root, "fonts/Regular.ttf", SQUARES)?;
    write(root, "fonts/Bold.ttf", FALLBACK)?;
    write(root, "fonts/LICENCE.txt", b"Synthetic test fixture font.")?;
    Ok(())
}

const SQUARES: &[u8] = include_bytes!("../../fixtures/layout-preview/squares.ttf");
const FALLBACK: &[u8] = include_bytes!("../../fixtures/layout-preview/fallback.ttf");

/// A synthetic text role with either the A or the B square glyph.
pub fn write_text_content(root: &Path, with_squares: bool) -> io::Result<()> {
    write_content(root)?;
    write(
        root,
        "fonts/profile.ttf",
        if with_squares { SQUARES } else { FALLBACK },
    )?;
    write(
        root,
        "profile/ui/fonts.toml",
        b"[roles.ui]\nregular = 'fonts/profile.ttf'\n[roles.fixture]\nregular = 'fonts/profile.ttf'\nsize_basis = 'cell'\nmode = 'crisp'\n",
    )?;
    let layout = login_layout()
        + r#"
[[root.children]]
id = "label"
kind = "text"
rect = [16, 2, 32, 18]
text = { literal = "A" }
font = { role = "fixture", size = 9 }
"#;
    write(root, "layouts/login.cslayout", layout.as_bytes())
}

pub fn write_content(root: &Path) -> io::Result<()> {
    for (id, text) in [
        (
            "profile/profile.toml",
            "name = 'capture'\nversion = '1.0.0'\nprofile_api = '1.0'\n",
        ),
        (
            "profile/front/splash.toml",
            "groups = [{ id = 'logo', fade_in = 1, hold = 1, fade_out = 1 }]\n",
        ),
        (
            "profile/ui/windows.toml",
            "[splash]\nlayout = 'layouts/splash.cslayout'\n[login]\nlayout = 'layouts/login.cslayout'\n",
        ),
        ("layouts/splash.cslayout", &layout("logo", "logo")),
        ("layouts/login.cslayout", &login_layout()),
    ] {
        write(root, id, text.as_bytes())?;
    }
    for (id, pixel) in [("textures/logo.ktx2", LOGO), ("textures/login.ktx2", LOGIN)] {
        let info = TextureInfo {
            width: 1,
            height: 1,
            shape: TextureShape::D2,
            payload: Payload::Native(PixelFormat::Rgba8),
            color_space: ColorSpace::Srgb,
            color_primaries: 1,
            premultiplied_alpha: false,
            metadata: Metadata::default(),
        };
        let bytes = write_texture(&WriteTexture {
            info,
            supercompression: Supercompression::None,
            levels: &[&pixel],
            global_data: &[],
        })
        .map_err(io::Error::other)?;
        write(root, id, &bytes)?;
    }
    Ok(())
}

fn layout(node: &str, texture: &str) -> String {
    format!(
        r#"
format = 1
design_size = [32, 24]
[root]
kind = "window"
rect = [0, 0, 32, 24]
[[root.children]]
id = "{node}"
kind = "image"
rect = [0, 0, 16, 12]
texture = "textures/{texture}.ktx2"
uv = [0, 0, 1, 1]
"#
    )
}

fn login_layout() -> String {
    layout("panel", "login")
        + r#"
[[root.children]]
id = "animation"
kind = "image"
rect = [16, 0, 20, 4]
animated = true
fps = 1

[[root.children.children]]
kind = "image"
rect = [0, 0, 4, 4]
texture = "textures/logo.ktx2"
uv = [0, 0, 1, 1]

[[root.children.children]]
kind = "image"
rect = [0, 0, 4, 4]
texture = "textures/login.ktx2"
uv = [0, 0, 1, 1]
"#
}

fn write(root: &Path, id: &str, bytes: &[u8]) -> io::Result<()> {
    let path = root.join(id);
    fs::create_dir_all(
        path.parent()
            .ok_or_else(|| io::Error::other("fixture path has no parent"))?,
    )?;
    fs::write(path, bytes)
}

/// The authored 16 x 12 rectangle over an opaque black framebuffer.
pub fn pixels(width: u32, height: u32, colour: [u8; 4]) -> Vec<u8> {
    (0..height)
        .flat_map(|y| (0..width).flat_map(move |x| if x < 16 && y < 12 { colour } else { BLACK }))
        .collect()
}
