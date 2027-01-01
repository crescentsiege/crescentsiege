//! TST-056's steps, one group per feature. Each step plays one player's input and then checks both screens; a step
//! that fails stops its feature, since the later steps build on it. A step that fails until an issue is fixed names it.
//! The second part's features (party and its board, friends, letters, clan, duel) are in the child modules.

mod clan;
mod duel;
mod party;
mod social;

use std::path::Path;

use cs_platform::input::{CursorPosition, MouseButton};
use cs_storage::GmLevel;
use serde_json::{Value as Json, json};

use super::{
    super::warnings::{self, Warnings},
    Embedded, Feature, Pair, Side, TwoPlayerContent, TwoPlayerStep, gm, save_frames,
    screen::{self, Look},
};
use crate::{front::FrontRuntime, world::pick::Selection};

/// The issues whose fixes the steps check.
const PLAYER_MENU: &str = "#186";
const STALL_DIALOGS: &str = "#184";
const ROOM_TITLE: &str = "#187";
const WHISPER_FOCUS: &str = "#188";
const TRADE_LOOK: &str = "#185";
const CLAN_CHAT: &str = "#191";

type Step = std::result::Result<Json, String>;

/// The steps run so far, with the pair they play on.
pub(super) struct Run<'r, 'a> {
    pair: &'r mut Pair<'a>,
    steps: &'r mut Vec<TwoPlayerStep>,
    dir: &'r Path,
    stopped: bool,
    /// TST-057: the raw placeholders logged since the last step, which fail the step.
    warnings: &'r Warnings,
}

impl<'r, 'a> Run<'r, 'a> {
    pub(super) fn new(
        pair: &'r mut Pair<'a>,
        steps: &'r mut Vec<TwoPlayerStep>,
        dir: &'r Path,
        warnings: &'r Warnings,
    ) -> Self {
        Self {
            pair,
            steps,
            dir,
            stopped: false,
            warnings,
        }
    }

    /// Plays `body` unless an earlier step failed, and records it; a failure saves both screens. A raw placeholder
    /// logged during the step (or the setting-up before the first) fails it too, naming it (TST-057), but does not stop
    /// the feature, as the step itself did what it should.
    fn step(
        &mut self,
        name: &'static str,
        issue: Option<&'static str>,
        body: impl FnOnce(&mut Pair<'a>) -> Step,
    ) {
        if self.stopped {
            return;
        }
        let outcome = body(self.pair);
        let found = self.warnings.finish_step(|| {}).raw_placeholders();
        let (passed, failure, measured, frames) = match (outcome, found.is_empty()) {
            (Ok(measured), true) => (true, None, measured, Vec::new()),
            (Ok(measured), false) => {
                let frames = save_frames(self.pair, self.dir, self.steps.len());
                (
                    false,
                    Some(warnings::reason(&found)),
                    warnings::measured_with(measured, &found),
                    frames,
                )
            }
            (Err(failure), _) => {
                self.stopped = true;
                let frames = save_frames(self.pair, self.dir, self.steps.len());
                let failure = if found.is_empty() {
                    failure
                } else {
                    format!("{}; {failure}", warnings::reason(&found))
                };
                (
                    false,
                    Some(failure),
                    warnings::measured_with(Json::Null, &found),
                    frames,
                )
            }
        };
        self.steps.push(TwoPlayerStep {
            name,
            issue,
            passed,
            failure,
            measured,
            frames,
        });
    }
}

/// Sets up and plays `feature`; an error is a setup failure, before any step.
pub(super) fn play(
    run: &mut Run<'_, '_>,
    server: &Embedded,
    content: &TwoPlayerContent,
    feature: Feature,
) -> std::result::Result<(), String> {
    match feature {
        Feature::PlayerMenu => player_menu(run),
        Feature::Whisper => whisper(run),
        Feature::Trade => {
            let a = &mut run.pair.a;
            let stack = content.stack_item;
            for command in [format!("give {stack} 10"), "money 1000".to_owned()] {
                run.pair.notes.push(format!(
                    "A: {command}: {}",
                    gm(a, server, GmLevel::GameMaster, &command)?
                ));
            }
            let command = format!("give {} 1", content.other_item);
            let reply = gm(&mut run.pair.b, server, GmLevel::GameMaster, &command)?;
            run.pair.notes.push(format!("B: {command}: {reply}"));
            run.pair.settle(0.5)?;
            trade(run, content);
        }
        Feature::Stall => {
            let a = &mut run.pair.a;
            for command in [
                format!("give {} 10", content.stack_item),
                format!("give {} 1", content.other_item),
            ] {
                run.pair.notes.push(format!(
                    "A: {command}: {}",
                    gm(a, server, GmLevel::GameMaster, &command)?
                ));
            }
            let reply = gm(&mut run.pair.b, server, GmLevel::GameMaster, "money 1000")?;
            run.pair.notes.push(format!("B: money 1000: {reply}"));
            run.pair.settle(0.5)?;
            stall(run, content);
        }
        Feature::ChatRoom => chat_room(run),
        Feature::ClanChat => {
            for side in [Side::A, Side::B] {
                let command = format!("clan add {} {}", content.clan, side.name());
                let reply = gm(&mut run.pair.a, server, GmLevel::Administrator, &command)?;
                run.pair.notes.push(format!("A: {command}: {reply}"));
            }
            run.pair.settle(1.0)?;
            clan_chat(run);
        }
        Feature::Party => party::party(run),
        Feature::PartyBoard => party::board(run),
        Feature::Friends => social::friends(run),
        Feature::Letters => {
            let a = &mut run.pair.a;
            for command in [format!("give {} 10", content.stack_item), "money 1000".to_owned()] {
                run.pair.notes.push(format!(
                    "A: {command}: {}",
                    gm(a, server, GmLevel::GameMaster, &command)?
                ));
            }
            run.pair.settle(0.5)?;
            social::letters(run, content);
        }
        Feature::Clan => clan::clan(run),
        Feature::Duel => duel::duel(run),
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// Shared input.

fn err(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// The word a command takes in the release's language: the HUD's command list names its words by string ID.
fn command_word(front: &FrontRuntime, id: &str, fallback: &str) -> String {
    front
        .content
        .strings
        .get(&front.options.language, id)
        .map_or_else(|| fallback.to_owned(), |resolved| resolved.text.into_owned())
}

/// A screen point for a message: `(x, y)`.
fn at(point: CursorPosition) -> String {
    format!("({}, {})", point.x.round(), point.y.round())
}

fn point_json(point: CursorPosition) -> Json {
    json!([point.x.round(), point.y.round()])
}

fn selected(front: &FrontRuntime, side: Side) -> bool {
    screen::other(front, side.other())
        .is_some_and(|id| matches!(front.world_target(), Some(Selection::Entity(target)) if target == id))
}

/// A press with `button` on the other player's model as `side` sees it: at the point the client's own pick
/// confirms (REF-033), else at the model's projected centre, with the world drawn right before the press.
fn press_other(
    pair: &mut Pair<'_>,
    side: Side,
    button: MouseButton,
) -> std::result::Result<CursorPosition, String> {
    let live = pair.live(side);
    let target = screen::other(&live.front, side.other())
        .ok_or_else(|| format!("{}: {} is not in view", side.label(), side.other().name()))?;
    let now = live.front.front_time().now;
    live.draw_for_press(now).map_err(err)?;
    let front = &live.front;
    let picked = live
        .renderer
        .scene
        .session_entity_press_point(front, target, |cursor| {
            super::super::windows::hit_window(front, cursor).map(str::to_owned)
        })
        .and_then(|search| search.point);
    let point = picked
        .or_else(|| {
            let entity = front.world_entities()?.get(target)?;
            live.renderer.scene.session_entity_point(entity)
        })
        .ok_or_else(|| {
            format!(
                "{}: {} has no point on the screen to press",
                side.label(),
                side.other().name()
            )
        })?;
    let [x, y] = point.map(f64::from);
    let position = CursorPosition { x, y };
    super::super::click_world(live, position, button).map_err(err)?;
    Ok(position)
}

/// `side` selects the other player with a left press on the model.
fn target(pair: &mut Pair<'_>, side: Side) -> Step {
    if selected(&pair.get(side).front, side) {
        return Ok(json!({ "already_selected": true }));
    }
    let point = press_other(pair, side, MouseButton::Left)?;
    pair.wait(
        &format!(
            "{}: {} not selected after a left press at {}",
            side.label(),
            side.other().name(),
            at(point)
        ),
        |a, b| match side {
            Side::A => selected(&a.front, side),
            Side::B => selected(&b.front, side),
        },
    )?;
    Ok(json!({ "pressed": point_json(point) }))
}

/// A chat line: Enter to the chat entry (unless it already has the keyboard, as after a sent line), the line typed
/// as keys, Enter.
fn chat_line(pair: &mut Pair<'_>, side: Side, line: &str) -> std::result::Result<(), String> {
    let live = pair.live(side);
    if !live.front.ui.chat_entry_focused {
        screen::tap(live, "Enter")?;
    }
    screen::type_keys(live, line)?;
    screen::tap(live, "Enter")
}

/// Waits for a window on one side; the failure names what was pressed.
fn wait_shown(pair: &mut Pair<'_>, side: Side, window: &str, after: &str) -> std::result::Result<(), String> {
    pair.wait(
        &format!("{}: {window} not shown after {after}", side.label()),
        |a, b| {
            screen::shown(
                &match side {
                    Side::A => a,
                    Side::B => b,
                }
                .front,
                window,
            )
        },
    )
}

fn wait_hidden(
    pair: &mut Pair<'_>,
    side: Side,
    window: &str,
    after: &str,
) -> std::result::Result<(), String> {
    pair.wait(
        &format!("{}: {window} still shown after {after}", side.label()),
        |a, b| {
            !screen::shown(
                &match side {
                    Side::A => a,
                    Side::B => b,
                }
                .front,
                window,
            )
        },
    )
}

fn wait_box(pair: &mut Pair<'_>, side: Side, text_id: &str, after: &str) -> std::result::Result<(), String> {
    pair.wait(
        &format!("{}: no {text_id} box after {after}", side.label()),
        |a, b| {
            screen::has_box(
                &match side {
                    Side::A => a,
                    Side::B => b,
                }
                .front,
                text_id,
            )
        },
    )
}

/// Waits until `side`'s lines hold `text`; the error names the side and gives the lines.
fn wait_line(pair: &mut Pair<'_>, side: Side, text: &str, after: &str) -> std::result::Result<(), String> {
    let result = pair.wait("", |a, b| {
        let live = match side {
            Side::A => a,
            Side::B => b,
        };
        screen::said(&live.front, text)
    });
    result.map_err(|_| {
        format!(
            "{}: no line {text:?} after {after}; the lines are {:?}",
            side.label(),
            screen::lines(&pair.get(side).front)
        )
    })
}

/// A click on `window.path`; the failure names the side and the control.
fn click(pair: &mut Pair<'_>, side: Side, control: &str) -> std::result::Result<CursorPosition, String> {
    screen::click(pair.live(side), control).map_err(|error| format!("{}: {control}: {error}", side.label()))
}

/// A dialog's entry: a click on it, its value cleared and `value` typed, then Enter.
fn answer_dialog(
    pair: &mut Pair<'_>,
    side: Side,
    entry: &str,
    value: &str,
) -> std::result::Result<(), String> {
    click(pair, side, entry)?;
    let live = pair.live(side);
    screen::retype(live, value)?;
    screen::tap(live, "Enter")
}

/// The look of a button on one side, read from the frame.
fn look(pair: &mut Pair<'_>, side: Side, window: &str, path: &str) -> std::result::Result<Look, String> {
    screen::look(&mut pair.live(side).front, window, path)
        .map_err(|error| format!("{}: {error}", side.label()))
}

/// Waits until `side`'s button draws its state image `role`.
fn wait_look(
    pair: &mut Pair<'_>,
    side: Side,
    window: &str,
    path: &str,
    role: u32,
    after: &str,
) -> std::result::Result<(), String> {
    let result = pair.wait("", |a, b| {
        let live = match side {
            Side::A => a,
            Side::B => b,
        };
        screen::look(&mut live.front, window, path).is_ok_and(|look| look.role == Some(role))
    });
    if result.is_ok() {
        return Ok(());
    }
    let shown = look(pair, side, window, path).map_or_else(|error| error, |look| look.describe());
    let wanted = screen::image_name(Some(role));
    Err(format!(
        "{}: {window}.{path} draws {shown}, not {wanted}, after {after}",
        side.label()
    ))
}

/// The bag cell of `window` that shows the first stack of `item` on `side`'s screen: `<prefix><index>`.
fn bag_cell(
    pair: &Pair<'_>,
    side: Side,
    item: u32,
    prefix: &str,
    cells: u16,
) -> std::result::Result<String, String> {
    let (count, place) = screen::carried(&pair.get(side).front, item);
    let (_, index) = place.ok_or_else(|| format!("{}: carries no item {item}", side.label()))?;
    if index >= cells {
        return Err(format!(
            "{}: item {item} ({count}) sits at bag place {index}, past the {cells} cells the window shows",
            side.label()
        ));
    }
    Ok(format!("{prefix}{index}"))
}

/// `side`'s count of `item` and money, for the bag and money checks.
fn holdings(front: &FrontRuntime, items: &[u32]) -> Json {
    json!({
        "items": items.iter().map(|&item| json!([item, screen::carried(front, item).0])).collect::<Vec<_>>(),
        "money": screen::money(front),
    })
}

/// The count of the `index`th item in a [`holdings`] record.
fn count(holding: &Json, index: usize) -> u64 {
    holding
        .pointer(&format!("/items/{index}/1"))
        .and_then(Json::as_u64)
        .unwrap_or(0)
}

/// The money in a [`holdings`] record.
fn money(holding: &Json) -> u64 {
    holding.get("money").and_then(Json::as_u64).unwrap_or(0)
}

// ---------------------------------------------------------------------------------------------------------------
// Player menu (CSC-100 to CSC-103).

fn menu_entry(front: &FrontRuntime, label: &str) -> Option<CursorPosition> {
    let (_, window) = screen::window(front, "player_menu", |_| true)?;
    window.tree.visible_nodes().find_map(|(id, node)| {
        let is_button = matches!(node.kind, cs_formats::layout::NodeKind::Button { .. });
        (is_button
            && screen::node_text(&window.tree, id)
                .lines()
                .any(|line| line.trim() == label))
        .then(|| {
            let [left, top, right, bottom] = node.rect;
            CursorPosition {
                x: f64::from(left + right) / 2.0,
                y: f64::from(top + bottom) / 2.0,
            }
        })
    })
}

/// A opens the player menu on B with a right press.
fn open_menu(pair: &mut Pair<'_>) -> std::result::Result<CursorPosition, String> {
    target(pair, Side::A)?;
    let point = press_other(pair, Side::A, MouseButton::Right)?;
    wait_shown(
        pair,
        Side::A,
        "player_menu",
        &format!("A's right press on PlaytestB at {}", at(point)),
    )?;
    Ok(point)
}

/// A presses the menu's entry labelled `label`.
fn menu_choice(pair: &mut Pair<'_>, label: &str) -> std::result::Result<CursorPosition, String> {
    let point = menu_entry(&pair.a.front, label).ok_or_else(|| {
        format!(
            "A: player_menu has no {label:?} entry; it shows {:?}",
            screen::windows_text(&pair.a.front, &["player_menu"])
        )
    })?;
    super::super::click(&mut pair.a, point, MouseButton::Left).map_err(err)?;
    Ok(point)
}

fn player_menu(run: &mut Run<'_, '_>) {
    run.step("A selects B", None, |pair| target(pair, Side::A));
    run.step(
        "A's right press on B opens the player menu",
        Some(PLAYER_MENU),
        |pair| {
            let point = open_menu(pair)?;
            Ok(json!({ "pressed": point_json(point) }))
        },
    );
    run.step("the menu shows its entries", Some(PLAYER_MENU), |pair| {
        let shown = screen::windows_text(&pair.a.front, &["player_menu"]);
        for label in ["Whisper", "Trade"] {
            if menu_entry(&pair.a.front, label).is_none() {
                return Err(format!(
                    "A: player_menu has no {label:?} entry; it shows {shown:?}"
                ));
            }
        }
        if screen::shown(&pair.b.front, "player_menu") {
            return Err("B: player_menu shown on the other screen too".into());
        }
        Ok(json!({ "text": shown }))
    });
    run.step(
        "a second right press closes the menu",
        Some(PLAYER_MENU),
        |pair| {
            let point = press_other(pair, Side::A, MouseButton::Right)?;
            wait_hidden(
                pair,
                Side::A,
                "player_menu",
                &format!("a second right press at {}", at(point)),
            )?;
            Ok(json!({ "pressed": point_json(point) }))
        },
    );
    run.step(
        "the menu's Whisper opens a whisper to B",
        Some(PLAYER_MENU),
        |pair| {
            open_menu(pair)?;
            let point = menu_choice(pair, "Whisper")?;
            pair.wait(
                &format!("A: no whisper_open for PlaytestB after Whisper at {}", at(point)),
                |a, _| {
                    screen::text(&a.front, "whisper_open", "exit_id")
                        .is_some_and(|name| name.contains(Side::B.name()))
                },
            )?;
            wait_hidden(pair, Side::A, "player_menu", "the Whisper entry")?;
            click(pair, Side::A, "whisper_open.btn_close")?;
            wait_hidden(pair, Side::A, "whisper_open", "its close button")?;
            Ok(json!({ "pressed": point_json(point) }))
        },
    );
    run.step(
        "the menu's Trade asks B, who refuses",
        Some(PLAYER_MENU),
        |pair| {
            open_menu(pair)?;
            let point = menu_choice(pair, "Trade")?;
            wait_box(
                pair,
                Side::B,
                "items.trade.asked",
                &format!("A's Trade entry at {}", at(point)),
            )?;
            click(pair, Side::B, "message_box.no")?;
            pair.wait("A: still waiting for B after B refused", |a, b| {
                !screen::has_box(&a.front, "items.trade.waiting")
                    && !screen::has_box(&b.front, "items.trade.asked")
            })?;
            for side in [Side::A, Side::B] {
                if screen::shown(&pair.get(side).front, "trade") {
                    return Err(format!("{}: trade shown after B refused", side.label()));
                }
            }
            Ok(json!({ "pressed": point_json(point), "a_lines": screen::lines(&pair.a.front) }))
        },
    );
}

// ---------------------------------------------------------------------------------------------------------------
// Whisper (CSC-120 to CSC-126).

const SENTENCE: &str = "this is kind";

/// A opens a whisper to B by `/PM`, then types the sentence at once and sends it.
fn whisper(run: &mut Run<'_, '_>) {
    run.step("/PM opens a whisper with its entry focused", Some(WHISPER_FOCUS), |pair| {
        let word = command_word(&pair.a.front, "hud.duo.pm", "PM");
        chat_line(pair, Side::A, &format!("/{word} {}", Side::B.name()))?;
        pair.wait("A: no whisper_open for PlaytestB after /PM and Enter", |a, _| {
            screen::text(&a.front, "whisper_open", "exit_id").is_some_and(|name| name.contains(Side::B.name()))
        })?;
        let (id, _) = screen::window(&pair.a.front, "whisper_open", |_| true).ok_or("A: whisper_open gone")?;
        pair.settle(0.2)?;
        if !screen::entry_focused(&pair.a.front, id, "edit_chat") {
            return Err(format!(
                "A: whisper_open.edit_chat has no keyboard focus after /PM and Enter; the focus is on {:?}",
                screen::focus(&pair.a.front)
            ));
        }
        Ok(json!({ "command": word }))
    });
    run.step(
        "the sentence typed at once goes into the whisper, not to key bindings",
        Some(WHISPER_FOCUS),
        |pair| {
            let before: Vec<String> = pair.a.front.state().visible_windows;
            screen::type_keys(&mut pair.a, SENTENCE)?;
            pair.settle(0.2)?;
            let after: Vec<String> = pair.a.front.state().visible_windows;
            let typed = screen::text(&pair.a.front, "whisper_open", "edit_chat").unwrap_or_default();
            if typed != SENTENCE {
                return Err(format!(
                    "A: whisper_open.edit_chat holds {typed:?}, not {SENTENCE:?}"
                ));
            }
            let opened: Vec<_> = after.iter().filter(|name| !before.contains(name)).collect();
            let closed: Vec<_> = before.iter().filter(|name| !after.contains(name)).collect();
            if !opened.is_empty() || !closed.is_empty() {
                return Err(format!(
                    "A: typing the sentence ran key bindings: opened {opened:?}, closed {closed:?}"
                ));
            }
            screen::tap(&mut pair.a, "Enter")?;
            Ok(json!({ "typed": typed }))
        },
    );
    run.step(
        "B gets the whisper and its bar flashes",
        Some(WHISPER_FOCUS),
        |pair| {
            pair.wait(
                "B: no whisper_folded from PlaytestA after A sent the whisper",
                |_, b| {
                    screen::text(&b.front, "whisper_folded", "exit_id")
                        .is_some_and(|name| name.contains(Side::A.name()))
                },
            )?;
            let mut roles = std::collections::BTreeSet::new();
            for _ in 0..(super::RATE * 2.5) as usize {
                pair.frame().map_err(err)?;
                if let Ok(look) = screen::look(&mut pair.b.front, "whisper_folded", "btn_bar") {
                    roles.insert(format!("{:?}/{:?}", look.role, look.visual));
                }
            }
            if roles.len() < 2 {
                return Err(format!(
                    "B: whisper_folded.btn_bar does not flash: over 2.5 s it drew only {roles:?}"
                ));
            }
            click(pair, Side::B, "whisper_folded.btn_open")?;
            pair.wait(
                "B: the whisper's text has no sentence after opening it",
                |_, b| {
                    screen::text(&b.front, "whisper_open", "exit_chat")
                        .is_some_and(|text| text.contains(SENTENCE))
                },
            )?;
            Ok(json!({ "flash": roles.into_iter().collect::<Vec<_>>() }))
        },
    );
    run.step("a whisper by the player menu", Some(PLAYER_MENU), |pair| {
        click(pair, Side::A, "whisper_open.btn_close")?;
        wait_hidden(pair, Side::A, "whisper_open", "its close button")?;
        open_menu(pair)?;
        let point = menu_choice(pair, "Whisper")?;
        pair.wait(
            &format!("A: no whisper_open for PlaytestB after Whisper at {}", at(point)),
            |a, _| screen::text(&a.front, "whisper_open", "exit_id").is_some_and(|name| name.contains(Side::B.name())),
        )?;
        let (id, _) = screen::window(&pair.a.front, "whisper_open", |_| true).ok_or("A: whisper_open gone")?;
        if !screen::entry_focused(&pair.a.front, id, "edit_chat") {
            return Err(format!(
                "A: whisper_open.edit_chat has no keyboard focus after the menu's Whisper; the focus is on {:?}",
                screen::focus(&pair.a.front)
            ));
        }
        screen::type_keys(&mut pair.a, "by the menu")?;
        screen::tap(&mut pair.a, "Enter")?;
        pair.wait("B: the menu's whisper did not arrive", |_, b| {
            screen::windows_text(&b.front, &["whisper_open", "whisper_folded"]).contains("by the menu")
        })?;
        Ok(json!({ "pressed": point_json(point) }))
    });
}

// ---------------------------------------------------------------------------------------------------------------
// Trade (IWN-080 to IWN-085).

const TRADE_BUTTONS: [&str; 4] = ["btn_trade_my", "btn_trade_other", "btn_gold", "btn_close"];
const TRADE_BAG_CELLS: u16 = 8;

/// A asks B to trade by the trade command, with B selected, once the server's minimum time between asks
/// (`trade.ask_interval`) has passed, as a player asking again waits.
fn ask_trade(pair: &mut Pair<'_>) -> std::result::Result<(), String> {
    let interval = pair
        .a
        .front
        .content
        .profile
        .float("trade.ask_interval")
        .unwrap_or(3.0);
    pair.settle(interval + 0.5)?;
    target(pair, Side::A)?;
    let word = command_word(&pair.a.front, "hud.duo.trade", "trade");
    chat_line(pair, Side::A, &format!("/{word}"))?;
    wait_box(pair, Side::B, "items.trade.asked", &format!("A's /{word}"))
        .map_err(|error| format!("{error}; A's lines {:?}", screen::lines(&pair.a.front)))
}

/// `side` agrees: its trade button, then yes to the confirmation.
fn agree(pair: &mut Pair<'_>, side: Side) -> std::result::Result<(), String> {
    click(pair, side, "trade.btn_trade_my")?;
    wait_box(pair, side, "items.trade.confirm", "its trade button")?;
    click(pair, side, "message_box.yes")?;
    Ok(())
}

/// `side` drags its first stack of `item` from its bag to its first offer cell and offers `count`.
fn offer(pair: &mut Pair<'_>, side: Side, item: u32, count: Option<&str>) -> std::result::Result<(), String> {
    let cell = bag_cell(pair, side, item, "trade.inv_bag_", TRADE_BAG_CELLS)?;
    let free = (0..4)
        .map(|index| format!("trade.trade_own_{index}"))
        .find(|cell| {
            screen::cell_icon(
                &mut pair.live(side).front,
                "trade",
                cell.trim_start_matches("trade."),
            )
            .is_none()
        })
        .ok_or_else(|| format!("{}: no free offer cell", side.label()))?;
    screen::drag(pair.live(side), &cell, &free).map_err(|error| format!("{}: {error}", side.label()))?;
    pair.settle(0.2)?;
    if screen::shown(&pair.get(side).front, "count_dialog") {
        answer_dialog(pair, side, "count_dialog.edit_trade", count.unwrap_or("1"))?;
    } else if count.is_some() {
        return Err(format!(
            "{}: count_dialog not shown after dragging {cell} to {free}",
            side.label()
        ));
    }
    wait_hidden(pair, side, "count_dialog", "the offered count")?;
    let own = free.trim_start_matches("trade.").replace("own", "partner");
    pair.wait(
        &format!("{}: the offer does not show in {own}", side.other().label()),
        |a, b| {
            let other = match side {
                Side::A => b,
                Side::B => a,
            };
            screen::cell_icon(&mut other.front, "trade", &own).is_some()
        },
    )
}

fn trade(run: &mut Run<'_, '_>, content: &TwoPlayerContent) {
    let (stack, other) = (content.stack_item, content.other_item);
    let items = [stack, other];
    let mut before = (Json::Null, Json::Null);
    run.step("A asks, B refuses", None, |pair| {
        before = (holdings(&pair.a.front, &items), holdings(&pair.b.front, &items));
        ask_trade(pair)?;
        click(pair, Side::B, "message_box.no")?;
        pair.wait("A: still waiting after B refused", |a, b| {
            !screen::has_box(&a.front, "items.trade.waiting")
                && !screen::has_box(&b.front, "items.trade.asked")
        })?;
        pair.settle(0.3)?;
        for side in [Side::A, Side::B] {
            if screen::shown(&pair.get(side).front, "trade") {
                return Err(format!("{}: trade shown after B refused", side.label()));
            }
        }
        Ok(json!({ "a_lines": screen::lines(&pair.a.front) }))
    });
    run.step("A asks again, B accepts", None, |pair| {
        ask_trade(pair)?;
        click(pair, Side::B, "message_box.yes")?;
        for side in [Side::A, Side::B] {
            wait_shown(pair, side, "trade", "B's yes")?;
            let partner = screen::text(&pair.get(side).front, "trade", "text_id_other").unwrap_or_default();
            if !partner.contains(side.other().name()) {
                return Err(format!(
                    "{}: trade.text_id_other shows {partner:?}, not {}",
                    side.label(),
                    side.other().name()
                ));
            }
        }
        Ok(json!({}))
    });
    run.step("A offers two of the stack and money", None, |pair| {
        offer(pair, Side::A, stack, Some("2"))?;
        click(pair, Side::A, "trade.btn_gold")?;
        wait_shown(pair, Side::A, "count_dialog", "trade.btn_gold")?;
        answer_dialog(pair, Side::A, "count_dialog.edit_trade", "100")?;
        pair.wait("B: trade.string_money_other does not show A's 100", |_, b| {
            screen::text(&b.front, "trade", "string_money_other").is_some_and(|text| text.contains("100"))
        })?;
        Ok(json!({}))
    });
    run.step("A agrees and B sees it", Some(TRADE_LOOK), |pair| {
        agree(pair, Side::A)?;
        wait_look(pair, Side::A, "trade", "btn_trade_my", 3, "A agreed")?;
        wait_look(pair, Side::B, "trade", "btn_trade_other", 3, "A agreed")?;
        Ok(json!({}))
    });
    run.step("an item change clears the agreement", Some(TRADE_LOOK), |pair| {
        offer(pair, Side::B, other, None)?;
        wait_look(pair, Side::A, "trade", "btn_trade_my", 0, "B changed the offer")?;
        wait_look(
            pair,
            Side::B,
            "trade",
            "btn_trade_other",
            0,
            "B changed the offer",
        )?;
        Ok(json!({}))
    });
    run.step("both agree and the trade is done", None, |pair| {
        agree(pair, Side::A)?;
        agree(pair, Side::B)?;
        for side in [Side::A, Side::B] {
            wait_hidden(pair, side, "trade", "both agreed")?;
        }
        Ok(json!({}))
    });
    run.step("both bags and money show the trade", None, |pair| {
        let (a, b) = (holdings(&pair.a.front, &items), holdings(&pair.b.front, &items));
        let checks = [
            ("A's stack", count(&a, 0), count(&before.0, 0).saturating_sub(2)),
            ("A's other item", count(&a, 1), count(&before.0, 1) + 1),
            ("A's money", money(&a), money(&before.0).saturating_sub(100)),
            ("B's stack", count(&b, 0), count(&before.1, 0) + 2),
            (
                "B's other item",
                count(&b, 1),
                count(&before.1, 1).saturating_sub(1),
            ),
            ("B's money", money(&b), money(&before.1) + 100),
        ];
        for (what, shown, expected) in checks {
            if shown != expected {
                return Err(format!(
                    "{what} is {shown} after the trade, not {expected} (before: A {}, B {})",
                    before.0, before.1
                ));
            }
        }
        Ok(json!({ "a": a, "b": b }))
    });
    run.step(
        "a second trade opens with every button normal",
        Some(TRADE_LOOK),
        |pair| {
            ask_trade(pair)?;
            click(pair, Side::B, "message_box.yes")?;
            let mut looks = serde_json::Map::new();
            for side in [Side::A, Side::B] {
                wait_shown(pair, side, "trade", "B's yes to the second trade")?;
            }
            pair.settle(0.3)?;
            for side in [Side::A, Side::B] {
                for button in TRADE_BUTTONS {
                    let look = look(pair, side, "trade", button)?;
                    looks.insert(format!("{}.{button}", side.label()), json!(look.describe()));
                    if look.role != Some(0) {
                        return Err(format!(
                            "{}: trade.{button} draws {} when the second trade opens, not its normal image",
                            side.label(),
                            look.describe()
                        ));
                    }
                }
            }
            click(pair, Side::A, "trade.btn_close")?;
            for side in [Side::A, Side::B] {
                wait_hidden(pair, side, "trade", "A's close button")?;
            }
            Ok(Json::Object(looks))
        },
    );
}

// ---------------------------------------------------------------------------------------------------------------
// Stall (MCH-001 to MCH-044).

const STALL_BAG_CELLS: u16 = 8;

/// A drags its first stack of `item` to `place`, gives the count (where the stall asks) and the price, and confirms.
fn list(
    pair: &mut Pair<'_>,
    item: u32,
    place: &str,
    count: Option<&str>,
    price: &str,
) -> std::result::Result<(), String> {
    let cell = bag_cell(pair, Side::A, item, "stall_setup.copy_", STALL_BAG_CELLS)?;
    screen::drag(&mut pair.a, &cell, &format!("stall_setup.{place}"))
        .map_err(|error| format!("A: {error}"))?;
    pair.settle(0.2)?;
    if screen::shown(&pair.a.front, "stall_count") {
        answer_dialog(pair, Side::A, "stall_count.edit_count", count.unwrap_or("1"))?;
    } else if count.is_some() {
        return Err(format!(
            "A: stall_count not shown after dragging {cell} to {place}"
        ));
    }
    wait_shown(pair, Side::A, "stall_price", "the stall count")?;
    if !screen::shown(&pair.a.front, "stall_setup") {
        return Err(format!(
            "A: stall_setup hidden while stall_price asks for {place}'s price; A shows {}",
            screen::summary(&pair.a.front)
        ));
    }
    answer_dialog(pair, Side::A, "stall_price.edit_price", price)?;
    wait_shown(pair, Side::A, "stall_confirm", "the stall price")?;
    click(pair, Side::A, "stall_confirm.btn_ok")?;
    wait_hidden(pair, Side::A, "stall_confirm", "its OK")?;
    pair.wait(
        &format!("A: stall_setup.{place} shows no item after the listing"),
        |a, _| screen::cell_icon(&mut a.front, "stall_setup", place).is_some(),
    )
}

/// B buys `count` from the stall's first place into an empty bag place.
fn buy(pair: &mut Pair<'_>, count: &str) -> std::result::Result<(), String> {
    let area = pair
        .b
        .front
        .hud()
        .and_then(|hud| hud.item_core().copy.areas.keys().nth(1).copied());
    let free = screen::empty_place(&pair.b.front, area)
        .filter(|&index| index < STALL_BAG_CELLS)
        .ok_or("B: no empty bag place among the stall window's cells")?;
    screen::drag(
        &mut pair.b,
        "stall_buy.stall_0",
        &format!("stall_buy.copy_{free}"),
    )
    .map_err(|error| format!("B: {error}"))?;
    wait_shown(pair, Side::B, "stall_count", "dragging stall_0 to the bag")?;
    answer_dialog(pair, Side::B, "stall_count.edit_count", count)?;
    wait_shown(pair, Side::B, "stall_confirm", "the count to buy")?;
    click(pair, Side::B, "stall_confirm.btn_ok")?;
    wait_hidden(pair, Side::B, "stall_confirm", "its OK")
}

fn stall(run: &mut Run<'_, '_>, content: &TwoPlayerContent) {
    let (stack, other) = (content.stack_item, content.other_item);
    let items = [stack, other];
    let mut before = (Json::Null, Json::Null);
    run.step("A opens the stall setup", None, |pair| {
        before = (holdings(&pair.a.front, &items), holdings(&pair.b.front, &items));
        let word = command_word(&pair.a.front, "hud.duo.stall", "stall");
        chat_line(pair, Side::A, &format!("/{word}"))?;
        wait_shown(pair, Side::A, "stall_setup", &format!("/{word}"))?;
        click(pair, Side::A, "stall_setup.edit_title")?;
        screen::type_keys(&mut pair.a, "Duo wares")?;
        let title = screen::text(&pair.a.front, "stall_setup", "edit_title").unwrap_or_default();
        if title != "Duo wares" {
            return Err(format!(
                "A: stall_setup.edit_title holds {title:?} after typing the title"
            ));
        }
        Ok(json!({ "title": title }))
    });
    run.step("A lists 4 of the stack at 10", Some(STALL_DIALOGS), |pair| {
        list(pair, stack, "stall_0", Some("4"), "10")?;
        Ok(json!({}))
    });
    run.step("A lists the other item at 50", Some(STALL_DIALOGS), |pair| {
        list(pair, other, "stall_1", None, "50")?;
        Ok(json!({}))
    });
    run.step("A opens the stall and B sees the sign", None, |pair| {
        click(pair, Side::A, "stall_setup.btn_ok")?;
        pair.wait(
            "B: no stall_board over PlaytestA after A opened the stall",
            |_, b| screen::shown(&b.front, "stall_board"),
        )?;
        Ok(json!({ "a_lines": screen::lines(&pair.a.front) }))
    });
    run.step("B looks in by a right press on A", Some(PLAYER_MENU), |pair| {
        target(pair, Side::B)?;
        let point = press_other(pair, Side::B, MouseButton::Right)?;
        wait_shown(
            pair,
            Side::B,
            "stall_buy",
            &format!("B's right press on PlaytestA at {}", at(point)),
        )?;
        pair.wait("B: stall_buy shows nothing in stall_0", |_, b| {
            screen::cell_icon(&mut b.front, "stall_buy", "stall_0").is_some()
        })?;
        Ok(json!({ "pressed": point_json(point), "title": screen::text(&pair.b.front, "stall_buy", "text_title") }))
    });
    run.step("B buys part of the stack", None, |pair| {
        buy(pair, "1")?;
        pair.wait("B: the bought item is not in the bag", |_, b| {
            screen::carried(&b.front, stack).0 == 1
        })?;
        let paid = money(&before.0) + 10;
        pair.wait(
            &format!("A: money does not reach {paid} after B bought one"),
            |a, _| screen::money(&a.front) == Some(paid),
        )?;
        Ok(json!({ "a_lines": screen::lines(&pair.a.front) }))
    });
    run.step("B buys the rest and A's stall shows it", None, |pair| {
        buy(pair, "3")?;
        pair.wait("B: the rest is not in the bag", |_, b| {
            screen::carried(&b.front, stack).0 == 4
        })?;
        let paid = money(&before.0) + 40;
        pair.wait(
            &format!("A: money does not reach {paid} after B bought the rest"),
            |a, _| screen::money(&a.front) == Some(paid),
        )?;
        pair.wait("B: stall_buy.stall_0 still shows the sold-out stack", |_, b| {
            screen::cell_icon(&mut b.front, "stall_buy", "stall_0").is_none()
        })?;
        let a_stack = screen::carried(&pair.a.front, stack).0;
        let expected = count(&before.0, 0).saturating_sub(4);
        if u64::from(a_stack) != expected {
            return Err(format!(
                "A carries {a_stack} of the stack after the sale, not {expected}"
            ));
        }
        Ok(json!({ "a": holdings(&pair.a.front, &items), "b": holdings(&pair.b.front, &items) }))
    });
    run.step("A closes the stall", None, |pair| {
        if screen::shown(&pair.b.front, "stall_buy") {
            click(pair, Side::B, "stall_buy.btn_close")?;
        }
        screen::tap(&mut pair.a, "KeyW")?;
        wait_box(pair, Side::A, "items.stall.quit_confirm", "A's step forward")?;
        click(pair, Side::A, "message_box.yes")?;
        pair.wait("B: stall_board still shown after A closed the stall", |_, b| {
            !screen::shown(&b.front, "stall_board")
        })?;
        Ok(json!({ "a_lines": screen::lines(&pair.a.front) }))
    });
}

// ---------------------------------------------------------------------------------------------------------------
// Chat room (CSC-150 to CSC-154).

const ROOM: &str = "Duo room";

/// Where B's frame of the room's title and its name end in the title's drawing order: the draw list's length right
/// after each was painted (LAY-002). The frame draws below the name when it ends no later than the name.
fn title_order(front: &mut FrontRuntime) -> std::result::Result<(usize, usize), String> {
    let FrontRuntime { ui, controls, .. } = front;
    let (_, window) = ui
        .windows
        .visible()
        .find(|(_, window)| window.name() == "room_title")
        .ok_or("B: room_title is not shown")?;
    let tree = &window.tree;
    let root = tree.root().ok_or("B: room_title has no root")?;
    let frame = screen::node(window, "img_frame").ok_or("B: room_title has no framed image")?;
    let name = screen::node(window, "str_room_name").ok_or("B: room_title has no str_room_name")?;
    let mut ends = [0; 2];
    for (end, mark) in ends.iter_mut().zip([frame, name]) {
        let mut list = cs_ui::draw::UiDrawList::default();
        *end = controls
            .draw_control_tree_marked(tree, root, &[], Some(mark), &mut list)
            .map_err(|error| format!("B: room_title does not draw: {error}"))?
            .ok_or("B: room_title draws no frame or name")?;
    }
    let [frame_end, name_end] = ends;
    Ok((frame_end, name_end))
}

fn chat_room(run: &mut Run<'_, '_>) {
    run.step("A opens an open room", None, |pair| {
        let word = command_word(&pair.a.front, "hud.duo.room", "room");
        chat_line(pair, Side::A, &format!("/{word}"))?;
        wait_shown(pair, Side::A, "room_create", &format!("/{word}"))?;
        click(pair, Side::A, "room_create.edit_room_name")?;
        screen::type_keys(&mut pair.a, ROOM)?;
        screen::tap(&mut pair.a, "Tab")?;
        screen::retype(&mut pair.a, "5")?;
        click(pair, Side::A, "room_create.btn_ok")?;
        wait_shown(pair, Side::A, "room", "room_create's OK")?;
        Ok(json!({}))
    });
    run.step("B reads the room's sign", Some(ROOM_TITLE), |pair| {
        pair.wait(
            "B: no room_title over PlaytestA after A opened the room",
            |_, b| {
                screen::text(&b.front, "room_title", "str_room_name").is_some_and(|text| text.contains(ROOM))
            },
        )?;
        let (frame, name) = title_order(&mut pair.b.front)?;
        if frame > name {
            return Err(format!(
                "B: room_title's frame is drawn over its name: the frame ends at draw {frame}, the name at {name}"
            ));
        }
        Ok(json!({ "frame_ends": frame, "name_ends": name }))
    });
    run.step("B double-clicks the sign and enters", Some(ROOM_TITLE), |pair| {
        let point = screen::window_centre(&pair.b.front, "room_title").ok_or("B: room_title is not shown")?;
        screen::double_click(&mut pair.b, point)?;
        wait_shown(
            pair,
            Side::B,
            "room_enter",
            &format!("B's double click on room_title at {}", at(point)),
        )?;
        click(pair, Side::B, "room_enter.bt_ok")?;
        wait_shown(pair, Side::B, "room", "room_enter's OK")?;
        let both = |front: &FrontRuntime| {
            screen::text(front, "room", "exit_user_name")
                .is_some_and(|text| text.contains(Side::A.name()) && text.contains(Side::B.name()))
        };
        pair.wait(
            "the room's members do not list both players on both screens",
            |a, b| both(&a.front) && both(&b.front),
        )
        .map_err(|error| {
            format!(
                "{error}; A's members {:?}, B's members {:?}",
                screen::text(&pair.a.front, "room", "exit_user_name"),
                screen::text(&pair.b.front, "room", "exit_user_name")
            )
        })?;
        Ok(json!({ "pressed": point_json(point) }))
    });
}

// ---------------------------------------------------------------------------------------------------------------
// Clan chat (HUD-100, #191).

/// Waits until `line` shows in both players' chats.
fn reaches(pair: &mut Pair<'_>, line: &str, how: &str) -> std::result::Result<(), String> {
    pair.wait(
        &format!("A's clan line {how} does not reach both chats"),
        |a, b| screen::lines(&a.front).contains(line) && screen::lines(&b.front).contains(line),
    )
    .map_err(|error| {
        format!(
            "{error}; A's chat {:?}; B's chat {:?}",
            screen::lines(&pair.a.front),
            screen::lines(&pair.b.front)
        )
    })
}

fn clan_chat(run: &mut Run<'_, '_>) {
    run.step(
        "a clan line by the clan channel's button",
        Some(CLAN_CHAT),
        |pair| {
            click(pair, Side::A, "chat.btn_ch_clan")?;
            let line = "clan line one";
            chat_line(pair, Side::A, line)?;
            reaches(pair, line, "by the channel button")?;
            Ok(json!({}))
        },
    );
    run.step("a clan line by the clan prefix", Some(CLAN_CHAT), |pair| {
        click(pair, Side::A, "chat.btn_ch_say")?;
        let line = "clan line two";
        chat_line(pair, Side::A, &format!("%{line}"))?;
        reaches(pair, line, "by the prefix")?;
        Ok(json!({}))
    });
}
