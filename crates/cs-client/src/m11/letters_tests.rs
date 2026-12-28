use cs_formats::layout::registry;
use cs_platform::input::CursorPosition;
use cs_profile::MemorySource;
use cs_proto::{self as p, ClientMessage as Request, ServerMessage as Reply};

use super::*;
use crate::front::social_test::Fixture;

const RECEIVE_LINE: &str = "group_receive_item/group_mail00";
const DELETE_LINE: &str = "group_remove_item/group_remove_mail00";

fn fixture(config: &str) -> Fixture {
    fixture_with(config, |_| {})
}

/// The letters fixture, with `edit` applied to the package last (to replace a string or a registry entry).
fn fixture_with(config: &str, edit: impl FnOnce(&mut MemorySource)) -> Fixture {
    Fixture::new(
        config,
        &[
            ("hp_bar", &["img_mail_normal", "img_mail_on"]),
            ("status", &["btn_close"]),
            (
                MAIL,
                &[
                    RECEIVE,
                    DELETE,
                    SEND,
                    "group_receive_item/str_mailcount",
                    RECEIVE_LINE,
                    "group_receive_item/group_mail00/str_subject",
                    "group_receive_item/group_mail00/str_sendretext",
                    "group_receive_item/group_mail00/str_date",
                    "group_receive_item/group_mail00/str_eliminateday",
                    "group_receive_item/group_mail00/area_item",
                    "group_receive_item/group_mail00/area_mail",
                    "group_receive_item/btn_pre",
                    "group_receive_item/btn_next",
                    "group_receive_item/str_page",
                    "group_receive_item/btn_remove_item",
                    "group_receive_item/btn_mailsend",
                    "group_receive_item/btn_close",
                    DELETE_LINE,
                    "group_remove_item/group_remove_mail00/str_remove_date",
                    "group_remove_item/group_remove_mail00/btn_check",
                    "group_remove_item/group_remove_mail00/area_remove_mail",
                    "group_remove_item/btn_remove_check_all",
                    "group_remove_item/btn_remove_delete",
                    "group_remove_item/btn_remove_next",
                    "group_remove_item/str_remove_page",
                    TO,
                    SUBJECT,
                    BODY,
                    "group_mailsend/str_mailmoney",
                    "group_mailsend/btn_address_list",
                    "group_mailsend/btn_mailsend",
                ],
            ),
            (
                READ,
                &[
                    "str_mailsubject",
                    "str_sendername",
                    "str_mailtext",
                    "str_mailmoney",
                    "btn_receive_item",
                    "btn_remove",
                    "btn_remail",
                    "btn_close",
                    "area_mailitem",
                    "str_itemcount",
                ],
            ),
            (ALARM, &["str_username", "str_text", "btn_ok"]),
            (ADDRESS, &["list_address"]),
        ],
        |source| {
            source.insert(
                "strings/en/mail.toml",
                r#"
"mail.count_text" = "{count} of {max}"
"mail.alarm_text" = "New letter"
"mail.alarm_name" = "For {name}"
"mail.sender_text" = "From {name}"
"mail.date_text" = "{year:int}-{month:int:02}-{day:int:02} [{yy}|{day:int}]"
"mail.history_date_text" = "{day}/{month:int:02}/{yy:int}"
"mail.days_text" = "{days} days"
"mail.page_text" = "{page} of {pages}"
"mail.reply_subject" = "Reply to {subject}"
"mail.notice_subject" = "Notice {subject}"
"mail.postage_text" = "Postage {amount} ({amount:int})"
"mail.sent_text" = "Posted"
"mail.full_text" = "Mailbox full"
"#,
            );
            source.insert(
                "strings/en/social.toml",
                "\"social.code.self\"='Cannot send to {name}'",
            );
            edit(source);
        },
    )
}

/// Replaces a text asset of the fixture package with `edit` of it.
fn edit_asset(source: &mut MemorySource, id: &str, edit: impl FnOnce(String) -> String) {
    let text = String::from_utf8(source.remove(id).unwrap()).unwrap();
    let edited = edit(text.clone());
    assert_ne!(edited, text, "{id} unchanged");
    source.insert(id, edited);
}

fn key(named: cs_ui::input::NamedKey) -> UiFrame {
    use cs_platform::input::{KeyEvent, PhysicalKey};
    use cs_ui::input::{ButtonState, KeyboardEvent, LogicalKey};
    let mut frame = UiFrame::default();
    frame.unhandled_keyboard.push(KeyboardEvent::Key(KeyEvent {
        physical: PhysicalKey::Unidentified(None),
        logical: LogicalKey::Named(named),
        location: Default::default(),
        state: ButtonState::Pressed,
        repeat: false,
        synthetic: false,
    }));
    frame
}

fn open(f: &mut Fixture) {
    f.front.toggle_social_mail(true);
}

fn click(f: &mut Fixture, window: &str, button: &str) {
    f.front.letters_input(&f.click(window, button));
}

fn read(f: &mut Fixture, history: bool, id: u64) {
    let path = if history {
        "group_remove_item/group_remove_mail00/area_remove_mail"
    } else {
        "group_receive_item/group_mail00/area_mail"
    };
    // The synthetic layout offsets nested lines past the root's own size; widen the live region
    // (children stay put) so the pointer reaches the line as it would in a real mailbox.
    let mail = f.window(MAIL);
    let [left, top, _, _] = f.front.ui.windows.window(mail).unwrap().rect();
    f.front
        .ui
        .windows
        .set_region(mail, [left, top, left + 400, top + 300]);
    let [x, y, _, _] = f.node(MAIL, path).rect;
    let mut frame = UiFrame::default();
    frame.input.left.release = true;
    frame.input.cursor = Some(CursorPosition {
        x: f64::from(x + 1),
        y: f64::from(y + 1),
    });
    f.front.letters_input(&frame);
    assert_eq!(f.requests(), [Request::MailRead(p::MailRead { id })], "{path}");
    f.reply(Reply::MailBody(p::MailBody {
        id,
        text: "One|Two\nThree".into(),
        item: None,
    }));
}

fn letter(id: u64, kind: p::LetterKind, sent: u64, money: u64) -> p::LetterHead {
    p::LetterHead {
        id,
        kind,
        from: "Mica".into(),
        subject: format!("Letter {id}"),
        sent,
        expires: 172_801,
        read: false,
        money,
        item: None,
    }
}

fn mail(f: &mut Fixture, letters: Vec<p::LetterHead>) {
    f.reply(Reply::MailList(p::MailList { capacity: 8, letters }));
}

fn notify(f: &mut Fixture, unread: u16, arrived: bool) {
    f.reply(Reply::MailNotify(p::MailNotify {
        unread,
        arrived,
        letters: 5,
        capacity: 12,
    }));
}

fn result(f: &mut Fixture, action: p::SocialAction, code: p::SocialCode, ids: Vec<u64>) {
    f.reply(Reply::SocialResult(p::SocialResult {
        action,
        code,
        name: None,
        amount: None,
        ids,
        detail: None,
    }));
}

#[test]
fn t_csc_130_mail_toggle_respects_visible_blocker_and_list_gate() {
    let mut f = fixture("mail.blocked_by=['mail_alarm']");
    notify(&mut f, 0, true);
    open(&mut f);
    assert!(!f.visible(MAIL));
    assert!(f.requests().is_empty());
    click(&mut f, ALARM, "btn_ok");
    let status = f.window("status");
    f.front.ui.windows.show(status, true);
    open(&mut f);
    assert!(f.visible(MAIL));
    assert!(!f.visible("status"));
    assert!(!f.node(MAIL, RECEIVE).hidden);
    assert!(f.node(MAIL, SEND).hidden);
    assert_eq!(f.text(MAIL, "group_receive_item/str_mailcount"), "5 of 12");
    assert_eq!(f.requests(), [Request::MailListRequest(p::MailListRequest {})]);
    open(&mut f);
    assert!(!f.visible(MAIL));
    f.at(1.9);
    open(&mut f);
    assert!(f.requests().is_empty());
    open(&mut f);
    f.at(2.0);
    open(&mut f);
    assert_eq!(f.requests(), [Request::MailListRequest(p::MailListRequest {})]);
}

#[test]
fn t_csc_131_unread_indicator_tracks_count_and_alarm_appears_once() {
    let mut f = fixture("mail.alarm_above=15");
    notify(&mut f, 2, false);
    assert!(!f.node("hp_bar", "img_mail_on").hidden);
    assert!(f.visible(ALARM));
    assert_eq!(f.text(ALARM, "str_text"), "New letter");
    assert_eq!(f.text(ALARM, "str_username"), "For Aster");
    let [_, top, _, bottom] = f.front.ui.windows.window(f.window(ALARM)).unwrap().rect();
    assert_eq!((top + bottom) / 2, 225);
    click(&mut f, ALARM, "btn_ok");
    notify(&mut f, 3, true);
    assert!(!f.visible(ALARM));
    notify(&mut f, 0, false);
    assert!(f.node("hp_bar", "img_mail_on").hidden);
}

// T-HUD-22 (HUD-025): both mail icons start hidden; the unread icon carries `hud.mail.tooltip` in
// `hud.mail.tooltip_colour`, shows while unread letters are above 0, and a click on it opens the mail window and
// hides it.
#[test]
fn t_hud_22_mail_icon_tooltip_and_click_open_the_mail_window() {
    let mut f = fixture("");
    for icon in ["img_mail_normal", "img_mail_on"] {
        assert!(f.node("hp_bar", icon).hidden, "{icon} starts hidden");
    }
    let icon = f.node("hp_bar", "img_mail_on");
    assert_eq!(
        icon.tooltip,
        Some(cs_formats::layout::TextValue::Id(
            "hud.mail.tooltip".parse().unwrap()
        ))
    );
    assert_eq!(icon.tooltip_colour, Some(0xff80_80ff));
    notify(&mut f, 1, false);
    assert!(!f.node("hp_bar", "img_mail_on").hidden);
    assert!(f.node("hp_bar", "img_mail_normal").hidden);
    assert!(!f.visible(MAIL));
    let [l, t, r, b] = f.node("hp_bar", "img_mail_on").rect;
    let mut frame = UiFrame::default();
    frame.input.left.release = true;
    frame.input.cursor = Some(CursorPosition {
        x: f64::from((l + r) / 2),
        y: f64::from((t + b) / 2),
    });
    f.front.letters_input(&frame);
    assert!(f.visible(MAIL));
    assert!(f.node("hp_bar", "img_mail_on").hidden);
    assert_eq!(f.requests(), [Request::MailListRequest(p::MailListRequest {})]);
    notify(&mut f, 2, false);
    assert!(!f.node("hp_bar", "img_mail_on").hidden);
    notify(&mut f, 0, false);
    assert!(f.node("hp_bar", "img_mail_on").hidden);
}

#[test]
fn t_csc_132_received_rows_sort_page_and_render_utc_date_and_days() {
    let mut f = fixture("mail.order='system_first'\nmail.hide_days_for=['notice']");
    f.reply(Reply::ServerClock(p::ServerClock {
        utc: 86_400,
        offset_minutes: 0,
    }));
    open(&mut f);
    f.requests();
    mail(
        &mut f,
        vec![
            letter(2, p::LetterKind::Player, 86_400, 0),
            letter(1, p::LetterKind::Notice, 1, 0),
        ],
    );
    assert_eq!(f.text(MAIL, "group_receive_item/str_page"), "1 of 2");
    assert_eq!(
        f.text(MAIL, &format!("{RECEIVE_LINE}/str_subject")),
        "Notice Letter 1"
    );
    assert!(f.node(MAIL, &format!("{RECEIVE_LINE}/str_eliminateday")).hidden);
    click(&mut f, MAIL, "group_receive_item/btn_next");
    assert_eq!(f.text(MAIL, "group_receive_item/str_page"), "2 of 2");
    assert_eq!(
        f.text(MAIL, &format!("{RECEIVE_LINE}/str_date")),
        // Numbers: `int:02` pads, plain `int` does not; untyped `{yy}` keeps two digits (Q-1570).
        "1970-01-02 [70|2]"
    );
    assert_eq!(
        f.text(MAIL, &format!("{RECEIVE_LINE}/str_sendretext")),
        "From Mica"
    );
    assert_eq!(
        f.text(MAIL, &format!("{RECEIVE_LINE}/str_eliminateday")),
        "2 days"
    );
    f.at(86_401.0);
    click(&mut f, MAIL, "group_receive_item/btn_next");
    assert_eq!(
        f.text(MAIL, &format!("{RECEIVE_LINE}/str_eliminateday")),
        "0 days"
    );
}

#[test]
fn t_csc_133_reader_uses_letter_details_and_reply_prefill() {
    let mut f = fixture("");
    open(&mut f);
    f.requests();
    mail(&mut f, vec![letter(1, p::LetterKind::Player, 0, 27)]);
    read(&mut f, false, 1);
    assert_eq!(f.text(READ, "str_mailsubject"), "Letter 1");
    // Q-1825: the sender's name alone; the layout carries its own label.
    assert_eq!(f.text(READ, "str_sendername"), "Mica");
    assert_eq!(f.text(READ, "str_mailtext"), "One\nTwo\nThree");
    assert!(
        matches!(&f.node(READ, "str_mailtext").kind, cs_formats::layout::NodeKind::Text(text) if text.line_spacing == 3 && !text.single_line)
    );
    assert!(!f.node(READ, "btn_receive_item").hidden);
    let mut icons = Vec::new();
    f.front.mail_icon_overlay(&mut icons);
    let area = f.node(READ, "area_mailitem").rect.map(|n| n as f32);
    assert!(icons.iter().all(|(_, quad)| quad.rect != area));
    assert_eq!(f.text(READ, "str_itemcount"), "");
    click(&mut f, READ, "btn_remail");
    assert!(!f.visible(READ));
    assert_eq!(f.text(MAIL, TO), "Mica");
    assert_eq!(f.text(MAIL, SUBJECT), "Reply to Letter 1");
}

#[test]
fn t_csc_134_delete_checks_are_page_scoped_and_history_cannot_take() {
    let mut f = fixture("");
    open(&mut f);
    f.requests();
    mail(
        &mut f,
        vec![
            letter(1, p::LetterKind::Player, 1, 27),
            letter(2, p::LetterKind::Player, 86_400, 30),
        ],
    );
    click(&mut f, MAIL, "group_receive_item/btn_remove_item");
    assert_eq!(
        f.text(MAIL, &format!("{DELETE_LINE}/str_remove_date")),
        "02/01/70"
    );
    click(&mut f, MAIL, "group_remove_item/btn_remove_check_all");
    click(&mut f, MAIL, "group_remove_item/btn_remove_next");
    click(&mut f, MAIL, "group_remove_item/btn_remove_delete");
    assert!(f.requests().is_empty());
    click(&mut f, MAIL, "group_remove_item/btn_remove_check_all");
    click(&mut f, MAIL, "group_remove_item/btn_remove_delete");
    assert_eq!(
        f.requests(),
        [Request::MailDelete(p::MailDelete { ids: vec![1] })]
    );
    read(&mut f, true, 1);
    assert!(f.node(READ, "btn_receive_item").hidden);
    assert!(!f.node(READ, "btn_remove").hidden);
}

#[test]
fn t_csc_135_send_tab_sets_entry_limits_and_merges_addresses() {
    let mut f = fixture("mail.subject_max=18\nmail.text_max=64");
    open(&mut f);
    click(&mut f, MAIL, "group_receive_item/btn_mailsend");
    for (path, limit, multi_line) in [(TO, 32, false), (SUBJECT, 18, false), (BODY, 64, true)] {
        assert!(
            matches!(&f.node(MAIL, path).kind, cs_formats::layout::NodeKind::Entry(entry) if entry.max_bytes == limit && entry.multi_line == multi_line)
        );
    }
    f.reply(Reply::FriendList(p::FriendList {
        friends: vec![p::FriendEntry {
            name: "Mica".into(),
            online: true,
            party: false,
        }],
    }));
    f.reply(Reply::ClanMembers(p::ClanMembers {
        max: 8,
        members: ["Aster", "MICA", "Elm"]
            .into_iter()
            .map(|name| p::ClanMember {
                name: name.into(),
                duty: 0,
                level: 1,
                class: 1,
                online: true,
                last_online: None,
                note: String::new(),
            })
            .collect(),
    }));
    click(&mut f, MAIL, "group_mailsend/btn_address_list");
    let ControlState::List(list) = &f.node(ADDRESS, "list_address").control else {
        panic!("expected addresses")
    };
    let names: Vec<_> = list.rows().iter().map(|row| row.text.to_lowercase()).collect();
    assert_eq!(names, ["elm", "mica"]);
}

// CSC-135, STR-010: `{amount}` shows the postage as the money format writes it; a typed slot takes the number.
#[test]
fn csc_135_postage_fills_untyped_and_typed_amounts() {
    let mut f = fixture("mail.postage.letter=1500");
    open(&mut f);
    click(&mut f, MAIL, "group_receive_item/btn_mailsend");
    assert_eq!(
        f.text(MAIL, "group_mailsend/str_mailmoney"),
        "Postage 1,500 (1500)"
    );
}

#[test]
fn t_csc_136_send_trims_receiver_and_distinguishes_full_from_success() {
    let mut f = fixture("");
    open(&mut f);
    f.requests();
    click(&mut f, MAIL, "group_receive_item/btn_mailsend");
    f.set_entry(MAIL, TO, "ASTER ");
    f.set_entry(MAIL, SUBJECT, "Parcel");
    click(&mut f, MAIL, "group_mailsend/btn_mailsend");
    assert!(f.requests().is_empty());
    assert_eq!(
        f.front.hud().unwrap().lines().back().unwrap().text,
        "Cannot send to ASTER"
    );
    f.set_entry(MAIL, TO, "Mica   ");
    f.set_entry(MAIL, BODY, "Hello");
    click(&mut f, MAIL, "group_mailsend/btn_mailsend");
    assert_eq!(
        f.requests(),
        [Request::MailSend(p::MailSend {
            to: "Mica".into(),
            subject: "Parcel".into(),
            text: "Hello".into(),
            money: 0,
            item: None,
            postage: 0
        })]
    );
    result(
        &mut f,
        p::SocialAction::MailSend,
        p::SocialCode::MailboxFull,
        vec![],
    );
    assert_eq!(f.text(ALARM, "str_text"), "Mailbox full");
    assert_eq!(f.text(MAIL, SUBJECT), "Parcel");
    result(&mut f, p::SocialAction::MailSend, p::SocialCode::Ok, vec![]);
    assert_eq!(f.text(ALARM, "str_text"), "Posted");
    assert_eq!(f.text(ALARM, "str_username"), "");
    assert_eq!(f.text(MAIL, TO), "");
    assert_eq!(f.text(MAIL, SUBJECT), "");
    assert_eq!(f.text(MAIL, BODY), "");
}

/// CSC-002 (Q-2457): a `*` code row never answers a success. A deleted letter (`ok`) prints nothing from it; a
/// refusal prints its line.
#[test]
fn t_csc_002_q2457_a_wildcard_code_row_prints_no_line_for_a_success() {
    let mut f = fixture(
        r#"social.results=[{action="mail_delete",code="*",text="social.code.self",colour=0xff123456}]"#,
    );
    open(&mut f);
    f.requests();
    let before = f.front.hud().unwrap().lines().len();
    result(&mut f, p::SocialAction::MailDelete, p::SocialCode::Ok, vec![1]);
    assert_eq!(f.front.hud().unwrap().lines().len(), before);
    result(
        &mut f,
        p::SocialAction::MailDelete,
        p::SocialCode::Offline,
        vec![],
    );
    assert_eq!(f.front.hud().unwrap().lines().len(), before + 1);
    assert_eq!(f.front.hud().unwrap().lines().back().unwrap().colour, 0xff123456);
}

#[test]
fn t_csc_137_take_clears_contents_and_delete_clears_reader_and_rows() {
    let mut f = fixture("");
    open(&mut f);
    f.requests();
    mail(&mut f, vec![letter(1, p::LetterKind::Player, 0, 27)]);
    read(&mut f, false, 1);
    click(&mut f, READ, "btn_receive_item");
    assert_eq!(f.requests(), [Request::MailTake(p::MailTake { id: 1 })]);
    result(&mut f, p::SocialAction::MailTake, p::SocialCode::Ok, vec![]);
    assert!(!f.visible(READ));
    // Read and emptied, the letter shows only on the delete tab (CSC-132, Q-1818).
    assert!(f.node(MAIL, RECEIVE_LINE).hidden);
    click(&mut f, MAIL, "group_receive_item/btn_remove_item");
    read(&mut f, true, 1);
    assert!(f.node(READ, "btn_receive_item").hidden);
    click(&mut f, READ, "btn_remove");
    assert_eq!(
        f.requests(),
        [Request::MailDelete(p::MailDelete { ids: vec![1] })]
    );
    result(&mut f, p::SocialAction::MailDelete, p::SocialCode::Ok, vec![1]);
    assert!(!f.visible(READ));
    assert!(f.node(MAIL, RECEIVE_LINE).hidden);
    // An emptied tab is page 1 of 1 (CSC-132, Q-1837).
    assert_eq!(f.text(MAIL, "group_receive_item/str_page"), "1 of 1");
    assert_eq!(f.text(MAIL, "group_receive_item/str_mailcount"), "0 of 8");
}

// CSC-132 (Q-1837): a tab listing no letters is page 1 of 1, on the received and the delete tab alike, while a tab
// with letters still counts its pages.
#[test]
fn t_csc_132_a_tab_listing_no_letters_is_page_one_of_one() {
    let mut f = fixture("");
    open(&mut f);
    f.requests();
    mail(&mut f, vec![]);
    assert!(f.node(MAIL, RECEIVE_LINE).hidden);
    assert_eq!(f.text(MAIL, "group_receive_item/str_page"), "1 of 1");
    // A read letter with no contents is on the delete tab only: the received tab lists nothing.
    let mut gone = letter(1, p::LetterKind::Player, 0, 0);
    gone.read = true;
    mail(&mut f, vec![gone.clone()]);
    assert!(f.node(MAIL, RECEIVE_LINE).hidden);
    assert_eq!(f.text(MAIL, "group_receive_item/str_page"), "1 of 1");
    click(&mut f, MAIL, "group_receive_item/btn_remove_item");
    assert_eq!(f.text(MAIL, "group_remove_item/str_remove_page"), "1 of 1");
    mail(&mut f, vec![]);
    assert!(f.node(MAIL, DELETE_LINE).hidden);
    assert_eq!(f.text(MAIL, "group_remove_item/str_remove_page"), "1 of 1");
    click(&mut f, MAIL, "group_remove_item/btn_remove_next");
    assert_eq!(f.text(MAIL, "group_remove_item/str_remove_page"), "1 of 1");
    // With letters the delete tab still counts and turns its pages.
    mail(&mut f, vec![gone, letter(2, p::LetterKind::Player, 1, 0)]);
    assert_eq!(f.text(MAIL, "group_remove_item/str_remove_page"), "1 of 2");
    click(&mut f, MAIL, "group_remove_item/btn_remove_next");
    assert_eq!(f.text(MAIL, "group_remove_item/str_remove_page"), "2 of 2");
}

const ALARM_TEXT: &str = "Hello\n\nA new letter has arrived.\n\nPlease click on the letter icon.";

/// Mail strings as a package may give them: a multi-line alarm text, and a name string with no `{name}`.
fn package_alarm_strings(source: &mut MemorySource) {
    edit_asset(source, "strings/en/mail.toml", |text| {
        text.replace(
            "\"mail.alarm_text\" = \"New letter\"",
            "\"mail.alarm_text\" = \"Hello\\n\\nA new letter has arrived.\\n\\nPlease click on the letter icon.\"",
        )
        .replace("\"mail.alarm_name\" = \"For {name}\"", "\"mail.alarm_name\" = \"%s\"")
    });
}

// CSC-131 (Q-1818): the alarm keeps its text when its layout is rebuilt (here a width variant after a resize): the
// open box shows the text again before it is drawn, with the string's line feeds, never as an empty box.
#[test]
fn t_csc_131_alarm_keeps_its_text_when_its_layout_is_rebuilt() {
    let mut f = fixture_with("", |source| {
        package_alarm_strings(source);
        let layout = source.remove("ui/mail_alarm.cslayout").unwrap();
        source.insert("ui/mail_alarm.cslayout", layout.clone());
        source.insert("ui/mail_alarm_wide.cslayout", layout);
        edit_asset(source, registry::ASSET_ID, |text| {
            text.replace(
                "[mail_alarm]\nlayout='ui/mail_alarm.cslayout'\n",
                "[mail_alarm]\nlayout='ui/mail_alarm.cslayout'\nplace = { by_width = [{ min_width = 0, layout = \
                 'ui/mail_alarm.cslayout' }, { min_width = 800, layout = 'ui/mail_alarm_wide.cslayout' }] }\n",
            )
        });
    });
    notify(&mut f, 1, false);
    assert!(f.visible(ALARM));
    assert_eq!(f.text(ALARM, "str_text"), ALARM_TEXT);
    assert_eq!(f.text(ALARM, "str_username"), "%s");
    assert!(
        matches!(&f.node(ALARM, "str_text").kind, cs_formats::layout::NodeKind::Text(text) if !text.single_line)
    );
    f.front
        .resize_ui([1024, 768], cs_ui::placement::UiScale::default());
    assert_eq!(f.text(ALARM, "str_text"), "", "the rebuilt layout starts empty");
    f.front.letters_input(&UiFrame::default());
    assert!(f.visible(ALARM));
    assert_eq!(f.text(ALARM, "str_text"), ALARM_TEXT);
    assert_eq!(f.text(ALARM, "str_username"), "%s");
    assert!(
        matches!(&f.node(ALARM, "str_text").kind, cs_formats::layout::NodeKind::Text(text) if !text.single_line)
    );
}

// CSC-131 (Q-1818): an alarm box is never empty. One with no text to show is not opened, and the box shown with no
// alarm raised (a restored window) is closed.
#[test]
fn t_csc_131_alarm_box_is_never_shown_empty() {
    let mut f = fixture_with("", |source| {
        edit_asset(source, "strings/en/mail.toml", |text| {
            text.replace("\"mail.alarm_text\" = \"New letter\"\n", "")
                .replace("\"mail.alarm_name\" = \"For {name}\"\n", "")
        });
    });
    notify(&mut f, 1, false);
    f.front.letters_input(&UiFrame::default());
    assert!(!f.visible(ALARM));
    let alarm = f.window(ALARM);
    f.front.ui.windows.show(alarm, true);
    assert!(f.visible(ALARM));
    f.front.letters_input(&UiFrame::default());
    assert!(!f.visible(ALARM));
    // A send result still raises it with its own text.
    result(
        &mut f,
        p::SocialAction::MailSend,
        p::SocialCode::MailboxFull,
        vec![],
    );
    assert!(f.visible(ALARM));
    assert_eq!(f.text(ALARM, "str_text"), "Mailbox full");
}

// CSC-131 (Q-1818): opening `mail` leaves the alarm open even when the mail window hides the others; `btn_ok`,
// and Enter and Escape on the focused alarm, close it, and the alarm takes Enter from chat.
#[test]
fn t_csc_131_alarm_closes_on_ok_enter_and_escape_not_on_opening_mail() {
    use cs_ui::input::NamedKey;
    let mut f = fixture_with("", |source| {
        edit_asset(source, registry::ASSET_ID, |text| {
            text.replace(
                "[mail]\nlayout='ui/mail.cslayout'\n",
                "[mail]\nlayout='ui/mail.cslayout'\nstyles = ['hides_others']\n",
            )
        });
    });
    notify(&mut f, 1, false);
    assert!(f.visible(ALARM));
    open(&mut f);
    assert!(f.visible(MAIL));
    assert!(f.visible(ALARM), "opening mail leaves the alarm open");
    f.front.letters_input(&UiFrame::default());
    assert!(f.visible(ALARM));
    click(&mut f, ALARM, "btn_ok");
    assert!(!f.visible(ALARM));

    let alarm = f.window(ALARM);
    for close in [NamedKey::Enter, NamedKey::Escape] {
        result(
            &mut f,
            p::SocialAction::MailSend,
            p::SocialCode::MailboxFull,
            vec![],
        );
        assert!(f.visible(ALARM));
        f.front.ui.windows.focus(alarm);
        assert_eq!(f.front.ui.windows.focused(), Some(alarm));
        let mut frame = key(close);
        if close == NamedKey::Enter {
            assert!(
                f.front.social_uses_enter(&frame),
                "the alarm takes Enter from chat"
            );
            f.front.social_input(&mut frame, None, false);
        } else {
            assert!(f.front.social.owns_escape(alarm));
            f.front.social_input(&mut frame, Some(alarm), false);
        }
        assert!(!f.visible(ALARM), "{close:?} closes the alarm");
    }
    let mut frame = key(NamedKey::Enter);
    assert!(
        !f.front.social_uses_enter(&frame),
        "a closed alarm leaves Enter to chat"
    );
    f.front.social_input(&mut frame, None, false);
}

// CSC-132 (Q-1818): `system_first` orders by the calendar day of `sent`, oldest day first; within a day system and
// notice letters come first, then the others newest first.
#[test]
fn t_csc_132_system_first_orders_by_day_then_system_then_newest() {
    let day = 86_400;
    let mut f = fixture("mail.order='system_first'");
    open(&mut f);
    f.requests();
    mail(
        &mut f,
        vec![
            letter(1, p::LetterKind::Player, 100, 0),
            letter(2, p::LetterKind::System, 50, 0),
            letter(3, p::LetterKind::Player, 200, 0),
            letter(4, p::LetterKind::Notice, day + 10, 0),
            letter(5, p::LetterKind::Player, day + 500, 0),
            letter(6, p::LetterKind::System, 20, 0),
        ],
    );
    let order: Vec<_> = f
        .front
        .social
        .letters
        .letters
        .iter()
        .map(|letter| letter.id)
        .collect();
    assert_eq!(order, [2, 6, 3, 1, 4, 5]);
    assert_eq!(f.text(MAIL, &format!("{RECEIVE_LINE}/str_subject")), "Letter 2");
    // `newest`, the default, is newest first across days and kinds.
    let mut f = fixture("");
    open(&mut f);
    f.requests();
    mail(
        &mut f,
        vec![
            letter(1, p::LetterKind::Player, 100, 0),
            letter(2, p::LetterKind::System, 50, 0),
            letter(4, p::LetterKind::Notice, day + 10, 0),
            letter(5, p::LetterKind::Player, day + 500, 0),
        ],
    );
    let order: Vec<_> = f
        .front
        .social
        .letters
        .letters
        .iter()
        .map(|letter| letter.id)
        .collect();
    assert_eq!(order, [5, 4, 1, 2]);
}

// CSC-132 (Q-1818): the received tab lists letters that are unread or hold money or an item. A letter with neither
// leaves it as soon as its `MailBody` arrives: the page and `str_page` are redrawn and the reader stays open. The
// delete tab still lists it (CSC-134).
#[test]
fn t_csc_132_read_letter_without_contents_leaves_the_received_tab_on_body() {
    let mut f = fixture("");
    open(&mut f);
    f.requests();
    let mut kept = letter(3, p::LetterKind::Player, 1, 0);
    kept.read = true;
    kept.item = Some(p::LetterItem { item: 7, count: 1 });
    let mut gone = letter(4, p::LetterKind::Player, 0, 0);
    gone.read = true;
    mail(
        &mut f,
        vec![
            letter(1, p::LetterKind::Player, 3, 0),
            letter(2, p::LetterKind::Player, 2, 15),
            kept,
            gone,
        ],
    );
    assert_eq!(f.text(MAIL, "group_receive_item/str_page"), "1 of 3");
    assert_eq!(f.text(MAIL, &format!("{RECEIVE_LINE}/str_subject")), "Letter 1");
    read(&mut f, false, 1);
    assert!(f.visible(READ));
    assert_eq!(f.text(READ, "str_mailsubject"), "Letter 1");
    assert_eq!(f.text(MAIL, "group_receive_item/str_page"), "1 of 2");
    assert_eq!(f.text(MAIL, &format!("{RECEIVE_LINE}/str_subject")), "Letter 2");
    f.front.letters_input(&UiFrame::default());
    assert!(f.visible(READ), "the reader stays open");
    // Money keeps a read letter on the tab.
    read(&mut f, false, 2);
    assert_eq!(f.text(MAIL, "group_receive_item/str_page"), "1 of 2");
    assert_eq!(f.text(MAIL, &format!("{RECEIVE_LINE}/str_subject")), "Letter 2");
    click(&mut f, MAIL, "group_receive_item/btn_remove_item");
    assert_eq!(f.text(MAIL, "group_remove_item/str_remove_page"), "1 of 4");
}

// REF-020A (Q-1818): the replay closes the entry alarm once the client has its mail count.
#[test]
fn ref_020a_replay_closes_the_entry_alarm() {
    let mut f = fixture("");
    assert!(!f.front.replay_mail_counted());
    notify(&mut f, 1, false);
    assert!(f.front.replay_mail_counted());
    assert!(f.visible(ALARM));
    assert!(f.front.replay_close_mail_alarm());
    assert!(!f.visible(ALARM));
    f.front.letters_input(&UiFrame::default());
    assert!(!f.visible(ALARM));
    assert!(!f.front.replay_close_mail_alarm());
}

/// CSC-132 and CSC-180 with the profile's string bindings (specs/53 binds `mail.page_text` and `mail.count_text` to
/// the release's own strings): the page and count lines format the string IDs the profile names.
#[test]
fn t_csc_132_page_and_count_lines_format_the_strings_the_profile_binds() {
    let mut f = fixture_with(
        "mail.page_text='test.page'\nmail.count_text='test.count'",
        |source| {
            source.insert(
                "strings/en/test.toml",
                "\"test.page\" = \"Page {page}/{pages}\"\n\"test.count\" = \"Letters {count}/{max}\"\n",
            );
        },
    );
    open(&mut f);
    f.requests();
    mail(&mut f, vec![letter(1, p::LetterKind::Player, 1, 0)]);
    assert_eq!(f.text(MAIL, "group_receive_item/str_page"), "Page 1/1");
    assert_eq!(f.text(MAIL, "group_receive_item/str_mailcount"), "Letters 1/8");
}

/// CSC-132: a received line's `area_item` shows `mail.icon_letter` for a letter with neither item nor money, and
/// `mail.icon_money` for one with money, as a quad the mail window's root owns so the HUD draws it.
#[test]
fn t_csc_132_received_lines_show_the_letter_and_money_icons() {
    let mut f = fixture("mail.icon_letter='ui/letter.png'\nmail.icon_money='ui/money.png'");
    open(&mut f);
    f.requests();
    mail(&mut f, vec![letter(1, p::LetterKind::Player, 1, 0)]);
    // The HUD draws a quad with the window whose root owns it (an icon keyed by its control is never drawn).
    let root = f
        .front
        .ui
        .windows
        .window(f.window(MAIL))
        .unwrap()
        .tree
        .root()
        .unwrap();
    let area = f
        .node(MAIL, &format!("{RECEIVE_LINE}/area_item"))
        .rect
        .map(|n| n as f32);
    let icon = |f: &mut Fixture| {
        let mut icons = Vec::new();
        f.front.mail_icon_overlay(&mut icons);
        icons
            .into_iter()
            .filter(|(node, quad)| *node == root && quad.rect == area)
            .find_map(|(_, quad)| match quad.texture {
                cs_ui::draw::UiTexture::MappedAsset { id, .. } => Some(id),
                _ => None,
            })
    };
    assert_eq!(icon(&mut f).as_deref(), Some("ui/letter.png"));
    mail(&mut f, vec![letter(2, p::LetterKind::Player, 1, 50)]);
    assert_eq!(icon(&mut f).as_deref(), Some("ui/money.png"));
}

/// Opens the reader on `id` from the received tab's first line with a body that carries no item, leaving the
/// requests drained.
fn read_received(f: &mut Fixture, id: u64) {
    read(f, false, id);
    assert!(f.visible(READ));
}

/// Presses the left button twice on the reader's `area_mailitem`.
fn double_click_item(f: &mut Fixture) {
    let [l, t, r, b] = f.node(READ, "area_mailitem").rect;
    let mut frame = UiFrame::default();
    frame.input.left.double = true;
    frame.input.cursor = Some(CursorPosition {
        x: f64::from((l + r) / 2),
        y: f64::from((t + b) / 2),
    });
    f.front.letters_input(&frame);
}

// CSC-130, CSC-180 (Q-1825): `{count}` is the number of letters the received tab lists (unread, or holding money or
// an item), not every letter in the mailbox. It follows that list: a plain letter read leaves it, taken coins leave
// it, a delete empties it to 0. `{max}` stays the capacity of the last `MailNotify` or `MailList`.
#[test]
fn t_csc_130_count_is_the_letters_the_received_tab_lists() {
    let mut f = fixture("");
    notify(&mut f, 0, false);
    open(&mut f);
    f.requests();
    assert_eq!(f.text(MAIL, "group_receive_item/str_mailcount"), "5 of 12");
    let mut plain_read = letter(3, p::LetterKind::Player, 2, 0);
    plain_read.read = true;
    let mut item_read = letter(4, p::LetterKind::Player, 1, 0);
    item_read.read = true;
    item_read.item = Some(p::LetterItem { item: 7, count: 1 });
    mail(
        &mut f,
        vec![
            letter(1, p::LetterKind::Player, 4, 0),
            letter(2, p::LetterKind::Player, 3, 15),
            plain_read,
            item_read,
        ],
    );
    assert_eq!(f.text(MAIL, "group_receive_item/str_mailcount"), "3 of 8");
    // A plain letter read leaves the tab, and the count with it.
    read_received(&mut f, 1);
    assert_eq!(f.text(MAIL, "group_receive_item/str_mailcount"), "2 of 8");
    // Taking the coins empties letter 2, which leaves the tab.
    read_received(&mut f, 2);
    assert_eq!(f.text(MAIL, "group_receive_item/str_mailcount"), "2 of 8");
    click(&mut f, READ, "btn_receive_item");
    assert_eq!(f.requests(), [Request::MailTake(p::MailTake { id: 2 })]);
    result(&mut f, p::SocialAction::MailTake, p::SocialCode::Ok, vec![]);
    assert_eq!(f.text(MAIL, "group_receive_item/str_mailcount"), "1 of 8");
    // A later notify gives the capacity; the count stays the received tab's.
    f.reply(Reply::MailNotify(p::MailNotify {
        unread: 0,
        arrived: false,
        letters: 9,
        capacity: 20,
    }));
    assert_eq!(f.text(MAIL, "group_receive_item/str_mailcount"), "1 of 20");
    // The delete tab still lists all four; deleting the last received letter shows 0.
    click(&mut f, MAIL, "group_receive_item/btn_remove_item");
    assert_eq!(f.text(MAIL, "group_remove_item/str_remove_page"), "1 of 4");
    result(&mut f, p::SocialAction::MailDelete, p::SocialCode::Ok, vec![4]);
    assert_eq!(f.text(MAIL, "group_receive_item/str_mailcount"), "0 of 20");
}

// CSC-133 (Q-1825): the reader's `str_sendername` is the sender's name alone, empty for a system letter; the
// received line keeps `mail.sender_text`.
#[test]
fn t_csc_133_reader_sender_is_the_name_alone_and_empty_for_system_letters() {
    let mut f = fixture("");
    open(&mut f);
    f.requests();
    let mut system = letter(2, p::LetterKind::System, 1, 5);
    system.from = "Board".into();
    mail(&mut f, vec![letter(1, p::LetterKind::Player, 2, 5), system]);
    assert_eq!(
        f.text(MAIL, &format!("{RECEIVE_LINE}/str_sendretext")),
        "From Mica"
    );
    read_received(&mut f, 1);
    assert_eq!(f.text(READ, "str_sendername"), "Mica");
    assert_eq!(
        f.text(MAIL, &format!("{RECEIVE_LINE}/str_sendretext")),
        "From Mica"
    );
    click(&mut f, MAIL, "group_receive_item/btn_next");
    assert_eq!(f.text(MAIL, &format!("{RECEIVE_LINE}/str_sendretext")), "");
    read_received(&mut f, 2);
    assert_eq!(f.text(READ, "str_mailsubject"), "Letter 2");
    assert_eq!(f.text(READ, "str_sendername"), "");
}

// CSC-133, CSC-134 (Q-1825): a letter opened from the received tab shows `btn_receive_item` and hides `btn_remove`,
// whatever it holds; one opened from the delete tab shows `btn_remove` and hides `btn_receive_item`.
#[test]
fn t_csc_133_reader_buttons_follow_the_tab_the_letter_was_opened_from() {
    let mut f = fixture("");
    open(&mut f);
    f.requests();
    mail(
        &mut f,
        vec![
            letter(1, p::LetterKind::Player, 2, 0),
            letter(2, p::LetterKind::Player, 1, 40),
        ],
    );
    for id in [1, 2] {
        read_received(&mut f, id);
        assert!(!f.node(READ, "btn_receive_item").hidden, "letter {id}");
        assert!(f.node(READ, "btn_remove").hidden, "letter {id}");
    }
    // The delete tab lists both, newest first; its reader swaps the buttons, for a plain letter as for one with money.
    click(&mut f, MAIL, "group_receive_item/btn_remove_item");
    read(&mut f, true, 1);
    assert!(f.node(READ, "btn_receive_item").hidden);
    assert!(!f.node(READ, "btn_remove").hidden);
    click(&mut f, MAIL, "group_remove_item/btn_remove_next");
    read(&mut f, true, 2);
    assert!(f.node(READ, "btn_receive_item").hidden);
    assert!(!f.node(READ, "btn_remove").hidden);
    // Back on the received tab (reopened), the same letter shows `btn_receive_item` again.
    open(&mut f);
    open(&mut f);
    assert!(f.requests().is_empty());
    read_received(&mut f, 2);
    assert!(!f.node(READ, "btn_receive_item").hidden);
    assert!(f.node(READ, "btn_remove").hidden);
}

// CSC-133 (Q-1825): `btn_receive_item`, or a double click on the item, sends `MailTake` only for a letter holding
// money or an item; on a plain letter it does nothing (no packet, no message). `btn_remove` sends `MailDelete`.
#[test]
fn t_csc_133_receive_takes_only_money_or_an_item() {
    let mut f = fixture("");
    open(&mut f);
    f.requests();
    mail(&mut f, vec![letter(1, p::LetterKind::Player, 2, 0)]);
    read_received(&mut f, 1);
    assert!(!f.node(READ, "btn_receive_item").hidden);
    let lines = f.front.hud().unwrap().lines().len();
    click(&mut f, READ, "btn_receive_item");
    double_click_item(&mut f);
    assert!(f.requests().is_empty());
    assert_eq!(f.front.hud().unwrap().lines().len(), lines);
    assert!(f.visible(READ));
    assert!(!f.visible(ALARM));
    mail(&mut f, vec![letter(2, p::LetterKind::Player, 2, 40)]);
    read_received(&mut f, 2);
    click(&mut f, READ, "btn_receive_item");
    assert_eq!(f.requests(), [Request::MailTake(p::MailTake { id: 2 })]);
    click(&mut f, MAIL, "group_receive_item/btn_remove_item");
    read(&mut f, true, 2);
    click(&mut f, READ, "btn_remove");
    assert_eq!(
        f.requests(),
        [Request::MailDelete(p::MailDelete { ids: vec![2] })]
    );
}
