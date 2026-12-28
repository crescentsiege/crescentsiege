//! HUD-015 and ZON-061 (Q-2491): an information line that comes before `info_box` is built, as an area's line on
//! arriving in a zone, waits for the box; only a profile without one sends it to `chat`. HUD-130 (Q-2509): so
//! does an `info` notice.

use super::*;
use cs_formats::zone::{Area, AreaAction, AreaShape, Rect, Zone};

const STRINGS: &str =
    "'area.fixture.safe' = 'This is a safe area.'\n'area.fixture.gate' = 'Entered the gate'\n";
const SAFE: &str = "This is a safe area.";
const GATE: &str = "Entered the gate";
const NOTICE: &str = "The gates open at dusk.";

/// A `chat` area around (`centre`, `centre`).
fn chat_area(code: u16, centre: f32, text: &str) -> Area {
    Area {
        shape: AreaShape::Rectangle(Rect {
            min: [centre - 1.0; 2],
            max: [centre + 1.0; 2],
        }),
        action: AreaAction::Chat,
        code,
        colour: 0,
        timing: [0.0; 3],
        keep_effect: false,
        text: text.into(),
    }
}

fn arrival_zone() -> Zone {
    let mut zone = linked_zone("shapes/fixture");
    zone.areas = vec![
        chat_area(1, 0.0, "area.fixture.safe"),
        chat_area(2, 10.0, "area.fixture.gate"),
    ];
    zone
}

/// The HUD fixture, with or without `info_box` in its window list, and a notice kind shown as `info`.
fn source(info_box: bool) -> cs_profile::MemorySource {
    let hud = format!(
        "notices.fixture_info = {{ show = \"info\" }}\n{}",
        cs_testdata::hud::HUD
    );
    cs_testdata::hud::source(&hud, !info_box)
        .unwrap()
        .with("strings/en/area.toml", STRINGS)
}

/// The area texts and the notice among the information box's lines (`true`) or the chat window's, in order.
fn area_lines(front: &FrontRuntime, information: bool) -> Vec<String> {
    front
        .hud()
        .unwrap()
        .chat_lines(information)
        .map(|line| line.text.clone())
        .filter(|text| [SAFE, GATE, NOTICE].contains(&text.as_str()))
        .collect()
}

/// Enters the world, then changes to zone 15. While the loading screen shows (the HUD's windows dropped and not yet
/// built again) the world screen updates the HUD from the new zone's asset, as it does every frame, at each of
/// `points` in turn.
fn arrive(info_box: bool, points: &[[f32; 3]]) -> (FrontRuntime, Vec<String>) {
    arrive_with(info_box, points, false)
}

/// As [arrive]; with `notice`, an `info` notice comes while the loading screen shows, too: ten ticks after the
/// zone change, twenty before the zone is entered. Without `info_box` it reaches the chat window there.
fn arrive_with(info_box: bool, points: &[[f32; 3]], notice: bool) -> (FrontRuntime, Vec<String>) {
    let change = ServerMessage::ZoneChange {
        zone: 15,
        position: [0.0; 3],
        heading: 0.0,
    };
    let entered = ServerMessage::ZoneEntered { zone: 15 };
    let script = if notice {
        let notice = ServerMessage::Notice {
            kind: "fixture_info".into(),
            text: None,
            args: vec![],
            literal: Some(NOTICE.into()),
            from: None,
        };
        WorldScript::new(OWN).on_send(
            ClientMessage::Emote { action: 1 },
            [(0, change), (10, notice), (30, entered)],
        )
    } else {
        WorldScript::new(OWN).on_send(ClientMessage::Emote { action: 1 }, [(0, change), (4, entered)])
    };
    let (mut front, mut clock, _) = movement_session_from(script, &source(info_box), |_| {});
    assert!(area_lines(&front, true).is_empty() && area_lines(&front, false).is_empty());
    front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        front.screen() == Screen::Loading
    });
    let zone = arrival_zone();
    for &point in points {
        front.update_hud_zone(15, &zone, point);
    }
    let loading_chat = area_lines(&front, false);
    if notice {
        let notice = NOTICE.to_owned();
        step_until(&mut front, &mut clock, &FlatWorld, |front| {
            front.screen() == Screen::World || area_lines(front, false).contains(&notice)
        });
        if !info_box {
            assert_eq!(
                front.screen(),
                Screen::Loading,
                "the notice comes on the loading screen"
            );
        }
    }
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        front.screen() == Screen::World && front.world_player().unwrap().zone == 15
    });
    (front, loading_chat)
}

#[test]
fn hud_015_zon_061_q_2491_an_area_line_on_zone_arrival_goes_to_the_info_box() {
    let (front, loading_chat) = arrive(true, &[[0.0; 3]]);
    assert!(loading_chat.is_empty(), "{loading_chat:?}");
    assert_eq!(area_lines(&front, true), [SAFE]);
    assert!(area_lines(&front, false).is_empty());
}

#[test]
fn hud_015_zon_061_q_2491_lines_before_the_info_box_keep_their_order() {
    let (front, _) = arrive(true, &[[0.0; 3], [10.0, 0.0, 10.0]]);
    assert_eq!(area_lines(&front, true), [SAFE, GATE]);
    assert!(area_lines(&front, false).is_empty());
}

#[test]
fn hud_015_zon_061_q_2491_a_profile_without_an_info_box_prints_them_in_chat() {
    let (front, loading_chat) = arrive(false, &[[0.0; 3], [10.0, 0.0, 10.0]]);
    assert_eq!(loading_chat, [SAFE, GATE]);
    assert_eq!(area_lines(&front, false), [SAFE, GATE]);
    assert!(area_lines(&front, true).is_empty());
}

#[test]
fn hud_130_q_2509_an_info_notice_before_the_info_box_waits_for_it() {
    let (front, loading_chat) = arrive_with(true, &[], true);
    assert!(loading_chat.is_empty(), "{loading_chat:?}");
    assert_eq!(area_lines(&front, true), [NOTICE]);
    assert!(area_lines(&front, false).is_empty());
    // Only a profile without an information box shows it in the chat window.
    let (front, _) = arrive_with(false, &[], true);
    assert_eq!(area_lines(&front, false), [NOTICE]);
    assert!(area_lines(&front, true).is_empty());
}
