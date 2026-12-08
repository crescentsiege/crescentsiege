//! Story scene and dialogue overlays (BLC-040 to BLC-043, NQP-051).

use std::time::Duration;

use cs_audio::game::music::MusicRequest;
use cs_formats::{
    layout::{HorizontalAlign, NodeKind, WindowStyle},
    table::Value,
};
use cs_render::texture::LoadState;
use cs_ui::{
    NodeId,
    draw::{UiDrawList, UiFilter, UiQuad, UiTexture},
    windows::{UiWindow, WindowId},
};

use crate::front::{FrontRuntime, Screen};

const TOP: &str = "story_top";
const BOTTOM: &str = "story_bottom";
const WINDOWS_USED: [&str; 3] = [TOP, "story_middle", BOTTOM];

#[derive(Debug)]
struct Caption {
    start: f64,
    end: f64,
    text: String,
}

#[derive(Debug)]
struct Backdrop {
    asset: String,
    uv: Option<[f32; 4]>,
    size: [u32; 2],
    status: LoadState,
}

#[derive(Debug)]
struct Music {
    id: u32,
    volume: f32,
    fade: f32,
}

#[derive(Debug)]
pub(super) struct Scene {
    started: f64,
    opened: Option<f64>,
    closing: Option<f64>,
    captions: Vec<Caption>,
    end: f64,
    backdrop: Option<Backdrop>,
    original: Option<(WindowId, NodeId, NodeKind)>,
    caption_style: Option<(WindowId, NodeId, NodeKind)>,
    positions: [Option<(WindowId, [i32; 2])>; 2],
    top_visible: u64,
    music: Option<Music>,
    /// The scene's track on the world's music player, from its start until it is stopped.
    track: Option<u32>,
    sound_override: bool,
}

pub(super) fn scale_alpha(colour: u32, factor: f64) -> u32 {
    let [alpha, r, g, b] = colour.to_be_bytes();
    u32::from_be_bytes([(f64::from(alpha) * factor.clamp(0.0, 1.0)).round() as u8, r, g, b])
}

impl FrontRuntime {
    pub(super) fn nqp_story_running(&self) -> bool {
        self.nqp.scene.is_some()
            || self.nqp.dialogue.overlay_running()
            || self.nqp.dialogue.story_dialogue_running()
    }

    // Use the window's live visibility for the HUD. Reopening a window would apply
    // its normal dock and hide-others policies to the rest of the HUD.
    pub(crate) fn story_hides_window(&self, window: &UiWindow) -> bool {
        self.screen() == Screen::World
            && (self.scene_active() || self.nqp.dialogue.story_visible())
            && !WINDOWS_USED.contains(&window.name())
            && !(self.scene_active() && window.has_style(WindowStyle::KeepOnHideAll))
    }

    pub(crate) fn sync_story_windows(&mut self) {
        if self.screen() != Screen::World || !self.nqp_story_running() {
            for (id, root) in self.nqp.obscured_windows.drain() {
                if let Some(window) = self.ui.windows.window_mut(id) {
                    window.tree.set_hidden(root, false);
                }
            }
            if let Some(id) = self.nqp.story_focus.take() {
                self.ui.windows.focus(id);
            }
            return;
        }
        let obscured: Vec<_> = self
            .ui
            .windows
            .visible()
            .filter(|(_, window)| self.story_hides_window(window))
            .filter_map(|(id, window)| Some((id, window.tree.root()?)))
            .collect();
        self.nqp.obscured_windows.retain(|&id, root| {
            if obscured.contains(&(id, *root)) {
                return true;
            }
            if let Some(window) = self.ui.windows.window_mut(id) {
                window.tree.set_hidden(*root, false);
            }
            false
        });
        for (id, root) in obscured {
            if let Some(window) = self.ui.windows.window_mut(id)
                && window.tree.is_visible(root)
            {
                window.tree.set_hidden(root, true);
                self.nqp.obscured_windows.insert(id, root);
            }
        }
        if let Some(id) = self.nqp_window(BOTTOM)
            && self.ui.windows.focused_target() != Some(id)
        {
            self.ui.windows.focus_overlay(id);
        }
    }

    pub(super) fn remember_story_focus(&mut self) {
        self.nqp.story_focus = self.nqp.story_focus.or(self.ui.windows.focused());
    }

    pub(super) fn observe_nqp_scene(&mut self, id: u32) {
        let Some(row) = self
            .content
            .tables
            .get("story_scenes")
            .and_then(|table| table.get(id))
        else {
            self.nqp.unknown_scenes = self.nqp.unknown_scenes.saturating_add(1);
            return;
        };
        if self.nqp_story_running()
            || self.screen != Screen::World
            || self.changing_world_zone()
            || self
                .world_controls
                .as_ref()
                .is_some_and(|world| world.mover.locks.dead)
            || self.nqp_window(TOP).is_none()
            || self.nqp_window(BOTTOM).is_none()
        {
            return;
        }
        let captions = match row.get("captions") {
            Some(Value::List(rows)) => rows
                .into_iter()
                .filter_map(|row| {
                    let get = |key| {
                        row.record_fields()?
                            .find_map(|(name, value)| (name == key).then_some(value))
                    };
                    let (Value::F32(start), Value::F32(end), Value::Text(text)) =
                        (get("start")?, get("end")?, get("text")?)
                    else {
                        return None;
                    };
                    (*end > *start).then(|| Caption {
                        start: f64::from(*start),
                        end: f64::from(*end),
                        text: self.nqp_text(text, &[]),
                    })
                })
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        let float = |key, default| match row.get(key) {
            Some(Value::F32(value)) => value,
            _ => default,
        };
        let music = match row.get("music") {
            Some(Value::UInt(id)) if id != 0 => u32::try_from(id).ok().and_then(|id| {
                let sound = self.content.tables.get("sound")?.get(id)?;
                let Value::Asset(_) = sound.get("asset")? else {
                    return None;
                };
                Some(Music {
                    id,
                    volume: float("music_volume", 0.8),
                    fade: float("music_fade", 3.0),
                })
            }),
            _ => None,
        };
        let backdrop = match row.get("backdrop") {
            Some(Value::Asset(asset)) => {
                let uv = match row.get("backdrop_uv") {
                    Some(Value::List(values)) => match values.as_slice() {
                        [Value::F32(l), Value::F32(t), Value::F32(r), Value::F32(b)] => {
                            Some([*l, *t, *r, *b])
                        }
                        _ => None,
                    },
                    _ => None,
                };
                Some(Backdrop {
                    asset: asset.to_owned(),
                    uv,
                    size: [1; 2],
                    status: LoadState::Loading,
                })
            }
            _ => None,
        };
        let end = captions.iter().map(|caption| caption.end).fold(0.0, f64::max);
        let top_visible = match row.get("top_visible") {
            Some(Value::UInt(percent)) => percent,
            _ => 30,
        };
        self.remember_story_focus();
        self.nqp.scene = Some(Scene {
            started: self.time.now,
            opened: None,
            closing: None,
            captions,
            end,
            backdrop,
            original: None,
            caption_style: None,
            positions: [None; 2],
            top_visible,
            music,
            track: None,
            sound_override: false,
        });
    }

    fn open_scene(&mut self, scene: &mut Scene) {
        scene.opened = Some(self.time.now);
        self.nqp_set_text(TOP, "str_story", String::new());
        self.nqp_hidden(BOTTOM, "txt_skip", false);
        for index in 0..2 {
            self.nqp_hidden(BOTTOM, &format!("btn_{index}"), true);
            self.nqp_hidden(BOTTOM, &format!("img_{index}"), true);
        }
        if let Some(id) = self.nqp_window("story_middle") {
            self.ui.windows.hide_immediately(id);
        }
        if let Some(id) = self.nqp_window(TOP) {
            self.ui.windows.show_passive(id);
            if let Some(backdrop) = &scene.backdrop
                && backdrop.status == LoadState::Ready
                && let Some(node) = self.nqp_control(TOP, "img_background")
                && let Some(image) = self
                    .ui
                    .windows
                    .window_mut(id)
                    .and_then(|window| window.tree.node_mut(node))
                && matches!(image.kind, NodeKind::Image { .. })
            {
                let mut original = image.kind.clone();
                if let NodeKind::Image {
                    texture,
                    uv,
                    animated,
                    ..
                } = &mut original
                {
                    *texture = Some(backdrop.asset.clone());
                    let [width, height] = backdrop.size;
                    *uv = backdrop.uv.unwrap_or([0.0, 0.0, width as f32, height as f32]);
                    *animated = false;
                }
                scene.original = Some((id, node, std::mem::replace(&mut image.kind, original)));
            }
        }
        if let Some(id) = self.nqp_window(BOTTOM) {
            self.ui.windows.show_without_opening(id, true);
        }
        scene.positions = [TOP, BOTTOM].map(|name| {
            let id = self.nqp_window(name)?;
            let [x, y, _, _] = self.ui.windows.window(id)?.rect();
            Some((id, [x, y]))
        });
        scene.caption_style = (|| {
            let id = self.nqp_window(TOP)?;
            let node = self.nqp_control(TOP, "str_story")?;
            Some((
                id,
                node,
                self.ui.windows.window(id)?.tree.node(node)?.kind.clone(),
            ))
        })();
        scene.sound_override = scene.end > 0.0;
        // BLC-042: the music starts with the scene's opening, on the world's music player, which
        // stops the zone's music at once (AUD-053).
        if scene.sound_override
            && let Some(music) = scene.music.take()
        {
            self.request_world_music(MusicRequest::Story {
                id: music.id,
                volume: music.volume,
                fade: Duration::try_from_secs_f32(music.fade).unwrap_or(Duration::ZERO),
            });
            scene.track = Some(music.id);
        }
    }

    fn position_scene(&mut self, top_visible: u64) {
        let [width, height] = self.ui.windows.viewport().map(|axis| axis as i32);
        for name in [TOP, BOTTOM] {
            let Some(id) = self.nqp_window(name) else { continue };
            let Some(window) = self.ui.windows.window(id) else {
                continue;
            };
            let [l, t, r, b] = window.rect();
            let h = b - t;
            let x = (width - (r - l)) / 2;
            let y = if name == TOP {
                height - h
            } else {
                -h + (i64::from(h) * top_visible as i64 / 100) as i32
            };
            self.ui.windows.move_to(id, [x, y]);
        }
    }

    pub(super) fn advance_scene(&mut self) {
        let Some(mut scene) = self.nqp.scene.take() else {
            return;
        };
        let now = self.time.now;
        let fade_out = self.scene_seconds("fade_out", 3.9);
        let hold = self.scene_seconds("hold", 0.1);
        if scene.opened.is_none() && now + 1e-9 >= scene.started + fade_out + hold {
            let loading = scene
                .backdrop
                .as_ref()
                .is_some_and(|backdrop| backdrop.status == LoadState::Loading);
            if !loading || now + 1e-9 >= scene.started + fade_out + hold + 2.0 {
                if let Some(backdrop) = &scene.backdrop
                    && backdrop.status != LoadState::Ready
                {
                    tracing::warn!(asset = %backdrop.asset, "story backdrop was unavailable");
                }
                self.open_scene(&mut scene);
            }
        }
        if let Some(opened) = scene.opened {
            self.position_scene(scene.top_visible);
            let age = now - opened + 1e-9;
            if let Some(closing) = scene.closing {
                if now - closing + 1e-9 >= self.scene_seconds("close_fade", 0.8) {
                    self.nqp.scene = Some(scene);
                    self.end_scene();
                    return;
                }
            } else {
                let caption = scene
                    .captions
                    .iter()
                    .filter(|caption| caption.start <= age)
                    .max_by(|left, right| left.start.total_cmp(&right.start))
                    .filter(|caption| age < caption.end);
                self.paint_scene_caption(caption, age);
                if age >= scene.end {
                    self.stop_scene_sound(&mut scene);
                }
            }
        }
        self.nqp.scene = Some(scene);
    }

    fn paint_scene_caption(&mut self, caption: Option<&Caption>, age: f64) {
        let (text, alpha) = caption.map_or(("", 0.0), |caption| {
            let fade = self.scene_seconds("caption_fade", 0.8);
            let incoming = if fade > 0.0 {
                (age - caption.start) / fade
            } else {
                1.0
            };
            (caption.text.as_str(), incoming.min(caption.end - age))
        });
        let colour = self
            .content
            .profile
            .int("blc.story.colour")
            .unwrap_or(0xffff_ffff) as u32;
        self.nqp_set_text(TOP, "str_story", text.to_owned());
        let Some(node) = self.nqp_control(TOP, "str_story") else {
            return;
        };
        let Some(window) = self.nqp_window(TOP).and_then(|id| self.ui.windows.window_mut(id)) else {
            return;
        };
        if let Some(node) = window.tree.node_mut(node)
            && let NodeKind::Text(spec) = &mut node.kind
        {
            spec.colour = scale_alpha(colour, alpha);
            spec.align = HorizontalAlign::Centre;
        }
    }

    pub fn scene_active(&self) -> bool {
        self.nqp.scene.is_some()
    }

    pub fn scene_open(&self) -> bool {
        self.nqp
            .scene
            .as_ref()
            .is_some_and(|scene| scene.opened.is_some())
    }

    pub(crate) fn skip_scene(&mut self) -> bool {
        let Some(mut scene) = self
            .nqp
            .scene
            .take_if(|scene| scene.opened.is_some() && scene.closing.is_none())
        else {
            return false;
        };
        self.stop_scene_sound(&mut scene);
        scene.closing = Some(self.time.now);
        self.nqp.scene = Some(scene);
        self.advance_scene();
        true
    }

    pub(in crate::front) fn end_scene(&mut self) {
        let Some(mut scene) = self.nqp.scene.take() else {
            return;
        };
        self.stop_scene_sound(&mut scene);
        if let Some((window, id, original)) = scene.original
            && let Some(node) = self
                .ui
                .windows
                .window_mut(window)
                .and_then(|window| window.tree.node_mut(id))
        {
            node.kind = original;
        }
        if scene.opened.is_some() {
            self.nqp_set_text(TOP, "str_story", String::new());
        }
        if let Some((window, id, original)) = scene.caption_style
            && let Some(node) = self
                .ui
                .windows
                .window_mut(window)
                .and_then(|w| w.tree.node_mut(id))
        {
            node.kind = original;
        }
        for (window, position) in scene.positions.into_iter().flatten() {
            self.ui.windows.move_to(window, position);
        }
        for name in WINDOWS_USED {
            if let Some(id) = self.nqp_window(name) {
                self.ui.windows.hide_without_refocus(id);
            }
        }
    }

    fn stop_scene_sound(&mut self, scene: &mut Scene) {
        if let Some(id) = scene.track.take() {
            self.request_world_music(MusicRequest::Stop {
                id,
                fade: Duration::ZERO,
            });
        }
        scene.music = None;
        if std::mem::take(&mut scene.sound_override) {
            let background = self.mixer().settings().background;
            self.apply_scene_audio_settings(background);
        }
    }

    pub(in crate::front) fn apply_scene_audio_settings(&mut self, background: bool) {
        let active = self.nqp.scene.as_ref().is_some_and(|scene| scene.sound_override);
        let music = toml::Value::Boolean(
            active
                || self
                    .content
                    .profile
                    .bool(cs_profile::engine::audio::MUSIC)
                    .unwrap_or(true),
        );
        let effects = toml::Value::Boolean(
            !active
                && self
                    .content
                    .profile
                    .bool(cs_profile::engine::audio::EFFECTS)
                    .unwrap_or(true),
        );
        crate::settings::window::apply_audio(
            &mut self.audio.mixer,
            |key| match key {
                "audio.music" if active => Some(&music),
                "audio.effects" if active => Some(&effects),
                "audio.music" => self.settings.value(key).or(Some(&music)),
                "audio.effects" => self.settings.value(key).or(Some(&effects)),
                _ => self.settings.value(key),
            },
            background,
        );
    }

    pub fn pending_story_backdrop(&self) -> Option<&str> {
        let scene = self.nqp.scene.as_ref().filter(|scene| scene.opened.is_none())?;
        scene.backdrop.as_ref().map(|backdrop| backdrop.asset.as_str())
    }

    pub fn story_backdrop_state(&mut self, status: LoadState, size: [u32; 2]) {
        if let Some(backdrop) = self.nqp.scene.as_mut().and_then(|scene| scene.backdrop.as_mut()) {
            backdrop.status = status;
            backdrop.size = size;
        }
    }

    pub fn unknown_story_scenes(&self) -> u64 {
        self.nqp.unknown_scenes
    }

    pub(super) fn scene_opacity(&self) -> Option<f32> {
        let closing = self.nqp.scene.as_ref()?.closing?;
        Some((1.0 - elapsed_fraction(self.time.now - closing, self.scene_seconds("close_fade", 0.8))) as f32)
    }

    pub(in crate::front) fn draw_scene_fade(&self, list: &mut UiDrawList) {
        let Some(scene) = &self.nqp.scene else { return };
        let alpha = if let Some(opened) = scene.opened {
            1.0 - elapsed_fraction(self.time.now - opened, self.scene_seconds("fade_in", 3.9))
        } else {
            elapsed_fraction(self.time.now - scene.started, self.scene_seconds("fade_out", 3.9))
        };
        let alpha = alpha * f64::from(self.scene_opacity().unwrap_or(1.0));
        if alpha > 0.0 {
            let [width, height] = self.ui.windows.viewport().map(|axis| axis as f32);
            list.quads.push(UiQuad {
                texture: UiTexture::Solid,
                rect: [0.0, 0.0, width, height],
                uv: [0.0; 4],
                colour: scale_alpha(0xff00_0000, alpha),
                filter: UiFilter::Point,
            });
        }
    }

    fn scene_seconds(&self, key: &str, default: f64) -> f64 {
        self.content
            .profile
            .float(&format!("blc.story.{key}"))
            .unwrap_or(default)
    }
}

fn elapsed_fraction(elapsed: f64, total: f64) -> f64 {
    if total > 0.0 {
        (elapsed / total).clamp(0.0, 1.0)
    } else {
        1.0
    }
}
