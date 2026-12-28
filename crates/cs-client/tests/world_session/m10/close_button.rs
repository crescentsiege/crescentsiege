//! LAY-040 (Q-2471): a window's registry `close_button` does what Escape does with the window in front (INP-025).

use super::*;
use crate::movement_session_from;
use cs_client::{front::FrontRuntime, session::messages::NpcWindow};
use cs_engine::frame::FrameLoop;
use cs_platform::input::{ButtonState, CursorPosition, InputEvent, KeyCode, MouseButton};
use cs_profile::ProfileSource;

const WARP: &str = "warp_list";
const NPC: u32 = 77;

/// The warp list's layout: its behaviour names `btn_ok` and `btn_cancel`; `btn_x` is a button it has no name for.
const LAYOUT: &str = r#"
[[root.children]]
kind='list'
id='list_warps'
rect=[10,5,200,65]
font={role='ui',size=12}
[[root.children]]
kind='text'
id='txt_notice'
rect=[10,70,310,95]
font={role='ui',size=12}
[[root.children]]
kind='button'
id='btn_ok'
rect=[10,100,80,125]
[[root.children]]
kind='button'
id='btn_cancel'
rect=[90,100,160,125]
[[root.children]]
kind='window'
id='base_top'
rect=[250,0,400,40]
[[root.children.children]]
kind='button'
id='btn_x'
rect=[120,5,140,25]
"#;

/// The warp list fixture with `entries` added to its registry entry.
fn source(entries: &[(&str, toml::Value)]) -> cs_profile::MemorySource {
    let mut source = audit::audit_source(&[(WARP, LAYOUT)], "");
    let registry = cs_formats::layout::registry::ASSET_ID;
    let bytes = source.read(registry, cs_profile::MAX_FILE_BYTES).unwrap();
    let mut windows: toml::Table = std::str::from_utf8(&bytes).unwrap().parse().unwrap();
    let warp = windows.get_mut(WARP).unwrap().as_table_mut().unwrap();
    for (key, value) in entries {
        warp.insert((*key).to_owned(), value.clone());
    }
    source.insert(registry, toml::to_string(&windows).unwrap());
    source
}

/// A session where emote 1 brings a warp list from an NPC, whose close sends `NpcWindowClose`.
fn start(source: &cs_profile::MemorySource) -> (FrontRuntime, FrameLoop, crate::Recording) {
    let open = ClientMessage::Emote { action: 1 };
    let warps = ServerMessage::WarpList {
        token: 41,
        source: WarpSource::Npc,
        source_id: NPC,
        entries: vec![WarpEntry {
            id: 3,
            name: id("fixture.warp"),
            notice: Some(id("fixture.goal")),
            price: 8,
            zone: 14,
            min_level: 1,
        }],
    };
    let script = WorldScript::new(OWN)
        .on_send(open.clone(), [(0, warps.clone())])
        .on_send(open, [(0, warps)]);
    let (front, clock, recording) = movement_session_from(script, source, |_| {});
    (front, clock, recording)
}

fn open_warps(front: &mut FrontRuntime, clock: &mut FrameLoop) {
    front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
    clock.run(front);
    clock.run(front);
    assert!(visible(front, WARP));
}

/// Clicks the node at `path` under the warp list's root.
fn click(front: &mut FrontRuntime, clock: &mut FrameLoop, path: &[&str]) {
    let id = front.ui.windows.named_window(WARP).unwrap();
    let tree = &front.ui.windows.window(id).unwrap().tree;
    let node = tree.find(path).unwrap();
    let [l, t, r, b] = tree.node(node).unwrap().rect;
    let position = CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    };
    front.queue_input(InputEvent::CursorMoved(position));
    clock.run(front);
    for state in [ButtonState::Pressed, ButtonState::Released] {
        front.queue_input(InputEvent::MouseButton {
            button: MouseButton::Left,
            state,
            position,
            synthetic: false,
        });
        clock.run(front);
    }
    clock.run(front);
}

/// The requests other than the emotes that bring the list.
fn sent(recording: &crate::Recording) -> Vec<WorldRequest> {
    recording
        .requests()
        .into_iter()
        .map(|row| row.request)
        .filter(|request| !matches!(request, WorldRequest::World(ClientMessage::Emote { .. })))
        .collect()
}

fn closed() -> Vec<WorldRequest> {
    vec![WorldRequest::World(ClientMessage::NpcWindowClose {
        npc: NPC,
        window: NpcWindow::Warp,
        code: None,
        detail: None,
    })]
}

fn close_button() -> (&'static str, toml::Value) {
    ("close_button", "base_top/btn_x".into())
}

/// The requests a way of closing the list sends, and whether the list is still shown after it.
fn close_by(
    source: &cs_profile::MemorySource,
    close: impl FnOnce(&mut FrontRuntime, &mut FrameLoop),
) -> (Vec<WorldRequest>, bool) {
    let (mut front, mut clock, recording) = start(source);
    open_warps(&mut front, &mut clock);
    close(&mut front, &mut clock);
    (sent(&recording), visible(&front, WARP))
}

// LAY-040, INP-025 (Q-2471): a click on the close button closes the warp list and sends what Escape and its cancel
// send, nothing more.
#[test]
fn lay_040_q2471_warp_close_button_does_what_escape_does() {
    let source = source(&[close_button()]);
    let by_escape = close_by(&source, |front, clock| helper::tap(front, clock, KeyCode::Escape));
    let by_cancel = close_by(&source, |front, clock| click(front, clock, &["btn_cancel"]));
    let by_button = close_by(&source, |front, clock| {
        click(front, clock, &["base_top", "btn_x"])
    });
    assert_eq!(by_escape, (closed(), false));
    assert_eq!(by_cancel, (closed(), false));
    assert_eq!(by_button, (closed(), false));
}

// LAY-040 (Q-2471): without `close_button` the extra button does nothing, as before.
#[test]
fn lay_040_q2471_warp_without_close_button_ignores_the_extra_button() {
    let (sent, shown) = close_by(&source(&[]), |front, clock| {
        click(front, clock, &["base_top", "btn_x"])
    });
    assert!(sent.is_empty(), "{sent:?}");
    assert!(shown);
}

// LAY-040 (Q-2471): a `close_button` the layout lacks is warned once, however often the window shows, and the
// window behaves as without it.
#[test]
fn lay_040_q2471_warp_missing_close_button_warns_once() {
    let source = source(&[("close_button", "base_top/btn_gone".into())]);
    let (subscriber, log) = cs_platform::log::build_subscriber(&cs_platform::log::LogSettings {
        level: "warn".into(),
        console: false,
        ..cs_platform::log::LogSettings::default()
    })
    .unwrap();
    let (sent, shown) = tracing::subscriber::with_default(subscriber, || {
        let (mut front, mut clock, recording) = start(&source);
        open_warps(&mut front, &mut clock);
        click(&mut front, &mut clock, &["base_top", "btn_x"]);
        assert!(visible(&front, WARP));
        click(&mut front, &mut clock, &["btn_cancel"]);
        assert!(!visible(&front, WARP));
        open_warps(&mut front, &mut clock);
        click(&mut front, &mut clock, &["base_top", "btn_x"]);
        (sent(&recording), visible(&front, WARP))
    });
    log.flush().unwrap();
    let warned = log
        .recent_lines()
        .iter()
        .filter(|line| line.contains("close_button") && line.contains(WARP))
        .count();
    assert_eq!(warned, 1, "{:?}", log.recent_lines());
    // Only the cancel between the two opens sent anything.
    assert_eq!(sent, closed());
    assert!(shown);
}

// LAY-040 (Q-2471): a window that ignores Escape stays open on Escape but still closes through its close button,
// sending what its Escape would.
#[test]
fn lay_040_q2471_warp_ignoring_escape_closes_by_its_close_button() {
    let source = source(&[
        close_button(),
        ("styles", toml::Value::Array(vec!["ignores_escape".into()])),
    ]);
    let by_escape = close_by(&source, |front, clock| helper::tap(front, clock, KeyCode::Escape));
    assert_eq!(by_escape, (vec![], true));
    let by_button = close_by(&source, |front, clock| {
        click(front, clock, &["base_top", "btn_x"])
    });
    assert_eq!(by_button, (closed(), false));
}
