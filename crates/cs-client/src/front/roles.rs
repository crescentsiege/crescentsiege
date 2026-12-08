//! Resolved front-end layouts, control roles and message text (GST-010 to GST-015).

use std::{
    collections::{BTreeMap, BTreeSet},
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
    tree::{MissingControls, UiTree},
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
    pub(crate) cloak_palettes: BTreeMap<String, crate::m12::cloak_palette::Palette>,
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

impl FrontContent {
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

    pub(super) fn load_layouts(
        &self,
        source: &dyn ProfileSource,
    ) -> Result<BTreeMap<String, Layout>, ContentError> {
        let data = |error: Error| ContentError::Data(error);
        let registry = &self.profile.front_data().windows;
        let mut names: BTreeSet<_> = [
            "splash",
            "login",
            "world_entry",
            "nation_select",
            "nation_confirm",
            "character_select",
            "character_create",
            "rename",
            "loading",
            "exit_menu",
            "end_screen",
            "message_box",
            "helper",
            "cursor",
            crate::front::skill_window_runtime::RESET_BILL,
        ]
        .into_iter()
        .collect();
        if let Some(splash) = self.profile.structured_file(front::SPLASH_FILE)
            && let Some(name) = splash.get("window").and_then(toml::Value::as_str)
        {
            names.insert(name);
        }
        names.extend(LoadingWindow::variants(&self.profile).filter_map(|row| row.get("window")?.as_str()));
        if let Some(windows) = self
            .profile
            .settings()
            .and_then(|settings| settings.document.get("window"))
            .and_then(toml::Value::as_array)
        {
            names.extend(windows.iter().filter_map(|window| window.get("name")?.as_str()));
        }
        names.extend(
            cs_profile::engine::hud::WindowRole::ALL
                .iter()
                .map(|role| role.name()),
        );
        let item_layouts =
            cs_profile::engine::items_ui::layouts::Layouts::new(&self.profile, |name| self.tables.get(name));
        names.extend(item_layouts.windows());
        names.extend(crate::m10::window_names(registry));
        names.extend(crate::m11::window_names(&self.profile));
        for name in crate::m12::window_names() {
            names.insert(name);
        }
        names.extend(crate::m13::window_names(&self.profile));
        names.extend(
            self.profile
                .str("wkc.timer.anchor")
                .and_then(|path| path.split_once('/').map(|(window, _)| window)),
        );
        let item_rows = cs_profile::engine::items_ui::Rows::from_profile(&self.profile);
        names.extend(item_rows.status_tabs.iter().map(|tab| tab.window.as_str()));
        let destinations = crate::hud::window_destinations(&self.profile);
        names.extend(destinations.iter().map(String::as_str));
        let mut ids = BTreeSet::new();
        if registry.contains_key("preview") {
            ids.extend(self.profile.str("ixc.preview.tab_layout"));
        }
        names.remove("preview_tabs");
        ids.extend(
            names
                .into_iter()
                .filter_map(|name| registry.get(name))
                .flat_map(window_layout_assets),
        );
        let mut layouts = BTreeMap::new();
        for id in ids {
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
        let registry = &content.profile.front_data().windows;
        content.cloak_palettes = crate::m12::cloak_palette::load(&content, source);
        if registry.contains_key("preview")
            && content.tables.contains_key(cs_profile::engine::looks::LOOKS)
            && let Some(items) = &content.item_profile
        {
            content.item_preview_catalog = Some(Box::new(
                crate::items::preview::Catalog::load(&content.profile, items.clone(), source)
                    .map_err(data)?,
            ));
        }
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
        let set = FrontNeed::Font.policy().0.unwrap_or(FrontSet::FrontEnd);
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
            content.fonts.hold(
                set,
                id.parse().map_err(|error| data(Box::new(error)))?,
                Arc::from(bytes),
            );
        }
        content.font_roles = roles;
        content.default_face = default_face;
        super::screens::splash::load_front_audio(&mut content, source).map_err(|error| data(error.into()))?;
        Ok(content)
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
            cloak_palettes: BTreeMap::new(),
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
        let resolved = self.strings.resolve(language, id);
        Formatter::new(resolved.language).format(&resolved.text, |name| {
            args.iter()
                .find_map(|(key, value)| (*key == name).then_some(*value))
        })
    }
}

#[derive(Debug, Default)]
pub struct ControlRoles {
    missing: MissingControls,
}

impl ControlRoles {
    pub fn resolve(&mut self, profile: &Profile, window: &str, tree: &UiTree, role: &str) -> Option<NodeId> {
        let path = front::screen_path(profile, window, role)?;
        self.missing.find(tree, window, &path, |window, path| {
            tracing::warn!(window, role, path, "front-end control path did not resolve");
        })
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
                "name='test'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['war']",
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
