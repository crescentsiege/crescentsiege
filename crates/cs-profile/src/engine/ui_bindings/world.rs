//! War, arena, election and siege windows (WKC-001).
use super::{
    Expanded, Kind, Requirement, Tree, find_control,
    foundation::{field, profile_str},
    id_mapping,
};
use crate::{Profile, ProfileValue};
use cs_formats::table::{Table, Value};
use std::{collections::BTreeMap, ops::RangeInclusive};

const ROW_CLOAK_SHOP: WindowSpec = WindowSpec::new(
    "cloak_shop",
    &[
        "btn_prev",
        "btn_next",
        "text_page",
        "text_grade",
        "btn_buy",
        "btn_close",
    ],
)
.authored_rows(&[&["btn_cloak{n}", "img_cloak{n}", "text_name{n}", "text_price{n}"]]);

const GRID_CLOAK_SHOP: WindowSpec = WindowSpec::new(
    "cloak_shop",
    &[
        "btn_base_prev",
        "btn_base_next",
        "text_base_page",
        "img_current",
        "img_current_back",
        "area_current",
        "area_char",
        "btn_turn_left",
        "btn_turn_right",
        "text_price",
        "text_grade",
        "btn_buy",
        "btn_close",
    ],
)
.authored_rows(&[
    &["area_base{n}", "img_base{n}"],
    &["area_pattern{n}", "img_pattern{n}", "img_pattern_back{n}"],
])
// WKC-110 (Q-2499): the pattern pages, used when both buttons are bound.
.optional(
    "WKC-110",
    &["btn_pattern_prev", "btn_pattern_next", "text_pattern_page"],
);

// War status, objective snapshots and timer presentation (WKC-020 to WKC-025).
const WAR_STATUS: &[WindowSpec] = &[WindowSpec::new("war_timer", &["str_time", "str_note"])];

// The war board (§4).
const BOARD: &[WindowSpec] = &[WindowSpec::new("vote_board", &["btn_close"])];

// Arena list and lobby (§9).
const ARENAS: &[WindowSpec] = &[
    WindowSpec::new(
        "arena_list",
        &[
            "text_page",
            "btn_pre",
            "btn_next",
            "btn_refresh",
            "btn_create",
            "btn_visit",
            "btn_join",
            "btn_close",
        ],
    )
    .runs(&[(
        1..=5,
        &[
            "btn_game{n}",
            "text_gamename{n}",
            "text_Manager{n}",
            "text_battle_type{n}",
            "text_battle_state{n}",
        ],
    )]),
    WindowSpec::new(
        "arena_create",
        &[
            "edit_name",
            "edit_password",
            "btn_clan",
            "btn_individual",
            "btn_ok",
            "btn_cancel",
        ],
    ),
    WindowSpec::new("arena_message", &["text_message", "btn_ok"]),
    WindowSpec::new("arena_password", &["text_message", "edit_password", "btn_ok"])
        .optional("WKC-073", &["btn_cancel"]),
    WindowSpec::new("arena_count", &["message", "edit_count", "btn_ok", "btn_cancel"]),
    WindowSpec::new(
        "arena_lobby",
        &[
            "text_gamename",
            "text_managername",
            "text_money",
            "text_stadium",
            "img_stadium",
            "text_gamerule",
            "btn_stadium_up",
            "btn_stadium_down",
            "btn_game_up",
            "btn_game_down",
            "btn_money_up",
            "btn_money_down",
            "btn_start",
            "btn_ready",
            "btn_exit",
            "edit_chat",
            "text00",
            "scroll_chat",
            "Inventory",
            "Inventory/btn_ok",
            "Inventory/btn_cancel",
        ],
    )
    .runs(&[
        (0..=1, &["list_duelusers_{n}", "btn_groupready_{n}"]),
        (0..=3, &["ba{n}", "bs{n}"]),
    ])
    .optional("WKC-075", &["text_team_0", "text_team_1"])
    .authored_rows(&[&["Inventory/a{n}", "Inventory/s{n}"]]),
];

// Reports and questions (§10). Questions will use the shared message box.
const REPORTS: &[WindowSpec] = &[WindowSpec::new(
    "report_check",
    &[
        "text_cur_page",
        "text_total_page",
        "btn_prev",
        "btn_next",
        "text_target",
        "text_reporting",
        "text_agreement",
        "text_date",
        "text_contents",
        "text_waring",
        "btn_doing0",
        "btn_doing1",
        "btn_doing0/text_forward",
        "btn_doing0/text_back",
        "btn_doing1/text_forward",
        "btn_doing1/text_back",
        "btn_close",
    ],
)
.runs(&[(0..=7, &["text_user{n}", "text_agree{n}", "text_opposite{n}"])])];

/// WKC-081A (Q-2421): with `wkc.report.votes = "selected"`, `text_agree0` and `text_opposite0` show the selected
/// report's votes, and the rows need only their names.
const SELECTED_REPORT_CHECK: WindowSpec = WindowSpec::new(
    "report_check",
    &[
        "text_cur_page",
        "text_total_page",
        "btn_prev",
        "btn_next",
        "text_target",
        "text_reporting",
        "text_agreement",
        "text_date",
        "text_contents",
        "text_waring",
        "btn_doing0",
        "btn_doing1",
        "btn_doing0/text_forward",
        "btn_doing0/text_back",
        "btn_doing1/text_forward",
        "btn_doing1/text_back",
        "btn_close",
        "text_agree0",
        "text_opposite0",
    ],
)
.runs(&[(0..=7, &["text_user{n}"])]);

/// WKC-081A (Q-2519): with `wkc.report.votes = "text"`, `text_yesno` shows the selected report's votes, and the
/// rows need only their names.
const TEXT_REPORT_CHECK: WindowSpec = WindowSpec::new(
    "report_check",
    &[
        "text_cur_page",
        "text_total_page",
        "btn_prev",
        "btn_next",
        "text_target",
        "text_reporting",
        "text_agreement",
        "text_date",
        "text_contents",
        "text_waring",
        "btn_doing0",
        "btn_doing1",
        "btn_doing0/text_forward",
        "btn_doing0/text_back",
        "btn_doing1/text_forward",
        "btn_doing1/text_back",
        "btn_close",
        "text_yesno",
    ],
)
.runs(&[(0..=7, &["text_user{n}"])]);

// Map voting (§11).
const MAP_VOTE: &[WindowSpec] = &[WindowSpec::new(
    "map_vote",
    &[
        "group_menu",
        "group_menu/Main_talk",
        "group_menu/str_time",
        "group_mapList",
        "group_mapList/str_mapname",
        "group_mapList/textmain_half_up",
        "group_mapSelect",
        "group_mapSelect/img_mainmap",
        "group_mapSelect/str_selectmap",
        "group_mapResult",
        "group_mapResult/str_end",
    ],
)
.runs(&[
    (0..=2, &["btn{n:02}", "btnstr{n:02}"]),
    (
        0..=3,
        &[
            "group_mapList/img_map{n}",
            "group_mapResult/img_result{n}",
            "group_mapResult/str_num{n}",
        ],
    ),
])
.optional("WKC-086", &["group_mapList/btn_left", "group_mapList/btn_right"])];

// Election, impeachment and treasury windows (§12).
const RULERS: &[WindowSpec] = &[
    WindowSpec::new("ruler_box", &["text_msg", "btn_ok"]),
    WindowSpec::new(
        "ruler_choice",
        &[
            "text_msg",
            "btn_ok",
            "text_ok",
            "btn_against",
            "text_against",
            "btn_cancel",
        ],
    ),
    WindowSpec::new(
        "election",
        &[
            "textmain_full",
            "textmain_half",
            "textmain_half_up",
            "textmain_half_down",
            "textsub_full",
            "textsub_ext",
            "textsub_half01",
            "textsub_half02",
        ],
    )
    .runs(&[(0..=4, &["btn{n:02}", "btnstr{n:02}"])]),
    WindowSpec::new(
        "election_nominate",
        &["text_main", "edit_id", "btn_ok", "btn_cancel"],
    ),
    WindowSpec::new("election_list", &["btn_agree", "btn_close"])
        .runs(&[(0..=9, &["strid{n:02}", "strclan{n:02}", "btn{n:02}"])]),
    WindowSpec::new(
        "election_board",
        &["list_board", "str_board", "btn_ok", "btn_close"],
    ),
    WindowSpec::new("election_plan", &["edit_board", "btn_ok", "btn_close"]),
    WindowSpec::new(
        "treasury",
        &[
            "str_notice",
            "str_notice2",
            "btn_checktax",
            "btn_taxchange",
            "btn_taxcollection",
            "btn_tribute",
            "btn_introduce",
            "btn_close",
            "str_checktax",
            "str_taxchange",
            "str_taxcollection",
            "str_tribute",
            "str_in",
            "str_close",
        ],
    ),
    WindowSpec::new(
        "tax_rate",
        &["text_money", "btn_up", "btn_down", "btn_ok", "btn_cancel"],
    ),
    WindowSpec::new(
        "introduction",
        &["edit_nation", "btn_ok", "btn_modify", "btn_cancel"],
    ),
];

// Siege, cloak and catapult windows (§13).
const SIEGE: &[WindowSpec] = &[
    WindowSpec::new(
        "castle_guard",
        &["btn_request", "btn_schedule", "btn_sudden", "btn_close"],
    ),
    WindowSpec::new(
        "siege_applicants",
        &[
            "list_nation",
            "list_number",
            "list_knights",
            "scrollbar",
            "text_applicationcount",
            "text_challengercount",
            "text_money",
            "text_date",
            "btn_application",
            "btn_application_cancel",
            "btn_castlekeep",
            "btn_close",
        ],
    ),
    WindowSpec::new(
        "siege_defenders",
        &[
            "list_nation",
            "list_number",
            "list_knights",
            "scrollbar",
            "btn_refresh",
            "btn_application",
            "btn_close",
        ],
    ),
    WindowSpec::new(
        "siege_schedule",
        &[
            "list_warfare",
            "list_day",
            "list_time",
            "scrollbar",
            "btn_ok",
            "btn_refresh",
            "btn_close",
        ],
    ),
    WindowSpec::new(
        "castle_admin",
        &[
            "btn_taxchange",
            "btn_taxcollection",
            "btn_administration",
            "btn_close",
        ],
    ),
    WindowSpec::new("castle_tariff", &["btn_close"]),
    WindowSpec::new("castle_collect", &["text_tax", "btn_levy", "btn_cancel"]),
    WindowSpec::new(
        "castle_rate_message",
        &["text_warfareTax", "btn_ok", "btn_alteration"],
    ),
    WindowSpec::new(
        "castle_rate",
        &[
            "text_message",
            "text_money",
            "btn_up",
            "btn_down",
            "btn_ok",
            "btn_cancel",
        ],
    ),
    WindowSpec::new("confirm_box", &["text_msg", "btn_ok", "btn_cancel"]),
    WindowSpec::new("cloak_list", &["btn_mantle", "btn_application", "btn_close"]),
    ROW_CLOAK_SHOP,
    // WKC-108A (Q-2422): a colour by three number entries and `apply` (a button, bound in `expand`).
    WindowSpec::new("cloak_palette", &["img_palette"]).optional("WKC-108A", &["edit_r", "edit_g", "edit_b"]),
    WindowSpec::new("catapult", &["scroll_bar"]),
];
const WINDOWS: &[&[WindowSpec]] = &[WAR_STATUS, BOARD, ARENAS, REPORTS, MAP_VOTE, RULERS, SIEGE];

type ControlRun = (RangeInclusive<u8>, &'static [&'static str]);

struct WindowSpec {
    name: &'static str,
    fixed: &'static [&'static str],
    optional: Option<(&'static str, &'static [&'static str])>,
    runs: &'static [ControlRun],
    authored_rows: &'static [&'static [&'static str]],
}

impl WindowSpec {
    const fn new(name: &'static str, fixed: &'static [&'static str]) -> Self {
        Self {
            name,
            fixed,
            optional: None,
            runs: &[],
            authored_rows: &[],
        }
    }

    const fn optional(self, rule: &'static str, controls: &'static [&'static str]) -> Self {
        Self {
            optional: Some((rule, controls)),
            ..self
        }
    }

    const fn runs(self, runs: &'static [ControlRun]) -> Self {
        Self { runs, ..self }
    }

    const fn authored_rows(self, authored_rows: &'static [&'static [&'static str]]) -> Self {
        Self {
            authored_rows,
            ..self
        }
    }
}

/// UIS-035A (Q-2408): each window's fixed bindings read as a list, by window.
pub(super) fn list_bindings() -> impl Iterator<Item = (&'static str, &'static str)> {
    WINDOWS.iter().flat_map(|group| group.iter()).flat_map(|spec| {
        spec.fixed
            .iter()
            .chain(spec.optional.iter().flat_map(|(_, controls)| controls.iter()))
            .filter(|path| !path.contains('{') && canonical_kind(path) == Kind::List)
            .map(move |path| (spec.name, *path))
    })
}

pub fn window_names() -> impl Iterator<Item = &'static str> {
    WINDOWS
        .iter()
        .flat_map(|group| group.iter().map(|spec| spec.name))
}

pub fn number(index: impl std::fmt::Display, padded: bool) -> String {
    if padded {
        format!("{index:02}")
    } else {
        index.to_string()
    }
}

pub fn indexed(pattern: &str, index: impl std::fmt::Display, padded: bool) -> String {
    if pattern.contains("{n:02}") {
        pattern.replace("{n:02}", &number(index, true))
    } else {
        pattern.replace("{n}", &number(index, padded))
    }
}

fn canonical_kind(path: &str) -> Kind {
    let id = path.rsplit('/').next().unwrap_or(path);
    match id {
        "Inventory" => Kind::Window,
        _ if id.starts_with("group_") => Kind::Window,
        _ if id.starts_with("btnstr") => Kind::Text,
        _ if id.starts_with("btn") => Kind::Button,
        _ if id.starts_with("edit_") => Kind::Entry,
        _ if id.starts_with("img_") || id.starts_with("nation_image_") => Kind::Image,
        _ if id.starts_with("list_") => Kind::List,
        _ if id.starts_with("scroll") => Kind::Scrollbar,
        _ if id.starts_with("area_")
            || id.starts_with("ba")
            || (path.starts_with("Inventory/") && id.starts_with('a')) =>
        {
            Kind::Area
        }
        _ => Kind::Text,
    }
}
#[derive(Default)]
struct Controls(BTreeMap<String, (Kind, Requirement)>);

impl Controls {
    fn add(&mut self, path: &str, requirement: Requirement) {
        self.add_kind(path, canonical_kind(path), requirement);
    }

    fn add_kind(&mut self, path: &str, kind: Kind, requirement: Requirement) {
        let binding = self.0.entry(path.to_owned()).or_insert((kind, requirement));
        if !binding.1.is_error() || requirement.is_error() {
            *binding = (kind, requirement);
        }
    }

    fn page_controls(&mut self, profile: &Profile, key: &str) {
        for page in profile.list(key).unwrap_or_default() {
            if let Some(ProfileValue::Record(texts)) = field(page, "texts") {
                for path in texts.keys() {
                    self.add_kind(path, Kind::Text, Requirement::Required);
                }
            }
            if let Some(ProfileValue::List(buttons)) = field(page, "buttons") {
                for button in buttons {
                    if let Some(path) = field(button, "control").and_then(profile_str) {
                        self.add_kind(path, Kind::Button, Requirement::Required);
                    }
                }
            }
        }
    }
}

#[derive(Debug)]
pub struct Lookup<'a, T: Tree> {
    tree: &'a T,
    root: T::Id,
    groups: Vec<T::Id>,
    ids: Option<&'a ProfileValue>,
    padded: bool,
    nation: u32,
    /// WKC-001 (Q-2427): the kind the window's nation pictures must have.
    nation_kind: Kind,
}

impl<'a, T: Tree> Lookup<'a, T> {
    pub fn new(tree: &'a T, profile: &'a Profile, name: &str) -> Option<Self> {
        Self::for_nation(tree, profile, name, 0)
    }

    pub fn for_nation(tree: &'a T, profile: &'a Profile, name: &str, nation: u32) -> Option<Self> {
        let root = tree.root()?;
        let binding = profile
            .get("wkc.windows")
            .and_then(|windows| field(windows, name));
        let ids = binding.and_then(|binding| field(binding, "ids"));
        let groups = match binding.and_then(|binding| field(binding, "search")) {
            Some(ProfileValue::List(paths)) => {
                let mut found = Vec::new();
                for path in paths.iter().filter_map(profile_str) {
                    if path.eq_ignore_ascii_case("root") {
                        found.push(root);
                        continue;
                    }
                    let path = id_mapping(ids, path, nation).unwrap_or(path);
                    if path.is_empty() {
                        continue;
                    }
                    let group = if path.contains('/') {
                        tree.find_from(root, path.split('/'))
                    } else {
                        find_control(tree, std::iter::once(root).chain(found.iter().copied()), [path])
                    };
                    if let Some(group) =
                        group.filter(|&id| tree.node(id).is_some_and(|node| Kind::Window.matches(node.kind)))
                    {
                        found.push(group);
                    }
                }
                found
            }
            _ => vec![root],
        };
        Some(Self {
            tree,
            root,
            groups,
            ids,
            nation,
            padded: binding
                .and_then(|binding| field(binding, "number"))
                .and_then(profile_str)
                == Some("02"),
            nation_kind: nation_image_kind(name),
        })
    }

    pub fn padded(&self) -> bool {
        self.padded
    }

    pub fn find(&self, canonical: &str) -> Option<T::Id> {
        super::companion::resolve_path(
            self.tree,
            self.root,
            || self.groups.iter().copied(),
            |path| id_mapping(self.ids, path, self.nation),
            canonical,
            &|_| true,
        )
    }
}

fn sections(controls: &mut Controls, table: Option<&Table>, padded: bool) {
    for row in table.into_iter().flat_map(Table::rows) {
        let (Some(Value::Str(group)), Some(Value::Str(prefix)), Some(Value::UInt(rows))) =
            (row.get("group"), row.get("prefix"), row.get("rows"))
        else {
            continue;
        };
        controls.add_kind(group, Kind::Window, Requirement::Required);
        for index in 0..rows {
            let suffix = if row.get("numbered") == Some(Value::Bool(false)) {
                String::new()
            } else {
                format!("_{}", number(index, padded))
            };
            for cell in ["mark", "id", "clan", "work"] {
                let mark = if cell == "work" && !matches!(row.get("value_text"), Some(Value::Text(_))) {
                    Requirement::HideOnly
                } else {
                    Requirement::Required
                };
                let kind = if cell == "mark" { Kind::Image } else { Kind::Text };
                controls.add_kind(&format!("{group}/{prefix}{cell}{suffix}"), kind, mark);
            }
        }
    }
}

/// WKC-001: the kind a window's nation pictures must have. The vote board's may be any control, a text standing for
/// the nation's picture and showing its own string (Q-2427); the other windows' are images.
pub fn nation_image_kind(window: &str) -> Kind {
    if window == "vote_board" {
        Kind::Any
    } else {
        Kind::Image
    }
}

pub fn nation_images<T: Tree>(lookup: &Lookup<'_, T>) -> impl Iterator<Item = (u32, T::Id)> {
    (1..=u32::from(u8::MAX)).filter_map(|nation| {
        let node = lookup.find(&format!("nation_image_{nation}"))?;
        lookup
            .nation_kind
            .matches(lookup.tree.node(node)?.kind)
            .then_some((nation, node))
    })
}

pub fn expand<T: Tree>(
    tree: &T,
    profile: &Profile,
    name: &str,
    nation: u32,
    board_sections: Option<&Table>,
) -> Expanded<T::Id> {
    use Requirement::Optional;
    let mut result = Expanded::default();
    let Some(mut spec) = WINDOWS
        .iter()
        .flat_map(|group| group.iter())
        .find(|spec| spec.name == name)
    else {
        return result;
    };
    let Some(lookup) = Lookup::for_nation(tree, profile, name, nation) else {
        return result;
    };
    if name == "cloak_shop" && profile.str("wkc.cloak.mode") == Some("grid") {
        spec = &GRID_CLOAK_SHOP;
    }
    if name == "report_check" {
        match profile.str("wkc.report.votes") {
            Some("selected") => spec = &SELECTED_REPORT_CHECK,
            // Q-2519: one text shows both votes.
            Some("text") => spec = &TEXT_REPORT_CHECK,
            _ => {}
        }
    }
    let mut controls = Controls::default();
    for control in spec.fixed {
        controls.add(control, Requirement::Required);
    }
    if let Some((rule, paths)) = spec.optional {
        for path in paths {
            controls.add(path, Optional { rule });
        }
    }
    for (indices, patterns) in spec.runs {
        let mut ended = false;
        for index in indices.clone() {
            let mut paths = patterns
                .iter()
                .map(|pattern| indexed(pattern, index, lookup.padded));
            let Some(anchor) = paths.next() else { continue };
            let kind = canonical_kind(&anchor);
            let marked = super::binding_mark(&anchor, Requirement::Run, &|path| {
                id_mapping(lookup.ids, path, nation)
            });
            if ended && marked != Some(Requirement::Required) {
                continue;
            }
            if !lookup
                .find(&anchor)
                .is_some_and(|id| tree.node(id).is_some_and(|node| kind.matches(node.kind)))
            {
                if index == *indices.start() || marked == Some(Requirement::Required) {
                    controls.add(&anchor, Requirement::Run);
                }
                ended = true;
                continue;
            }
            controls.add(&anchor, Requirement::Run);
            for path in paths {
                controls.add(&path, Requirement::Required);
            }
        }
    }
    for patterns in spec.authored_rows {
        for index in 0..=u8::MAX {
            let paths: Vec<_> = patterns
                .iter()
                .map(|path| indexed(path, index, lookup.padded))
                .collect();
            if paths.iter().any(|path| lookup.find(path).is_some()) {
                for path in paths {
                    controls.add(&path, Requirement::Required);
                }
            }
        }
    }
    // WKC-001: use the selected nation's picture when the layout has one.
    let nation_image = Optional { rule: "WKC-001" };
    let nation_kind = nation_image_kind(name);
    if nation != 0 {
        controls.add_kind(&format!("nation_image_{nation}"), nation_kind, nation_image);
    }
    for (other, _) in nation_images(&lookup) {
        if other != nation {
            controls.add_kind(
                &format!("nation_image_{other}"),
                nation_kind,
                Requirement::HideOnly,
            );
        }
    }
    match name {
        "vote_board" => sections(&mut controls, board_sections, lookup.padded),
        "election" => controls.page_controls(profile, "wkc.election.pages"),
        "map_vote" => controls.page_controls(profile, "wkc.map_vote.pages"),
        "castle_tariff" => {
            for town in profile.list("wkc.siege.towns").unwrap_or_default() {
                if let Some(control) = field(town, "control").and_then(profile_str) {
                    controls.add_kind(control, Kind::Button, Requirement::Required);
                }
            }
            if profile
                .str("wkc.siege.fee_button")
                .is_some_and(|action| action != "none")
            {
                controls.add("btn_fee", Requirement::Required);
            }
        }
        // WKC-108A (Q-2422): `apply` takes the entries as the colour.
        "cloak_palette" => {
            controls.add_kind("apply", Kind::Button, Requirement::Optional { rule: "WKC-108A" });
        }
        "cloak_shop" => {
            for (index, _) in profile
                .list("clans.cloak_palette")
                .unwrap_or_default()
                .iter()
                .enumerate()
            {
                controls.add(
                    &indexed("btn_colour{n}", index, lookup.padded),
                    Requirement::Required,
                );
            }
        }
        _ => {}
    }
    let resolve = |path: &str, kind: Kind| {
        lookup
            .find(path)
            .filter(|&id| tree.node(id).is_some_and(|node| kind.matches(node.kind)))
    };
    for (path, (kind, requirement)) in controls.0 {
        let node = resolve(&path, kind);
        result.push(path, kind, requirement, node);
    }
    result.apply_mappings(|path| id_mapping(lookup.ids, path, nation));

    result
}
