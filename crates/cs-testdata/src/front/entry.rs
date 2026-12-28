//! Synthetic entry layout for IME tests (T-UIS-04).

use cs_formats::layout::{
    Entry, FORMAT_VERSION, Font, HorizontalAlign, Layout, LayoutNode, NodeKind, Text, TextValue,
    VerticalAlign,
};

pub const SIZE: [u32; 2] = [660, 480];
pub const TITLE: &str = "Crescent Siege UI Test";
pub const FIELDS: [&str; 5] = ["single", "multi", "password", "digits", "limited"];

fn node(id: &str, rect: [i32; 4], kind: NodeKind) -> LayoutNode {
    LayoutNode {
        kind,
        id: id.into(),
        rect,
        drag: None,
        role: 0,
        tooltip: None,
        sounds: Default::default(),
        resident: Default::default(),
        hidden: false,
        children: Vec::new(),
    }
}

fn text(size: f32, colour: u32, value: Option<&str>) -> Text {
    Text {
        font: Font {
            role: "ui".into(),
            size,
            bold: false,
            italic: false,
        },
        colour,
        text: value.map(|value| TextValue::Literal(value.into())),
        line_spacing: 0,
        single_line: true,
        align: HorizontalAlign::Left,
        valign: VerticalAlign::Middle,
        shadow: false,
    }
}

/// One small window with representative entry modes, all using the regular UI font.
pub fn layout() -> Layout {
    let mut root = node("root", [0, 0, 660, 480], NodeKind::Window { styles: Vec::new() });
    root.children.push(node(
        "title",
        [28, 15, 630, 51],
        NodeKind::Text(text(19.0, 0xffed_f4ff, Some("Text entry and IME"))),
    ));
    for (id, label, top, height, right, max_bytes) in [
        ("single", "Single line", 78, 35, 632, 2048),
        ("multi", "Multi-line", 149, 85, 632, 2048),
        ("password", "Password", 270, 35, 632, 128),
        ("digits", "Digits only", 341, 35, 632, 32),
        ("limited", "6 UTF-8 bytes", 412, 35, 232, 6),
    ] {
        root.children.push(node(
            &format!("{id}_label"),
            [28, top - 22, 632, top],
            NodeKind::Text(text(10.0, 0xffa8_bcd1, Some(label))),
        ));
        root.children.push(node(
            id,
            [37, top + 2, right - 9, top + height - 2],
            NodeKind::Entry(Entry {
                text: text(13.0, 0xffed_f4ff, None),
                multi_line: id == "multi",
                password: id == "password",
                digits: id == "digits",
                auto_scroll: true,
                replace_on_first_key: false,
                max_bytes,
            }),
        ));
    }
    Layout {
        format: FORMAT_VERSION,
        design_size: SIZE,
        root,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use cs_formats::layout::{
        Rect,
        registry::{Window, WindowLayout},
    };
    use cs_ui::input::TextEvent::{
        CompositionCancel, CompositionCommit, CompositionStart, CompositionUpdate,
    };
    use cs_ui::{
        CursorShape, ImePurpose, NodeId, UiEvent, UiFrame, UiFrameTime, UiPlatform, UiRuntime,
        controls::{ControlSettings, ControlState, Controls},
        draw::{UiDrawList, UiTexture},
        input::{
            ButtonState, CursorPosition, InputEvent, InputSampler, KeyEvent, LogicalKey, Modifiers,
            MouseButton, NamedKey, TextEvent,
        },
        placement::UiScale,
        windows::{WindowId, WindowManager},
    };

    use super::*;
    use crate::front::fonts::tests as fonts;

    #[derive(Default)]
    struct Platform {
        enabled: Vec<bool>,
        purposes: Vec<ImePurpose>,
        cursor: Vec<Rect>,
        clipboard: String,
        clipboard_calls: usize,
        system_window: bool,
        unfocused: bool,
    }

    impl UiPlatform for Platform {
        fn window_focused(&self) -> bool {
            !self.unfocused
        }
        fn has_system_composition_window(&self) -> bool {
            self.system_window
        }
        fn set_ime_allowed(&mut self, allowed: bool) {
            self.enabled.push(allowed);
        }
        fn set_ime_purpose(&mut self, purpose: ImePurpose) {
            self.purposes.push(purpose);
        }
        fn set_ime_cursor_area(&mut self, rect: Rect) {
            self.cursor.push(rect);
        }
        fn clipboard_text(&mut self) -> Option<String> {
            self.clipboard_calls += 1;
            Some(self.clipboard.clone())
        }
        fn set_clipboard_text(&mut self, text: &str) {
            self.clipboard_calls += 1;
            self.clipboard = text.into();
        }
        fn set_cursor_shape(&mut self, _: CursorShape) {}
    }

    struct Script {
        ui: UiRuntime,
        id: WindowId,
        controls: Controls,
        platform: Platform,
        now: Duration,
    }

    impl Script {
        fn new() -> Self {
            let asset = "ui/test.cslayout";
            let window = Window {
                layout: Some(WindowLayout::Shared(asset.into())),
                place: Default::default(),
                centre_on: None,
                centre_halves: false,
                styles: Vec::new(),
                save_position: false,
                slide: None,
                template: false,
                close_button: None,
                form: Default::default(),
            };
            let mut windows = WindowManager::new(
                [("test".to_owned(), window)].into(),
                SIZE,
                UiScale::resolve(Some(1.0), 1.0),
            )
            .unwrap();
            windows.insert_layout(asset.into(), layout());
            let id = windows.create("test", 0).unwrap();
            windows.show(id, true);
            Self {
                ui: UiRuntime::new(windows, InputSampler::new(Duration::from_millis(500), 5)),
                id,
                controls: Controls::new(
                    fonts::engine(fonts::role(), Default::default()),
                    ControlSettings::default(),
                ),
                platform: Platform::default(),
                now: Duration::ZERO,
            }
        }

        fn node(&self, name: &str) -> NodeId {
            self.ui
                .windows
                .window(self.id)
                .unwrap()
                .tree
                .find([name])
                .unwrap()
        }

        fn value(&self, name: &str) -> &str {
            self.ui
                .windows
                .window(self.id)
                .unwrap()
                .tree
                .node(self.node(name))
                .unwrap()
                .text
                .as_deref()
                .unwrap_or_default()
        }

        fn frame(&mut self, elapsed: Duration, input: impl IntoIterator<Item = InputEvent>) -> UiFrame {
            self.now += elapsed;
            let time = UiFrameTime {
                now: self.now,
                elapsed,
            };
            self.ui.frame(time, input, &mut self.platform, &mut self.controls)
        }

        fn focus(&mut self, name: &str) {
            let node = self.node(name);
            let [x, y, _, _] = self
                .ui
                .windows
                .window(self.id)
                .unwrap()
                .tree
                .node(node)
                .unwrap()
                .rect;
            for state in [ButtonState::Pressed, ButtonState::Released] {
                self.frame(
                    Duration::ZERO,
                    [InputEvent::MouseButton {
                        button: MouseButton::Left,
                        state,
                        position: CursorPosition {
                            x: f64::from(x + 1),
                            y: f64::from(y + 1),
                        },
                        synthetic: false,
                    }],
                );
            }
            assert_eq!(
                self.ui.windows.window(self.id).unwrap().tree.focused_entry(),
                Some(node)
            );
        }

        fn key(&mut self, key: NamedKey) -> UiFrame {
            self.frame(Duration::ZERO, [key_event(LogicalKey::Named(key))])
        }

        fn shortcut(&mut self, letter: &str) {
            let mods = Modifiers {
                control: !cfg!(target_os = "macos"),
                logo: cfg!(target_os = "macos"),
                ..Modifiers::default()
            };
            self.frame(
                Duration::ZERO,
                [
                    InputEvent::Modifiers(mods),
                    key_event(LogicalKey::Character(letter.into())),
                    InputEvent::Modifiers(Modifiers::default()),
                ],
            );
        }

        fn text(&mut self, event: TextEvent) {
            self.frame(Duration::ZERO, [InputEvent::Text(event)]);
        }

        fn update(&mut self, text: &str, cursor: Option<(usize, usize)>) {
            self.text(CompositionUpdate {
                text: text.into(),
                cursor,
            });
        }

        fn draw(&mut self) -> UiDrawList {
            let mut list = UiDrawList::default();
            self.ui.draw(&mut self.controls, &mut list);
            list
        }
    }

    fn key_event(logical: LogicalKey) -> InputEvent {
        InputEvent::Key(KeyEvent {
            physical: cs_ui::input::PhysicalKey::Unidentified(None),
            logical,
            location: Default::default(),
            state: ButtonState::Pressed,
            repeat: false,
            synthetic: false,
        })
    }

    fn underline(list: &UiDrawList, top: f32, bottom: f32) -> bool {
        list.quads.iter().any(|quad| {
            let [l, t, r, b] = quad.rect;
            quad.texture == UiTexture::Solid && t >= top && b <= bottom && r - l > 1.0 && b - t == 1.0
        })
    }

    #[test]
    fn t_uis_04_hangul_japanese_cancel_and_focus() {
        let mut s = Script::new();
        s.focus("single");
        assert_eq!(s.platform.enabled, [true]);
        let original = *s.platform.cursor.last().unwrap();
        s.text(CompositionStart);
        for text in ["ㅎ", "하", "한"] {
            s.update(text, Some((text.len(), text.len())));
            assert_eq!(s.value("single"), "");
        }
        assert!(underline(&s.draw(), 78.0, 113.0));
        assert!(s.platform.cursor.last().unwrap()[0] > original[0]);
        s.update("", None); // Winit ends preedit immediately before the commit.
        s.text(CompositionCommit("한".into()));
        assert_eq!(s.value("single"), "한");

        s.focus("multi");
        s.text(CompositionStart);
        s.update("にほんご", Some((0, 3)));
        let left = *s.platform.cursor.last().unwrap();
        s.update("にほんご", Some((3, 12)));
        let right = *s.platform.cursor.last().unwrap();
        assert!(right[0] > left[0]);
        s.update("日本語", Some((0, 9)));
        s.text(CompositionCommit("日本語".into()));
        assert_eq!(s.value("multi"), "日本語");

        s.text(CompositionStart);
        s.update("日", None);
        s.text(CompositionCancel);
        assert!(!underline(&s.draw(), 149.0, 234.0));
        s.text(CompositionStart);
        s.update("日", Some((3, 3)));
        let escape = s.key(NamedKey::Escape);
        assert!(escape.unhandled_keyboard.is_empty());
        assert_eq!(s.value("multi"), "日本語");
        assert!(!underline(&s.draw(), 149.0, 234.0));

        s.text(CompositionStart);
        s.update("日", Some((3, 3)));
        s.focus("limited");
        s.text(CompositionCommit("日".into())); // Late commit from the old focus.
        assert_eq!(s.value("limited"), "");
        assert_eq!(s.value("multi"), "日本語");
        assert!(s.platform.enabled.ends_with(&[false, true]));

        s.text(CompositionStart);
        s.update("한글한", Some((9, 9)));
        assert_eq!(s.value("limited"), "");
        s.text(CompositionCommit("한글한".into()));
        assert_eq!(s.value("limited"), "한글");

        let limited = s.node("limited");
        s.ui.windows
            .window_mut(s.id)
            .unwrap()
            .tree
            .set_hidden(limited, true);
        s.frame(Duration::ZERO, []);
        assert_eq!(s.platform.enabled.last(), Some(&false));
        assert!(s.ui.windows.window(s.id).unwrap().tree.focused_entry().is_none());
    }

    #[test]
    fn t_uis_04_inline_setting_requires_system_composition() {
        let mut s = Script::new();
        s.controls.settings.ime_inline = false;
        s.focus("single");
        s.text(CompositionStart);
        s.update("日", Some((3, 3)));
        assert!(underline(&s.draw(), 78.0, 113.0));
        s.platform.system_window = true;
        s.frame(Duration::ZERO, []);
        assert!(!underline(&s.draw(), 78.0, 113.0));
        s.controls.settings.ime_inline = true;
        s.frame(Duration::ZERO, []);
        assert!(underline(&s.draw(), 78.0, 113.0));
        s.platform.unfocused = true;
        s.frame(Duration::ZERO, []);
        assert_eq!(s.platform.enabled.last(), Some(&false));
        assert!(!underline(&s.draw(), 78.0, 113.0));
    }

    #[test]
    fn t_uis_04_password_digits_clipboard_and_enter() {
        let mut s = Script::new();
        s.focus("single");
        s.text(TextEvent::Chars("ABC\t".into()));
        s.shortcut("a");
        let list = s.draw();
        assert!(
            list.quads
                .iter()
                .any(|quad| quad.texture == UiTexture::Solid && quad.colour == 0xafff_ffff)
        );
        assert!(
            list.quads
                .iter()
                .any(|quad| matches!(quad.texture, UiTexture::GlyphAtlas(_)) && quad.colour == 0xff00_0000)
        );
        s.shortcut("c");
        assert_eq!(s.platform.clipboard, "ABC");
        s.shortcut("x");
        assert_eq!(s.value("single"), "");
        s.shortcut("v");
        assert_eq!(s.value("single"), "ABC");
        assert_eq!(
            s.key(NamedKey::Enter).events,
            [UiEvent::Submit {
                node: s.node("single")
            }]
        );

        s.focus("multi");
        s.text(TextEvent::Chars("A\t".into()));
        s.key(NamedKey::Tab);
        s.key(NamedKey::Enter);
        s.text(TextEvent::Chars("B".into()));
        assert_eq!(s.value("multi"), "A\nB");

        s.focus("password");
        assert_eq!(s.platform.enabled.last(), Some(&false));
        assert_eq!(s.platform.purposes.last(), Some(&ImePurpose::Password));
        s.text(CompositionStart);
        s.update("한", Some((3, 3)));
        s.text(CompositionCommit("한".into()));
        s.text(TextEvent::Chars("é한".into()));
        assert_eq!(s.value("password"), "é한");
        let calls = s.platform.clipboard_calls;
        s.platform.clipboard = "pássword".into();
        s.shortcut("a");
        for shortcut in ["c", "x"] {
            s.shortcut(shortcut);
            assert_eq!(s.platform.clipboard_calls, calls);
            assert_eq!(s.platform.clipboard, "pássword");
            assert_eq!(s.value("password"), "é한");
        }
        s.shortcut("v");
        assert_eq!(s.platform.clipboard_calls, calls + 1);
        assert_eq!(s.value("password"), "pássword");

        s.focus("digits");
        assert_eq!(s.platform.purposes.last(), Some(&ImePurpose::Normal));
        assert_eq!(s.platform.enabled.last(), Some(&false));
        s.text(CompositionCommit("21".into()));
        s.text(TextEvent::Chars("a4３²2".into()));
        assert_eq!(s.value("digits"), "42");
    }

    #[test]
    fn t_uis_04_grapheme_limits_replace_and_scroll() {
        let mut s = Script::new();
        s.focus("limited");
        s.text(TextEvent::Chars("A👩‍🔬B".into()));
        assert_eq!(s.value("limited"), "A");
        s.text(TextEvent::Chars("\u{0301}".into()));
        assert_eq!(s.value("limited"), "Á");
        s.shortcut("a");
        s.platform.clipboard = "x\t\u{0001}한글".into();
        s.shortcut("v");
        assert_eq!(s.value("limited"), "x한");

        let node = s.node("single");
        let tree = &mut s.ui.windows.window_mut(s.id).unwrap().tree;
        let entry = tree.node_mut(node).unwrap();
        let NodeKind::Entry(spec) = &mut entry.kind else {
            unreachable!()
        };
        spec.replace_on_first_key = true;
        let ControlState::Entry(state) = &mut entry.control else {
            unreachable!()
        };
        state.set_max_graphemes(Some(200));
        entry.text = Some("ABC".into());
        s.focus("single");
        let home = *s.platform.cursor.last().unwrap();
        s.text(TextEvent::Chars("A".repeat(300)));
        assert_eq!(s.value("single"), "A".repeat(200));
        let end = *s.platform.cursor.last().unwrap();
        let rect = s.ui.windows.window(s.id).unwrap().tree.node(node).unwrap().rect;
        assert_eq!(end[2], rect[2]);
        s.key(NamedKey::Home);
        assert_eq!(*s.platform.cursor.last().unwrap(), home);
        assert!(
            s.draw()
                .quads
                .iter()
                .any(|quad| quad.rect == home.map(|p| p as f32))
        );
        s.frame(Duration::from_millis(450), []);
        assert!(
            !s.draw()
                .quads
                .iter()
                .any(|quad| quad.rect == home.map(|p| p as f32))
        );
    }
}
