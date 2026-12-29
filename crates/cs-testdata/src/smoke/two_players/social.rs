//! TST-056's second part: the windows, profile values, tables and strings that party (with its board), friends,
//! letters, clan and duel take, in compact synthetic layouts. The windows a player keeps open beside the other's model
//! sit off the screen's centre, where the steps press the other player.

use std::collections::BTreeMap;

use cs_formats::layout::{self, AreaKind, ButtonMode, LayoutNode, NodeKind, Rect};

use super::{
    super::{area, list, node},
    cells, edit, field, group, image, multi_line, push_button, put, text,
};

type Error = Box<dyn std::error::Error>;

/// Where the windows a player keeps open beside the other player's model are placed: off the screen's centre.
const PARTY_PLACE: &str = "place = {centre={offset=[330,-200]}}";
const FRIENDS_PLACE: &str = "place = {centre={offset=[330,80]}}";
const MAIL_PLACE: &str = "place = {centre={offset=[-300,0]}}";
/// The clan page and the status frame it shows in (the page follows the frame's anchor).
const CLAN_PLACE: &str = "place = {centre={offset=[-330,0]}}";
/// The board's registration dialogs sit below the board, which the client centres (NQP-072), so a press on the
/// board's close button lands on the board.
const BOARD_DIALOG_PLACE: &str = "place = {centre={offset=[0,200]}}";

/// The clan duties: the chief, the members a player joins as, and one duty a chief may appoint.
const CLAN_DUTIES: &str = "
[[row]]
id = 1
label = 'clans.duty.chief'
field_label = 'clans.duty.chief'
permissions = ['invite', 'remove', 'appoint', 'notice', 'disband', 'transfer']
chief = true
max = 1
sort = 0
[[row]]
id = 2
label = 'clans.duty.member'
field_label = 'clans.duty.member'
[[row]]
id = 3
label = 'clans.duty.officer'
field_label = 'clans.duty.officer'
appointable = true
sort = 50
";

/// The duel arena's hostility row: every player may strike every other (WAR-081).
const HOSTILITY: &str = "[[row]]\nid = 7\nplayers = 'all'\nnpcs = 'never'\n";

/// NQP-066: the board and its dialog open by themselves when a party reaches two, on the leader's screen and on the
/// joining member's.
const PARTY_UI: &str = "
[nqp.party]
recruit_at = 2
join_recruit = true
[nqp.board]
rows = 2
columns = [{ content = 'name', first = 0 }, { content = 'message', first = 2 }]
";

/// The server's minimum time between a player's board queries is off, so the query after a registration answers.
const PARTY_WORLD: &str = "[board]\nquery_interval = 0.0\n";

/// WAR-081: a duel from zone 1 is fought in zone 2, the two players 2 m apart.
const WAR: &str = "[duel]\nzones = [1]\narenas = [2]\nareas = [[16, 16, 16, 16], [16, 18, 16, 18]]\n";

const WKC: &str = "
[wkc.duel]
challenged = 'duel.duo.challenged'
waiting = 'duel.duo.waiting'
fighting = 'duel.duo.fighting'
in_party = 'duel.duo.in_party'
result = { won = 'duel.duo.won', lost = 'duel.duo.lost', draw = 'duel.duo.draw' }
";

const PARTY_STRINGS: &str = "
'party.invite_sent'='Party invitation sent to {name}.'
'party.invited'='{name} (level {level}, {class}) invites you to a party.'
'party.refused.declined'='{name} declined the invitation.'
'party.joined'='{name} joined the party.'
'party.new_leader'='{name} is the party leader.'
'party.confirm_leave'='Leave the party?'
'party.confirm_disband'='Disband the party?'
'party.confirm_kick'='Remove {name} from the party?'
'party.removed.left'='You left the party.'
'party.member_removed.left'='{name} left the party.'
'party.disbanded.too_few'='The party disbanded because too few members remain.'
'party.disbanded.leader'='The leader disbanded the party.'
'party.board.result.register'='Listed on the party board.'
'party.board.result.update'='Party board listing updated.'
";

const CLAN_STRINGS: &str = "
'clans.no_clan'='No clan'
'clans.member_count'='{count}/{max}'
'clans.create.prompt'='Name the clan'
'clans.create.confirm'='Found the clan for {cost}?'
'clans.invite.question'='{name} invites you to {clan}.'
'clans.leave.confirm'='Leave the clan?'
'clans.leave.chief_confirm'='Leave the clan you lead?'
'clans.event.joined'='{name} joined the clan.'
'clans.event.duty'='{name} has a new duty.'
'clans.event.notice'='The clan notice changed.'
'clans.event.left'='{name} left the clan.'
'clans.duty.chief'='Chief'
'clans.duty.member'='Member'
'clans.duty.officer'='Officer'
";

const MAIL_STRINGS: &str = "
'mail.count_text'='{count}/{max}'
'mail.page_text'='{page}/{pages}'
'mail.sender_text'='From {name}'
'mail.date_text'='{month}/{day}'
'mail.days_text'='{days} d'
'mail.postage_text'='Postage {amount}'
'mail.alarm_text'='A letter has arrived.'
'mail.alarm_name'='{name}'
'mail.sent_text'='The letter is on its way.'
";

const SOCIAL_STRINGS: &str = "
'social.code.declined'='{name} declined.'
'social.code.not_found'='{name} is not found.'
'social.code.too_soon'='Too soon.'
'social.code.no_target'='No target.'
'social.code.duplicate'='Already listed.'
'social.code.not_enough_money'='Too little money.'
'social.code.item_not_allowed'='That item cannot be sent.'
";

const DUEL_STRINGS: &str = "
'duel.duo.challenged'='{name} challenges you to a duel.'
'duel.duo.waiting'='Waiting for {name}.'
'duel.duo.fighting'='The duel with {name} begins.'
'duel.duo.in_party'='Leave the party to duel.'
'duel.duo.won'='You won the duel with {name}.'
'duel.duo.lost'='You lost the duel with {name}.'
'duel.duo.draw'='The duel with {name} is a draw.'
";

/// The `ui` font role the layouts' text and lists use.
const FONT_ROLES: &str = "[roles.ui]\nregular = 'fonts/ui.ttf'\n";

/// The registry entries the smoke fixture places at the centre that these steps keep open beside the other player:
/// the status frame and its clan page.
const MOVED: [&str; 2] = ["status", "clan"];

/// The inventory's bag cells, which a letter's item is dragged from.
pub(super) const INVENTORY_BAG_CELLS: i32 = 8;

/// Adds the profile values, tables, strings and layouts the second part's steps need.
pub(super) fn add(files: &mut BTreeMap<String, Vec<u8>>) -> Result<(), Error> {
    let ui = format!("{}\n{PARTY_UI}", text(files, "profile/ui/quests_party.toml")?);
    put(files, "profile/ui/quests_party.toml", &ui);
    put(files, "profile/world/quests_party.toml", PARTY_WORLD);
    put(files, "profile/war.toml", WAR);
    put(files, "profile/wkc.toml", WKC);
    put(files, "tables/clan_duties.toml", CLAN_DUTIES);
    put(files, "tables/hostility.toml", HOSTILITY);
    for (id, strings) in [
        ("strings/en/party.toml", PARTY_STRINGS),
        ("strings/en/clans.toml", CLAN_STRINGS),
        ("strings/en/mail.toml", MAIL_STRINGS),
        ("strings/en/social.toml", SOCIAL_STRINGS),
        ("strings/en/duel.toml", DUEL_STRINGS),
    ] {
        let joined = match files.get(id) {
            Some(bytes) => format!("{}\n{strings}", String::from_utf8(bytes.clone())?),
            None => strings.to_owned(),
        };
        put(files, id, &joined);
    }

    // A face for the layouts' `ui` font (STR-020): without one a list's rows have no height, so no press reaches
    // a member row. The synthetic capture face, under the workspace's own licence (STR-024, PKG-084).
    files.insert(
        "fonts/ui.ttf".into(),
        include_bytes!("../../../fixtures/captures/regular.ttf").to_vec(),
    );
    put(files, "profile/ui/fonts.toml", FONT_ROLES);
    let package = format!(
        "{}\n[licences]\n\"MIT\" = [\"fonts/**\"]\n",
        text(files, "package.toml")?
    );
    put(files, "package.toml", &package);

    // The clan page with every control in reach of a press, and the clan notice (CSC-180).
    let clan_id = "ui/smoke/clan.cslayout";
    let mut clan = layout::read(files.get(clan_id).ok_or("missing smoke clan page")?)?;
    clan.root.rect = [0, 0, 300, 205];
    clan.root.children = clan_page();
    files.insert(clan_id.into(), layout::write(&clan)?.into_bytes());

    // The inventory's bag cells (IWN-010), below its worn cell and preview.
    let inventory_id = "ui/smoke/inventory.cslayout";
    let mut inventory = layout::read(files.get(inventory_id).ok_or("missing smoke inventory")?)?;
    inventory.root.rect = [0, 0, 250, 180];
    inventory
        .root
        .children
        .extend(cells("inv_bag", INVENTORY_BAG_CELLS, 5, 148));
    files.insert(inventory_id.into(), layout::write(&inventory)?.into_bytes());
    Ok(())
}

/// `registry` with the status frame and the clan page moved off the screen's centre.
pub(super) fn place_windows(registry: &str) -> Result<String, Error> {
    let mut placed = registry.to_owned();
    for name in MOVED {
        let from = format!("[{name}]\nlayout = \"ui/smoke/{name}.cslayout\"\nplace = 'centre'");
        if placed.matches(&from).count() != 1 {
            return Err(format!("the smoke registry has no single centred {name} entry").into());
        }
        let to = format!("[{name}]\nlayout = \"ui/smoke/{name}.cslayout\"\n{CLAN_PLACE}");
        placed = placed.replace(&from, &to);
    }
    Ok(placed)
}

fn button(id: &str, rect: Rect) -> LayoutNode {
    push_button(id, rect)
}

fn toggle(id: &str, rect: Rect) -> LayoutNode {
    let mut control = push_button(id, rect);
    if let NodeKind::Button { mode, .. } = &mut control.kind {
        *mode = ButtonMode::Toggle;
    }
    control
}

fn progress(id: &str, rect: Rect) -> LayoutNode {
    node(
        id,
        rect,
        NodeKind::Progress {
            direction: Default::default(),
        },
    )
}

fn scrollbar(id: &str, rect: Rect) -> LayoutNode {
    node(id, rect, NodeKind::Scrollbar { vertical: true })
}

fn marked_area(id: &str, rect: Rect) -> LayoutNode {
    node(
        id,
        rect,
        NodeKind::Area {
            area_kind: AreaKind::Name("group".into()),
        },
    )
}

/// A row of buttons `width` apart from `x`, at `top`, 20 px high.
fn button_row(ids: &[&str], x: i32, top: i32, width: i32) -> Vec<LayoutNode> {
    ids.iter()
        .zip(0..)
        .map(|(id, n)| {
            let left = x + n * width;
            button(id, [left, top, left + width - 4, top + 20])
        })
        .collect()
}

/// NQP-060: the party bars, two rows: the name (a static with its label), the bars, the class, the level, the row's
/// press area and its order buttons; the party button below.
fn party() -> Vec<LayoutNode> {
    let mut controls = Vec::new();
    for row in 0..2 {
        let y = row * 46;
        let mut name = node(
            &format!("static_name_{row}"),
            [0, y, 90, y + 20],
            NodeKind::Static,
        );
        name.children.push(field("label", [0, 0, 90, 20]));
        controls.extend([
            name,
            progress(&format!("progress_hp_{row}"), [90, y, 155, y + 20]),
            progress(&format!("progress_mp_{row}"), [155, y, 220, y + 20]),
            marked_area(&format!("class_{row}"), [220, y, 238, y + 20]),
            field(&format!("txt_level_{row}"), [0, y + 22, 40, y + 42]),
            marked_area(&format!("area_{row}"), [45, y + 22, 130, y + 42]),
            button(&format!("btn_up_{row}"), [135, y + 22, 165, y + 42]),
            button(&format!("btn_down_{row}"), [170, y + 22, 200, y + 42]),
        ]);
    }
    controls.push(button("btn_party", [0, 94, 100, 114]));
    controls
}

/// NQP-071: the party board, two rows of a name and a message column.
fn party_board() -> Vec<LayoutNode> {
    let mut controls = vec![
        button("btn_kind", [0, 0, 30, 20]),
        field("text_kind", [32, 0, 90, 20]),
        button("btn_zone", [95, 0, 125, 20]),
        field("text_zone", [127, 0, 185, 20]),
        button("btn_level", [190, 0, 220, 20]),
        field("text_level", [222, 0, 280, 20]),
        button("btn_close", [340, 0, 378, 20]),
    ];
    for row in 0..2 {
        let y = 25 + row * 30;
        controls.extend([
            button(&format!("btn_{row:02}"), [0, y, 380, y + 28]),
            field(&format!("text_{:02}", row), [2, y, 120, y + 28]),
            field(&format!("text_{:02}", row + 2), [125, y, 378, y + 28]),
        ]);
    }
    controls.extend(button_row(
        &[
            "btn_search",
            "btn_refresh",
            "btn_page_down",
            "btn_page_up",
            "btn_auto",
            "btn_invite",
        ],
        0,
        88,
        63,
    ));
    controls.extend(button_row(
        &[
            "btn_whisper",
            "btn_register",
            "btn_cancel",
            "btn_edit",
            "btn_exit",
        ],
        0,
        112,
        63,
    ));
    controls.push(field("string_page", [316, 112, 378, 132]));
    controls.extend([
        list("list_kind", [0, 134, 120, 150]),
        list("list_zone", [125, 134, 245, 150]),
        list("list_level", [250, 134, 370, 150]),
    ]);
    controls
}

/// NQP-073: a registration dialog: its message, OK and Cancel, and the party dialog's first class toggle.
fn board_dialog(party: bool) -> Vec<LayoutNode> {
    let mut controls = vec![edit("edit_message", [5, 5, 205, 30], 80, false)];
    if party {
        controls.push(toggle("btn_class_0", [5, 35, 75, 55]));
    }
    controls.extend([
        button("btn_ok", [5, 65, 95, 90]),
        button("btn_cancel", [110, 65, 200, 90]),
    ]);
    controls
}

/// CSC-110: the friends page with three rows, each with its state marks (UIS-035A).
fn friends() -> Vec<LayoutNode> {
    let mut controls = vec![image("img_choice", [0, 0, 110, 20], None)];
    controls.extend((0..3).map(|row| {
        group(
            &format!("group_row{row}"),
            [0, row * 20, 110, row * 20 + 20],
            vec![
                image("img_on", [2, 4, 14, 16], None),
                image("img_party", [2, 4, 14, 16], None),
                image("img_off", [2, 4, 14, 16], None),
                field("str_name", [16, 0, 106, 20]),
            ],
        )
    }));
    controls.push(scrollbar("scrollbar_list", [112, 0, 122, 60]));
    controls.extend(button_row(
        &["Btn_Refresh", "Btn_Add", "Btn_Delete", "Btn_Whisper", "Btn_Party"],
        0,
        100,
        44,
    ));
    controls
}

/// A received letter's line (CSC-131).
fn mail_line(id: &str, top: i32) -> LayoutNode {
    group(
        id,
        [0, top, 200, top + 40],
        vec![
            area("area_mail", [0, 0, 200, 40], "letter"),
            area("area_item", [2, 2, 34, 34], "letter_item"),
            field("str_subject", [40, 0, 120, 18]),
            field("str_sendretext", [120, 0, 198, 18]),
            field("str_date", [40, 19, 140, 37]),
            field("str_eliminateday", [145, 19, 198, 37]),
            field("str_count", [4, 14, 32, 32]),
        ],
    )
}

fn remove_line(id: &str, top: i32) -> LayoutNode {
    group(
        id,
        [0, top, 200, top + 40],
        vec![
            area("area_remove_mail", [0, 0, 200, 40], "letter"),
            area("area_remove_item", [2, 2, 34, 34], "letter_item"),
            button("btn_check", [4, 10, 24, 30]),
            field("str_remove_subject", [40, 0, 120, 18]),
            field("str_remove_sender", [120, 0, 198, 18]),
            field("str_remove_date", [40, 19, 140, 37]),
            field("str_eliminateday", [145, 19, 198, 37]),
        ],
    )
}

/// CSC-130 to CSC-133: the letters window's received, delete and write tabs.
fn mail() -> Vec<LayoutNode> {
    let tabs = |own: &str| {
        let [first, second] = match own {
            "receive" => ["btn_remove_item", "btn_mailsend"],
            "remove" => ["btn_receive_item", "btn_mailsend"],
            _ => ["btn_receive_item", "btn_remove_item"],
        };
        vec![
            button(first, [0, 145, 30, 165]),
            button(second, [32, 145, 62, 165]),
        ]
    };
    let mut received = vec![
        mail_line("group_mail00", 0),
        mail_line("group_mail01", 40),
        field("str_mailcount", [0, 84, 60, 100]),
        field("str_page", [65, 84, 130, 100]),
        button("btn_pre", [136, 84, 166, 104]),
        button("btn_next", [168, 84, 198, 104]),
        button("btn_close", [96, 145, 126, 165]),
    ];
    received.extend(tabs("receive"));
    let mut delete = vec![
        remove_line("group_remove_mail00", 0),
        remove_line("group_remove_mail01", 40),
        button("btn_remove_check_all", [0, 84, 30, 104]),
        button("btn_remove_delete", [33, 84, 63, 104]),
        field("str_remove_page", [66, 84, 130, 100]),
        button("btn_remove_pre", [136, 84, 166, 104]),
        button("btn_remove_next", [168, 84, 198, 104]),
        button("btn_remove_close", [96, 145, 126, 165]),
    ];
    delete.extend(tabs("remove"));
    let mut body = edit("edit_text", [0, 44, 180, 88], 512, false);
    if let NodeKind::Entry(spec) = &mut body.kind {
        spec.multi_line = true;
    }
    let mut send = vec![
        edit("edit_receivername", [0, 0, 120, 20], 20, false),
        button("btn_address_list", [122, 0, 145, 20]),
        area("area_item", [150, 0, 182, 32], "letter_item"),
        field("str_count", [152, 12, 180, 30]),
        edit("edit_subject", [0, 22, 145, 42], 32, false),
        body,
        scrollbar("scroll", [185, 44, 195, 88]),
        area("area_sendmoney", [0, 92, 60, 110], "money"),
        field("str_sendmoney", [62, 92, 120, 110]),
        field("str_mymoney", [0, 112, 60, 128]),
        field("str_mailmoney", [62, 112, 120, 128]),
        button("btn_mailsend", [125, 92, 195, 112]),
        button("btn_close", [96, 145, 126, 165]),
    ];
    send.extend(tabs("send"));
    vec![
        group("group_receive_item", [0, 25, 200, 190], received),
        group("group_remove_item", [0, 25, 200, 190], delete),
        group("group_mailsend", [0, 25, 200, 190], send),
    ]
}

fn mail_read() -> Vec<LayoutNode> {
    vec![
        field("str_mailsubject", [0, 0, 120, 18]),
        field("str_sendername", [0, 20, 120, 38]),
        area("area_mailitem", [0, 40, 32, 72], "letter_item"),
        field("str_itemcount", [2, 52, 30, 70]),
        multi_line("str_mailtext", [36, 40, 145, 98]),
        scrollbar("scroll", [146, 40, 150, 98]),
        field("str_mailmoney", [0, 100, 100, 118]),
        button("btn_receive_item", [0, 120, 30, 140]),
        button("btn_remail", [32, 120, 62, 140]),
        button("btn_close", [64, 120, 94, 140]),
        button("btn_remove", [96, 120, 126, 140]),
    ]
}

/// CSC-180: the clan page, every control at a place a press reaches.
fn clan_page() -> Vec<LayoutNode> {
    let mut controls = vec![
        field("Text_ClansName", [4, 4, 150, 22]),
        field("Text_clan_Duty", [154, 4, 296, 22]),
        field("Text_clan_MemberCount", [4, 24, 150, 42]),
        field("Text_ClansGrade", [154, 24, 296, 42]),
        list("List_clan_Grade", [4, 46, 70, 146]),
        list("List_clan_ChrID", [70, 46, 170, 146]),
        list("List_clan_Level", [170, 46, 210, 146]),
        list("List_clan_Job", [210, 46, 280, 146]),
        scrollbar("scrollbar_list", [282, 46, 296, 146]),
        multi_line("text_notice", [4, 150, 296, 176]),
    ];
    controls.extend(button_row(
        &[
            "btn_clan_refresh",
            "btn_clan_admit",
            "Btn_clan_Appoint",
            "Btn_clan_Remove",
            "btn_clan_whisper",
            "btn_Clan_party",
            "Btn_clan_transfer",
        ],
        4,
        180,
        41,
    ));
    controls
}

/// Each window's registry name, root rectangle, controls and registry lines besides its layout.
pub(super) fn windows() -> Vec<(&'static str, Rect, Vec<LayoutNode>, &'static str)> {
    vec![
        ("party", [0, 0, 240, 116], party(), PARTY_PLACE),
        ("party_board", [0, 0, 380, 150], party_board(), ""),
        (
            "board_party_dialog",
            [0, 0, 210, 95],
            board_dialog(true),
            BOARD_DIALOG_PLACE,
        ),
        (
            "board_seeker_dialog",
            [0, 0, 210, 95],
            board_dialog(false),
            BOARD_DIALOG_PLACE,
        ),
        (
            "party_ask_bar",
            [0, 0, 150, 56],
            vec![
                field("txt_name", [0, 0, 150, 24]),
                button("btn_bar", [0, 30, 65, 54]),
                button("btn_open", [80, 30, 145, 54]),
            ],
            "styles = ['never_focus', 'always_on_top']",
        ),
        (
            "party_ask",
            [0, 0, 220, 70],
            vec![
                field("text_msg", [0, 0, 220, 40]),
                button("btn_ok", [0, 44, 65, 68]),
                button("btn_cancel", [80, 44, 145, 68]),
            ],
            "place = 'centre'",
        ),
        ("friends", [0, 0, 220, 124], friends(), FRIENDS_PLACE),
        ("mail", [0, 0, 200, 215], mail(), MAIL_PLACE),
        ("mail_read", [0, 0, 150, 145], mail_read(), ""),
        (
            "mail_alarm",
            [0, 0, 160, 62],
            vec![
                field("str_username", [5, 5, 155, 22]),
                field("str_text", [5, 24, 155, 40]),
                button("btn_ok", [55, 42, 105, 60]),
            ],
            "place = 'centre'\nstyles = ['always_on_top']",
        ),
        (
            "mail_address",
            [0, 0, 120, 100],
            vec![list("list_address", [0, 0, 120, 100])],
            "place = 'centre'",
        ),
        (
            "clan_name",
            [0, 0, 200, 80],
            vec![
                field("Text_Message", [5, 5, 195, 22]),
                edit("Edit_Clan", [5, 25, 195, 45], 24, false),
                button("btn_yes", [5, 50, 95, 75]),
                button("btn_no", [105, 50, 195, 75]),
            ],
            "place = 'centre'",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TST-056: the status frame and the clan page move off the centre, each once; a registry without the centred
    /// entry is refused.
    #[test]
    fn tst_056_the_clan_page_and_its_frame_move_off_the_centre() {
        let registry = "[status]\nlayout = \"ui/smoke/status.cslayout\"\nplace = 'centre'\n\
                        [clan]\nlayout = \"ui/smoke/clan.cslayout\"\nplace = 'centre'\n";
        let placed = place_windows(registry).unwrap();
        assert!(!placed.contains("place = 'centre'"), "{placed}");
        assert_eq!(placed.matches(CLAN_PLACE).count(), 2, "{placed}");
        assert!(place_windows("[status]\nlayout = \"ui/smoke/status.cslayout\"\n").is_err());
    }
}
