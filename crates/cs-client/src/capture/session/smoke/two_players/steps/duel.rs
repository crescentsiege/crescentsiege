//! Duel: ask, accept, a hit that counts and the end (WKC-070, WKC-071, WAR-081).

use super::{super::LONG_WAIT, *};

/// The zone the duel is fought in (the package's `duel.arenas`), and the one it starts from.
const ARENA: u16 = 2;
const HOME: u16 = 1;

/// The player's own hit points as the HP bar's value text shows them (`{cur}/{max}`).
fn hp(front: &FrontRuntime) -> Option<u32> {
    screen::text(front, "hp_bar", "health_value")?
        .split('/')
        .next()?
        .trim()
        .parse()
        .ok()
}

/// Waits until both players are in `zone`; the error gives each one's zone.
fn wait_zone(pair: &mut Pair<'_>, zone: u16, after: &str) -> std::result::Result<(), String> {
    pair.wait_for(
        &format!("the players are not both in zone {zone} after {after}"),
        LONG_WAIT,
        |a, b| screen::zone(&a.front) == Some(zone) && screen::zone(&b.front) == Some(zone),
    )
    .map_err(|error| {
        format!(
            "{error}; A is in {:?}, B in {:?}",
            screen::zone(&pair.a.front),
            screen::zone(&pair.b.front)
        )
    })
}

pub(super) fn duel(run: &mut Run<'_, '_>) {
    run.step("A challenges B by the menu", None, |pair| {
        open_menu(pair)?;
        let point = menu_choice(pair, "Duel")?;
        wait_box(
            pair,
            Side::B,
            "wkc.duel.challenged",
            &format!("A's Duel entry at {}", at(point)),
        )?;
        let asked = screen::box_text(&pair.b.front, "wkc.duel.challenged").unwrap_or_default();
        if !asked.contains(Side::A.name()) {
            return Err(format!(
                "B: the duel challenge reads {asked:?}, not naming PlaytestA"
            ));
        }
        wait_box(pair, Side::A, "wkc.duel.waiting", "the challenge")?;
        Ok(json!({ "pressed": point_json(point), "asked": asked }))
    });
    run.step("B accepts and both enter the arena", None, |pair| {
        click(pair, Side::B, "message_box.yes")?;
        wait_zone(pair, ARENA, "B accepted")?;
        for side in [Side::A, Side::B] {
            let other = side.other().name();
            wait_line(pair, side, &format!("The duel with {other} begins"), "B accepted")?;
            if screen::has_box(&pair.get(side).front, "wkc.duel.waiting")
                || screen::has_box(&pair.get(side).front, "wkc.duel.challenged")
            {
                return Err(format!(
                    "{}: the duel's question is still shown in the arena",
                    side.label()
                ));
            }
        }
        pair.in_view("each client to hold the other's model in the arena", LONG_WAIT)?;
        Ok(json!({ "a_hp": hp(&pair.a.front), "b_hp": hp(&pair.b.front) }))
    });
    run.step("A's hit on B counts", None, |pair| {
        let full = hp(&pair.b.front).ok_or("B: the HP bar shows no hit points")?;
        // In the arena B is an enemy: the nearest-enemy key selects B wherever A faces.
        if pair.a.front.ui.chat_entry_focused {
            screen::tap(&mut pair.a, "Escape")?;
        }
        screen::tap(&mut pair.a, "KeyZ")?;
        pair.wait(
            "A: the nearest-enemy key does not select PlaytestB in the arena",
            |a, _| selected(&a.front, Side::A),
        )?;
        // The target bar fills with B's health once the selection's health arrives.
        pair.wait(
            "A: the target bar does not fill with PlaytestB's health",
            |a, _| screen::progress(&a.front, "target_bar", "pro_target").is_some_and(|value| value > 0.0),
        )?;
        let bar = screen::progress(&pair.a.front, "target_bar", "pro_target").unwrap_or_default();
        let named = screen::text(&pair.a.front, "target_bar", "text_target").unwrap_or_default();
        if !named.contains(Side::B.name()) {
            return Err(format!("A: the target bar names {named:?}, not PlaytestB"));
        }
        screen::tap(&mut pair.a, "KeyR")?;
        // Both screens are read on every frame, so a drop shows even when a later hit ends the duel.
        let mut lowest = bar;
        let mut b_hit = None;
        pair.wait("A's attack shows on both screens", |a, b| {
            if let Some(now) = screen::progress(&a.front, "target_bar", "pro_target") {
                lowest = lowest.min(now);
            }
            if b_hit.is_none() {
                b_hit = hp(&b.front).filter(|now| *now < full);
            }
            lowest < bar && b_hit.is_some()
        })
        .map_err(|error| {
            let mut sides = Vec::new();
            if b_hit.is_none() {
                sides.push(format!("B: the HP bar stays at {full} after A's attack"));
            }
            if lowest >= bar {
                sides.push(format!(
                    "A: the target bar does not drop below {bar} after A's hit"
                ));
            }
            format!("{}; {error}", sides.join("; "))
        })?;
        Ok(json!({ "b_hp": [full, b_hit], "a_target_bar": [bar, lowest] }))
    });
    run.step("the duel ends: A wins, B loses and both go home", None, |pair| {
        pair.wait_for(
            "the duel's end does not show on both screens",
            LONG_WAIT,
            |a, b| {
                screen::said(&a.front, "You won the duel with PlaytestB")
                    && screen::said(&b.front, "You lost the duel with PlaytestA")
            },
        )
        .map_err(|error| {
            format!(
                "{error}; A's lines {:?}; B's lines {:?}; B's HP {:?}",
                screen::lines(&pair.a.front),
                screen::lines(&pair.b.front),
                hp(&pair.b.front)
            )
        })?;
        wait_zone(pair, HOME, "the duel's end")?;
        Ok(json!({ "a_hp": hp(&pair.a.front), "b_hp": hp(&pair.b.front) }))
    });
}
