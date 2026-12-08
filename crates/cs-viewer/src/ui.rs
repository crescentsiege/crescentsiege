//! `egui` integration over `cs-platform` events, system-font discovery with a built-in
//! fallback bitmap glyph rasterizer (so `egui` works with `default-features = false` and no
//! non-allowlisted font licenses), and the asset browser / camera UI.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use cs_engine::scene::camera::{Camera, CameraMode};
use cs_pack_core::AssetId;

use crate::package::PackageOrigin;
use cs_platform::input::{
    ButtonState, InputEvent, KeyCode, LogicalKey, Modifiers as PlatformModifiers, MouseButton, NamedKey,
    PhysicalKey, TextEvent, WheelSource,
};
use cs_platform::window::{PixelSize, PlatformEvent, WindowEvent};

use crate::browser::AssetCatalog;

const MAX_SYSTEM_FONT_BYTES: u64 = 16 * 1024 * 1024;

/// Actions triggered by UI buttons during a frame.
#[derive(Debug, Default)]
pub struct UiActions {
    /// Newly selected asset ID from the asset browser, if changed.
    pub select_asset: Option<AssetId>,
    pub select_zone: Option<u32>,
    /// User clicked the "Frame (F)" button.
    pub frame_camera: bool,
    /// User clicked the camera mode toggle button.
    pub toggle_camera_mode: bool,
    /// User clicked the "Save Camera (C)" button.
    pub save_camera: bool,
}

/// Bridges `cs-platform` [`PlatformEvent`]s into `egui::RawInput` and owns the `egui::Context`.
#[derive(Debug)]
pub struct EguiBridge {
    ctx: egui::Context,
    raw_input: egui::RawInput,
    modifiers: egui::Modifiers,
    scale_factor: f32,
    screen_size_px: PixelSize,
    focused: bool,
}

impl EguiBridge {
    /// Creates an `egui::Context` configured with system fonts (if available) plus a built-in
    /// ASCII bitmap fallback [`egui::GlyphRasterizer`].
    pub fn new(size: PixelSize, scale_factor: f64, max_texture_side: usize) -> Self {
        let ctx = egui::Context::default();
        configure_fonts(&ctx);
        let scale = sanitize_scale(scale_factor);
        let mut raw_input = egui::RawInput {
            max_texture_side: Some(max_texture_side),
            focused: true,
            ..Default::default()
        };
        update_viewport_info(&mut raw_input, size, scale);
        Self {
            ctx,
            raw_input,
            modifiers: egui::Modifiers::default(),
            scale_factor: scale,
            screen_size_px: size,
            focused: true,
        }
    }

    pub fn context(&self) -> &egui::Context {
        &self.ctx
    }

    /// Whether `egui` currently wants pointer input (e.g., cursor is over the side panel).
    pub fn wants_pointer(&self) -> bool {
        self.ctx.egui_wants_pointer_input()
    }

    /// Whether `egui` currently wants keyboard input (e.g., search box is focused).
    pub fn wants_keyboard(&self) -> bool {
        self.ctx.egui_wants_keyboard_input()
    }

    /// Translates a `cs-platform` event into `egui::RawInput`.
    pub fn on_event(&mut self, event: &PlatformEvent) {
        match event {
            PlatformEvent::Window(win) => match win {
                WindowEvent::Resized { size, scale_factor } => {
                    self.screen_size_px = *size;
                    self.scale_factor = sanitize_scale(*scale_factor);
                    update_viewport_info(&mut self.raw_input, self.screen_size_px, self.scale_factor);
                }
                WindowEvent::ScaleFactorChanged { scale_factor } => {
                    self.scale_factor = sanitize_scale(*scale_factor);
                    update_viewport_info(&mut self.raw_input, self.screen_size_px, self.scale_factor);
                }
                WindowEvent::FocusChanged { focused } => {
                    self.focused = *focused;
                    self.raw_input.focused = *focused;
                    self.raw_input.events.push(egui::Event::WindowFocused(*focused));
                }
                WindowEvent::RenderingChanged { .. } | WindowEvent::CloseRequested => {}
            },
            PlatformEvent::Input(input) => self.on_input_event(input),
        }
    }

    fn on_input_event(&mut self, input: &InputEvent) {
        match input {
            InputEvent::Modifiers(mods) => {
                self.modifiers = map_modifiers(*mods);
                self.raw_input
                    .events
                    .push(egui::Event::ModifiersChanged(self.modifiers));
            }
            InputEvent::CursorMoved(pos) => {
                let pt = egui::pos2(pos.x as f32 / self.scale_factor, pos.y as f32 / self.scale_factor);
                self.raw_input.events.push(egui::Event::PointerMoved(pt));
            }
            InputEvent::CursorLeft => {
                self.raw_input.events.push(egui::Event::PointerGone);
            }
            InputEvent::CursorEntered | InputEvent::RawMotion { .. } => {}
            InputEvent::MouseButton {
                button,
                state,
                position,
                ..
            } => {
                if let Some(btn) = map_mouse_button(*button) {
                    let pos = egui::pos2(
                        position.x as f32 / self.scale_factor,
                        position.y as f32 / self.scale_factor,
                    );
                    self.raw_input.events.push(egui::Event::PointerButton {
                        pos,
                        button: btn,
                        pressed: *state == ButtonState::Pressed,
                        modifiers: self.modifiers,
                    });
                }
            }
            InputEvent::Wheel(steps) => {
                let unit = match steps.source {
                    WheelSource::Lines => egui::MouseWheelUnit::Line,
                    WheelSource::Pixels => egui::MouseWheelUnit::Point,
                };
                let delta = match steps.source {
                    WheelSource::Lines => egui::vec2(steps.x, steps.y),
                    WheelSource::Pixels => egui::vec2(steps.x * 20.0, steps.y * 20.0),
                };
                self.raw_input.events.push(egui::Event::MouseWheel {
                    unit,
                    delta,
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: self.modifiers,
                });
            }
            InputEvent::Key(key_event) => {
                let physical_key = match key_event.physical {
                    PhysicalKey::Code(code) => map_key_code(code),
                    PhysicalKey::Unidentified(_) => None,
                };
                let logical_key = map_logical_key(&key_event.logical).or(physical_key);
                if let Some(key) = logical_key {
                    self.raw_input.events.push(egui::Event::Key {
                        key,
                        physical_key,
                        pressed: key_event.state == ButtonState::Pressed,
                        repeat: key_event.repeat,
                        modifiers: self.modifiers,
                    });
                }
            }
            InputEvent::Text(text_event) => match text_event {
                TextEvent::Chars(text) => {
                    if !text.is_empty() {
                        self.raw_input.events.push(egui::Event::Text(text.clone()));
                    }
                }
                TextEvent::CompositionStart => {}
                TextEvent::CompositionUpdate { text, cursor } => {
                    let active_range_chars = cursor.map(|(start, end)| {
                        let c_start = text.get(..start).map_or(0, |s| s.chars().count());
                        let c_end = text.get(..end).map_or(c_start, |s| s.chars().count());
                        c_start..c_end
                    });
                    self.raw_input
                        .events
                        .push(egui::Event::Ime(egui::ImeEvent::Preedit {
                            text: text.clone(),
                            active_range_chars,
                        }));
                }
                TextEvent::CompositionCommit(text) => {
                    self.raw_input
                        .events
                        .push(egui::Event::Ime(egui::ImeEvent::Commit(text.clone())));
                }
                TextEvent::CompositionCancel => {
                    self.raw_input
                        .events
                        .push(egui::Event::Ime(egui::ImeEvent::Preedit {
                            text: String::new(),
                            active_range_chars: None,
                        }));
                }
            },
        }
    }

    /// Runs one `egui` UI pass and returns the [`egui::FullOutput`].
    pub fn run(
        &mut self,
        elapsed_secs: f64,
        dt_secs: f32,
        build_ui: impl FnMut(&mut egui::Ui),
    ) -> egui::FullOutput {
        self.raw_input.time = Some(elapsed_secs);
        self.raw_input.predicted_dt = dt_secs.clamp(1.0 / 240.0, 0.25);
        update_viewport_info(&mut self.raw_input, self.screen_size_px, self.scale_factor);
        let input = self.raw_input.take();
        self.ctx.run_ui(input, build_ui)
    }
}

pub struct BrowserSelection<'a> {
    pub catalog: &'a AssetCatalog,
    pub zones: Option<&'a cs_world::zone::Zones>,
    pub active_zone: Option<u32>,
}

/// Renders the left-hand asset browser, selected asset details, and camera status bar.
pub fn draw_viewer_ui(
    ui: &mut egui::Ui,
    origin: &PackageOrigin,
    selection: BrowserSelection<'_>,
    search_query: &mut String,
    camera: &Camera,
    status_message: Option<&str>,
) -> UiActions {
    let mut actions = UiActions::default();
    let BrowserSelection {
        catalog,
        zones,
        active_zone,
    } = selection;
    let zone = zones.and_then(|zones| active_zone.and_then(|id| zones.get(id)));

    egui::Panel::left("asset_browser")
        .resizable(true)
        .default_size(310.0)
        .show(ui, |ui| {
            ui.heading("CS Asset Viewer");
            ui.label(format!("{origin} ({})", origin.trust_label()));
            ui.label(format!("Assets: {}", catalog.total_count()));
            ui.separator();

            ui.horizontal(|ui| {
                ui.label("Search:");
                ui.add(
                    egui::TextEdit::singleline(search_query)
                        .hint_text("asset ID...")
                        .desired_width(f32::INFINITY),
                );
            });
            if !search_query.is_empty() && ui.small_button("Clear search").clicked() {
                search_query.clear();
            }
            ui.separator();

            let grouped = catalog.grouped_search(search_query);
            let selected_id = catalog.selected_id();
            let footer_height = if zone.is_some() { 285.0 } else { 220.0 };
            egui::ScrollArea::vertical()
                .id_salt("asset_list_scroll")
                .max_height((ui.available_height() - footer_height).max(120.0))
                .show(ui, |ui| {
                    let mut any_shown = false;
                    if let Some(zones) = zones {
                        let needle = search_query.trim().to_ascii_lowercase();
                        let matches: Vec<_> = zones
                            .iter()
                            .filter(|row| {
                                needle.is_empty()
                                    || row.id.to_string().contains(&needle)
                                    || [row.label, row.name, row.zone]
                                        .iter()
                                        .any(|s| s.to_ascii_lowercase().contains(&needle))
                            })
                            .collect();
                        if !matches.is_empty() {
                            any_shown = true;
                            egui::CollapsingHeader::new(format!("Zones ({})", matches.len()))
                                .default_open(true)
                                .show(ui, |ui| {
                                    for row in matches {
                                        if ui
                                            .selectable_label(
                                                active_zone == Some(row.id),
                                                format!("{} {}", row.id, row.label),
                                            )
                                            .clicked()
                                        {
                                            actions.select_zone = Some(row.id);
                                        }
                                    }
                                });
                        }
                    }
                    for (group, items) in grouped {
                        if items.is_empty() && !search_query.trim().is_empty() {
                            continue;
                        }
                        any_shown = true;
                        let heading = format!("{} ({})", group.label(), items.len());
                        let default_open = !items.is_empty();
                        egui::CollapsingHeader::new(heading)
                            .default_open(default_open)
                            .show(ui, |ui| {
                                for asset in items {
                                    let is_selected = selected_id == Some(&asset.id);
                                    if ui.selectable_label(is_selected, asset.id.as_str()).clicked() {
                                        actions.select_asset = Some(asset.id.clone());
                                    }
                                }
                            });
                    }
                    if !any_shown {
                        ui.label("No assets match the search filter.");
                    }
                });

            ui.separator();
            if let Some(row) = zone {
                ui.strong("Current Zone");
                ui.label(format!("{} {}", row.id, row.name));
                ui.label(row.zone);
                ui.label(row.environment);
            } else if let Some(asset) = catalog.selected() {
                ui.strong("Current Asset");
                ui.label(asset.id.as_str());
                ui.label(format!(
                    "kind: {} (v{})  role: {}",
                    asset.kind, asset.format, asset.role
                ));
                ui.label(format!("pkg: {}@{}", asset.package_name, asset.package_version));
                ui.label(format!("size: {} B ({} B stored)", asset.size, asset.stored_size));
            } else {
                ui.label("None selected");
            }

            ui.separator();
            ui.strong("Camera");
            let mode_name = match camera.mode {
                CameraMode::Orbit => "Orbit",
                CameraMode::FreeFly => "Free-Fly",
            };
            let eye = camera.eye();
            let tgt = camera.look_target();
            if zone.is_some() {
                ui.label(mode_name);
            } else {
                ui.label(format!("Mode: {mode_name}  (Tab to toggle)"));
            }
            ui.label(format!("Eye: ({:.2}, {:.2}, {:.2})", eye.x, eye.y, eye.z));
            ui.label(format!(
                "Target: ({:.2}, {:.2}, {:.2})  d={:.2}m",
                tgt.x, tgt.y, tgt.z, camera.distance
            ));
            ui.horizontal(|ui| {
                if zone.is_none() && ui.button("Mode (Tab)").clicked() {
                    actions.toggle_camera_mode = true;
                }
                if ui.button("Frame (F)").clicked() {
                    actions.frame_camera = true;
                }
                if ui.button("Save (C)").clicked() {
                    actions.save_camera = true;
                }
            });
            if let Some(msg) = status_message {
                ui.separator();
                ui.label(msg);
            }
        });

    actions
}

fn sanitize_scale(scale_factor: f64) -> f32 {
    if scale_factor.is_finite() && scale_factor > 0.1 {
        scale_factor as f32
    } else {
        1.0
    }
}

fn update_viewport_info(raw_input: &mut egui::RawInput, size: PixelSize, scale: f32) {
    let w = (size.width.max(1) as f32) / scale;
    let h = (size.height.max(1) as f32) / scale;
    raw_input.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w, h)));
    if let Some(vp) = raw_input.viewports.get_mut(&raw_input.viewport_id) {
        vp.native_pixels_per_point = Some(scale);
    }
}

fn map_modifiers(mods: PlatformModifiers) -> egui::Modifiers {
    egui::Modifiers {
        alt: mods.alt,
        ctrl: mods.control,
        shift: mods.shift,
        mac_cmd: cfg!(target_os = "macos") && mods.logo,
        command: if cfg!(target_os = "macos") {
            mods.logo
        } else {
            mods.control
        },
    }
}

fn map_mouse_button(button: MouseButton) -> Option<egui::PointerButton> {
    match button {
        MouseButton::Left => Some(egui::PointerButton::Primary),
        MouseButton::Right => Some(egui::PointerButton::Secondary),
        MouseButton::Middle => Some(egui::PointerButton::Middle),
        MouseButton::Back => Some(egui::PointerButton::Extra1),
        MouseButton::Forward => Some(egui::PointerButton::Extra2),
        MouseButton::Other(_) => None,
    }
}

fn map_logical_key(key: &LogicalKey) -> Option<egui::Key> {
    match key {
        LogicalKey::Named(named) => match named {
            NamedKey::ArrowDown => Some(egui::Key::ArrowDown),
            NamedKey::ArrowLeft => Some(egui::Key::ArrowLeft),
            NamedKey::ArrowRight => Some(egui::Key::ArrowRight),
            NamedKey::ArrowUp => Some(egui::Key::ArrowUp),
            NamedKey::Escape => Some(egui::Key::Escape),
            NamedKey::Tab => Some(egui::Key::Tab),
            NamedKey::Backspace => Some(egui::Key::Backspace),
            NamedKey::Enter => Some(egui::Key::Enter),
            NamedKey::Space => Some(egui::Key::Space),
            NamedKey::Insert => Some(egui::Key::Insert),
            NamedKey::Delete => Some(egui::Key::Delete),
            NamedKey::Home => Some(egui::Key::Home),
            NamedKey::End => Some(egui::Key::End),
            NamedKey::PageUp => Some(egui::Key::PageUp),
            NamedKey::PageDown => Some(egui::Key::PageDown),
            _ => None,
        },
        LogicalKey::Character(s) => egui::Key::from_name(s),
        LogicalKey::Dead(_) | LogicalKey::Unidentified => None,
    }
}

fn map_key_code(code: KeyCode) -> Option<egui::Key> {
    match code {
        KeyCode::ArrowDown => Some(egui::Key::ArrowDown),
        KeyCode::ArrowLeft => Some(egui::Key::ArrowLeft),
        KeyCode::ArrowRight => Some(egui::Key::ArrowRight),
        KeyCode::ArrowUp => Some(egui::Key::ArrowUp),
        KeyCode::Escape => Some(egui::Key::Escape),
        KeyCode::Tab => Some(egui::Key::Tab),
        KeyCode::Backspace => Some(egui::Key::Backspace),
        KeyCode::Enter | KeyCode::NumpadEnter => Some(egui::Key::Enter),
        KeyCode::Space => Some(egui::Key::Space),
        KeyCode::Insert => Some(egui::Key::Insert),
        KeyCode::Delete => Some(egui::Key::Delete),
        KeyCode::Home => Some(egui::Key::Home),
        KeyCode::End => Some(egui::Key::End),
        KeyCode::PageUp => Some(egui::Key::PageUp),
        KeyCode::PageDown => Some(egui::Key::PageDown),
        KeyCode::KeyA => Some(egui::Key::A),
        KeyCode::KeyB => Some(egui::Key::B),
        KeyCode::KeyC => Some(egui::Key::C),
        KeyCode::KeyD => Some(egui::Key::D),
        KeyCode::KeyE => Some(egui::Key::E),
        KeyCode::KeyF => Some(egui::Key::F),
        KeyCode::KeyG => Some(egui::Key::G),
        KeyCode::KeyH => Some(egui::Key::H),
        KeyCode::KeyI => Some(egui::Key::I),
        KeyCode::KeyJ => Some(egui::Key::J),
        KeyCode::KeyK => Some(egui::Key::K),
        KeyCode::KeyL => Some(egui::Key::L),
        KeyCode::KeyM => Some(egui::Key::M),
        KeyCode::KeyN => Some(egui::Key::N),
        KeyCode::KeyO => Some(egui::Key::O),
        KeyCode::KeyP => Some(egui::Key::P),
        KeyCode::KeyQ => Some(egui::Key::Q),
        KeyCode::KeyR => Some(egui::Key::R),
        KeyCode::KeyS => Some(egui::Key::S),
        KeyCode::KeyT => Some(egui::Key::T),
        KeyCode::KeyU => Some(egui::Key::U),
        KeyCode::KeyV => Some(egui::Key::V),
        KeyCode::KeyW => Some(egui::Key::W),
        KeyCode::KeyX => Some(egui::Key::X),
        KeyCode::KeyY => Some(egui::Key::Y),
        KeyCode::KeyZ => Some(egui::Key::Z),
        KeyCode::Digit0 => Some(egui::Key::Num0),
        KeyCode::Digit1 => Some(egui::Key::Num1),
        KeyCode::Digit2 => Some(egui::Key::Num2),
        KeyCode::Digit3 => Some(egui::Key::Num3),
        KeyCode::Digit4 => Some(egui::Key::Num4),
        KeyCode::Digit5 => Some(egui::Key::Num5),
        KeyCode::Digit6 => Some(egui::Key::Num6),
        KeyCode::Digit7 => Some(egui::Key::Num7),
        KeyCode::Digit8 => Some(egui::Key::Num8),
        KeyCode::Digit9 => Some(egui::Key::Num9),
        _ => None,
    }
}

/// Loads a system TrueType font if available, and installs a fallback procedural 5x7 ASCII
/// bitmap glyph rasterizer so `egui` renders cleanly without `epaint_default_fonts`.
fn configure_fonts(ctx: &egui::Context) {
    let mut defs = egui::FontDefinitions::empty();
    if let Some((path, bytes)) = find_system_font() {
        tracing::debug!(font = %path.display(), bytes = bytes.len(), "loaded system UI font");
        defs.font_data.insert(
            "system_sans".to_owned(),
            Arc::new(egui::FontData::from_owned(bytes)),
        );
        defs.families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .push("system_sans".to_owned());
        defs.families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .push("system_sans".to_owned());
    }
    ctx.set_fonts(defs);
    ctx.add_glyph_rasterizer(egui::GlyphRasterizer::new(
        "cs_viewer::ascii_bitmap_fallback",
        rasterize_ascii_fallback,
    ));
}

fn find_system_font() -> Option<(std::path::PathBuf, Vec<u8>)> {
    const CANDIDATES: &[&str] = &[
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/dejavu/DejaVuSans.ttf",
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "C:\\Windows\\Fonts\\segoeui.ttf",
        "C:\\Windows\\Fonts\\arial.ttf",
    ];
    for candidate in CANDIDATES {
        let path = Path::new(candidate);
        let Ok(meta) = fs::metadata(path) else {
            continue;
        };
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_SYSTEM_FONT_BYTES {
            continue;
        }
        if let Ok(bytes) = fs::read(path) {
            return Some((path.to_path_buf(), bytes));
        }
    }
    None
}

/// Minimal fallback rasterizer for printable ASCII when no system TTF font is installed.
fn rasterize_ascii_fallback(req: &egui::GlyphRasterizerRequest<'_>) -> Option<egui::RasterizedGlyph> {
    let mut chars = req.cluster.chars();
    let ch = chars.next()?;
    if chars.next().is_some() || !ch.is_ascii() {
        return None;
    }
    let scale = (req.font_size_px / 8.0).round().clamp(1.0, 8.0) as usize;
    let advance_px = (6 * scale) as f32;
    if ch == ' ' {
        return Some(egui::RasterizedGlyph {
            bitmap: egui::GlyphBitmap {
                image: egui::ColorImage::filled([1, 1], egui::Color32::TRANSPARENT),
                offset_px: egui::vec2(0.0, 0.0),
                is_color: false,
            },
            advance_px,
        });
    }

    let rows = glyph_5x7(ch);
    let w = 5 * scale;
    let h = 7 * scale;
    let mut pixels = vec![egui::Color32::TRANSPARENT; w * h];
    for (gy, bits) in rows.iter().enumerate() {
        for gx in 0..5 {
            if (bits >> (4 - gx)) & 1 != 0 {
                for sy in 0..scale {
                    for sx in 0..scale {
                        let idx = (gy * scale + sy) * w + (gx * scale + sx);
                        if let Some(px) = pixels.get_mut(idx) {
                            *px = egui::Color32::WHITE;
                        }
                    }
                }
            }
        }
    }
    Some(egui::RasterizedGlyph {
        bitmap: egui::GlyphBitmap {
            image: egui::ColorImage {
                size: [w, h],
                source_size: egui::vec2(w as f32, h as f32),
                pixels,
            },
            offset_px: egui::vec2(0.0, -(h as f32)),
            is_color: false,
        },
        advance_px,
    })
}

/// Compact 5x7 bitmap glyph patterns for printable ASCII (uppercase folded for brevity on fallback).
pub(crate) const fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        '/' => [0x01, 0x01, 0x02, 0x04, 0x08, 0x10, 0x10],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '#' => [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A],
        '@' => [0x0E, 0x11, 0x17, 0x15, 0x17, 0x10, 0x0E],
        '=' => [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        _ => [0x1F, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1F],
    }
}
