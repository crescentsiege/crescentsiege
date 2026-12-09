use cs_platform::input::CursorPosition;
use cs_proto::{self as p, ClientMessage as Request, ServerMessage as Reply};

use super::*;
use crate::front::social_test::Fixture;

const RECEIVE_LINE: &str = "group_receive_item/group_mail00";
const DELETE_LINE: &str = "group_remove_item/group_remove_mail00";

fn fixture(config: &str) -> Fixture {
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
        },
    )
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
    assert_eq!(f.text(READ, "str_sendername"), "From Mica");
    assert_eq!(f.text(READ, "str_mailtext"), "One\nTwo\nThree");
    assert!(
        matches!(&f.node(READ, "str_mailtext").kind, cs_formats::layout::NodeKind::Text(text) if text.line_spacing == 3 && !text.single_line)
    );
    assert!(!f.node(READ, "btn_receive_item").hidden);
    let mut icons = Vec::new();
    f.front.mail_icon_overlay(&mut icons);
    assert!(
        icons
            .iter()
            .all(|(node, _)| *node != f.control(READ, "area_mailitem"))
    );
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
    read(&mut f, false, 1);
    assert!(f.node(READ, "btn_receive_item").hidden);
    click(&mut f, READ, "btn_remove");
    assert_eq!(
        f.requests(),
        [Request::MailDelete(p::MailDelete { ids: vec![1] })]
    );
    result(&mut f, p::SocialAction::MailDelete, p::SocialCode::Ok, vec![1]);
    assert!(!f.visible(READ));
    assert!(f.node(MAIL, RECEIVE_LINE).hidden);
    assert_eq!(f.text(MAIL, "group_receive_item/str_page"), "");
    assert_eq!(f.text(MAIL, "group_receive_item/str_mailcount"), "0 of 8");
}
