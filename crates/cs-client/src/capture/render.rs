//! Draw the live client UI into an off-screen REN-061 target.

use std::{collections::BTreeMap, sync::Arc};

use cs_engine::{
    assets::{LOAD_TIMEOUT, PrerequisiteMissing, Result},
    capture::{front::State, images::WorldBounds, model::Rect},
};
use cs_platform::window::PixelSize;
use cs_profile::{ProfileSource, engine::front::SPLASH_FILE};
use cs_render::{
    Brightness, Color, GpuDevice, Multisampling, OffscreenTarget, ProfileSettings, RenderOptions, RgbaImage,
    TextureAsset, TextureCache, TextureCacheConfig,
    passes::categories::CategoryImage,
    texture::LoadState,
    ui::{UiRenderer, UiTextureView},
};
use cs_ui::{controls::DrawnTextLine, draw::UiDrawList};

use toml::Value;

use crate::{
    front::{FrontRuntime, LoadingOverride, Screen},
    settings::window::number,
};

use super::{content::Content, scene::Scene};

pub(super) struct Rendered {
    pub image: RgbaImage,
    pub categories: Option<CategoryImage>,
    pub text: Vec<Rect>,
    pub ui_only: Option<UiOnly>,
}

pub(super) struct UiOnly {
    pub black: RgbaImage,
    pub white: RgbaImage,
}

impl Rendered {
    pub fn world_bounds<'a>(&'a self, opaque: &'a [Rect]) -> Option<WorldBounds<'a>> {
        let ui = self.ui_only.as_ref()?;
        Some(WorldBounds {
            black: &ui.black,
            white: &ui.white,
            opaque,
        })
    }
}

pub(super) struct Renderer {
    // Boxed: the scene is tens of KiB, and debug builds copy each per-run renderer through several stack frames
    // while the capture runner collects them, which overflowed a 2 MiB test thread.
    pub scene: Box<Scene>,
    size: PixelSize,
    output: OffscreenTarget,
    ui: UiRenderer,
    cache: TextureCache,
    textures: BTreeMap<String, TextureAsset>,
}

impl Renderer {
    pub fn new<'a>(
        source: Arc<Content>,
        gpu: &GpuDevice,
        front: &FrontRuntime,
        size: PixelSize,
        setting: impl Fn(&str) -> Option<&'a Value>,
    ) -> Result<Self> {
        let profile = ProfileSettings::from_profile(&front.content.profile)?;
        let options = RenderOptions {
            brightness: setting("video.brightness")
                .and_then(number)
                .map(Brightness::new)
                .transpose()?
                .unwrap_or_default(),
            multisampling: match setting("video.msaa").and_then(Value::as_str) {
                Some("off") => Multisampling::Off,
                Some("2x" | "x2") => Multisampling::X2,
                Some("4x" | "x4") => Multisampling::X4,
                _ => profile.multisampling,
            },
            color_pipeline: profile.color_pipeline,
        };
        let texture_source = Arc::clone(&source);
        let mut cache = TextureCache::new(
            gpu.clone(),
            TextureCacheConfig {
                color_pipeline: options.color_pipeline,
                ..Default::default()
            },
            move |id| {
                texture_source
                    .read(id.as_str(), 256 * 1024 * 1024)
                    .map_err(|error| error.to_string())
            },
        )?;
        let textures = front
            .content
            .loading_texture_requests()
            .into_iter()
            .map(|id| Ok((id.to_owned(), cache.load_asset(id.parse()?))))
            .collect::<Result<_>>()?;
        Ok(Self {
            scene: Box::new(Scene::new(Arc::clone(&source), gpu, options, size, setting)?),
            size,
            output: OffscreenTarget::with_device(gpu, size, options)?,
            ui: UiRenderer::with_developer_placeholders(gpu, options, front.options.startup.developer)?,
            cache,
            textures,
        })
    }

    pub fn frame(
        &mut self,
        front: &mut FrontRuntime,
        state: Option<State>,
        splash_time: f64,
        animation: (f64, f64),
        world_bounds: bool,
    ) -> Result<Rendered> {
        self.frame_with_categories(front, state, splash_time, animation, world_bounds, false)
    }

    fn finish_textures(&mut self) -> Result<()> {
        match self.cache.finish_pending(LOAD_TIMEOUT) {
            Ok(_) | Err(cs_render::texture::TextureError::Timeout { .. }) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn frame_with_categories(
        &mut self,
        front: &mut FrontRuntime,
        state: Option<State>,
        splash_time: f64,
        (animation_time, loop_phase): (f64, f64),
        world_bounds: bool,
        world_categories: bool,
    ) -> Result<Rendered> {
        front.require_capture_create_slide_end()?;
        let mut draw = UiDrawList::default();
        let mut clear = Color::BLACK;
        front.controls.record_text(true);
        if front.screen() == Screen::Loading {
            self.finish_textures()?;
        }
        let ready = |id: &str| {
            self.textures
                .get(id)
                .is_some_and(|asset| asset.state() != LoadState::Loading)
        };
        match state {
            Some(State::Intro { .. }) => return Err("state not supported".into()),
            Some(State::Splash { .. }) if front.screen() != Screen::Splash => {
                return Err("splash state needs the splash screen".into());
            }
            _ if front.screen() == Screen::Splash => clear = splash(front, &mut draw, state, splash_time)?,
            Some(State::CreateSlide { lead_x, counter }) => {
                front.draw_held_create_slide(lead_x, counter, &mut draw)?;
            }
            Some(State::Loading(state)) => {
                if front.screen() != Screen::Loading {
                    return Err("loading state needs the loading screen".into());
                }
                let state = match (state.percent, state.page, state.count) {
                    (Some(percent), None, None) => LoadingOverride::Progress {
                        phase: state.phase,
                        percent,
                    },
                    (None, Some(page), Some(count)) => LoadingOverride::WorldData { page, count },
                    _ => return Err("invalid loading state".into()),
                };
                front.draw_held_loading(state, &mut draw, ready);
            }
            None => front.draw_ui_with_loading_textures(&mut draw, ready),
            Some(State::Splash { .. }) => return Err("invalid splash state".into()),
        }
        self.scene.prepare_dynamic_ui(front, &mut draw)?;
        let character_ranges = if front.screen() == Screen::World {
            self.scene.draw_world_text(front, &mut draw)
        } else {
            BTreeMap::new()
        };
        for id in draw.quads.iter().filter_map(|quad| quad.texture.asset_id()) {
            if id == crate::items::preview::TEXTURE || Scene::is_dynamic_ui_texture(id) {
                continue;
            }
            if !self.textures.contains_key(id)
                && let Ok(asset) = id.parse()
            {
                self.textures.insert(id.into(), self.cache.load_asset(asset));
            }
        }
        self.finish_textures()?;
        let preview = self.scene.inventory_preview(front)?;
        let mut ui = self.ui.prepare_with_textures(self.size, &draw, |id| {
            if id == crate::items::preview::TEXTURE {
                return preview.clone().into();
            }
            self.scene.dynamic_ui_view(id).map_or_else(
                || {
                    self.textures.get(id).map_or(UiTextureView::Pending, |asset| {
                        UiTextureView::from_asset(asset, animation_time + texture_phase(asset, loop_phase))
                    })
                },
                UiTextureView::View,
            )
        })?;
        ui.set_character_ranges(character_ranges);
        let scene = self.scene.prepare_with_categories(front, world_categories, &ui)?;
        let categories = scene.as_ref().and_then(|scene| scene.category_output());
        self.output.render_with_ui(
            self.output.options().color_pipeline.decode_clear(clear),
            |pass| {
                if let Some(scene) = scene {
                    scene.present(pass);
                }
            },
            &ui,
        )?;
        let text = front
            .controls
            .drawn_text()
            .iter()
            .filter_map(|line| text_rect(*line, self.size))
            .collect();
        let image = self.output.read_back()?;
        let categories = categories.map(|output| output.read_back()).transpose()?;
        let ui_only = if world_bounds {
            self.output.render_with_ui(Color::BLACK, |_| {}, &ui)?;
            let black = self.output.read_back()?;
            self.output.render_with_ui(Color::WHITE, |_| {}, &ui)?;
            let white = self.output.read_back()?;
            Some(UiOnly { black, white })
        } else {
            None
        };
        Ok(Rendered {
            image,
            categories,
            text,
            ui_only,
        })
    }
}

fn texture_phase(asset: &TextureAsset, loop_phase: f64) -> f64 {
    use cs_formats::texture::sequence::LoopMode;
    if loop_phase == 0.0 {
        return 0.0;
    }
    let TextureAsset::Sequence(sequence) = asset else {
        return 0.0;
    };
    let (Some(mode), Some(fps), Some(frames)) =
        (sequence.loop_mode(), sequence.frame_rate(), sequence.frames())
    else {
        return 0.0;
    };
    let cycle = match mode {
        LoopMode::Once => return 0.0,
        LoopMode::Loop => frames.len(),
        LoopMode::PingPong => 2 * frames.len().saturating_sub(1),
    };
    loop_phase * cycle as f64 / fps
}

fn text_rect(line: DrawnTextLine, size: PixelSize) -> Option<Rect> {
    let [left, top, right, bottom] = line.bounds;
    let [cl, ct, cr, cb] = line.control;
    let extra = ((right - left) / 25.0).ceil().max(0.0);
    let x = (left - 2.0 - extra)
        .max(cl - 2.0)
        .floor()
        .clamp(0.0, size.width as f32) as u32;
    let y = (top - 2.0).max(ct - 2.0).floor().clamp(0.0, size.height as f32) as u32;
    let r = (right + 2.0 + extra)
        .min(cr + 2.0)
        .ceil()
        .clamp(0.0, size.width as f32) as u32;
    let b = (bottom + 2.0).min(cb + 2.0).ceil().clamp(0.0, size.height as f32) as u32;
    (x < r && y < b).then(|| Rect([x, y, r - x, b - y]))
}

fn splash(
    front: &mut FrontRuntime,
    draw: &mut UiDrawList,
    state: Option<State>,
    elapsed: f64,
) -> Result<Color> {
    let document = front
        .content
        .profile
        .structured_file(SPLASH_FILE)
        .ok_or_else(|| PrerequisiteMissing(SPLASH_FILE.into()))?;
    let groups = document
        .get("groups")
        .and_then(Value::as_array)
        .ok_or("missing splash groups")?;
    let selected = match state {
        Some(State::Splash { group, opacity }) => {
            let row = groups
                .get(group.saturating_sub(1))
                .ok_or("unknown splash group")?;
            Some((row, opacity))
        }
        None => {
            let mut elapsed = elapsed.max(0.0);
            groups.iter().find_map(|row| {
                let seconds = |key| row.get(key).and_then(number).unwrap_or_default();
                let fade_in = seconds("fade_in");
                let hold = seconds("hold");
                let fade_out = seconds("fade_out");
                if elapsed < fade_in {
                    Some((row, elapsed / fade_in))
                } else if elapsed < fade_in + hold {
                    Some((row, 1.0))
                } else if elapsed < fade_in + hold + fade_out {
                    Some((row, 1.0 - (elapsed - fade_in - hold) / fade_out))
                } else {
                    elapsed -= fade_in + hold + fade_out;
                    None
                }
            })
        }
        _ => return Err("frame state does not apply to the splash screen".into()),
    };
    let backdrop = document
        .get("backdrop")
        .and_then(Value::as_integer)
        .unwrap_or(0xff00_0000) as u32;
    let [a, r, g, b] = backdrop.to_be_bytes().map(|n| f64::from(n) / 255.0);
    let clear = Color { r, g, b, a };
    let Some((row, opacity)) = selected else {
        return Ok(clear);
    };
    let name = document.get("window").and_then(Value::as_str).unwrap_or("splash");
    let group = row
        .get("id")
        .and_then(Value::as_str)
        .ok_or("missing splash group path")?;
    let (window_id, _) = front
        .ui
        .windows
        .visible()
        .find(|(_, window)| window.name() == name)
        .ok_or_else(|| PrerequisiteMissing(format!("splash window {name}")))?;
    let window = front
        .ui
        .windows
        .window_mut(window_id)
        .ok_or("missing splash window")?;
    let tree = &mut window.tree;
    let group = tree
        .find(group.split('/'))
        .ok_or("splash group path did not resolve")?;
    let mut visibility = Vec::new();
    let mut branch = group;
    while let Some(parent) = tree.node(branch).and_then(|node| node.parent()) {
        let siblings = tree
            .node(parent)
            .map(|node| node.children().to_vec())
            .unwrap_or_default();
        for id in siblings {
            if let Some(node) = tree.node(id) {
                visibility.push((id, node.hidden));
                tree.set_hidden(id, id != branch);
            }
        }
        branch = parent;
    }
    let result = front.controls.draw_layout(tree, draw);
    for (id, hidden) in visibility {
        tree.set_hidden(id, hidden);
    }
    result?;
    for quad in &mut draw.quads {
        let [alpha, r, g, b] = quad.colour.to_be_bytes();
        quad.colour = u32::from_be_bytes([(f64::from(alpha) * opacity).round() as u8, r, g, b]);
    }
    Ok(clear)
}
