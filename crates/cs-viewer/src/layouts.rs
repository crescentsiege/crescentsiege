//! Off-screen previews and authoring diagnostics for the window registry (LAY-060).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::Path;
use std::sync::Arc;

use cs_engine::assets::{LOAD_TIMEOUT, ReleaseProfile, Result, RuntimeProfile, read_kind};
use cs_formats::{
    layout::{
        self, Layout, Rect,
        registry::{self, Placement, Window, WindowLayout},
    },
    strings::{Catalog, language_key},
    table::Value as TableValue,
};
use cs_pack_core::{AssetKind, Resolver, Role};
use cs_platform::window::PixelSize;
use cs_profile::{
    Profile,
    engine::{fonts, front, items_ui, skills_ui},
};
use cs_render::ui::UiRenderer;
use cs_render::wgpu::{TextureView, TextureViewDimension};
use cs_render::{
    Color, GpuDevice, OffscreenTarget, RenderOptions, RenderSettings, RgbaImage, TextureCache,
    TextureCacheConfig,
};
use cs_ui::{
    controls::{ControlSettings, Controls},
    cursor::CursorState,
    draw::{UiDrawList, UiTexture},
    message_box::BoxControls,
    placement::UiScale,
    text::{AtlasConfig, TextEngine, WrapMode},
    tree::UiTree,
    windows::WindowManager,
};
use toml::Value;

use crate::args::{LayoutPreview, LayoutScale};

pub(crate) fn render(
    preview: LayoutPreview,
    resolver: Arc<Resolver>,
    profile: RuntimeProfile,
    settings: RenderSettings,
) -> Result<()> {
    let registry_bytes = read_kind(&resolver, &registry::ASSET_ID.parse()?, AssetKind::Profile)?;
    let registry = registry::read(&registry_bytes)?;
    let viewport = [preview.viewport.width, preview.viewport.height];
    let scale = preview_scale(&profile.profile, preview.scale);
    let mut windows = WindowManager::new(registry.clone(), viewport, scale)?;
    fs::create_dir_all(&preview.out_dir)?;

    let mut failed = 0;
    let assets: BTreeSet<_> = registry.values().flat_map(layout_ids).collect();
    for id in assets {
        match load_layout(&resolver, id) {
            Ok(layout) => windows.insert_layout(id.to_owned(), layout),
            Err(error) => {
                failed += 1;
                eprintln!("failed {id}: {error}");
            }
        }
    }
    let source = ReleaseProfile(&resolver);
    let item_tables: BTreeMap<_, _> = ["item_services", "npc_menus", "inventory_areas", "currencies"]
        .into_iter()
        .filter_map(|name| Some((name, profile.profile.tables().open_from(&source, name).ok()?)))
        .collect();
    let item_layouts = items_ui::layouts::Layouts::new(&profile.profile, |name| item_tables.get(name));
    let item_windows = item_layouts.windows();
    if profile.profile.structured_file(items_ui::FILE).is_some() {
        for name in item_windows.iter().filter(|name| !registry.contains_key(**name)) {
            println!("missing item window: {name}");
        }
    }
    for skill_window in skills_ui::Window::SKILL_WINDOWS {
        if profile.profile.structured_file(skills_ui::FILE).is_some()
            && !registry.contains_key(skill_window.name())
        {
            println!("missing skill window: {}", skill_window.name());
        }
    }
    for (name, window) in &registry {
        let skill_window = skills_ui::Window::SKILL_WINDOWS
            .iter()
            .copied()
            .find(|role| role.name() == name);
        let expected = expected_paths(&profile.profile, name);
        let assets: BTreeSet<_> = layout_ids(window).collect();
        if assets.is_empty() {
            report_missing(name, "(no layout)", None, &expected);
            if skill_window.is_some() {
                println!("missing skill window: {name} / (no layout)");
            }
            if item_windows.contains(name.as_str()) {
                println!("missing item window: {name} / (no layout)");
            }
        }
        for id in assets {
            if let Some(layout) = windows.layout(id) {
                report_missing(name, id, Some(layout), &expected);
                if let Some(role) = skill_window {
                    for control in skills_ui::layouts::resolve(role, &profile.profile, &layout.root).missing {
                        println!("missing control ID: {name} / {id} / {control}");
                    }
                }
                if item_windows.contains(name.as_str()) {
                    for control in item_layouts.resolve(name, &layout.root).missing {
                        println!("missing control ID: {name} / {id} / {control}");
                    }
                }
            }
        }
    }

    let default_nation = profile
        .profile
        .front_data()
        .creation
        .default_nation(&profile.profile)
        .unwrap_or(front::DEFAULT_NATION);
    let mut renderer = Renderer::new(
        resolver,
        settings.render_options(profile.render),
        &settings,
        &profile.profile,
        preview.viewport,
    )?;
    let mut passed = 0;
    let mut placed = BTreeSet::new();
    let mut output_ids = BTreeMap::new();
    for (name, window) in &registry {
        let nations = match &window.layout {
            Some(WindowLayout::ByNation(nations)) if !nations.is_empty() => {
                nations.keys().filter_map(|id| id.parse().ok()).collect()
            }
            _ => vec![default_nation],
        };
        for nation in nations {
            let Some((id, tree)) = windows.preview_tree(name, nation) else {
                continue;
            };
            let rect = tree.root().and_then(|root| tree.node(root)).map(|root| root.rect);
            if !placed.insert((id, rect)) {
                continue;
            }
            let placement = output_ids.entry(id).or_insert(0);
            *placement += 1;
            let filename = if *placement == 1 {
                format!("{id}.png")
            } else {
                format!("{id}@{placement}.png")
            };
            match renderer.render(
                &tree,
                preview.highlight_ids.as_deref(),
                &preview.out_dir.join(&filename),
            ) {
                Ok(()) => {
                    passed += 1;
                    println!("ok layout {id} ({name}, nation {nation}) -> {filename}");
                }
                Err(error) => {
                    failed += 1;
                    eprintln!("failed {id} ({name}, nation {nation}): {error}");
                    renderer.controls.text.clear_glyphs();
                }
            }
            renderer.textures.prune();
        }
    }
    println!("render-layouts: {passed} layouts rendered, {failed} failed, {passed} PNGs");
    if failed > 0 {
        return Err(format!("{failed} layout(s) failed to load or render").into());
    }
    Ok(())
}

fn layout_ids(window: &Window) -> impl Iterator<Item = &str> {
    let base = match &window.layout {
        Some(WindowLayout::Shared(id)) => vec![id.as_str()],
        Some(WindowLayout::ByNation(nations)) => nations.values().map(String::as_str).collect(),
        None => Vec::new(),
    };
    let variants = match &window.place {
        Placement::ByWidth(variants) => variants.as_slice(),
        _ => &[],
    };
    base.into_iter()
        .chain(variants.iter().map(|variant| variant.layout.as_str()))
}

fn load_layout(resolver: &Resolver, id: &str) -> Result<Layout> {
    Ok(layout::read(&read_kind(
        resolver,
        &id.parse()?,
        AssetKind::Layout,
    )?)?)
}

fn preview_scale(profile: &Profile, scale: Option<LayoutScale>) -> UiScale {
    let explicit = match scale {
        Some(LayoutScale::Auto) => None,
        Some(LayoutScale::QuarterSteps(steps)) => Some(f64::from(steps) / 4.0),
        None => profile.settings().and_then(|settings| {
            let key = "ui.scale";
            settings
                .locked
                .get(key)
                .or_else(|| settings.schema.get(key)?.default.as_ref())
                .and_then(|value| value.as_float().or_else(|| value.as_integer().map(|n| n as f64)))
        }),
    };
    UiScale::resolve(explicit, 1.0)
}

fn report_missing(name: &str, id: &str, layout: Option<&Layout>, paths: &BTreeSet<Vec<String>>) {
    for path in missing_paths(layout, paths) {
        println!("missing control ID: {name} / {id} / {}", path.join("/"));
    }
}

/// The expected control paths that `layout` lacks; all of them when there is no layout.
fn missing_paths<'a>(
    layout: Option<&'a Layout>,
    paths: &'a BTreeSet<Vec<String>>,
) -> impl Iterator<Item = &'a Vec<String>> {
    paths.iter().filter(move |path| {
        layout.is_none_or(|layout| layout.root.find_path(path.iter().map(String::as_str)).is_none())
    })
}

fn expected_paths(profile: &Profile, window: &str) -> BTreeSet<Vec<String>> {
    let mut roles = BTreeSet::new();
    for pattern in front::screen_role_patterns(profile, window) {
        roles.extend(expand_role(profile, window, pattern));
    }
    if let Some(overrides) = profile
        .structured_file(front::SCREENS_FILE)
        .and_then(|doc| doc.get(window))
        .and_then(Value::as_table)
    {
        explicit_roles(overrides, "", &mut roles);
    }
    let mut paths: BTreeSet<_> = roles
        .into_iter()
        .filter_map(|role| front::screen_path(profile, window, &role))
        .collect();

    if let Some(splash) = profile.structured_file(front::SPLASH_FILE)
        && splash.get("window").and_then(Value::as_str).unwrap_or("splash") == window
    {
        paths.extend(rows(splash, "groups").filter_map(|row| row.get("id")?.as_str().map(str::to_owned)));
    }
    if let Some(loading) = profile.structured_file(front::LOADING_FILE) {
        for row in
            rows(loading, "variants").filter(|row| row.get("window").and_then(Value::as_str) == Some(window))
        {
            if let Some(pictures) = row.get("pictures").and_then(Value::as_table) {
                paths.extend(pictures.keys().cloned());
            }
        }
    }
    let mut direct_ids = Vec::new();
    match window {
        "message_box" => {
            let BoxControls {
                message,
                title,
                entry,
                ok,
                yes,
                no,
                cancel,
            } = BoxControls::default();
            paths.extend([message, title, entry, ok, yes, no, cancel].map(str::to_owned));
        }
        "exit_menu" => {
            let [character, logout, cancel, options] = cs_profile::engine::ui::exit_menu_paths(profile);
            direct_ids.extend([character, logout, cancel]);
            paths.insert(options.to_owned());
        }
        "cursor" => paths.extend(CursorState::FRONT_LAYOUT_IDS.map(|(id, _)| id.to_owned())),
        _ => {}
    }
    paths
        .into_iter()
        .filter(|path| !path.is_empty())
        .map(|path| path.split('/').map(str::to_owned).collect())
        .chain(
            direct_ids
                .into_iter()
                .filter(|id| !id.is_empty())
                .map(|id| vec![id.to_owned()]),
        )
        .collect()
}

fn rows<'a>(table: &'a toml::Table, key: &str) -> impl Iterator<Item = &'a Value> + use<'a> {
    table.get(key).and_then(Value::as_array).into_iter().flatten()
}

fn explicit_roles(overrides: &toml::Table, prefix: &str, roles: &mut BTreeSet<String>) {
    for (key, value) in overrides {
        let role = format!("{prefix}{key}");
        if let Some(table) = value.as_table() {
            explicit_roles(table, &format!("{role}."), roles);
        } else if !role.contains('{') {
            roles.insert(role);
        }
    }
}

/// Expand GST's role families using the configured limits and creation tables.
fn expand_role(profile: &Profile, window: &str, pattern: &str) -> Vec<String> {
    if pattern.contains("{k}") {
        return (1..=front::MAX_NOTICES)
            .flat_map(|k| {
                let role = pattern.replace("{k}", &k.to_string());
                let count = if role.contains("{n}") { k } else { 1 };
                (1..=count).map(move |n| role.replace("{n}", &n.to_string()))
            })
            .collect();
    }

    let creation = &profile.front_data().creation;
    let placeholder = pattern.rsplit('.').next().unwrap_or_default();
    let values: Vec<String> = match placeholder {
        "{n}" if window == "world_entry" => ["low", "medium", "high", "full"]
            .into_iter()
            .filter_map(|band| profile.int(&format!("front.world_entry.gauge.{band}")))
            .map(|index| index.to_string())
            .collect(),
        "{n}" => (1..=profile.int("front.world_list.max_groups").unwrap_or(20))
            .map(|index| index.to_string())
            .collect(),
        "{nation}" => creation
            .nation_ids()
            .into_iter()
            .map(|id| id.to_string())
            .collect(),
        "{race}" => creation.race_ids().into_iter().map(|id| id.to_string()).collect(),
        "{slot}" => creation.table("classes").map_or_else(
            || vec!["1".to_owned()],
            |table| {
                table
                    .rows()
                    .filter_map(|row| match row.get("create_slot")? {
                        TableValue::UInt(slot) => Some(slot.to_string()),
                        _ => None,
                    })
                    .collect()
            },
        ),
        "{key}" => creation
            .table("creation_stats")
            .into_iter()
            .flat_map(|table| table.rows())
            .filter_map(|row| match row.get("ui_key")? {
                TableValue::Str(key) => Some(key.to_owned()),
                _ => None,
            })
            .collect(),
        _ => return vec![pattern.to_owned()],
    };
    values
        .into_iter()
        .map(|value| pattern.replace(placeholder, &value))
        .collect()
}

fn layout_controls(resolver: &Resolver, profile: &Profile) -> Result<Controls> {
    let roles = fonts::load_roles(&ReleaseProfile(resolver))?;
    let assets = || resolver.assets_for(Role::Both);
    let font_ids = assets()
        .filter(|asset| asset.entry().kind == AssetKind::Font)
        .map(|asset| asset.entry().id.as_str());
    let mut text = TextEngine::with_font_assets(
        roles,
        font_ids,
        |id| {
            read_kind(resolver, &id.parse().ok()?, AssetKind::Font)
                .ok()
                .map(Arc::from)
        },
        AtlasConfig::default(),
    )?;
    if profile.str(cs_profile::engine::ui::TEXT_WRAP) == Some("carry") {
        text = text.with_wrap_mode(WrapMode::Carry);
    }
    let language = language_key(fonts::default_language(profile))?;
    let mut catalog = Catalog::new(&language)?;
    let mut has_strings = false;
    for asset in assets().filter(|asset| asset.entry().kind == AssetKind::Strings) {
        has_strings = true;
        let id = &asset.entry().id;
        if id
            .as_str()
            .strip_prefix("strings/")
            .and_then(|path| path.split_once('/'))
            .is_some_and(|(lang, _)| lang == language)
        {
            catalog.insert(id.as_str(), resolver.read(id)?)?;
        }
    }
    if has_strings && catalog.languages().next().is_none() {
        return Err(format!("missing default strings language {language}").into());
    }
    let mut controls = Controls::new(text, ControlSettings::default());
    controls.set_strings(move |id| Some(catalog.resolve("", id.as_str()).text.into_owned()));
    Ok(controls)
}

struct Renderer {
    size: PixelSize,
    output: OffscreenTarget,
    ui: UiRenderer,
    controls: Controls,
    textures: TextureCache,
}

impl Renderer {
    fn new(
        resolver: Arc<Resolver>,
        options: RenderOptions,
        settings: &RenderSettings,
        profile: &Profile,
        size: PixelSize,
    ) -> Result<Self> {
        let controls = layout_controls(&resolver, profile)?;
        let gpu = GpuDevice::headless()?;
        let output = OffscreenTarget::with_device(&gpu, size, options)?;
        let ui = UiRenderer::new(&gpu, options)?;
        // UI UVs count base-level texels at every world texture quality.
        let config = TextureCacheConfig {
            color_pipeline: options.color_pipeline,
            upload_budget: settings.upload_budget,
            ..Default::default()
        };
        let textures = TextureCache::new(gpu, config, move |id| {
            read_kind(&resolver, id, AssetKind::Texture).map_err(|error| error.to_string())
        })?;
        Ok(Self {
            size,
            output,
            ui,
            controls,
            textures,
        })
    }

    fn render(&mut self, tree: &UiTree, pattern: Option<&str>, path: &Path) -> Result<()> {
        let mut list = UiDrawList::default();
        self.controls.draw_layout(tree, &mut list)?;
        let views = self.views(&list)?;
        let ui = self.ui.prepare(self.size, &list, |id| views.get(id).cloned())?;
        self.output.render_with_ui(Color::TRANSPARENT, |_| {}, &ui)?;
        let mut image = self.output.read_back()?;
        if let Some(pattern) = pattern {
            highlight(tree, pattern, &mut image);
        }
        cs_engine::capture::images::write_png(path, &image)
    }

    fn views<'a>(&mut self, list: &'a UiDrawList) -> Result<HashMap<&'a str, TextureView>> {
        let ids: BTreeSet<&str> = list
            .quads
            .iter()
            .filter_map(|quad| {
                if let UiTexture::Asset(id) = &quad.texture {
                    Some(id.as_str())
                } else {
                    None
                }
            })
            .collect();
        let assets = ids
            .into_iter()
            .map(|id| Ok((id, self.textures.load_asset(id.parse()?))))
            .collect::<Result<Vec<_>>>()?;
        self.textures.finish_pending(LOAD_TIMEOUT)?;
        assets
            .into_iter()
            .map(|(id, asset)| {
                let handle = match asset {
                    cs_render::TextureAsset::Static(handle) => Some(handle),
                    cs_render::TextureAsset::Sequence(sequence) => {
                        sequence.frames().and_then(|frames| frames.into_iter().next())
                    }
                };
                let handle = handle
                    .filter(|handle| {
                        handle
                            .info()
                            .is_some_and(|info| info.view_dimension == TextureViewDimension::D2)
                    })
                    .ok_or_else(|| format!("texture {id} failed to load as a 2D UI image"))?;
                Ok((id, handle.view()))
            })
            .collect()
    }
}

const OUTLINE: [u8; 4] = [255, 224, 32, 255];

fn highlight(tree: &UiTree, pattern: &str, image: &mut RgbaImage) {
    let mut stack: Vec<_> = tree.root().into_iter().collect();
    let mut matches = Vec::new();
    let width = image.width as i32;
    let height = image.height as i32;
    while let Some(node) = stack.pop().and_then(|id| tree.node(id)) {
        stack.extend(node.children().iter().rev().copied());
        let id = &node.control_id;
        if id.is_empty() || !matches_pattern(pattern, id) {
            continue;
        }
        let [left, top, right, bottom] = node.rect;
        if right <= left || bottom <= top || right <= 0 || bottom <= 0 || left >= width || top >= height {
            continue;
        }
        matches.push((node.rect, id));
    }
    for &([left, top, _, _], id) in &matches {
        label(image, left, top, id);
    }
    for ([left, top, right, bottom], _) in matches {
        for rect in [
            [left, top, right, top + 1],
            [left, bottom - 1, right, bottom],
            [left, top, left + 1, bottom],
            [right - 1, top, right, bottom],
        ] {
            fill(image, rect, OUTLINE);
        }
    }
}

fn label(image: &mut RgbaImage, left: i32, top: i32, id: &str) {
    let width = image.width as i32;
    let height = image.height as i32;
    let max_chars = ((width - 2) / 6).max(0) as usize;
    let glyphs: Vec<_> = id
        .chars()
        .flat_map(|ch| {
            if ch.is_ascii_alphanumeric() || ".,:-_/()#@=+".contains(ch) {
                ch.to_string().into_bytes()
            } else {
                format!("(U+{:04X})", u32::from(ch)).into_bytes()
            }
        })
        .take(max_chars)
        .collect();
    if glyphs.is_empty() {
        return;
    }
    let label_width = glyphs.len() as i32 * 6 + 1;
    let x = left.clamp(0, width - label_width);
    let y = (if top >= 9 { top - 9 } else { top + 1 }).clamp(0, (height - 9).max(0));
    fill(image, [x, y, x + label_width, y + 9], [0, 0, 0, 255]);
    for (column, ch) in glyphs.into_iter().enumerate() {
        let x = x + 1 + column as i32 * 6;
        for (row, bits) in crate::ui::glyph_5x7(char::from(ch)).into_iter().enumerate() {
            let y = y + 1 + row as i32;
            for bit in 0..5 {
                if bits & (0x10 >> bit) != 0 {
                    fill(image, [x + bit, y, x + bit + 1, y + 1], OUTLINE);
                }
            }
        }
    }
}

fn fill(image: &mut RgbaImage, [left, top, right, bottom]: Rect, colour: [u8; 4]) {
    let width = image.width as i32;
    let height = image.height as i32;
    let left = left.clamp(0, width) as usize;
    let right = right.clamp(0, width) as usize;
    for y in top.clamp(0, height)..bottom.clamp(0, height) {
        let start = y as usize * width as usize;
        if let Some(row) = image.rgba.get_mut((start + left) * 4..(start + right) * 4) {
            row.as_chunks_mut::<4>().0.fill(colour);
        }
    }
}

fn matches_pattern(pattern: &str, id: &str) -> bool {
    let mut pattern = pattern.chars().peekable();
    let mut chars = id.chars();
    let mut star = None;
    while let Some(ch) = chars.clone().next() {
        match pattern.peek().copied() {
            Some('*') => {
                pattern.next();
                star = Some((pattern.clone(), chars.clone()));
            }
            Some(want) if want == '?' || want.to_lowercase().eq(ch.to_lowercase()) => {
                pattern.next();
                chars.next();
            }
            _ => {
                let Some((rest, retry)) = &mut star else {
                    return false;
                };
                retry.next();
                chars = retry.clone();
                pattern = rest.clone();
            }
        }
    }
    pattern.all(|ch| ch == '*')
}

#[cfg(test)]
mod tests {
    use cs_formats::layout::{LayoutNode, NodeKind, NodeSounds, Residency};
    use cs_profile::engine::{engine_tables, profile_schema};

    use super::*;

    fn node(id: &str, rect: Rect, children: Vec<LayoutNode>) -> LayoutNode {
        LayoutNode {
            kind: NodeKind::Window { styles: Vec::new() },
            id: id.to_owned(),
            rect,
            drag: None,
            role: 0,
            tooltip: None,
            sounds: NodeSounds::default(),
            resident: Residency::default(),
            hidden: false,
            children,
        }
    }

    fn layout(root: LayoutNode) -> Layout {
        Layout {
            format: 1,
            design_size: [100, 60],
            root,
        }
    }

    fn path(text: &str) -> Vec<String> {
        text.split('/').map(str::to_owned).collect()
    }

    #[test]
    fn lay_060_highlight_outlines_and_labels_matching_ids_on_screen() {
        let root = node(
            "",
            [0, 0, 100, 60],
            vec![
                node("title", [10, 2, 90, 12], Vec::new()),
                // Children are placed relative to their parent.
                node(
                    "row",
                    [10, 20, 100, 30],
                    vec![node("Btn_OK", [0, 0, 30, 10], Vec::new())],
                ),
                node("btn_cancel", [50, 40, 90, 50], Vec::new()),
                node("btn_gone", [200, 200, 220, 210], Vec::new()),
            ],
        );
        let tree = UiTree::new(&root, UiScale::resolve(Some(1.0), 1.0));
        let blank = || RgbaImage {
            rgba: vec![0; 100 * 60 * 4],
            width: 100,
            height: 60,
        };
        let pixel = |image: &RgbaImage, x: usize, y: usize| -> [u8; 4] {
            let at = (y * 100 + x) * 4;
            image.rgba[at..at + 4].try_into().unwrap()
        };

        let mut image = blank();
        highlight(&tree, "btn_*", &mut image);
        // Btn_OK at [10, 20, 40, 30] matches without regard to case; its outline is one pixel wide.
        for (x, y) in [
            (10, 25),
            (39, 25),
            (25, 20),
            (25, 29),
            (50, 45),
            (89, 45),
            (70, 49),
        ] {
            assert_eq!(pixel(&image, x, y), OUTLINE, "outline at ({x}, {y})");
        }
        for (x, y) in [(25, 25), (70, 45), (9, 25), (40, 25)] {
            assert_eq!(pixel(&image, x, y), [0; 4], "inside or outside at ({x}, {y})");
        }
        // Each match gets its ID on a black label above it, and `title` does not match.
        assert_eq!(pixel(&image, 10, 11), [0, 0, 0, 255]);
        assert_eq!(pixel(&image, 50, 31), [0, 0, 0, 255]);
        assert_eq!(pixel(&image, 10, 2), [0; 4]);
        assert_eq!(pixel(&image, 89, 11), [0; 4]);

        let mut single = blank();
        highlight(&tree, "BTN_?ANCEL", &mut single);
        assert_eq!(pixel(&single, 50, 45), OUTLINE);
        assert_eq!(pixel(&single, 10, 25), [0; 4]);
        // btn_gone matches but lies outside the image, so it gets neither outline nor label.
        let mut none = blank();
        highlight(&tree, "*gone", &mut none);
        assert!(none.rgba.iter().all(|&byte| byte == 0));

        assert!(matches_pattern("*", "anything"));
        assert!(matches_pattern("panel_*/s?bmit", "Panel_Account/submit"));
        assert!(!matches_pattern("btn", "btn_ok"));
        assert!(!matches_pattern("btn_ok?", "btn_ok"));
    }

    #[test]
    fn lay_060_lists_the_ids_a_window_expects_but_its_layout_lacks() {
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());

        let expected = expected_paths(&profile, "message_box");
        let names = ["cancel", "entry", "message", "no", "ok", "title", "yes"];
        assert_eq!(expected, names.into_iter().map(path).collect());
        let partial = layout(node(
            "",
            [0, 0, 100, 60],
            ["message", "OK", "cancel"]
                .into_iter()
                .map(|id| node(id, [0, 0, 10, 10], Vec::new()))
                .collect(),
        ));
        let missing: Vec<_> = missing_paths(Some(&partial), &expected).collect();
        assert_eq!(
            missing,
            ["entry", "no", "title", "yes"]
                .map(path)
                .iter()
                .collect::<Vec<_>>()
        );
        assert_eq!(missing_paths(None, &expected).count(), names.len());

        // Front-end screens expect their roles' default paths, nested ones included.
        let login = expected_paths(&profile, "login");
        for wanted in [
            "panel_account/submit",
            "panel_account/password",
            "world_list/connect",
        ] {
            assert!(login.contains(&path(wanted)), "{wanted}");
        }
        let panel = layout(node(
            "",
            [0, 0, 100, 60],
            vec![node(
                "panel_account",
                [0, 0, 100, 60],
                ["account", "password", "submit"]
                    .into_iter()
                    .map(|id| node(id, [0, 0, 10, 10], Vec::new()))
                    .collect(),
            )],
        ));
        let missing: BTreeSet<_> = missing_paths(Some(&panel), &login).collect();
        assert!(missing.contains(&path("panel_account/quit")));
        assert!(missing.contains(&path("world_list/connect")));
        for present in ["panel_account", "panel_account/account", "panel_account/submit"] {
            assert!(!missing.contains(&path(present)), "{present}");
        }
    }
}
