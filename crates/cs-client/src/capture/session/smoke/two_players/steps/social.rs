//! Friends (CSC-110 to CSC-113, UIS-035A) and letters (CSC-130 to CSC-136).

use super::*;

const FRIENDS: &str = "friends";
/// The friend's state marks, by the state each shows.
const MARKS: [(&str, &str); 3] = [
    ("online", "img_on"),
    ("party", "img_party"),
    ("offline", "img_off"),
];
const PAGE_WHISPER: &str = "by the friends page";

/// The friends page's first row on `front`: the name it shows and the marks shown beside it; `None` while the row
/// is not shown.
fn friend_row(front: &FrontRuntime) -> Option<(String, Vec<&'static str>)> {
    if !screen::visible(front, FRIENDS, "group_row0") {
        return None;
    }
    let name = screen::text(front, FRIENDS, "group_row0/str_name")
        .unwrap_or_default()
        .trim()
        .to_owned();
    let marks = MARKS
        .iter()
        .filter(|(_, mark)| screen::visible(front, FRIENDS, &format!("group_row0/{mark}")))
        .map(|&(state, _)| state)
        .collect();
    Some((name, marks))
}

/// Waits until A's page shows B in its first row with the one mark of `state`.
fn wait_mark(pair: &mut Pair<'_>, state: &'static str, after: &str) -> std::result::Result<Json, String> {
    let expected = Some((Side::B.name().to_owned(), vec![state]));
    pair.wait_for(
        &format!("A: the friends page does not show PlaytestB {state} after {after}"),
        super::super::LONG_WAIT,
        |a, _| friend_row(&a.front) == expected,
    )
    .map_err(|error| format!("{error}; A's first row is {:?}", friend_row(&pair.a.front)))?;
    Ok(json!({ "row": friend_row(&pair.a.front) }))
}

/// A selects the first row of the friends page with a press on its name.
fn select_friend(pair: &mut Pair<'_>) -> std::result::Result<(), String> {
    click(pair, Side::A, "friends.group_row0/str_name")?;
    pair.settle(0.2)
}

pub(super) fn friends(run: &mut Run<'_, '_>) {
    run.step("A adds B from the friends page", None, |pair| {
        target(pair, Side::A)?;
        let word = command_word(&pair.a.front, "hud.duo.friends", "friends");
        chat_line(pair, Side::A, &format!("/{word}"))?;
        wait_shown(pair, Side::A, FRIENDS, &format!("A's /{word}"))?;
        if friend_row(&pair.a.front).is_some() {
            return Err(format!(
                "A: the friends page lists {:?} before any friend was added",
                friend_row(&pair.a.front)
            ));
        }
        click(pair, Side::A, "friends.Btn_Add")?;
        let row = wait_mark(pair, "online", "the page's add button")?;
        if screen::shown(&pair.b.front, FRIENDS) {
            return Err("B: the friends page opened on the other screen too".into());
        }
        Ok(json!({ "command": word, "a": row }))
    });
    run.step(
        "B joins A's party from the page and the page marks it",
        None,
        |pair| {
            select_friend(pair)?;
            click(pair, Side::A, "friends.Btn_Party")?;
            wait_box(
                pair,
                Side::B,
                "party.invited",
                "A's party button on the friends page",
            )?;
            click(pair, Side::B, "message_box.yes")?;
            for side in [Side::A, Side::B] {
                wait_shown(pair, side, "party", "B's yes")?;
            }
            let row = wait_mark(pair, "party", "B joined the party")?;
            super::party::put_board_away(pair)?;
            Ok(row)
        },
    );
    run.step("a whisper from the page", None, |pair| {
        select_friend(pair)?;
        click(pair, Side::A, "friends.Btn_Whisper")?;
        pair.wait("A: no whisper_open for PlaytestB after the page's whisper button", |a, _| {
            screen::text(&a.front, "whisper_open", "exit_id").is_some_and(|name| name.contains(Side::B.name()))
        })?;
        let (id, _) = screen::window(&pair.a.front, "whisper_open", |_| true).ok_or("A: whisper_open gone")?;
        pair.settle(0.2)?;
        if !screen::entry_focused(&pair.a.front, id, "edit_chat") {
            return Err(format!(
                "A: whisper_open.edit_chat has no keyboard focus after the page's whisper button; the focus is on {:?}",
                screen::focus(&pair.a.front)
            ));
        }
        screen::type_keys(&mut pair.a, PAGE_WHISPER)?;
        screen::tap(&mut pair.a, "Enter")?;
        pair.wait("B: no whisper_folded from PlaytestA after A's whisper from the page", |_, b| {
            screen::text(&b.front, "whisper_folded", "exit_id").is_some_and(|name| name.contains(Side::A.name()))
        })?;
        click(pair, Side::B, "whisper_folded.btn_open")?;
        pair.wait("B: the opened whisper does not hold the line sent from the friends page", |_, b| {
            screen::text(&b.front, "whisper_open", "exit_chat").is_some_and(|text| text.contains(PAGE_WHISPER))
        })?;
        click(pair, Side::A, "whisper_open.btn_close")?;
        wait_hidden(pair, Side::A, "whisper_open", "its close button")?;
        click(pair, Side::B, "whisper_open.btn_close")?;
        wait_hidden(pair, Side::B, "whisper_open", "its close button")?;
        Ok(json!({}))
    });
    run.step("B leaves the world and the page marks B offline", None, |pair| {
        let word = command_word(&pair.b.front, "hud.duo.exit", "quit");
        chat_line(pair, Side::B, &format!("/{word}"))?;
        let row = wait_mark(pair, "offline", &format!("B's /{word}"))?;
        // GST-163: with no exit menu the exit command sends `Logout`, and the client quits when the server closes
        // the connection.
        pair.wait_for(
            &format!("B: the client has not quit after /{word}"),
            super::super::LONG_WAIT,
            |_, b| b.front.state().exit_code == Some(0),
        )?;
        Ok(json!({ "a": row, "b_exit_code": pair.b.front.state().exit_code }))
    });
    run.step("A removes B from the page", None, |pair| {
        select_friend(pair)?;
        click(pair, Side::A, "friends.Btn_Delete")?;
        pair.wait(
            "A: the friends page still lists PlaytestB after its remove button",
            |a, _| friend_row(&a.front).is_none_or(|(name, _)| name.is_empty()),
        )
        .map_err(|error| format!("{error}; A's first row is {:?}", friend_row(&pair.a.front)))?;
        Ok(json!({}))
    });
}

const SUBJECT: &str = "Duo letter";
const BODY: &str = "for the road";
const COINS: u64 = 100;
const MAIL_BAG_CELLS: u16 = 8;

/// `side`'s entry `path` of the letters window holds `value`.
fn holds(pair: &Pair<'_>, side: Side, path: &str, value: &str) -> std::result::Result<(), String> {
    let held = screen::text(&pair.get(side).front, "mail", path).unwrap_or_default();
    if held == value {
        Ok(())
    } else {
        Err(format!(
            "{}: mail.{path} holds {held:?}, not {value:?}",
            side.label()
        ))
    }
}

/// Clicks the entry `path` of `side`'s letters window and types `value` into it.
fn fill(pair: &mut Pair<'_>, side: Side, path: &str, value: &str) -> std::result::Result<(), String> {
    click(pair, side, &format!("mail.{path}"))?;
    screen::type_keys(pair.live(side), value)?;
    holds(pair, side, path, value)
}

pub(super) fn letters(run: &mut Run<'_, '_>, content: &TwoPlayerContent) {
    let stack = content.stack_item;
    let items = [stack];
    let mut before = (Json::Null, Json::Null);
    run.step("A writes a letter to B", None, |pair| {
        before = (holdings(&pair.a.front, &items), holdings(&pair.b.front, &items));
        let word = command_word(&pair.a.front, "hud.duo.mail", "mail");
        chat_line(pair, Side::A, &format!("/{word}"))?;
        wait_shown(pair, Side::A, "mail", &format!("A's /{word}"))?;
        click(pair, Side::A, "mail.group_receive_item/btn_mailsend")?;
        pair.wait(
            "A: the letters window's write tab does not show after its tab button",
            |a, _| screen::visible(&a.front, "mail", "group_mailsend/edit_receivername"),
        )?;
        fill(pair, Side::A, "group_mailsend/edit_receivername", Side::B.name())?;
        fill(pair, Side::A, "group_mailsend/edit_subject", SUBJECT)?;
        fill(pair, Side::A, "group_mailsend/edit_text", BODY)?;
        if screen::shown(&pair.b.front, "mail") {
            return Err("B: the letters window opened on the other screen too".into());
        }
        Ok(json!({ "a": before.0.clone(), "b": before.1.clone() }))
    });
    run.step("A puts coins in the letter", None, |pair| {
        click(pair, Side::A, "mail.group_mailsend/area_sendmoney")?;
        wait_shown(pair, Side::A, "count_dialog", "a press on the letter's coins")?;
        answer_dialog(pair, Side::A, "count_dialog.edit_trade", &COINS.to_string())?;
        wait_hidden(pair, Side::A, "count_dialog", "the coins")?;
        pair.wait("A: the letter does not show its coins", |a, _| {
            screen::text(&a.front, "mail", "group_mailsend/str_sendmoney")
                .is_some_and(|text| text.contains("100"))
        })?;
        Ok(json!({ "coins": screen::text(&pair.a.front, "mail", "group_mailsend/str_sendmoney") }))
    });
    run.step("A puts the stack in from the bag", None, |pair| {
        click(pair, Side::A, "mail.group_mailsend/area_item")?;
        wait_shown(pair, Side::A, "inventory", "a press on the letter's item place")?;
        let cell = bag_cell(pair, Side::A, stack, "inventory.inv_bag_", MAIL_BAG_CELLS)?;
        screen::drag(&mut pair.a, &cell, "mail.group_mailsend/area_item")
            .map_err(|error| format!("A: {error}"))?;
        pair.wait(
            &format!("A: the letter's item place shows no item after dragging {cell} onto it"),
            |a, _| screen::cell_icon(&mut a.front, "mail", "group_mailsend/area_item").is_some(),
        )
        .map_err(|error| format!("{error}; A's lines {:?}", screen::lines(&pair.a.front)))?;
        Ok(json!({ "dragged": cell }))
    });
    run.step("A sends the letter and B is told", None, |pair| {
        click(pair, Side::A, "mail.group_mailsend/btn_mailsend")?;
        pair.wait("A: no sent notice after the letter's send button", |a, _| {
            screen::text(&a.front, "mail_alarm", "str_text").is_some_and(|text| text.contains("on its way"))
        })
        .map_err(|error| format!("{error}; A's lines {:?}", screen::lines(&pair.a.front)))?;
        let (stack_left, money_left) = (
            count(&before.0, 0).saturating_sub(10),
            money(&before.0).saturating_sub(COINS),
        );
        pair.wait(
            &format!("A: the bag and money do not drop to {stack_left} and {money_left} after sending"),
            |a, _| {
                let held = holdings(&a.front, &items);
                count(&held, 0) == stack_left && money(&held) == money_left
            },
        )
        .map_err(|error| format!("{error}; A holds {}", holdings(&pair.a.front, &items)))?;
        pair.wait("B: no letter notice after A sent the letter", |_, b| {
            screen::text(&b.front, "mail_alarm", "str_text")
                .is_some_and(|text| text.contains("A letter has arrived"))
        })?;
        if !screen::visible(&pair.b.front, "hp_bar", "img_mail_on") {
            return Err("B: hp_bar.img_mail_on is not shown with an unread letter".into());
        }
        Ok(json!({ "a": holdings(&pair.a.front, &items) }))
    });
    run.step("B opens the letter", None, |pair| {
        for side in [Side::A, Side::B] {
            click(pair, side, "mail_alarm.btn_ok")?;
            wait_hidden(pair, side, "mail_alarm", "its OK")?;
        }
        let word = command_word(&pair.b.front, "hud.duo.mail", "mail");
        chat_line(pair, Side::B, &format!("/{word}"))?;
        wait_shown(pair, Side::B, "mail", &format!("B's /{word}"))?;
        let line = "group_receive_item/group_mail00";
        pair.wait("B: the letters window does not list A's letter", |_, b| {
            screen::text(&b.front, "mail", &format!("{line}/str_subject"))
                .is_some_and(|text| text.contains(SUBJECT))
                && screen::text(&b.front, "mail", &format!("{line}/str_sendretext"))
                    .is_some_and(|text| text.contains(Side::A.name()))
        })
        .map_err(|error| {
            format!(
                "{error}; B's letters window shows {:?}",
                screen::windows_text(&pair.b.front, &["mail"])
            )
        })?;
        click(pair, Side::B, &format!("mail.{line}/area_mail"))?;
        wait_shown(pair, Side::B, "mail_read", "a press on the letter's line")?;
        pair.wait(
            "B: the open letter does not show its subject, coins and item",
            |_, b| {
                screen::text(&b.front, "mail_read", "str_mailsubject")
                    .is_some_and(|text| text.contains(SUBJECT))
                    && screen::text(&b.front, "mail_read", "str_mailmoney")
                        .is_some_and(|text| text.contains("100"))
                    && screen::cell_icon(&mut b.front, "mail_read", "area_mailitem").is_some()
            },
        )
        .map_err(|error| {
            format!(
                "{error}; B's letter shows {:?}",
                screen::windows_text(&pair.b.front, &["mail_read"])
            )
        })?;
        Ok(json!({ "letter": screen::windows_text(&pair.b.front, &["mail_read"]) }))
    });
    run.step("B takes the coins and the item", None, |pair| {
        click(pair, Side::B, "mail_read.btn_receive_item")?;
        let (stack_now, money_now) = (count(&before.1, 0) + 10, money(&before.1) + COINS);
        pair.wait(
            &format!("B: the bag and money do not reach {stack_now} and {money_now} after taking the letter's contents"),
            |_, b| {
                let held = holdings(&b.front, &items);
                count(&held, 0) == stack_now && money(&held) == money_now
            },
        )
        .map_err(|error| format!("{error}; B holds {}", holdings(&pair.b.front, &items)))?;
        wait_hidden(pair, Side::B, "mail_read", "taking the letter's contents")?;
        let a = holdings(&pair.a.front, &items);
        if money(&a) != money(&before.0).saturating_sub(COINS) {
            return Err(format!("A's money changed to {} when B took the letter's contents", money(&a)));
        }
        Ok(json!({ "a": a, "b": holdings(&pair.b.front, &items) }))
    });
}
