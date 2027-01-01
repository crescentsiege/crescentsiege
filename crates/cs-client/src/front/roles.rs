//! Resolved front-end layouts, control roles and message text (GST-010 to GST-015).

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::{Arc, Mutex},
};

use cs_engine::assets::load_item_profile;
use cs_formats::{
    font,
    layout::{
        self, Layout,
        registry::{Placement, WindowLayout},
    },
    strings::{
        self, Catalog,
        format::{Formatter, Value as FormatValue},
    },
};
use cs_profile::{
    Profile, ProfileSource,
    engine::{fonts, front},
};
use cs_ui::{
    BoxAnswer, NodeId,
    message_box::{BoxRequest, BoxStyle},
    tree::UiTree,
};

type Error = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug)]
pub struct FrontContent {
    pub profile: Profile,
    pub(crate) rules: Option<Arc<Mutex<cs_script::ScriptHost>>>,
    pub(crate) item_profile: Option<cs_profile::engine::items::ItemProfile>,
    pub strings: Arc<Catalog>,
    pub name_filter: fonts::NameFilter,
    pub layouts: BTreeMap<String, Layout>,
    /// The loaded layouts only world windows name: the world set's (ENG-063).
    pub(crate) world_layouts: BTreeSet<String>,
    /// The loaded layouts only front-end windows name: the front-end set's (ENG-063).
    pub(crate) front_end_layouts: BTreeSet<String>,
    pub(crate) cloak_palettes: BTreeMap<String, crate::m12::cloak_palette::Palette>,
    /// LAY-022 (Q-1942): the level-0 size of each texture an image (or its frame) is authored with, read on its
    /// first swap, so a texture swapped in keeps the authored `uv`'s fraction of it.
    pub(crate) image_sizes: Arc<ImageSizes>,
    // Boxed: FrontRuntime is built on the stack, and the catalog would push it past
    // a 2 MiB test thread in debug builds.
    item_preview_catalog: Option<Box<crate::items::preview::Catalog>>,
    pub tables: BTreeMap<String, cs_formats::table::Table>,
    pub font_roles: font::roles::FontRoles,
    pub default_face: Option<String>,
    pub(crate) capture_raster: Option<font::raster_settings::RasterSettings>,
    pub fonts: cs_engine::sets::FrontSets<[u8]>,
    pub(super) front_audio: BTreeMap<String, Arc<[u8]>>,
}

#[derive(Debug, thiserror::Error)]
pub enum ContentError {
    #[error("{0}")]
    Data(Error),
    #[error("{0}")]
    Strings(Error),
}

/// The source [`ImageSizes`] reads authored textures from, shared with whoever loaded the content.
pub type SharedSource = Arc<dyn ProfileSource + Send + Sync>;

/// LAY-022 (Q-1942): the level-0 sizes of authored textures, each read from its texture on the first lookup and kept,
/// a texture that does not read as none. Content loaded without a shared source knows no size but those it is built
/// with: an image swapped from another texture uses `uv` as texels of the new one.
///
/// The cache sits behind a mutex, not a `RefCell`, so [`FrontContent`] stays `Send` and `Sync`; the lock is held over
/// the read, so an asset is read once even when two lookups race.
#[derive(Default)]
pub(crate) struct ImageSizes {
    source: Option<SharedSource>,
    sizes: Mutex<HashMap<String, Option<[u32; 2]>>>,
}

impl ImageSizes {
    pub(crate) fn new(source: SharedSource) -> Self {
        Self {
            source: Some(source),
            sizes: Mutex::default(),
        }
    }

    /// The level-0 size of the texture `asset`, from its header the first time it is asked for.
    pub(crate) fn size_of(&self, asset: &str) -> Option<[u32; 2]> {
        let mut sizes = self
            .sizes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(&size) = sizes.get(asset) {
            return size;
        }
        let size = self.source.as_deref().and_then(|source| {
            // The source reads whole files: no header-only read is offered.
            let bytes = source.read(asset, cs_profile::MAX_FILE_BYTES).ok()?;
            let info = cs_formats::texture::read(&bytes).ok()?.info();
            Some([info.width, info.height])
        });
        sizes.insert(asset.to_owned(), size);
        size
    }

    /// Forgets every size read, so the next lookup of each reads its texture again (a UI reload).
    #[cfg(feature = "dev")]
    pub(crate) fn clear(&self) {
        self.sizes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }
}

/// Sizes known in advance; nothing else is read.
impl<const N: usize> From<[(String, [u32; 2]); N]> for ImageSizes {
    fn from(sizes: [(String, [u32; 2]); N]) -> Self {
        Self {
            source: None,
            sizes: Mutex::new(sizes.into_iter().map(|(id, size)| (id, Some(size))).collect()),
        }
    }
}

impl std::fmt::Debug for ImageSizes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let sizes = self
            .sizes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f.debug_struct("ImageSizes")
            .field("source", &self.source.is_some())
            .field("sizes", &*sizes)
            .finish()
    }
}

/// The layout IDs of the windows the client opens, by the set that holds what the asset manager loads for them
/// (ENG-063). A layout may be named by windows of more than one group.
struct WindowLayoutIds {
    front_end: BTreeSet<String>,
    session: BTreeSet<String>,
    world: BTreeSet<String>,
}

/// Whether a node of the layout is marked `always` (LAY-002): such a layout is the session set's (ENG-063).
fn marked_always(node: &layout::LayoutNode) -> bool {
    node.resident == layout::Residency::Always || node.children.iter().any(marked_always)
}

fn window_layout_assets(window: &layout::registry::Window) -> Vec<&str> {
    let mut ids = match &window.layout {
        Some(WindowLayout::Shared(id)) => vec![id.as_str()],
        Some(WindowLayout::ByNation(layouts)) => layouts.values().map(String::as_str).collect(),
        None => Vec::new(),
    };
    if let Placement::ByWidth(variants) = &window.place {
        ids.extend(variants.iter().map(|row| row.layout.as_str()));
    }
    ids
}

/// The package table `name` wherever the client holds it: `tables`, else the creation tables `profile` keeps (GST-113).
/// [`FrontContent::load`] leaves the creation tables (`nations`, `races`, `classes` and the rest) out of `tables`, so a
/// read of one from `tables` alone finds nothing with a loaded package.
pub fn held_table<'a>(
    tables: &'a BTreeMap<String, cs_formats::table::Table>,
    profile: &'a Profile,
    name: &str,
) -> Option<&'a cs_formats::table::Table> {
    tables
        .get(name)
        .or_else(|| profile.front_data().creation.table(name))
}

impl FrontContent {
    /// The package table `name` wherever the content holds it ([`held_table`]).
    pub fn table(&self, name: &str) -> Option<&cs_formats::table::Table> {
        held_table(&self.tables, &self.profile, name)
    }

    /// Installs the client rule sandbox from the mounted runtime profile.
    pub fn set_skill_rule_host(&mut self, rules: Option<Arc<Mutex<cs_script::ScriptHost>>>) {
        self.rules = rules;
    }

    pub(super) fn load_strings(
        profile: &Profile,
        source: &dyn ProfileSource,
    ) -> Result<Arc<Catalog>, ContentError> {
        let strings = |error: Error| ContentError::Strings(error);
        let default_language = fonts::default_language(profile).to_owned();
        let ids = source.list("strings/").map_err(|error| strings(error.into()))?;
        let mut catalog = Catalog::new(&default_language).map_err(|error| strings(error.into()))?;
        for id in &ids {
            let Some(path) = id.strip_prefix("strings/") else {
                continue;
            };
            let Some((language, file)) = path.split_once('/') else {
                continue;
            };
            if file.contains('/') {
                continue;
            }
            if file.ends_with(".csstr") {
                let bytes = source
                    .read(id, strings::MAX_FILE_BYTES)
                    .map_err(|error| strings(error.into()))?;
                catalog.insert(id, bytes).map_err(|error| strings(error.into()))?;
            } else if let Some(namespace) = file.strip_suffix(".toml") {
                // Loose packages may carry STR-003 sources. A compiled namespace wins when both exist.
                let compiled =
                    strings::asset_path(language, namespace).map_err(|error| strings(error.into()))?;
                if ids.binary_search(&compiled).is_ok() {
                    continue;
                }
                let bytes = source
                    .read(id, strings::MAX_FILE_BYTES)
                    .map_err(|error| strings(error.into()))?;
                let table = strings::parse_source(language, namespace, &bytes)
                    .map_err(|error| strings(error.into()))?;
                let compiled_bytes = strings::write(&table).map_err(|error| strings(error.into()))?;
                catalog
                    .insert(&compiled, compiled_bytes)
                    .map_err(|error| strings(error.into()))?;
            }
        }
        if catalog.languages().next().is_some() && !catalog.languages().any(|lang| lang == default_language) {
            return Err(strings(
                format!("missing default strings language {default_language}").into(),
            ));
        }

        Ok(Arc::new(catalog))
    }

    /// The layouts of the windows the client opens (ENG-063): those of the front-end windows, which only front-end
    /// screens open; those of the session windows, which a front-end screen and the world can both open (message
    /// boxes, the cursor, the settings windows, the end screen) or which the loading screen shows; and those of the
    /// world windows, the HUD's and the windows the world opens, which only the world shows.
    fn window_layout_ids(&self) -> WindowLayoutIds {
        let registry = &self.profile.front_data().windows;
        let mut front_end: BTreeSet<_> = [
            "splash",
            "login",
            "world_entry",
            "nation_select",
            "nation_confirm",
            "character_select",
            "character_create",
            "rename",
        ]
        .into_iter()
        .collect();
        if let Some(splash) = self.profile.structured_file(front::SPLASH_FILE)
            && let Some(name) = splash.get("window").and_then(toml::Value::as_str)
        {
            front_end.insert(name);
        }
        // UIS-040 (Q-2027): the tooltip layout is the one registered as `tooltip`; every control's tooltip draws from
        // it, on front-end screens and in the world alike.
        let mut session: BTreeSet<_> = ["loading", "end_screen", "message_box", "cursor", "tooltip"]
            .into_iter()
            .collect();
        session.extend(LoadingWindow::variants(&self.profile).filter_map(|row| row.get("window")?.as_str()));
        if let Some(windows) = self
            .profile
            .settings()
            .and_then(|settings| settings.document.get("window"))
            .and_then(toml::Value::as_array)
        {
            session.extend(windows.iter().filter_map(|window| window.get("name")?.as_str()));
        }
        let mut world: BTreeSet<_> = [
            "exit_menu",
            "helper",
            // The template the helper's quest rows copy their track boxes from; it is never shown (NQP-048).
            "check_button",
            crate::front::skill_window_runtime::RESET_BILL,
        ]
        .into_iter()
        .collect();
        world.extend(
            cs_profile::engine::hud::WindowRole::ALL
                .iter()
                .map(|role| role.name()),
        );
        let item_layouts =
            cs_profile::engine::items_ui::layouts::Layouts::new(&self.profile, |name| self.tables.get(name));
        world.extend(item_layouts.windows());
        world.extend(crate::m10::window_names(registry));
        world.extend(crate::m11::window_names(&self.profile));
        for name in crate::m12::window_names() {
            world.insert(name);
        }
        world.extend(crate::m13::window_names(&self.profile));
        world.extend(
            self.profile
                .str("wkc.timer.anchor")
                .and_then(|path| path.split_once('/').map(|(window, _)| window)),
        );
        let item_rows = cs_profile::engine::items_ui::Rows::from_profile(&self.profile);
        world.extend(item_rows.status_tabs.iter().map(|tab| tab.window.as_str()));
        let destinations = crate::hud::window_destinations(&self.profile);
        world.extend(destinations.iter().map(String::as_str));
        world.remove("preview_tabs");
        let layouts = |names: &BTreeSet<&str>| -> BTreeSet<String> {
            names
                .iter()
                .filter_map(|name| registry.get(*name))
                .flat_map(window_layout_assets)
                .map(str::to_owned)
                .collect()
        };
        let front_end_ids = layouts(&front_end);
        let session_ids = layouts(&session);
        let mut world_ids = layouts(&world);
        if registry.contains_key("preview") {
            world_ids.extend(self.profile.str("ixc.preview.tab_layout").map(str::to_owned));
        }
        WindowLayoutIds {
            front_end: front_end_ids,
            session: session_ids,
            world: world_ids,
        }
    }

    /// The layouts only world windows name (ENG-063): the world set's, whose sounds are held while the client is in
    /// the world (FrontRuntime::hold_layout_sounds).
    pub(super) fn world_window_layouts(&self) -> BTreeSet<String> {
        let WindowLayoutIds {
            front_end,
            session,
            mut world,
        } = self.window_layout_ids();
        world.retain(|id| !front_end.contains(id) && !session.contains(id));
        world
    }

    /// The loaded layouts only front-end windows name (ENG-063): the front-end set's, whose sounds are held while a
    /// front-end screen is active, released when the client enters the world and requested again on return to
    /// character select (FrontRuntime::hold_layout_sounds). A layout a session or world window also names, or one
    /// marked `always` (a node with `resident = "always"`, LAY-002), is the session set's instead.
    pub(super) fn front_end_window_layouts(&self) -> BTreeSet<String> {
        let WindowLayoutIds {
            mut front_end,
            session,
            world,
        } = self.window_layout_ids();
        front_end.retain(|id| {
            !session.contains(id)
                && !world.contains(id)
                && self
                    .layouts
                    .get(id)
                    .is_some_and(|layout| !marked_always(&layout.root))
        });
        front_end
    }

    pub(super) fn load_layouts(
        &self,
        source: &dyn ProfileSource,
    ) -> Result<BTreeMap<String, Layout>, ContentError> {
        let data = |error: Error| ContentError::Data(error);
        let ids = self.window_layout_ids();
        let mut layouts = BTreeMap::new();
        for id in ids.front_end.union(&ids.session).chain(&ids.world) {
            let bytes = match source.read(id, cs_profile::MAX_FILE_BYTES) {
                Ok(bytes) => bytes,
                Err(cs_profile::SourceError::NotFound(_)) => continue,
                Err(error) => return Err(data(error.into())),
            };
            let layout = layout::read(&bytes).map_err(|error| data(format!("{id}: {error}").into()))?;
            layouts.insert(id.to_owned(), layout);
        }
        Ok(layouts)
    }

    /// All textures required by any loading window, including variant picture replacements.
    pub fn loading_texture_requests(&self) -> BTreeSet<&str> {
        let variants = LoadingWindow::variants(&self.profile);
        let layouts = std::iter::once("loading")
            .chain(variants.clone().filter_map(|row| row.get("window")?.as_str()))
            .filter_map(|name| self.profile.front_data().windows.get(name))
            .flat_map(window_layout_assets);
        layouts
            .flat_map(|asset| self.layout_textures(asset))
            .chain(
                variants
                    .flat_map(LoadingWindow::picture_rows)
                    .map(|(_, asset)| asset),
            )
            .collect()
    }

    /// ENG-067 (Q-2279): the textures the images of the registry window `name` name in its layouts, each nation's and
    /// width variant's included.
    pub(super) fn window_textures(&self, name: &str) -> Vec<&str> {
        self.profile
            .front_data()
            .windows
            .get(name)
            .map(window_layout_assets)
            .unwrap_or_default()
            .into_iter()
            .flat_map(|asset| self.layout_textures(asset))
            .collect()
    }

    pub(super) fn layout_textures(&self, asset: &str) -> impl Iterator<Item = &str> {
        let mut nodes = self
            .layouts
            .get(asset)
            .map(|layout| &layout.root)
            .into_iter()
            .collect::<Vec<_>>();
        std::iter::from_fn(move || {
            nodes.pop().inspect(|node| {
                nodes.extend(&node.children);
            })
        })
        .filter_map(|node| match &node.kind {
            layout::NodeKind::Image { texture, .. } => texture.as_deref(),
            _ => None,
        })
    }

    /// [`Self::load`], keeping `source` to read each authored texture's size from on its first swap (LAY-022,
    /// Q-1942). Content from [`Self::load`] alone knows no authored sizes.
    pub fn load_shared(profile: Profile, source: SharedSource) -> Result<Self, ContentError> {
        let mut content = Self::load(profile, source.as_ref())?;
        content.image_sizes = Arc::new(ImageSizes::new(source));
        Ok(content)
    }

    pub fn load(profile: Profile, source: &dyn ProfileSource) -> Result<Self, ContentError> {
        let data = |error: Error| ContentError::Data(error);
        let strings = |error: Error| ContentError::Strings(error);
        let mut content = Self::empty(profile).map_err(|error| strings(error.into()))?;
        use cs_profile::engine::{engine_tables, items::ItemProfile, profile_schema};
        let tables = engine_tables().map_err(|err| data(Box::new(err)))?;
        let authored_items_or_rules = content.profile.manifest().is_some_and(|manifest| {
            !manifest.parts.rules.is_empty()
                || manifest
                    .parts
                    .values
                    .iter()
                    .any(|group| group == cs_profile::engine::items::ITEMS)
        });
        let items = if authored_items_or_rules {
            let schema = profile_schema().map_err(|err| data(Box::new(err)))?;
            load_item_profile(source, &schema, &tables)
        } else {
            ItemProfile::from_profile(content.profile.clone(), &tables)
                .map(|items| (items, None))
                .map_err(Into::into)
        };
        let (items, rules) = items.map_err(data)?;
        content.item_profile = Some(items);
        content.rules = rules.map(|host| Arc::new(Mutex::new(host)));
        content.strings = Self::load_strings(&content.profile, source)?;
        for id in source.list("tables/").map_err(|error| data(error.into()))? {
            let Some(name) = id
                .strip_prefix("tables/")
                .and_then(|id| id.strip_suffix(".cstbl"))
            else {
                continue;
            };
            // World movement, dressing and skills also need these creation tables at runtime.
            if matches!(name, "forms" | cs_profile::engine::server::STATS)
                || content.profile.front_data().creation.table(name).is_none()
            {
                let table = content
                    .profile
                    .tables()
                    .open_from(source, name)
                    .map_err(|error| data(error.into()))?;
                content.tables.insert(name.to_owned(), table);
            }
        }

        if !authored_items_or_rules && content.tables.contains_key(cs_profile::engine::items::ITEMS) {
            use cs_profile::engine::{engine_tables, profile_schema};
            let schema = profile_schema().map_err(|err| data(Box::new(err)))?;
            let tables = engine_tables().map_err(|err| data(Box::new(err)))?;
            let (items, rules) = load_item_profile(source, &schema, &tables).map_err(data)?;
            content.rules = rules.map(|host| Arc::new(Mutex::new(host)));
            content.item_profile = Some(items);
        }
        content.name_filter = fonts::name_filter(
            &content.profile,
            content.tables.get(fonts::NAME_FILTER),
            content.tables.get(fonts::CHAT_FILTER),
        );
        content.layouts = content.load_layouts(source)?;
        content.world_layouts = content.world_window_layouts();
        content.front_end_layouts = content.front_end_window_layouts();
        let registry = &content.profile.front_data().windows;
        content.cloak_palettes = crate::m12::cloak_palette::load(&content, source);
        if registry.contains_key("preview")
            && content.tables.contains_key(cs_profile::engine::looks::LOOKS)
            && let Some(items) = &content.item_profile
        {
            content.item_preview_catalog = Some(Box::new(
                crate::items::preview::Catalog::load(
                    &content.profile,
                    items.clone(),
                    source,
                    content.rules.as_ref(),
                )
                .map_err(data)?,
            ));
        }
        content.load_fonts(source)?;
        super::screens::splash::load_front_audio(&mut content, source).map_err(|error| data(error.into()))?;
        Ok(content)
    }

    /// The font roles and the font assets they name (STR-026), read from `source`; each font is checked before any
    /// replaces the ones held, so a failure keeps them all (ENG-085).
    pub fn load_fonts(&mut self, source: &dyn ProfileSource) -> Result<(), ContentError> {
        let data = |error: Error| ContentError::Data(error);
        let roles = fonts::load_roles(source).map_err(|error| data(error.into()))?;
        let default_face = if roles.role("ui").is_none() {
            source
                .list("")
                .map_err(|error| data(error.into()))?
                .into_iter()
                .find(|id| {
                    source.asset_kind(id).map_or_else(
                        || {
                            id.ends_with(".ttf")
                                || id.ends_with(".otf")
                                || id.ends_with(".ttc")
                                || id.ends_with(".otc")
                        },
                        |kind| kind == cs_pack_core::AssetKind::Font,
                    )
                })
        } else {
            None
        };
        let font_ids = roles
            .roles
            .values()
            .flat_map(|role| role.faces())
            .map(|face| face.asset.as_str())
            .chain(default_face.as_deref())
            .collect::<BTreeSet<_>>();
        use cs_engine::sets::{FrontNeed, FrontSet};
        let mut fonts = cs_engine::sets::FrontSets::default();
        let set = FrontNeed::Font.policy().0.unwrap_or(FrontSet::Session);
        for id in font_ids {
            let bytes = source
                .read(id, 64 * 1024 * 1024)
                .map_err(|error| data(error.into()))?;
            let info = font::validate(&bytes).map_err(|error| data(format!("{id}: {error}").into()))?;
            for face in roles
                .roles
                .values()
                .flat_map(|role| role.faces())
                .filter(|face| face.asset == id)
            {
                if u32::from(face.index) >= info.faces {
                    return Err(data(
                        format!("{id}: font face index {} is out of range", face.index).into(),
                    ));
                }
            }
            fonts.hold(
                set,
                id.parse().map_err(|error| data(Box::new(error)))?,
                Arc::from(bytes),
            );
        }
        self.fonts = fonts;
        self.font_roles = roles;
        self.default_face = default_face;
        Ok(())
    }

    pub fn empty(profile: Profile) -> Result<Self, strings::LanguageError> {
        Ok(Self {
            name_filter: fonts::NameFilter::default(),
            strings: Arc::new(Catalog::new(fonts::default_language(&profile))?),
            font_roles: Default::default(),
            default_face: None,
            capture_raster: None,
            profile,
            item_profile: None,
            rules: None,
            layouts: BTreeMap::new(),
            world_layouts: BTreeSet::new(),
            front_end_layouts: BTreeSet::new(),
            cloak_palettes: BTreeMap::new(),
            image_sizes: Arc::default(),
            item_preview_catalog: None,
            tables: BTreeMap::new(),
            fonts: Default::default(),
            front_audio: BTreeMap::new(),
        })
    }

    pub fn item_preview_catalog(&self) -> Option<&crate::items::preview::Catalog> {
        self.item_preview_catalog.as_deref()
    }

    /// The authored `slots` of an item number (REF-018). The number resolves through the profile's
    /// variant divisor and missing-variant policy (ITM-001, ITM-002); an unknown item has none.
    pub fn item_slots(&self, item: u32) -> Vec<u8> {
        use cs_formats::table::Value;
        use cs_profile::engine::items::{ITEM_VARIANTS, ITEMS, MISSING_VARIANT, VARIANT_DIVISOR};
        let Some(items) = self.tables.get(ITEMS) else {
            return Vec::new();
        };
        let divisor = self
            .profile
            .int(VARIANT_DIVISOR)
            .and_then(|divisor| u32::try_from(divisor).ok())
            .unwrap_or_default();
        let uses_base = self.profile.str(MISSING_VARIANT) == Some("base");
        let Some(Value::List(values)) =
            cs_world::items::resolve_rows(items, self.tables.get(ITEM_VARIANTS), divisor, uses_base, item)
                .and_then(|rows| rows.base.get("slots"))
        else {
            return Vec::new();
        };
        values
            .into_iter()
            .filter_map(|value| match value {
                Value::UInt(slot) => u8::try_from(slot).ok(),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn entity_name<'a>(
        &'a self,
        language: &'a str,
        entity: &'a cs_world::entities::Entity,
    ) -> std::borrow::Cow<'a, str> {
        crate::hud::Text {
            profile: &self.profile,
            catalog: &self.strings,
            language,
        }
        .entity_name(entity, self.tables.get(cs_profile::engine::npcs::NPC_TEMPLATES))
    }

    pub fn format<'a>(&self, language: &str, id: &str, args: &[(&str, FormatValue<'a>)]) -> String {
        crate::hud::arguments::check_kinds(id, args);
        let resolved = self.strings.resolve(language, id);
        Formatter::new(resolved.language).format(&resolved.text, |name| {
            args.iter()
                .find_map(|(key, value)| (*key == name).then_some(*value))
        })
    }
}

/// Screen control roles (GST-012). A role whose path does not resolve is inert and logged once per role per
/// window (Q-1662) unless its mark leaves it unreported (`front::screen_role_mark`, the marks LAY-060 lists).
#[derive(Debug, Default)]
pub struct ControlRoles {
    warned: HashSet<(String, String)>,
}

impl ControlRoles {
    /// `holds` answers a role's GST-041 condition: while it holds the role is required, otherwise it is treated
    /// as *(optional)* and a missing control is not reported (Q-1662). A role marked *(optional)* is never
    /// reported (GST-012, Q-1535).
    pub fn resolve(
        &mut self,
        profile: &Profile,
        window: &str,
        tree: &UiTree,
        role: &str,
        holds: impl FnOnce(front::RoleCondition) -> bool,
    ) -> Option<NodeId> {
        self.resolve_reporting(profile, window, tree, role, holds, |window, role, path| {
            tracing::warn!(window, role, path, "front-end control path did not resolve");
        })
    }

    /// The control `role`'s path (GST-012) finds in `tree`, with no report when it finds none.
    pub fn find(profile: &Profile, window: &str, tree: &UiTree, role: &str) -> Option<NodeId> {
        let root = tree.root()?;
        let path = front::screen_path(profile, window, role)?;
        if path.is_empty() {
            return None;
        }
        tree.find_from(root, path.split('/'))
    }

    fn resolve_reporting(
        &mut self,
        profile: &Profile,
        window: &str,
        tree: &UiTree,
        role: &str,
        holds: impl FnOnce(front::RoleCondition) -> bool,
        warn: impl FnOnce(&str, &str, &str),
    ) -> Option<NodeId> {
        // GST-010: a window with no registry entry or no layout is empty and its features are inert. LAY-030 warns
        // per layout, so an empty window reports none of its roles.
        tree.root()?;
        let path = front::screen_path(profile, window, role)?;
        if path.is_empty() {
            return None;
        }
        let node = Self::find(profile, window, tree, role);
        if node.is_none()
            && front::screen_role_mark(window, role).reported(holds)
            && !front::screen_role_unused(profile, window, role)
            && self.warned.insert((window.to_owned(), role.to_owned()))
        {
            warn(window, role, &path);
        }
        node
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostedBox {
    pub role: String,
    pub text_id: String,
    pub title_id: Option<String>,
    pub text: String,
    pub title: Option<String>,
    pub style: front::MessageStyle,
    pub behaviour: front::MessageBehaviour,
}

impl PostedBox {
    pub fn resolve<'a>(
        content: &FrontContent,
        language: &str,
        role: &str,
        args: &[(&str, FormatValue<'a>)],
        on_login: bool,
    ) -> Option<Self> {
        let definition = front::message_role(role)?;
        if definition.style == front::MessageStyle::RenameWindow {
            return None;
        }
        let (text_id, title) = front::message_ids(&content.profile, role)?;
        let text = content.format(language, &text_id, args);
        let behaviour = match definition.behaviour {
            front::MessageBehaviour::Disconnect if on_login => front::MessageBehaviour::None,
            front::MessageBehaviour::Disconnect => front::MessageBehaviour::Quit,
            behaviour => behaviour,
        };
        Some(Self {
            role: role.into(),
            text_id,
            title_id: title.map(str::to_owned),
            title: title.map(|id| content.format(language, id, args)),
            text,
            style: definition.style,
            behaviour,
        })
    }

    pub fn accepts(&self, answer: BoxAnswer) -> bool {
        use front::MessageStyle::*;
        matches!(
            (self.style, answer),
            (Ok, BoxAnswer::Ok)
                | (Cancel, BoxAnswer::Cancel)
                | (OkCancel, BoxAnswer::Ok | BoxAnswer::Cancel)
                | (
                    YesNo | YesNoEntry,
                    BoxAnswer::Yes | BoxAnswer::No | BoxAnswer::Cancel
                )
        )
    }

    pub fn request(&self) -> BoxRequest {
        use front::MessageStyle::*;
        BoxRequest {
            role: self.role.clone(),
            text: self.text.clone(),
            title: self.title.clone(),
            style: match self.style {
                Ok => BoxStyle::Ok,
                Cancel => BoxStyle::Cancel,
                YesNo | YesNoEntry => BoxStyle::YesNo,
                OkCancel => BoxStyle::OkCancel,
                Wait | RenameWindow => BoxStyle::None,
            },
            prompt: self.style == YesNoEntry,
            ignore_keys: false,
        }
    }
}

/// The loading window choice is resolved once, on entering Start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadingWindow {
    pub name: String,
    pub pictures: BTreeMap<String, String>,
}

impl LoadingWindow {
    pub fn choose(profile: &Profile, zone: u16, nation: Option<u8>, winner: u8, war_open: bool) -> Self {
        Self::choose_with_wars(profile, zone, nation, (winner, war_open), |_| (0, false))
    }

    fn variants(profile: &Profile) -> impl Iterator<Item = &toml::Value> + Clone {
        profile
            .structured_file(front::LOADING_FILE)
            .and_then(|doc| doc.get("variants"))
            .and_then(toml::Value::as_array)
            .into_iter()
            .flatten()
    }

    fn picture_rows(row: &toml::Value) -> impl Iterator<Item = (&String, &str)> {
        row.get("pictures")
            .and_then(toml::Value::as_table)
            .into_iter()
            .flatten()
            .filter_map(|(path, asset)| Some((path, asset.as_str()?)))
    }

    pub(crate) fn choose_with_wars(
        profile: &Profile,
        zone: u16,
        nation: Option<u8>,
        zone_war: (u8, bool),
        war: impl Fn(u16) -> (u8, bool),
    ) -> Self {
        let variant = Self::variants(profile).find(|row| {
            let (winner, war_open) = row
                .get("war")
                .and_then(toml::Value::as_integer)
                .and_then(|id| u16::try_from(id).ok())
                .map_or(zone_war, &war);
            row.get("zones")
                .and_then(toml::Value::as_array)
                .is_none_or(|zones| {
                    zones
                        .iter()
                        .any(|value| value.as_integer() == Some(i64::from(zone)))
                })
                && row
                    .get("winner")
                    .and_then(toml::Value::as_integer)
                    .is_none_or(|value| value == i64::from(winner))
                && match row.get("when").and_then(toml::Value::as_str) {
                    Some("war_open") => war_open,
                    Some("won") => winner != 0 && nation == Some(winner),
                    Some("lost") => winner != 0 && nation.is_some_and(|nation| nation != winner),
                    None => true,
                    _ => false,
                }
        });
        let name = variant
            .and_then(|row| row.get("window")?.as_str())
            .unwrap_or("loading")
            .into();
        let pictures = variant
            .into_iter()
            .flat_map(Self::picture_rows)
            .map(|(path, asset)| (path.clone(), asset.to_owned()))
            .collect();
        Self { name, pictures }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LoadingDisplay {
    pub window: LoadingWindow,
    pub phase: cs_engine::loading::LoadingPhase,
    pub fraction: f64,
    pub bar: f64,
    pub text: String,
    pub page: u64,
    pub count: u64,
}

impl LoadingDisplay {
    pub fn update(
        &mut self,
        content: &FrontContent,
        language: &str,
        phase: cs_engine::loading::LoadingPhase,
        fraction: f64,
        messages: u64,
    ) {
        use cs_engine::loading::LoadingPhase;
        use toml::Value;

        let new_phase = self.phase != phase;
        self.phase = phase;
        self.fraction = fraction;
        self.page = messages / 100 + 1;
        self.count = messages % 100 + 1;
        let rows = content
            .profile
            .structured_file(front::LOADING_FILE)
            .and_then(|doc| doc.get("phases"))
            .and_then(Value::as_array);
        let mut update_bar = None;
        let text = if let Some(rows) = rows {
            let Some(row) = rows
                .iter()
                .find(|row| row.get("phase").and_then(Value::as_str) == Some(phase.name()))
            else {
                return;
            };
            let number = |value: &Value| value.as_float().or_else(|| value.as_integer().map(|n| n as f64));
            match row.get("bar") {
                Some(Value::Array(range)) => {
                    if let [from, to] = range.as_slice()
                        && let (Some(from), Some(to)) = (number(from), number(to))
                    {
                        update_bar = Some(from + (to - from) * fraction);
                    }
                }
                Some(Value::String(key)) if key == "count" => update_bar = Some(self.count as f64),
                Some(value) if new_phase || self.text.is_empty() => update_bar = number(value),
                _ => {}
            }
            row.get("text").and_then(Value::as_str).map(str::to_owned)
        } else {
            update_bar = Some(100.0 * fraction);
            Some(format!("front.loading.{}", phase.name()))
        };
        if let Some(value) = update_bar {
            self.bar = value;
        }
        if let Some(text) = text {
            let args = if phase == LoadingPhase::WorldData {
                vec![
                    ("page", FormatValue::UInt(self.page)),
                    ("count", FormatValue::UInt(self.count)),
                ]
            } else {
                vec![("percent", FormatValue::UInt((fraction * 100.0).round() as u64))]
            };
            self.text = content.format(language, &text, &args);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod image_size_tests {
    use super::*;
    use cs_formats::texture::{
        self, ColorSpace, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape, WriteTexture,
    };
    use cs_profile::{
        MANIFEST_ID, MemorySource,
        engine::{engine_tables, profile_schema},
    };

    fn ktx2([width, height]: [u32; 2]) -> Vec<u8> {
        texture::write(&WriteTexture {
            info: TextureInfo {
                width,
                height,
                shape: TextureShape::D2,
                payload: Payload::Native(PixelFormat::Rgba8),
                color_space: ColorSpace::Srgb,
                color_primaries: 1,
                premultiplied_alpha: false,
                metadata: Default::default(),
            },
            supercompression: Supercompression::None,
            levels: &[&vec![0; (width * height * 4) as usize]],
            global_data: &[],
        })
        .unwrap()
    }

    /// A source that records each asset ID read from it; its assets can change under a shared handle.
    #[derive(Default)]
    struct Counting {
        assets: Mutex<MemorySource>,
        reads: Mutex<Vec<String>>,
    }

    impl Counting {
        fn reads_of(&self, id: &str) -> usize {
            self.reads
                .lock()
                .unwrap()
                .iter()
                .filter(|read| *read == id)
                .count()
        }

        fn insert(&self, id: &str, bytes: Vec<u8>) {
            self.assets.lock().unwrap().insert(id, bytes);
        }
    }

    impl ProfileSource for Counting {
        fn list(&self, prefix: &str) -> Result<Vec<String>, cs_profile::SourceError> {
            self.assets.lock().unwrap().list(prefix)
        }

        fn read(&self, id: &str, max_bytes: usize) -> Result<Vec<u8>, cs_profile::SourceError> {
            self.reads.lock().unwrap().push(id.to_owned());
            self.assets.lock().unwrap().read(id, max_bytes)
        }
    }

    /// The `loading` window, whose layout authors `tex/found.ktx2` (32 × 16) on the image `img_found`.
    fn one_window() -> Arc<Counting> {
        let assets = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=[]",
            )
            .with(layout::registry::ASSET_ID, "[loading]\nlayout='ui/one.cslayout'")
            .with(
                "ui/one.cslayout",
                "format=1\ndesign_size=[800,600]\n[root]\nid='root'\nkind='window'\nrect=[0,0,400,300]\n\
                 [[root.children]]\nid='img_found'\nkind='image'\nrect=[0,0,32,16]\ntexture='tex/found.ktx2'\n",
            )
            .with("tex/found.ktx2", ktx2([32, 16]));
        Arc::new(Counting {
            assets: Mutex::new(assets),
            reads: Mutex::default(),
        })
    }

    fn profile(source: &Counting) -> Profile {
        Profile::load(source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap()
    }

    fn content(source: &Arc<Counting>) -> FrontContent {
        FrontContent::load_shared(profile(source), Arc::clone(source) as _).unwrap()
    }

    /// LAY-022 (Q-1942): an authored texture's level-0 size comes from its header; a texture that is missing or does
    /// not read has none.
    #[test]
    fn q1942_image_sizes_come_from_the_authored_textures_headers() {
        let source = one_window();
        source.insert("tex/frame.ktx2", ktx2([8, 4]));
        source.insert("tex/broken.ktx2", b"not a texture".to_vec());
        let content = content(&source);
        for (id, size) in [
            ("tex/found.ktx2", Some([32, 16])),
            ("tex/frame.ktx2", Some([8, 4])),
            ("tex/missing.ktx2", None),
            ("tex/broken.ktx2", None),
        ] {
            assert_eq!(content.image_sizes.size_of(id), size, "{id}");
        }
    }

    /// LAY-022 (Q-1942): loading the content reads no texture for its size; the layout naming it is read.
    #[test]
    fn q1942_content_load_reads_no_texture_for_its_size() {
        let source = one_window();
        let content = content(&source);
        assert!(content.layouts.contains_key("ui/one.cslayout"));
        assert_eq!(source.reads_of("tex/found.ktx2"), 0);
    }

    /// LAY-022 (Q-1942): a texture is read for its size once; a second lookup, of a size or of a miss, is answered
    /// from what the first read.
    #[test]
    fn q1942_a_second_lookup_does_not_read_the_texture_again() {
        let source = one_window();
        let content = content(&source);
        for id in ["tex/found.ktx2", "tex/missing.ktx2"] {
            let first = content.image_sizes.size_of(id);
            assert_eq!(content.image_sizes.size_of(id), first, "{id}");
            assert_eq!(source.reads_of(id), 1, "{id}");
        }
        assert_eq!(content.image_sizes.size_of("tex/found.ktx2"), Some([32, 16]));
    }

    /// LAY-022 (Q-1942): a UI reload forgets the sizes read, so a texture changed since is read again on its next swap.
    #[cfg(feature = "dev")]
    #[test]
    fn q1942_a_ui_reload_reads_the_texture_sizes_again() {
        use crate::front::{FrontOptions, FrontRuntime, stub::StubConfig};

        let source = one_window();
        let profile = profile(&source);
        let mut front = FrontRuntime::new(
            FrontOptions::default(),
            profile,
            Ok(content(&source)),
            Box::new(StubConfig::default().into_port(4, "|").unwrap()),
        )
        .unwrap();
        assert_eq!(
            front.content.image_sizes.size_of("tex/found.ktx2"),
            Some([32, 16])
        );
        source.insert("tex/found.ktx2", ktx2([64, 128]));
        assert_eq!(
            front.content.image_sizes.size_of("tex/found.ktx2"),
            Some([32, 16])
        );
        front.reload_folder_ui(source.as_ref()).unwrap();
        assert_eq!(
            front.content.image_sizes.size_of("tex/found.ktx2"),
            Some([64, 128])
        );
        assert_eq!(source.reads_of("tex/found.ktx2"), 2);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod loading_war_tests {
    use super::*;
    use cs_profile::{
        MANIFEST_ID, MemorySource,
        engine::{engine_tables, profile_schema},
    };

    #[test]
    fn named_war_supplies_both_predicates_and_does_not_inherit_zone_state() {
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['war']",
            )
            .with(
                "profile/war.toml",
                "[[war]]\nid=99\nname='war.example'\nzones=[8]",
            )
            .with(
                "profile/ui/windows.toml",
                "[won]\n[lost]\n[open]\n[unknown]\n[zone]",
            )
            .with(
                front::LOADING_FILE,
                "
variants=[
    {window='won', war=99, winner=1, when='won'},
    {window='lost', war=99, winner=1, when='lost'},
    {window='open', war=99, when='war_open'},
    {window='unknown', war=99, winner=0},
    {window='zone', winner=1, when='won'},
]",
            );
        let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
        let choose = |nation, state| {
            LoadingWindow::choose_with_wars(&profile, 7, Some(nation), (1, true), |id| {
                assert_eq!(id, 99);
                state
            })
            .name
        };
        assert_eq!(choose(1, (1, false)), "won");
        assert_eq!(choose(2, (1, false)), "lost");
        assert_eq!(choose(1, (0, true)), "open");
        assert_eq!(choose(1, (0, false)), "unknown");
        assert_eq!(choose(1, (3, false)), "zone");
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod control_role_tests {
    use super::*;
    use cs_profile::engine::{engine_tables, front::RoleCondition, profile_schema};
    use cs_ui::placement::UiScale;

    fn profile() -> Profile {
        Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap())
    }

    /// A login window whose account panel has only `submit`.
    fn login_tree() -> UiTree {
        let layout = layout::read(
            b"format=1\ndesign_size=[100,100]\n[root]\nkind='window'\nrect=[0,0,100,100]\n\
              [[root.children]]\nkind='window'\nid='panel_account'\nrect=[0,0,50,50]\n\
              [[root.children.children]]\nkind='button'\nid='submit'\nrect=[0,0,10,10]\n",
        )
        .unwrap();
        UiTree::new(&layout.root, UiScale::default())
    }

    fn resolve(
        roles: &mut ControlRoles,
        window: &str,
        role: &str,
        holds: bool,
        warnings: &mut Vec<String>,
    ) -> Option<NodeId> {
        let tree = login_tree();
        roles.resolve_reporting(
            &profile(),
            window,
            &tree,
            role,
            |_| holds,
            |window, role, path| warnings.push(format!("{window} {role} {path}")),
        )
    }

    // GST-012, Q-1662: each unresolved role is logged once per window, not only the window's first one.
    #[test]
    fn q1662_gst_012_each_unresolved_role_is_logged_once_per_window() {
        let mut roles = ControlRoles::default();
        let mut warnings = Vec::new();
        for _ in 0..3 {
            for role in ["quit", "options", "submit"] {
                resolve(&mut roles, "login", role, true, &mut warnings);
            }
        }
        assert!(resolve(&mut roles, "login", "submit", true, &mut warnings).is_some());
        assert_eq!(
            warnings,
            [
                "login quit panel_account/quit",
                "login options panel_account/options"
            ]
        );
    }

    // GST-012, Q-1535, Q-1670, LAY-060: the client reports by the marks the viewer lists. The group marks and the
    // gauge scan are left out without a report; of the group-name run only an absent first element is reported,
    // and the index where the scan stops is not.
    #[test]
    fn q1535_q1670_gst_012_roles_are_reported_by_their_screen_role_mark() {
        let mut roles = ControlRoles::default();
        let mut warnings = Vec::new();
        for role in ["group_mark_left.1", "group_mark_right.2"] {
            assert_eq!(resolve(&mut roles, "login", role, true, &mut warnings), None);
        }
        for role in ["gauge.1", "gauge.2"] {
            assert_eq!(
                resolve(&mut roles, "world_entry", role, true, &mut warnings),
                None
            );
        }
        assert!(warnings.is_empty(), "{warnings:?}");
        for role in ["group_name.1", "group_name.2", "group_name.5"] {
            resolve(&mut roles, "login", role, true, &mut warnings);
        }
        resolve(&mut roles, "world_entry", "name", true, &mut warnings);
        assert_eq!(
            warnings,
            [
                "login group_name.1 world_list/group_1",
                "world_entry name entry/name",
            ]
        );
    }

    // MAP-198A, GST-104A (Q-2132): a select bar without `start` is reported as before unless the profile sets
    // `front.select.select_or_create`; with it `start` is not required, and the bar's other roles still are.
    #[test]
    fn map_198a_gst_104a_q2132_start_is_not_required_with_select_or_create() {
        use cs_profile::{MANIFEST_ID, MemorySource, engine::front::FRONT_FILE};

        let bar = UiTree::new(
            &layout::read(b"format=1\ndesign_size=[100,100]\n[root]\nkind='window'\nrect=[0,0,100,100]\n")
                .unwrap()
                .root,
            UiScale::default(),
        );
        let with_key = |on: bool| {
            let source = MemorySource::new()
                .with(
                    MANIFEST_ID,
                    "name = 'test'\nversion = '1.0.0'\nprofile_api = '3.0'\n",
                )
                .with(FRONT_FILE, format!("[select]\nselect_or_create = {on}\n"));
            Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap()
        };
        for (on, expected) in [
            (
                false,
                vec!["character_select start start", "character_select create create"],
            ),
            (true, vec!["character_select create create"]),
        ] {
            let profile = with_key(on);
            let mut roles = ControlRoles::default();
            let mut warnings = Vec::new();
            for role in ["start", "create"] {
                let found = roles.resolve_reporting(
                    &profile,
                    "character_select",
                    &bar,
                    role,
                    |_| true,
                    |window, role, path| warnings.push(format!("{window} {role} {path}")),
                );
                assert_eq!(found, None);
            }
            assert_eq!(warnings, expected, "select_or_create = {on}");
        }
    }

    // GST-010, GST-012, LAY-030: a window without a layout is empty and inert; its roles are not reported.
    #[test]
    fn gst_010_an_empty_window_reports_none_of_its_roles() {
        let mut roles = ControlRoles::default();
        let mut warnings = Vec::new();
        let empty = UiTree::empty(UiScale::default());
        for role in ["info", "progress", "version"] {
            let found = roles.resolve_reporting(
                &profile(),
                "loading",
                &empty,
                role,
                |_| true,
                |window, role, path| warnings.push(format!("{window} {role} {path}")),
            );
            assert_eq!(found, None);
        }
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    // GST-012, GST-041, Q-1662: `homepage` and `register` are required only while their condition holds;
    // otherwise a missing one is left out without a report.
    #[test]
    fn q1662_gst_041_conditional_login_roles_are_required_only_while_their_condition_holds() {
        assert_eq!(
            front::screen_role_condition("login", "homepage"),
            Some(RoleCondition::Website)
        );
        assert_eq!(
            front::screen_role_condition("login", "register"),
            Some(RoleCondition::Registration)
        );
        assert_eq!(front::screen_role_condition("login", "quit"), None);

        let mut roles = ControlRoles::default();
        let mut warnings = Vec::new();
        for role in ["homepage", "register"] {
            assert_eq!(resolve(&mut roles, "login", role, false, &mut warnings), None);
        }
        assert!(warnings.is_empty(), "{warnings:?}");
        for role in ["homepage", "register"] {
            resolve(&mut roles, "login", role, true, &mut warnings);
        }
        assert_eq!(
            warnings,
            [
                "login homepage panel_account/homepage",
                "login register panel_account/register"
            ]
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod front_set_tests {
    use super::*;
    use cs_profile::{
        MANIFEST_ID, MemorySource,
        engine::{engine_tables, profile_schema},
    };

    /// ENG-063 (Q-1692): a layout only front-end windows name is the front-end set's; one a session window (a message
    /// box) or a world window also names, or one marked `always`, is not; the world set keeps the layouts only world
    /// windows name.
    #[test]
    fn eng_063_the_front_end_set_has_the_layouts_only_front_end_windows_name_and_none_marked_always() {
        let layout = |always: bool| {
            let resident = if always { "\nresident='always'" } else { "" };
            format!(
                "format=1\ndesign_size=[100,100]\n[root]\nkind='window'\nrect=[0,0,100,100]\n\
                 [[root.children]]\nkind='window'\nrect=[0,0,10,10]{resident}\n"
            )
        };
        let source = MemorySource::new()
            .with_deferred_references()
            .with(MANIFEST_ID, "name='test'\nversion='1.0.0'\nprofile_api='3.0'")
            .with(
                "profile/ui/windows.toml",
                "[login]\nlayout='ui/login.cslayout'\n\
                 [character_select]\nlayout='ui/select.cslayout'\n\
                 [message_box]\nlayout='ui/box.cslayout'\n\
                 [nation_select]\nlayout='ui/box.cslayout'\n\
                 [rename]\nlayout='ui/shared.cslayout'\n\
                 [exit_menu]\nlayout='ui/shared.cslayout'\n\
                 [helper]\nlayout='ui/helper.cslayout'\n",
            )
            .with("ui/login.cslayout", layout(false))
            .with("ui/select.cslayout", layout(true))
            .with("ui/box.cslayout", layout(false))
            .with("ui/shared.cslayout", layout(false))
            .with("ui/helper.cslayout", layout(false));
        let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
        let content = FrontContent::load(profile, &source).unwrap();
        assert_eq!(content.layouts.len(), 5);
        assert_eq!(
            content.front_end_layouts,
            BTreeSet::from(["ui/login.cslayout".to_owned()]),
            "a session window's, a world window's and an `always` layout are not the front-end set's"
        );
        assert_eq!(
            content.world_layouts,
            BTreeSet::from(["ui/helper.cslayout".to_owned()])
        );
    }

    /// UIS-040 (Q-2027): the layout registered as `tooltip` is loaded with the session's windows, so the window
    /// manager finds it for every control's tooltip, its background image and its string's font included.
    #[test]
    fn uis_040_q2027_the_layout_registered_as_tooltip_is_loaded_for_the_session() {
        let tooltip = "format=1\ndesign_size=[100,100]\n[root]\nkind='tooltip'\nrect=[0,0,40,20]\n\
             [[root.children]]\nkind='image'\ntexture='ui/tip.ktx2'\nuv=[0.0,0.0,4.0,2.0]\nrect=[0,0,40,20]\n\
             [[root.children]]\nkind='text'\nfont={role='ui',size=10,bold=true}\nrect=[0,0,40,20]\n";
        let source = MemorySource::new()
            .with_deferred_references()
            .with(MANIFEST_ID, "name='test'\nversion='1.0.0'\nprofile_api='3.0'")
            .with(
                "profile/ui/windows.toml",
                "[login]\nlayout='ui/login.cslayout'\n[tooltip]\nlayout='ui/tip.cslayout'\n",
            )
            .with(
                "ui/login.cslayout",
                "format=1\ndesign_size=[100,100]\n[root]\nkind='window'\nrect=[0,0,100,100]\n",
            )
            .with("ui/tip.cslayout", tooltip);
        let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
        let content = FrontContent::load(profile, &source).unwrap();
        let loaded = content
            .layouts
            .get("ui/tip.cslayout")
            .expect("the tooltip layout is loaded");
        assert!(matches!(loaded.root.kind, cs_formats::layout::NodeKind::Tooltip));
        assert!(
            !content.front_end_layouts.contains("ui/tip.cslayout")
                && !content.world_layouts.contains("ui/tip.cslayout"),
            "the tooltip's layout is the session's, held on front-end screens and in the world alike"
        );
    }
}
