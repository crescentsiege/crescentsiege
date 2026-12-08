use cs_formats::layout::{NodeKind, TextValue};
use cs_ui::draw::{UiDrawList, UiTexture};

use super::*;

fn session() -> Session {
    Session::new(&fixture::fidelity_source().unwrap(), WorldScript::new(OWN))
}

fn draw(session: &mut Session) -> UiDrawList {
    let mut list = UiDrawList::default();
    session.front().draw_ui(&mut list);
    list
}

fn has_image(list: &UiDrawList, id: &str) -> bool {
    list.quads.iter().any(|quad| quad.texture.asset_id() == Some(id))
}

#[test]
fn t_skc_11_f01_hotkey_default_anchor_and_active_group() {
    let mut session = Session::at_world(
        &fixture::fidelity_source().unwrap(),
        WorldScript::new(OWN),
        "en",
        engine::profile_schema().unwrap(),
    );
    let root_placement = session.front().ui.windows.placement_for("hotkeys", 1, true);
    assert_eq!(root_placement, [372, 387, 752, 724]);
    assert_eq!(session.window("hotkeys").rect(), [398, 690, 726, 724]);
    assert!(session.node("hotkeys", &["portrait"]).hidden);
    let list = draw(&mut session);
    assert!(has_image(&list, "ui/hud/hotkey-landscape.ktx2"));
    assert!(!has_image(&list, "ui/hud/hotkey-portrait.ktx2"));
    session.button("hotkeys", &["landscape", "btn_change"]);
    let list = draw(&mut session);
    assert!(!has_image(&list, "ui/hud/hotkey-landscape.ktx2"));
    assert!(has_image(&list, "ui/hud/hotkey-portrait.ktx2"));
    assert_eq!(session.window("hotkeys").rect(), [545, 414, 579, 724]);
    session.button("hotkeys", &["portrait", "btn_change"]);
    assert_eq!(session.window("hotkeys").rect(), [398, 690, 726, 724]);
    let from = [420, 710];
    let to = [440, 675];
    session.mouse(from, ButtonState::Pressed);
    let ui = &session.front().ui.windows;
    assert_eq!(ui.dragged_window(), ui.named_window("hotkeys"));
    session
        .front()
        .queue_input(InputEvent::CursorMoved(CursorPosition {
            x: f64::from(to[0]),
            y: f64::from(to[1]),
        }));
    session.advance(1);
    assert_eq!(session.window("hotkeys").rect(), [418, 655, 746, 689]);
    session.mouse(to, ButtonState::Released);
    session.advance(1);
    let saved = session.front().current_setting("state.windows").unwrap();
    assert_eq!(saved["hotkeys"]["x"].as_integer(), Some(418));
    assert_eq!(saved["hotkeys"]["y"].as_integer(), Some(655));
    session.front().resize_ui([1050, 768], UiScale::default());
    assert_eq!(session.window("hotkeys").rect(), [418, 655, 746, 689]);
}

#[test]
fn t_iwn_05_f02_status_frame_pages_and_value_placeholders() {
    let mut session = session();
    session.key(KeyCode::KeyU);
    assert!(session.window("status").visible());
    assert!(session.window("status").rect()[0] < 0);
    assert_eq!(session.window("status").rect()[1], 90);
    assert_eq!(
        session.window("status_page").rect()[0],
        session.window("status").rect()[0]
    );
    assert_eq!(session.window("status_page").rect()[1], 130);
    session.advance(35);
    assert_eq!(session.window("status").rect(), [0, 90, 200, 200]);
    assert!(has_image(&draw(&mut session), "ui/hud/status-frame.ktx2"));
    assert!(!session.node("status", &["character_active"]).hidden);
    assert!(!session.node("status", &["fellowship"]).hidden);
    assert!(!session.node("status", &["contacts"]).hidden);
    assert_eq!(
        session.node("status_page", &["player_name"]).text.as_deref(),
        Some("Test Player")
    );
    assert_eq!(
        session.node("status_page", &["stat_value"]).text.as_deref(),
        Some("")
    );
    assert_eq!(
        session.node("status_page", &["missing_value"]).text.as_deref(),
        Some("")
    );
    assert!(
        matches!(&session.node("status_page", &["fixed_label"]).kind, NodeKind::Text(spec)
        if matches!(&spec.text, Some(TextValue::Literal(value)) if value == "Static label"))
    );
    session.button("status", &["fellowship"]);
    assert!(session.window("second_page").visible());
    assert!(!session.window("status_page").visible());
    session.button("status", &["contacts"]);
    assert!(session.window("third_page").visible());
    session.button("status", &["btn_close"]);
    session.advance(35);
    assert!(!session.window("third_page").visible());
    session.button("task_bar", &["base_task01", "base_right", "btn_05"]);
    session.advance(35);
    assert!(session.window("status_page").visible());
    session.key(KeyCode::Escape);
    session.advance(35);
    assert!(!session.window("status").visible());
    assert!(!session.window("status_page").visible());
}

#[test]
fn t_iwn_04_f06_inventory_preview_draws_without_a_backing() {
    let mut session = session();
    session.button("task_bar", &["base_task01", "base_right", "btn_00"]);
    let rect = session
        .node("inventory", &["area_char"])
        .rect
        .map(|point| point as f32);
    let list = draw(&mut session);
    let model = list
        .quads
        .iter()
        .position(|quad| quad.texture.asset_id() == Some(cs_client::items::preview::TEXTURE))
        .unwrap();
    assert_eq!(list.quads[model].rect, rect);
    assert!(
        !list.quads[..model]
            .iter()
            .any(|quad| quad.rect == rect && quad.texture == UiTexture::Solid)
    );
}

#[test]
fn t_hud_11_f07_chat_uses_clan_caption_and_selected_art() {
    let source = fixture::fidelity_source().unwrap();
    let mut session = Session::new(&source, WorldScript::new(OWN));
    let list = draw(&mut session);
    let frame = list
        .quads
        .iter()
        .find(|quad| quad.texture.asset_id() == Some("ui/hud/chat-frame.ktx2"))
        .unwrap();
    assert_eq!(frame.rect[0], 0.0);
    assert!(has_image(&list, "ui/hud/btn_normal-selected.ktx2"));
    assert!(!has_image(&list, "ui/hud/btn_knights-normal.ktx2"));
    let caption = session.node("chat", &["btn_clan", "label"]);
    let NodeKind::Text(label) = &caption.kind else {
        panic!("clan caption")
    };
    assert!(label.font.bold);
    let Some(TextValue::Id(id)) = &label.text else {
        panic!("localized clan caption")
    };
    let content = FrontContent::load(load(&source), &source).unwrap();
    assert_eq!(content.strings.resolve("en", id.as_str()).text, "Clan");
    let [left, top, right, bottom] = caption.rect.map(|point| point as f32);
    assert!(list.quads.iter().any(|quad| {
        matches!(quad.texture, UiTexture::GlyphAtlas(_))
            && quad.rect[0] >= left
            && quad.rect[2] <= right
            && quad.rect[1] >= top
            && quad.rect[3] <= bottom
    }));
    session.button("chat", &["btn_clan"]);
    let list = draw(&mut session);
    assert!(has_image(&list, "ui/hud/btn_clan-selected.ktx2"));
    assert!(!has_image(&list, "ui/hud/btn_normal-selected.ktx2"));
}

#[test]
fn t_gst_18_f08_exit_menu_keeps_focus_below_chat_and_hides_header() {
    let mut session = session();
    session.front().queue_action(ScreenAction::ExitMenuOpen);
    session.advance(1);
    assert!(session.window("exit_menu").visible());
    assert!(session.node("exit_menu", &["text_title"]).hidden);
    let list = draw(&mut session);
    let frame = |id| {
        list.quads
            .iter()
            .position(|quad| quad.texture.asset_id() == Some(id))
            .unwrap()
    };
    assert!(frame("ui/hud/exit-frame.ktx2") < frame("ui/hud/chat-frame.ktx2"));
    let ui = &session.front().ui.windows;
    assert_eq!(ui.focused(), ui.named_window("exit_menu"));
    session.key(KeyCode::Escape);
    assert!(!session.window("exit_menu").visible());
}

#[test]
fn t_csc_12_f09_envelopes_track_unread_mail() {
    let notify = |unread| ServerMessage::MailNotify {
        unread,
        letters: 2,
        capacity: 20,
        arrived: false,
    };
    let script = reply(
        reply(WorldScript::new(OWN), 15, vec![notify(2)]),
        16,
        vec![notify(0)],
    );
    let mut session = Session::new(&fixture::fidelity_source().unwrap(), script);
    let list = draw(&mut session);
    assert!(!has_image(&list, "ui/hud/mail-normal.ktx2"));
    assert!(!has_image(&list, "ui/hud/mail-unread.ktx2"));
    session.trigger(15);
    let list = draw(&mut session);
    assert!(!has_image(&list, "ui/hud/mail-normal.ktx2"));
    assert!(has_image(&list, "ui/hud/mail-unread.ktx2"));
    session.trigger(16);
    assert!(!has_image(&draw(&mut session), "ui/hud/mail-unread.ktx2"));
}
