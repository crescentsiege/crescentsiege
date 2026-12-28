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
        .chain(clan_window(profile).map(|_| CLAN_WINDOW))
        .chain(alliance_window(profile).map(|_| ALLIANCE_WINDOW))
        .chain(board_window(profile))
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
    if let Some(window) = clan_window(profile) {
        let spec = windows.entry(CLAN_WINDOW.into()).or_default();
        spec.controls
            .extend(window.controls().map(|(path, kind, _)| (path, kind)));
    }
    if let Some(window) = alliance_window(profile) {
        let spec = windows.entry(ALLIANCE_WINDOW.into()).or_default();
        spec.controls
            .extend(window.controls().map(|(path, kind, _)| (path, kind)));
    }
    letters_controls(&mut windows);
    symbols_controls(&mut windows, profile);
    rankings_controls(&mut windows, profile);
    if let Some(board) = ranking_board(profile) {
        let spec = windows.entry(board.window.clone()).or_default();
        spec.controls
            .extend(board.controls().map(|(path, kind, _)| (path, kind)));
    }
    windows
}

fn canonical_kind(path: &str) -> Kind {
    let id = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    match id.as_str() {
        "exit_room_secret" => Kind::Entry,
        "scroll" | "scrollbar_list" | "scrollbar_notice" | "scr_main" | "scr_id" => Kind::Scrollbar,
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

/// CSC-025 (Q-2425): the window that shows the clan in place of the `clan` and `clan_alt` pages.
pub const CLAN_WINDOW: &str = "clan_window";

/// CSC-025 (Q-2425): `clans.window`, the clan in a window of its own. Control paths are the window's.
#[derive(Debug, Clone, serde::Deserialize, PartialEq, Eq)]
pub struct ClanWindow {
    /// A tab button of the window and the `status` tab control it shows.
    #[serde(default)]
    pub tabs: BTreeMap<String, String>,
    pub rows: Vec<ClanRow>,
    #[serde(default)]
    pub class_pictures: Vec<ClassPicture>,
    /// `Text_clan_online`'s string, `{count}` the members online.
    #[serde(default)]
    pub online_text: Option<String>,
    #[serde(default)]
    pub last_text: Option<LastText>,
    #[serde(default)]
    pub notice: Option<ClanEditor>,
    #[serde(default)]
    pub note: Option<ClanEditor>,
}

/// CSC-025: one member row; `select` is the button that selects it and `picture` the prefix of its class pictures.
#[derive(Debug, Clone, serde::Deserialize, PartialEq, Eq)]
pub struct ClanRow {
    pub group: String,
    pub select: String,
    pub duty: String,
    pub name: String,
    pub level: String,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub last: Option<String>,
    #[serde(default)]
    pub picture: Option<String>,
}

/// CSC-025: a class picture row; an empty list matches every class or nation.
#[derive(Debug, Clone, serde::Deserialize, PartialEq, Eq)]
pub struct ClassPicture {
    #[serde(default)]
    pub classes: Vec<u16>,
    #[serde(default)]
    pub nations: Vec<u8>,
    pub suffix: String,
}

impl ClassPicture {
    pub fn matches(&self, class: u16, nation: u8) -> bool {
        (self.classes.is_empty() || self.classes.contains(&class))
            && (self.nations.is_empty() || self.nations.contains(&nation))
    }
}

/// CSC-025: the strings of a row's last login.
#[derive(Debug, Clone, serde::Deserialize, PartialEq, Eq)]
pub struct LastText {
    pub online: String,
    pub hours: String,
    pub days: String,
    pub unknown: String,
}

/// CSC-025: the notice or note editor, a group of the window.
#[derive(Debug, Clone, serde::Deserialize, PartialEq, Eq)]
pub struct ClanEditor {
    pub button: String,
    pub group: String,
    pub entry: String,
    #[serde(default)]
    pub count: Option<String>,
    pub ok: String,
    pub cancel: String,
}

impl ClanEditor {
    fn controls(&self) -> impl Iterator<Item = (&str, Kind)> {
        [
            Some((self.button.as_str(), Kind::Button)),
            Some((self.group.as_str(), Kind::Window)),
            Some((self.entry.as_str(), Kind::Entry)),
            self.count.as_deref().map(|path| (path, Kind::Text)),
            Some((self.ok.as_str(), Kind::Button)),
            Some((self.cancel.as_str(), Kind::Button)),
        ]
        .into_iter()
        .flatten()
    }
}

/// CSC-025 (Q-2425): `clans.window`, when set.
pub fn clan_window(profile: &Profile) -> Option<ClanWindow> {
    crate::engine::profile_fields::read(profile, "clans.window")
}

impl ClanWindow {
    /// CSC-025: the class picture suffixes, each once, in row order.
    pub fn picture_suffixes(&self) -> Vec<&str> {
        let mut suffixes: Vec<&str> = Vec::new();
        for row in &self.class_pictures {
            if !suffixes.contains(&row.suffix.as_str()) {
                suffixes.push(&row.suffix);
            }
        }
        suffixes
    }

    /// CSC-025: the window's controls, their kinds and whether each is optional. The page's fields and buttons
    /// (CSC-021, CSC-023) by the same names, `Text_clan_online`, `btn_close` and the class pictures are optional; the
    /// tabs, the rows and the editors the profile names are required. The four lists of the pages are not used.
    pub fn controls(&self) -> impl Iterator<Item = (String, Kind, bool)> + '_ {
        let page = PAGE
            .iter()
            .copied()
            .filter(|path| canonical_kind(path) != Kind::List)
            .chain(["Text_clan_online", "btn_close"])
            .map(|path| (path.to_owned(), canonical_kind(path), true));
        let tabs = self
            .tabs
            .keys()
            .map(|button| (button.clone(), Kind::Button, false));
        let rows = self.rows.iter().flat_map(|row| {
            [
                Some((row.group.as_str(), Kind::Window)),
                Some((row.select.as_str(), Kind::Button)),
                Some((row.duty.as_str(), Kind::Text)),
                Some((row.name.as_str(), Kind::Text)),
                Some((row.level.as_str(), Kind::Text)),
                row.note.as_deref().map(|path| (path, Kind::Text)),
                row.last.as_deref().map(|path| (path, Kind::Text)),
            ]
            .into_iter()
            .flatten()
            .map(|(path, kind)| (path.to_owned(), kind, false))
        });
        let suffixes = self.picture_suffixes();
        let pictures = self
            .rows
            .iter()
            .filter_map(|row| row.picture.as_deref())
            .flat_map(move |prefix| {
                suffixes
                    .clone()
                    .into_iter()
                    .map(move |suffix| (format!("{prefix}{suffix}"), Kind::Image, true))
            });
        let editors = [&self.notice, &self.note]
            .into_iter()
            .flatten()
            .flat_map(|editor| {
                editor
                    .controls()
                    .map(|(path, kind)| (path.to_owned(), kind, false))
            });
        page.chain(tabs).chain(rows).chain(pictures).chain(editors)
    }
}

/// CSC-052 (Q-2447): the window that shows the alliance in place of the `alliance_leader` and `alliance_member` pages.
pub const ALLIANCE_WINDOW: &str = "alliance_window";

/// CSC-052: the fields the window shares with the `alliance_leader` page, each optional, and its close button.
pub const ALLIANCE_FIELDS: &[&str] = &[
    "text_knightsname",
    "text_knights_duty",
    "text_knightsgrade",
    "img_symbol",
    "btn_refresh",
    "btn_knights",
    "btn_remove",
    "btn_knights_leave",
    "btn_close",
    "scrollbar_notice",
];

/// CSC-052 (Q-2447): `alliances.window`, the alliance in a window of its own. Control paths are the window's.
#[derive(Debug, Clone, serde::Deserialize, PartialEq, Eq)]
pub struct AllianceWindow {
    /// A tab button of the window and the `status` tab control it shows, as CSC-025's.
    #[serde(default)]
    pub tabs: BTreeMap<String, String>,
    /// A button that returns to the clan, as `btn_knights` does.
    #[serde(default)]
    pub clan_tab: Option<String>,
    /// 1 to 16 clan entries, the leading clan's first.
    pub clans: Vec<AllianceRow>,
    #[serde(default)]
    pub count: Option<String>,
    /// `count`'s string, `{count}` the clans in the alliance.
    #[serde(default)]
    pub count_text: Option<String>,
    /// The text that shows the alliance's notice, scrolled by `scrollbar_notice`.
    #[serde(default)]
    pub notice_text: Option<String>,
    #[serde(default)]
    pub notice: Option<ClanEditor>,
    #[serde(default)]
    pub remove_confirm: Option<RemoveConfirm>,
}

/// CSC-052: one clan entry; `select` selects its clan and `officers` are its officer rows.
#[derive(Debug, Clone, serde::Deserialize, PartialEq, Eq)]
pub struct AllianceRow {
    pub group: String,
    pub select: String,
    pub name: String,
    #[serde(default)]
    pub officers: Vec<OfficerRow>,
}

/// CSC-052: an officer row of a clan entry.
#[derive(Debug, Clone, serde::Deserialize, PartialEq, Eq)]
pub struct OfficerRow {
    pub group: String,
    pub duty: String,
    pub name: String,
}

/// CSC-052: the group that asks before a clan is removed; `message` (`{clan}`) is written in `text`.
#[derive(Debug, Clone, serde::Deserialize, PartialEq, Eq)]
pub struct RemoveConfirm {
    pub group: String,
    pub text: String,
    pub message: String,
    pub ok: String,
    pub cancel: String,
}

/// CSC-052 (Q-2447): `alliances.window`, when set.
pub fn alliance_window(profile: &Profile) -> Option<AllianceWindow> {
    crate::engine::profile_fields::read(profile, "alliances.window")
}

impl AllianceWindow {
    /// CSC-052: the window's controls, their kinds and whether each is optional. The fields it shares with
    /// `alliance_leader` and `btn_close` are optional; every control the profile names is required.
    pub fn controls(&self) -> impl Iterator<Item = (String, Kind, bool)> + '_ {
        let fields = ALLIANCE_FIELDS
            .iter()
            .map(|path| ((*path).to_owned(), canonical_kind(path), true));
        let buttons = self
            .tabs
            .keys()
            .chain(&self.clan_tab)
            .map(|button| (button.clone(), Kind::Button, false));
        let clans = self.clans.iter().flat_map(|row| {
            [
                (row.group.clone(), Kind::Window),
                (row.select.clone(), Kind::Button),
                (row.name.clone(), Kind::Text),
            ]
            .into_iter()
            .chain(row.officers.iter().flat_map(|officer| {
                [
                    (officer.group.clone(), Kind::Window),
                    (officer.duty.clone(), Kind::Text),
                    (officer.name.clone(), Kind::Text),
                ]
            }))
            .map(|(path, kind)| (path, kind, false))
        });
        let texts = [&self.count, &self.notice_text]
            .into_iter()
            .flatten()
            .map(|path| (path.clone(), Kind::Text, false));
        let notice = self.notice.iter().flat_map(|editor| {
            editor
                .controls()
                .map(|(path, kind)| (path.to_owned(), kind, false))
        });
        let confirm = self.remove_confirm.iter().flat_map(|confirm| {
            [
                (confirm.group.clone(), Kind::Window, false),
                (confirm.text.clone(), Kind::Text, false),
                (confirm.ok.clone(), Kind::Button, false),
                (confirm.cancel.clone(), Kind::Button, false),
            ]
        });
        fields
            .chain(buttons)
            .chain(clans)
            .chain(texts)
            .chain(notice)
            .chain(confirm)
    }
}

/// CSC-090A (Q-2432): `rankings.board`, one window for several rankings. Control paths are the window's.
#[derive(Debug, Clone, serde::Deserialize, PartialEq, Eq)]
pub struct RankingBoard {
    pub window: String,
    /// 1 to 16 titles, the first chosen at first.
    pub titles: Vec<BoardTitle>,
    /// The names of places 1 to 3.
    pub top: [String; 3],
    /// The place controls, one for each row.
    pub places: Vec<String>,
    /// The name controls of the scrolled rows.
    pub rows: Vec<String>,
    pub own: BoardOwn,
    /// The own place's text without one.
    pub own_none: String,
    /// The places moved since the last computing, without a sign.
    pub change: String,
    /// The up, same and down images.
    pub arrows: [String; 3],
    pub scroll: String,
    pub chooser: BoardChooser,
}

/// CSC-090A: a ranking of the board, its title and up to three information strings.
#[derive(Debug, Clone, serde::Deserialize, PartialEq, Eq)]
pub struct BoardTitle {
    pub ranking: u8,
    pub title: String,
    #[serde(default)]
    pub info: Vec<String>,
}

/// CSC-090A: the own place's control and its string, `{place}` the place.
#[derive(Debug, Clone, serde::Deserialize, PartialEq, Eq)]
pub struct BoardOwn {
    pub control: String,
    pub text: String,
}

/// CSC-090A: `button` shows or hides `group`, whose `list` has the titles; `current` shows the chosen one.
#[derive(Debug, Clone, serde::Deserialize, PartialEq, Eq)]
pub struct BoardChooser {
    pub button: String,
    pub group: String,
    pub list: String,
    pub current: String,
}

/// CSC-090A: the controls a chosen title's information strings are written to.
pub const BOARD_INFORMATION: [&str; 3] = ["information_0", "information_1", "information_2"];

/// CSC-090A (Q-2432): `rankings.board`, when set.
pub fn ranking_board(profile: &Profile) -> Option<RankingBoard> {
    crate::engine::profile_fields::read(profile, "rankings.board")
}

/// CSC-090A: the name of the board's window, when `rankings.board` is set.
pub fn board_window(profile: &Profile) -> Option<&str> {
    string_field(profile.get("rankings.board"), "window")
}

impl RankingBoard {
    /// CSC-090A: the window's controls, their kinds and whether each is optional: `btn_close` and the information
    /// texts are optional, every control the profile names is required.
    pub fn controls(&self) -> impl Iterator<Item = (String, Kind, bool)> + '_ {
        let texts = self
            .top
            .iter()
            .chain(&self.places)
            .chain(&self.rows)
            .chain([&self.own.control, &self.change, &self.chooser.current])
            .map(|path| (path.clone(), Kind::Text, false));
        let arrows = self.arrows.iter().map(|path| (path.clone(), Kind::Image, false));
        let others = [
            (self.scroll.clone(), Kind::Scrollbar, false),
            (self.chooser.button.clone(), Kind::Button, false),
            (self.chooser.group.clone(), Kind::Window, false),
            (self.chooser.list.clone(), Kind::List, false),
            ("btn_close".to_owned(), Kind::Button, true),
        ];
        let information = BOARD_INFORMATION
            .into_iter()
            .map(|path| (path.to_owned(), Kind::Text, true));
        texts.chain(arrows).chain(others).chain(information)
    }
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
    // CSC-025: a control the window names both as optional and as required is required.
    let window_optional: std::collections::BTreeSet<String> = match clan_window(profile) {
        Some(window) if name == CLAN_WINDOW => {
            let required: std::collections::BTreeSet<_> = window
                .controls()
                .filter(|(_, _, optional)| !optional)
                .map(|(path, _, _)| path)
                .collect();
            window
                .controls()
                .filter(|(path, _, optional)| *optional && !required.contains(path))
                .map(|(path, _, _)| path)
                .collect()
        }
        _ => Default::default(),
    };
    // CSC-052: likewise for the alliance window.
    let alliance_optional: std::collections::BTreeSet<String> = match alliance_window(profile) {
        Some(window) if name == ALLIANCE_WINDOW => {
            let required: std::collections::BTreeSet<_> = window
                .controls()
                .filter(|(_, _, optional)| !optional)
                .map(|(path, _, _)| path)
                .collect();
            window
                .controls()
                .filter(|(path, _, optional)| *optional && !required.contains(path))
                .map(|(path, _, _)| path)
                .collect()
        }
        _ => Default::default(),
    };
    // CSC-090A: likewise for the ranking board.
    let board_optional: std::collections::BTreeSet<String> = match ranking_board(profile) {
        Some(board) if board.window == name => {
            let required: std::collections::BTreeSet<_> = board
                .controls()
                .filter(|(_, _, optional)| !optional)
                .map(|(path, _, _)| path)
                .collect();
            board
                .controls()
                .filter(|(path, _, optional)| *optional && !required.contains(path))
                .map(|(path, _, _)| path)
                .collect()
        }
        _ => Default::default(),
    };
    for (path, kind) in controls {
        let requirement = match name {
            "clan" | "clan_alt" if OPTIONAL_CLAN_CONTROLS.contains(&path.as_str()) => {
                Optional { rule: "CSC-001" }
            }
            CLAN_WINDOW if window_optional.contains(&path) => Optional { rule: "CSC-025" },
            ALLIANCE_WINDOW if alliance_optional.contains(&path) => Optional { rule: "CSC-052" },
            _ if board_optional.contains(&path) => Optional { rule: "CSC-090A" },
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
    // CSC-110A (Q-2424): the count of friends goes into the page's optional `str_num` while the profile names its text.
    if name == "friends" && profile.str("friends.count_text").is_some_and(|id| !id.is_empty()) {
        bind("str_num", Kind::Text, Optional { rule: "CSC-110A" });
    }
    // CSC-131 (Q-2486): the alarm's optional `group_arrived`, shown for a new letter in place of `str_text`.
    if name == "mail_alarm" {
        bind("group_arrived", Kind::Window, Optional { rule: "CSC-131" });
    }
    // CSC-135 (Q-2486): the send group's optional hint, shown while the letter's text is empty.
    if name == "mail" {
        bind(
            "group_mailsend/str_warning",
            Kind::Text,
            Optional { rule: "CSC-135" },
        );
        // CSC-132 (Q-2495): the received group's optional letter search, an entry and its button.
        bind(
            "group_receive_item/edit_search",
            Kind::Entry,
            Optional { rule: "CSC-132" },
        );
        bind(
            "group_receive_item/btn_search",
            Kind::Button,
            Optional { rule: "CSC-132" },
        );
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::ui_bindings::LayoutTree;

    #[allow(clippy::unwrap_used)]
    fn load(social: &str) -> Result<Profile, crate::LoadError> {
        let source = crate::MemorySource::new()
            .with(
                crate::MANIFEST_ID,
                "name='clan-window'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['social']",
            )
            .with("profile/social.toml", social);
        Profile::load(
            &source,
            &crate::engine::profile_schema().unwrap(),
            &crate::engine::engine_tables().unwrap(),
        )
    }

    const WINDOW: &str = "[clans]\nwindow = {tabs = {btn_state = 'btn_status'}, rows = [{group = 'grp_row', \
                          select = 'grp_row/btn_select', duty = 'grp_row/text_duty', name = 'grp_row/text_name', \
                          level = 'grp_row/text_level', picture = 'grp_row/img_class_'}], class_pictures = \
                          [{classes = [1], suffix = '0'}, {suffix = '5'}, {nations = [2], suffix = '0'}], \
                          notice = {button = 'btn_notice', group = 'group_notice', entry = 'group_notice/edit_text', \
                          ok = 'group_notice/btn_ok', cancel = 'group_notice/btn_cancel'}}";

    /// CSC-025 (Q-2425): with `clans.window` the clan window is a social window: its tabs, rows and editors are
    /// required, its page fields and buttons and its class pictures (each suffix once) optional, and the pages' four
    /// lists are not bound. Without the key there is no clan window.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn csc_025_q2425_the_clan_window_binds_its_rows_tabs_and_editors() {
        let plain = load("").unwrap();
        assert!(!window_names(&plain).any(|name| name == CLAN_WINDOW));
        assert_eq!(clan_window(&plain), None);

        let profile = load(WINDOW).unwrap();
        assert!(window_names(&profile).any(|name| name == CLAN_WINDOW));
        let root = cs_formats::layout::read(
            b"format=1\ndesign_size=[100,100]\n[root]\nkind='window'\nrect=[0,0,100,100]\n".as_slice(),
        )
        .unwrap()
        .root;
        let tree = LayoutTree::new(&root);
        let result = expand_for(&tree, &profile, CLAN_WINDOW, 1);
        let mut required: Vec<_> = result.missing_required().collect();
        required.sort_unstable();
        assert_eq!(
            required,
            [
                "btn_notice",
                "btn_state",
                "group_notice",
                "group_notice/btn_cancel",
                "group_notice/btn_ok",
                "group_notice/edit_text",
                "grp_row",
                "grp_row/btn_select",
                "grp_row/text_duty",
                "grp_row/text_level",
                "grp_row/text_name",
            ]
        );
        let optional: Vec<_> = result.missing_optional().collect();
        for path in [
            "Text_ClansName",
            "Text_clan_online",
            "btn_close",
            "btn_clan_refresh",
            "scrollbar_list",
            "grp_row/img_class_0",
            "grp_row/img_class_5",
        ] {
            assert!(optional.contains(&(path, "CSC-025")), "{path}: {optional:?}");
        }
        assert!(
            !result
                .bindings
                .iter()
                .any(|entry| entry.path.starts_with("List_clan_") || entry.path == "grp_row/img_class_"),
            "the four lists and the bare prefix are not bound"
        );
        let window = clan_window(&profile).unwrap();
        assert_eq!(window.picture_suffixes(), ["0", "5"]);
        assert!(window.class_pictures[0].matches(1, 2) && !window.class_pictures[0].matches(2, 1));
        assert!(window.class_pictures[1].matches(9, 9));
    }

    /// CSC-025: an invalid or repeated control path is refused.
    #[test]
    fn csc_025_q2425_invalid_or_repeated_window_paths_are_refused() {
        let repeated = WINDOW.replace("select = 'grp_row/btn_select'", "select = 'grp_row'");
        let invalid = WINDOW.replace("picture = 'grp_row/img_class_'", "picture = 'grp_row//img_'");
        for (social, key) in [
            (repeated, "clans.window.rows.0.select"),
            (invalid, "clans.window.rows.0.picture"),
        ] {
            let problems = load(&social)
                .err()
                .map(|error| error.problems)
                .unwrap_or_default();
            assert!(
                problems.iter().any(|problem| problem.key.as_deref() == Some(key)),
                "{key}: {problems:?}"
            );
        }
    }

    const BOARD: &str = "[rankings]\nboard = {window = 'ranking_board', titles = [{ranking = 2, title = 'rank.title'}], \
                         top = ['str_top_1', 'str_top_2', 'str_top_3'], places = ['str_place_0'], rows = ['str_name_0'], \
                         own = {control = 'str_own', text = 'rank.own'}, own_none = 'rank.none', change = 'str_change', \
                         arrows = ['img_up', 'img_same', 'img_down'], scroll = 'scroll_rank', chooser = {button = \
                         'btn_title', group = 'base_titles', list = 'base_titles/list_titles', current = 'str_title'}}";

    /// CSC-090A (Q-2432): with `rankings.board` its window is a social window whose named controls are required and
    /// whose `btn_close` and information texts are optional; a repeated control, a row without its place or a window
    /// of another social window is refused. Without the key there is no board.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn csc_090a_q2432_the_ranking_board_binds_its_controls_and_refuses_repeats() {
        let plain = load("").unwrap();
        assert_eq!(ranking_board(&plain), None);
        assert!(!window_names(&plain).any(|name| name == "ranking_board"));

        let profile = load(BOARD).unwrap();
        assert!(window_names(&profile).any(|name| name == "ranking_board"));
        let root = cs_formats::layout::read(
            b"format=1\ndesign_size=[100,100]\n[root]\nkind='window'\nrect=[0,0,100,100]\n".as_slice(),
        )
        .unwrap()
        .root;
        let tree = LayoutTree::new(&root);
        let result = expand_for(&tree, &profile, "ranking_board", 1);
        let mut required: Vec<_> = result.missing_required().collect();
        required.sort_unstable();
        assert_eq!(
            required,
            [
                "base_titles",
                "base_titles/list_titles",
                "btn_title",
                "img_down",
                "img_same",
                "img_up",
                "scroll_rank",
                "str_change",
                "str_name_0",
                "str_own",
                "str_place_0",
                "str_title",
                "str_top_1",
                "str_top_2",
                "str_top_3",
            ]
        );
        let optional: Vec<_> = result.missing_optional().collect();
        for path in ["btn_close", "information_0", "information_1", "information_2"] {
            assert!(optional.contains(&(path, "CSC-090A")), "{path}: {optional:?}");
        }
        let board = ranking_board(&profile).unwrap();
        assert_eq!(board.titles[0].ranking, 2);
        assert!(board.titles[0].info.is_empty());

        for (social, key) in [
            (
                BOARD.replace("change = 'str_change'", "change = 'str_own'"),
                "rankings.board",
            ),
            (
                BOARD.replace("rows = ['str_name_0']", "rows = ['str_name_0', 'str_name_1']"),
                "rankings.board.places",
            ),
            (
                BOARD.replace("window = 'ranking_board'", "window = 'friends'"),
                "rankings.board.window",
            ),
        ] {
            let problems = load(&social)
                .err()
                .map(|error| error.problems)
                .unwrap_or_default();
            assert!(
                problems.iter().any(|problem| problem.key.as_deref() == Some(key)),
                "{key}: {problems:?}"
            );
        }
    }

    const ALLIANCE_CONFIG: &str = "[alliances]\nwindow = {tabs = {btn_state = 'btn_status'}, clan_tab = 'btn_clan', clans = \
                            [{group = 'grp_clan_0', select = 'grp_clan_0/btn_select', name = 'grp_clan_0/text_name', \
                            officers = [{group = 'grp_clan_0/grp_officer_0', duty = 'grp_clan_0/grp_officer_0/text_duty', \
                            name = 'grp_clan_0/grp_officer_0/text_name'}]}], count = 'text_count', \
                            remove_confirm = {group = 'group_purge', text = 'group_purge/str_purge', message = \
                            'alliance.purge', ok = 'group_purge/btn_ok', cancel = 'group_purge/btn_cancel'}}";

    /// CSC-052 (Q-2447): with `alliances.window` the alliance window is a social window: its tabs, clan entries,
    /// officers, count and confirm are required, the fields of `alliance_leader`, `btn_close` and `scrollbar_notice`
    /// optional. A repeated clan group is refused, and without the key there is no alliance window.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn csc_052_q2447_the_alliance_window_binds_its_clans_and_officers() {
        let plain = load("").unwrap();
        assert_eq!(alliance_window(&plain), None);
        assert!(!window_names(&plain).any(|name| name == ALLIANCE_WINDOW));

        let profile = load(ALLIANCE_CONFIG).unwrap();
        assert!(window_names(&profile).any(|name| name == ALLIANCE_WINDOW));
        let root = cs_formats::layout::read(
            b"format=1\ndesign_size=[100,100]\n[root]\nkind='window'\nrect=[0,0,100,100]\n".as_slice(),
        )
        .unwrap()
        .root;
        let tree = LayoutTree::new(&root);
        let result = expand_for(&tree, &profile, ALLIANCE_WINDOW, 1);
        let mut required: Vec<_> = result.missing_required().collect();
        required.sort_unstable();
        assert_eq!(
            required,
            [
                "btn_clan",
                "btn_state",
                "group_purge",
                "group_purge/btn_cancel",
                "group_purge/btn_ok",
                "group_purge/str_purge",
                "grp_clan_0",
                "grp_clan_0/btn_select",
                "grp_clan_0/grp_officer_0",
                "grp_clan_0/grp_officer_0/text_duty",
                "grp_clan_0/grp_officer_0/text_name",
                "grp_clan_0/text_name",
                "text_count",
            ]
        );
        let optional: Vec<_> = result.missing_optional().collect();
        for path in ALLIANCE_FIELDS {
            assert!(optional.contains(&(*path, "CSC-052")), "{path}: {optional:?}");
        }
        let window = alliance_window(&profile).unwrap();
        assert_eq!(window.clans[0].officers.len(), 1);
        assert_eq!(window.notice, None);

        let repeated = ALLIANCE_CONFIG.replace("select = 'grp_clan_0/btn_select'", "select = 'btn_clan'");
        let problems = load(&repeated)
            .err()
            .map(|error| error.problems)
            .unwrap_or_default();
        assert!(
            problems
                .iter()
                .any(|problem| problem.key.as_deref() == Some("alliances.window")),
            "{problems:?}"
        );
    }

    /// Whether the binding of `path` found its control.
    fn bound(result: &crate::engine::ui_bindings::Expanded<usize>, path: &str) -> bool {
        result
            .bindings
            .iter()
            .any(|entry| entry.path == path && entry.node.is_some())
    }

    /// CSC-132 (Q-2495), CSC-131 and CSC-135 (Q-2486): the letters' optional controls. The received group's search
    /// entry and button, the send group's hint and the alarm's `group_arrived` are optional: a layout without them
    /// leaves them unbound, never missing as required, and one with them binds them.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn csc_132_q2495_the_letter_search_and_the_q2486_controls_are_optional() {
        let profile = load("").unwrap();
        let read = |text: &str| cs_formats::layout::read(text.as_bytes()).unwrap().root;
        let empty = read("format=1\ndesign_size=[100,100]\n[root]\nkind='window'\nrect=[0,0,100,100]\n");
        let tree = LayoutTree::new(&empty);
        let mail = expand_for(&tree, &profile, "mail", 1);
        let optional: Vec<_> = mail.missing_optional().collect();
        for (path, rule) in [
            ("group_receive_item/edit_search", "CSC-132"),
            ("group_receive_item/btn_search", "CSC-132"),
            ("group_mailsend/str_warning", "CSC-135"),
        ] {
            assert!(optional.contains(&(path, rule)), "{path}: {optional:?}");
            assert!(!mail.missing_required().any(|missing| missing == path), "{path}");
        }
        let alarm = expand_for(&tree, &profile, "mail_alarm", 1);
        assert!(
            alarm
                .missing_optional()
                .any(|entry| entry == ("group_arrived", "CSC-131"))
        );

        let full = read(
            "format=1\ndesign_size=[100,100]\n[root]\nkind='window'\nrect=[0,0,100,100]\n\
             [[root.children]]\nid='group_receive_item'\nkind='window'\nrect=[0,0,100,100]\n\
             [[root.children.children]]\nid='edit_search'\nkind='entry'\nfont={role='ui',size=12}\nrect=[0,0,60,20]\n\
             [[root.children.children]]\nid='btn_search'\nkind='button'\nrect=[60,0,90,20]\n\
             [[root.children]]\nid='group_mailsend'\nkind='window'\nrect=[0,0,100,100]\n\
             [[root.children.children]]\nid='str_warning'\nkind='text'\nfont={role='ui',size=12}\nrect=[0,20,90,40]\n\
             [[root.children]]\nid='group_arrived'\nkind='window'\nrect=[0,0,100,100]\n",
        );
        let tree = LayoutTree::new(&full);
        let mail = expand_for(&tree, &profile, "mail", 1);
        for path in [
            "group_receive_item/edit_search",
            "group_receive_item/btn_search",
            "group_mailsend/str_warning",
        ] {
            assert!(bound(&mail, path), "{path}");
        }
        assert!(bound(
            &expand_for(&tree, &profile, "mail_alarm", 1),
            "group_arrived"
        ));
    }
}
