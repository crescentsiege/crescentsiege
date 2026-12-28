//! UIS-023 run-time text (Q-1736, Q-1739): a text control a rule sets text in never shows its layout text.
//!
//! Run on each window tree as it is built ([TreeBuilt]), [RuntimeText] blanks every text control bound for that
//! window ([WindowTable]: HUD-001 and the other binding tables), so each stays blank until its behaviour sets text; a
//! behaviour that sets `None` later still gets the layout's text. A control a rule only shows, hides, fades or places
//! keeps its layout text, as does a control of a rule that keeps it ([KEEPS_LAYOUT_TEXT], [RuntimeText::new]).

use std::collections::BTreeMap;

use cs_formats::{
    layout::NodeKind,
    table::{Table, Value},
};
use cs_profile::{
    Profile,
    engine::ui_bindings::{
        Kind, Requirement, WindowTable,
        companion::paths,
        foundation::{field, profile_str},
    },
};
use cs_ui::{
    tree::UiTree,
    windows::{BuiltFrom, TreeBuilt},
};

/// The content tables [WindowTable] reads; the hook keeps copies of these only.
const BINDING_TABLES: &[&str] = &[
    "board_sections",
    "companion_kinds",
    cs_profile::engine::companion_tables::CURRENCIES,
    "inventory_areas",
    "item_services",
    "npc_menus",
    "skill_trees",
    "world_map_pages",
];

/// Bound text controls that keep their layout text: the window, the canonical path and the rule. In a window or
/// path, `*` stands for any run of characters. First the rules that keep the layout text; then controls a rule only
/// shows, hides, fades or places, or uses as a hidden template; then a control no rule sets text in.
const KEEPS_LAYOUT_TEXT: &[(&str, &str, &str)] = &[
    ("notice", "txt_event_heading", "HLP-052"),
    ("reset_bill", "string_info", "NQP-031"),
    ("story_bottom", "txt_skip", "NQP-051"),
    ("war_timer", "str_note", "WKC-020"),
    ("report_check", "btn_doing*/text_forward", "WKC-081"),
    ("report_check", "btn_doing*/text_back", "WKC-081"),
    ("ruler_choice", "text_against", "WKC-090"),
    ("preview", "btn_subtab_*/*", "IXC-021"),
    ("helper", "txt_default", "NQP-048"),
    ("helper", "txt_back", "NQP-048"),
    ("quest_tracker", "txt_line", "NQP-049"),
    ("report_check", "text_waring", "WKC-081"),
    ("arena_lobby", "text_team_*", "WKC-075"),
    ("treasury", "str_checktax", "WKC-097"),
    ("treasury", "str_taxchange", "WKC-097"),
    ("treasury", "str_taxcollection", "WKC-097"),
    ("treasury", "str_tribute", "WKC-097"),
    ("treasury", "str_in", "WKC-097"),
    ("treasury", "str_close", "WKC-097"),
    ("room", "btn_secret_change/text_btn_secret", "CSC-152"),
    ("room", "text_secret", "CSC-152"),
    ("room_enter", "text_secret", "CSC-152"),
    ("symbol_preview", "*", "CSC-083"),
    ("familiar_items", "group_feed_confirm/text_msg", "FAM-034"),
    ("fortune", "base_pick/str_hint", "IXC-060"),
    // CSC-135 (Q-2486): the letter's hint is only shown and hidden; it draws its layout text.
    ("mail", "group_mailsend/str_warning", "CSC-135"),
    ("*", "str_label", "IWN-086"),
    ("room", "text_name", "CSC-001"),
];

/// The fortune strings IXC-062 to IXC-064 set; the other fortune strings only fade (IXC-061).
const FORTUNE_TEXT: &[&str] = &[
    "base_card/str_greeting",
    "base_result/str_title",
    "base_result/str_line_*",
];

/// What the UIS-023 hook needs: the profile, the binding tables and the keep entries the profile names.
pub(crate) struct RuntimeText {
    profile: Profile,
    tables: BTreeMap<String, Table>,
    /// Keep entries named by the profile or tables, as [KEEPS_LAYOUT_TEXT]'s, lower case.
    keeps: Vec<(String, String, &'static str)>,
}

impl RuntimeText {
    pub(crate) fn new(profile: &Profile, tables: &BTreeMap<String, Table>) -> Self {
        let tables: BTreeMap<_, _> = BINDING_TABLES
            .iter()
            .filter_map(|&name| {
                // A table is immutable and not `Clone`: the hook reads its own copy of the compiled bytes.
                let table = Table::from_bytes(tables.get(name)?.as_bytes()).ok()?;
                Some((name.to_owned(), table))
            })
            .collect();
        let mut keeps = Vec::new();
        let mut keep = |window: &str, path: &str, rule| {
            keeps.push((window.to_ascii_lowercase(), path.to_ascii_lowercase(), rule));
        };
        // HLP-016: a page view's `line` is the hidden line template and its `back` only takes clicks.
        for view in profile
            .list("nqp.helper.page_view")
            .unwrap_or_default()
            .iter()
            .chain(profile.get("nqp.helper.faq_view"))
        {
            for role in ["line", "back"] {
                if let Some(path) = field(view, role).and_then(profile_str) {
                    keep("helper", path, "HLP-016");
                }
            }
        }
        // CSC-040: `ClanPoints` sets the fields of `clans.points.fields`; the window's other texts keep theirs.
        let fields: Vec<_> = paths(profile.get("clans.points.fields"), Some("control")).collect();
        for path in ["text_realm", "text_clan"] {
            if !fields.iter().any(|field| field.eq_ignore_ascii_case(path)) {
                keep("clan_points", path, "CSC-040");
            }
        }
        // IXC-061: fade strings only fade.
        for page in ["pick", "card", "result"] {
            for id in paths(profile.get(&format!("ixc.fortune.fade_strings.{page}")), None) {
                let path = format!("base_{page}/{id}");
                if !FORTUNE_TEXT.iter().any(|pattern| glob(pattern, &path)) {
                    keep("fortune", &path, "IXC-061");
                }
            }
        }
        // IXC-050: the page labels are shown or hidden by class.
        for row in profile.list("ixc.seal.info.page_labels").unwrap_or_default() {
            for path in paths(field(row, "controls"), None) {
                keep("char_seal_info", path, "IXC-050");
            }
        }
        // IWN-032: titles are recoloured only; IWN-030: tab buttons.
        let rows = cs_profile::engine::items_ui::Rows::from_profile(profile);
        for title in &rows.status_titles {
            keep("status_page", &title.control, "IWN-032");
        }
        for tab in &rows.status_tabs {
            for path in std::iter::once(&tab.control).chain(&tab.active) {
                keep("status", path, "IWN-030");
            }
        }
        // IWN-061 and MCH-060: a null menu title or choice label gives the layout caption.
        for row in tables.get("npc_menus").into_iter().flat_map(Table::rows) {
            let window = match row.get("window") {
                Some(Value::Str(window) | Value::Enum { name: window, .. }) => window,
                _ => "npc_menu",
            };
            keep(window, "Text_Title", "IWN-061");
            if let Some(Value::List(choices)) = row.get("choices") {
                for fields in choices.iter().filter_map(|choice| choice.record_fields()) {
                    for (name, value) in fields {
                        if let ("control" | "label_control", Value::Str(path)) = (name, value) {
                            keep(window, path, "MCH-060");
                        }
                    }
                }
            }
        }
        keep("npc_menu", "Text_Title", "IWN-061");
        Self {
            profile: profile.clone(),
            tables,
            keeps,
        }
    }

    /// The rule that keeps this bound control's layout text, if any.
    pub(crate) fn keeps(&self, window: &str, path: &str) -> Option<&'static str> {
        KEEPS_LAYOUT_TEXT
            .iter()
            .find(|&&(name, control, _)| glob(name, window) && glob(control, path))
            .map(|&(_, _, rule)| rule)
            .or_else(|| {
                self.keeps
                    .iter()
                    .find(|(name, control, _)| {
                        name.eq_ignore_ascii_case(window) && control.eq_ignore_ascii_case(path)
                    })
                    .map(|&(_, _, rule)| rule)
            })
    }

    /// Blanks the text controls bound for `from.window` that a rule sets text in.
    pub(crate) fn blank(&self, from: &BuiltFrom<'_>, tree: &mut UiTree) {
        let Some(nation) = tree.nation() else {
            return;
        };
        let bindings = WindowTable::new(&self.profile, &self.tables).expand(from.window, nation, from.layout);
        for binding in bindings.bindings {
            if binding.requirement == Requirement::HideOnly
                || !matches!(binding.kind, Kind::Text | Kind::TextOrList | Kind::TextOrButton)
                || self.keeps(from.window, &binding.path).is_some()
            {
                continue;
            }
            if let Some(node) = binding
                .node
                .and_then(|path| from.node(tree, &path))
                .and_then(|id| tree.node_mut(id))
                && matches!(node.kind, NodeKind::Text(_))
                && node.text.is_none()
            {
                node.text = Some(String::new());
            }
        }
    }

    /// The [TreeBuilt] hook that applies [Self::blank].
    pub(crate) fn hook(self) -> TreeBuilt {
        TreeBuilt::new(move |from, tree| self.blank(from, tree))
    }
}

/// Whether `text` matches `pattern`, ignoring ASCII case, where `*` stands for any run of characters.
fn glob(pattern: &str, text: &str) -> bool {
    let (pattern, text) = (pattern.to_ascii_lowercase(), text.to_ascii_lowercase());
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = text.strip_prefix(first) else {
        return false;
    };
    let mut parts: Vec<_> = parts.collect();
    let Some(last) = parts.pop() else {
        return rest.is_empty();
    };
    for part in parts {
        let Some(after) = rest.find(part).and_then(|at| rest.get(at + part.len()..)) else {
            return false;
        };
        rest = after;
    }
    rest.len() >= last.len() && rest.ends_with(last)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use cs_formats::layout::{self, registry};
    use cs_profile::{
        MemorySource,
        engine::{engine_tables, profile_schema},
    };
    use cs_ui::windows::WindowManager;

    /// Builds each `(window, controls)` from a layout whose text controls all carry design text, through the UIS-023
    /// hook, and returns each control's live text by window.
    fn built(
        windows: &[(&str, &[&str])],
        parts: &[(&str, &str)],
    ) -> BTreeMap<(String, String), Option<String>> {
        let registry: String = windows
            .iter()
            .map(|(name, _)| format!("[{name}]\nlayout='ui/{name}.cslayout'\n"))
            .collect();
        let manifest = format!(
            "name='runtime-text'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=[{}]\n",
            parts
                .iter()
                .map(|(part, _)| format!("'{part}'"))
                .collect::<Vec<_>>()
                .join(",")
        );
        let mut source = MemorySource::new()
            .with(cs_profile::MANIFEST_ID, manifest)
            .with(registry::ASSET_ID, registry.clone());
        for (part, values) in parts {
            source.insert(format!("profile/{part}.toml"), *values);
        }
        let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
        let mut ui = WindowManager::new(
            registry::read(registry.as_bytes()).unwrap(),
            [800, 600],
            Default::default(),
        )
        .unwrap()
        .with_tree_built(RuntimeText::new(&profile, &BTreeMap::new()).hook());
        let mut texts = BTreeMap::new();
        for (name, controls) in windows {
            let mut layout =
                String::from("format=1\ndesign_size=[800,600]\n[root]\nkind='window'\nrect=[0,0,400,300]\n");
            let text = |id: &str, top: usize| {
                format!(
                    "id='{id}'\nkind='text'\nrect=[0,{top},400,{}]\nfont={{role='ui',size=12}}\n\
                     text={{literal='Design {id}'}}\n",
                    top + 20
                )
            };
            let mut groups: Vec<(&str, Vec<&str>)> = Vec::new();
            for path in *controls {
                match path.split_once('/') {
                    Some((group, id)) => match groups.iter_mut().find(|(name, _)| *name == group) {
                        Some((_, children)) => children.push(id),
                        None => groups.push((group, vec![id])),
                    },
                    None => groups.push((path, Vec::new())),
                }
            }
            for (index, (id, children)) in groups.into_iter().enumerate() {
                let top = index * 20;
                if children.is_empty() {
                    layout.push_str(&format!("[[root.children]]\n{}", text(id, top)));
                } else {
                    layout.push_str(&format!(
                        "[[root.children]]\nid='{id}'\nkind='window'\nrect=[0,{top},400,{}]\n",
                        top + 20
                    ));
                    for child in children {
                        layout.push_str(&format!("[[root.children.children]]\n{}", text(child, top)));
                    }
                }
            }
            ui.insert_layout(
                format!("ui/{name}.cslayout"),
                layout::read(layout.as_bytes()).unwrap(),
            );
            let id = ui.create(name, 1).unwrap();
            let tree = &ui.window(id).unwrap().tree;
            for path in *controls {
                let node = tree.find(path.split('/')).unwrap();
                texts.insert(
                    ((*name).to_owned(), (*path).to_owned()),
                    tree.node(node).unwrap().text.clone(),
                );
            }
        }
        texts
    }

    fn blank(texts: &BTreeMap<(String, String), Option<String>>, window: &str, path: &str) -> bool {
        let text = texts.get(&(window.to_owned(), path.to_owned())).unwrap();
        match text.as_deref() {
            Some("") => true,
            None => false,
            Some(other) => panic!("{window}/{path} holds {other:?}"),
        }
    }

    // UIS-023 (Q-1739): a text control any binding table names and a rule sets text in starts blank; a control a
    // rule keeps or only shows, hides or places keeps its layout text, as does an unbound label.
    #[test]
    fn uis_023_bound_text_outside_hud_001_starts_blank_and_kept_controls_keep_layout_text() {
        let texts = built(
            &[
                ("reset_bill", &["string_gold", "string_info", "str_caption"]),
                ("war_timer", &["str_time", "str_note"]),
                (
                    "treasury",
                    &["str_notice", "str_notice2", "str_checktax", "str_close"],
                ),
                (
                    "report_check",
                    &[
                        "text_target",
                        "text_waring",
                        "btn_doing0/text_forward",
                        "btn_doing0/text_back",
                    ],
                ),
                ("room", &["text_room_name", "text_secret", "text_name"]),
                ("quest_tracker", &["str_title", "txt_line"]),
            ],
            &[],
        );
        for (window, path) in [
            ("reset_bill", "string_gold"),
            ("war_timer", "str_time"),
            ("treasury", "str_notice"),
            ("treasury", "str_notice2"),
            ("report_check", "text_target"),
            ("room", "text_room_name"),
            ("quest_tracker", "str_title"),
        ] {
            assert!(blank(&texts, window, path), "{window}/{path} starts blank");
        }
        for (window, path) in [
            ("reset_bill", "string_info"),
            ("reset_bill", "str_caption"),
            ("war_timer", "str_note"),
            ("treasury", "str_checktax"),
            ("treasury", "str_close"),
            ("report_check", "text_waring"),
            ("report_check", "btn_doing0/text_forward"),
            ("report_check", "btn_doing0/text_back"),
            ("room", "text_secret"),
            ("room", "text_name"),
            ("quest_tracker", "txt_line"),
        ] {
            assert!(
                !blank(&texts, window, path),
                "{window}/{path} keeps its layout text"
            );
        }
    }

    // UIS-023 (Q-1739), CSC-040: the clan points fields the profile names are set at run time and start blank; the
    // window's other bound text keeps its layout text.
    #[test]
    fn uis_023_profile_named_fields_start_blank_and_the_others_keep_layout_text() {
        let texts = built(
            &[("clan_points", &["text_realm", "text_clan"])],
            &[(
                "clans",
                "points.fields = [{ control = 'text_clan', text = 'clans.balance' }]\n",
            )],
        );
        assert!(blank(&texts, "clan_points", "text_clan"));
        assert!(!blank(&texts, "clan_points", "text_realm"));
    }
}
