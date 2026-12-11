//! Turn session gestures into the same events as the window backend.

use std::collections::BTreeMap;

use cs_engine::assets::Result;
use cs_platform::input::{
    ButtonState, CursorPosition, InputEvent, KeyCode, KeyEvent, KeyLocation, LogicalKey, MouseButton,
    NamedKey, PhysicalKey, TextEvent, WheelSource, WheelSteps,
};
use cs_ui::windows::WindowManager;

use super::model::{Action, DragButton, pointer_ticks};

/// A key's event from its name, with the logical key it gives on the default (US) layout with no modifier held. A
/// W3C `code` name such as `KeyQ`, `Digit1` or `ShiftLeft` gives its physical key and that logical key, as a keyboard
/// would (REF-018, Q-1708).
pub(in crate::capture) fn key(name: &str) -> Result<KeyEvent> {
    let name = match name {
        "Return" => "Enter",
        "Esc" | "ESC" => "Escape",
        "UP" | "Up" => "ArrowUp",
        "DOWN" | "Down" => "ArrowDown",
        "LEFT" | "Left" => "ArrowLeft",
        "RIGHT" | "Right" => "ArrowRight",
        "SPACE" => "Space",
        "Shift" => "ShiftLeft",
        "Control" | "Ctrl" => "ControlLeft",
        "Alt" => "AltLeft",
        _ => name,
    };
    let code = KeyCode::ALL
        .iter()
        .copied()
        .find(|key| key.name().eq_ignore_ascii_case(name))
        .or_else(|| match name.as_bytes() {
            [b] if b.is_ascii_alphabetic() => {
                KeyCode::from_name(&format!("Key{}", b.to_ascii_uppercase() as char))
            }
            [b] if b.is_ascii_digit() => KeyCode::from_name(&format!("Digit{}", *b as char)),
            _ => None,
        });
    let logical_name = match name {
        "ShiftLeft" | "ShiftRight" => "Shift",
        "ControlLeft" | "ControlRight" => "Control",
        "AltLeft" | "AltRight" => "Alt",
        "SuperLeft" | "SuperRight" => "Super",
        "NumpadEnter" => "Enter",
        _ => name,
    };
    let logical = NamedKey::ALL
        .iter()
        .copied()
        .find(|key| key.name().eq_ignore_ascii_case(logical_name))
        .map(LogicalKey::Named)
        .or_else(|| match (name.strip_prefix("Key"), name.strip_prefix("Digit")) {
            (Some(letter), _) if code.is_some() => Some(LogicalKey::Character(letter.to_ascii_lowercase())),
            (_, Some(digit)) if code.is_some() => Some(LogicalKey::Character(digit.into())),
            _ => code
                .and_then(default_character)
                .map(Into::into)
                .map(LogicalKey::Character)
                .or_else(|| {
                    (name.chars().count() == 1 && !name.chars().any(char::is_control))
                        .then(|| LogicalKey::Character(name.into()))
                }),
        });
    if logical.is_none() && code.is_none() {
        return Err(format!("unknown session key {name:?}").into());
    }
    Ok(KeyEvent {
        physical: code.map_or(PhysicalKey::Unidentified(None), PhysicalKey::Code),
        logical: logical.unwrap_or(LogicalKey::Unidentified),
        location: if name.starts_with("Numpad") {
            KeyLocation::Numpad
        } else if name.ends_with("Left") && NamedKey::from_name(name).is_none() {
            KeyLocation::Left
        } else if name.ends_with("Right") && NamedKey::from_name(name).is_none() {
            KeyLocation::Right
        } else {
            KeyLocation::Standard
        },
        state: ButtonState::Pressed,
        repeat: false,
        synthetic: false,
    })
}

/// The character a punctuation or keypad key types on the default (US) layout, keypad digits with Num Lock on.
fn default_character(code: KeyCode) -> Option<&'static str> {
    use KeyCode as K;
    Some(match code {
        K::Backquote => "`",
        K::Minus | K::NumpadSubtract => "-",
        K::Equal | K::NumpadEqual => "=",
        K::BracketLeft => "[",
        K::BracketRight => "]",
        K::Backslash => "\\",
        K::Semicolon => ";",
        K::Quote => "'",
        K::Comma | K::NumpadComma => ",",
        K::Period | K::NumpadDecimal => ".",
        K::Slash | K::NumpadDivide => "/",
        K::NumpadAdd => "+",
        K::NumpadMultiply | K::NumpadStar => "*",
        K::Numpad0 => "0",
        K::Numpad1 => "1",
        K::Numpad2 => "2",
        K::Numpad3 => "3",
        K::Numpad4 => "4",
        K::Numpad5 => "5",
        K::Numpad6 => "6",
        K::Numpad7 => "7",
        K::Numpad8 => "8",
        K::Numpad9 => "9",
        _ => return None,
    })
}

pub(super) fn control_name(name: &str) -> Result<(&str, &str)> {
    let (window, id) = name.split_once('.').ok_or("control needs a window and ID")?;
    if window.is_empty() || id.split('/').any(str::is_empty) || name.chars().any(char::is_whitespace) {
        return Err(format!("invalid session control {name:?}").into());
    }
    Ok((window, id))
}

fn position(windows: &WindowManager, name: &str) -> Result<CursorPosition> {
    let (window, path) = control_name(name)?;
    let window = windows
        .visible()
        .find_map(|(_, candidate)| {
            (candidate.name() == window
                && candidate
                    .tree
                    .root()
                    .is_none_or(|root| candidate.tree.is_visible(root)))
            .then_some(candidate)
        })
        .ok_or_else(|| format!("window {window:?} is closed for control {name:?}"))?;
    let tree = &window.tree;
    let node = tree
        .find(path.split('/'))
        .filter(|&id| tree.is_visible(id))
        .and_then(|id| tree.node(id));
    if let Some(node) = node {
        return centre(name, node.rect);
    }
    // Registry recordings can name a leaf by ID when it is unique in the visible layout.
    let mut candidates = tree
        .visible_nodes()
        .filter(|(_, node)| node.control_id.eq_ignore_ascii_case(path));
    let (_, node) = candidates
        .next()
        .ok_or_else(|| format!("control {name:?} has no visible layout node"))?;
    if candidates.next().is_some() {
        return Err(format!("control {name:?} is ambiguous; use its layout path").into());
    }
    centre(name, node.rect)
}

pub(super) fn centre(name: &str, [x, y, right, bottom]: [i32; 4]) -> Result<CursorPosition> {
    let [width, height] = super::model::VIEWPORT;
    let result = point(x.midpoint(right), y.midpoint(bottom));
    if right <= x
        || bottom <= y
        || !(0.0..f64::from(width)).contains(&result.x)
        || !(0.0..f64::from(height)).contains(&result.y)
    {
        return Err(format!("control {name:?} has no centre in the viewport").into());
    }
    Ok(result)
}

fn point(x: i32, y: i32) -> CursorPosition {
    super::super::replay::cursor([x, y])
}

#[derive(Default)]
pub(super) struct Gestures {
    pending: BTreeMap<u64, Vec<Scheduled>>,
}

enum Scheduled {
    Event(InputEvent),
    Drag(Drag),
}

struct Drag {
    from: CursorPosition,
    to: CursorPosition,
    button: MouseButton,
    duration: u64,
    elapsed: u64,
}

impl Drag {
    fn position(&self, elapsed: u64) -> CursorPosition {
        let fraction = elapsed as f64 / self.duration as f64;
        CursorPosition {
            x: self.from.x + (self.to.x - self.from.x) * fraction,
            y: self.from.y + (self.to.y - self.from.y) * fraction,
        }
    }
}

impl Gestures {
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    pub fn take(&mut self, tick: u64) -> Vec<InputEvent> {
        let mut events = Vec::new();
        for scheduled in self.pending.remove(&tick).into_iter().flatten() {
            match scheduled {
                Scheduled::Event(event) => events.push(event),
                Scheduled::Drag(mut drag) => {
                    let from = drag.position(drag.elapsed);
                    drag.elapsed += 1;
                    let to = drag.position(drag.elapsed);
                    events.push(InputEvent::CursorMoved(to));
                    if drag.button == MouseButton::Right {
                        events.push(InputEvent::RawMotion {
                            dx: to.x - from.x,
                            dy: to.y - from.y,
                        });
                    }
                    // The camera samples held state for the whole tick. Release after the final delta.
                    let next = if drag.elapsed == drag.duration {
                        Scheduled::Event(button(drag.button, ButtonState::Released, to))
                    } else {
                        Scheduled::Drag(drag)
                    };
                    self.pending.entry(tick + 1).or_default().push(next);
                }
            }
        }
        events
    }

    pub fn schedule(
        &mut self,
        action: &Action,
        windows: &WindowManager,
        entity_point: impl Fn(&str) -> Result<CursorPosition>,
        tick: u64,
        rate: f64,
    ) -> Result<()> {
        use ButtonState::{Pressed, Released};
        let mut emit = |offset, event| {
            self.pending
                .entry(tick + offset)
                .or_default()
                .push(Scheduled::Event(event));
        };
        let resolve = |x, y, control: &Option<String>, entity: &Option<String>| {
            if let Some(name) = entity {
                entity_point(name)
            } else if let Some(name) = control {
                position(windows, name)
            } else {
                Ok(point(x, y))
            }
        };
        match action {
            Action::Click {
                x,
                y,
                control,
                entity,
                hold,
            }
            | Action::Dclick {
                x,
                y,
                control,
                entity,
                hold,
            }
            | Action::Rclick {
                x,
                y,
                control,
                entity,
                hold,
            } => {
                let position = resolve(*x, *y, control, entity)?;
                let hold = pointer_ticks(*hold, rate).ok_or("invalid click hold")?;
                let mouse = if matches!(action, Action::Rclick { .. }) {
                    MouseButton::Right
                } else {
                    MouseButton::Left
                };
                emit(0, InputEvent::CursorMoved(position));
                emit(0, button(mouse, Pressed, position));
                emit(hold, button(mouse, Released, position));
                if matches!(action, Action::Dclick { .. }) {
                    emit(hold + 1, button(mouse, Pressed, position));
                    emit(2 * hold + 1, button(mouse, Released, position));
                }
            }
            Action::Move { x, y } => emit(0, InputEvent::CursorMoved(point(*x, *y))),
            Action::Wheel { x, y, clicks } => {
                emit(0, InputEvent::CursorMoved(point(*x, *y)));
                emit(
                    0,
                    InputEvent::Wheel(WheelSteps {
                        x: 0.0,
                        y: *clicks as f32,
                        source: WheelSource::Lines,
                    }),
                );
            }
            Action::Drag {
                x1,
                y1,
                x2,
                y2,
                control,
                target,
                from_entity,
                to_entity,
                button: mouse,
                duration,
            } => {
                let drag = Drag {
                    from: resolve(*x1, *y1, control, from_entity)?,
                    to: resolve(*x2, *y2, target, to_entity)?,
                    button: match mouse.unwrap_or_default() {
                        DragButton::Left => MouseButton::Left,
                        DragButton::Right => MouseButton::Right,
                    },
                    duration: pointer_ticks(*duration, rate).ok_or("invalid drag duration")?,
                    elapsed: 0,
                };
                emit(0, InputEvent::CursorMoved(drag.from));
                emit(0, button(drag.button, Pressed, drag.from));
                self.pending
                    .entry(tick + 1)
                    .or_default()
                    .push(Scheduled::Drag(drag));
            }
            Action::Key { name, hold } => {
                let press = key(name)?;
                let release = KeyEvent {
                    state: Released,
                    ..press.clone()
                };
                emit(0, InputEvent::Key(press));
                emit((hold * rate).round().max(1.0) as u64, InputEvent::Key(release));
            }
            Action::Type { text } => emit(0, InputEvent::Text(TextEvent::Chars(text.clone()))),
            Action::Wait {} | Action::Mark { .. } => {}
        }
        Ok(())
    }
}

pub(super) fn button(button: MouseButton, state: ButtonState, position: CursorPosition) -> InputEvent {
    InputEvent::MouseButton {
        button,
        state,
        position,
        synthetic: false,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use cs_engine::{clock::FrameTime, scene::camera::Camera};
    use cs_formats::layout::{self, registry};
    use cs_platform::window::PixelSize;
    use cs_profile::{
        Profile, ProfileSource,
        engine::{engine_tables, profile_schema},
    };
    use cs_ui::{input::InputSampler, placement::UiScale};
    use cs_world::{
        collision::Hit,
        movement::{MovementWorld, Vec2, Vec3},
    };

    use crate::{
        input::routing::{RoutedInput, WorldMouse},
        world::camera::{Anchor, FollowCamera},
    };

    use super::*;

    const RATE: f64 = 20.0;

    #[test]
    fn t_ref_03_clicks_hold_each_press_for_the_requested_ticks() {
        let windows = WindowManager::new(
            registry::read(b"").unwrap(),
            super::super::model::VIEWPORT,
            UiScale::default(),
        )
        .unwrap();
        for (action, mouse, transitions) in [
            (
                "click",
                MouseButton::Left,
                vec![(0, ButtonState::Pressed), (4, ButtonState::Released)],
            ),
            (
                "rclick",
                MouseButton::Right,
                vec![(0, ButtonState::Pressed), (4, ButtonState::Released)],
            ),
            (
                "dclick",
                MouseButton::Left,
                vec![
                    (0, ButtonState::Pressed),
                    (4, ButtonState::Released),
                    (5, ButtonState::Pressed),
                    (9, ButtonState::Released),
                ],
            ),
        ] {
            let step: super::super::model::Step =
                toml::from_str(&format!("t = 0\naction = '{action}'\nx = 10\ny = 10\nhold = 0.2")).unwrap();
            let mut gestures = Gestures::default();
            gestures
                .schedule(
                    &step.action,
                    &windows,
                    |_| unreachable!("coordinate click"),
                    0,
                    RATE,
                )
                .unwrap();
            let actual = (0..=9)
                .flat_map(|tick| {
                    gestures.take(tick).into_iter().filter_map(move |event| {
                        let InputEvent::MouseButton { button, state, .. } = event else {
                            return None;
                        };
                        assert_eq!(mouse, button);
                        Some((tick, state))
                    })
                })
                .collect::<Vec<_>>();
            assert_eq!(actual, transitions, "{action}");
            assert!(gestures.is_empty());
        }
    }

    struct Flat;

    impl MovementWorld for Flat {
        fn inside(&self, _: Vec2) -> bool {
            true
        }
        fn terrain_height(&self, _: Vec2) -> Option<f32> {
            Some(0.0)
        }
        fn terrain_allows(&self, _: Vec2, _: Vec2) -> bool {
            true
        }
        fn surface(&self, _: Vec2, _: f32) -> Option<Hit> {
            None
        }
        fn probe(&self, _: Vec3, _: Vec3, _: f32, _: Option<f32>) -> Option<Hit> {
            None
        }
    }

    #[test]
    fn t_ref_03_start_camera_yaw_zero_puts_the_eye_behind_the_character() {
        use super::super::start::{CameraPose, clockwise_radians};

        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let mut follow = FollowCamera::new(&profile, None);
        let anchor = Anchor {
            position: Vec3::new(8.25, 0.0, 7.5),
            heading: clockwise_radians(235.0),
            height: 1.7,
            sitting_root_y: None,
        };
        assert!((anchor.heading - 125_f32.to_radians()).abs() < 0.000_01);
        for (yaw, expected) in [(0.0, 125_f32), (90.0, 35_f32)] {
            let pose = CameraPose {
                yaw,
                pitch: 25.0,
                distance: 6.0,
            };
            pose.apply(&mut follow, anchor.heading);
            let mut camera = Camera::default();
            follow.build(&Flat, &profile, anchor, &mut camera);
            let eye_to_character = (anchor.position - camera.eye()).with_y(0.0).normalize();
            let (x, z) = expected.to_radians().sin_cos();
            assert!((eye_to_character - Vec3::new(x, 0.0, z)).length() < 0.000_01);
        }
    }

    #[test]
    fn t_ref_03_right_drag_moves_each_tick_and_changes_camera_yaw() {
        let [width, height] = super::super::model::VIEWPORT;
        let windows =
            WindowManager::new(registry::read(b"").unwrap(), [width, height], UiScale::default()).unwrap();
        let step: super::super::model::Step = toml::from_str(
            "t = 0\naction = 'drag'\nx1 = 300\ny1 = 400\nx2 = 500\ny2 = 440\nbutton = 'right'\nduration = 1",
        )
        .unwrap();
        let mut gestures = Gestures::default();
        gestures
            .schedule(
                &step.action,
                &windows,
                |_| unreachable!("coordinate drag"),
                0,
                RATE,
            )
            .unwrap();
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let mut follow = FollowCamera::new(&profile, Some("orbit"));
        let anchor = Anchor {
            position: Vec3::ZERO,
            heading: 0.0,
            height: 1.7,
            sitting_root_y: None,
        };
        let mut camera = Camera::default();
        follow.build(&Flat, &profile, anchor, &mut camera);
        let before = camera.yaw;
        let mut sampler = InputSampler::new(Duration::from_millis(500), 5);
        for tick in 0..=21 {
            let now = tick as f64 / RATE;
            let events = gestures.take(tick);
            let delta = events
                .iter()
                .find_map(|event| match event {
                    InputEvent::RawMotion { dx, dy } => Some([*dx, *dy]),
                    _ => None,
                })
                .unwrap_or_default();
            let input = sampler.sample(Duration::from_secs_f64(now), events);
            let offset = tick.min(20) as i32;
            assert_eq!(input.cursor, Some(point(300 + 10 * offset, 400 + 2 * offset)));
            assert_eq!(input.right.held, tick <= 20);
            assert_eq!(input.right.release, tick == 21);
            assert_eq!(
                delta,
                if (1..=20).contains(&tick) {
                    [10.0, 2.0]
                } else {
                    [0.0; 2]
                }
            );
            follow.input(
                &profile,
                &RoutedInput {
                    world_handlers: true,
                    mouse: WorldMouse {
                        right: input.right,
                        drag_delta: delta,
                        ..WorldMouse::default()
                    },
                    ..RoutedInput::default()
                },
                PixelSize { width, height },
                FrameTime {
                    number: tick,
                    now,
                    dt: (1.0 / RATE) as f32,
                    fixed: true,
                    clamped: false,
                },
                true,
                false,
            );
        }
        follow.build(&Flat, &profile, anchor, &mut camera);
        assert!((before - camera.yaw).abs() > 0.1);
        assert!(gestures.is_empty());
    }

    #[test]
    fn t_ref_02_resolves_held_clicks_and_timed_drags_at_named_entities() {
        let windows = WindowManager::new(
            registry::read(b"").unwrap(),
            super::super::model::VIEWPORT,
            UiScale::default(),
        )
        .unwrap();
        let resolve = |name: &str| match name {
            "guard" => Ok(point(100, 200)),
            "companion" => Ok(point(140, 220)),
            _ => unreachable!("unexpected placement {name}"),
        };
        let click =
            super::super::model::parse_toml(b"action = 'rclick'\nx = 0\ny = 0\nentity = 'guard'\nhold = 0.1")
                .unwrap();
        let drag = super::super::model::parse_toml(
            b"action = 'drag'\nx1 = 0\ny1 = 0\nx2 = 0\ny2 = 0\nfrom_entity = 'guard'\nto_entity = 'companion'\nbutton = 'right'\nduration = 0.1",
        )
        .unwrap();
        let mut gestures = Gestures::default();
        gestures.schedule(&click, &windows, resolve, 0, RATE).unwrap();
        gestures.schedule(&drag, &windows, resolve, 3, RATE).unwrap();
        assert!(matches!(
            gestures.take(0).as_slice(),
            [InputEvent::CursorMoved(cursor), InputEvent::MouseButton {
                button: MouseButton::Right, state: ButtonState::Pressed, position, ..
            }] if *cursor == point(100, 200) && *position == *cursor
        ));
        assert!(gestures.take(1).is_empty());
        assert!(matches!(
            gestures.take(2).as_slice(),
            [InputEvent::MouseButton { state: ButtonState::Released, position, .. }]
                if *position == point(100, 200)
        ));
        assert!(matches!(
            gestures.take(3).as_slice(),
            [InputEvent::CursorMoved(cursor), InputEvent::MouseButton {
                button: MouseButton::Right, state: ButtonState::Pressed, ..
            }] if *cursor == point(100, 200)
        ));
        for (tick, expected) in [(4, point(120, 210)), (5, point(140, 220))] {
            assert!(matches!(
                gestures.take(tick).as_slice(),
                [InputEvent::CursorMoved(cursor), InputEvent::RawMotion { dx: 20.0, dy: 10.0 }]
                    if *cursor == expected
            ));
        }
        assert!(matches!(
            gestures.take(6).as_slice(),
            [InputEvent::MouseButton { state: ButtonState::Released, position, .. }]
                if *position == point(140, 220)
        ));
        assert!(gestures.is_empty());
    }

    #[test]
    fn t_ref_02_named_control_uses_the_placed_layout_centre() {
        let source = cs_testdata::hud::source(cs_testdata::hud::HUD, false).unwrap();
        let registry = registry::read(
            &source
                .read(registry::ASSET_ID, cs_profile::MAX_FILE_BYTES)
                .unwrap(),
        )
        .unwrap();
        let mut windows =
            WindowManager::new(registry, super::super::model::VIEWPORT, UiScale::default()).unwrap();
        let asset = "ui/hud/task_bar.cslayout";
        windows.insert_layout(
            asset.into(),
            layout::read(&source.read(asset, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap(),
        );
        let id = windows.create("task_bar", 1).unwrap();
        assert!(position(&windows, "task_bar.btn_00").is_err());
        windows.show(id, true);
        assert!(position(&windows, "task_bar.btn_00").is_err());
        let first = position(&windows, "task_bar.base_task00/base_right/btn_00").unwrap();
        windows.offset_window(id, [20, -10]);
        let second = position(&windows, "task_bar.base_task00/base_right/btn_00").unwrap();
        assert_eq!(
            second,
            CursorPosition {
                x: first.x + 20.0,
                y: first.y - 10.0
            }
        );
        assert!(position(&windows, "task_bar.absent").is_err());
        assert_eq!(key("w").unwrap().physical, PhysicalKey::Code(KeyCode::KeyW));
    }
}

#[cfg(test)]
#[test]
fn t_ref_02_named_drag_honours_both_live_controls() {
    use cs_formats::layout::{self, registry};
    use cs_profile::ProfileSource;
    use cs_ui::placement::UiScale;

    let source = cs_testdata::hud::source(cs_testdata::hud::HUD, false).unwrap();
    let bytes = source
        .read(registry::ASSET_ID, cs_profile::MAX_FILE_BYTES)
        .unwrap();
    let registry = registry::read(&bytes).unwrap();
    let mut windows = WindowManager::new(registry, super::model::VIEWPORT, UiScale::default()).unwrap();
    let layout = "ui/hud/task_bar.cslayout";
    windows.insert_layout(
        layout.into(),
        layout::read(&source.read(layout, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap(),
    );
    let id = windows.create("task_bar", 1).unwrap();
    windows.show(id, true);
    let from = "task_bar.base_task00/base_right/btn_00";
    let to = "task_bar.base_task01/base_right/btn_00";
    let input = format!(
        r#"action = "drag"
x1 = 0
y1 = 0
x2 = 0
y2 = 0
control = "{from}"
target = "{to}"
"#
    );
    let action: Action = super::model::parse_toml(input.as_bytes()).unwrap();
    let mut gestures = Gestures::default();
    gestures
        .schedule(&action, &windows, |_| unreachable!("drag has no entity"), 0, 60.0)
        .unwrap();
    assert!(
        matches!(gestures.take(0).first(), Some(InputEvent::CursorMoved(point)) if *point == position(&windows, from).unwrap())
    );
    assert!(
        matches!(gestures.take(1).first(), Some(InputEvent::CursorMoved(point)) if *point == position(&windows, to).unwrap())
    );
}
