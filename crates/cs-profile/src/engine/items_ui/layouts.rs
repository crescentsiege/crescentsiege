//! IWN-001 and IWN-002 control resolution shared by the client and LAY-060 authoring tools.

use std::collections::{BTreeMap, BTreeSet};

use cs_formats::{
    layout::{AreaKind, LayoutNode, NodeKind},
    table::{Table, Value},
};

use super::{AreaKind as AreaRow, CellRole, Rows, Service, WindowBindings, window_bindings};
use crate::{
    Profile,
    engine::{
        companion_tables::CURRENCIES,
        ui_bindings::{ExpandedBinding, Kind, Requirement, binding_mark},
    },
};

const INVENTORY: &[&str] = &[
    "area_char",
    "text_weight",
    "text_gold",
    "btn_gold",
    "btn_close",
    "area_samma",
    "img_Destroy_top",
    "img_Destroy_middle",
    "img_Destroy_bottom",
    "string_Destroy",
    "btn_Destroy_ok",
    "btn_Destroy_cancel",
    "btn_open_cos",
    "btn_close_cos",
    "base_cos",
    "base_bag",
    "string_Bag",
    "btn_bag_ok",
    "btn_bag_cancel",
    "img_hide",
];
const SERVICE: &[&str] = &[
    "text_gold",
    "btn_ok",
    "btn_cancel",
    "btn_review",
    "btn_conversation",
    "btn_close",
    "btn_start",
    "btn_stop",
    "edit_name",
    "str_label",
    "img_cover_01",
    "img_cover_02",
    "img_upgrade",
    "img_result",
    "text_prompt",
    "text_prompt_sub",
    "txt_final_name",
    "img_final_0",
    "img_final_1",
];

const WINDOWS: &[(&str, &[&str])] = &[
    ("inventory", INVENTORY),
    ("status", &["btn_close"]),
    ("status_page", &[]),
    ("item_info", &["mins"]),
    (
        "repair_tip",
        &[
            "string_title",
            "string_dur_max",
            "string_dur_current",
            "string_repairgold",
        ],
    ),
    (
        "count_dialog",
        &[
            "base_tradeedit",
            "edit_trade",
            "area_trade_icon",
            "String_PersonTradeEdit_Msg",
            "btn_ok",
            "btn_cancel",
        ],
    ),
    ("npc_menu", &["Text_Title", "btn_close"]),
    (
        "shop",
        &[
            "btn_close",
            "btn_page_up",
            "btn_page_down",
            "string_page",
            "string_item_name",
            "text_weight",
            "btn_gold",
        ],
    ),
    (
        "storage",
        &[
            "btn_close",
            "btn_page_up",
            "btn_page_down",
            "string_page",
            "string_wareitem_name",
            "string_item_name",
            "text_weight",
            "btn_gold_warehouse",
            "btn_gold",
        ],
    ),
    (
        "trade",
        &[
            "text_id_my",
            "text_id_other",
            "string_money_my",
            "string_money_other",
            "string_money_inv",
            "btn_gold",
            "btn_trade_my",
            "btn_trade_other",
            "btn_close",
        ],
    ),
    ("item_service", &[]),
    ("loot", &["text_money", "btn_close", "btn_take_all"]),
    ("hotkeys", &[]),
    ("durability", &["durability_check_base"]),
];

/// Profile declarations that determine which controls a window expects.
#[derive(Debug, Clone)]
pub struct Layouts {
    bindings: BTreeMap<String, WindowBindings>,
    rows: Rows,
    service_windows: BTreeMap<String, String>,
    service_previews: BTreeSet<String>,
    service_text: BTreeSet<String>,
    menu_windows: BTreeMap<String, BTreeMap<String, bool>>,
    worn_area: Option<(u8, String)>,
    bag_size: Option<u16>,
    currencies: Vec<u8>,
}

impl Layouts {
    pub fn new<'a>(profile: &Profile, mut table: impl FnMut(&str) -> Option<&'a Table>) -> Self {
        let mut layouts = Self {
            bindings: window_bindings(profile),
            rows: Rows::from_profile(profile),
            service_windows: BTreeMap::new(),
            service_previews: BTreeSet::new(),
            service_text: BTreeSet::new(),
            menu_windows: BTreeMap::new(),
            worn_area: Some((0, "worn".into())),
            bag_size: None,
            currencies: Vec::new(),
        };
        if let Some(table) = table("item_services") {
            for row in table.rows() {
                if let (Some(key), Some(window)) = (text(row.get("key")), text(row.get("window"))) {
                    layouts.service_windows.insert(key.into(), window.into());
                    if row.get("preview") == Some(Value::Bool(true)) {
                        layouts.service_previews.insert(window.into());
                    }
                    if matches!(text(row.get("text")), Some(mode) if mode != "none") {
                        layouts.service_text.insert(window.into());
                    }
                }
            }
        }
        if let Some(table) = table("npc_menus") {
            for row in table.rows() {
                if let Some(window) = text(row.get("window")) {
                    let controls = layouts.menu_windows.entry(window.into()).or_default();
                    if matches!(row.get("title"), Some(Value::Text(_))) {
                        controls.entry("Text_Title".into()).or_insert(true);
                    }
                    if let Some(Value::List(choices)) = row.get("choices") {
                        for choice in choices {
                            if let Some(fields) = choice.record_fields() {
                                controls.extend(fields.filter_map(|(name, value)| match (name, value) {
                                    ("control" | "label_control", Value::Str(control)) => {
                                        Some(((*control).into(), name == "label_control"))
                                    }
                                    _ => None,
                                }));
                            }
                        }
                    }
                }
            }
        }
        if let Some(table) = table("inventory_areas") {
            layouts.worn_area = None;
            for row in table.rows() {
                match text(row.get("kind")) {
                    Some("worn") => {
                        let id = uint(row.get("id")).and_then(|id| u8::try_from(id).ok());
                        if let (Some(id), Some(key)) = (id, text(row.get("key"))) {
                            layouts.worn_area = Some((id, key.into()));
                        }
                    }
                    Some("bag") if layouts.bag_size.is_none() => {
                        layouts.bag_size = uint(row.get("size")).and_then(|size| u16::try_from(size).ok());
                    }
                    _ => {}
                }
            }
        }
        if let Some(table) = table(CURRENCIES) {
            layouts.currencies.extend(
                table
                    .rows()
                    .filter_map(|row| u8::try_from(uint(row.get("id"))?).ok().filter(|id| *id != 0)),
            );
        }
        layouts
    }

    pub fn windows(&self) -> BTreeSet<&str> {
        WINDOWS
            .iter()
            .map(|(name, _)| *name)
            .chain(self.service_windows.values().map(String::as_str))
            .chain(self.menu_windows.keys().map(String::as_str))
            .collect()
    }

    pub(in crate::engine) fn familiar_service_bindings(
        &self,
    ) -> impl Iterator<Item = (String, Kind, Requirement)> + '_ {
        let window = "familiar_service";
        self.expected(window, &WindowBindings::default())
            .into_iter()
            .filter(|id| {
                self.bag_size.is_some() || !(id.starts_with("a_slot_") || id.starts_with("s_count_"))
            })
            .map(move |id| {
                let kind = self.expected_kind(window, &id);
                let mark = self.requirement(window, &id);
                (id, kind, mark)
            })
    }

    pub(in crate::engine) fn bag_size(&self) -> Option<u16> {
        self.bag_size
    }

    /// Resolve canonical controls and cells against one concrete layout variant.
    pub fn resolve(&self, window: &str, root: &LayoutNode) -> Bindings {
        let mut result = Bindings::default();
        let binding = self.bindings.get(window).cloned().unwrap_or_default();
        let search = search_groups(window, root, &binding);
        for id in self.expected(window, &binding) {
            let panel = match (window, id.as_str()) {
                ("inventory", "string_Bag" | "btn_bag_ok" | "btn_bag_cancel") => Some("base_bag"),
                (
                    "count_dialog",
                    "edit_trade" | "area_trade_icon" | "String_PersonTradeEdit_Msg" | "btn_ok" | "btn_cancel",
                ) => Some("base_tradeedit"),
                _ => None,
            };
            if self.service(window)
                && self.bag_size.is_none()
                && (id.starts_with("a_slot_") || id.starts_with("s_count_"))
            {
                continue;
            }
            let kind = self.expected_kind(window, &id);
            let requirement = self.requirement(window, &id);
            if binding.id(&id).is_empty() {
                continue;
            }
            if let Some(panel) = panel
                && let Some(local) = find_binding(root, &search, &binding, panel, |kind| {
                    matches!(kind, NodeKind::Window { .. })
                })
            {
                result.bind_local(root, &[local], &binding, panel, &id, (kind, requirement));
            } else if panel == Some("base_bag") {
                result.record(&id, &id, kind, requirement, None);
            } else {
                result.bind(root, &search, &binding, &id, (kind, requirement));
            }
        }
        if self.service(window) && self.bag_size.is_none() {
            for index in 0..32 {
                let id = format!("a_slot_{index}");
                if find_binding(root, &search, &binding, &id, |kind| Kind::Area.matches(kind)).is_none() {
                    if index == 0 {
                        result.bind(root, &search, &binding, &id, (Kind::Area, Requirement::Run));
                    }
                    break;
                }
                result.bind(root, &search, &binding, &id, (Kind::Area, Requirement::Run));
                result.bind(
                    root,
                    &search,
                    &binding,
                    &format!("s_count_{index}"),
                    (Kind::Text, Requirement::Required),
                );
            }
        }
        if window == "hotkeys" {
            self.hotkeys(root, &search, &binding, &mut result);
        }
        if !search.is_empty() {
            self.cells(window, root, &search, &binding, &mut result);
        }
        result
    }

    fn expected_kind(&self, window: &str, id: &str) -> Kind {
        let id = id.rsplit('/').next().unwrap_or(id).to_ascii_lowercase();
        let rows = &self.rows;
        if let Some(label) = self.menu_control(window, &id) {
            return if label { Kind::Text } else { Kind::Button };
        }
        if window == "status_page" {
            if rows
                .status_raise
                .iter()
                .any(|row| row.control.eq_ignore_ascii_case(&id))
            {
                return Kind::Button;
            }
            if rows
                .status_lines
                .iter()
                .any(|row| row.control.eq_ignore_ascii_case(&id))
                || rows
                    .status_titles
                    .iter()
                    .any(|row| row.control.eq_ignore_ascii_case(&id))
            {
                return Kind::Text;
            }
        }
        if (window == "status"
            && rows.status_tabs.iter().any(|row| {
                row.control.eq_ignore_ascii_case(&id)
                    || row
                        .active
                        .as_ref()
                        .is_some_and(|active| active.eq_ignore_ascii_case(&id))
            }))
            || (window == "inventory"
                && rows
                    .bag_buttons
                    .iter()
                    .any(|row| row.control.eq_ignore_ascii_case(&id)))
        {
            return Kind::Button;
        }
        if self.service(window)
            && rows.services.values().any(|row| {
                row.cells
                    .iter()
                    .any(|cell| cell.controls.iter().any(|name| name.eq_ignore_ascii_case(&id)))
                    || row
                        .result_controls()
                        .iter()
                        .any(|name| name.eq_ignore_ascii_case(&id))
            })
        {
            return Kind::Area;
        }
        match id.as_str() {
            "mins" | "durability_check_base" => Kind::Image,
            _ if window == "durability"
                && rows
                    .durability_parts
                    .iter()
                    .any(|row| row.control.eq_ignore_ascii_case(&id)) =>
            {
                Kind::Image
            }
            _ if id.starts_with("btn_") => Kind::Button,
            _ if id.starts_with("img_") => Kind::Image,
            _ if id.starts_with("base_") => Kind::Window,
            _ if id.starts_with("area_") || id.starts_with("a_slot_") => Kind::Area,
            _ if id.starts_with("edit_") => Kind::Entry,
            _ if ["text_", "string_", "str_", "txt_", "s_count_"]
                .iter()
                .any(|prefix| id.starts_with(prefix)) =>
            {
                Kind::Text
            }
            _ => Kind::Any,
        }
    }

    fn menu_control(&self, window: &str, id: &str) -> Option<bool> {
        self.menu_windows
            .get(window)?
            .iter()
            .find_map(|(name, &label)| name.eq_ignore_ascii_case(id).then_some(label))
    }

    fn requirement(&self, window: &str, id: &str) -> Requirement {
        match (window, id) {
            ("loot", "btn_close" | "btn_take_all") => return Requirement::Optional { rule: "MAP-417" },
            ("loot", "text_money") => return Requirement::Optional { rule: "IWN-095" },
            // A layout can put the count controls directly under the root.
            ("count_dialog", "base_tradeedit") => return Requirement::Optional { rule: "IWN-001" },
            _ => {}
        }
        // Menus with no title use their authored caption. A custom menu can
        // close through its choices or Escape.
        if (id == "Text_Title" || (id == "btn_close" && window != "npc_menu" && !self.service(window)))
            && self.menu_windows.contains_key(window)
            && self.menu_control(window, id).is_none()
        {
            return Requirement::Optional { rule: "IWN-061" };
        }
        // IWN-052 and IWN-053: tooltips draw their authored lines up to the configured limit.
        // IWN-089: skip absent service frames. IWN-001 and IWN-086: the authored copy
        // is bounded by the bag size when the inventory area table gives one.
        if window == "item_info" && id.starts_with("string_") {
            Requirement::Optional { rule: "IWN-052" }
        } else if self.service(window)
            && [
                "btn_cancel",
                "btn_conversation",
                "img_upgrade",
                "img_result",
                "img_cover_01",
                "img_cover_02",
            ]
            .contains(&id)
        {
            Requirement::Optional { rule: "IWN-001" }
        } else if self.service(window)
            && ["img_s_load_", "img_f_load_"]
                .iter()
                .any(|prefix| id.starts_with(prefix))
        {
            Requirement::Optional { rule: "IWN-089" }
        } else {
            Requirement::Required
        }
    }

    fn service(&self, window: &str) -> bool {
        matches!(window, "item_service" | "familiar_service")
            || self.service_windows.values().any(|name| name == window)
    }

    fn service_control(&self, window: &str, id: &str) -> bool {
        let services = self
            .service_windows
            .iter()
            .filter(|(_, name)| *name == window)
            .map(|(key, _)| self.rows.services.get(key));
        let profile_services = self
            .rows
            .services
            .iter()
            .filter(|(key, _)| window == "item_service" && !self.service_windows.contains_key(*key))
            .map(|(_, row)| Some(row));
        let mut services = services.chain(profile_services).peekable();
        match id.to_ascii_lowercase().as_str() {
            "btn_ok" => {
                services.peek().is_none() || services.any(|row| row.is_none_or(|row| row.roulette.is_empty()))
            }
            "btn_start" | "btn_stop" => services.flatten().any(|row| !row.roulette.is_empty()),
            "btn_review" => self.service_previews.contains(window),
            "text_prompt" | "text_prompt_sub" => services.flatten().any(|row| {
                row.prompts.idle.is_some() || row.prompts.staged.is_some() || row.prompts.rolling.is_some()
            }),
            "edit_name" | "str_label" => {
                self.service_text.contains(window) || services.flatten().any(|row| !row.text_when.is_empty())
            }
            "txt_final_name" | "img_final_0" | "img_final_1" => services.flatten().any(|row| row.final_name),
            _ => true,
        }
    }

    fn expected(&self, window: &str, binding: &WindowBindings) -> BTreeSet<String> {
        let mut ids: BTreeSet<_> = WINDOWS
            .iter()
            .filter(|(name, _)| *name == window)
            .flat_map(|(_, ids)| ids.iter().copied())
            .map(str::to_owned)
            .collect();
        let rows = &self.rows;
        match window {
            "inventory" => ids.extend(rows.bag_buttons.iter().map(|row| row.control.clone())),
            "status" => ids.extend(
                rows.status_tabs
                    .iter()
                    .flat_map(|row| std::iter::once(row.control.clone()).chain(row.active.clone())),
            ),
            "status_page" => {
                ids.extend(rows.status_lines.iter().map(|row| row.control.clone()));
                ids.extend(rows.status_titles.iter().map(|row| row.control.clone()));
                ids.extend(rows.status_raise.iter().map(|row| row.control.clone()));
            }
            "item_info" => ids.extend((0..40).map(|i| format!("string_{i}"))),
            "shop" => ids.extend(self.currencies.iter().map(|id| format!("img_currency_{id}"))),
            "durability" => ids.extend(rows.durability_parts.iter().map(|part| part.control.clone())),
            _ => {}
        }
        if let Some(controls) = self.menu_windows.get(window) {
            ids.extend(controls.keys().cloned());
            ids.extend(["Text_Title".into(), "btn_close".into()]);
        }
        if self.service(window) {
            ids.extend(
                SERVICE
                    .iter()
                    .filter(|id| self.service_control(window, id))
                    .map(|id| (*id).into()),
            );
            for index in 0..=18 {
                ids.extend([format!("img_s_load_{index}"), format!("img_f_load_{index}")]);
            }
            let mut has_rules = false;
            for (key, service) in &rows.services {
                if self
                    .service_windows
                    .get(key)
                    .map_or(window == "item_service", |name| name == window)
                {
                    has_rules = true;
                    ids.extend(service.cells.iter().flat_map(|row| row.controls.iter().cloned()));
                    ids.extend(service.result_controls().iter().cloned());
                }
            }
            if !has_rules
                || self
                    .service_windows
                    .iter()
                    .any(|(key, name)| name == window && !rows.services.contains_key(key))
            {
                ids.extend(Service::default().result_cells);
            }
            for i in 0..self.bag_size.unwrap_or(32) {
                ids.extend([format!("a_slot_{i}"), format!("s_count_{i}")]);
            }
        }
        let hotkey_locals: BTreeSet<_> = self
            .rows
            .hotkey_layouts
            .iter()
            .flat_map(|row| {
                row.slots
                    .iter()
                    .chain(&row.icons)
                    .chain(&row.names)
                    .chain(&row.counts)
                    .chain(std::iter::once(&row.page))
            })
            .collect();
        ids.extend(
            binding
                .ids
                .keys()
                .filter(|id| {
                    !((window == "hotkeys" && hotkey_locals.contains(id)) || id.parse::<u16>().is_ok())
                        && (!self.service(window) || self.service_control(window, id))
                })
                .cloned(),
        );
        ids
    }

    fn hotkeys(&self, root: &LayoutNode, search: &[Path], binding: &WindowBindings, result: &mut Bindings) {
        for row in &self.rows.hotkey_layouts {
            let local;
            let groups = if let Some(name) = &row.group {
                let Some(path) =
                    result.bind(root, search, binding, name, (Kind::Window, Requirement::Required))
                else {
                    continue;
                };
                local = [path];
                &local
            } else {
                search
            };
            for id in &row.slots {
                result.bind_local(
                    root,
                    groups,
                    binding,
                    row.group.as_deref().unwrap_or_default(),
                    id,
                    (Kind::Area, Requirement::Required),
                );
            }
            for id in &row.icons {
                result.bind_local(
                    root,
                    groups,
                    binding,
                    row.group.as_deref().unwrap_or_default(),
                    id,
                    (Kind::Image, Requirement::Required),
                );
            }
            for id in row
                .names
                .iter()
                .chain(&row.counts)
                .chain(std::iter::once(&row.page))
            {
                result.bind_local(
                    root,
                    groups,
                    binding,
                    row.group.as_deref().unwrap_or_default(),
                    id,
                    (Kind::Text, Requirement::Required),
                );
            }
        }
    }

    fn cells(
        &self,
        window: &str,
        root: &LayoutNode,
        groups: &[Path],
        binding: &WindowBindings,
        result: &mut Bindings,
    ) {
        let mut counts = CountPaths::default();
        let mut candidates = Vec::new();
        let mut stack = vec![(root, Path::new(), String::new())];
        while let Some((node, path, actual_path)) = stack.pop() {
            stack.extend(node.children.iter().enumerate().rev().map(|(i, child)| {
                let actual = if actual_path.is_empty() {
                    child.id.clone()
                } else {
                    format!("{actual_path}/{}", child.id)
                };
                (child, child_path(&path, i), actual)
            }));
            let Some(name) = canonical(binding, &actual_path, &node.id) else {
                continue;
            };
            let Some(number) = id_number(name) else { continue };
            match &node.kind {
                NodeKind::Area { area_kind } => {
                    let scoped = binding.search.is_none()
                        || path
                            .split_last()
                            .is_some_and(|(_, parent)| groups.iter().any(|group| group == parent))
                        || binding
                            .ids
                            .values()
                            .any(|id| id.contains('/') && id.eq_ignore_ascii_case(&actual_path));
                    if !scoped {
                        continue;
                    }
                    if let Some(cell) = self.cell_spec(window, area_kind, name, number) {
                        candidates.push((cell, name, &node.id, number, path));
                    }
                }
                NodeKind::Text(_) => counts.insert(name, number, path),
                _ => {}
            }
        }
        for (cell, name, actual, number, path) in candidates {
            let Some(index) = cell.index(number) else {
                result.record(name, name, Kind::Area, Requirement::Required, None);
                continue;
            };
            let count_number = offset(number, cell.count_offset);
            let count = path.split_last().and_then(|(_, parent)| {
                find_child(root, parent, actual, is_text)
                    .or_else(|| counts.get(parent, count_number?, cell.role == CellRole::Copy))
            });
            result.record(
                name,
                name,
                Kind::Area,
                Requirement::Optional { rule: "IWN-001" },
                Some(path.clone()),
            );
            let count_id = cell.count_id(count_number.unwrap_or(number));
            result.record(
                &count_id,
                &count_id,
                Kind::Text,
                Requirement::Required,
                count.clone(),
            );
            result.cells.push(Cell {
                role: cell.role,
                area: cell.area.into(),
                index,
                control: path,
                count,
            });
        }
    }

    fn cell_spec<'a>(
        &'a self,
        window: &str,
        kind: &AreaKind,
        name: &'a str,
        number: u16,
    ) -> Option<CellSpec<'a>> {
        let mut rows = self.rows.area_kinds.iter();
        if !rows
            .clone()
            .any(|row| row.window.is_empty() || row.window == window)
        {
            return fallback(name, self.service(window));
        }
        rows.find(|row| {
            &row.kind == kind
                && (row.window.is_empty() || row.window == window)
                && row.cells.as_ref().is_none_or(|cells| cells.contains(&number))
        })
        .map(|row| {
            let worn = self
                .worn_area
                .as_ref()
                .is_some_and(|(id, key)| matches_inventory_area(&row.area, *id, key));
            CellSpec::from_row(row, worn)
        })
    }
}

/// IWN-002 accepts an inventory area's decimal ID or its profile key.
pub fn matches_inventory_area(reference: &str, id: u8, key: &str) -> bool {
    reference == key || reference.parse::<u8>() == Ok(id)
}

fn text(value: Option<Value<'_>>) -> Option<&str> {
    match value? {
        Value::Str(text) | Value::Enum { name: text, .. } => Some(text),
        _ => None,
    }
}

fn uint(value: Option<Value<'_>>) -> Option<u64> {
    match value? {
        Value::UInt(value) => Some(value),
        Value::Int(value) => u64::try_from(value).ok(),
        _ => None,
    }
}

/// Child indices from the layout root. They distinguish siblings that share an ID.
pub type Path = Vec<usize>;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Bindings {
    pub controls: BTreeMap<String, Vec<Path>>,
    pub cells: Vec<Cell>,
    pub missing: BTreeSet<String>,
    pub(crate) expanded: Vec<ExpandedBinding<Path>>,
}

impl Bindings {
    fn bind(
        &mut self,
        root: &LayoutNode,
        groups: &[Path],
        binding: &WindowBindings,
        id: &str,
        expected: (Kind, Requirement),
    ) -> Option<Path> {
        self.bind_local(root, groups, binding, "", id, expected)
    }

    fn bind_local(
        &mut self,
        root: &LayoutNode,
        groups: &[Path],
        binding: &WindowBindings,
        panel: &str,
        id: &str,
        (kind, requirement): (Kind, Requirement),
    ) -> Option<Path> {
        let qualified = format!("{panel}/{id}");
        let lookup = if !panel.is_empty() && binding.has_id(&qualified) {
            &qualified
        } else {
            id
        };
        let requirement = binding_mark(lookup, requirement, &|key| {
            binding
                .ids
                .iter()
                .find(|(id, _)| id.eq_ignore_ascii_case(key))
                .map(|(_, value)| value.as_str())
        })?;
        let selected = find_binding(root, groups, binding, lookup, |node| kind.matches(node));
        if let Some(path) = &selected {
            let paths = self.controls.entry(id.into()).or_default();
            if !paths.contains(path) {
                paths.push(path.clone());
            }
        }
        let path = if panel.is_empty() { id } else { &qualified };
        self.record(id, path, kind, requirement, selected.clone());
        selected
    }

    fn record(&mut self, id: &str, path: &str, kind: Kind, requirement: Requirement, node: Option<Path>) {
        if requirement.is_error() && node.is_none() {
            self.missing.insert(id.into());
        }
        self.expanded.push(ExpandedBinding {
            path: path.to_owned(),
            kind,
            requirement,
            node,
            setting: None,
            wrong_kind: false,
        });
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    pub role: CellRole,
    pub area: String,
    pub index: u16,
    pub control: Path,
    pub count: Option<Path>,
}

struct CellSpec<'a> {
    role: CellRole,
    area: &'a str,
    offset: i32,
    slots: Option<&'a BTreeMap<String, u8>>,
    count_offset: i32,
}

impl<'a> CellSpec<'a> {
    fn from_row(row: &'a AreaRow, worn: bool) -> Self {
        Self {
            role: row.role,
            area: &row.area,
            offset: row.offset,
            slots: worn.then_some(&row.slots),
            count_offset: row.count_offset,
        }
    }

    fn index(&self, number: u16) -> Option<u16> {
        if let Some(slot) = self.slots.and_then(|slots| slots.get(&number.to_string())) {
            return Some(u16::from(*slot));
        }
        offset(number, self.offset)
    }

    fn count_id(&self, number: u16) -> String {
        if self.role == CellRole::Copy {
            format!("s_count_{number}")
        } else {
            number.to_string()
        }
    }
}

fn fallback(name: &str, service: bool) -> Option<CellSpec<'_>> {
    let (role, area) = if let Some(rest) = name.strip_prefix("inv_") {
        let (area, _) = rest.rsplit_once('_')?;
        (CellRole::Inv, area)
    } else if service && name.starts_with("a_slot_") {
        (CellRole::Copy, "")
    } else {
        let (prefix, _) = name.rsplit_once('_')?;
        let role = [
            CellRole::Shop,
            CellRole::Storage,
            CellRole::TradeOwn,
            CellRole::TradePartner,
            CellRole::Loot,
            CellRole::Service,
            CellRole::Copy,
            CellRole::Hotkey,
            CellRole::Stall,
            CellRole::Board,
            CellRole::Mall,
        ]
        .into_iter()
        .find(|role| role.name() == prefix)?;
        (role, "")
    };
    Some(CellSpec {
        role,
        area,
        offset: 0,
        slots: None,
        count_offset: 0,
    })
}

fn id_number(id: &str) -> Option<u16> {
    let start = id
        .as_bytes()
        .iter()
        .rposition(|byte| !byte.is_ascii_digit())
        .map_or(0, |i| i + 1);
    id.get(start..)?.parse().ok()
}

fn offset(number: u16, offset: i32) -> Option<u16> {
    u16::try_from(i32::from(number).checked_add(offset)?).ok()
}

fn canonical<'a>(binding: &'a WindowBindings, path: &str, id: &'a str) -> Option<&'a str> {
    if let Some((canonical, _)) = binding.ids.iter().find(|(key, actual)| {
        (key.contains('/') || actual.contains('/')) && actual.eq_ignore_ascii_case(path)
    }) {
        return canonical.rsplit('/').next();
    }
    if let Some((canonical, _)) = binding
        .ids
        .iter()
        .find(|(key, actual)| !key.contains('/') && actual.eq_ignore_ascii_case(id) && !actual.is_empty())
    {
        return Some(canonical);
    }
    (!binding.has_id(id) && !binding.has_id(path)).then_some(id)
}

fn is_area(kind: &NodeKind) -> bool {
    matches!(kind, NodeKind::Area { .. })
}
fn is_text(kind: &NodeKind) -> bool {
    matches!(kind, NodeKind::Text(_))
}

fn at<'a>(root: &'a LayoutNode, path: &[usize]) -> Option<&'a LayoutNode> {
    path.iter()
        .try_fold(root, |node, &index| node.children.get(index))
}

fn child_path(parent: &[usize], index: usize) -> Path {
    parent.iter().copied().chain([index]).collect()
}

#[derive(Default)]
struct CountPaths {
    local: BTreeMap<Path, BTreeMap<u16, Path>>,
    global: BTreeMap<u16, Path>,
    copy: BTreeMap<u16, Path>,
}

impl CountPaths {
    fn insert(&mut self, name: &str, number: u16, path: Path) {
        if let Some((_, parent)) = path.split_last() {
            self.local
                .entry(parent.to_vec())
                .or_default()
                .insert(number, path.clone());
            if name.eq_ignore_ascii_case(&format!("s_count_{number}")) {
                self.copy.insert(number, path.clone());
            }
            self.global.insert(number, path);
        }
    }

    fn get(&self, parent: &[usize], number: u16, copy: bool) -> Option<Path> {
        if copy && let Some(path) = self.copy.get(&number) {
            return Some(path.clone());
        }
        self.local
            .get(parent)
            .and_then(|rows| rows.get(&number))
            .or_else(|| self.global.get(&number))
            .cloned()
    }
}

pub(in crate::engine) fn find_child(
    root: &LayoutNode,
    parent: &[usize],
    id: &str,
    kind: impl Fn(&NodeKind) -> bool,
) -> Option<Path> {
    let key = id.to_lowercase();
    let child = at(root, parent)?
        .children
        .iter()
        .rposition(|node| node.id.to_lowercase() == key && kind(&node.kind))?;
    Some(child_path(parent, child))
}

pub(in crate::engine) fn find_binding(
    root: &LayoutNode,
    groups: &[Path],
    binding: &WindowBindings,
    canonical: &str,
    kind: impl Fn(&NodeKind) -> bool,
) -> Option<Path> {
    let mapped = |id: &str| {
        binding
            .ids
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(id))
            .map(|(_, value)| value.as_str())
    };
    if let Some(id) = mapped(canonical)
        && (canonical.contains('/') || id.contains('/'))
    {
        return find_path(root, &[], id, kind);
    }
    if let Some((panel, children)) = canonical.split_once('/') {
        if let Some(id) = mapped(children.rsplit('/').next().unwrap_or(children))
            && id.contains('/')
        {
            return find_path(root, &[], id, kind);
        }
        let id = mapped(panel).unwrap_or(panel);
        let mut parent = if id.is_empty() {
            return None;
        } else if id.contains('/') {
            find_path(root, &[], id, |_| true)?
        } else {
            groups
                .iter()
                .find_map(|parent| find_child(root, parent, id, |_| true))?
        };
        let mut steps = children.split('/').peekable();
        while let Some(step) = steps.next() {
            let id = mapped(step).filter(|id| !id.contains('/')).unwrap_or(step);
            let last = steps.peek().is_none();
            if id.is_empty() {
                return None;
            }
            parent = find_child(root, &parent, id, |node| !last || kind(node))?;
        }
        return Some(parent);
    }
    let id = mapped(canonical).unwrap_or(canonical);
    if id.is_empty() {
        return None;
    }
    groups
        .iter()
        .find_map(|parent| find_child(root, parent, id, &kind))
}

fn find_path(
    root: &LayoutNode,
    parent: &[usize],
    id: &str,
    kind: impl Fn(&NodeKind) -> bool,
) -> Option<Path> {
    let mut path = parent.to_vec();
    let mut steps = id.split('/').peekable();
    while let Some(step) = steps.next() {
        if step.is_empty() {
            return None;
        }
        let last = steps.peek().is_none();
        path = find_child(root, &path, step, |actual| !last || kind(actual))?;
    }
    Some(path)
}

pub(in crate::engine) fn search_groups(
    window: &str,
    root: &LayoutNode,
    binding: &WindowBindings,
) -> Vec<Path> {
    let defaults: &[&str] = match window {
        "inventory" => &["root", "base_cos", "area_samma", "base_bag"],
        "count_dialog" => &["root", "base_tradeedit"],
        _ => &["root"],
    };
    let mut discovered = vec![Vec::new()];
    let mut groups = Vec::new();
    let selectors: Vec<_> = binding.search.as_ref().map_or_else(
        || defaults.to_vec(),
        |selectors| selectors.iter().map(String::as_str).collect(),
    );
    for selector in selectors {
        if selector.is_empty() || selector.eq_ignore_ascii_case("root") {
            groups.push(Vec::new());
        } else {
            let group = |kind: &NodeKind| {
                matches!(kind, NodeKind::Window { .. })
                    || (window == "inventory" && selector == "area_samma" && is_area(kind))
            };
            if let Some(path) = find_binding(root, &discovered, binding, selector, group) {
                discovered.push(path.clone());
                groups.push(path);
            }
        }
    }
    groups
}
