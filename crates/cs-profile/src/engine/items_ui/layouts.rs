//! IWN-001 and IWN-002 control resolution shared by the client and LAY-060 authoring tools.

use std::collections::{BTreeMap, BTreeSet};

use cs_formats::{
    layout::{AreaKind, LayoutNode, NodeKind},
    table::{Table, Value},
};

use super::{
    AreaKind as AreaRow, CellRole, Rows, SectionControl, Service, ServiceRun, ShopBasket, TooltipSections,
    TradeLog, WindowBindings, window_bindings,
};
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
    "btn_search",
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
            "edit_search",
            "btn_search",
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
            "btn_gold2",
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
    /// IWN-063A (Q-2413): `iwn.shop.basket`, whose controls the shop binds when set.
    basket: Option<ShopBasket>,
    /// IWN-058 (Q-2596): `tooltip.sections`, whose controls `item_info` binds when set.
    sections: Option<TooltipSections>,
    /// IWN-083A (Q-2597): `iwn.trade.log`, whose list `trade` binds when set.
    trade_log: Option<TradeLog>,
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
            basket: ShopBasket::from_profile(profile),
            sections: TooltipSections::from_profile(profile),
            trade_log: TradeLog::from_profile(profile),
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
        if window == "shop" {
            self.basket_bindings(root, &mut result);
        }
        if window == "item_info" {
            self.section_bindings(root, &mut result);
        }
        if !search.is_empty() {
            self.cells(window, root, &search, &binding, &mut result);
        }
        result
    }

    /// IWN-063A (Q-2413): with `iwn.shop.basket`, the shop binds the basket's cells (areas), its `counts` (texts,
    /// Q-2583) where given, and each mode's `group`
    /// (a window), `tab` and `commit` (buttons) and `total` (a text), all required, and its `clear` (a button),
    /// `label` and `info` (texts) where given, optional. Each path is followed from the layout root as written, as
    /// the client finds it: a mode's controls may lie under its `group`, and its `tab` in the other mode's group.
    ///
    /// Money and weight are written into every group that has the control (IWN-063A), and `btn_gold` and the
    /// `img_currency_<id>` pictures follow the currency in each (IWN-062): so every copy of `btn_gold`,
    /// `string_item_name`, `text_weight` and `img_currency_<id>` at any depth under a mode's group, found by its ID as
    /// the client finds it, is bound too, optional, at the group's path and the copy's IDs below it. A copy the window's own lookup already bound (its search may name a group) is not
    /// bound twice.
    fn basket_bindings(&self, root: &LayoutNode, result: &mut Bindings) {
        const OPTIONAL: Requirement = Requirement::Optional { rule: "IWN-063A" };
        const COPIES: [(&str, Kind); 3] = [
            ("btn_gold", Kind::Button),
            ("string_item_name", Kind::Text),
            ("text_weight", Kind::Text),
        ];
        let Some(basket) = &self.basket else { return };
        let cells = basket
            .cells
            .iter()
            .map(|path| (path, Kind::Area, Requirement::Required))
            .chain(
                basket
                    .counts
                    .iter()
                    .flatten()
                    .map(|path| (path, Kind::Text, Requirement::Required)),
            );
        let modes = [&basket.buy, &basket.sell].into_iter().flat_map(|mode| {
            [
                (Some(&mode.group), Kind::Window, Requirement::Required),
                (Some(&mode.tab), Kind::Button, Requirement::Required),
                (Some(&mode.commit), Kind::Button, Requirement::Required),
                (Some(&mode.total), Kind::Text, Requirement::Required),
                (mode.clear.as_ref(), Kind::Button, OPTIONAL),
                (mode.label.as_ref(), Kind::Text, OPTIONAL),
                (mode.info.as_ref(), Kind::Text, OPTIONAL),
            ]
            .into_iter()
            .filter_map(|(path, kind, requirement)| Some((path?, kind, requirement)))
        });
        for (path, kind, requirement) in cells.chain(modes) {
            result.bind_path(root, path, kind, requirement);
        }
        for mode in [&basket.buy, &basket.sell] {
            let Some(group) = find_path(root, &[], &mode.group, |node| Kind::Window.matches(node)) else {
                continue;
            };
            let Some(start) = at(root, &group) else { continue };
            let mut open: Vec<_> = start
                .children
                .iter()
                .enumerate()
                .rev()
                .map(|(index, child)| {
                    (
                        child,
                        child_path(&group, index),
                        format!("{}/{}", mode.group, child.id),
                    )
                })
                .collect();
            while let Some((node, path, written)) = open.pop() {
                open.extend(node.children.iter().enumerate().rev().map(|(index, child)| {
                    (child, child_path(&path, index), format!("{written}/{}", child.id))
                }));
                let currency = node
                    .id
                    .to_ascii_lowercase()
                    .strip_prefix("img_currency_")
                    .is_some_and(|id| id.parse::<u8>().is_ok())
                    .then_some(Kind::Image);
                let Some(kind) = COPIES
                    .iter()
                    .find_map(|&(id, kind)| node.id.eq_ignore_ascii_case(id).then_some(kind))
                    .or(currency)
                    .filter(|kind| kind.matches(&node.kind))
                else {
                    continue;
                };
                if result
                    .expanded
                    .iter()
                    .any(|entry| entry.node.as_ref() == Some(&path))
                {
                    continue;
                }
                result.bind_found(&written, kind, OPTIONAL, Some(path));
            }
        }
    }

    /// IWN-058 (Q-2596): with `tooltip.sections`, `item_info` binds the header's texts, its durability bar (a progress
    /// control) and its icon (an image), the line controls (texts), and the bars and backs (images), all required,
    /// each path followed from the layout root as written.
    fn section_bindings(&self, root: &LayoutNode, result: &mut Bindings) {
        let Some(sections) = &self.sections else { return };
        for (path, control) in sections.controls() {
            let kind = match control {
                SectionControl::Text => Kind::Text,
                SectionControl::Image => Kind::Image,
                SectionControl::Progress => Kind::Progress,
            };
            result.bind_path(root, path, kind, Requirement::Required);
        }
    }

    fn expected_kind(&self, window: &str, id: &str) -> Kind {
        // IWN-083A (Q-2597): the trade log's list.
        if window == "trade" && self.trade_log.as_ref().is_some_and(|log| log.list == id) {
            return Kind::List;
        }
        // IWN-089A (Q-2414): a run's frames and group are controls of any kind; its cover is a picture.
        if self.service(window)
            && let Some(run) = self
                .runs(window)
                .find(|run| run.controls().iter().any(|path| path == id))
        {
            return if run.cover_paths().iter().any(|path| path == id) {
                Kind::Image
            } else {
                Kind::Any
            };
        }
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
            // Q-2495: a second coin button beside the offered money, where a layout has one.
            ("trade", "btn_gold2") => return Requirement::Optional { rule: "IWN-083" },
            // IWN-070A (Q-2499): the search entry and its button.
            ("storage", "edit_search" | "btn_search") => return Requirement::Optional { rule: "IWN-070A" },
            // IWN-021A (Q-2538): the inventory's search button.
            ("inventory", "btn_search") => return Requirement::Optional { rule: "IWN-021A" },
            // A layout can put the count controls directly under the root.
            ("count_dialog", "base_tradeedit") => return Requirement::Optional { rule: "IWN-001" },
            // IWN-058 (Q-2596): a sectioned tooltip sizes its backs, not `mins` (IWN-053).
            ("item_info", "mins") if self.sections.is_some() => {
                return Requirement::Optional { rule: "IWN-058" };
            }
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
        } else if self.service(window) && self.run_controls(window).contains(id) {
            Requirement::Optional { rule: "IWN-089A" }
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

    /// IWN-089A (Q-2414): the controls of the `run` of every service shown in `window`, which are all optional: a
    /// missing frame is skipped without extending the lock.
    fn run_controls(&self, window: &str) -> BTreeSet<String> {
        self.runs(window).flat_map(ServiceRun::controls).collect()
    }

    /// IWN-089A: the `run` rows of the services shown in `window`.
    fn runs<'a>(&'a self, window: &'a str) -> impl Iterator<Item = &'a ServiceRun> + 'a {
        self.rows
            .services
            .iter()
            .filter(move |(key, _)| {
                self.service_windows
                    .get(*key)
                    .map_or(window == "item_service", |name| name == window)
            })
            .filter_map(|(_, service)| service.run.as_ref())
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
            // IWN-058 (Q-2596): a sectioned tooltip writes into its own line controls instead.
            "item_info" if self.sections.is_none() => ids.extend((0..40).map(|i| format!("string_{i}"))),
            "shop" => ids.extend(self.currencies.iter().map(|id| format!("img_currency_{id}"))),
            // IWN-083A (Q-2597): a required list.
            "trade" => ids.extend(self.trade_log.iter().map(|log| log.list.clone())),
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
            ids.extend(self.run_controls(window));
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
            result.record(
                name,
                name,
                Kind::Area,
                Requirement::Optional { rule: "IWN-001" },
                Some(path.clone()),
            );
            // IWN-002 (Q-2059): a row with `count_offset = "none"` has no count string, so its cells neither draw
            // nor write a count, and no count text is looked up or required for them.
            let count = cell.count_offset.and_then(|count_offset| {
                let count_number = offset(number, count_offset);
                // IWN-002 (Q-1838): a text sharing the area's ID is its count only with count_offset 0; a non-zero
                // offset always names the text numerically, so two grids that share area IDs keep their own counts.
                let count = path.split_last().and_then(|(_, parent)| {
                    (count_offset == 0)
                        .then(|| find_child(root, parent, actual, is_text))
                        .flatten()
                        .or_else(|| counts.get(parent, count_number?, cell.role == CellRole::Copy))
                });
                let count_id = cell.count_id(count_number.unwrap_or(number));
                result.record(
                    &count_id,
                    &count_id,
                    Kind::Text,
                    Requirement::Required,
                    count.clone(),
                );
                count
            });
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

    /// Binds `path` as written, step by step from the layout root, without the window's `ids` or search groups.
    fn bind_path(&mut self, root: &LayoutNode, path: &str, kind: Kind, requirement: Requirement) {
        let selected = find_path(root, &[], path, |node| kind.matches(node));
        self.bind_found(path, kind, requirement, selected);
    }

    /// Binds `path` to `selected`, the control a lookup found for it, if any.
    fn bind_found(&mut self, path: &str, kind: Kind, requirement: Requirement, selected: Option<Path>) {
        if let Some(node) = &selected {
            let paths = self.controls.entry(path.into()).or_default();
            if !paths.contains(node) {
                paths.push(node.clone());
            }
        }
        self.record(path, path, kind, requirement, selected);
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
    /// `None` for IWN-002's `count_offset = "none"` (Q-2059): the cells have no count string.
    count_offset: Option<i32>,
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
        count_offset: Some(0),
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

    use std::collections::BTreeMap;

    use cs_formats::layout::{self, LayoutNode, NodeKind};

    use super::{CellRole, Layouts};
    use crate::{
        MANIFEST_ID, MemorySource, Profile,
        engine::{
            engine_tables,
            items_ui::FILE,
            profile_schema,
            ui_bindings::{Expanded, Kind, Requirement, WindowTable},
        },
    };

    // IWN-002 (Q-1838): a shop whose merchant grid (count_offset 100) and bag grid (count_offset 0) share area IDs in
    // one group binds bag cell N to text N and merchant cell N to text 100 + N, never to the bag's text N.
    #[test]
    fn iwn_002_paired_count_text_only_with_count_offset_zero() {
        let source = MemorySource::new()
            .with(MANIFEST_ID, "name='layout-test'\nversion='1.0.0'\nprofile_api='3.0'")
            .with(
                FILE,
                "[iwn]\narea_kinds = [\n\
                 {kind=3, role='shop', window='shop', count_offset=100},\n\
                 {kind=11, role='inv', area=1, window='shop'},\n]",
            )
            .with(
                "strings/en/items.toml",
                "items.cannot_equip='Cannot equip'\nitems.destroy_confirm='Destroy?'\n[items.count]\nquantity='Quantity'",
            );
        let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
        let mut text =
            "format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect=[0,0,100,100]\n".to_owned();
        for (id, kind) in [
            ("0", "kind='area'\narea_kind=11"),
            ("1", "kind='area'\narea_kind=11"),
            ("0", "kind='area'\narea_kind=3"),
            ("1", "kind='area'\narea_kind=3"),
            ("0", "kind='text'\nfont={role='default',size=10}"),
            ("1", "kind='text'\nfont={role='default',size=10}"),
            ("100", "kind='text'\nfont={role='default',size=10}"),
            ("101", "kind='text'\nfont={role='default',size=10}"),
        ] {
            text += &format!("[[root.children]]\nid='{id}'\nrect=[0,0,20,20]\n{kind}\n");
        }
        let layout = layout::read(text.as_bytes()).unwrap();
        let bindings = Layouts::new(&profile, |_| None).resolve("shop", &layout.root);
        let mut cells: Vec<_> = bindings
            .cells
            .iter()
            .map(|cell| (cell.role, cell.index, cell.control.clone(), cell.count.clone()))
            .collect();
        cells.sort_by_key(|(_, _, control, _)| control.clone());
        assert_eq!(
            cells,
            [
                (CellRole::Inv, 0, vec![0], Some(vec![4])),
                (CellRole::Inv, 1, vec![1], Some(vec![5])),
                (CellRole::Shop, 0, vec![2], Some(vec![6])),
                (CellRole::Shop, 1, vec![3], Some(vec![7])),
            ]
        );
    }

    // IWN-002 (Q-2059): counts are drawn on bag cells only. With the worn row's `count_offset = "none"`, worn
    // cell N and bag cell N beside count text N (the 1.298 inventory) leave text N to the bag cell alone.
    #[test]
    fn iwn_002_count_offset_none_gives_a_row_no_count_text() {
        let profile = |count_offset: &str| {
            let source = MemorySource::new()
                .with(MANIFEST_ID, "name='layout-test'\nversion='1.0.0'\nprofile_api='3.0'")
                .with(
                    FILE,
                    format!(
                        "[iwn]\narea_kinds = [\n\
                         {{kind=1, role='inv', area='worn', window='inventory', count_offset={count_offset}}},\n\
                         {{kind=2, role='inv', area='bag', window='inventory'}},\n]"
                    ),
                )
                .with(
                    "strings/en/items.toml",
                    "items.cannot_equip='Cannot equip'\nitems.destroy_confirm='Destroy?'\n[items.count]\nquantity='Quantity'",
                );
            Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap())
        };
        assert!(profile("'some'").is_err(), "only the string \"none\" is accepted");
        let profile = profile("'none'").unwrap();
        let mut text =
            "format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect=[0,0,100,100]\n".to_owned();
        for (id, kind) in [
            ("0", "kind='area'\narea_kind=2"),
            ("1", "kind='area'\narea_kind=2"),
            ("0", "kind='text'\nfont={role='default',size=10}"),
            ("1", "kind='text'\nfont={role='default',size=10}"),
            ("0", "kind='area'\narea_kind=1"),
            ("1", "kind='area'\narea_kind=1"),
        ] {
            text += &format!("[[root.children]]\nid='{id}'\nrect=[0,0,20,20]\n{kind}\n");
        }
        let layout = layout::read(text.as_bytes()).unwrap();
        let bindings = Layouts::new(&profile, |_| None).resolve("inventory", &layout.root);
        let mut cells: Vec<_> = bindings
            .cells
            .iter()
            .map(|cell| {
                (
                    cell.area.clone(),
                    cell.index,
                    cell.control.clone(),
                    cell.count.clone(),
                )
            })
            .collect();
        cells.sort_by_key(|(_, _, control, _)| control.clone());
        assert_eq!(
            cells,
            [
                ("bag".into(), 0, vec![0], Some(vec![2])),
                ("bag".into(), 1, vec![1], Some(vec![3])),
                ("worn".into(), 0, vec![4], None),
                ("worn".into(), 1, vec![5], None),
            ]
        );
    }

    /// IWN-063A (Q-2413): a basket of two cells; buy's `tab` lies in the sell group and sell's in the buy group, buy
    /// gives `clear`, `label` and `info`, sell none of them.
    const BASKET: &str = "[iwn.shop.basket]\ncells = ['cart0', 'cart1']\n\
         buy = { group = 'base_buy', tab = 'base_sell/btn_to_buy', commit = 'base_buy/btn_buy', \
         clear = 'base_buy/btn_clear', total = 'base_buy/text_total', label = 'base_buy/text_label', \
         info = 'base_buy/text_info' }\n\
         sell = { group = 'base_sell', tab = 'base_buy/btn_to_sell', commit = 'base_sell/btn_sell', \
         total = 'base_sell/text_total' }\n";

    /// The shop controls bound without a basket (IWN-062, IWN-063), as the `shop` row lists them.
    const SHOP: &[&str] = &[
        "btn_close",
        "btn_page_up",
        "btn_page_down",
        "string_page",
        "string_item_name",
        "text_weight",
        "btn_gold",
    ];

    fn shop_profile(items: &str) -> Profile {
        let source = MemorySource::new()
            .with(MANIFEST_ID, "name='layout-test'\nversion='1.0.0'\nprofile_api='3.0'")
            .with(FILE, items)
            .with(
                "strings/en/items.toml",
                "items.cannot_equip='Cannot equip'\nitems.destroy_confirm='Destroy?'\n[items.count]\nquantity='Quantity'",
            );
        Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap()
    }

    /// A shop layout with the shop's own controls, the two basket cells and the two mode groups, less `without`.
    fn shop_layout(without: &str) -> LayoutNode {
        shop_layout_with(&[without], &[])
    }

    /// The shop's money and weight controls: the root has them in [shop_layout], each group in `copies` in
    /// [shop_layout_with].
    const COPIES: [&str; 3] = ["string_item_name", "text_weight", "btn_gold"];

    /// [shop_layout] less the paths in `without`, with [COPIES] and an `img_currency_1` picture added last under each
    /// group in `copies`.
    fn shop_layout_with(without: &[&str], copies: &[&str]) -> LayoutNode {
        let text = "kind='text'\nfont={role='default',size=10}";
        let button = "kind='button'";
        let cart = "kind='area'\narea_kind='basket_test'";
        let mut toml =
            "format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect=[0,0,200,200]\n".to_owned();
        let mut add = |table: &str, path: &str, kind: &str| {
            if !without.contains(&path) {
                let id = path.rsplit('/').next().unwrap();
                toml += &format!("[[{table}]]\nid='{id}'\nrect=[0,0,20,20]\n{kind}\n");
            }
        };
        for &id in SHOP {
            add(
                "root.children",
                id,
                if id.starts_with("btn_") { button } else { text },
            );
        }
        add("root.children", "cart0", cart);
        add("root.children", "cart1", cart);
        for (group, controls) in [
            (
                "base_buy",
                &[
                    ("btn_buy", button),
                    ("btn_clear", button),
                    ("btn_to_sell", button),
                    ("text_total", text),
                    ("text_label", text),
                    ("text_info", text),
                ][..],
            ),
            (
                "base_sell",
                &[("btn_sell", button), ("btn_to_buy", button), ("text_total", text)][..],
            ),
        ] {
            add("root.children", group, "kind='window'");
            for (id, kind) in controls {
                add("root.children.children", &format!("{group}/{id}"), kind);
            }
            if copies.contains(&group) {
                for id in COPIES {
                    let kind = if id.starts_with("btn_") { button } else { text };
                    add("root.children.children", &format!("{group}/{id}"), kind);
                }
                add(
                    "root.children.children",
                    &format!("{group}/img_currency_1"),
                    "kind='image'",
                );
            }
        }
        layout::read(toml.as_bytes()).unwrap().root
    }

    /// The shop's bindings from the engine's binding list, as the layout check and the client read it.
    fn shop_bindings(profile: &Profile, root: &LayoutNode) -> Expanded<Vec<usize>> {
        WindowTable::new(profile, &BTreeMap::new()).expand("shop", 1, root)
    }

    fn entry<'a>(
        bindings: &'a Expanded<Vec<usize>>,
        path: &str,
    ) -> &'a crate::engine::ui_bindings::ExpandedBinding<Vec<usize>> {
        bindings
            .bindings
            .iter()
            .find(|entry| entry.path == path)
            .unwrap_or_else(|| panic!("{path} is bound"))
    }

    // IWN-063A (Q-2413): with `iwn.shop.basket`, the shop binds the basket's cells and each mode's controls at the
    // paths the profile writes, a `tab` in the other mode's group included; a complete layout leaves no problem.
    #[test]
    fn iwn_063a_q2413_shop_binds_the_basket_cells_and_mode_controls() {
        let profile = shop_profile(BASKET);
        let root = shop_layout("");
        let bindings = shop_bindings(&profile, &root);
        let optional = Requirement::Optional { rule: "IWN-063A" };
        for (path, kind, requirement, node) in [
            ("cart0", Kind::Area, Requirement::Required, vec![7]),
            ("cart1", Kind::Area, Requirement::Required, vec![8]),
            ("base_buy", Kind::Window, Requirement::Required, vec![9]),
            (
                "base_sell/btn_to_buy",
                Kind::Button,
                Requirement::Required,
                vec![10, 1],
            ),
            (
                "base_buy/btn_buy",
                Kind::Button,
                Requirement::Required,
                vec![9, 0],
            ),
            (
                "base_buy/text_total",
                Kind::Text,
                Requirement::Required,
                vec![9, 3],
            ),
            ("base_buy/btn_clear", Kind::Button, optional, vec![9, 1]),
            ("base_buy/text_label", Kind::Text, optional, vec![9, 4]),
            ("base_buy/text_info", Kind::Text, optional, vec![9, 5]),
            ("base_sell", Kind::Window, Requirement::Required, vec![10]),
            (
                "base_buy/btn_to_sell",
                Kind::Button,
                Requirement::Required,
                vec![9, 2],
            ),
            (
                "base_sell/btn_sell",
                Kind::Button,
                Requirement::Required,
                vec![10, 0],
            ),
            (
                "base_sell/text_total",
                Kind::Text,
                Requirement::Required,
                vec![10, 2],
            ),
        ] {
            let entry = entry(&bindings, path);
            assert_eq!(
                (entry.kind, entry.requirement, entry.node.as_ref()),
                (kind, requirement, Some(&node)),
                "{path}"
            );
        }
        assert_eq!(
            bindings.missing_required().collect::<Vec<_>>(),
            Vec::<&str>::new()
        );
        assert_eq!(
            bindings.missing_optional().collect::<Vec<_>>(),
            Vec::<(&str, &str)>::new()
        );
        let resolved = Layouts::new(&profile, |_| None).resolve("shop", &root);
        assert!(resolved.missing.is_empty(), "{:?}", resolved.missing);
        assert_eq!(
            resolved.controls.get("base_sell/btn_to_buy"),
            Some(&vec![vec![10, 1]])
        );
    }

    // IWN-063A (Q-2413): a mode's `commit` is required: a layout without it is a layout problem.
    #[test]
    fn iwn_063a_q2413_a_missing_commit_is_a_missing_required_control() {
        let profile = shop_profile(BASKET);
        let root = shop_layout("base_sell/btn_sell");
        let bindings = shop_bindings(&profile, &root);
        assert_eq!(
            bindings.missing_required().collect::<Vec<_>>(),
            ["base_sell/btn_sell"]
        );
        let resolved = Layouts::new(&profile, |_| None).resolve("shop", &root);
        assert_eq!(
            resolved.missing.iter().collect::<Vec<_>>(),
            ["base_sell/btn_sell"]
        );
    }

    // IWN-063A (Q-2413): `clear` is optional: a layout without it has no problem, only the optional note.
    #[test]
    fn iwn_063a_q2413_a_missing_clear_is_no_problem() {
        let profile = shop_profile(BASKET);
        let root = shop_layout("base_buy/btn_clear");
        let bindings = shop_bindings(&profile, &root);
        assert_eq!(
            bindings.missing_required().collect::<Vec<_>>(),
            Vec::<&str>::new()
        );
        assert_eq!(
            bindings.missing_optional().collect::<Vec<_>>(),
            [("base_buy/btn_clear", "IWN-063A")]
        );
        assert!(
            Layouts::new(&profile, |_| None)
                .resolve("shop", &root)
                .missing
                .is_empty()
        );
    }

    // IWN-063A (Q-2413), UIS-023: `label` and `info` are texts a binding writes: bound as resolved texts, not
    // hide-only, so the client blanks their layout text until the basket writes them.
    #[test]
    fn iwn_063a_q2413_label_and_info_are_written_texts() {
        let profile = shop_profile(BASKET);
        let root = shop_layout("");
        let bindings = shop_bindings(&profile, &root);
        for (path, node) in [
            ("base_buy/text_label", vec![9, 4]),
            ("base_buy/text_info", vec![9, 5]),
        ] {
            let entry = entry(&bindings, path);
            assert_eq!(entry.kind, Kind::Text, "{path}");
            assert_ne!(entry.requirement, Requirement::HideOnly, "{path}");
            assert_eq!(entry.node, Some(node), "{path}");
        }
    }

    // IWN-063A (Q-2413): without `iwn.shop.basket` the shop binds what it bound before, and none of the basket's
    // paths; with it, the same bindings come first and the basket's follow.
    #[test]
    fn iwn_063a_q2413_without_a_basket_the_shop_bindings_are_unchanged() {
        let root = shop_layout("");
        let plain = shop_bindings(&shop_profile(""), &root);
        let mut paths: Vec<_> = plain.bindings.iter().map(|entry| entry.path.as_str()).collect();
        paths.sort_unstable();
        let mut expected = SHOP.to_vec();
        expected.sort_unstable();
        assert_eq!(paths, expected);
        assert!(plain.bindings.iter().all(|entry| entry.node.is_some()));
        let basket = shop_bindings(&shop_profile(BASKET), &root);
        assert_eq!(
            basket.bindings.get(..plain.bindings.len()),
            Some(&plain.bindings[..])
        );
        assert_eq!(basket.bindings.len(), plain.bindings.len() + 13);
        let resolved = Layouts::new(&shop_profile(""), |_| None).resolve("shop", &root);
        assert!(resolved.controls.keys().all(|id| SHOP.contains(&id.as_str())));
    }

    // IWN-063A (Q-2583): `counts` binds its texts, required, apart from the cells: a count text that shares its cell's
    // name, after the area, binds as the text while the cell stays the area; a missing count text is a missing
    // required control.
    #[test]
    fn iwn_063a_q2583_counts_bind_texts_apart_from_their_cells() {
        let profile = shop_profile(&BASKET.replace(
            "cells = ['cart0', 'cart1']\n",
            "cells = ['cart0', 'cart1']\ncounts = ['cart0', 'count1']\n",
        ));
        let with_texts = |ids: &[&str]| {
            let mut root = shop_layout("");
            let text = root.children[3].clone();
            assert!(matches!(text.kind, NodeKind::Text(_)));
            for &id in ids {
                root.children.push(LayoutNode {
                    id: id.into(),
                    ..text.clone()
                });
            }
            root
        };
        let root = with_texts(&["cart0", "count1"]);
        let bindings = shop_bindings(&profile, &root);
        let bound = |path: &str, kind: Kind| {
            bindings
                .bindings
                .iter()
                .find(|entry| entry.path == path && entry.kind == kind)
                .map(|entry| (entry.requirement, entry.node.clone()))
        };
        assert_eq!(
            bound("cart0", Kind::Area),
            Some((Requirement::Required, Some(vec![7])))
        );
        assert_eq!(
            bound("cart0", Kind::Text),
            Some((Requirement::Required, Some(vec![11])))
        );
        assert_eq!(
            bound("count1", Kind::Text),
            Some((Requirement::Required, Some(vec![12])))
        );
        let resolved = Layouts::new(&profile, |_| None).resolve("shop", &root);
        assert!(resolved.missing.is_empty(), "{:?}", resolved.missing);
        assert_eq!(resolved.controls.get("cart0"), Some(&vec![vec![7], vec![11]]));
        let resolved = Layouts::new(&profile, |_| None).resolve("shop", &with_texts(&["cart0"]));
        assert_eq!(resolved.missing.iter().collect::<Vec<_>>(), ["count1"]);
    }

    /// [BASKET] with the window's search naming the root and both mode groups, so the root's lookup of a control the
    /// root lacks takes the buy group's copy first.
    fn searched_basket() -> String {
        format!("{BASKET}[iwn.windows.shop]\nsearch = ['root', 'base_buy', 'base_sell']\n")
    }

    /// How many of `bindings` bind `node`.
    fn bound(bindings: &Expanded<Vec<usize>>, node: &[usize]) -> usize {
        bindings
            .bindings
            .iter()
            .filter(|entry| entry.node.as_deref() == Some(node))
            .count()
    }

    // IWN-063A (Q-2413), IWN-062: money and weight are written into every group that has the control, and `btn_gold`
    // and the `img_currency_<id>` pictures follow the currency in each, so with no root copies and one in each mode
    // group, the root's lookup takes the buy group's (the search names it first) and the sell group's are bound at the
    // group's path, optional, as are both groups' currency pictures (the root looks none up without a currency
    // table); none is bound twice and nothing is missing.
    #[test]
    fn iwn_063a_q2413_each_mode_group_binds_its_money_and_weight_copies() {
        let profile = shop_profile(&searched_basket());
        let root = shop_layout_with(&COPIES, &["base_buy", "base_sell"]);
        let bindings = shop_bindings(&profile, &root);
        let optional = Requirement::Optional { rule: "IWN-063A" };
        // The root keeps btn_close, the page controls and string_page (0 to 3), then cart0, cart1, base_buy (6) and
        // base_sell (7); the copies follow each group's own controls.
        for (path, kind, requirement, node) in [
            ("string_item_name", Kind::Text, Requirement::Required, vec![6, 6]),
            ("text_weight", Kind::Text, Requirement::Required, vec![6, 7]),
            ("btn_gold", Kind::Button, Requirement::Required, vec![6, 8]),
            ("base_sell/string_item_name", Kind::Text, optional, vec![7, 3]),
            ("base_sell/text_weight", Kind::Text, optional, vec![7, 4]),
            ("base_sell/btn_gold", Kind::Button, optional, vec![7, 5]),
            ("base_buy/img_currency_1", Kind::Image, optional, vec![6, 9]),
            ("base_sell/img_currency_1", Kind::Image, optional, vec![7, 6]),
        ] {
            let entry = entry(&bindings, path);
            assert_eq!(
                (entry.kind, entry.requirement, entry.node.as_ref()),
                (kind, requirement, Some(&node)),
                "{path}"
            );
            assert_eq!(bound(&bindings, &node), 1, "{path} is bound once");
        }
        for path in COPIES.map(|id| format!("base_buy/{id}")) {
            assert!(
                bindings.bindings.iter().all(|entry| entry.path != path),
                "{path} is bound by the root's lookup only"
            );
        }
        assert_eq!(
            bindings.missing_required().collect::<Vec<_>>(),
            Vec::<&str>::new()
        );
        assert_eq!(
            bindings.missing_optional().collect::<Vec<_>>(),
            Vec::<(&str, &str)>::new()
        );
        let resolved = Layouts::new(&profile, |_| None).resolve("shop", &root);
        assert!(resolved.missing.is_empty(), "{:?}", resolved.missing);
        assert_eq!(
            resolved.controls.get("base_sell/btn_gold"),
            Some(&vec![vec![7, 5]])
        );
    }

    // IWN-063A (Q-2413): with copies in one mode group only, the root's lookup binds that group's, which are not
    // bound again at the group's path, and the other group's absence is no problem.
    #[test]
    fn iwn_063a_q2413_copies_in_one_mode_group_are_no_problem() {
        let profile = shop_profile(&searched_basket());
        for (group, index, first) in [("base_buy", 6, 6), ("base_sell", 7, 3)] {
            let root = shop_layout_with(&COPIES, &[group]);
            let bindings = shop_bindings(&profile, &root);
            for (offset, id) in (0..).zip(COPIES) {
                let node = vec![index, first + offset];
                assert_eq!(entry(&bindings, id).node.as_ref(), Some(&node), "{group}: {id}");
                assert_eq!(bound(&bindings, &node), 1, "{group}: {id} is bound once");
            }
            assert_eq!(
                bindings.missing_required().collect::<Vec<_>>(),
                Vec::<&str>::new(),
                "{group}"
            );
            assert_eq!(
                bindings.missing_optional().collect::<Vec<_>>(),
                Vec::<(&str, &str)>::new(),
                "{group}"
            );
            let resolved = Layouts::new(&profile, |_| None).resolve("shop", &root);
            assert!(resolved.missing.is_empty(), "{group}: {:?}", resolved.missing);
        }
    }

    /// A trade layout with the window's controls (IWN-001), `btn_gold2` added last when `second_coin`.
    fn trade_layout(second_coin: bool) -> LayoutNode {
        let mut toml =
            "format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect=[0,0,200,200]\n".to_owned();
        let ids = [
            "text_id_my",
            "text_id_other",
            "string_money_my",
            "string_money_other",
            "string_money_inv",
            "btn_gold",
            "btn_trade_my",
            "btn_trade_other",
            "btn_close",
        ];
        for id in ids.into_iter().chain(second_coin.then_some("btn_gold2")) {
            let kind = if id.starts_with("btn_") {
                "kind='button'"
            } else {
                "kind='text'\nfont={role='default',size=10}"
            };
            toml += &format!("[[root.children]]\nid='{id}'\nrect=[0,0,20,20]\n{kind}\n");
        }
        layout::read(toml.as_bytes()).unwrap().root
    }

    // IWN-083 (Q-2495): the trade window binds `btn_gold2` as an optional button: a layout with it binds it, one
    // without it has no problem, only the optional note.
    #[test]
    fn iwn_083_q2495_the_trade_window_binds_an_optional_second_coin_button() {
        let profile = shop_profile("");
        let tables = BTreeMap::new();
        let table = WindowTable::new(&profile, &tables);
        let root = trade_layout(true);
        let bindings = table.expand("trade", 1, &root);
        let entry = entry(&bindings, "btn_gold2");
        assert_eq!(
            (entry.kind, entry.requirement, entry.node.as_ref()),
            (
                Kind::Button,
                Requirement::Optional { rule: "IWN-083" },
                Some(&vec![9])
            )
        );
        let resolved = Layouts::new(&profile, |_| None).resolve("trade", &root);
        assert!(resolved.missing.is_empty(), "{:?}", resolved.missing);
        assert_eq!(resolved.controls.get("btn_gold2"), Some(&vec![vec![9]]));

        let root = trade_layout(false);
        let bindings = table.expand("trade", 1, &root);
        assert_eq!(
            bindings.missing_required().collect::<Vec<_>>(),
            Vec::<&str>::new()
        );
        assert_eq!(
            bindings.missing_optional().collect::<Vec<_>>(),
            [("btn_gold2", "IWN-083")]
        );
        let resolved = Layouts::new(&profile, |_| None).resolve("trade", &root);
        assert!(resolved.missing.is_empty(), "{:?}", resolved.missing);
        assert_eq!(resolved.controls.get("btn_gold2"), None);
    }
}
