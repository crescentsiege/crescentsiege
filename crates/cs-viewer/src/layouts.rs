//! Off-screen previews and authoring diagnostics for the window registry (LAY-060).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::Path;
use std::sync::Arc;

use cs_engine::assets::{LOAD_TIMEOUT, ReleaseProfile, Result, RuntimeProfile, read_kind};
use cs_formats::{
    layout::{
        self, Layout, LayoutNode, NodeKind, NodeSounds, Rect, Residency,
        registry::{self, Placement, Window, WindowLayout},
    },
    strings::{Catalog, language_key},
    table::{Table as DataTable, Value as TableValue},
};
use cs_pack_core::{AssetKind, Resolver, Role};
use cs_platform::window::PixelSize;
use cs_profile::{
    Profile, ProfileSource,
    engine::{
        fonts,
        front::{self, RoleCondition, RoleMark},
        items_ui, skills_ui,
        ui_bindings::{ExpandedBinding, Requirement, WindowTable},
    },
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
    let tables = release_tables(&profile.profile, &ReleaseProfile(&resolver));
    let bindings = WindowTable::new(&profile.profile, &tables);
    let item_layouts = items_ui::layouts::Layouts::new(&profile.profile, |name| tables.get(name));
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
    let default_nation = profile
        .profile
        .front_data()
        .creation
        .default_nation(&profile.profile)
        .unwrap_or(front::DEFAULT_NATION);
    let nations = profile.profile.front_data().creation.nation_ids();
    for (name, window) in &registry {
        let skill_window = skills_ui::Window::SKILL_WINDOWS
            .iter()
            .any(|role| role.name() == name);
        let assets = asset_nations(window, &nations);
        for line in window_lines(&profile.profile, &bindings, name, &assets, &nations, |id| {
            windows.layout(id)
        }) {
            println!("{line}");
        }
        if assets.is_empty() {
            if skill_window {
                println!("missing skill window: {name} / (no layout)");
            }
            if item_windows.contains(name.as_str()) {
                println!("missing item window: {name} / (no layout)");
            }
        }
    }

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

/// Every compiled table of the release, as the client loads them; one that does not open is left out, and the
/// bindings that read it bind what they bind without it.
fn release_tables(profile: &Profile, source: &dyn ProfileSource) -> BTreeMap<String, DataTable> {
    source
        .list("tables/")
        .unwrap_or_default()
        .iter()
        .filter_map(|id| id.strip_prefix("tables/")?.strip_suffix(".cstbl"))
        .filter_map(|name| Some((name.to_owned(), profile.tables().open_from(source, name).ok()?)))
        .collect()
}

/// Each layout asset of a registry window with the nations that show it: a per-nation layout its nation, a shared
/// layout and each width variant every nation (HUD-002 per-nation `ids` and `{nation}` paths differ by nation).
fn asset_nations<'a>(window: &'a Window, nations: &[u32]) -> BTreeMap<&'a str, BTreeSet<u32>> {
    let mut assets: BTreeMap<&str, BTreeSet<u32>> = BTreeMap::new();
    match &window.layout {
        Some(WindowLayout::Shared(id)) => assets.entry(id).or_default().extend(nations),
        Some(WindowLayout::ByNation(by_nation)) => {
            for (nation, id) in by_nation {
                let entry = assets.entry(id).or_default();
                match nation.parse() {
                    Ok(nation) => {
                        entry.insert(nation);
                    }
                    Err(_) => entry.extend(nations),
                }
            }
        }
        None => {}
    }
    if let Placement::ByWidth(variants) = &window.place {
        for variant in variants {
            assets.entry(&variant.layout).or_default().extend(nations);
        }
    }
    assets
}

/// A window root with no controls, for listing every binding of a window that has no layout.
fn empty_root() -> LayoutNode {
    LayoutNode {
        kind: NodeKind::Window { styles: Vec::new() },
        id: String::new(),
        rect: [0; 4],
        drag: None,
        role: 0,
        tooltip: None,
        sounds: NodeSounds::default(),
        resident: Residency::default(),
        hidden: false,
        children: Vec::new(),
    }
}

/// The listing lines of one registry window's missing controls (LAY-060), per layout asset (`assets`, each with the
/// nations that show it; `layout` loads one) or under `(no layout)` when it has none, where every control it expects
/// is missing. A window of the binding list (HUD-007: the HUD, the windows of specs/2B to 2L and the front-end
/// windows they share) is checked against the bindings the client resolves for each of those nations; any other
/// front-end screen against its GST control roles.
fn window_lines<'a>(
    profile: &Profile,
    bindings: &WindowTable<'_>,
    name: &str,
    assets: &BTreeMap<&str, BTreeSet<u32>>,
    nations: &[u32],
    layout: impl Fn(&str) -> Option<&'a Layout>,
) -> Vec<String> {
    let bound = bindings.names().any(|window| window == name);
    let expected = if bound {
        ExpectedPaths::new()
    } else {
        expected_paths(profile, name)
    };
    let missing_bindings = |id: &str, root: &LayoutNode, nations: &[u32]| {
        let expanded = nations
            .iter()
            .flat_map(|&nation| bindings.expand(name, nation, root).bindings);
        binding_lines(name, id, expanded)
    };
    let mut lines = Vec::new();
    if assets.is_empty() {
        lines.extend(missing_lines(name, "(no layout)", None, &expected));
        if bound {
            lines.extend(missing_bindings("(no layout)", &empty_root(), nations));
        }
    }
    for (&id, asset_nations) in assets {
        if let Some(layout) = layout(id) {
            lines.extend(missing_lines(name, id, Some(layout), &expected));
            if bound {
                let asset_nations: Vec<_> = asset_nations.iter().copied().collect();
                lines.extend(missing_bindings(id, &layout.root, &asset_nations));
            }
        }
    }
    lines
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

/// One listing line per expected control `layout` lacks, each with its mark (LAY-060, HUD-007).
fn missing_lines(name: &str, id: &str, layout: Option<&Layout>, paths: &ExpectedPaths) -> Vec<String> {
    missing_paths(layout, paths)
        .map(|(path, mark)| missing_line(name, id, &path.join("/"), mark))
        .collect()
}

/// A missing binding's mark as LAY-060 lists it (HUD-007). The order puts the strongest mark first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum BindingMark {
    /// `required`, or the missing first element of a `run` (only an absent first element is an error).
    Required,
    /// `required` for a control a rule uses only under a profile setting, which the profile selects.
    RequiredWhen(&'static str),
    /// `optional`.
    Optional,
}

/// The listing lines of the missing controls of a window of the binding list (LAY-060), from the bindings the client
/// resolves (`cs_profile::engine::ui_bindings`, HUD-007): `required` ones first, then `required when` a setting,
/// then `optional` ones, each path once with its strongest mark. A run lists only its missing first element; an
/// unused binding (an empty `ids` value) or one a setting does not select is not bound, and a hide-only control is
/// never listed. A control the layout has with another kind than the binding needs is unresolved too, and listed as
/// `wrong kind` rather than `missing` (HUD-008, HLP-001); a path missing for one nation and of the wrong kind for
/// another is listed in both forms.
fn binding_lines<Id>(
    name: &str,
    id: &str,
    bindings: impl IntoIterator<Item = ExpandedBinding<Id>>,
) -> Vec<String> {
    let mut marks: BTreeMap<(String, bool), BindingMark> = BTreeMap::new();
    for binding in bindings {
        if binding.node.is_some() {
            continue;
        }
        let mark = match (binding.requirement, binding.setting) {
            (Requirement::HideOnly, _) => continue,
            (Requirement::Optional { .. }, _) => BindingMark::Optional,
            (Requirement::Required | Requirement::Run, None) => BindingMark::Required,
            (Requirement::Required | Requirement::Run, Some(setting)) => BindingMark::RequiredWhen(setting),
        };
        marks
            .entry((binding.path, binding.wrong_kind))
            .and_modify(|current| *current = (*current).min(mark))
            .or_insert(mark);
    }
    let mut lines: Vec<_> = marks
        .into_iter()
        .map(|((path, wrong_kind), mark)| (mark, path, wrong_kind))
        .collect();
    lines.sort();
    lines
        .into_iter()
        .map(|(mark, path, wrong_kind)| {
            let mark = match mark {
                BindingMark::Required => "required".into(),
                BindingMark::RequiredWhen(setting) => format!("required when {setting}"),
                BindingMark::Optional => "optional".into(),
            };
            let problem = if wrong_kind { "wrong kind" } else { "missing" };
            format!("{problem} control ID: {name} / {id} / {path} ({mark})")
        })
        .collect()
}

fn missing_line(name: &str, id: &str, path: &str, mark: RoleMark) -> String {
    let mark = match mark {
        RoleMark::Required => "required",
        RoleMark::Run => "run",
        RoleMark::Optional => "optional",
        RoleMark::When(RoleCondition::Website) => "required when the realm has a website",
        RoleMark::When(RoleCondition::Registration) => "required when registration is open",
    };
    format!("missing control ID: {name} / {id} / {path} ({mark})")
}

/// Expected control paths with the mark of the role that binds each; a path two roles share keeps the stronger.
type ExpectedPaths = BTreeMap<Vec<String>, RoleMark>;

/// The expected control paths that `layout` lacks; all of them when there is no layout.
fn missing_paths<'a>(
    layout: Option<&'a Layout>,
    paths: &'a ExpectedPaths,
) -> impl Iterator<Item = (&'a Vec<String>, RoleMark)> {
    paths
        .iter()
        .filter(move |(path, _)| {
            layout.is_none_or(|layout| layout.root.find_path(path.iter().map(String::as_str)).is_none())
        })
        .map(|(path, mark)| (path, *mark))
}

fn expected_paths(profile: &Profile, window: &str) -> ExpectedPaths {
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
    let mut marked = ExpectedPaths::new();
    let mut mark = |path: String, role_mark: RoleMark| {
        if path.is_empty() {
            return;
        }
        let path = path.split('/').map(str::to_owned).collect();
        marked
            .entry(path)
            .and_modify(|current: &mut RoleMark| *current = (*current).min(role_mark))
            .or_insert(role_mark);
    };
    for role in roles {
        if let Some(path) = front::screen_path(profile, window, &role) {
            mark(path, front::screen_role_mark(window, &role));
        }
    }

    let mut paths = BTreeSet::new();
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
    if window == "cursor" {
        paths.extend(CursorState::FRONT_LAYOUT_IDS.map(|(id, _)| id.to_owned()));
    }
    for path in paths {
        mark(path, RoleMark::Required);
    }
    marked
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
    use cs_profile::{
        MemorySource,
        engine::{engine_tables, profile_schema},
    };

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
        assert_eq!(
            expected.keys().cloned().collect::<BTreeSet<_>>(),
            names.into_iter().map(path).collect()
        );
        let partial = layout(node(
            "",
            [0, 0, 100, 60],
            ["message", "OK", "cancel"]
                .into_iter()
                .map(|id| node(id, [0, 0, 10, 10], Vec::new()))
                .collect(),
        ));
        let missing: Vec<_> = missing_paths(Some(&partial), &expected)
            .map(|(path, _)| path)
            .collect();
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
            assert!(login.contains_key(&path(wanted)), "{wanted}");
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
        let missing: BTreeSet<_> = missing_paths(Some(&panel), &login)
            .map(|(path, _)| path)
            .collect();
        assert!(missing.contains(&path("panel_account/quit")));
        assert!(missing.contains(&path("world_list/connect")));
        for present in ["panel_account", "panel_account/account", "panel_account/submit"] {
            assert!(!missing.contains(&path(present)), "{present}");
        }
    }

    /// The listing lines of the login window's expected controls that `layout` lacks.
    fn login_lines(profile: &Profile, layout: &Layout) -> Vec<String> {
        missing_lines(
            "login",
            "ui/login",
            Some(layout),
            &expected_paths(profile, "login"),
        )
    }

    fn line_for<'a>(lines: &'a [String], path: &str) -> &'a str {
        let prefix = format!("missing control ID: login / ui/login / {path} (");
        lines
            .iter()
            .find(|line| line.starts_with(&prefix))
            .unwrap_or_else(|| panic!("no line for {path}: {lines:#?}"))
    }

    /// A login layout with an empty account panel and world list.
    fn bare_login() -> Layout {
        layout(node(
            "",
            [0, 0, 100, 60],
            ["panel_account", "world_list"]
                .into_iter()
                .map(|id| node(id, [0, 0, 10, 10], Vec::new()))
                .collect(),
        ))
    }

    #[test]
    fn lay_060_marks_a_missing_required_role_as_required() {
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let lines = login_lines(&profile, &bare_login());
        for path in ["panel_account/quit", "panel_account/submit", "world_list/connect"] {
            assert!(
                line_for(&lines, path).ends_with(" (required)"),
                "{path}: {lines:#?}"
            );
        }
        // The other lists of a window keep the same format.
        assert_eq!(
            missing_line("skill_tree", "ui/skills", "tab_1", RoleMark::Required),
            "missing control ID: skill_tree / ui/skills / tab_1 (required)"
        );
    }

    #[test]
    fn lay_060_gst_012_marks_a_missing_optional_role_as_optional() {
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let lines = login_lines(&profile, &bare_login());
        for path in ["world_list/group_1_left", "world_list/group_2_right"] {
            assert_eq!(
                line_for(&lines, path),
                format!("missing control ID: login / ui/login / {path} (optional)")
            );
        }
        // A group's name in the same family of slots stays required.
        assert!(line_for(&lines, "world_list/group_1").ends_with(" (required)"));
    }

    #[test]
    fn lay_060_gst_041_marks_a_missing_conditional_role_with_its_condition() {
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let lines = login_lines(&profile, &bare_login());
        assert_eq!(
            line_for(&lines, "panel_account/homepage"),
            "missing control ID: login / ui/login / panel_account/homepage (required when the realm has a website)"
        );
        assert_eq!(
            line_for(&lines, "panel_account/register"),
            "missing control ID: login / ui/login / panel_account/register (required when registration is open)"
        );

        // The mark follows the role through a profile override; a path shared with a required role is required.
        let mut source = MemorySource::new().with(
            cs_profile::MANIFEST_ID,
            "name = 'marks'\nversion = '1.0.0'\nprofile_api = '1.0'\n",
        );
        source.insert(
            front::SCREENS_FILE,
            "[login]\nhomepage = 'links/site'\nregister = 'panel_account/quit'\n\
             'group_mark_left.{n}' = 'marks/left_{n}'",
        );
        let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
        let lines = login_lines(&profile, &bare_login());
        assert!(line_for(&lines, "links/site").ends_with(" (required when the realm has a website)"));
        assert!(line_for(&lines, "marks/left_1").ends_with(" (optional)"));
        assert!(line_for(&lines, "panel_account/quit").ends_with(" (required)"));
        assert!(
            !lines.iter().any(|line| line.contains("panel_account/register")),
            "{lines:#?}"
        );
    }

    #[test]
    fn lay_060_hud_007_marks_the_elements_of_a_group_name_run_after_the_first_as_run() {
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let lines = login_lines(&profile, &bare_login());
        assert_eq!(
            line_for(&lines, "world_list/group_1"),
            "missing control ID: login / ui/login / world_list/group_1 (required)"
        );
        // GST-040: the scan runs from 1 to `front.world_list.max_groups` (20) and stops at the first miss.
        for path in ["world_list/group_2", "world_list/group_20"] {
            assert_eq!(
                line_for(&lines, path),
                format!("missing control ID: login / ui/login / {path} (run)")
            );
        }
        assert!(
            !lines.iter().any(|line| line.contains("world_list/group_21 ")),
            "{lines:#?}"
        );

        // GST-055, Q-1535: the gauge scan reports nothing, so each gauge the bands use is optional.
        let entry = layout(node(
            "",
            [0, 0, 100, 20],
            vec![node("entry", [0, 0, 100, 20], Vec::new())],
        ));
        let lines = missing_lines(
            "world_entry",
            "ui/entry",
            Some(&entry),
            &expected_paths(&profile, "world_entry"),
        );
        assert_eq!(
            lines,
            [
                "missing control ID: world_entry / ui/entry / entry/gauge_1 (optional)",
                "missing control ID: world_entry / ui/entry / entry/gauge_12 (optional)",
                "missing control ID: world_entry / ui/entry / entry/gauge_4 (optional)",
                "missing control ID: world_entry / ui/entry / entry/gauge_8 (optional)",
                "missing control ID: world_entry / ui/entry / entry/name (required)",
            ]
        );
    }

    /// A profile with `files` and the profile parts `parts` (quoted, comma-separated).
    fn profile_with(files: &[(&str, &str)], parts: &str) -> Profile {
        let mut source = MemorySource::new().with(
            cs_profile::MANIFEST_ID,
            format!("name='bindings'\nversion='1.0.0'\nprofile_api='1.18'\n[parts]\nvalues=[{parts}]"),
        );
        for &(file, text) in files {
            source.insert(file, text);
        }
        Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap()
    }

    /// A layout whose root holds `children`, written as layout TOML tables.
    fn authored(children: &str) -> Layout {
        layout::read(
            format!("format=1\ndesign_size=[100,100]\n[root]\nkind='window'\nrect=[0,0,100,100]\n{children}")
                .as_bytes(),
        )
        .unwrap()
    }

    /// The listing lines of `window` shown by one layout asset, `ui/<window>`, for nation 1.
    fn bound_lines(profile: &Profile, window: &str, layout: &Layout) -> Vec<String> {
        let tables = BTreeMap::new();
        let bindings = WindowTable::new(profile, &tables);
        let asset = format!("ui/{window}");
        let assets = BTreeMap::from([(asset.as_str(), BTreeSet::from([1]))]);
        window_lines(profile, &bindings, window, &assets, &[1], |id| {
            (id == asset).then_some(layout)
        })
    }

    fn has_line(lines: &[String], window: &str, path: &str) -> bool {
        let prefix = format!("missing control ID: {window} / ui/{window} / {path} (");
        lines.iter().any(|line| line.starts_with(&prefix))
    }

    // LAY-060, HUD-007, Q-1670: a HUD window lists its missing `required` controls, a run's missing first element
    // as `required`, then its `optional` ones, from the bindings the client resolves; a run's later elements are
    // never listed, since its scan stops at the first absent one without a report.
    #[test]
    fn lay_060_hud_007_lists_a_hud_window_s_required_run_and_optional_controls() {
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let line =
            |path: &str, mark: &str| format!("missing control ID: task_bar / ui/task_bar / {path} ({mark})");

        let first = authored(
            "[[root.children]]\nid='base_task00'\nkind='window'\nrect=[0,0,100,20]\n\
             [[root.children.children]]\nid='btn_00'\nkind='button'\nrect=[0,0,10,10]\n",
        );
        let lines = bound_lines(&profile, "task_bar", &first);
        for path in ["btn_change", "base_right", "img_bg"] {
            assert!(lines.contains(&line(path, "required")), "{path}: {lines:#?}");
        }
        for path in ["base_menu", "btn_menu", "btn_powerup"] {
            assert!(lines.contains(&line(path, "optional")), "{path}: {lines:#?}");
        }
        for path in ["base_task00", "btn_00", "btn_01", "btn_07"] {
            assert!(!has_line(&lines, "task_bar", path), "{path}: {lines:#?}");
        }
        let required = lines
            .iter()
            .rposition(|line| line.ends_with(" (required)"))
            .unwrap();
        let optional = lines
            .iter()
            .position(|line| line.ends_with(" (optional)"))
            .unwrap();
        assert!(required < optional, "{lines:#?}");

        // Without the run's first element, that element alone is listed, as `required`.
        let none = authored("[[root.children]]\nid='base_task00'\nkind='window'\nrect=[0,0,100,20]\n");
        let lines = bound_lines(&profile, "task_bar", &none);
        assert!(lines.contains(&line("btn_00", "required")), "{lines:#?}");
        assert!(!has_line(&lines, "task_bar", "btn_01"), "{lines:#?}");
    }

    // LAY-060, HUD-007 rule 3: a control a rule uses only under a profile setting is listed `required when` that
    // setting while the profile selects it (an optional one stays `optional`), and not at all otherwise.
    #[test]
    fn lay_060_hud_007_a_setting_gated_control_names_its_setting_or_is_left_out() {
        let empty = authored("");
        let helper = |views: &str| {
            profile_with(
                &[(
                    "profile/ui/quests_party.toml",
                    &format!(
                        "[nqp.helper]\ntabs=[{{tab='help',button='fixture_help_tab'}}]\npage_view={views}\n"
                    ),
                )],
                "'quests_party_ui'",
            )
        };
        let lines = bound_lines(&helper("[]"), "helper", &empty);
        assert!(
            lines.contains(
                &"missing control ID: helper / ui/helper / txt_help (required when nqp.helper.page_view does not \
                  cover the help lists)"
                    .to_owned()
            ),
            "{lines:#?}"
        );
        assert!(
            lines.contains(&"missing control ID: helper / ui/helper / txt_talk (required)".to_owned()),
            "{lines:#?}"
        );
        let lines = bound_lines(&helper("[{text='fixture_body'}]"), "helper", &empty);
        assert!(!has_line(&lines, "helper", "txt_help"), "{lines:#?}");
        assert!(has_line(&lines, "helper", "txt_talk"), "{lines:#?}");

        let lines = bound_lines(&profile_with(&[], ""), "char_seal", &empty);
        assert!(
            lines.contains(
                &"missing control ID: char_seal / ui/char_seal / base_code/btn_cancel (optional)".to_owned()
            ),
            "{lines:#?}"
        );
        let locked = profile_with(
            &[(
                "profile/ui/item_extras.toml",
                "[ixc.seal]\ncode_cancellable=false\n",
            )],
            "'item_extras_ui'",
        );
        let lines = bound_lines(&locked, "char_seal", &empty);
        assert!(
            !has_line(&lines, "char_seal", "base_code/btn_cancel"),
            "{lines:#?}"
        );
        assert!(
            has_line(&lines, "char_seal", "base_pick/btn_cancel"),
            "{lines:#?}"
        );
    }

    // LAY-060, GST-012, HUD-007: a journal role mapped only through `profile/ui/screens.toml` is listed by the path
    // the client resolves it through, so a layout that has that path does not list it; a mapped path the layout
    // lacks is listed `required`, and an unmapped absent role still is.
    #[test]
    fn lay_060_gst_012_a_helper_role_mapped_in_screens_is_not_listed() {
        let profile = profile_with(
            &[(
                front::SCREENS_FILE,
                "[helper]\ntree_help='fixture_group/fixture_rows'\ntxt_back='fixture_group/fixture_gone'\n",
            )],
            "",
        );
        let journal = authored(
            "[[root.children]]\nid='fixture_group'\nkind='window'\nrect=[0,0,50,50]\n\
             [[root.children.children]]\nid='fixture_rows'\nkind='tree'\nrect=[0,0,10,10]\n",
        );
        let lines = bound_lines(&profile, "helper", &journal);
        assert!(!has_line(&lines, "helper", "tree_help"), "{lines:#?}");
        for path in ["txt_back", "edit_find", "txt_talk"] {
            assert!(
                lines.contains(&format!(
                    "missing control ID: helper / ui/helper / {path} (required)"
                )),
                "{path}: {lines:#?}"
            );
        }
    }

    // LAY-060, HLP-001 and HUD-008 (Q-1672): a journal control the layout has with another kind than its role, by
    // its canonical ID or at its `profile/ui/screens.toml` path, is listed as `wrong kind` with its mark, not as
    // `missing`; a control of the right kind is not listed and an absent one is still `missing`.
    #[test]
    fn lay_060_hlp_001_a_wrong_kind_helper_control_is_listed_as_wrong_kind() {
        let profile = profile_with(
            &[(front::SCREENS_FILE, "[helper]\ntxt_back='fixture_back'\n")],
            "",
        );
        let journal = authored(
            "[[root.children]]\nid='txt_talk'\nkind='button'\nrect=[0,0,10,10]\n\
             [[root.children]]\nid='fixture_back'\nkind='button'\nrect=[0,10,10,20]\n\
             [[root.children]]\nid='tree_list'\nkind='tree'\nrect=[0,20,10,30]\n",
        );
        let lines = bound_lines(&profile, "helper", &journal);
        for path in ["txt_talk", "txt_back"] {
            assert!(
                lines.contains(&format!(
                    "wrong kind control ID: helper / ui/helper / {path} (required)"
                )),
                "{path}: {lines:#?}"
            );
            assert!(!has_line(&lines, "helper", path), "{path}: {lines:#?}");
        }
        assert!(
            !lines.iter().any(|line| line.contains(" / tree_list (")),
            "{lines:#?}"
        );
        assert!(
            lines.contains(&"missing control ID: helper / ui/helper / txt_default (required)".to_owned()),
            "{lines:#?}"
        );
    }

    // LAY-060, HUD-002 and HUD-008 (Q-1672): a HUD window control the search path has only with another kind than
    // its binding is listed as `wrong kind` with its mark, not as `missing`; a control of the right kind later on
    // the path is not listed and an absent one is still `missing`.
    #[test]
    fn lay_060_hud_008_a_wrong_kind_hud_control_is_listed_as_wrong_kind() {
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let vitals = authored(
            "[[root.children]]\nid='Progress_HP'\nkind='text'\nrect=[0,0,10,10]\nfont={role='ui',size=12}\n\
             [[root.children]]\nid='Text_HP'\nkind='button'\nrect=[0,10,10,20]\n\
             [[root.children]]\nid='group_minimap'\nkind='window'\nrect=[0,20,90,90]\n\
             [[root.children.children]]\nid='Text_HP'\nkind='text'\nrect=[0,0,10,10]\n\
             font={role='ui',size=12}\n",
        );
        let lines = bound_lines(&profile, "hp_bar", &vitals);
        assert!(
            lines.contains(&"wrong kind control ID: hp_bar / ui/hp_bar / Progress_HP (required)".to_owned()),
            "{lines:#?}"
        );
        assert!(!has_line(&lines, "hp_bar", "Progress_HP"), "{lines:#?}");
        assert!(
            !lines.iter().any(|line| line.contains(" / Text_HP (")),
            "{lines:#?}"
        );
        assert!(
            lines.contains(&"missing control ID: hp_bar / ui/hp_bar / Text_MSP (required)".to_owned()),
            "{lines:#?}"
        );
    }

    // LAY-060, HUD-007 rules 1 and 2: an unused binding (an empty `ids` value) and a control the window only hides
    // are never listed; a control the profile maps explicitly is `required`.
    #[test]
    fn lay_060_hud_007_unused_and_hide_only_controls_are_not_listed() {
        let profile = profile_with(
            &[(
                "profile/ui/item_extras.toml",
                "[ixc.windows.preview.ids]\nbtn_close = 'fixture_missing'\nbtn_prev = ''\n\
                 btn_subtab_7 = 'fixture_hidden'\n",
            )],
            "'item_extras_ui'",
        );
        let lines = bound_lines(&profile, "preview", &authored(""));
        for path in ["btn_close", "btn_subtab_0", "area_model"] {
            assert!(
                lines.contains(&format!(
                    "missing control ID: preview / ui/preview / {path} (required)"
                )),
                "{path}: {lines:#?}"
            );
        }
        for path in ["btn_prev", "btn_subtab_7", "btn_store"] {
            assert!(!has_line(&lines, "preview", path), "{path}: {lines:#?}");
        }
    }

    // LAY-060, HUD-007: front-end windows of the binding list (the message box, the exit menu, the journal) take
    // their marks from it, as the client does; the other front-end screens keep their GST control roles.
    #[test]
    fn lay_060_hud_007_front_end_windows_of_the_binding_list_use_its_marks() {
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let lines = bound_lines(&profile, "message_box", &authored(""));
        assert_eq!(
            lines,
            [
                "cancel (required)",
                "message (required)",
                "no (required)",
                "ok (required)",
                "yes (required)",
                "entry (optional)",
                "title (optional)",
            ]
            .map(|tail| format!("missing control ID: message_box / ui/message_box / {tail}"))
        );
        let lines = bound_lines(&profile, "exit_menu", &authored(""));
        assert_eq!(
            lines,
            [
                "btn_cancel (required)",
                "btn_chr (required)",
                "btn_exit (required)",
                "btn_option (optional)",
            ]
            .map(|tail| format!("missing control ID: exit_menu / ui/exit_menu / {tail}"))
        );
        let lines = bound_lines(&profile, "login", &bare_login());
        assert_eq!(lines, login_lines(&profile, &bare_login()));
        assert!(has_line(&lines, "login", "world_list/group_1"), "{lines:#?}");
    }

    // LAY-060: each missing path is listed once with its strongest mark: `required`, then `required when` a setting,
    // then `optional`; a found control, a hide-only one and a run's first element are handled as HUD-007 says.
    #[test]
    fn lay_060_binding_lines_list_each_path_once_with_its_strongest_mark() {
        let binding = |path: &str, requirement, setting, found: bool| ExpandedBinding {
            path: path.to_owned(),
            kind: cs_profile::engine::ui_bindings::Kind::Any,
            requirement,
            node: found.then_some(()),
            setting,
            wrong_kind: false,
        };
        let optional = Requirement::Optional { rule: "HUD-007" };
        let lines = binding_lines(
            "w",
            "ui/w",
            [
                binding("both", optional, None, false),
                binding("both", Requirement::Required, None, false),
                binding("gated", Requirement::Required, Some("x is on"), false),
                binding("gated", optional, None, false),
                binding("run_0", Requirement::Run, None, false),
                binding("found", Requirement::Required, None, true),
                binding("hidden", Requirement::HideOnly, None, false),
                binding("spare", optional, Some("x is on"), false),
            ],
        );
        assert_eq!(
            lines,
            [
                "both (required)",
                "run_0 (required)",
                "gated (required when x is on)",
                "spare (optional)",
            ]
            .map(|tail| format!("missing control ID: w / ui/w / {tail}"))
        );
    }
}
