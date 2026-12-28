//! Developer entry and IME test window (T-UIS-04).

#![cfg(feature = "dev")]

use std::{collections::BTreeMap, error::Error, io, path::PathBuf, sync::Arc, time::Duration};

use cs_formats::{
    font::roles::FontRoles,
    layout::{
        Rect,
        registry::{Window, WindowLayout, WindowRegistry},
    },
};
use cs_platform::{
    clipboard::Clipboard,
    clock::monotonic_now,
    fs::atomic_write,
    input::{ButtonState, InputEvent, KeyCode, PhysicalKey, TextEvent},
    window::{
        self, App, CursorMode, CursorShape, PixelRect, PixelSize, PlatformEvent, WindowConfig, WindowContext,
        WindowEvent, WindowMode,
    },
};
use cs_profile::{
    Profile, ProfileValue,
    engine::{engine_tables, profile_schema, ui},
};
use cs_render::{Color, FrameResult, ProfileSettings, RenderSettings, WindowRenderer, ui::UiRenderer};
use cs_testdata::front::entry::{self, FIELDS, SIZE, TITLE};
use cs_ui::{
    ImePurpose, NodeId, UiEvent, UiFrameTime, UiPlatform, UiRuntime,
    controls::{ControlSettings, Controls},
    draw::{UiDrawList, UiFilter, UiQuad, UiTexture},
    input::InputSampler,
    placement::UiScale,
    text::TextEngine,
    windows::{WindowId, WindowManager},
};
use serde::Serialize;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const LAYOUT: &str = "ui/entry_test.cslayout";
const WINDOW: &str = "entry_test";

/// Runs the synthetic layout with the same input, text engine and GPU UI pass as other controls.
pub fn run(
    render_settings: &RenderSettings,
    profile: Option<&Profile>,
    report: Option<PathBuf>,
) -> Result<()> {
    let default_profile;
    let profile = if let Some(profile) = profile {
        profile
    } else {
        default_profile = Profile::defaults(&profile_schema()?, &engine_tables()?);
        &default_profile
    };
    let profile_settings = ProfileSettings::from_profile(profile)?;
    let mut settings = ControlSettings::default();
    if let Some(ProfileValue::Float(period)) = profile.get(ui::CARET_PERIOD) {
        settings.caret_period = *period;
    }
    if let Some(ProfileValue::Bool(inline)) = profile.get(ui::IME_INLINE) {
        settings.ime_inline = *inline;
    }

    let scale = UiScale::resolve(Some(1.0), 1.0);
    let registry = WindowRegistry::from([(
        WINDOW.to_owned(),
        Window {
            layout: Some(WindowLayout::Shared(LAYOUT.into())),
            place: Default::default(),
            centre_on: None,
            centre_halves: false,
            styles: Vec::new(),
            save_position: false,
            slide: None,
            template: false,
            close_button: None,
            form: Default::default(),
        },
    )]);
    let mut windows = WindowManager::new(registry, SIZE, scale)?;
    windows.insert_layout(LAYOUT.into(), entry::layout());
    let id = windows
        .create(WINDOW, 0)
        .ok_or_else(|| io::Error::other("missing test window"))?;
    windows.show(id, true);
    let tree = &mut windows
        .window_mut(id)
        .ok_or_else(|| io::Error::other("missing test tree"))?
        .tree;
    let mut fields = BTreeMap::new();
    for name in FIELDS {
        let node = tree
            .find([name])
            .ok_or_else(|| io::Error::other(format!("missing test entry {name}")))?;
        fields.insert(name, node);
    }

    let mut app = TestWindow {
        runtime: UiRuntime::new(
            windows,
            InputSampler::new(Duration::from_millis(500), InputSampler::DEFAULT_DOUBLE_CLICK_PX),
        ),
        controls: Controls::new(text_engine()?, settings),
        window: id,
        fields,
        report: Report {
            inline: settings.ime_inline,
            ..Report::default()
        },
        report_path: report,
        last_report: Vec::new(),
        clipboard: None,
        platform: PlatformState::default(),
        last_frame: monotonic_now(),
        render_settings,
        profile_settings,
        renderer: None,
        ui_renderer: None,
        pending: false,
        error: None,
    };
    let mut config = WindowConfig::new(TITLE);
    let [width, height] = SIZE;
    config.mode = WindowMode::Windowed {
        size: Some(PixelSize::new(width, height)),
    };
    window::run(config, &mut app)?;
    if let Some(error) = app.error {
        return Err(error);
    }
    Ok(())
}

fn text_engine() -> Result<TextEngine> {
    let paths = if let Some(path) = std::env::var_os("CS_UI_TEST_FONT") {
        vec![PathBuf::from(path)]
    } else {
        system_fonts()
    };
    if paths.is_empty() {
        return Err(io::Error::other(
            "UI test needs a font. Set CS_UI_TEST_FONT to a CJK-capable TTF, OTF or TTC file",
        )
        .into());
    }
    let mut assets = BTreeMap::<_, Arc<[u8]>>::new();
    let mut roles = String::new();
    for (index, path) in paths.iter().enumerate() {
        let role = if index == 0 {
            "ui".to_owned()
        } else {
            format!("fallback_{index}")
        };
        let asset = format!("fonts/{role}.ttf");
        let bytes =
            std::fs::read(path).map_err(|error| io::Error::other(format!("{}: {error}", path.display())))?;
        assets.insert(asset.clone(), bytes.into());
        use std::fmt::Write as _;
        writeln!(roles, "[roles.{role}]\nregular = {asset:?}")?;
        if index == 0 {
            let names = (1..paths.len())
                .map(|i| format!("fallback_{i}"))
                .collect::<Vec<_>>();
            writeln!(roles, "fallback = {names:?}")?;
        }
    }
    let roles: FontRoles = toml::from_str(&roles)?;
    Ok(TextEngine::new(roles, |id| assets.get(id).cloned())?)
}

#[cfg(target_os = "linux")]
fn system_fonts() -> Vec<PathBuf> {
    std::process::Command::new("fc-match")
        .args(["-f", "%{file}", "Noto Sans CJK JP"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(PathBuf::from)
        .filter(|path| path.is_file())
        .into_iter()
        .collect()
}

#[cfg(target_os = "windows")]
fn system_fonts() -> Vec<PathBuf> {
    std::env::var_os("WINDIR")
        .into_iter()
        .flat_map(|directory| {
            let fonts = PathBuf::from(directory).join("Fonts");
            ["segoeui.ttf", "meiryo.ttc", "malgun.ttf", "msyh.ttc"].map(|name| fonts.join(name))
        })
        .filter(|path| path.is_file())
        .collect()
}

#[cfg(target_os = "macos")]
fn system_fonts() -> Vec<PathBuf> {
    let fonts = std::path::Path::new("/System/Library/Fonts");
    [
        "Helvetica.ttc",
        "ヒラギノ角ゴシック W3.ttc",
        "AppleSDGothicNeo.ttc",
        "PingFang.ttc",
    ]
    .map(|name| fonts.join(name))
    .into_iter()
    .filter(|path| path.is_file())
    .collect()
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
fn system_fonts() -> Vec<PathBuf> {
    Vec::new()
}

#[derive(Default, Serialize)]
struct FieldReport {
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    starts: u64,
    updates: u64,
    commits: u64,
    cancels: u64,
    submits: u64,
}

#[derive(Default, Serialize)]
struct Report {
    presented: bool,
    inline: bool,
    focus: Option<&'static str>,
    ime_allowed: bool,
    password_purpose: bool,
    cursor_area: Option<Rect>,
    entries: BTreeMap<&'static str, FieldReport>,
}

struct TestWindow<'a> {
    runtime: UiRuntime,
    controls: Controls,
    window: WindowId,
    fields: BTreeMap<&'static str, NodeId>,
    report: Report,
    report_path: Option<PathBuf>,
    last_report: Vec<u8>,
    clipboard: Option<Clipboard>,
    platform: PlatformState,
    last_frame: Duration,
    render_settings: &'a RenderSettings,
    profile_settings: ProfileSettings,
    renderer: Option<WindowRenderer>,
    ui_renderer: Option<UiRenderer>,
    pending: bool,
    error: Option<Box<dyn Error>>,
}

impl TestWindow<'_> {
    fn frame(&mut self, ctx: &mut WindowContext<'_>, input: Option<InputEvent>) -> Result<()> {
        if self.report_path.is_some()
            && let Some(name) = self.report.focus.filter(|name| *name != "password")
            && let Some(InputEvent::Text(event)) = &input
        {
            let field = self.report.entries.entry(name).or_default();
            match event {
                TextEvent::CompositionStart => field.starts += 1,
                TextEvent::CompositionUpdate { .. } => field.updates += 1,
                TextEvent::CompositionCommit(_) => field.commits += 1,
                TextEvent::CompositionCancel => field.cancels += 1,
                TextEvent::Chars(_) => {}
            }
        }
        let now = monotonic_now();
        let time = UiFrameTime {
            now,
            elapsed: now.saturating_sub(self.last_frame),
        };
        self.last_frame = now;
        let mut platform = Platform {
            ctx,
            clipboard: &mut self.clipboard,
            state: &mut self.platform,
        };
        let frame = self.runtime.frame(time, input, &mut platform, &mut self.controls);

        if self.report_path.is_some() {
            for event in frame.events {
                if let UiEvent::Submit { node } = event
                    && let Some((&name, _)) = self.fields.iter().find(|(_, id)| **id == node)
                {
                    self.report.entries.entry(name).or_default().submits += 1;
                }
            }
        }
        self.write_report(ctx.has_focus())
    }

    fn write_report(&mut self, focused: bool) -> Result<()> {
        let Some(path) = &self.report_path else {
            return Ok(());
        };
        let Some(window) = self.runtime.windows.window(self.window) else {
            return Ok(());
        };
        self.report.focus = None;
        for (&name, &id) in &self.fields {
            let field = self.report.entries.entry(name).or_default();
            if name != "password" {
                field.text = Some(
                    window
                        .tree
                        .node(id)
                        .and_then(|node| node.text.clone())
                        .unwrap_or_default(),
                );
            }
            if focused && Some(id) == window.tree.focused_entry() {
                self.report.focus = Some(name);
            }
        }
        self.report.ime_allowed = self.platform.allowed;
        self.report.password_purpose = self.platform.password;
        self.report.cursor_area = if self.platform.allowed {
            self.platform.area
        } else {
            None
        };
        self.report.inline = self.controls.settings.ime_inline;

        let bytes = serde_json::to_vec_pretty(&self.report)?;
        if bytes != self.last_report {
            atomic_write(path, &bytes)?;
            self.last_report = bytes;
        }
        Ok(())
    }

    fn fail(&mut self, ctx: &mut WindowContext<'_>, error: Box<dyn Error>) {
        self.error = Some(error);
        ctx.exit();
    }

    fn draw(&mut self, ctx: &WindowContext<'_>) -> Result<()> {
        let Some(renderer) = &mut self.renderer else {
            return Ok(());
        };
        if self.pending {
            return Ok(());
        }
        let Some(gpu) = renderer.gpu() else { return Ok(()) };
        if self.ui_renderer.is_none() {
            self.ui_renderer = Some(UiRenderer::new(gpu, renderer.options())?);
        }
        let Some(ui) = &mut self.ui_renderer else {
            return Ok(());
        };
        let mut list = UiDrawList::default();
        if let Some(window) = self.runtime.windows.window(self.window) {
            for id in self.fields.values() {
                if let Some(node) = window.tree.node(*id) {
                    let [l, t, r, b] = node.rect.map(|v| v as f32);
                    let focused = window.tree.focused_entry() == Some(*id) && ctx.has_focus();
                    list.quads.push(fill(
                        [l - 9.0, t - 2.0, r + 9.0, b + 2.0],
                        if focused { 0xff68_a4e5 } else { 0xff3a_4e64 },
                    ));
                    list.quads
                        .push(fill([l - 8.0, t - 1.0, r + 8.0, b + 1.0], 0xff13_1d2c));
                }
            }
        }
        self.runtime.draw(&mut self.controls, &mut list);
        let prepared = ui.prepare(ctx.size(), &list, |_| None)?;
        let clear = Color {
            r: 0.025,
            g: 0.038,
            b: 0.06,
            a: 1.0,
        };
        self.pending = renderer.request_frame_with_ui(ctx, clear, |_, _| {}, prepared)?;
        std::thread::sleep(renderer.retry_delay());
        Ok(())
    }
}

fn fill(rect: [f32; 4], colour: u32) -> UiQuad {
    UiQuad {
        texture: UiTexture::Solid,
        rect,
        uv: [0.0, 0.0, 1.0, 1.0],
        colour,
        filter: UiFilter::Point,
    }
}

impl App for TestWindow<'_> {
    fn started(&mut self, ctx: &mut WindowContext<'_>) {
        match WindowRenderer::new(ctx, self.render_settings, self.profile_settings) {
            Ok(renderer) => self.renderer = Some(renderer),
            Err(error) => self.fail(ctx, error.into()),
        }
    }

    fn event(&mut self, ctx: &mut WindowContext<'_>, event: PlatformEvent) {
        let input = match event {
            PlatformEvent::Window(WindowEvent::CloseRequested) => {
                ctx.exit();
                return;
            }
            PlatformEvent::Window(WindowEvent::Resized { size, .. }) => {
                self.runtime
                    .resize([size.width, size.height], UiScale::resolve(Some(1.0), 1.0));
                None
            }
            PlatformEvent::Input(input) => {
                if let InputEvent::Key(key) = &input
                    && key.state == ButtonState::Pressed
                    && !key.repeat
                    && !key.synthetic
                {
                    match key.physical {
                        PhysicalKey::Code(KeyCode::F6) => self.controls.settings.ime_inline ^= true,
                        PhysicalKey::Code(KeyCode::F10) => ctx.exit(),
                        _ => {}
                    }
                }
                Some(input)
            }
            _ => None,
        };
        if let Err(error) = self.frame(ctx, input) {
            self.fail(ctx, error);
        }
    }

    fn update(&mut self, ctx: &mut WindowContext<'_>) {
        if let Some(renderer) = &mut self.renderer {
            match renderer.poll_frame() {
                Ok(Some(result)) => {
                    self.pending = false;
                    self.report.presented |= result == FrameResult::Presented;
                }
                Ok(None) => {}
                Err(error) => return self.fail(ctx, error.into()),
            }
        }
        if let Err(error) = self.frame(ctx, None) {
            self.fail(ctx, error);
        }
    }

    fn render(&mut self, ctx: &mut WindowContext<'_>) {
        if let Err(error) = self.draw(ctx) {
            self.fail(ctx, error);
        }
    }

    fn stopping(&mut self) {
        self.ui_renderer = None;
        self.renderer = None;
    }
}

#[derive(Default)]
struct PlatformState {
    allowed: bool,
    password: bool,
    area: Option<Rect>,
}

struct Platform<'a, 'window> {
    ctx: &'a mut WindowContext<'window>,
    clipboard: &'a mut Option<Clipboard>,
    state: &'a mut PlatformState,
}

impl Platform<'_, '_> {
    fn clipboard(&mut self) -> Option<&mut Clipboard> {
        if self.clipboard.is_none() {
            *self.clipboard = Clipboard::new().ok();
        }
        self.clipboard.as_mut()
    }
}

impl UiPlatform for Platform<'_, '_> {
    fn window_focused(&self) -> bool {
        self.ctx.has_focus()
    }

    fn set_ime_allowed(&mut self, allowed: bool) {
        self.ctx.set_text_input(allowed);
        self.state.allowed = allowed;
    }

    fn set_ime_purpose(&mut self, purpose: ImePurpose) {
        let password = purpose == ImePurpose::Password;
        self.ctx.set_ime_password(password);
        self.state.password = password;
    }

    fn set_ime_cursor_area(&mut self, area: Rect) {
        let [x, y, right, bottom] = area;
        self.ctx.set_ime_cursor_area(PixelRect {
            x,
            y,
            width: right.saturating_sub(x).max(1) as u32,
            height: bottom.saturating_sub(y).max(1) as u32,
        });
        self.state.area = Some(area);
    }

    fn clipboard_text(&mut self) -> Option<String> {
        self.clipboard()?.paste_text().ok()
    }

    fn set_clipboard_text(&mut self, text: &str) {
        if let Some(clipboard) = self.clipboard() {
            let _ = clipboard.copy_text(text);
        }
    }

    fn set_cursor_shape(&mut self, shape: cs_ui::CursorShape) {
        let shape = match shape {
            cs_ui::CursorShape::Text => CursorShape::Text,
            _ => CursorShape::Default,
        };
        self.ctx.set_cursor(&CursorMode::Os(shape));
    }
}
