//! Draw the live client UI into an off-screen REN-061 target.

use std::{collections::BTreeMap, sync::Arc};

use cs_engine::{
    assets::{LOAD_TIMEOUT, PrerequisiteMissing, Result},
    capture::{
        front::{Loading, State},
        images::WorldBounds,
        model::Rect,
    },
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
use cs_ui::{
    controls::DrawnTextLine,
    draw::{UiDrawList, UiQuad, UiTexture},
};

use toml::Value;

use crate::{
    front::{FrontRuntime, LoadingOverride, Screen},
    settings::window::number,
};

use super::{content::Content, scene::Scene};

/// REF-014 (GST-153): the loading window state a capture's `loading` state holds.
pub(super) fn loading_override(state: Loading) -> Result<LoadingOverride> {
    match (state.percent, state.page, state.count) {
        (Some(percent), None, None) => Ok(LoadingOverride::Progress {
            phase: state.phase,
            percent,
        }),
        (None, Some(page), Some(count)) => Ok(LoadingOverride::WorldData { page, count }),
        _ => Err("invalid loading state".into()),
    }
}

pub(super) struct Rendered {
    pub image: RgbaImage,
    pub categories: Option<CategoryImage>,
    pub text: Vec<Rect>,
    pub ui_only: Option<UiOnly>,
    /// Q-2044: the pixels each window of the stack drew, when [`ReportPasses::window_masks`] asks for them.
    pub windows: Option<DrawnWindows>,
}

/// The extra outputs a session report asks for beside the frame (REF-034).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ReportPasses {
    /// Each world pixel's category.
    pub world_categories: bool,
    /// Q-2044: the pixels each window of the stack drew ([`DrawnWindows`]).
    pub window_masks: bool,
}

/// Q-2044 (specs/61 `tolerance`): the pixels each window of the stack drew, for a session report's window regions,
/// back to front. A window absent here (one a screen paints outside the stack, or a frame drawn without the pass)
/// has no mask.
#[derive(Clone, Debug, Default)]
pub(super) struct DrawnWindows {
    pub windows: Vec<DrawnWindow>,
}

/// One window's own pixels: inside its rectangle, the pixels where its own draw-list quads, drawn alone over black
/// and over white, are at least half opaque (Q-2046). A pixel's opacity is `1 - (over white - over black) / 255`
/// in its least opaque channel; below 0.5 the world shows through more than the window, so the pixel stays the
/// world's (a fully transparent texel, a quad colour with zero alpha, or a light tint).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DrawnWindow {
    pub name: String,
    /// The window's rectangle: left, top, right, bottom.
    pub rect: [i32; 4],
    /// The rectangle clipped to the frame: left, top, right, bottom.
    clip: [usize; 4],
    /// Row-major over `clip`: whether the window drew the pixel.
    drawn: Vec<bool>,
    /// The frame pixels each text glyph quad among the window's own quads covers: left, top, right, bottom, the
    /// quad's rectangle rounded out to whole pixels ([`glyph_rects`]). A session report tells letter edges by them.
    pub glyphs: Vec<[i32; 4]>,
}

impl DrawnWindow {
    /// The window `name` at `rect` in a `width` by `height` frame, from its quads drawn alone over black and white;
    /// with no renders it drew nothing.
    pub fn from_renders(
        name: String,
        rect: [i32; 4],
        (width, height): (u32, u32),
        renders: Option<(&RgbaImage, &RgbaImage)>,
    ) -> Self {
        let clip_x = |x: i32| usize::try_from(x.max(0)).unwrap_or_default().min(width as usize);
        let clip_y = |y: i32| usize::try_from(y.max(0)).unwrap_or_default().min(height as usize);
        let [left, top, right, bottom] = rect;
        let clip = [clip_x(left), clip_y(top), clip_x(right), clip_y(bottom)];
        let [cl, ct, cr, cb] = clip;
        let mut drawn = Vec::with_capacity(cr.saturating_sub(cl) * cb.saturating_sub(ct));
        for y in ct..cb {
            for x in cl..cr {
                let at = (y * width as usize + x) * 4;
                drawn.push(renders.is_some_and(|(black, white)| {
                    rgb(black, at)
                        .zip(rgb(white, at))
                        .is_some_and(|(black, white)| half_opaque(black, white))
                }));
            }
        }
        Self {
            name,
            rect,
            clip,
            drawn,
            glyphs: Vec::new(),
        }
    }

    /// The window with the text glyphs it drew, as [`glyph_rects`] gives them.
    #[must_use]
    pub fn with_glyphs(mut self, glyphs: Vec<[i32; 4]>) -> Self {
        self.glyphs = glyphs;
        self
    }

    /// Q-2044: a window drawn from a mask over its rectangle (for synthetic frames).
    #[cfg(test)]
    pub fn from_mask(
        name: &str,
        rect: [i32; 4],
        (width, height): (u32, u32),
        drew: impl Fn(usize, usize) -> bool,
    ) -> Self {
        let mut black = RgbaImage {
            width,
            height,
            rgba: vec![0; width as usize * height as usize * 4],
        };
        for (index, pixel) in black.rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            if drew(index % width as usize, index / width as usize) {
                pixel.fill(255);
            }
        }
        let white = RgbaImage {
            rgba: vec![255; black.rgba.len()],
            ..black.clone()
        };
        Self::from_renders(name.into(), rect, (width, height), Some((&black, &white)))
    }

    /// Whether the window drew the frame pixel `(x, y)`; `false` outside its rectangle.
    pub fn drew(&self, x: usize, y: usize) -> bool {
        let [left, top, right, bottom] = self.clip;
        (left..right).contains(&x)
            && (top..bottom).contains(&y)
            && self
                .drawn
                .get((y - top) * (right - left) + (x - left))
                .copied()
                .unwrap_or(false)
    }
}

/// Q-2046 (specs/61 `tolerance`): whether a pixel drawn alone over black and over white is at least 0.5 opaque in
/// its least opaque channel, where a channel's opacity is `1 - (over white - over black) / 255`.
fn half_opaque(black: &[u8], white: &[u8]) -> bool {
    black
        .iter()
        .zip(white)
        .all(|(&black, &white)| 2 * (255 - i32::from(white) + i32::from(black)) >= 255)
}

/// The colour channels of the pixel at byte `at` of `image`.
fn rgb(image: &RgbaImage, at: usize) -> Option<&[u8]> {
    image.rgba.get(at..at + 3)
}

impl DrawnWindows {
    /// The mask of the window `name` at `rect`, where the frame has one.
    pub fn window(&self, name: &str, rect: [i32; 4]) -> Option<&DrawnWindow> {
        self.windows
            .iter()
            .find(|window| window.name == name && window.rect == rect)
    }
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
    /// The UI textures, which the session's frame host also loads a story scene's backdrop into (BLC-042).
    pub textures: UiTextures,
}

/// The capture's UI textures: its cache, and each texture asked for, by asset ID.
pub(super) struct UiTextures {
    cache: TextureCache,
    loaded: BTreeMap<String, TextureAsset>,
}

impl UiTextures {
    fn get(&self, id: &str) -> Option<&TextureAsset> {
        self.loaded.get(id)
    }

    /// The texture `id`, asked for from the cache when it has not been yet; none for an ID that does not parse.
    fn request(&mut self, id: &str) -> Option<&TextureAsset> {
        if !self.loaded.contains_key(id) {
            let asset = id.parse().ok()?;
            self.loaded.insert(id.into(), self.cache.load_asset(asset));
        }
        self.loaded.get(id)
    }

    /// Waits for the textures asked for, up to the load timeout; those still loading then stay so.
    fn finish(&mut self) -> Result<()> {
        match self.cache.finish_pending(LOAD_TIMEOUT) {
            Ok(_) | Err(cs_render::texture::TextureError::Timeout { .. }) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    /// BLC-042 (ENG-067): the F5 answer the window host gives a story scene that has not opened: its backdrop is
    /// loaded and its state and size go to the front before the front's UI step, which opens the scene. On the
    /// capture's clock the load finishes within the step it is asked at, so a backdrop in the package shows from the
    /// scene's opening; one that fails or does not parse is `Failed`, and the scene keeps the layout's image.
    pub fn answer_story_backdrop(&mut self, front: &mut FrontRuntime, now: f64) {
        let Some(asset) = front.pending_story_backdrop().map(str::to_owned) else {
            return;
        };
        if self.request(&asset).is_some()
            && let Err(error) = self.finish()
        {
            tracing::warn!(%asset, %error, "story backdrop did not load");
        }
        let texture = self.get(&asset);
        let status = texture.map_or(LoadState::Failed, TextureAsset::state);
        let size = texture
            .filter(|_| status == LoadState::Ready)
            .map_or([1; 2], |texture| {
                let extent = texture.view_at(now).texture().size();
                [extent.width, extent.height]
            });
        front.story_backdrop_state(status, size);
    }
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
        let loaded = front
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
            textures: UiTextures { cache, loaded },
        })
    }

    pub fn frame(
        &mut self,
        front: &mut FrontRuntime,
        state: Option<State>,
        splash_time: f64,
        animation_time: f64,
        world_bounds: bool,
    ) -> Result<Rendered> {
        self.frame_with_categories(
            front,
            state,
            splash_time,
            animation_time,
            world_bounds,
            ReportPasses::default(),
        )
    }

    pub fn frame_with_categories(
        &mut self,
        front: &mut FrontRuntime,
        state: Option<State>,
        splash_time: f64,
        animation_time: f64,
        world_bounds: bool,
        passes: ReportPasses,
    ) -> Result<Rendered> {
        front.require_capture_create_slide_end()?;
        let mut draw = UiDrawList::default();
        let mut clear = Color::BLACK;
        front.controls.record_text(true);
        front.controls.record_windows(passes.window_masks);
        if front.screen() == Screen::Loading {
            self.textures.finish()?;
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
                front.draw_held_loading(loading_override(state)?, &mut draw, ready);
            }
            None => front.draw_ui_with_loading_textures(&mut draw, ready),
            Some(State::Splash { .. }) => return Err("invalid splash state".into()),
        }
        // Q-2044: each window's own quads, taken before the dynamic textures that have nothing to show drop theirs.
        let mut window_quads: Vec<_> = front
            .controls
            .drawn_windows()
            .iter()
            .filter_map(|(id, quads)| {
                let window = front.ui.windows.window(*id)?;
                Some((
                    window.name().to_owned(),
                    window.rect(),
                    draw.quads.get(quads.clone())?.to_vec(),
                ))
            })
            .collect();
        self.scene.prepare_dynamic_ui(front, &mut draw)?;
        for (_, _, quads) in &mut window_quads {
            quads.retain(|quad| self.scene.keeps_ui_quad(quad));
        }
        let character_ranges = if front.screen() == Screen::World {
            self.scene.draw_world_text(front, &mut draw)
        } else {
            BTreeMap::new()
        };
        for id in draw.quads.iter().filter_map(|quad| quad.texture.asset_id()) {
            if id == crate::items::preview::TEXTURE || Scene::is_dynamic_ui_texture(id) {
                continue;
            }
            self.textures.request(id);
        }
        self.textures.finish()?;
        let preview = self.scene.inventory_preview(front)?;
        let mut ui = self.ui.prepare_with_textures(self.size, &draw, |id| {
            ui_texture(&self.scene, &self.textures, preview.as_ref(), animation_time, id)
        })?;
        ui.set_character_ranges(character_ranges);
        let scene = self
            .scene
            .prepare_with_categories(front, passes.world_categories, &ui)?;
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
        let windows = if passes.window_masks {
            Some(self.draw_windows(window_quads, preview.as_ref(), animation_time)?)
        } else {
            None
        };
        Ok(Rendered {
            image,
            categories,
            text,
            ui_only,
            windows,
        })
    }

    /// Q-2044: each window's own quads drawn alone, over black and over white, and the pixels of its rectangle they
    /// change: two UI-only renders and read-backs per window that drew anything.
    fn draw_windows(
        &mut self,
        windows: Vec<(String, [i32; 4], Vec<UiQuad>)>,
        preview: Option<&cs_render::wgpu::TextureView>,
        animation_time: f64,
    ) -> Result<DrawnWindows> {
        let size = (self.size.width, self.size.height);
        let mut drawn = Vec::with_capacity(windows.len());
        for (name, rect, quads) in windows {
            if quads.is_empty() {
                drawn.push(DrawnWindow::from_renders(name, rect, size, None));
                continue;
            }
            let glyphs = glyph_rects(&quads);
            let (black, white) = draw_alone(&mut self.ui, &mut self.output, self.size, quads, |id| {
                ui_texture(&self.scene, &self.textures, preview, animation_time, id)
            })?;
            drawn.push(
                DrawnWindow::from_renders(name, rect, size, Some((&black, &white))).with_glyphs(glyphs),
            );
        }
        Ok(DrawnWindows { windows: drawn })
    }
}

/// The frame pixels each glyph-atlas quad of `quads` covers (the text a window drew): its rectangle rounded out to
/// whole pixels, left, top, right, bottom. Quads of any other texture, and empty ones, give none.
fn glyph_rects(quads: &[UiQuad]) -> Vec<[i32; 4]> {
    quads
        .iter()
        .filter(|quad| matches!(quad.texture, UiTexture::GlyphAtlas(_)))
        .filter_map(|quad| {
            let [left, top, right, bottom] = quad.rect;
            let [left, top] = [left.floor() as i32, top.floor() as i32];
            let [right, bottom] = [right.ceil() as i32, bottom.ceil() as i32];
            (left < right && top < bottom).then_some([left, top, right, bottom])
        })
        .collect()
}

/// Q-2044: `quads` drawn alone, over black and then over white, read back.
fn draw_alone(
    ui: &mut UiRenderer,
    output: &mut OffscreenTarget,
    size: PixelSize,
    quads: Vec<UiQuad>,
    resolve: impl FnMut(&str) -> UiTextureView,
) -> Result<(RgbaImage, RgbaImage)> {
    // The glyph pages are already current from the frame's own list: this one carries no updates.
    let list = UiDrawList {
        quads,
        ..UiDrawList::default()
    };
    let prepared = ui.prepare_with_textures(size, &list, resolve)?;
    output.render_with_ui(Color::BLACK, |_| {}, &prepared)?;
    let black = output.read_back()?;
    output.render_with_ui(Color::WHITE, |_| {}, &prepared)?;
    let white = output.read_back()?;
    Ok((black, white))
}

/// The view a UI quad's texture `id` draws with: the inventory preview's model, a dynamic UI texture, or a loaded
/// asset at `animation_time`.
fn ui_texture(
    scene: &Scene,
    textures: &UiTextures,
    preview: Option<&cs_render::wgpu::TextureView>,
    animation_time: f64,
    id: &str,
) -> UiTextureView {
    if id == crate::items::preview::TEXTURE {
        return crate::items::preview::area_model_ui_view(preview.cloned()).unwrap_or(UiTextureView::Pending);
    }
    scene.dynamic_ui_view(id).unwrap_or_else(|| {
        textures.get(id).map_or(UiTextureView::Pending, |asset| {
            UiTextureView::from_asset(asset, animation_time)
        })
    })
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

#[cfg(test)]
mod tests {
    use cs_ui::draw::UiFilter;

    use super::*;

    fn solid(rect: [f32; 4], colour: u32) -> UiQuad {
        UiQuad {
            texture: UiTexture::Solid,
            rect,
            uv: [0.0; 4],
            colour,
            filter: UiFilter::Point,
        }
    }

    /// Q-2044 (specs/61 `tolerance`): a window's own quads, drawn alone over black and over white, mark the pixels of
    /// its rectangle they cover at least half opaque (opaque, dark and light at alpha 0x80) and leave the pixels
    /// they draw with zero alpha, and those outside the rectangle, to the world.
    #[test]
    fn q2044_a_windows_own_quads_mark_only_the_pixels_they_draw() {
        let gpu = GpuDevice::headless().unwrap();
        let size = PixelSize::new(10, 2);
        let options = RenderOptions::default();
        let mut ui = UiRenderer::new(&gpu, options).unwrap();
        let mut output = OffscreenTarget::with_device(&gpu, size, options).unwrap();
        let quads = vec![
            solid([0.0, 0.0, 2.0, 2.0], 0xff_c0_20_20),
            // Drawn, but with zero alpha: a transparent part of the window.
            solid([2.0, 0.0, 4.0, 2.0], 0x00_ff_ff_ff),
            solid([4.0, 0.0, 6.0, 2.0], 0x80_00_00_00),
            solid([6.0, 0.0, 8.0, 2.0], 0x80_ff_ff_ff),
            // Past the window's rectangle.
            solid([8.0, 0.0, 10.0, 2.0], 0xff_ff_ff_ff),
        ];
        let (black, white) =
            draw_alone(&mut ui, &mut output, size, quads, |_| UiTextureView::Pending).unwrap();
        let window = DrawnWindow::from_renders("bag".into(), [0, 0, 8, 2], (10, 2), Some((&black, &white)));
        let row: Vec<_> = (0..10).map(|x| window.drew(x, 1)).collect();
        assert_eq!(
            row,
            [true, true, false, false, true, true, true, true, false, false]
        );
        let none = DrawnWindow::from_renders("bag".into(), [0, 0, 8, 2], (10, 2), None);
        assert!((0..10).all(|x| !none.drew(x, 0)));
    }

    /// Q-2046 (specs/61 `tolerance`): a window owns a pixel only where it is at least 0.5 opaque; a light or dark
    /// tint below that leaves the pixel to the world.
    #[test]
    fn q2046_a_window_owns_only_its_pixels_at_least_half_opaque() {
        let gpu = GpuDevice::headless().unwrap();
        let size = PixelSize::new(8, 2);
        let options = RenderOptions::default();
        let mut ui = UiRenderer::new(&gpu, options).unwrap();
        let mut output = OffscreenTarget::with_device(&gpu, size, options).unwrap();
        let quads = vec![
            solid([0.0, 0.0, 2.0, 2.0], 0x40_ff_ff_ff),
            solid([2.0, 0.0, 4.0, 2.0], 0x40_00_00_00),
            solid([4.0, 0.0, 6.0, 2.0], 0xc0_ff_ff_ff),
            solid([6.0, 0.0, 8.0, 2.0], 0xc0_20_40_60),
        ];
        let (black, white) =
            draw_alone(&mut ui, &mut output, size, quads, |_| UiTextureView::Pending).unwrap();
        let window = DrawnWindow::from_renders("bag".into(), [0, 0, 8, 2], (8, 2), Some((&black, &white)));
        let row: Vec<_> = (0..8).map(|x| window.drew(x, 1)).collect();
        assert_eq!(row, [false, false, false, false, true, true, true, true]);
    }

    /// REF-034 (#67 19825): a window's text glyphs are its glyph-atlas quads, each rounded out to the whole pixels it
    /// touches; images, solid quads and empty glyphs are not text.
    #[test]
    fn ref_034_a_windows_glyphs_are_its_glyph_atlas_quads_in_whole_pixels() {
        let glyph = |rect| UiQuad {
            texture: UiTexture::GlyphAtlas(cs_ui::draw::GlyphAtlasId(1)),
            ..solid(rect, 0xff_ff_ff_ff)
        };
        let image = UiQuad {
            texture: UiTexture::Asset("ui/panel.dxt".into()),
            ..solid([0.0, 0.0, 20.0, 20.0], 0xff_ff_ff_ff)
        };
        let quads = [
            solid([0.0, 0.0, 40.0, 20.0], 0xff_20_20_20),
            image,
            glyph([10.25, 2.0, 15.5, 8.75]),
            glyph([16.0, 2.0, 16.0, 8.0]),
            glyph([-1.5, 3.0, 2.0, 4.0]),
        ];
        assert_eq!(glyph_rects(&quads), [[10, 2, 16, 9], [-2, 3, 2, 4]]);
    }

    /// Q-2046: the opacity is taken in the least opaque channel, and exactly 0.5 counts as the window's.
    #[test]
    fn q2046_opacity_is_the_least_opaque_channel_and_half_counts() {
        // Opacity 1 - (white - black) / 255: 0.5 needs white - black <= 127.5.
        assert!(half_opaque(&[0, 0, 0], &[127, 127, 127]));
        assert!(!half_opaque(&[0, 0, 0], &[128, 128, 128]));
        assert!(half_opaque(&[10, 10, 10], &[137, 137, 137]));
        // One channel below half decides.
        assert!(!half_opaque(&[0, 0, 0], &[0, 0, 200]));
        assert!(half_opaque(&[255, 255, 255], &[255, 255, 255]));
        assert!(!half_opaque(&[0, 0, 0], &[255, 255, 255]));
    }
}
