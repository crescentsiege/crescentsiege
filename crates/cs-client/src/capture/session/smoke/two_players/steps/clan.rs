//! Clan: found, invite, join, appoint, notice and leave (CSC-180 to CSC-186).

use super::*;

const CLAN: &str = "Duoband";
const NOTICE: &str = "Duo meets at noon";
/// The duty the package's clan profile appoints (`clans.appoint_duty`), by its label.
const OFFICER: &str = "Officer";
const MEMBERS: &str = "List_clan_ChrID";

/// The clan name the page on `front` shows, `None` while the page is not shown.
fn clan_name(front: &FrontRuntime) -> Option<String> {
    screen::text(front, "clan", "Text_ClansName").map(|name| name.trim().to_owned())
}

/// The member names `front`'s clan page lists.
fn members(front: &FrontRuntime) -> Vec<String> {
    screen::list(front, "clan", MEMBERS).map_or_else(Vec::new, |(rows, _)| rows)
}

/// `side` opens its clan page with the task bar's clan button.
fn open_page(pair: &mut Pair<'_>, side: Side) -> std::result::Result<(), String> {
    if !screen::shown(&pair.get(side).front, "clan") {
        // The clan button is on the task bar's other set of buttons until the bar's change button shows it.
        if screen::place(&pair.get(side).front, "task_bar.btn_clan").is_err() {
            click(pair, side, "task_bar.btn_change")?;
            pair.settle(0.3)?;
        }
        click(pair, side, "task_bar.btn_clan")?;
    }
    wait_shown(pair, side, "clan", "the task bar's clan button")
}

/// A presses down the member list until B's row is the selected one, as a player finds a row by looking; the point
/// pressed.
fn select_member(pair: &mut Pair<'_>, name: &str) -> std::result::Result<CursorPosition, String> {
    let (rows, _) =
        screen::list(&pair.a.front, "clan", MEMBERS).ok_or("A: the clan page shows no member list")?;
    let row = rows
        .iter()
        .position(|row| row.trim() == name)
        .ok_or_else(|| format!("A: the clan's members {rows:?} do not list {name}"))?;
    let [left, top, right, bottom] = screen::rect(&pair.a.front, "clan", MEMBERS)
        .ok_or("A: the member list has no place on the screen")?;
    let x = f64::from(left + right) / 2.0;
    // What each press met: the window on top at the point and the row selected after it, once per change.
    let mut seen: Vec<(i32, Option<String>, Option<usize>)> = Vec::new();
    for y in (top + 1..bottom).step_by(3) {
        let point = CursorPosition { x, y: f64::from(y) };
        let under = crate::items::core::window_at(&pair.a.front.ui.windows, point, |_| true)
            .and_then(|id| pair.a.front.ui.windows.window(id))
            .map(|window| window.name().to_owned());
        super::super::super::click(&mut pair.a, point, MouseButton::Left).map_err(err)?;
        let selected = screen::list(&pair.a.front, "clan", MEMBERS).and_then(|(_, selected)| selected);
        if selected == Some(row) {
            return Ok(point);
        }
        if seen
            .last()
            .is_none_or(|(_, last_under, last)| (last_under, last) != (&under, &selected))
        {
            seen.push((y, under, selected));
        }
    }
    Err(format!(
        "A: no press down clan.{MEMBERS} at x {x} between y {top} and {bottom} selects {name}'s row {row}; \
         from each y on the presses met (window on top, selected row): {seen:?}"
    ))
}

pub(super) fn clan(run: &mut Run<'_, '_>) {
    run.step("A founds a clan", None, |pair| {
        let word = command_word(&pair.a.front, "hud.duo.found", "found");
        chat_line(pair, Side::A, &format!("/{word}"))?;
        wait_shown(pair, Side::A, "clan_name", &format!("A's /{word}"))?;
        let (id, _) = screen::window(&pair.a.front, "clan_name", |_| true).ok_or("A: clan_name gone")?;
        if !screen::entry_focused(&pair.a.front, id, "Edit_Clan") {
            return Err(format!(
                "A: clan_name.Edit_Clan has no keyboard focus when it opens; the focus is on {:?}",
                screen::focus(&pair.a.front)
            ));
        }
        screen::type_keys(&mut pair.a, CLAN)?;
        click(pair, Side::A, "clan_name.btn_yes")?;
        wait_box(pair, Side::A, "clans.create.confirm", "the clan name's yes")?;
        click(pair, Side::A, "message_box.yes")?;
        open_page(pair, Side::A)?;
        pair.wait(
            &format!("A: the clan page does not name {CLAN} after founding it"),
            |a, _| clan_name(&a.front).as_deref() == Some(CLAN),
        )
        .map_err(|error| format!("{error}; it names {:?}", clan_name(&pair.a.front)))?;
        for window in ["clan_name", "clan"] {
            if screen::shown(&pair.b.front, window) {
                return Err(format!("B: {window} shown when A founded a clan"));
            }
        }
        Ok(json!({ "command": word, "members": members(&pair.a.front) }))
    });
    run.step("A invites B by the menu and B joins", None, |pair| {
        open_menu(pair)?;
        let point = menu_choice(pair, "Clan")?;
        wait_box(
            pair,
            Side::B,
            "clans.invite.question",
            &format!("A's Clan entry at {}", at(point)),
        )?;
        let asked = screen::box_text(&pair.b.front, "clans.invite.question").unwrap_or_default();
        if !asked.contains(Side::A.name()) || !asked.contains(CLAN) {
            return Err(format!(
                "B: the clan invitation reads {asked:?}, not naming PlaytestA and {CLAN}"
            ));
        }
        click(pair, Side::B, "message_box.yes")?;
        wait_line(pair, Side::A, "PlaytestB joined the clan", "B's yes")?;
        // CSC-024: B's `joined` event makes A's open page ask for the member list again by itself.
        pair.wait(
            "A: the clan page does not list PlaytestB after B joined",
            |a, _| members(&a.front).iter().any(|name| name.trim() == Side::B.name()),
        )
        .map_err(|error| format!("{error}; it lists {:?}", members(&pair.a.front)))?;
        open_page(pair, Side::B)?;
        pair.wait(
            &format!("B: the clan page does not name {CLAN} after joining"),
            |_, b| clan_name(&b.front).as_deref() == Some(CLAN),
        )
        .map_err(|error| format!("{error}; it names {:?}", clan_name(&pair.b.front)))?;
        Ok(json!({ "asked": asked, "a": members(&pair.a.front), "b": members(&pair.b.front) }))
    });
    run.step("A appoints B from the page", None, |pair| {
        let point = select_member(pair, Side::B.name())?;
        pair.settle(0.2)?;
        if !screen::visible(&pair.a.front, "clan", "Btn_clan_Appoint") {
            return Err("A: clan.Btn_clan_Appoint is not shown with B's row selected".into());
        }
        click(pair, Side::A, "clan.Btn_clan_Appoint")?;
        pair.wait(
            &format!("B: the clan page does not show the duty {OFFICER} after A appointed B"),
            |_, b| {
                screen::text(&b.front, "clan", "Text_clan_Duty").is_some_and(|duty| duty.trim() == OFFICER)
            },
        )
        .map_err(|error| {
            format!(
                "{error}; it shows {:?}",
                screen::text(&pair.b.front, "clan", "Text_clan_Duty")
            )
        })?;
        pair.wait(
            &format!("A: the clan page's duties do not list {OFFICER} after the appointment"),
            |a, _| {
                screen::list(&a.front, "clan", "List_clan_Grade")
                    .is_some_and(|(rows, _)| rows.iter().any(|row| row.trim() == OFFICER))
            },
        )
        .map_err(|error| {
            format!(
                "{error}; they list {:?}",
                screen::list(&pair.a.front, "clan", "List_clan_Grade")
            )
        })?;
        Ok(json!({ "pressed": point_json(point) }))
    });
    run.step("A sets the clan notice and B reads it", None, |pair| {
        let word = command_word(&pair.a.front, "hud.duo.notice", "notice");
        chat_line(pair, Side::A, &format!("/{word} {NOTICE}"))?;
        pair.wait("the clan notice does not show on both clan pages", |a, b| {
            [&*a, &*b].iter().all(|live| {
                screen::text(&live.front, "clan", "text_notice").is_some_and(|text| text.contains(NOTICE))
            })
        })
        .map_err(|error| {
            format!(
                "{error}; A's notice {:?}, B's notice {:?}",
                screen::text(&pair.a.front, "clan", "text_notice"),
                screen::text(&pair.b.front, "clan", "text_notice")
            )
        })?;
        Ok(json!({ "command": word }))
    });
    run.step("B leaves the clan", None, |pair| {
        let word = command_word(&pair.b.front, "hud.duo.clan_leave", "leaveclan");
        chat_line(pair, Side::B, &format!("/{word}"))?;
        wait_box(pair, Side::B, "clans.leave.confirm", &format!("B's /{word}"))?;
        click(pair, Side::B, "message_box.yes")?;
        wait_line(pair, Side::A, "PlaytestB left the clan", "B's yes")?;
        if !screen::shown(&pair.a.front, "clan") {
            return Err("A: the clan page is not shown when B leaves".into());
        }
        // CSC-024: B's `left` event makes A's open page ask for the member list again by itself.
        pair.wait("A: the clan page still lists PlaytestB after B left", |a, _| {
            !members(&a.front).iter().any(|name| name.trim() == Side::B.name())
        })
        .map_err(|error| format!("{error}; it lists {:?}", members(&pair.a.front)))?;
        pair.wait(
            &format!("B: the clan page still names {CLAN} after leaving"),
            |_, b| clan_name(&b.front).as_deref() != Some(CLAN),
        )?;
        Ok(json!({ "a": members(&pair.a.front), "b": clan_name(&pair.b.front) }))
    });
}
