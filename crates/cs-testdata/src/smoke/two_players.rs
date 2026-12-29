//! TST-056: the smoke fixture with the windows two players use together (player menu, whisper, trade, stall, chat
//! room, clan chat; party and its board, friends, letters, clan and duel in [`social`]), in compact synthetic layouts,
//! and a stackable item to trade and sell.

mod social;

use std::{collections::BTreeMap, fmt::Write as _, path::Path};

use cs_formats::layout::{self, AreaKind, Entry, LayoutNode, NodeKind, Rect};

use super::{button, entry, fixture_files, node, put, text_style};

/// The stackable item the two-player steps trade and sell.
pub const DUO_HERB: u32 = 3001;
/// The clan the session seeds for the clan chat steps.
pub const DUO_CLAN: &str = "Duo";

/// The image each push button of these layouts shows for its state (UIS-030 roles 0 to 3: normal, pressed, hover,
/// disabled), so a check can tell the look drawn from the texture.
const LOOKS: [&str; 4] = [
    "ui/duo/look_normal.ktx2",
    "ui/duo/look_pressed.ktx2",
    "ui/duo/look_hover.ktx2",
    "ui/duo/look_disabled.ktx2",
];
/// The player menu's dynamic rows: whisper, trade, party, clan and duel, and one spare.
const MENU_ROWS: i32 = 6;
/// The frame drawn behind a chat room's title (CSC-153), first among the title's children.
const TITLE_FRAME: &str = "ui/duo/title_frame.ktx2";

/// The client-set styles a full package writes for these windows (52-mappings "Client-set styles"); the base
/// synthetic registry leaves them out.
const CLIENT_STYLES: &[(&str, &[&str])] = &[
    ("hp_bar", &["never_focus", "keep_on_hide_all"]),
    ("minimap", &["never_focus", "keep_on_hide_all"]),
    ("chat", &["never_focus", "keep_on_hide_all"]),
    ("info_box", &["never_focus", "keep_on_hide_all"]),
    ("hotkeys", &["never_focus", "keep_on_hide_all"]),
    ("buff_bar", &["never_focus", "keep_on_hide_all"]),
    ("top_notice", &["never_focus", "keep_on_hide_all"]),
    ("target_bar", &["never_focus", "keep_on_hide_all"]),
    ("task_bar", &["never_focus", "keep_on_hide_all"]),
];

const HUD: &str = "
chat.channels = [
    { name = 'say', receive = ['say'], send = 'say', button = 'btn_ch_say' },
    { name = 'whisper', receive = ['whisper'], send = 'whisper', prefix = '@', route = 'whisper' },
    { name = 'clan', receive = ['clan'], send = 'clan', prefix = '%', button = 'btn_ch_clan', requires = 'own_clan', colour = 0xff80ff80 },
    { name = 'system', route = 'info' },
]
cmd.list = [
    { word = 'hud.duo.pm', action = 'whisper_name' },
    { word = 'hud.duo.trade', action = 'server', arg = 'trade' },
    { word = 'hud.duo.stall', action = 'server', arg = 'stall' },
    { word = 'hud.duo.room', action = 'social', arg = 'room_create' },
    { word = 'hud.duo.promote', action = 'server', arg = 'party_promote' },
    { word = 'hud.duo.board', action = 'server', arg = 'board' },
    { word = 'hud.duo.friends', action = 'window', arg = 'friends' },
    { word = 'hud.duo.mail', action = 'window', arg = 'mail' },
    { word = 'hud.duo.exit', action = 'exit' },
    { word = 'hud.duo.found', action = 'social', arg = 'clan_create' },
    { word = 'hud.duo.notice', action = 'social', arg = 'clan_notice' },
    { word = 'hud.duo.clan_leave', action = 'social', arg = 'clan_leave' },
]
windows.friends.rows.List_Friends = { rows = [
    { label = 'group_row0/str_name', group = 'group_row0', marks = { online = 'group_row0/img_on', party = 'group_row0/img_party', offline = 'group_row0/img_off' } },
    { label = 'group_row1/str_name', group = 'group_row1', marks = { online = 'group_row1/img_on', party = 'group_row1/img_party', offline = 'group_row1/img_off' } },
    { label = 'group_row2/str_name', group = 'group_row2', marks = { online = 'group_row2/img_on', party = 'group_row2/img_party', offline = 'group_row2/img_off' } },
], select = 'img_choice' }
";

const HUD_STRINGS: &str = "
\"hud.duo.pm\" = \"PM\"
\"hud.duo.trade\" = \"trade\"
\"hud.duo.stall\" = \"stall\"
\"hud.duo.room\" = \"room\"
\"hud.duo.promote\" = \"promote\"
\"hud.duo.board\" = \"recruit\"
\"hud.duo.friends\" = \"friends\"
\"hud.duo.mail\" = \"mail\"
\"hud.duo.exit\" = \"quit\"
\"hud.duo.found\" = \"found\"
\"hud.duo.notice\" = \"notice\"
\"hud.duo.clan_leave\" = \"leaveclan\"
";

const SOCIAL: &str = "
[menu]
dynamic = [
    { label = 'menu.duo.whisper', action = 'whisper' },
    { label = 'menu.duo.trade', action = 'trade' },
    { label = 'menu.duo.party', action = 'party_invite' },
    { label = 'menu.duo.clan', action = 'clan_invite' },
    { label = 'menu.duo.duel', action = 'duel' },
]
[clans]
appoint_duty = 3
# The page asks for the member list on opening and again on each join or leave: no interval between the two.
list_interval = 0.0
[mail]
page_size = 2
";

const STALLS: &str = "
[mch.stall]
styles = [{ style = 0, board = 'stall_board', board_cells = 2 }]
[mch.cells.stall_setup]
stall = ['stall_0', 'stall_1', 'stall_2', 'stall_3']
copy = ['copy_0', 'copy_1', 'copy_2', 'copy_3', 'copy_4', 'copy_5', 'copy_6', 'copy_7']
[mch.cells.stall_buy]
stall = ['stall_0', 'stall_1', 'stall_2', 'stall_3']
copy = ['copy_0', 'copy_1', 'copy_2', 'copy_3', 'copy_4', 'copy_5', 'copy_6', 'copy_7']
[mch.cells.stall_board]
board = ['board_0', 'board_1']
";

const ITEM_STRINGS: &str = "
'items.count.amount'='Amount'
'items.code.failed'='Request refused'
'items.code.no_space'='No space'
'items.code.not_enough_money'='Too little money'
'items.code.too_far'='Too far'
'items.code.price_changed'='Price changed'
'items.trade.asking'='Asking {other} to trade'
'items.trade.waiting'='{self} asked {other}'
'items.trade.asked'='{other} asks {self} to trade'
'items.trade.confirm'='Confirm the trade?'
'items.trade.cannot'='Cannot trade'
'items.trade.refused_auto'='Trade refused automatically'
'items.trade.declined'='{other} declined'
'items.trade.cancelled'='Trade with {other} cancelled'
'items.trade.busy'='{other} is busy'
'items.trade.too_far'='{other} is too far'
'items.trade.not_allowed'='Trade with {other} not allowed'
'items.trade.blocked'='{other} refuses trades'
'items.trade.failed'='Trade with {other} failed'
'items.trade.done'='Trade with {other} done'
'items.trade.left'='{other} left the trade'
'items.stall.cannot'='Cannot open a stall'
'items.stall.full'='Stall full'
'items.stall.count_prompt'='How many?'
'items.stall.price_prompt'='Unit price?'
'items.stall.confirm_price'='List {count} {item} at {price} for {total}?'
'items.stall.confirm_buy'='Buy {count} {item} at {price} for {total}?'
'items.stall.quit_confirm'='Close your stall?'
'items.stall.advert_location'=' ({x}, {z})'
'items.stall.opened'='Stall opened at {hour}:{minute}'
'items.stall.closed'='Stall closed at {hour}:{minute}'
'items.stall.bought'='Bought {count} {item} for {total}'
'items.stall.sold'='{buyer} bought {count} {item} at {price}, paid {received}'
";

const ROOM_STRINGS: &str = "
'rooms.count_text'='{count}/{max}'
'rooms.event.joined'='{name} joined'
'rooms.event.left'='{name} left'
'rooms.spam_text'='Wait'
'rooms.too_far'='Too far from the room'
'rooms.no_move'='You are in a room'
'rooms.no_zone'='Leave the room first'
'rooms.owner_only'='Only the owner can do that'
";

/// Writes the smoke fixture with TST-056's windows to `folder`.
pub fn generate_two_players(folder: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let mut files = fixture_files(None)?;
    add_two_players(&mut files)?;
    crate::write_files(folder, files)?;
    Ok(())
}

fn add_two_players(files: &mut BTreeMap<String, Vec<u8>>) -> Result<(), Box<dyn std::error::Error>> {
    let registry_id = layout::registry::ASSET_ID;
    let mut registry = text(files, registry_id)?;
    for &(window, styles) in CLIENT_STYLES {
        registry = with_styles(&registry, window, styles);
    }
    for (name, rect, children, entry) in windows().into_iter().chain(social::windows()) {
        let asset = format!("ui/duo/{name}.cslayout");
        writeln!(registry, "\n[{name}]\nlayout = {asset:?}\n{entry}")?;
        files.insert(
            asset,
            layout::write(&layout::Layout {
                format: layout::FORMAT_VERSION,
                design_size: [1024, 768],
                root: LayoutNode {
                    children,
                    ..node(name, rect, NodeKind::Window { styles: vec![] })
                },
            })?
            .into_bytes(),
        );
    }
    let registry = social::place_windows(&registry)?;
    put(files, registry_id, &registry);

    // HUD-100: the chat window's channel buttons.
    let chat_id = "ui/hud/chat.cslayout";
    let mut chat = layout::read(files.get(chat_id).ok_or("missing smoke chat layout")?)?;
    chat.root.children.extend([
        push_button("btn_ch_say", [200, 0, 240, 18]),
        push_button("btn_ch_clan", [200, 20, 240, 38]),
    ]);
    files.insert(chat_id.into(), layout::write(&chat)?.into_bytes());

    let swatch = files
        .get("textures/rgba8_nomips.ktx2")
        .ok_or("missing synthetic texture")?
        .clone();
    for texture in LOOKS.iter().chain([&TITLE_FRAME]) {
        files.insert((*texture).into(), swatch.clone());
    }

    let manifest = text(files, "profile/profile.toml")?.replace(
        "'quests_party_ui']",
        "'quests_party_ui','quests_party','social','stalls_ui','war','wkc']",
    );
    put(files, "profile/profile.toml", &manifest);
    let hud = format!("{HUD}{}", text(files, "profile/hud.toml")?);
    put(files, "profile/hud.toml", &hud);
    put(files, "profile/social.toml", SOCIAL);
    put(files, "profile/ui/stalls.toml", STALLS);
    let bindings_id = cs_profile::engine::controls::BINDINGS_FILE;
    let bindings = format!(
        "{}\n[[bind]]\naction='hud.chat_focus'\nkeys=['Enter']\n",
        text(files, bindings_id)?
    );
    put(files, bindings_id, &bindings);

    let items_id = "tables/items.toml";
    let items = text(files, items_id)?.replace(
        "weight = 1200",
        "weight = 1200\nicon = 'textures/smoke-icon.ktx2'",
    );
    let items = format!(
        "{items}\n[[row]]\nid = {DUO_HERB}\nname = \"item.duo_herb\"\ncategory = \"other\"\nstack_max = 20\nweight = 10\nicon = 'textures/smoke-icon.ktx2'\n"
    );
    put(files, items_id, &items);
    for (id, extra) in [
        ("strings/en/item.toml", "\n'item.duo_herb'='Field herb'\n"),
        ("strings/en/items.toml", ITEM_STRINGS),
        ("strings/en/hud.toml", HUD_STRINGS),
    ] {
        let joined = format!("{}\n{extra}", text(files, id)?);
        put(files, id, &joined);
    }
    put(
        files,
        "strings/en/menu.toml",
        "'menu.duo.whisper'='Whisper'\n'menu.duo.trade'='Trade'\n'menu.duo.party'='Party'\n\
         'menu.duo.clan'='Clan'\n'menu.duo.duel'='Duel'\n",
    );
    put(files, "strings/en/rooms.toml", ROOM_STRINGS);
    social::add(files)?;
    Ok(())
}

fn text(files: &BTreeMap<String, Vec<u8>>, id: &str) -> Result<String, Box<dyn std::error::Error>> {
    Ok(String::from_utf8(
        files.get(id).ok_or_else(|| format!("missing {id}"))?.clone(),
    )?)
}

/// `registry` with `styles` added to the entry of `window`, beside any styles it has; an entry it lacks is left out.
fn with_styles(registry: &str, window: &str, styles: &[&str]) -> String {
    let header = format!("[{window}]");
    let mut out = Vec::new();
    let mut inside = false;
    let mut written = false;
    let line_for = |existing: &[String]| {
        let mut all: Vec<String> = existing.to_vec();
        for style in styles {
            if !all.iter().any(|name| name == style) {
                all.push((*style).to_owned());
            }
        }
        let quoted: Vec<_> = all.iter().map(|name| format!("'{name}'")).collect();
        format!("styles = [{}]", quoted.join(", "))
    };
    for line in registry.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            if inside && !written {
                out.push(line_for(&[]));
                written = true;
            }
            inside = trimmed == header;
        }
        if inside
            && let Some(list) = trimmed
                .strip_prefix("styles")
                .map(str::trim_start)
                .and_then(|rest| rest.strip_prefix('='))
        {
            let existing: Vec<String> = list
                .trim()
                .trim_start_matches('[')
                .trim_end_matches(']')
                .split(',')
                .map(|name| name.trim().trim_matches(['\'', '"']).to_owned())
                .filter(|name| !name.is_empty())
                .collect();
            out.push(line_for(&existing));
            written = true;
            continue;
        }
        out.push(line.to_owned());
    }
    if inside && !written {
        out.push(line_for(&[]));
    }
    let mut joined = out.join("\n");
    joined.push('\n');
    joined
}

/// A push button with one image per state, each drawn from [`LOOKS`].
fn push_button(id: &str, rect: Rect) -> LayoutNode {
    let [left, top, right, bottom] = rect;
    let size = [0, 0, right - left, bottom - top];
    let mut control = button(id, rect);
    control.children = LOOKS
        .iter()
        .zip(0u32..)
        .map(|(texture, role)| LayoutNode {
            role,
            ..image(&format!("img_{role}"), size, Some(texture))
        })
        .collect();
    control
}

/// A push button with a text child its behaviour labels (CSC-101), over one image per state.
fn labelled_button(id: &str, rect: Rect) -> LayoutNode {
    let [left, top, right, bottom] = rect;
    let mut control = push_button(id, rect);
    control.children.push(node(
        "label",
        [0, 0, right - left, bottom - top],
        NodeKind::Text(text_style()),
    ));
    control
}

fn image(id: &str, rect: Rect, texture: Option<&str>) -> LayoutNode {
    node(
        id,
        rect,
        NodeKind::Image {
            texture: texture.map(str::to_owned),
            uv: [0.0, 0.0, 1.0, 1.0],
            animated: false,
            fps: 0.0,
        },
    )
}

fn field(id: &str, rect: Rect) -> LayoutNode {
    node(id, rect, NodeKind::Text(text_style()))
}

fn multi_line(id: &str, rect: Rect) -> LayoutNode {
    node(
        id,
        rect,
        NodeKind::Text(layout::Text {
            single_line: false,
            ..text_style()
        }),
    )
}

fn edit(id: &str, rect: Rect, max_bytes: u16, digits: bool) -> LayoutNode {
    let mut control = entry(id, rect);
    if let NodeKind::Entry(spec) = &mut control.kind {
        *spec = Entry {
            digits,
            max_bytes,
            ..spec.clone()
        };
    }
    control
}

fn cell(id: &str, rect: Rect) -> LayoutNode {
    node(
        id,
        rect,
        NodeKind::Area {
            area_kind: AreaKind::Name("cell".into()),
        },
    )
}

fn group(id: &str, rect: Rect, children: Vec<LayoutNode>) -> LayoutNode {
    LayoutNode {
        children,
        ..node(id, rect, NodeKind::Window { styles: vec![] })
    }
}

/// A row of `count` 24 px cells named `{prefix}_{n}`, 30 px apart from `x`.
fn cells(prefix: &str, count: i32, x: i32, y: i32) -> impl Iterator<Item = LayoutNode> {
    (0..count).map(move |n| {
        let left = x + n * 30;
        cell(&format!("{prefix}_{n}"), [left, y, left + 24, y + 24])
    })
}

/// An entry dialog of MCH-001 or IWN-015: the entry, a prompt, OK and Cancel.
fn dialog(entry_id: &str, digits: bool) -> Vec<LayoutNode> {
    vec![
        edit(entry_id, [5, 5, 170, 25], 12, digits),
        field("text_prompt", [5, 26, 170, 44]),
        push_button("btn_ok", [5, 45, 80, 70]),
        push_button("btn_cancel", [95, 45, 170, 70]),
    ]
}

/// Each window's registry name, root rectangle, controls and registry lines besides its layout.
fn windows() -> Vec<(&'static str, Rect, Vec<LayoutNode>, &'static str)> {
    let menu_rows = (0..MENU_ROWS).flat_map(|n| {
        let rect = [0, n * 20, 110, n * 20 + 20];
        [
            image(&format!("img_dynamic{n:02}"), rect, None),
            labelled_button(&format!("btn_dynamic{n:02}"), rect),
        ]
    });
    let mut trade = vec![
        field("text_id_my", [5, 5, 125, 22]),
        field("text_id_other", [135, 5, 255, 22]),
        field("string_money_my", [5, 56, 125, 72]),
        field("string_money_other", [135, 56, 255, 72]),
        field("string_money_inv", [5, 108, 125, 124]),
        push_button("btn_gold", [5, 130, 55, 160]),
        push_button("btn_trade_my", [60, 130, 120, 160]),
        push_button("btn_trade_other", [125, 130, 185, 160]),
        push_button("btn_close", [190, 130, 250, 160]),
    ];
    trade.extend(cells("trade_own", 4, 5, 28));
    trade.extend(cells("trade_partner", 4, 135, 28));
    trade.extend(cells("inv_bag", 8, 5, 80));
    let stall_window = |own: bool| {
        let mut controls = if own {
            vec![
                edit("edit_title", [5, 4, 120, 22], 24, false),
                push_button("btn_ok", [125, 4, 180, 22]),
                push_button("btn_cancel", [185, 4, 245, 22]),
            ]
        } else {
            vec![
                field("text_title", [5, 4, 120, 22]),
                push_button("btn_ok", [125, 4, 180, 22]),
                push_button("btn_close", [185, 4, 245, 22]),
            ]
        };
        controls.push(field("text_money", [5, 100, 120, 118]));
        controls.extend(cells("stall", 4, 5, 30));
        controls.extend(cells("copy", 8, 5, 64));
        controls
    };
    vec![
        (
            "player_menu",
            [0, 0, 110, 40 + MENU_ROWS * 20],
            vec![
                image("img_head", [0, 0, 110, 20], None),
                group(
                    "base_dynamic",
                    [0, 20, 110, 20 + MENU_ROWS * 20],
                    menu_rows.collect(),
                ),
                group(
                    "base_default",
                    [0, 20 + MENU_ROWS * 20, 110, 40 + MENU_ROWS * 20],
                    vec![],
                ),
            ],
            "styles = ['hide_on_move']",
        ),
        (
            "whisper_open",
            [0, 0, 180, 110],
            vec![
                push_button("btn_bar", [0, 0, 30, 20]),
                field("exit_id", [35, 0, 110, 20]),
                push_button("btn_hide", [115, 0, 145, 20]),
                push_button("btn_close", [148, 0, 178, 20]),
                multi_line("exit_chat", [1, 24, 175, 72]),
                edit("edit_chat", [5, 78, 145, 97], 128, false),
                push_button("btn_chat", [148, 78, 178, 97]),
            ],
            "template = true",
        ),
        (
            "whisper_folded",
            [0, 0, 120, 22],
            vec![
                push_button("btn_bar", [0, 0, 30, 20]),
                field("exit_id", [33, 0, 88, 20]),
                push_button("btn_open", [90, 0, 119, 20]),
            ],
            "template = true",
        ),
        ("trade", [0, 0, 260, 170], trade, "place = 'centre'"),
        (
            "count_dialog",
            [0, 0, 175, 75],
            vec![
                edit("edit_trade", [5, 5, 170, 25], 12, true),
                field("String_PersonTradeEdit_Msg", [5, 26, 170, 44]),
                push_button("btn_ok", [5, 45, 80, 70]),
                push_button("btn_cancel", [95, 45, 170, 70]),
            ],
            "place = 'centre'\nstyles = ['always_on_top']",
        ),
        (
            "stall_setup",
            [0, 0, 250, 125],
            stall_window(true),
            "place = 'centre'\nstyles = ['hides_others', 'hide_on_move']",
        ),
        (
            "stall_buy",
            [0, 0, 250, 125],
            stall_window(false),
            "place = 'centre'\nstyles = ['hides_others', 'hide_on_move']",
        ),
        (
            "stall_count",
            [0, 0, 175, 75],
            dialog("edit_count", true),
            "place = 'centre'\nstyles = ['exclusive_mouse']",
        ),
        (
            "stall_price",
            [0, 0, 175, 75],
            dialog("edit_price", true),
            "place = 'centre'\nstyles = ['exclusive_mouse']",
        ),
        (
            "stall_confirm",
            [0, 0, 175, 75],
            vec![
                field("text_message", [5, 5, 170, 44]),
                push_button("btn_ok", [5, 45, 80, 70]),
                push_button("btn_cancel", [95, 45, 170, 70]),
            ],
            "place = 'centre'\nstyles = ['exclusive_mouse']",
        ),
        (
            "stall_board",
            [0, 0, 54, 26],
            cells("board", 2, 2, 1).collect(),
            "styles = ['never_focus']",
        ),
        (
            "room_create",
            [0, 0, 155, 100],
            vec![
                edit("edit_room_name", [5, 2, 150, 21], 20, false),
                edit("edit_limit", [5, 24, 150, 43], 2, true),
                edit("edit_password", [5, 46, 150, 65], 4, true),
                push_button("btn_ok", [5, 70, 75, 95]),
                push_button("btn_cancel", [80, 70, 150, 95]),
            ],
            "place = 'centre'",
        ),
        (
            "room",
            [0, 0, 215, 160],
            vec![
                field("text_room_name", [0, 0, 85, 19]),
                field("text_user_now_count", [85, 0, 160, 19]),
                push_button("btn_cancel", [165, 0, 194, 19]),
                push_button("btn_small", [165, 24, 194, 43]),
                multi_line("text_chat", [0, 24, 120, 90]),
                multi_line("exit_user_name", [120, 24, 160, 90]),
                edit("edit_chat", [5, 96, 160, 115], 100, false),
                edit("exit_room_secret", [5, 125, 160, 144], 4, true),
                push_button("btn_secret_change", [165, 125, 194, 144]),
            ],
            "",
        ),
        (
            "room_title",
            [0, 0, 100, 22],
            vec![
                image("img_frame", [0, 0, 100, 22], Some(TITLE_FRAME)),
                field("str_room_name", [2, 2, 78, 20]),
                image("img_secret", [80, 0, 100, 20], None),
            ],
            "template = true",
        ),
        (
            "room_enter",
            [0, 0, 155, 95],
            vec![
                field("str_room_name", [5, 2, 150, 21]),
                edit("edit_secret_num", [5, 24, 150, 43], 4, true),
                push_button("bt_ok", [5, 50, 75, 80]),
                push_button("bt_cancel", [80, 50, 150, 80]),
            ],
            "place = 'centre'\nstyles = ['hide_on_move']",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TST-056: the two-player package registers each window its steps use, with a layout of its own, and gives the
    /// HUD bars the client-set styles a full package has, so targeting a player hides no open stall.
    #[test]
    fn tst_056_two_player_package_registers_its_windows_and_the_client_set_styles() {
        let mut files = fixture_files(None).unwrap();
        add_two_players(&mut files).unwrap();
        let registry = text(&files, layout::registry::ASSET_ID).unwrap();
        for (name, ..) in windows().into_iter().chain(social::windows()) {
            assert_eq!(
                registry.matches(&format!("[{name}]\n")).count(),
                1,
                "{name} in {registry}"
            );
            assert!(files.contains_key(&format!("ui/duo/{name}.cslayout")), "{name}");
        }
        let entry = |name: &str| {
            let start = registry.find(&format!("[{name}]\n")).unwrap();
            let rest = &registry[start + 1..];
            rest[..rest.find("\n[").unwrap_or(rest.len())].to_owned()
        };
        assert!(
            entry("target_bar").contains("styles = ['never_focus', 'keep_on_hide_all']"),
            "{}",
            entry("target_bar")
        );
        assert!(
            entry("task_bar").contains("styles = ['never_focus', 'always_on_top', 'keep_on_hide_all']"),
            "{}",
            entry("task_bar")
        );
        assert!(files.contains_key(LOOKS[3]));
    }

    /// TST-056's second part: the package turns on the party, war and duel parts, keeps the party board's queries
    /// unthrottled, names an appointable clan duty and the duel arena's hostility row, gives the inventory bag cells
    /// to drag a letter's item from and the clan page controls a press reaches, and moves that page off the centre.
    #[test]
    fn tst_056_two_player_package_carries_the_second_parts_profile_tables_and_pages() {
        let mut files = fixture_files(None).unwrap();
        add_two_players(&mut files).unwrap();
        let manifest = text(&files, "profile/profile.toml").unwrap();
        for part in ["'quests_party'", "'social'", "'war'", "'wkc'"] {
            assert!(manifest.contains(part), "{part} in {manifest}");
        }
        assert!(
            text(&files, "profile/ui/quests_party.toml")
                .unwrap()
                .contains("recruit_at = 2")
        );
        assert!(
            text(&files, "profile/world/quests_party.toml")
                .unwrap()
                .contains("query_interval = 0.0")
        );
        assert!(
            text(&files, "profile/social.toml")
                .unwrap()
                .contains("appoint_duty = 3")
        );
        assert!(
            text(&files, "profile/social.toml")
                .unwrap()
                .contains("list_interval = 0.0")
        );
        assert!(files.contains_key("fonts/ui.ttf"));
        assert!(
            text(&files, "profile/ui/fonts.toml")
                .unwrap()
                .contains("regular = 'fonts/ui.ttf'")
        );
        assert!(text(&files, "package.toml").unwrap().contains("[licences]"));
        assert!(text(&files, "profile/war.toml").unwrap().contains("arenas = [2]"));
        assert!(
            text(&files, "tables/clan_duties.toml")
                .unwrap()
                .contains("appointable = true")
        );
        assert!(
            text(&files, "tables/hostility.toml")
                .unwrap()
                .contains("players = 'all'")
        );
        let hud = text(&files, "profile/hud.toml").unwrap();
        for arg in [
            "party_promote",
            "'board'",
            "'friends'",
            "'mail'",
            "clan_create",
            "clan_notice",
            "clan_leave",
        ] {
            assert!(hud.contains(arg), "{arg} in {hud}");
        }
        let social = text(&files, "profile/social.toml").unwrap();
        for action in ["party_invite", "clan_invite", "'duel'"] {
            assert!(social.contains(action), "{action} in {social}");
        }
        let inventory = layout::read(files.get("ui/smoke/inventory.cslayout").unwrap()).unwrap();
        let bag = inventory
            .root
            .children
            .iter()
            .filter(|child| child.id.starts_with("inv_bag_"))
            .count();
        assert_eq!(bag, social::INVENTORY_BAG_CELLS as usize);
        let clan = layout::read(files.get("ui/smoke/clan.cslayout").unwrap()).unwrap();
        for id in ["Btn_clan_Appoint", "List_clan_ChrID", "text_notice"] {
            let control = clan.root.children.iter().find(|child| child.id == id).unwrap();
            assert_ne!(control.rect, [0; 4], "{id}");
        }
        let registry = text(&files, layout::registry::ASSET_ID).unwrap();
        assert!(
            registry
                .contains("[clan]\nlayout = \"ui/smoke/clan.cslayout\"\nplace = {centre={offset=[-330,0]}}"),
            "{registry}"
        );
        let menu = layout::read(files.get("ui/duo/player_menu.cslayout").unwrap()).unwrap();
        let rows = menu.root.children[1]
            .children
            .iter()
            .filter(|row| row.id.starts_with("btn_dynamic"))
            .count();
        assert_eq!(rows, MENU_ROWS as usize);
    }

    #[test]
    fn tst_056_styles_join_an_existing_list_or_start_one() {
        let registry = "[a]\nlayout = 'x'\nstyles = ['never_focus']\n[b]\nlayout = 'y'\n[[c]]\n";
        let joined = with_styles(registry, "a", &["never_focus", "keep_on_hide_all"]);
        assert!(joined.contains("[a]\nlayout = 'x'\nstyles = ['never_focus', 'keep_on_hide_all']\n[b]"));
        let started = with_styles(registry, "b", &["never_focus"]);
        assert!(started.contains("[b]\nlayout = 'y'\nstyles = ['never_focus']\n[[c]]"));
        let last = with_styles("[a]\nlayout = 'x'", "a", &["never_focus"]);
        assert_eq!(last, "[a]\nlayout = 'x'\nstyles = ['never_focus']\n");
        assert_eq!(with_styles(registry, "z", &["never_focus"]), registry);
    }
}
