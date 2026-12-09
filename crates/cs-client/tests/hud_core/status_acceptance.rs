//! T-HUD-03 (HUD-023) and the buff part of T-HUD-22 (HUD-040 to HUD-045): scripted `StatusUpdate` lists against
//! a synthetic profile and `statuses` table.

use super::*;

use cs_client::session::messages::StatusEntry;
use cs_formats::{
    layout,
    table::{NoResolver, RowInput, TableBuilder},
};
use cs_profile::ProfileSource;

/// The layer entries' controls, in `hud.vitals.layers` order.
const LAYERS: [&str; 3] = ["Progress_HP_lasting", "Progress_HP_drop", "Progress_HP_slow"];
/// The fixture's base hp bar (HUD-002 finds it as `Progress_HP`).
const BASE: &str = "progress_hp";
/// The effect row the control-less layer entry starts (a row of the fixture's `effects` table).
const LAYER_EFFECT: u32 = 72;

/// The engine's `statuses` table with `rows` as (id, layer, icon, name).
fn statuses(rows: &[(u32, u8, Option<&str>, Option<&str>)]) -> Vec<u8> {
    let tables = engine::engine_tables().unwrap();
    let mut builder = TableBuilder::new(tables.get("statuses").unwrap());
    for &(id, layer, icon, name) in rows {
        let mut row = RowInput::new(())
            .with("id", id)
            .with("key", format!("fixture_{id}"))
            .with("layer", layer);
        if let Some(icon) = icon {
            row = row.with("icon", icon);
        }
        if let Some(name) = name {
            row = row.with("name", name);
        }
        assert!(builder.push_row(row));
    }
    builder.finish(&NoResolver).unwrap().bytes().to_vec()
}

fn entry(instance: u32, status: u16, beneficial: bool, remaining: Option<f32>) -> StatusEntry {
    StatusEntry {
        instance,
        status,
        skill: None,
        item: None,
        beneficial,
        remaining,
        total: remaining,
        cancellable: true,
        form: None,
        extended: false,
    }
}

fn update(full: bool, set: Vec<StatusEntry>, removed: Vec<u32>) -> ServerMessage {
    ServerMessage::StatusUpdate { full, set, removed }
}

/// The hp bar with its three layer controls as progress bars (the shared fixture's are static images).
fn layered_source(extra: &str) -> MemorySource {
    let mut source = fixture::source(&format!("{extra}\n{}", fixture::HUD), false).unwrap();
    let asset = "ui/hud/hp_bar.cslayout";
    let mut hp = layout::read(&source.read(asset, 128 * 1024).unwrap()).unwrap();
    let base = hp.root.find_child(BASE).unwrap().clone();
    for id in LAYERS {
        let node = hp.root.children.iter_mut().find(|node| node.id == id).unwrap();
        *node = base.clone();
        node.id = id.into();
    }
    source.insert(asset, layout::write(&hp).unwrap());
    source
}

/// The hp bar's base and layer controls that are shown, by id.
fn shown_bars(session: &Session) -> Vec<&'static str> {
    std::iter::once(BASE)
        .chain(LAYERS)
        .filter(|id| !session.node("hp_bar", &[id]).hidden)
        .collect()
}

/// Runs frames until the client clock enters its next whole second, and returns that second.
fn next_second(session: &mut Session) -> usize {
    let second = session.front().front_time().now as usize;
    for _ in 0..40 {
        session.advance(1);
        let now = session.front().front_time().now as usize;
        if now != second {
            return now;
        }
    }
    panic!("the client clock did not reach its next second");
}

#[test]
fn t_hud_03_harmful_layered_statuses_choose_the_shown_hp_bar_and_start_effects() {
    let layers = format!(
        "vitals.layers = [
  {{ control = '{}', layer = 1, delay = 0.3 }},
  {{ control = '{}', layer = 2 }},
  {{ control = '{}', layer = 3 }},
  {{ control = '', layer = 4, effect = {LAYER_EFFECT} }},
]",
        LAYERS[0], LAYERS[1], LAYERS[2]
    );
    let source = layered_source(&layers).with(
        "tables/statuses.cstbl",
        statuses(&[
            (1, 1, None, None),
            (2, 2, None, None),
            (3, 3, None, None),
            (4, 4, None, None),
            (5, 0, None, None),
        ]),
    );
    let mut script = WorldScript::new(OWN);
    for (action, message) in [
        // A beneficial instance of a layered status turns nothing on.
        (1, update(false, vec![entry(1, 1, true, Some(60.0))], vec![])),
        // Its harmful instance turns layer 1 on.
        (2, update(false, vec![entry(2, 1, false, Some(60.0))], vec![])),
        // A harmful status without a layer changes nothing.
        (3, update(false, vec![entry(3, 5, false, None)], vec![])),
        (4, update(false, vec![entry(4, 2, false, None)], vec![])),
        (5, update(false, vec![entry(5, 3, false, None)], vec![])),
        (6, update(false, vec![], vec![2])),
        // The effect-only entry: on, kept on, then a full list holding it again.
        (7, update(false, vec![entry(6, 4, false, None)], vec![])),
        (8, update(false, vec![entry(6, 4, false, Some(30.0))], vec![])),
        (
            9,
            update(
                true,
                vec![entry(4, 2, false, None), entry(6, 4, false, None)],
                vec![],
            ),
        ),
        // A full list without them turns every entry off.
        (10, update(true, vec![entry(1, 1, true, None)], vec![])),
    ] {
        script = reply(script, action, vec![message]);
    }
    let mut session = Session::new(&source, script);
    assert_eq!(shown_bars(&session), [BASE]);

    session.trigger(1);
    session.advance(1);
    assert!(session.front().hud().unwrap().status_layers().is_empty());
    assert_eq!(shown_bars(&session), [BASE]);

    // One active entry with a control shows only that control, in place of `Progress_HP`.
    session.trigger(2);
    session.advance(1);
    assert_eq!(session.front().hud().unwrap().status_layers(), [1]);
    assert_eq!(shown_bars(&session), [LAYERS[0]]);
    session.trigger(3);
    session.advance(1);
    assert_eq!(shown_bars(&session), [LAYERS[0]]);

    // Two and three active: the shown one is the one at ⌊client clock⌋ mod their count, in list order.
    session.trigger(4);
    for _ in 0..3 {
        let second = next_second(&mut session);
        assert_eq!(shown_bars(&session), [LAYERS[second % 2]], "second {second}");
    }
    session.trigger(5);
    for _ in 0..4 {
        let second = next_second(&mut session);
        assert_eq!(shown_bars(&session), [LAYERS[second % 3]], "second {second}");
    }
    // Removing the layer-1 instance leaves layers 2 and 3.
    session.trigger(6);
    for _ in 0..3 {
        let second = next_second(&mut session);
        assert_eq!(shown_bars(&session), [LAYERS[1 + second % 2]], "second {second}");
    }

    // An entry with only an effect starts it when it turns on, not again while it stays on, and shows no control.
    let pending = |session: &mut Session| session.front().hud().unwrap().pending_layer_effects().to_vec();
    assert!(pending(&mut session).is_empty());
    session.trigger(7);
    session.advance(1);
    assert_eq!(pending(&mut session), [LAYER_EFFECT]);
    session.trigger(8);
    session.advance(1);
    assert_eq!(pending(&mut session), [LAYER_EFFECT]);
    let second = next_second(&mut session);
    assert_eq!(shown_bars(&session), [LAYERS[1 + second % 2]]);

    // A full list recomputes every entry: layer 3 goes, layer 2 stays alone, and the effect is asked for again
    // (the scene host does not restart one still playing).
    session.trigger(9);
    session.advance(1);
    assert_eq!(session.front().hud().unwrap().status_layers(), [2, 4]);
    assert_eq!(shown_bars(&session), [LAYERS[1]]);
    assert_eq!(pending(&mut session), [LAYER_EFFECT, LAYER_EFFECT]);
    session.trigger(10);
    session.advance(1);
    assert!(session.front().hud().unwrap().status_layers().is_empty());
    assert_eq!(shown_bars(&session), [BASE]);
    assert_eq!(pending(&mut session), [LAYER_EFFECT, LAYER_EFFECT]);
}

/// The hp bar with its mail icons as images, the kind HUD-002 binds them as (the shared fixture's are static).
fn with_mail_images(mut source: MemorySource) -> MemorySource {
    let asset = "ui/hud/hp_bar.cslayout";
    let mut hp = layout::read(&source.read(asset, 128 * 1024).unwrap()).unwrap();
    for node in &mut hp.root.children {
        if node.id.starts_with("img_mail_") {
            node.kind = layout::NodeKind::Image {
                texture: None,
                uv: [0.0, 0.0, 1.0, 1.0],
                animated: false,
                fps: 0.0,
            };
        }
    }
    source.insert(asset, layout::write(&hp).unwrap());
    source
}

const WARD_ICON: &str = "icons/fixture-ward.ktx2";
const SPARK_ICON: &str = "icons/fixture-spark.ktx2";

/// A pointer move to the middle of `rect`, held for a frame.
fn hover(session: &mut Session, [l, t, r, b]: [f32; 4]) -> CursorPosition {
    let point = CursorPosition {
        x: f64::from((l + r) / 2.0),
        y: f64::from((t + b) / 2.0),
    };
    session.front().queue_input(InputEvent::CursorMoved(point));
    session.advance(1);
    point
}

/// The drawn rects and alphas of the buff icons with texture `asset`, in draw order.
fn icons(session: &mut Session, asset: &str) -> Vec<([f32; 4], u32)> {
    let mut list = cs_ui::draw::UiDrawList::default();
    session.front().draw_ui(&mut list);
    list.quads
        .iter()
        .filter(|quad| quad.texture.asset_id() == Some(asset))
        .map(|quad| (quad.rect, quad.colour >> 24))
        .collect()
}

/// HUD-044's triangle wave for `remaining` seconds left (threshold 9 s, period 1 s), as an 8-bit alpha.
fn blink(remaining: f32) -> u32 {
    let phase = ((9.0 - remaining) / 1.0).fract();
    ((2.0 * phase - 1.0).abs() * 255.0).round() as u32
}

// T-HUD-22 (HUD-040 to HUD-045): a scripted buff list gives the specified icons, rows, placement, tooltips under
// both minute rules, colours, blink and cancelling.
#[test]
fn t_hud_22_buff_list_icons_rows_tooltips_blink_and_cancel() {
    for plus_one in [false, true] {
        let profile = format!(
            "buffs.max = 4\nbuffs.per_row = 3\nbuffs.minutes_plus_one = {plus_one}\n{}",
            fixture::HUD
        );
        let source = with_mail_images(
            fixture::source_with_strings(
                &profile,
                false,
                r#"
"hud.buffs.minutes" = "{name} {minutes}m"
"hud.buffs.seconds" = "{name} {seconds}s"
"hud.fixture.ward" = "Ward"
"hud.fixture.hex" = "Hex"
"#,
            )
            .unwrap(),
        )
        .with(
            "tables/statuses.cstbl",
            statuses(&[
                (1, 0, Some(WARD_ICON), Some("hud.fixture.ward")),
                (2, 0, None, Some("hud.fixture.hex")),
                (3, 0, Some(SPARK_ICON), Some("hud.fixture.ward")),
            ]),
        )
        .with(WARD_ICON, Vec::new())
        .with(SPARK_ICON, Vec::new());
        let script = reply(
            WorldScript::new(OWN),
            1,
            vec![update(
                true,
                vec![
                    entry(1, 1, true, Some(125.0)),
                    StatusEntry {
                        cancellable: false,
                        ..entry(2, 2, false, Some(30.5))
                    },
                    entry(3, 3, true, Some(9.0)),
                    entry(4, 1, false, None),
                    // Past `hud.buffs.max`: ignored.
                    entry(5, 3, true, None),
                ],
                vec![],
            )],
        );
        let mut session = Session::new(&source, script);
        assert!(
            !session.window("buff_bar").visible(),
            "hidden while the list is empty"
        );
        session.trigger(1);
        session.advance(1);
        assert!(session.window("buff_bar").visible());

        // Rows of `per_row` icons from the right edge leftward, then down; the window's top 5 px above the mail
        // icon, its right edge on the viewport's (nothing attached), widened by the first row's icons.
        let scale = session.front().ui.windows.scale().factor() as f32;
        let size = (32.0 * scale).round();
        let right = session.front().ui.windows.viewport()[0] as f32;
        let top =
            (session.node("hp_bar", &["img_mail_normal"]).rect[1] - (5.0 * scale).round() as i32) as f32;
        let slot = |index: usize| {
            let x = right - size * (index % 3) as f32;
            let y = top + size * (index / 3) as f32;
            [x - size, y, x, y + size]
        };
        let ward = icons(&mut session, WARD_ICON);
        assert_eq!(
            ward.iter().map(|(rect, _)| *rect).collect::<Vec<_>>(),
            [slot(0), slot(3)]
        );
        // The status without an icon draws nothing but keeps its place (slot 1).
        let spark = icons(&mut session, SPARK_ICON);
        assert_eq!(spark.iter().map(|(rect, _)| *rect).collect::<Vec<_>>(), [slot(2)]);
        let [left, window_top, window_right, _] = session.window("buff_bar").rect();
        assert_eq!((window_top as f32, window_right as f32), (top, right));
        let base = (120.0 * scale).round();
        assert_eq!(left as f32, right - base - 3.0 * size);

        // HUD-043: ⌊t / 60⌋ minutes (+ 1 with `minutes_plus_one`) from 60 s, ⌊t⌋ seconds below, the name alone
        // when untimed; good and bad colours.
        let minutes = if plus_one { "Ward 3m" } else { "Ward 2m" };
        hover(&mut session, slot(0));
        assert_eq!(
            session.front().buff_tooltip(),
            Some((minutes.to_owned(), 0xff80_80ff))
        );
        hover(&mut session, slot(1));
        assert_eq!(
            session.front().buff_tooltip(),
            Some(("Hex 30s".to_owned(), 0xffff_00ff))
        );
        hover(&mut session, slot(3));
        assert_eq!(
            session.front().buff_tooltip(),
            Some(("Ward".to_owned(), 0xffff_00ff))
        );

        // HUD-044: below 9 s the icon's alpha follows the 1 s triangle wave; the others stay opaque.
        let mut seen = Vec::new();
        for _ in 0..24 {
            session.advance(1);
            let now = session.front().front_time().now;
            let remaining = session.front().hud().unwrap().status_remaining(3, now).unwrap();
            let alpha = icons(&mut session, SPARK_ICON)[0].1;
            assert!(
                alpha.abs_diff(blink(remaining)) <= 2,
                "alpha {alpha} at {remaining} s left"
            );
            assert!(
                icons(&mut session, WARD_ICON)
                    .iter()
                    .all(|(_, alpha)| *alpha == 255)
            );
            seen.push(alpha);
        }
        assert!(seen.iter().any(|&alpha| alpha < 30) && seen.iter().any(|&alpha| alpha > 225));

        // HUD-045: a double-click cancels a cancellable entry only.
        for index in [1, 0] {
            let point = hover(&mut session, slot(index));
            for _ in 0..2 {
                for state in [ButtonState::Pressed, ButtonState::Released] {
                    session.mouse([point.x as i32, point.y as i32], state);
                }
            }
            for _ in 0..12 {
                session.advance(1);
            }
        }
        let cancels: Vec<_> = session
            .recording
            .messages()
            .iter()
            .filter_map(|record| match record.message {
                ClientMessage::StatusCancel { instance } => Some(instance),
                _ => None,
            })
            .collect();
        assert_eq!(cancels, [1]);
    }
}
