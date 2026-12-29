//! Party (NQP-060 to NQP-067) and the party board with its registration dialog (NQP-066, NQP-071 to NQP-074).

use super::*;

/// The party board and its dialog, which open by themselves when the party forms (Q-2484).
const BOARD_ISSUE: &str = "#192";
const BOARD: &str = "party_board";
const DIALOG: &str = "board_party_dialog";
/// How long a player waits before inviting the same player again: the client's and the server's repeat times
/// (`nqp.party.repeat`, the server's fixed 3 s and `party.invite_interval`) with a margin.
const INVITE_AGAIN: f64 = 4.5;
/// The message the board steps type into the registration dialog.
const MESSAGE: &str = "duo party";

/// Each row of the party bars on `front`: the name its label shows, `None` for a row not shown.
fn rows(front: &FrontRuntime) -> [Option<String>; 2] {
    [0, 1].map(|row| {
        let path = format!("static_name_{row}");
        screen::visible(front, "party", &path).then(|| {
            screen::text(front, "party", &path)
                .unwrap_or_default()
                .trim()
                .to_owned()
        })
    })
}

/// Whether both screens' bars list the players in `order`, the leader first.
fn listed(a: &FrontRuntime, b: &FrontRuntime, order: [Side; 2]) -> bool {
    let expected = order.map(|side| Some(side.name().to_owned()));
    rows(a) == expected && rows(b) == expected
}

/// Waits until both screens' bars list the players in `order`; the error gives what each shows.
fn wait_rows(pair: &mut Pair<'_>, order: [Side; 2], after: &str) -> std::result::Result<Json, String> {
    let [first, second] = order;
    pair.wait(
        &format!(
            "the party bars do not list {} then {} on both screens after {after}",
            first.name(),
            second.name()
        ),
        |a, b| listed(&a.front, &b.front, order),
    )
    .map_err(|error| {
        format!(
            "{error}; A's rows {:?}, B's rows {:?}",
            rows(&pair.a.front),
            rows(&pair.b.front)
        )
    })?;
    Ok(json!({ "a": rows(&pair.a.front), "b": rows(&pair.b.front) }))
}

fn no_bars(pair: &mut Pair<'_>, after: &str) -> std::result::Result<(), String> {
    for side in [Side::A, Side::B] {
        wait_hidden(pair, side, "party", after)?;
    }
    Ok(())
}

/// A invites B by the player menu's Party entry, and B is asked.
fn invite(pair: &mut Pair<'_>) -> std::result::Result<CursorPosition, String> {
    open_menu(pair)?;
    let point = menu_choice(pair, "Party")?;
    wait_box(
        pair,
        Side::B,
        "party.invited",
        &format!("A's Party entry at {}", at(point)),
    )?;
    let asked = screen::box_text(&pair.b.front, "party.invited").unwrap_or_default();
    if !asked.contains(Side::A.name()) {
        return Err(format!(
            "B: the party invitation reads {asked:?}, not naming PlaytestA"
        ));
    }
    Ok(point)
}

/// A invites B and B says yes; both screens list A, the leader, then B.
fn form(pair: &mut Pair<'_>) -> std::result::Result<Json, String> {
    invite(pair)?;
    click(pair, Side::B, "message_box.yes")?;
    wait_rows(pair, [Side::A, Side::B], "B's yes")
}

/// The board and its dialog, which open by themselves when the party forms, are put away on both screens: the
/// dialog's Cancel, then the board's close.
pub(super) fn put_board_away(pair: &mut Pair<'_>) -> std::result::Result<(), String> {
    // The board shows once its first list arrives; it is given a moment to come.
    let _ = pair.wait("", |a, b| {
        screen::shown(&a.front, BOARD) && screen::shown(&b.front, BOARD)
    });
    for side in [Side::A, Side::B] {
        if screen::shown(&pair.get(side).front, DIALOG) {
            click(pair, side, &format!("{DIALOG}.btn_cancel"))?;
            wait_hidden(pair, side, DIALOG, "its Cancel")?;
        }
        if screen::shown(&pair.get(side).front, BOARD) {
            click(pair, side, &format!("{BOARD}.btn_close"))?;
            wait_hidden(pair, side, BOARD, "its close button")?;
        }
    }
    Ok(())
}

pub(super) fn party(run: &mut Run<'_, '_>) {
    run.step("A invites B by the menu and B refuses", None, |pair| {
        let point = invite(pair)?;
        wait_line(
            pair,
            Side::A,
            "Party invitation sent to PlaytestB",
            "the Party entry",
        )?;
        click(pair, Side::B, "message_box.no")?;
        wait_line(pair, Side::A, "PlaytestB declined the invitation", "B's no")?;
        if screen::has_box(&pair.b.front, "party.invited") {
            return Err("B: the party invitation is still shown after its No".into());
        }
        for side in [Side::A, Side::B] {
            if screen::shown(&pair.get(side).front, "party") {
                return Err(format!("{}: the party bars show after B refused", side.label()));
            }
        }
        Ok(json!({ "pressed": point_json(point) }))
    });
    run.step(
        "A invites B again and B accepts: both show the bars",
        None,
        |pair| {
            pair.settle(INVITE_AGAIN)?;
            let listed = form(pair)?;
            wait_line(pair, Side::A, "PlaytestB joined the party", "B's yes")?;
            let mut bars = serde_json::Map::new();
            for side in [Side::A, Side::B] {
                for row in 0..2 {
                    let path = format!("progress_hp_{row}");
                    if !screen::visible(&pair.get(side).front, "party", &path) {
                        return Err(format!(
                            "{}: party.{path} is not shown for a member",
                            side.label()
                        ));
                    }
                    bars.insert(
                        format!("{}.{path}", side.label()),
                        json!(screen::progress(&pair.get(side).front, "party", &path)),
                    );
                }
            }
            put_board_away(pair)?;
            Ok(json!({ "rows": listed, "bars": bars }))
        },
    );
    run.step("A makes B the leader", None, |pair| {
        let point = click(pair, Side::A, "party.area_1")?;
        pair.wait(
            &format!(
                "A: PlaytestB not selected after a press on B's bar at {}",
                at(point)
            ),
            |a, _| selected(&a.front, Side::A),
        )?;
        let word = command_word(&pair.a.front, "hud.duo.promote", "promote");
        chat_line(pair, Side::A, &format!("/{word}"))?;
        let listed = wait_rows(pair, [Side::B, Side::A], &format!("A's /{word}"))?;
        wait_line(
            pair,
            Side::A,
            "PlaytestB is the party leader",
            &format!("A's /{word}"),
        )?;
        Ok(json!({ "command": word, "rows": listed }))
    });
    run.step("A leaves the party by its button", None, |pair| {
        click(pair, Side::A, "party.btn_party")?;
        wait_box(pair, Side::A, "party.confirm", "the party button")?;
        let asked = screen::box_text(&pair.a.front, "party.confirm").unwrap_or_default();
        if !asked.contains("Leave") {
            return Err(format!("A: the party button asks {asked:?}, not to leave"));
        }
        click(pair, Side::A, "message_box.yes")?;
        no_bars(pair, "A left the party")?;
        wait_line(pair, Side::A, "You left the party", "A's yes")?;
        wait_line(pair, Side::B, "PlaytestA left the party", "A's yes")?;
        Ok(json!({ "asked": asked }))
    });
    run.step("A invites B once more and disbands the party", None, |pair| {
        pair.settle(INVITE_AGAIN)?;
        form(pair)?;
        put_board_away(pair)?;
        // A's own bar takes the target off B, so the party button disbands instead of removing B.
        click(pair, Side::A, "party.area_0")?;
        pair.settle(0.2)?;
        click(pair, Side::A, "party.btn_party")?;
        wait_box(pair, Side::A, "party.confirm", "the leader's party button")?;
        let asked = screen::box_text(&pair.a.front, "party.confirm").unwrap_or_default();
        if !asked.contains("Disband") {
            return Err(format!(
                "A: the leader's party button asks {asked:?}, not to disband"
            ));
        }
        click(pair, Side::A, "message_box.yes")?;
        no_bars(pair, "the leader disbanded the party")?;
        for side in [Side::A, Side::B] {
            wait_line(pair, side, "The leader disbanded the party", "A's yes")?;
        }
        Ok(json!({ "asked": asked }))
    });
}

/// The board's row texts on `front`: the name and message columns of the shown rows.
fn board_rows(front: &FrontRuntime) -> Vec<(String, String)> {
    (0..2)
        .filter(|row| screen::visible(front, BOARD, &format!("btn_{row:02}")))
        .map(|row| {
            let cell = |column: usize| {
                screen::text(front, BOARD, &format!("text_{:02}", column + row))
                    .unwrap_or_default()
                    .trim()
                    .to_owned()
            };
            (cell(0), cell(2))
        })
        .filter(|(name, message)| !name.is_empty() || !message.is_empty())
        .collect()
}

/// Whether the board's dialog on `front` is shown with its message entry holding the keyboard.
fn dialog_focused(front: &FrontRuntime) -> bool {
    screen::window(front, DIALOG, |_| true)
        .is_some_and(|(id, _)| screen::entry_focused(front, id, "edit_message"))
}

pub(super) fn board(run: &mut Run<'_, '_>) {
    run.step("A invites B and B accepts", None, form);
    run.step(
        "the board and its dialog open by themselves on both screens",
        Some(BOARD_ISSUE),
        |pair| {
            pair.wait(
                "the party board and its dialog do not open on both screens when the party forms",
                |a, b| {
                    [&*a, &*b]
                        .iter()
                        .all(|live| screen::shown(&live.front, BOARD) && screen::shown(&live.front, DIALOG))
                },
            )?;
            pair.settle(0.2)?;
            for side in [Side::A, Side::B] {
                if !dialog_focused(&pair.get(side).front) {
                    return Err(format!(
                        "{}: {DIALOG}.edit_message has no keyboard focus when it opens; the focus is on {:?}",
                        side.label(),
                        screen::focus(&pair.get(side).front)
                    ));
                }
            }
            Ok(json!({}))
        },
    );
    run.step(
        "a press on the board goes to the dialog, not to the board's close",
        Some(BOARD_ISSUE),
        |pair| {
            let point = screen::place(&pair.a.front, &format!("{BOARD}.btn_close"))
                .map_err(|error| format!("A: {BOARD}.btn_close: {error}"))?;
            if let Some([left, top, right, bottom]) = screen::window(&pair.a.front, DIALOG, |_| true)
                .map(|(_, window)| window.rect())
                && (f64::from(left)..f64::from(right)).contains(&point.x)
                && (f64::from(top)..f64::from(bottom)).contains(&point.y)
            {
                return Err(format!(
                    "A: the board's close at {} lies under the dialog, so the press would not reach the board",
                    at(point)
                ));
            }
            super::super::super::click(&mut pair.a, point, MouseButton::Left).map_err(err)?;
            pair.settle(0.3)?;
            if !screen::shown(&pair.a.front, BOARD) {
                return Err(format!(
                    "A: the board closed on a press at {} while its dialog was open",
                    at(point)
                ));
            }
            if !dialog_focused(&pair.a.front) {
                return Err(format!(
                    "A: after a press on the board at {} the dialog's entry lost the keyboard to {:?}",
                    at(point),
                    screen::focus(&pair.a.front)
                ));
            }
            for side in [Side::A, Side::B] {
                if !screen::shown(&pair.get(side).front, DIALOG) {
                    return Err(format!("{}: {DIALOG} closed after A's press on A's board", side.label()));
                }
            }
            Ok(json!({ "pressed": point_json(point) }))
        },
    );
    run.step(
        "a message typed goes into the dialog",
        Some(BOARD_ISSUE),
        |pair| {
            let before = pair.a.front.state().visible_windows;
            screen::type_keys(&mut pair.a, MESSAGE)?;
            pair.settle(0.2)?;
            let typed = screen::text(&pair.a.front, DIALOG, "edit_message").unwrap_or_default();
            if typed != MESSAGE {
                return Err(format!(
                    "A: {DIALOG}.edit_message holds {typed:?}, not {MESSAGE:?}"
                ));
            }
            let after = pair.a.front.state().visible_windows;
            if before != after {
                return Err(format!(
                    "A: typing the message changed the shown windows from {before:?} to {after:?}"
                ));
            }
            Ok(json!({ "typed": typed }))
        },
    );
    run.step(
        "Cancel closes the dialog and keeps the board",
        Some(BOARD_ISSUE),
        |pair| {
            for side in [Side::A, Side::B] {
                click(pair, side, &format!("{DIALOG}.btn_cancel"))?;
                wait_hidden(pair, side, DIALOG, "its Cancel")?;
                if !screen::shown(&pair.get(side).front, BOARD) {
                    return Err(format!(
                        "{}: the board closed with its dialog's Cancel",
                        side.label()
                    ));
                }
            }
            Ok(json!({}))
        },
    );
    run.step("the board's close hides it", Some(BOARD_ISSUE), |pair| {
        for side in [Side::A, Side::B] {
            click(pair, side, &format!("{BOARD}.btn_close"))?;
            wait_hidden(pair, side, BOARD, "its close button")?;
        }
        Ok(json!({}))
    });
    run.step(
        "A registers once and both boards list it",
        Some(BOARD_ISSUE),
        |pair| {
            let word = command_word(&pair.a.front, "hud.duo.board", "recruit");
            chat_line(pair, Side::A, &format!("/{word}"))?;
            wait_shown(pair, Side::A, BOARD, &format!("A's /{word}"))?;
            click(pair, Side::A, &format!("{BOARD}.btn_register"))?;
            wait_shown(pair, Side::A, DIALOG, "the board's register button")?;
            click(pair, Side::A, &format!("{DIALOG}.edit_message"))?;
            screen::type_keys(&mut pair.a, MESSAGE)?;
            click(pair, Side::A, &format!("{DIALOG}.btn_ok"))?;
            wait_hidden(pair, Side::A, DIALOG, "its OK")?;
            wait_line(pair, Side::A, "Listed on the party board", "the dialog's OK")?;
            let listing = vec![(Side::A.name().to_owned(), MESSAGE.to_owned())];
            pair.wait("A: the board does not list A's registration once", |a, _| {
                board_rows(&a.front) == listing
            })
            .map_err(|error| format!("{error}; A's board rows {:?}", board_rows(&pair.a.front)))?;
            chat_line(pair, Side::B, &format!("/{word}"))?;
            wait_shown(pair, Side::B, BOARD, &format!("B's /{word}"))?;
            pair.wait("B: the board does not list A's registration once", |_, b| {
                board_rows(&b.front) == listing
            })
            .map_err(|error| format!("{error}; B's board rows {:?}", board_rows(&pair.b.front)))?;
            Ok(json!({ "a": board_rows(&pair.a.front), "b": board_rows(&pair.b.front) }))
        },
    );
}
