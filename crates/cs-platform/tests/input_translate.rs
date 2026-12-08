//! Event translation from `winit` to CS input events (PLAT-012, PLAT-020, PLAT-021, PLAT-022),
//! without a window. Automated part of T-PLAT-02 (held keys on focus loss) and T-PLAT-03
//! (physical keys, text stream, IME states).

use cs_platform::input::translate::{RawKey, map_mouse_button, typed_text};
use cs_platform::input::{
    ButtonState, InputEvent, InputTranslator, KeyCode, KeyEvent, KeyLocation, LogicalKey, Modifiers,
    MouseButton, NamedKey, PhysicalKey, TextEvent, map_logical_key, map_physical_key,
};
use winit::dpi::PhysicalPosition;
use winit::event::{ElementState, Ime, MouseScrollDelta};
use winit::keyboard::{self as wk, ModifiersState, NativeKeyCode};

fn press<'a>(code: wk::KeyCode, logical: &'a wk::Key, text: Option<&'a str>) -> RawKey<'a> {
    RawKey {
        physical: wk::PhysicalKey::Code(code),
        logical,
        location: wk::KeyLocation::Standard,
        text,
        state: ElementState::Pressed,
        repeat: false,
        synthetic: false,
    }
}

fn release<'a>(code: wk::KeyCode, logical: &'a wk::Key) -> RawKey<'a> {
    RawKey {
        state: ElementState::Released,
        text: None,
        ..press(code, logical, None)
    }
}

fn chars(s: &str) -> wk::Key {
    wk::Key::Character(s.into())
}

fn run(f: impl FnOnce(&mut InputTranslator, &mut Vec<InputEvent>)) -> Vec<InputEvent> {
    let mut t = InputTranslator::default();
    let mut out = Vec::new();
    f(&mut t, &mut out);
    out
}

#[test]
fn t_plat_03_physical_key_is_layout_independent() {
    // German layout: the key in the US "Y" position types "z". Bindings see KeyY either way.
    let z = chars("z");
    let out = run(|t, out| t.key(press(wk::KeyCode::KeyY, &z, Some("z")), out));
    assert_eq!(
        out,
        vec![
            InputEvent::Key(KeyEvent {
                physical: PhysicalKey::Code(KeyCode::KeyY),
                logical: LogicalKey::Character("z".into()),
                location: KeyLocation::Standard,
                state: ButtonState::Pressed,
                repeat: false,
                synthetic: false,
            }),
            InputEvent::Text(TextEvent::Chars("z".into())),
        ]
    );
}

#[test]
fn t_plat_03_french_layout_digit_row() {
    // French AZERTY: the "1" position types "&" without Shift; the binding is still Digit1.
    let amp = chars("&");
    let out = run(|t, out| t.key(press(wk::KeyCode::Digit1, &amp, Some("&")), out));
    assert!(matches!(
        &out[0],
        InputEvent::Key(KeyEvent { physical: PhysicalKey::Code(KeyCode::Digit1), logical: LogicalKey::Character(c), .. }) if c == "&"
    ));
    assert_eq!(out[1], InputEvent::Text(TextEvent::Chars("&".into())));
}

#[test]
fn control_characters_are_not_text() {
    let enter = wk::Key::Named(wk::NamedKey::Enter);
    let backspace = wk::Key::Named(wk::NamedKey::Backspace);
    let c = chars("c");
    let out = run(|t, out| {
        t.key(press(wk::KeyCode::Enter, &enter, Some("\r")), out);
        t.key(press(wk::KeyCode::Backspace, &backspace, Some("\u{8}")), out);
        // Ctrl+C on Windows types U+0003.
        t.key(press(wk::KeyCode::KeyC, &c, Some("\u{3}")), out);
    });
    assert_eq!(out.len(), 3, "{out:?}");
    assert!(out.iter().all(|e| matches!(e, InputEvent::Key(_))));
    assert_eq!(typed_text("a\tb\u{7f}c"), "abc");
}

#[test]
fn key_release_matches_press_and_duplicates_are_dropped() {
    let w = chars("w");
    let out = run(|t, out| {
        t.key(press(wk::KeyCode::KeyW, &w, Some("w")), out);
        t.key(release(wk::KeyCode::KeyW, &w), out);
        t.key(release(wk::KeyCode::KeyW, &w), out);
        assert!(t.held_keys().is_empty());
    });
    let keys: Vec<_> = out
        .iter()
        .filter_map(|e| match e {
            InputEvent::Key(k) => Some(k.state),
            _ => None,
        })
        .collect();
    assert_eq!(keys, vec![ButtonState::Pressed, ButtonState::Released]);
}

#[test]
fn repeat_is_flagged() {
    let a = chars("a");
    let out = run(|t, out| {
        t.key(press(wk::KeyCode::KeyA, &a, Some("a")), out);
        t.key(
            RawKey {
                repeat: true,
                ..press(wk::KeyCode::KeyA, &a, Some("a"))
            },
            out,
        );
    });
    assert!(matches!(&out[2], InputEvent::Key(k) if k.repeat));
    assert_eq!(out[3], InputEvent::Text(TextEvent::Chars("a".into())));
}

#[test]
fn synthetic_press_on_focus_gain_types_nothing_and_duplicate_press_is_repeat() {
    let w = chars("w");
    let out = run(|t, out| {
        t.key(
            RawKey {
                synthetic: true,
                ..press(wk::KeyCode::KeyW, &w, Some("w"))
            },
            out,
        );
        t.key(press(wk::KeyCode::KeyW, &w, Some("w")), out);
    });
    assert!(matches!(&out[0], InputEvent::Key(k) if k.synthetic && !k.repeat));
    assert!(matches!(&out[1], InputEvent::Key(k) if !k.synthetic && k.repeat));
    assert_eq!(out[2], InputEvent::Text(TextEvent::Chars("w".into())));
    assert_eq!(out.len(), 3);
}

#[test]
fn t_plat_02_focus_loss_releases_held_keys_and_buttons() {
    let w = chars("w");
    let shift = wk::Key::Named(wk::NamedKey::Shift);
    let mut t = InputTranslator::default();
    let mut out = Vec::new();
    t.key(press(wk::KeyCode::KeyW, &w, Some("w")), &mut out);
    t.key(
        RawKey {
            location: wk::KeyLocation::Left,
            ..press(wk::KeyCode::ShiftLeft, &shift, None)
        },
        &mut out,
    );
    t.modifiers(ModifiersState::SHIFT, &mut out);
    t.cursor_moved(PhysicalPosition::new(10.0, 20.0), &mut out);
    t.mouse_button(winit::event::MouseButton::Right, ElementState::Pressed, &mut out);
    out.clear();

    t.focus(false, &mut out);
    assert!(t.held_keys().is_empty());
    assert!(t.held_buttons().is_empty());
    assert!(!t.is_focused());

    let released_keys: Vec<_> = out
        .iter()
        .filter_map(|e| match e {
            InputEvent::Key(k) => {
                assert_eq!(k.state, ButtonState::Released);
                assert!(k.synthetic);
                Some(k.physical)
            }
            _ => None,
        })
        .collect();
    assert_eq!(released_keys.len(), 2);
    assert!(released_keys.contains(&PhysicalKey::Code(KeyCode::KeyW)));
    assert!(released_keys.contains(&PhysicalKey::Code(KeyCode::ShiftLeft)));
    assert!(out.contains(&InputEvent::MouseButton {
        button: MouseButton::Right,
        state: ButtonState::Released,
        position: cs_platform::input::CursorPosition { x: 10.0, y: 20.0 },
        synthetic: true,
    }));
    assert!(out.contains(&InputEvent::Modifiers(Modifiers::default())));

    // The OS's own (late) release after focus loss must not produce a second release.
    out.clear();
    t.key(release(wk::KeyCode::KeyW, &w), &mut out);
    t.mouse_button(winit::event::MouseButton::Right, ElementState::Released, &mut out);
    assert!(out.is_empty(), "{out:?}");
}

#[test]
fn raw_motion_only_with_focus() {
    let mut t = InputTranslator::default();
    let mut out = Vec::new();
    t.raw_motion(3.0, -2.0, &mut out);
    assert_eq!(out, vec![InputEvent::RawMotion { dx: 3.0, dy: -2.0 }]);
    out.clear();
    t.focus(false, &mut out);
    out.clear();
    t.raw_motion(3.0, -2.0, &mut out);
    t.raw_motion(f64::NAN, 1.0, &mut out);
    assert!(out.is_empty());
    t.focus(true, &mut out);
    t.raw_motion(1.0, 1.0, &mut out);
    assert_eq!(out, vec![InputEvent::RawMotion { dx: 1.0, dy: 1.0 }]);
}

#[test]
fn mouse_buttons_carry_cursor_position() {
    let out = run(|t, out| {
        t.cursor_moved(PhysicalPosition::new(100.5, 7.0), out);
        t.mouse_button(winit::event::MouseButton::Left, ElementState::Pressed, out);
        t.mouse_button(winit::event::MouseButton::Left, ElementState::Released, out);
    });
    let pos = cs_platform::input::CursorPosition { x: 100.5, y: 7.0 };
    assert_eq!(
        out,
        vec![
            InputEvent::CursorMoved(pos),
            InputEvent::MouseButton {
                button: MouseButton::Left,
                state: ButtonState::Pressed,
                position: pos,
                synthetic: false
            },
            InputEvent::MouseButton {
                button: MouseButton::Left,
                state: ButtonState::Released,
                position: pos,
                synthetic: false
            },
        ]
    );
    assert_eq!(
        map_mouse_button(winit::event::MouseButton::Other(9)),
        MouseButton::Other(9)
    );
    assert_eq!(
        map_mouse_button(winit::event::MouseButton::Back),
        MouseButton::Back
    );
}

#[test]
fn t_plat_03_ime_compose_and_commit() {
    // The sequence winit documents for a Chinese pinyin IME.
    let out = run(|t, out| {
        t.ime(&Ime::Enabled, out);
        t.ime(&Ime::Preedit("a".into(), Some((1, 1))), out);
        t.ime(&Ime::Preedit("a b".into(), Some((3, 3))), out);
        t.ime(&Ime::Preedit("啊b".into(), Some((3, 3))), out);
        assert!(t.is_composing());
        t.ime(&Ime::Preedit(String::new(), None), out);
        t.ime(&Ime::Commit("啊不".into()), out);
        assert!(!t.is_composing());
    });
    assert_eq!(
        out,
        vec![
            InputEvent::Text(TextEvent::CompositionStart),
            InputEvent::Text(TextEvent::CompositionUpdate {
                text: "a".into(),
                cursor: Some((1, 1))
            }),
            InputEvent::Text(TextEvent::CompositionUpdate {
                text: "a b".into(),
                cursor: Some((3, 3))
            }),
            InputEvent::Text(TextEvent::CompositionUpdate {
                text: "啊b".into(),
                cursor: Some((3, 3))
            }),
            InputEvent::Text(TextEvent::CompositionUpdate {
                text: String::new(),
                cursor: None
            }),
            InputEvent::Text(TextEvent::CompositionCommit("啊不".into())),
        ]
    );
}

#[test]
fn t_plat_03_ime_cancel() {
    // Cleared preedit without a commit, then another event: cancel.
    let a = chars("a");
    let out = run(|t, out| {
        t.ime(&Ime::Preedit("ㅎ".into(), Some((3, 3))), out);
        t.ime(&Ime::Preedit(String::new(), None), out);
        t.key(press(wk::KeyCode::KeyA, &a, Some("a")), out);
    });
    assert_eq!(out[0], InputEvent::Text(TextEvent::CompositionStart));
    assert_eq!(out[3], InputEvent::Text(TextEvent::CompositionCancel));
    assert!(matches!(out[4], InputEvent::Key(_)));
    assert_eq!(out[5], InputEvent::Text(TextEvent::Chars("a".into())));

    // Cleared preedit, then the end of the event batch: cancel on flush.
    let out = run(|t, out| {
        t.ime(&Ime::Preedit("か".into(), None), out);
        t.ime(&Ime::Preedit(String::new(), None), out);
        t.flush(out);
        t.flush(out);
    });
    assert_eq!(out.last(), Some(&InputEvent::Text(TextEvent::CompositionCancel)));
    assert_eq!(out.len(), 4);

    // IME switched off mid-composition: cancel.
    let out = run(|t, out| {
        t.ime(&Ime::Preedit("か".into(), None), out);
        t.ime(&Ime::Disabled, out);
    });
    assert_eq!(out.last(), Some(&InputEvent::Text(TextEvent::CompositionCancel)));

    // Focus lost mid-composition: cancel.
    let out = run(|t, out| {
        t.ime(&Ime::Preedit("か".into(), None), out);
        t.focus(false, out);
    });
    assert_eq!(out.last(), Some(&InputEvent::Text(TextEvent::CompositionCancel)));
}

#[test]
fn t_plat_03_ime_direct_commit_and_no_double_text_while_composing() {
    let a = chars("a");
    let out = run(|t, out| {
        t.ime(&Ime::Commit("x".into()), out);
        t.ime(&Ime::Preedit("ka".into(), Some((2, 2))), out);
        // A key event during composition must not leak its text into the field.
        t.key(press(wk::KeyCode::KeyA, &a, Some("a")), out);
    });
    assert_eq!(out[0], InputEvent::Text(TextEvent::CompositionCommit("x".into())));
    assert!(
        !out.iter()
            .any(|e| matches!(e, InputEvent::Text(TextEvent::Chars(_))))
    );
}

#[test]
fn ime_cursor_from_os_is_checked() {
    let out = run(|t, out| {
        // Byte 1 is inside the 3-byte "啊": not a valid cursor.
        t.ime(&Ime::Preedit("啊".into(), Some((1, 1))), out);
        t.ime(&Ime::Preedit("啊".into(), Some((0, 99))), out);
        t.ime(&Ime::Preedit("啊".into(), Some((3, 0))), out);
        t.ime(&Ime::Preedit("啊".into(), Some((0, 3))), out);
    });
    let cursors: Vec<_> = out
        .iter()
        .filter_map(|e| match e {
            InputEvent::Text(TextEvent::CompositionUpdate { cursor, .. }) => Some(*cursor),
            _ => None,
        })
        .collect();
    assert_eq!(cursors, vec![None, None, None, Some((0, 3))]);
}

#[test]
fn modifiers_are_reported_on_change_only() {
    let out = run(|t, out| {
        t.modifiers(ModifiersState::CONTROL, out);
        t.modifiers(ModifiersState::CONTROL, out);
        t.modifiers(ModifiersState::empty(), out);
    });
    assert_eq!(
        out,
        vec![
            InputEvent::Modifiers(Modifiers {
                control: true,
                ..Modifiers::default()
            }),
            InputEvent::Modifiers(Modifiers::default()),
        ]
    );
}

#[test]
fn key_mapping_functions() {
    assert_eq!(
        map_physical_key(wk::PhysicalKey::Code(wk::KeyCode::NumpadEnter)),
        PhysicalKey::Code(KeyCode::NumpadEnter)
    );
    assert_eq!(
        map_physical_key(wk::PhysicalKey::Unidentified(NativeKeyCode::Xkb(0x1234))),
        PhysicalKey::Unidentified(Some(0x1234))
    );
    assert_eq!(
        map_physical_key(wk::PhysicalKey::Unidentified(NativeKeyCode::Unidentified)),
        PhysicalKey::Unidentified(None)
    );
    assert_eq!(
        map_logical_key(&wk::Key::Named(wk::NamedKey::ArrowLeft)),
        LogicalKey::Named(NamedKey::ArrowLeft)
    );
    // Keys this layer does not name.
    assert_eq!(
        map_logical_key(&wk::Key::Named(wk::NamedKey::TVPower)),
        LogicalKey::Unidentified
    );
    assert_eq!(
        map_logical_key(&wk::Key::Dead(Some('^'))),
        LogicalKey::Dead(Some('^'))
    );
    // Names round-trip for configuration files.
    for code in KeyCode::ALL {
        assert_eq!(KeyCode::from_name(code.name()), Some(*code));
    }
    assert_eq!(KeyCode::from_name("NoSuchKey"), None);
    assert_eq!(KeyCode::KeyA.name(), "KeyA");
}

#[test]
fn every_winit_key_code_maps_by_name() {
    // The mirror enum keeps winit's names, so each mapped code has the same Debug name.
    for code in KeyCode::ALL {
        let name = code.name();
        assert_eq!(format!("{code:?}"), name);
    }
    assert!(KeyCode::ALL.len() > 190);
}

#[test]
fn wheel_events_are_normalised_and_zero_is_dropped() {
    let out = run(|t, out| {
        t.wheel(MouseScrollDelta::LineDelta(0.0, 1.0), out);
        t.wheel(MouseScrollDelta::LineDelta(0.0, 0.0), out);
    });
    assert_eq!(out.len(), 1);
}

#[test]
fn window_event_dispatch_ignores_non_input() {
    let mut t = InputTranslator::default();
    let mut out = Vec::new();
    assert!(!t.window_event(&winit::event::WindowEvent::CloseRequested, &mut out));
    assert!(t.window_event(&winit::event::WindowEvent::Focused(false), &mut out));
    assert!(!t.is_focused());
    assert!(t.window_event(&winit::event::WindowEvent::Ime(Ime::Enabled), &mut out));
    assert!(out.is_empty());
}
