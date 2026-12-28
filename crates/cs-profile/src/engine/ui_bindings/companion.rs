//! Familiar, merchant, item extras and sale board bindings (FAM-001, MCH-001, IXC-001, BLC-001).
use super::foundation::{field, profile_str as string};
use super::{Binding, Expanded, Kind, Requirement, Tree, child_path, id_mapping};
use crate::{Profile, ProfileValue};
use cs_formats::{layout::NodeKind, table::Table};
use std::collections::BTreeMap;

// FAM-001 familiar and companion windows. The HUD keeps them hidden.
const FAMILIARS: &[WindowSpec] = &[
    window(
        "familiar",
        "btn_state btn_items btn_skills btn_state_active btn_items_active btn_skills_active btn_close",
    ),
    window(
        "familiar_state",
        "txt_level txt_progress txt_attack txt_defence txt_name txt_hp txt_mp txt_satiety
        bar_hp bar_mp bar_satiety bar_progress img_familiar",
    ),
    window(
        "familiar_items",
        "area_feed group_feed_confirm group_feed_confirm/text_msg
        group_feed_confirm/btn_ok group_feed_confirm/btn_cancel",
    ),
    window(
        "familiar_skills",
        "btn_prev btn_next txt_name txt_info txt_mp txt_level txt_auto txt_item",
    ),
    window("familiar_bar", ""),
    window(
        "familiar_vitals",
        "bar_hp bar_mp bar_satiety bar_progress txt_hp txt_mp txt_satiety
        txt_name txt_level area_statuses",
    ),
    window(
        "familiar_balloon",
        "img_top img_middle img_bottom img_emoticon txt_text",
    ),
    window("familiar_service", ""),
    window(
        "companion_commands",
        "txt_name txt_level txt_hp txt_mp txt_progress txt_message list_commands btn_close",
    ),
];

// MCH-001 stall windows and MCH-002 diagnostic cells.
const STALLS: &[WindowSpec] = &[
    window(
        "stall_setup",
        "edit_title btn_ok btn_cancel text_total text_money",
    ),
    window("stall_buy", "text_money text_title btn_ok btn_close"),
    window("stall_price", "text_prompt edit_price btn_ok btn_cancel"),
    window("stall_count", "text_prompt edit_count btn_ok btn_cancel"),
    window("stall_confirm", "text_message btn_ok btn_cancel"),
    window("stall_advert", "edit_advert btn_ok btn_cancel"),
];

// MCH-001 mall window with the shared shop controls.
const MALL: &[WindowSpec] = &[window(
    "mall",
    "btn_close btn_page_up btn_page_down string_page string_item_name text_weight btn_gold text_balance",
)];

// IXC-001 form choice, preview, showcase, character seal and fortune windows.
const ITEM_EXTRAS: &[WindowSpec] = &[
    window("form_choice", "list_group list_form btn_ok btn_close"),
    window("preview", "area_model btn_left btn_right btn_reset btn_prev btn_next text_page"),
    window("preview_tabs", "btn_close"),
    window("showcase", "area_icon"),
    window("char_seal", "base_start base_pick base_code base_release base_start/text_intro base_start/btn_seal
        base_start/btn_unseal base_start/btn_close base_pick/btn_ok base_pick/btn_cancel base_pick/btn_close
        base_release/btn_ok base_release/btn_cancel base_release/btn_close base_code/edit_code base_code/btn_confirm"),
    window("char_seal_items", "area_input text_money btn_ok btn_cancel btn_close"),
    window("char_seal_info", "btn_close"),
    window("fortune", "base_pick base_card base_result btn_ok img_light base_pick/str_hint
        base_card/str_greeting base_card/img_card_flying base_result/img_card base_result/img_card_frame
        base_result/str_title"),
];

// BLC-001 sale board windows and BLC-011 row diagnostics.
const SALE_BOARD: &[WindowSpec] = &[
    window(
        "sale_board",
        "img_title_buy img_title_sell img_head_buy img_head_sell string_page btn_register
        btn_remove btn_whisper btn_refresh btn_trade btn_page_up btn_page_down btn_exit",
    ),
    window("sale_board_select", "btn_buy btn_sell btn_close"),
    window(
        "sale_board_edit",
        "edit_title edit_price edit_memo btn_ok btn_cancel",
    ),
    window("sale_board_memo", "text_memo btn_prev btn_next btn_close"),
];
struct WindowSpec {
    name: &'static str,
    controls: &'static str,
}

const fn window(name: &'static str, controls: &'static str) -> WindowSpec {
    WindowSpec { name, controls }
}

fn specs() -> impl Iterator<Item = &'static WindowSpec> {
    [FAMILIARS, STALLS, MALL, ITEM_EXTRAS, SALE_BOARD]
        .into_iter()
        .flatten()
}

/// UIS-035A (Q-2408): each window's fixed bindings read as a list, by window.
pub(super) fn list_bindings() -> impl Iterator<Item = (&'static str, &'static str)> {
    specs().flat_map(|spec| {
        spec.controls
            .split_whitespace()
            .filter(|path| !path.contains('{') && expected_kind(path) == Kind::List)
            .map(move |path| (spec.name, path))
    })
}

pub fn window_names(profile: &Profile) -> impl Iterator<Item = &str> {
    specs()
        .map(|spec| spec.name)
        .filter(|name| *name != "preview_tabs" || profile.str("ixc.preview.tab_layout").is_some())
        .chain(boards(profile))
}

pub(super) fn item_cell_windows(profile: &Profile) -> impl Iterator<Item = &str> {
    ["stall_setup", "stall_buy", "mall"]
        .into_iter()
        .chain(boards(profile))
}

fn familiars_authored<T: Tree>(
    name: &str,
    bindings: &mut Bindings<'_, T>,
    kinds: Option<&cs_formats::table::Table>,
) {
    use cs_formats::table::Value;

    match name {
        "familiar_state" => bindings.run("txt_resist_", 8, None),
        "familiar_items" => {
            bindings.run("area_place_", 32, None);
            bindings.run("area_bag_", u16::MAX, Some("txt_count_"));
            // FAM-033 (Q-2244): the worn familiar item's icon, as on the state page.
            bindings.optional("img_familiar", Kind::Image, "FAM-033");
        }
        "familiar_skills" => bindings.run("area_skill_", 32, None),
        "familiar_bar" => {
            let row = Binding::new("group_layout_{0..2}", Kind::Window, Requirement::Run);
            for group in bindings.series_paths(row) {
                let node = bindings.find(&group, Kind::Window);
                bindings.result.push(&group, row.kind, row.requirement, node);
                if node.is_none() {
                    continue;
                }
                bindings.run(
                    &format!("{group}/area_slot_"),
                    16,
                    Some(&format!("{group}/txt_count_")),
                );
                for button in ["btn_attack", "btn_layout"] {
                    bindings.add(&format!("{group}/{button}"), expected_kind(button));
                }
                let mut required_stances = std::collections::BTreeSet::new();
                for kind in kinds.into_iter().flat_map(cs_formats::table::Table::rows) {
                    if !matches!(kind.get("role"), Some(Value::Enum { name: "familiar", .. })) {
                        continue;
                    }
                    if let Some(Value::List(stances)) = kind.get("stances") {
                        required_stances.extend(stances.into_iter().filter_map(|value| match value {
                            Value::Enum { name, .. } => Some(name),
                            _ => None,
                        }));
                    } else {
                        required_stances.extend(["assist", "protect", "loot"]);
                    }
                }
                for stance in ["assist", "protect", "loot"] {
                    let path = format!("{group}/btn_stance_{stance}");
                    if required_stances.contains(stance) {
                        bindings.add(&path, Kind::Button);
                    } else {
                        bindings.hide_only(&path, Kind::Button);
                    }
                }
            }
        }
        "companion_commands" => bindings.sparse("img_nation_", 8, "FAM-070"),
        _ => {}
    }
}

#[derive(Clone)]
struct Search<'a> {
    ids: Option<&'a ProfileValue>,
    paths: Vec<&'a str>,
}

fn search<'a>(profile: &'a Profile, window: &str) -> Search<'a> {
    let value = profile
        .get("fam.windows")
        .and_then(|windows| field(windows, window));
    let search = value.and_then(|value| field(value, "search"));
    Search {
        ids: value.and_then(|value| field(value, "ids")),
        paths: paths(search, None).collect(),
    }
}

pub fn service_controls(profile: &Profile) -> Option<ProfileValue> {
    field(profile.get("fam.windows")?, "familiar_service").cloned()
}

pub fn service_control<T: Tree>(value: &ProfileValue, tree: &T, role: &str) -> Option<T::Id> {
    let search = Search {
        ids: field(value, "ids"),
        paths: paths(field(value, "search"), None).collect(),
    };
    let expected = if role.starts_with("a_slot_")
        || role.starts_with("s_count_")
        || role.starts_with("btn_")
        || role.starts_with("img_")
        || role.starts_with("edit_")
        || role.starts_with("text_")
        || role.starts_with("str_")
        || role.starts_with("txt_")
    {
        expected_kind(role)
    } else {
        Kind::Any
    };
    search.find(tree, tree.root()?, role, 0, &|node| expected.matches(node))
}

impl Search<'_> {
    fn find<T: Tree>(
        &self,
        tree: &T,
        root: T::Id,
        path: &str,
        nation: u32,
        kind: &dyn Fn(&NodeKind) -> bool,
    ) -> Option<T::Id> {
        let mapped = |path: &str| id_mapping(self.ids, path, nation);
        let roots: Vec<_> = if self.paths.is_empty() {
            vec![root]
        } else {
            self.paths
                .iter()
                .filter_map(|path| {
                    if path.eq_ignore_ascii_case("root") {
                        Some(root)
                    } else {
                        locate(tree, root, path, |_| true)
                    }
                })
                .collect()
        };
        if let Some(id) = mapped(path)
            && (path.contains('/') || id.contains('/'))
        {
            return child_path(tree, root, id, kind);
        }
        let Some((panel, children)) = path.split_once('/') else {
            let id = mapped(path).unwrap_or(path);
            return roots.iter().find_map(|&parent| locate(tree, parent, id, kind));
        };
        if let Some(id) = mapped(children.rsplit('/').next().unwrap_or(children))
            && id.contains('/')
        {
            return child_path(tree, root, id, kind);
        }
        let parent = self.find(tree, root, panel, nation, &|_| true)?;
        let mut parent = parent;
        let mut steps = children.split('/').peekable();
        while let Some(step) = steps.next() {
            let id = mapped(step).filter(|id| !id.contains('/')).unwrap_or(step);
            let last = steps.peek().is_none();
            parent = child_path(tree, parent, id, |node| !last || kind(node))?;
        }
        Some(parent)
    }
}

fn descendant<T: Tree>(
    tree: &T,
    root: T::Id,
    id: &str,
    kind: impl Fn(&NodeKind) -> bool + Copy,
) -> Option<T::Id> {
    tree.node(root)?.children().iter().rev().find_map(|&child| {
        let node = tree.node(child)?;
        if node.control_id.eq_ignore_ascii_case(id) && kind(node.kind) {
            Some(child)
        } else {
            descendant(tree, child, id, kind)
        }
    })
}

fn mall_authored<T: Tree>(name: &str, bindings: &mut Bindings<'_, T>) {
    if name != "mall" {
        return;
    }
    let tree = bindings.tree;
    for child in tree
        .node(bindings.root)
        .into_iter()
        .flat_map(|root| root.children())
    {
        let Some(node) = tree.node(*child) else { continue };
        let id = node.control_id;
        if id.to_ascii_lowercase().starts_with("img_currency_") {
            bindings.add(id, expected_kind("img_currency_"));
        } else if !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()) {
            bindings.add(id, Kind::Text);
        }
    }
}

fn boards(profile: &Profile) -> impl Iterator<Item = &str> {
    profile
        .list("mch.stall.styles")
        .unwrap_or_default()
        .iter()
        .filter_map(|row| field(row, "board").and_then(string))
        .filter(|name| !name.is_empty())
}

fn stalls_cells<T: Tree>(name: &str, profile: &Profile, bindings: &mut Bindings<'_, T>) {
    let Some(cells) = profile.get("mch.cells").and_then(|cells| field(cells, name)) else {
        return;
    };
    for role in ["stall", "copy", "board", "mall"] {
        for id in paths(field(cells, role), None) {
            bindings.add(id, Kind::Area);
        }
    }
    for role in ["stall_counts", "copy_counts", "mall_counts"] {
        for id in paths(field(cells, role), None) {
            bindings.add(id, Kind::Text);
        }
    }
}

fn is_window(name: &str, profile: &Profile) -> bool {
    STALLS.iter().any(|spec| spec.name == name)
        || name == "mall"
        || boards(profile).any(|board| board == name)
}

fn item_extras_authored<T: Tree>(name: &str, profile: &Profile, bindings: &mut Bindings<'_, T>) {
    match name {
        "preview" => {
            if crate::engine::merchant_profile::preview_store_action(profile).is_some() {
                bindings.add("btn_store", Kind::Button);
            } else {
                bindings.hide_only("btn_store", Kind::Button);
            }
            bindings.optional("btn_close", Kind::Button, "IXC-027");
            let tabs = profile.list("ixc.preview.tabs").unwrap_or_default();
            for index in 0..8 {
                let path = format!("btn_subtab_{index}");
                let listed = tabs.iter().any(|tab| {
                    let Some(ProfileValue::List(subtabs)) = field(tab, "sub_tabs") else {
                        return false;
                    };
                    subtabs
                        .iter()
                        .any(|subtab| field(subtab, "sub_tab") == Some(&ProfileValue::Int(index)))
                });
                if listed {
                    bindings.add(&path, Kind::Button);
                    for label in paths(profile.get("ixc.preview.subtab_label_controls"), None) {
                        bindings.add(&format!("{path}/{label}"), Kind::Text);
                    }
                } else {
                    bindings.hide_only(&path, Kind::Button);
                }
            }
        }
        "preview_tabs" => {
            let tabs = profile.list("ixc.preview.tabs").unwrap_or_default();
            for index in 0..8 {
                let path = format!("btn_tab_{index}");
                if tabs
                    .iter()
                    .any(|tab| field(tab, "tab") == Some(&ProfileValue::Int(index)))
                {
                    bindings.add(&path, Kind::Button);
                } else {
                    bindings.hide_only(&path, Kind::Button);
                }
            }
            if let Some(marker) = profile.str("ixc.preview.tab_marker") {
                bindings.add(marker, Kind::Image);
            }
        }
        "showcase" => {
            for path in paths(profile.get("ixc.showcase.name_controls"), None) {
                bindings.add(path, Kind::Text);
            }
        }
        "char_seal" => {
            // IXC-044: candidate slot numbers can be sparse.
            // HUD-007 rule 3: the code panel's cancel is used only while the setting allows cancelling.
            if profile.bool("ixc.seal.code_cancellable").unwrap_or(true) {
                bindings.optional("base_code/btn_cancel", Kind::Button, "IXC-044");
                bindings
                    .result
                    .gate("base_code/btn_cancel", "ixc.seal.code_cancellable is true");
            }
            bindings.sparse("base_pick/btn_slot_", 16, "IXC-044");
            bindings.sparse("base_release/btn_slot_", 16, "IXC-044");
        }
        "fortune" => {
            bindings.optional("btn_close", Kind::Button, "IXC-066");
            for page in ["pick", "card", "result"] {
                for id in paths(profile.get(&format!("ixc.fortune.fade_strings.{page}")), None) {
                    bindings.add(&format!("base_{page}/{id}"), Kind::Text);
                }
            }
            // IXC-060 and IXC-064: card picks, lines and stars use the controls the layout contains.
            bindings.sparse("base_pick/btn_card_", 32, "IXC-060");
            bindings.sparse("base_result/str_line_", 8, "IXC-064");
            bindings.sparse("base_result/img_star_", 8, "IXC-064");
            for id in paths(profile.get("ixc.fortune.loops"), Some("control")) {
                bindings.add(&format!("base_card/{id}"), expected_kind("img_loop"));
            }
            if let Some(id) = profile
                .get("ixc.fortune.final")
                .and_then(|row| field(row, "control"))
                .and_then(string)
            {
                bindings.add(&format!("base_result/{id}"), expected_kind("img_final"));
            }
        }
        _ => {}
    }
    let cells = match name {
        "preview" => profile.get("ixc.cells.preview"),
        "char_seal_items" => profile.get("ixc.cells.char_seal_items"),
        "char_seal_info" => profile.get("ixc.cells.char_seal_info"),
        _ => None,
    };
    // Configured cells and strings use their declared kinds regardless of their IDs.
    for (role, row_field, kind) in [
        ("entries", None, Kind::Area),
        ("entry_names", None, Kind::Text),
        ("entry_texts", None, Kind::Text),
        ("copy", None, Kind::Area),
        ("copy_counts", None, Kind::Text),
        ("places", Some("control"), Kind::Area),
        ("place_counts", Some("control"), Kind::Text),
    ] {
        for id in paths(cells.and_then(|cells| field(cells, role)), row_field) {
            bindings.add(id, kind);
        }
    }
    if name == "char_seal_info" {
        if let Some(id) = profile.str("ixc.seal.info.single_cell") {
            bindings.add(id, Kind::Area);
        }
        for id in paths(profile.get("ixc.seal.info.strings"), Some("control")) {
            bindings.add(id, Kind::Text);
        }
        for row in profile.list("ixc.seal.info.page_labels").unwrap_or_default() {
            for id in paths(field(row, "controls"), None) {
                bindings.add(id, Kind::Text);
            }
        }
    }
}

pub fn sale_cells(profile: &Profile) -> Vec<(usize, &str, String)> {
    let rows = profile
        .int("blc.board.rows")
        .or_else(|| profile.int("sale_board.page_rows"))
        .unwrap_or(20) as u16;
    let columns = match profile.list("blc.board.columns") {
        Some(columns) => columns
            .iter()
            .filter_map(|column| {
                let ProfileValue::Int(first) = field(column, "first")? else {
                    return None;
                };
                Some((string(field(column, "content")?)?, *first as u16))
            })
            .collect(),
        None => vec![("name", 0), ("title", rows), ("price", 2 * rows)],
    };
    columns
        .into_iter()
        .flat_map(|(content, first)| {
            (0..rows).filter_map(move |row| {
                Some((
                    usize::from(row),
                    content,
                    format!("text_{:02}", first.checked_add(row)?),
                ))
            })
        })
        .collect()
}

fn sale_rows<T: Tree>(name: &str, profile: &Profile, bindings: &mut Bindings<'_, T>) {
    if name == "sale_board" {
        for (_, _, path) in sale_cells(profile) {
            bindings.add(&path, Kind::Text);
        }
    }
}

pub fn paths<'a>(
    value: Option<&'a ProfileValue>,
    field_name: Option<&'a str>,
) -> impl Iterator<Item = &'a str> {
    let entries = match value {
        Some(ProfileValue::List(entries)) => entries.as_slice(),
        _ => &[],
    };
    entries.iter().filter_map(move |entry| match field_name {
        Some(name) => field(entry, name).and_then(string),
        None => string(entry),
    })
}

pub fn resolve_control<T: Tree>(
    key: &str,
    window: &str,
    profile: &Profile,
    tree: &T,
    canonical: &str,
    kind: impl Fn(&NodeKind) -> bool,
) -> Option<T::Id> {
    resolve_control_for(key, window, profile, tree, canonical, 0, kind)
}

fn resolve_control_for<T: Tree>(
    key: &str,
    window: &str,
    profile: &Profile,
    tree: &T,
    canonical: &str,
    nation: u32,
    kind: impl Fn(&NodeKind) -> bool,
) -> Option<T::Id> {
    let root = tree.root()?;
    let config = profile.get(key).and_then(|windows| field(windows, window));
    let remap = |path: &str| id_mapping(config.and_then(|row| field(row, "ids")), path, nation);
    let search = config.and_then(|row| field(row, "search"));
    let groups = || {
        let configured = paths(search, None).filter_map(|group| {
            if group.eq_ignore_ascii_case("root") {
                Some(root)
            } else {
                child_path(tree, root, group, |kind| Kind::Window.matches(kind))
            }
        });
        search.is_none().then_some(root).into_iter().chain(configured)
    };
    resolve_path(tree, root, groups, remap, canonical, &kind)
}

pub(super) fn resolve_path<'a, T: Tree, I: Iterator<Item = T::Id>>(
    tree: &T,
    root: T::Id,
    groups: impl Fn() -> I,
    remap: impl Fn(&str) -> Option<&'a str> + Copy,
    canonical: &str,
    kind: &dyn Fn(&NodeKind) -> bool,
) -> Option<T::Id> {
    if let Some(mapped) = remap(canonical)
        && (canonical.contains('/') || mapped.contains('/'))
    {
        return child_path(tree, root, mapped, kind);
    }
    if let Some((panel, rest)) = canonical.split_once('/') {
        if let Some(mapped) = remap(rest.rsplit('/').next().unwrap_or(rest))
            && mapped.contains('/')
        {
            return child_path(tree, root, mapped, kind);
        }
        let mut parent = resolve_path(tree, root, groups, remap, panel, &|_| true)?;
        let mut steps = rest.split('/').peekable();
        while let Some(step) = steps.next() {
            let id = remap(step).filter(|id| !id.contains('/')).unwrap_or(step);
            let last = steps.peek().is_none();
            parent = child_path(tree, parent, id, |node| !last || kind(node))?;
        }
        return Some(parent);
    }
    let mapped = remap(canonical).unwrap_or(canonical);
    groups().find_map(|group| child_path(tree, group, mapped, kind))
}

fn locate<T: Tree>(
    tree: &T,
    root: T::Id,
    id: &str,
    kind: impl Fn(&NodeKind) -> bool + Copy,
) -> Option<T::Id> {
    if id.is_empty() {
        None
    } else if id.contains('/') {
        child_path(tree, root, id, kind)
    } else {
        descendant(tree, root, id, kind)
    }
}

pub fn expected_kind(path: &str) -> Kind {
    let id = path.rsplit('/').next().unwrap_or(path);
    match id.split('_').next().unwrap_or(id) {
        "area" | "a" => Kind::Area,
        "btn" => Kind::Button,
        "edit" => Kind::Entry,
        "img" => Kind::Image,
        "list" => Kind::List,
        "bar" => Kind::Progress,
        "base" | "group" => Kind::Window,
        _ => Kind::Text,
    }
}

struct Bindings<'a, T: Tree> {
    tree: &'a T,
    root: T::Id,
    nation: u32,
    result: Expanded<T::Id>,
    familiar: Option<Search<'a>>,
    registry: Option<(&'static str, &'a str, &'a Profile)>,
}

impl<T: Tree> Bindings<'_, T> {
    fn find(&self, path: &str, kind: Kind) -> Option<T::Id> {
        let matches = |node: &NodeKind| kind.matches(node);
        if let Some((key, window, profile)) = self.registry {
            return resolve_control_for(key, window, profile, self.tree, path, self.nation, matches);
        }
        self.familiar.as_ref().map_or_else(
            || child_path(self.tree, self.root, path, matches),
            |search| search.find(self.tree, self.root, path, self.nation, &matches),
        )
    }

    fn add(&mut self, path: &str, kind: Kind) {
        let node = self.find(path, kind);
        self.result.push(path, kind, Requirement::Required, node);
    }

    fn optional(&mut self, path: &str, kind: Kind, rule: &'static str) {
        let node = self.find(path, kind);
        self.result.push(path, kind, Requirement::Optional { rule }, node);
    }

    fn hide_only(&mut self, path: &str, kind: Kind) {
        let node = self.find(path, kind);
        self.result.push(path, kind, Requirement::HideOnly, node);
    }

    fn sparse(&mut self, prefix: &str, count: u16, rule: &'static str) {
        self.series(prefix, count, Requirement::Optional { rule }, None);
    }

    fn run(&mut self, prefix: &str, count: u16, count_prefix: Option<&str>) {
        self.series(prefix, count, Requirement::Run, count_prefix);
    }

    fn mapping(&self) -> Option<&ProfileValue> {
        self.familiar.as_ref().and_then(|search| search.ids).or_else(|| {
            let (key, name, profile) = self.registry?;
            field(field(profile.get(key)?, name)?, "ids")
        })
    }

    fn series_paths(&self, binding: Binding<'_>) -> Vec<String> {
        binding.paths_with_mappings(
            self.nation,
            |path| self.find(path, binding.kind).is_some(),
            super::mapping_keys(self.mapping(), self.nation),
        )
    }

    fn series(&mut self, prefix: &str, count: u16, requirement: Requirement, count_prefix: Option<&str>) {
        let pattern = format!("{prefix}{{0..{count}}}");
        let binding = Binding::new(&pattern, expected_kind(prefix), requirement);
        for path in self.series_paths(binding) {
            let node = self.find(&path, binding.kind);
            if node.is_some()
                && let Some(count_prefix) = count_prefix
                && let Some(index) = path.strip_prefix(prefix)
            {
                self.add(&format!("{count_prefix}{index}"), Kind::Text);
            }
            self.result.push(path, binding.kind, binding.requirement, node);
        }
    }
}

pub fn expand<T: Tree>(tree: &T, profile: &Profile, name: &str) -> Expanded<T::Id> {
    expand_for(tree, profile, name, 0, &BTreeMap::new())
}

pub fn expand_for<T: Tree>(
    tree: &T,
    profile: &Profile,
    name: &str,
    nation: u32,
    tables: &BTreeMap<String, Table>,
) -> Expanded<T::Id> {
    let mut result = Expanded::default();
    let Some(root) = tree.root() else { return result };
    if name == "preview_tabs" && profile.str("ixc.preview.tab_layout").is_none() {
        return result;
    }
    let familiar = FAMILIARS
        .iter()
        .any(|spec| spec.name == name)
        .then(|| search(profile, name));
    let registry = if is_window(name, profile) {
        Some("mch.windows")
    } else if name.starts_with("sale_board") {
        Some("blc.windows")
    } else if ITEM_EXTRAS.iter().any(|spec| spec.name == name) {
        Some("ixc.windows")
    } else {
        None
    };
    let model_area = crate::engine::familiar_profile::model_area(profile, name);
    let service = (name == "familiar_service")
        .then(|| crate::engine::items_ui::layouts::Layouts::new(profile, |key| tables.get(key)));
    for fixed in specs()
        .filter(|spec| spec.name == name)
        .map(|spec| spec.controls)
        .chain(boards(profile).filter(|&board| board == name).map(|_| ""))
    {
        let mut bindings = Bindings {
            tree,
            root,
            nation,
            result: Expanded::default(),
            familiar: familiar.clone(),
            registry: registry.map(|key| (key, name, profile)),
        };
        if let Some(service) = &service {
            for (path, kind, mark) in service.familiar_service_bindings() {
                let node = bindings.find(&path, kind);
                bindings.result.push(path, kind, mark, node);
            }
            if service.bag_size().is_none() {
                bindings.run("a_slot_", u16::MAX, Some("s_count_"));
            }
        }
        for path in fixed.split_ascii_whitespace() {
            // MCH-001: the mall balance, the shop's money button and weight in the mall (Q-1662), the stall
            // buyer title and close button, and the setup window's total and money (Q-2472) are optional.
            if matches!(
                (name, path),
                ("mall", "text_balance" | "btn_close" | "btn_gold" | "text_weight")
                    | ("stall_buy", "text_title" | "btn_close")
                    | ("stall_setup", "text_total" | "text_money")
            ) {
                bindings.optional(path, expected_kind(path), "MCH-001");
            } else if (name, path) == ("familiar_state", "img_familiar") && model_area.is_some() {
                // FAM-032A (Q-2416): a page whose familiar model stands in an area needs no `img_familiar`.
                bindings.optional(path, Kind::Image, "FAM-032A");
            } else {
                bindings.add(path, expected_kind(path));
            }
        }
        familiars_authored(name, &mut bindings, tables.get("companion_kinds"));
        // FAM-032A (Q-2416): the area named in `fam.model_area` for this page.
        if let Some(area) = model_area {
            bindings.add(area, Kind::Area);
        }
        mall_authored(name, &mut bindings);
        item_extras_authored(name, profile, &mut bindings);
        stalls_cells(name, profile, &mut bindings);
        sale_rows(name, profile, &mut bindings);
        let mut expanded = std::mem::take(&mut bindings.result);
        let ids = bindings.mapping();
        expanded.apply_mappings(|path| id_mapping(ids, path, nation));
        result.bindings.extend(expanded.bindings);
    }
    result
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::engine::ui_bindings::LayoutTree;

    // MCH-001, Q-1662: the mall takes the shop's controls, but its money button and weight are optional there.
    #[test]
    fn q1662_mch_001_mall_money_button_and_weight_are_optional() {
        let layout = cs_formats::layout::read(
            b"format=1\ndesign_size=[100,100]\n[root]\nkind='window'\nrect=[0,0,100,100]\n\
              [[root.children]]\nkind='button'\nid='btn_page_up'\nrect=[0,0,10,10]\n",
        )
        .unwrap();
        let tree = LayoutTree::new(&layout.root);
        let schema = crate::engine::profile_schema().unwrap();
        let tables = crate::engine::engine_tables().unwrap();
        let profile = Profile::defaults(&schema, &tables);
        let mall = expand(&tree, &profile, "mall");
        let required: Vec<_> = mall.missing_required().collect();
        for path in ["btn_gold", "text_weight"] {
            assert!(!required.contains(&path), "{path} is required: {required:?}");
            assert!(
                mall.missing_optional().any(|entry| entry == (path, "MCH-001")),
                "{path} is not an optional MCH-001 control"
            );
        }
        // The other shop controls the mall shares stay required.
        assert!(required.contains(&"btn_page_down"), "{required:?}");
        assert!(!required.contains(&"btn_page_up"), "{required:?}");
    }

    fn companions_profile(settings: &str) -> Profile {
        let source = crate::MemorySource::new()
            .with(
                crate::MANIFEST_ID,
                "name='fam-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['companions_ui']",
            )
            .with(crate::engine::familiar_profile::FILE, settings);
        let schema = crate::engine::profile_schema().unwrap();
        let tables = crate::engine::engine_tables().unwrap();
        Profile::load(&source, &schema, &tables).unwrap()
    }

    // FAM-032A (Q-2416): a page named in `fam.model_area` binds its area, and the state page then needs no
    // `img_familiar`; by default the area is not looked up and `img_familiar` stays required.
    #[test]
    fn q2416_fam_032a_model_area_binds_and_frees_img_familiar() {
        let layout = cs_formats::layout::read(
            b"format=1\ndesign_size=[100,100]\n[root]\nkind='window'\nrect=[0,0,100,100]\n\
              [[root.children]]\nkind='area'\nid='area_pet'\nrect=[0,0,40,40]\narea_kind='fixture'\n",
        )
        .unwrap();
        let tree = LayoutTree::new(&layout.root);
        let model =
            companions_profile("[fam.model_area]\nfamiliar_state='area_pet'\nfamiliar_items='area_pet'");
        let defaults = companions_profile("");
        let bound = |expanded: &Expanded<_>, path: &str| {
            expanded
                .bindings
                .iter()
                .any(|binding| binding.path == path && binding.node.is_some())
        };
        for page in ["familiar_state", "familiar_items"] {
            let expanded = expand(&tree, &model, page);
            assert!(bound(&expanded, "area_pet"), "{page}");
            let required: Vec<_> = expanded.missing_required().collect();
            assert!(!required.contains(&"img_familiar"), "{page}: {required:?}");
            let expanded = expand(&tree, &defaults, page);
            assert!(
                expanded.bindings.iter().all(|binding| binding.path != "area_pet"),
                "{page}"
            );
        }
        assert!(
            expand(&tree, &model, "familiar_state")
                .missing_optional()
                .any(|entry| entry == ("img_familiar", "FAM-032A"))
        );
        let required: Vec<_> = expand(&tree, &defaults, "familiar_state")
            .missing_required()
            .map(str::to_owned)
            .collect();
        assert!(required.iter().any(|path| path == "img_familiar"), "{required:?}");
        // A named area missing from the layout is reported.
        let empty = cs_formats::layout::read(
            b"format=1\ndesign_size=[100,100]\n[root]\nkind='window'\nrect=[0,0,100,100]\n",
        )
        .unwrap();
        let required: Vec<_> = expand(&LayoutTree::new(&empty.root), &model, "familiar_items")
            .missing_required()
            .map(str::to_owned)
            .collect();
        assert!(required.iter().any(|path| path == "area_pet"), "{required:?}");
    }

    // MCH-001, Q-2472: the stall setup's total and money texts are optional, bound as texts when the layout has them.
    #[test]
    fn q2472_mch_001_stall_setup_total_and_money_are_optional_texts() {
        let schema = crate::engine::profile_schema().unwrap();
        let tables = crate::engine::engine_tables().unwrap();
        let profile = Profile::defaults(&schema, &tables);
        let bare = cs_formats::layout::read(
            b"format=1\ndesign_size=[100,100]\n[root]\nkind='window'\nrect=[0,0,100,100]\n",
        )
        .unwrap();
        let setup = expand(&LayoutTree::new(&bare.root), &profile, "stall_setup");
        let required: Vec<_> = setup.missing_required().collect();
        assert!(required.contains(&"btn_ok"), "{required:?}");
        for path in ["text_total", "text_money"] {
            assert!(!required.contains(&path), "{path} is required: {required:?}");
            assert!(
                setup.missing_optional().any(|entry| entry == (path, "MCH-001")),
                "{path} is not an optional MCH-001 control"
            );
        }
        let texts = cs_formats::layout::read(
            b"format=1\ndesign_size=[100,100]\n[root]\nkind='window'\nrect=[0,0,100,100]\n\
              [[root.children]]\nkind='text'\nid='text_total'\nrect=[0,0,10,10]\nfont={role='default',size=12}\n\
              [[root.children]]\nkind='text'\nid='text_money'\nrect=[0,10,10,20]\nfont={role='default',size=12}\n",
        )
        .unwrap();
        let setup = expand(&LayoutTree::new(&texts.root), &profile, "stall_setup");
        for path in ["text_total", "text_money"] {
            assert!(
                !setup.missing_optional().any(|(missing, _)| missing == path),
                "{path} is not bound"
            );
        }
    }
}
