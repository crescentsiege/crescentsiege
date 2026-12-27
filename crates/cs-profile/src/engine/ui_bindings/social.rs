//! Clans, social windows and mail (CSC-001).
use super::{Binding, Expanded, Kind, Requirement, Tree, id_mapping};
use crate::{Origin, Profile, ProfileValue};
use std::collections::BTreeMap;

// Clan pages, membership and duties, notice, points, transfer and alliance layouts.
const CLAN: &[WindowSpec] = &[
    WindowSpec::root("clan", PAGE),
    WindowSpec::root("clan_alt", PAGE),
    WindowSpec::root("alliance_leader", ALLIANCE),
    WindowSpec::root("alliance_member", ALLIANCE),
    WindowSpec::root("clan_name", &["Text_Message", "Edit_Clan", "btn_yes", "btn_no"]),
    WindowSpec::root(
        "clan_points",
        &["text_realm", "text_clan", "edit_point", "btn_save", "btn_close"],
    ),
    WindowSpec::root("clan_points_menu", &["btn_method", "btn_list", "btn_cancel"]),
    WindowSpec::root(
        "clan_donations",
        &[
            "List_clan_ID",
            "List_clan_Point",
            "scrollbar_list",
            "btn_confirm",
            "btn_close",
        ],
    ),
    WindowSpec::root(
        "clan_points_method",
        &["btn_autosave", "btn_freesave", "btn_confirm", "btn_close"],
    ),
    WindowSpec::root("clan_transfer", &["text_info", "btn_confirm", "btn_close"]),
];

// Clan symbol source and preview layouts (CSC-083 and CSC-084).
const SYMBOLS: &[WindowSpec] = &[
    WindowSpec::root("symbol_source", &["btn_cancel"]),
    WindowSpec::root("symbol_preview", &["area_crest", "btn_ok", "btn_cancel"]),
    WindowSpec::root("symbol_preview_char", &["area_chr", "btn_ok", "btn_cancel"]),
];

// Clan war and battle checks and prompts (CSC-055 and CSC-056).
const WAR: &[WindowSpec] = &[];

// Friends, blocks, the player menu and the two social whisper layouts.
const FRIENDS: &[WindowSpec] = &[
    WindowSpec::root(
        "friends",
        &[
            "List_Friends",
            "scrollbar_list",
            "Btn_Add",
            "Btn_Delete",
            "Btn_Whisper",
            "Btn_Party",
            "Btn_Refresh",
            "List_Blocked",
            "Btn_Block",
            "Btn_Unblock",
        ],
    ),
    WindowSpec {
        name: "player_menu",
        controls: &["base_dynamic", "img_head", "base_default"],
        groups: &["base_dynamic", "base_default"],
    },
    WindowSpec::root(
        "whisper_open",
        &[
            "btn_bar",
            "btn_close",
            "btn_hide",
            "scroll",
            "btn_chat",
            "exit_id",
            "edit_chat",
            "exit_chat",
        ],
    ),
    WindowSpec::root("whisper_folded", &["btn_bar", "exit_id", "btn_open"]),
];

// Mailbox tabs, letter reader, alarm and address layout bindings.
const LETTERS: &[WindowSpec] = &[
    WindowSpec {
        name: "mail",
        controls: &[
            "group_receive_item/btn_remove_item",
            "group_receive_item/btn_mailsend",
            "group_receive_item/btn_close",
            "group_remove_item/btn_receive_item",
            "group_remove_item/btn_mailsend",
            "group_mailsend/btn_receive_item",
            "group_mailsend/btn_remove_item",
            "group_mailsend/btn_close",
        ],
        groups: &["group_receive_item", "group_remove_item", "group_mailsend"],
    },
    WindowSpec::root(
        "mail_read",
        &[
            "str_mailsubject",
            "str_sendername",
            "str_mailtext",
            "scroll",
            "str_mailmoney",
            "str_itemcount",
            "area_mailitem",
            "btn_receive_item",
            "btn_remove",
            "btn_remail",
            "btn_close",
        ],
    ),
    WindowSpec::root("mail_alarm", &["str_username", "str_text", "btn_ok"]),
    WindowSpec::root("mail_address", &["list_address"]),
];

// Chat room, entry, title and member menu layouts.
const ROOMS: &[WindowSpec] = &[
    WindowSpec::root(
        "room_create",
        &[
            "edit_room_name",
            "edit_limit",
            "edit_password",
            "btn_ok",
            "btn_cancel",
        ],
    ),
    WindowSpec::root(
        "room",
        &[
            "btn_cancel",
            "btn_small",
            "btn_secret_change",
            "btn_secret_change/text_btn_secret",
            "exit_room_secret",
            "text_secret",
            "img_seret_bg",
            "edit_chat",
            "text_chat",
            "scr_main",
            "exit_user_name",
            "scr_id",
            "text_user_now_count",
            "text_name",
            "text_room_name",
            "img_room_name_bg",
            "img_size_change",
            "img_move",
        ],
    ),
    WindowSpec::root(
        "room_enter",
        &[
            "str_room_name",
            "edit_secret_num",
            "bt_ok",
            "bt_cancel",
            "img_secret_bg",
            "text_secret",
        ],
    ),
    WindowSpec::root("room_title", &["str_room_name", "img_secret"]),
    WindowSpec::root("room_menu", &["btn_add_friend", "btn_wisper", "btn_out"]),
];

// Character and clan name-change layouts.
const RENAME: &[WindowSpec] = &[
    WindowSpec::root(
        "name_change",
        &["text_explanation", "edit_id", "btn_ok", "btn_cancel"],
    ),
    WindowSpec::root("name_change_ok", &["text_01", "btn_ok", "btn_cancel"]),
    WindowSpec::root("name_change_confirm", &["text_01", "btn_ok", "btn_cancel"]),
];
const WINDOWS: &[&[WindowSpec]] = &[CLAN, SYMBOLS, WAR, FRIENDS, LETTERS, ROOMS, RENAME];

struct WindowSpec {
    name: &'static str,
    controls: &'static [&'static str],
    groups: &'static [&'static str],
}

impl WindowSpec {
    const fn root(name: &'static str, controls: &'static [&'static str]) -> Self {
        Self {
            name,
            controls,
            groups: &[],
        }
    }
}

#[derive(Default)]
struct Spec {
    controls: BTreeMap<String, Kind>,
    groups: &'static [&'static str],
}

impl Spec {
    fn controls(&mut self, controls: &[&str]) {
        for &control in controls {
            self.controls.insert(control.into(), canonical_kind(control));
        }
    }

    fn group(&mut self, path: &str, children: &[&str]) {
        self.controls.insert(path.into(), Kind::Window);
        for child in children {
            self.controls
                .insert(format!("{path}/{child}"), canonical_kind(child));
        }
    }
}

/// UIS-035A (Q-2408): each window's fixed bindings read as a list, by window.
pub(super) fn list_bindings() -> impl Iterator<Item = (&'static str, &'static str)> {
    WINDOWS.iter().flat_map(|group| group.iter()).flat_map(|spec| {
        spec.controls
            .iter()
            .filter(|path| canonical_kind(path) == Kind::List)
            .map(move |path| (spec.name, *path))
    })
}

pub fn window_names(profile: &Profile) -> impl Iterator<Item = &str> {
    WINDOWS
        .iter()
        .flat_map(|group| group.iter().map(|spec| spec.name))
        .chain(rows(profile).map(|(name, _)| name))
}

fn specs(profile: &Profile) -> BTreeMap<String, Spec> {
    let mut windows = BTreeMap::new();
    for spec in WINDOWS.iter().flat_map(|group| group.iter()) {
        let mut window = Spec {
            groups: spec.groups,
            ..Spec::default()
        };
        window.controls(spec.controls);
        windows.insert(spec.name.into(), window);
    }
    clan_controls(&mut windows, profile);
    letters_controls(&mut windows);
    symbols_controls(&mut windows, profile);
    rankings_controls(&mut windows, profile);
    windows
}

fn canonical_kind(path: &str) -> Kind {
    let id = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    match id.as_str() {
        "exit_room_secret" => Kind::Entry,
        "scroll" | "scrollbar_list" | "scr_main" | "scr_id" => Kind::Scrollbar,
        _ if id.starts_with("area_") => Kind::Area,
        _ if id.starts_with("btn") || id.starts_with("bt_") => Kind::Button,
        _ if id.starts_with("edit_") => Kind::Entry,
        _ if id.starts_with("img_") || id.starts_with("image_") => Kind::Image,
        _ if id.starts_with("list_") => Kind::List,
        _ if id.starts_with("group_") || id.starts_with("base_") => Kind::Window,
        _ => Kind::Text,
    }
}

pub const PAGE: &[&str] = &[
    "Text_ClansName",
    "Text_clan_Duty",
    "Text_clan_MemberCount",
    "Text_ClansGrade",
    "image_grade00",
    "image_grade01",
    "image_grade02",
    "image_grade03",
    "image_grade04",
    "img_symbol",
    "List_clan_Grade",
    "List_clan_ChrID",
    "List_clan_Level",
    "List_clan_Job",
    "scrollbar_list",
    "btn_clan_refresh",
    "btn_clan_admit",
    "Btn_clan_Appoint",
    "Btn_clan_Remove",
    "btn_clan_whisper",
    "btn_Clan_party",
    "Btn_clan_transfer",
    "btn_union",
    "btn_clan_save",
    "btn_clan_point",
    "text_notice",
];

const OPTIONAL_CLAN_CONTROLS: &[&str] = &[
    "image_grade00",
    "image_grade01",
    "image_grade02",
    "image_grade03",
    "image_grade04",
    "img_symbol",
    "btn_union",
    "btn_clan_save",
    "btn_clan_point",
    "text_notice",
];

pub const ALLIANCE: &[&str] = &[
    "text_membercount",
    "text_knightsname",
    "text_knights_duty",
    "text_knightsgrade",
    "img_symbol",
    "list_member",
    "list_count",
    "btn_refresh",
    "btn_union_chat",
    "btn_knights_chat",
    "btn_knights",
    "btn_knights_admit",
    "btn_remove",
    "btn_knights_join",
    "btn_knights_leave",
];

fn clan_controls(windows: &mut BTreeMap<String, Spec>, profile: &Profile) {
    if let Some(transfer) = windows.get_mut("clan_transfer") {
        for row in 0..transfer_rows(profile) {
            transfer.controls(&[&format!("btn_{row}"), &format!("text_{row}")]);
        }
    }
    if let Some(points) = windows.get_mut("clan_points") {
        for row in records(profile, "clans.points.fields") {
            if let Some(control) = string_field(Some(row), "control") {
                points.controls.entry(control.into()).or_insert(Kind::Text);
            }
        }
    }
}

/// The clan tab `[control, active]` names for the `clan` and `clan_alt` pages (CSC-020). A key left out of the
/// profile takes its default; an empty active name means the tab has no active image (Q-1839).
pub fn tab_ids(profile: &Profile) -> [[&str; 2]; 2] {
    let tab = profile.get("clans.tab");
    [
        [
            string_field(tab, "control").unwrap_or("btn_clan"),
            string_field(tab, "active").unwrap_or("btn_clan_active"),
        ],
        [
            string_field(tab, "alt_control").unwrap_or("btn_knights"),
            string_field(tab, "alt_active").unwrap_or("btn_knights_active"),
        ],
    ]
}

pub fn transfer_rows(profile: &Profile) -> usize {
    number(profile, "clans.transfer_rows", 3) as usize
}

pub fn number(profile: &Profile, key: &str, default: u64) -> u64 {
    profile
        .int(key)
        .and_then(|n| u64::try_from(n).ok())
        .unwrap_or(default)
}

pub fn field<'a>(record: Option<&'a ProfileValue>, key: &str) -> Option<&'a ProfileValue> {
    let ProfileValue::Record(fields) = record? else {
        return None;
    };
    fields.get(key).or_else(|| {
        fields
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))
            .map(|(_, value)| value)
    })
}

pub fn as_str(value: &ProfileValue) -> Option<&str> {
    if let ProfileValue::Str(s) = value {
        Some(s)
    } else {
        None
    }
}

pub fn string_field<'a>(record: Option<&'a ProfileValue>, key: &str) -> Option<&'a str> {
    field(record, key).and_then(as_str)
}

pub fn uint_field(record: Option<&ProfileValue>, key: &str) -> Option<u32> {
    match field(record, key)? {
        ProfileValue::Int(n) => u32::try_from(*n).ok(),
        _ => None,
    }
}

pub fn list_field<'a>(record: Option<&'a ProfileValue>, key: &str) -> Option<&'a [ProfileValue]> {
    match field(record, key)? {
        ProfileValue::List(values) => Some(values),
        _ => None,
    }
}

pub fn records<'a>(profile: &'a Profile, key: &str) -> impl Iterator<Item = &'a ProfileValue> {
    profile.list(key).unwrap_or_default().iter()
}

pub fn window_binding<'a>(profile: &'a Profile, window: &str) -> Option<&'a ProfileValue> {
    field(profile.get("social.windows"), window)
}

fn letters_controls(windows: &mut BTreeMap<String, Spec>) {
    let Some(mail) = windows.get_mut("mail") else {
        return;
    };
    mail.group(
        "group_receive_item",
        &["btn_pre", "btn_next", "str_page", "str_mailcount"],
    );
    mail.group(
        "group_remove_item",
        &[
            "btn_remove_check_all",
            "btn_remove_pre",
            "btn_remove_next",
            "str_remove_page",
            "btn_remove_delete",
            "btn_remove_close",
        ],
    );
    mail.group(
        "group_mailsend",
        &[
            "edit_receivername",
            "edit_subject",
            "edit_text",
            "scroll",
            "btn_address_list",
            "area_item",
            "area_sendmoney",
            "str_count",
            "str_mymoney",
            "str_sendmoney",
            "str_mailmoney",
            "btn_mailsend",
        ],
    );
}

#[derive(Debug)]
pub struct Source {
    pub button: String,
    pub labels: Vec<String>,
    pub file: String,
}

pub fn sources(profile: &Profile) -> Vec<Source> {
    const KEY: &str = "clans.symbol.sources";
    if matches!(profile.origin(KEY), Some(Origin::Default) | None) {
        return vec![Source {
            button: "btn_png".into(),
            labels: vec![],
            file: "symbol.png".into(),
        }];
    }
    records(profile, KEY)
        .filter_map(|row| {
            Some(Source {
                button: string_field(Some(row), "button")?.to_owned(),
                labels: list_field(Some(row), "label_controls")?
                    .iter()
                    .filter_map(as_str)
                    .map(str::to_owned)
                    .collect(),
                file: string_field(Some(row), "file")?.to_owned(),
            })
        })
        .collect()
}

pub fn nation_images(profile: &Profile) -> impl Iterator<Item = (u32, &str)> {
    records(profile, "clans.symbol.nation_images").filter_map(|row| {
        Some((
            uint_field(Some(row), "nation")?,
            string_field(Some(row), "control")?,
        ))
    })
}

fn symbols_controls(windows: &mut BTreeMap<String, Spec>, profile: &Profile) {
    let sources = sources(profile);
    if let Some(source) = windows.get_mut("symbol_source") {
        for row in &sources {
            source.controls.insert(row.button.clone(), Kind::Button);
        }
        for (_, control) in nation_images(profile) {
            source.controls.insert(control.to_owned(), Kind::Image);
        }
    }
    if let Some(preview) = windows.get_mut("symbol_preview") {
        for label in sources.into_iter().flat_map(|row| row.labels) {
            preview.controls.insert(label, Kind::Text);
        }
    }
}

pub fn rows(profile: &Profile) -> impl Iterator<Item = (&str, &ProfileValue)> {
    profile
        .list("rankings.windows")
        .into_iter()
        .flatten()
        .filter_map(|row| Some((string_field(Some(row), "window")?, row)))
}

#[derive(Debug)]
pub struct Config {
    pub name: String,
    pub ranking: u8,
    pub hold: bool,
    pub action: String,
    pub zones: Vec<u16>,
    pub groups: Vec<Group>,
    pub rows: usize,
    pub own: Option<usize>,
    pub patterns: [String; 5],
    pub score_text: Option<String>,
}

#[derive(Debug)]
pub struct Group {
    pub nation: u8,
    pub name: String,
    pub prefix: String,
}

impl Config {
    pub fn new(name: &str, row: &ProfileValue) -> Option<Self> {
        let text = |key| string_field(Some(row), key).map(str::to_owned);
        let integer = |key| uint_field(Some(row), key);
        let pattern = |key| string_field(field(Some(row), "ids"), key).map(str::to_owned);
        let rows = usize::try_from(integer("rows")?).ok()?;
        Some(Self {
            name: name.to_owned(),
            ranking: u8::try_from(integer("ranking")?).ok()?,
            hold: text("open")?.eq("hold"),
            action: text("action")?,
            zones: list_field(Some(row), "zones")
                .into_iter()
                .flatten()
                .filter_map(|zone| {
                    if let ProfileValue::Int(value) = zone {
                        u16::try_from(*value).ok()
                    } else {
                        None
                    }
                })
                .collect(),
            groups: list_field(Some(row), "groups")
                .into_iter()
                .flatten()
                .filter_map(|group| {
                    Some(Group {
                        nation: u8::try_from(uint_field(Some(group), "nation")?).ok()?,
                        name: string_field(Some(group), "group")?.to_owned(),
                        prefix: string_field(Some(group), "prefix")?.to_owned(),
                    })
                })
                .collect(),
            rows,
            own: integer("own_row")
                .and_then(|n| usize::try_from(n).ok())
                .filter(|&n| n >= rows),
            patterns: [
                pattern("place")?,
                pattern("mark")?,
                pattern("name")?,
                pattern("clan")?,
                pattern("score")?,
            ],
            score_text: text("score_text"),
        })
    }

    pub fn cells(&self, group: &Group, index: usize) -> [String; 5] {
        self.patterns.each_ref().map(|pattern| {
            let id = pattern
                .replace("{prefix}", &group.prefix)
                .replace("{n}", &index.to_string());
            format!("{}/{id}", group.name)
        })
    }
}

fn rankings_controls(windows: &mut BTreeMap<String, Spec>, profile: &Profile) {
    for config in rows(profile).filter_map(|(name, row)| Config::new(name, row)) {
        let spec = windows.entry(config.name.clone()).or_default();
        for group in &config.groups {
            spec.controls.insert(group.name.clone(), Kind::Window);
            for index in (0..config.rows).chain(config.own) {
                let kinds = [Kind::Text, Kind::Image, Kind::Text, Kind::Text, Kind::Text];
                spec.controls
                    .extend(config.cells(group, index).into_iter().zip(kinds));
            }
        }
    }
}

fn resolve<T: Tree>(
    tree: &T,
    profile: &Profile,
    window: &str,
    path: &str,
    defaults: &[T::Id],
    nation: u32,
) -> Option<T::Id> {
    use super::foundation::{field, profile_str};
    let binding = profile
        .get("social.windows")
        .and_then(|value| field(value, window));
    let ids = binding.and_then(|value| field(value, "ids"));
    let remap = |part: &str| id_mapping(ids, part, nation);
    let roots = match binding.and_then(|value| field(value, "search")) {
        Some(ProfileValue::List(search)) => search
            .iter()
            .filter_map(profile_str)
            .filter_map(|path| {
                if path == "root" || path.is_empty() {
                    tree.root()
                } else {
                    tree.find(path.split('/').map(|part| remap(part).unwrap_or(part)))
                }
            })
            .collect(),
        _ => defaults.to_vec(),
    };
    super::companion::resolve_path(tree, tree.root()?, || roots.iter().copied(), remap, path, &|_| {
        true
    })
}

pub fn instance_control<T: Tree>(tree: &T, profile: &Profile, name: &str, path: &str) -> Option<T::Id> {
    let spec = WINDOWS
        .iter()
        .flat_map(|group| group.iter())
        .find(|spec| spec.name == name)?;
    let root = tree.root()?;
    let id = resolve(tree, profile, name, path, &[root], 0)?;
    (spec.controls.contains(&path)
        && tree
            .node(id)
            .is_some_and(|node| canonical_kind(path).matches(node.kind)))
    .then_some(id)
}

pub fn expand<T: Tree>(tree: &T, profile: &Profile, name: &str) -> Expanded<T::Id> {
    expand_for(tree, profile, name, 0)
}

pub fn expand_for<T: Tree>(tree: &T, profile: &Profile, name: &str, nation: u32) -> Expanded<T::Id> {
    use Requirement::{Optional, Required};
    let mut result = Expanded::default();
    let (Some(spec), Some(root)) = (specs(profile).remove(name), tree.root()) else {
        return result;
    };
    let binding = window_binding(profile, name);
    let search = list_field(binding, "search");
    let groups: Vec<_> = if let Some(search) = search {
        search
            .iter()
            .filter_map(as_str)
            .filter_map(|path| {
                if path.is_empty() || path.eq_ignore_ascii_case("root") {
                    Some(root)
                } else {
                    tree.find_from(root, path.split('/'))
                }
            })
            .collect()
    } else {
        std::iter::once(root)
            .chain(
                spec.groups
                    .iter()
                    .filter_map(|group| resolve(tree, profile, name, group, &[root], nation)),
            )
            .collect()
    };
    let groups: Vec<_> = if name == "mail" && search.is_none() {
        groups
            .iter()
            .copied()
            .chain(groups.iter().skip(1).flat_map(|&group| {
                tree.node(group)
                    .into_iter()
                    .flat_map(|node| node.children.iter().copied())
                    .filter(|&id| tree.node(id).is_some_and(|node| Kind::Window.matches(node.kind)))
            }))
            .collect()
    } else {
        groups
    };
    let resolve = |path: &str| resolve(tree, profile, name, path, &groups, nation);
    let mut bind = |path: &str, kind: Kind, requirement| {
        let candidate = resolve(path);
        let node = candidate.filter(|&id| tree.node(id).is_some_and(|node| kind.matches(node.kind)));
        result.push(path, kind, requirement, node);
    };
    // UIS-035A (Q-2408): a list bound to rows of controls needs those controls instead of its list node.
    let mut controls = spec.controls;
    for list in crate::engine::hud::ROW_LISTS
        .iter()
        .filter(|(window, _)| *window == name)
        .flat_map(|(_, lists)| lists.iter())
    {
        if let Some(rows) = crate::engine::hud::list_rows(profile, name, list)
            && controls.remove(*list).is_some()
        {
            for (path, kind) in super::hud::row_list_controls(&rows) {
                bind(path, kind, Required);
            }
        }
    }
    for (path, kind) in controls {
        let requirement = match name {
            "clan" | "clan_alt" if OPTIONAL_CLAN_CONTROLS.contains(&path.as_str()) => {
                Optional { rule: "CSC-001" }
            }
            "alliance_leader" | "alliance_member"
                if matches!(
                    path.as_str(),
                    "btn_knights_admit" | "btn_remove" | "btn_knights_join" | "btn_knights_leave"
                ) =>
            {
                Optional { rule: "CSC-001" }
            }
            "friends" if matches!(path.as_str(), "List_Blocked" | "Btn_Block" | "Btn_Unblock") => {
                Optional { rule: "CSC-001" }
            }
            "symbol_source" if path == "btn_cancel" => Optional { rule: "CSC-083" },
            "name_change_ok" if path == "btn_cancel" => Optional { rule: "CSC-160" },
            _ => Required,
        };
        bind(&path, kind, requirement);
    }
    if name == "player_menu" {
        for row in records(profile, "menu.fixed") {
            if let Some(control) = string_field(Some(row), "control") {
                let mark = if field(Some(row), "shown") == Some(&ProfileValue::Bool(false)) {
                    Requirement::HideOnly
                } else {
                    Required
                };
                bind(&format!("base_default/{control}"), Kind::Button, mark);
            }
        }

        // CSC-101: slots are limited by the layout. Each authored button has a matching image.
        let slots = Binding::new("btn_dynamic{00..16}", Kind::Button, Optional { rule: "CSC-101" });
        for path in slots.paths(0, |path| resolve(path).is_some()) {
            bind(&path, slots.kind, slots.requirement);
            let suffix = path.strip_prefix("btn_dynamic").unwrap_or_default();
            let requirement = if resolve(&path).is_some() {
                Required
            } else {
                slots.requirement
            };
            bind(&format!("img_dynamic{suffix}"), Kind::Image, requirement);
        }
    }
    if name == "mail" {
        // CSC-132 and CSC-134: the receive and remove tabs may have fewer authored rows.
        for (pattern, children) in [
            (
                "group_receive_item/group_mail{00..16}",
                &[
                    "str_subject",
                    "str_sendretext",
                    "str_date",
                    "str_count",
                    "str_eliminateday",
                    "area_item",
                    "area_mail",
                ],
            ),
            (
                "group_remove_item/group_remove_mail{00..16}",
                &[
                    "btn_check",
                    "str_remove_subject",
                    "str_remove_sender",
                    "str_remove_date",
                    "str_eliminateday",
                    "area_remove_item",
                    "area_remove_mail",
                ],
            ),
        ] {
            let row = Binding::new(pattern, Kind::Window, Requirement::Run);
            let present = |path: &str| {
                resolve(path)
                    .and_then(|id| tree.node(id))
                    .is_some_and(|node| row.kind.matches(node.kind))
            };
            for path in
                row.paths_with_mappings(0, present, super::mapping_keys(field(binding, "ids"), nation))
            {
                bind(&path, row.kind, row.requirement);
                if present(&path) {
                    for child in children {
                        bind(&format!("{path}/{child}"), canonical_kind(child), Required);
                    }
                }
            }
        }
    }
    result.apply_mappings(|path| id_mapping(field(binding, "ids"), path, nation));

    result
}
