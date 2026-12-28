//! Turn session gestures into the same events as the window backend.

use std::collections::BTreeMap;

use cs_engine::assets::Result;
use cs_formats::{layout::LayoutNode, table::Table};
use cs_platform::input::{
    ButtonState, CursorPosition, InputEvent, KeyCode, KeyEvent, KeyLocation, LogicalKey, MouseButton,
    NamedKey, PhysicalKey, TextEvent, WheelSource, WheelSteps,
};
use cs_profile::{Profile, engine::ui_bindings::WindowTable};
use cs_ui::{
    NodeId,
    message_box::{self, MessageBoxes},
    tree::UiTree,
    windows::WindowManager,
};

use super::model::{Action, DragButton, StepMenu, pointer_ticks};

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

/// The profile and tables whose window ID maps (HUD-002) name a control by its canonical ID.
pub(super) type IdMaps<'a> = Option<(&'a Profile, &'a BTreeMap<String, Table>)>;

/// What a step's named control resolves against (REF-033): the open windows, the posted boxes and the ID maps.
#[derive(Clone, Copy)]
pub(super) struct Controls<'a> {
    pub windows: &'a WindowManager,
    pub messages: &'a MessageBoxes,
    pub ids: IdMaps<'a>,
}

/// A named control that is not shown at its step: its window is closed, or no visible node of the window is the
/// control. REF-033 reports it rather than failing the replay, and the step presses its window pixel instead.
#[derive(Debug)]
struct NotShown(String);

impl std::fmt::Display for NotShown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotShown {}

/// A step's named control that was not shown (REF-033): why, and the window pixel the step pressed instead.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Hidden {
    pub reason: String,
    pub pixel: [i32; 2],
}

/// Where a step presses a named control in an open window (REF-033): the step's window pixel when it lies inside the
/// control's rectangle, so a list or tree gets the entry the recorded press hit, else the control's centre (Q-1809).
/// Posted message boxes are not manager windows: the box window name
/// resolves in the front box, which is drawn last and takes a click before any box below it. The layout path is tried
/// first, then the path as a canonical control ID through the window's ID map (REF-033, HUD-002), so a step may name
/// either the layout's ID or the one the window's rules use. A control that is not shown fails with [`NotShown`].
pub(super) fn position(
    windows: &WindowManager,
    messages: &MessageBoxes,
    ids: IdMaps<'_>,
    name: &str,
    pixel: Option<[i32; 2]>,
) -> Result<CursorPosition> {
    let (window, path) = control_name(name)?;
    let open = |tree: &UiTree| tree.root().is_none_or(|root| tree.is_visible(root));
    let (tree, layout) = (window == message_box::WINDOW)
        .then(|| messages.focused().map(|message| &message.tree))
        .flatten()
        .filter(|tree| open(tree))
        .map(|tree| (tree, None))
        .or_else(|| {
            windows.visible().find_map(|(_, candidate)| {
                (candidate.name() == window && open(&candidate.tree)).then(|| {
                    let layout = candidate
                        .layout_asset()
                        .and_then(|asset| windows.layout(asset))
                        .map(|layout| &layout.root);
                    (&candidate.tree, layout)
                })
            })
        })
        .ok_or_else(|| NotShown(format!("window {window:?} is closed for control {name:?}")))?;
    let visible = |id: NodeId| tree.is_visible(id).then(|| tree.node(id)).flatten();
    let node = tree.find(path.split('/')).and_then(visible).or_else(|| {
        let (profile, tables) = ids?;
        let root = layout?;
        mapped(profile, tables, window, tree, root, path).and_then(visible)
    });
    if let Some(node) = node {
        return press_point(name, node.rect, pixel, windows.viewport());
    }
    // Registry recordings can name a leaf by ID when it is unique in the visible layout.
    let mut candidates = tree
        .visible_nodes()
        .filter(|(_, node)| node.control_id.eq_ignore_ascii_case(path));
    let (_, node) = candidates
        .next()
        .ok_or_else(|| NotShown(format!("control {name:?} has no visible layout node")))?;
    if candidates.next().is_some() {
        return Err(format!("control {name:?} is ambiguous; use its layout path").into());
    }
    press_point(name, node.rect, pixel, windows.viewport())
}

/// The step's pixel when it lies inside `rect` and the replay's `viewport`, else the rectangle's centre (REF-033,
/// Q-1809).
fn press_point(
    name: &str,
    rect: [i32; 4],
    pixel: Option<[i32; 2]>,
    viewport: [u32; 2],
) -> Result<CursorPosition> {
    let [left, top, right, bottom] = rect;
    let [width, height] = viewport;
    let in_viewport = |value: i32, size: u32| u32::try_from(value).is_ok_and(|value| value < size);
    match pixel {
        Some([x, y])
            if (left..right).contains(&x)
                && (top..bottom).contains(&y)
                && in_viewport(x, width)
                && in_viewport(y, height) =>
        {
            Ok(point(x, y))
        }
        _ => centre_in(name, rect, viewport),
    }
}

/// The node a window's ID map binds to the canonical control `path`: the binding's layout node, found in the window's
/// tree by the IDs on its way from the root.
fn mapped(
    profile: &Profile,
    tables: &BTreeMap<String, Table>,
    window: &str,
    tree: &UiTree,
    root: &LayoutNode,
    path: &str,
) -> Option<NodeId> {
    let nation = tree.nation().unwrap_or_default();
    let expanded = WindowTable::new(profile, tables).expand(window, nation, root);
    let indices = expanded
        .bindings
        .into_iter()
        .filter(|binding| binding.path.eq_ignore_ascii_case(path))
        .find_map(|binding| binding.node)?;
    let mut node = root;
    let mut ids = Vec::with_capacity(indices.len());
    for index in indices {
        node = node.children.get(index)?;
        ids.push(node.id.as_str());
    }
    tree.find(ids)
}

/// The centre of a control's rectangle in the 1024 × 768 viewport the smoke run plays at.
pub(super) fn centre(name: &str, rect: [i32; 4]) -> Result<CursorPosition> {
    centre_in(name, rect, super::model::VIEWPORT)
}

/// The centre of a control's rectangle, which must lie in `viewport`.
fn centre_in(name: &str, [x, y, right, bottom]: [i32; 4], viewport: [u32; 2]) -> Result<CursorPosition> {
    let [width, height] = viewport;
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
    /// A drag's release, after its final movement tick.
    Release(MouseButton, CursorPosition),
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

    /// Whether the input held for `tick` presses a pointer button: a press scheduled from an earlier tick, as a
    /// `dclick`'s second press is (REF-033).
    pub fn presses_at(&self, tick: u64) -> bool {
        self.pending.get(&tick).is_some_and(|scheduled| {
            scheduled.iter().any(|scheduled| {
                matches!(
                    scheduled,
                    Scheduled::Event(InputEvent::MouseButton {
                        state: ButtonState::Pressed,
                        ..
                    })
                )
            })
        })
    }

    /// The input due at `tick`. `hold` is the client's cursor hold as its last frame left it
    /// (`ClientInput::cursor_hold`). While the client holds the cursor for a right drag, the pointer behaves as a real
    /// one under that hold (INP-111, PLAT-022): it is put back at the held position each frame, so each tick's movement
    /// reports the held position plus that tick's step, not the next point along the line, and on release the cursor
    /// is at the held position. Without a hold the cursor follows the line, whose successive positions already give
    /// each step. The raw motion is each tick's step either way.
    pub fn take(&mut self, tick: u64, hold: Option<CursorPosition>) -> Vec<InputEvent> {
        let mut events = Vec::new();
        for scheduled in self.pending.remove(&tick).into_iter().flatten() {
            match scheduled {
                Scheduled::Event(event) => events.push(event),
                Scheduled::Drag(mut drag) => {
                    let from = drag.position(drag.elapsed);
                    drag.elapsed += 1;
                    let to = drag.position(drag.elapsed);
                    let [dx, dy] = [to.x - from.x, to.y - from.y];
                    let cursor = match hold.filter(|_| drag.button == MouseButton::Right) {
                        Some(held) => CursorPosition {
                            x: held.x + dx,
                            y: held.y + dy,
                        },
                        None => to,
                    };
                    events.push(InputEvent::CursorMoved(cursor));
                    if drag.button == MouseButton::Right {
                        events.push(InputEvent::RawMotion { dx, dy });
                    }
                    // The camera samples held state for the whole tick. Release after the final delta.
                    let next = if drag.elapsed == drag.duration {
                        Scheduled::Release(drag.button, cursor)
                    } else {
                        Scheduled::Drag(drag)
                    };
                    self.pending.entry(tick + 1).or_default().push(next);
                }
                Scheduled::Release(mouse, position) => {
                    match hold.filter(|_| mouse == MouseButton::Right) {
                        // INP-111: the held cursor reappears at the held position on release.
                        Some(held) => {
                            events.push(InputEvent::CursorMoved(held));
                            events.push(button(mouse, ButtonState::Released, held));
                        }
                        None => events.push(button(mouse, ButtonState::Released, position)),
                    }
                }
            }
        }
        events
    }

    /// Schedules a step's input from `tick`. A named control that is not shown at the step does not fail it (REF-033):
    /// the step presses its window pixel instead, and the control is returned to be reported.
    pub fn schedule(
        &mut self,
        action: &Action,
        Controls {
            windows,
            messages,
            ids,
        }: Controls<'_>,
        entity_point: impl Fn(&str) -> Result<CursorPosition>,
        tick: u64,
        rate: f64,
    ) -> Result<Vec<Hidden>> {
        use ButtonState::{Pressed, Released};
        let mut emit = |offset, event| {
            self.pending
                .entry(tick + offset)
                .or_default()
                .push(Scheduled::Event(event));
        };
        let mut hidden = Vec::new();
        let mut resolve = |x, y, control: &Option<String>, entity: &Option<String>| {
            if let Some(name) = entity {
                entity_point(name)
            } else if let Some(name) = control {
                position(windows, messages, ids, name, Some([x, y])).or_else(|error| {
                    let not_shown = error.downcast::<NotShown>()?;
                    let inside = |value: i32, size: u32| u32::try_from(value).is_ok_and(|value| value < size);
                    let [width, height] = windows.viewport();
                    if !inside(x, width) || !inside(y, height) {
                        return Err(format!(
                            "{not_shown}, and the step's pixel [{x}, {y}] is outside the viewport"
                        )
                        .into());
                    }
                    hidden.push(Hidden {
                        reason: not_shown.0,
                        pixel: [x, y],
                    });
                    Ok(point(x, y))
                })
            } else {
                Ok(point(x, y))
            }
        };
        match action {
            // REF-030 (Q-1931): a `click` with `menu = "server"` stands for a menu or window opened by command: the
            // pointer moves to its point and presses nothing, so the click selects nothing.
            Action::Click {
                x,
                y,
                control,
                entity,
                menu: Some(StepMenu::Server),
                ..
            } => emit(0, InputEvent::CursorMoved(resolve(*x, *y, control, entity)?)),
            Action::Click {
                x,
                y,
                control,
                entity,
                hold,
                ..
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
                ..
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
            Action::Wheel {
                x,
                y,
                clicks,
                control,
            } => {
                // REF-017 (Q-2100): a named control turns the wheel where CS placed it, as a click is pressed there.
                let position = resolve(*x, *y, control, &None)?;
                emit(0, InputEvent::CursorMoved(position));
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
            Action::Wait {} | Action::Mark { .. } | Action::Arrive { .. } => {}
        }
        Ok(hidden)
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

/// REF-033: the input one `[[step]]` table of `steps.toml` plays at `rate`, one entry per tick from the tick it is due:
/// the events the replay queues on each of those ticks' client frames, scheduled as the replay schedules them for a
/// client that holds no cursor. The step gives window pixels; a step naming a control or an entity needs the live
/// replay and is refused. For tests that drive a client through the replay's own gesture timing.
#[doc(hidden)]
pub fn step_input(step: &str, rate: f64) -> Result<Vec<Vec<InputEvent>>> {
    let mut ticks = Vec::new();
    play_step(step, rate, |events| {
        ticks.push(events);
        None
    })?;
    Ok(ticks)
}

/// REF-033: plays one `[[step]]` table of `steps.toml` at `rate` as the live replay does, one call of `frame` per tick
/// from the tick it is due with the events queued on that tick's client frame. `frame` runs the frame and returns the
/// client's cursor hold after it (`ClientInput::cursor_hold`), which the next tick's right drag movement follows
/// (`Gestures::take`). The step gives window pixels; a step naming a control or an entity needs the live replay and is
/// refused. For tests that drive a client through the replay's own gesture timing.
#[doc(hidden)]
pub fn play_step(
    step: &str,
    rate: f64,
    mut frame: impl FnMut(Vec<InputEvent>) -> Option<CursorPosition>,
) -> Result<()> {
    let step: super::model::Step = super::model::parse_toml(step.as_bytes())?;
    let windows = WindowManager::new(
        cs_formats::layout::registry::read(b"")?,
        super::model::VIEWPORT,
        cs_ui::placement::UiScale::default(),
    )?;
    let mut gestures = Gestures::default();
    let hidden = gestures.schedule(
        &step.action,
        Controls {
            windows: &windows,
            messages: &MessageBoxes::default(),
            ids: None,
        },
        |name| Err(format!("entity {name:?} needs the live replay").into()),
        0,
        rate,
    )?;
    if let Some(Hidden { reason, .. }) = hidden.first() {
        return Err(format!("a named control needs the live replay: {reason}").into());
    }
    let mut hold = None;
    let mut tick = 0;
    while !gestures.is_empty() {
        hold = frame(gestures.take(tick, hold));
        tick += 1;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use cs_engine::{clock::FrameTime, scene::camera::Camera};
    use cs_formats::layout::{self, Rect, registry};
    use cs_platform::window::PixelSize;
    use cs_profile::{
        Profile, ProfileSource,
        engine::{engine_tables, profile_schema},
    };
    use cs_ui::{
        BoxAnswer, CursorShape, ImePurpose, UiEvent, UiFrameTime, UiPlatform, UiRuntime,
        input::InputSampler,
        message_box::{BoxControls, BoxRequest, BoxStyle},
        placement::UiScale,
    };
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

    /// REF-017 (Q-2100): a `wheel` naming a control turns at that control's placed position, as a click does
    /// (REF-033); one without a control turns at its `x`, `y`, as at 1024 × 768.
    #[test]
    fn ref_017_wheel_turns_at_its_named_control_or_at_its_pixel() {
        let source = cs_testdata::hud::source(cs_testdata::hud::HUD, false).unwrap();
        let registry = registry::read(
            &source
                .read(registry::ASSET_ID, cs_profile::MAX_FILE_BYTES)
                .unwrap(),
        )
        .unwrap();
        let mut windows = WindowManager::new(registry, [1920, 1080], UiScale::default()).unwrap();
        let asset = "ui/hud/task_bar.cslayout";
        windows.insert_layout(
            asset.into(),
            layout::read(&source.read(asset, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap(),
        );
        let id = windows.create("task_bar", 1).unwrap();
        windows.show(id, true);
        let none = MessageBoxes::default();
        let path = "task_bar.base_task00/base_right/btn_00";
        let placed = position(&windows, &none, None, path, None).unwrap();
        assert_ne!(placed, point(5, 5));
        let turns = |step: &str| {
            let step: super::super::model::Step = toml::from_str(step).unwrap();
            let mut gestures = Gestures::default();
            gestures
                .schedule(
                    &step.action,
                    Controls {
                        windows: &windows,
                        messages: &none,
                        ids: None,
                    },
                    |_| unreachable!("a wheel names no entity"),
                    0,
                    RATE,
                )
                .unwrap();
            let events = gestures.take(0, None);
            assert!(gestures.is_empty());
            match events.as_slice() {
                [InputEvent::CursorMoved(cursor), InputEvent::Wheel(wheel)] => {
                    assert!((wheel.y - 2.0).abs() < f32::EPSILON, "{wheel:?}");
                    *cursor
                }
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(
            turns(&format!(
                "t = 0\naction = 'wheel'\nx = 5\ny = 5\nclicks = 2\ncontrol = '{path}'"
            )),
            placed
        );
        assert_eq!(
            turns("t = 0\naction = 'wheel'\nx = 300\ny = 200\nclicks = 2"),
            point(300, 200)
        );
    }

    /// REF-017 (Q-2098): at a viewport other than 1024 × 768 a plain `move` replays at its recorded window pixel.
    #[test]
    fn ref_017_plain_move_replays_at_its_recorded_pixel() {
        let windows =
            WindowManager::new(registry::read(b"").unwrap(), [1920, 1080], UiScale::default()).unwrap();
        let step: super::super::model::Step =
            toml::from_str("t = 0\naction = 'move'\nx = 1500\ny = 900").unwrap();
        let mut gestures = Gestures::default();
        let hidden = gestures
            .schedule(
                &step.action,
                Controls {
                    windows: &windows,
                    messages: &MessageBoxes::default(),
                    ids: None,
                },
                |_| unreachable!("a plain move names no entity"),
                0,
                RATE,
            )
            .unwrap();
        assert!(hidden.is_empty());
        assert!(matches!(
            gestures.take(0, None).as_slice(),
            [InputEvent::CursorMoved(cursor)] if *cursor == point(1500, 900)
        ));
        assert!(gestures.is_empty());
    }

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
                    Controls {
                        windows: &windows,
                        messages: &MessageBoxes::default(),
                        ids: None,
                    },
                    |_| unreachable!("coordinate click"),
                    0,
                    RATE,
                )
                .unwrap();
            let actual = (0..=9)
                .flat_map(|tick| {
                    gestures.take(tick, None).into_iter().filter_map(move |event| {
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
        use super::super::start::{CameraPose, PoseView, clockwise_radians};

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
                view: PoseView::Orbit,
                yaw: Some(yaw),
                pitch: 25.0,
                distance: Some(6.0),
            };
            pose.apply(&mut follow, &profile, anchor.heading, anchor.height);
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
                Controls {
                    windows: &windows,
                    messages: &MessageBoxes::default(),
                    ids: None,
                },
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
            let events = gestures.take(tick, None);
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
        let none = MessageBoxes::default();
        let mut gestures = Gestures::default();
        gestures
            .schedule(
                &click,
                Controls {
                    windows: &windows,
                    messages: &none,
                    ids: None,
                },
                resolve,
                0,
                RATE,
            )
            .unwrap();
        gestures
            .schedule(
                &drag,
                Controls {
                    windows: &windows,
                    messages: &none,
                    ids: None,
                },
                resolve,
                3,
                RATE,
            )
            .unwrap();
        assert!(matches!(
            gestures.take(0, None).as_slice(),
            [InputEvent::CursorMoved(cursor), InputEvent::MouseButton {
                button: MouseButton::Right, state: ButtonState::Pressed, position, ..
            }] if *cursor == point(100, 200) && *position == *cursor
        ));
        assert!(gestures.take(1, None).is_empty());
        assert!(matches!(
            gestures.take(2, None).as_slice(),
            [InputEvent::MouseButton { state: ButtonState::Released, position, .. }]
                if *position == point(100, 200)
        ));
        assert!(matches!(
            gestures.take(3, None).as_slice(),
            [InputEvent::CursorMoved(cursor), InputEvent::MouseButton {
                button: MouseButton::Right, state: ButtonState::Pressed, ..
            }] if *cursor == point(100, 200)
        ));
        for (tick, expected) in [(4, point(120, 210)), (5, point(140, 220))] {
            assert!(matches!(
                gestures.take(tick, None).as_slice(),
                [InputEvent::CursorMoved(cursor), InputEvent::RawMotion { dx: 20.0, dy: 10.0 }]
                    if *cursor == expected
            ));
        }
        assert!(matches!(
            gestures.take(6, None).as_slice(),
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
        let none = MessageBoxes::default();
        assert!(position(&windows, &none, None, "task_bar.btn_00", None).is_err());
        windows.show(id, true);
        assert!(position(&windows, &none, None, "task_bar.btn_00", None).is_err());
        let first = position(
            &windows,
            &none,
            None,
            "task_bar.base_task00/base_right/btn_00",
            None,
        )
        .unwrap();
        windows.offset_window(id, [20, -10]);
        let second = position(
            &windows,
            &none,
            None,
            "task_bar.base_task00/base_right/btn_00",
            None,
        )
        .unwrap();
        assert_eq!(
            second,
            CursorPosition {
                x: first.x + 20.0,
                y: first.y - 10.0
            }
        );
        assert!(position(&windows, &none, None, "task_bar.absent", None).is_err());
        // Q-1809: a step pixel inside the placed control is pressed as it is; one outside presses the centre.
        let inside = [second.x as i32 + 1, second.y as i32 + 1];
        let path = "task_bar.base_task00/base_right/btn_00";
        assert_eq!(
            position(&windows, &none, None, path, Some(inside)).unwrap(),
            point(inside[0], inside[1])
        );
        assert_eq!(
            position(&windows, &none, None, path, Some([0, 0])).unwrap(),
            second
        );
        assert_eq!(key("w").unwrap().physical, PhysicalKey::Code(KeyCode::KeyW));
    }

    #[test] // REF-033 (Q-1809): a named control is pressed at the step's pixel inside it, else at its centre.
    fn t_ref_02_named_control_takes_the_step_pixel_inside_it() {
        const VIEWPORT: [u32; 2] = super::super::model::VIEWPORT;
        let rect = [100, 200, 300, 260];
        let centre = point(200, 230);
        // Inside: a list or tree gets the entry the recorded press was on.
        assert_eq!(
            press_point("w.tree", rect, Some([120, 205]), VIEWPORT).unwrap(),
            point(120, 205)
        );
        assert_eq!(
            press_point("w.tree", rect, Some([100, 200]), VIEWPORT).unwrap(),
            point(100, 200)
        );
        // Outside (the right and bottom edges are outside), or no pixel: the centre.
        for pixel in [[300, 230], [200, 260], [99, 230], [5, 5]] {
            assert_eq!(
                press_point("w.tree", rect, Some(pixel), VIEWPORT).unwrap(),
                centre,
                "{pixel:?}"
            );
        }
        assert_eq!(press_point("w.tree", rect, None, VIEWPORT).unwrap(), centre);
        // A pixel off the viewport is never pressed, even inside an oversized control.
        let [width, _] = VIEWPORT;
        let wide = [0, 0, width as i32 + 100, 100];
        assert_eq!(
            press_point("w.tree", wide, Some([width as i32 + 10, 50]), VIEWPORT).unwrap(),
            press_point("w.tree", wide, None, VIEWPORT).unwrap()
        );
    }

    /// REF-020A, REF-033: a setup replayed at its own viewport presses a named control placed past 1024 × 768 at the
    /// step's pixel inside it, else at its centre; a pixel or centre off that viewport is still refused.
    #[test]
    fn ref_020a_named_control_is_pressed_within_the_replay_viewport() {
        let wide = [1920, 1080];
        let rect = [1700, 1000, 1900, 1060];
        assert_eq!(
            press_point("w.button", rect, Some([1710, 1050]), wide).unwrap(),
            point(1710, 1050)
        );
        assert_eq!(
            press_point("w.button", rect, None, wide).unwrap(),
            point(1800, 1030)
        );
        assert!(press_point("w.button", rect, None, super::super::model::VIEWPORT).is_err());
        let past = [1900, 1000, 2100, 1060];
        assert!(press_point("w.button", past, None, wide).is_err());
        assert_eq!(
            press_point("w.button", past, Some([1910, 1050]), wide).unwrap(),
            point(1910, 1050)
        );
    }

    /// REF-033, HUD-002: a step may name a control by the canonical ID that the window's ID map binds to another
    /// layout ID, as by the layout's own ID.
    #[test]
    fn ref_033_named_control_resolves_through_the_window_id_map() {
        let hud = format!(
            "{}\n[windows.command_list]\nids = {{ list_categories = 'list_curtailment' }}\n",
            cs_testdata::hud::HUD
        );
        let source = cs_testdata::hud::source(&hud, false).unwrap();
        let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
        let registry = registry::read(
            &source
                .read(registry::ASSET_ID, cs_profile::MAX_FILE_BYTES)
                .unwrap(),
        )
        .unwrap();
        let mut windows =
            WindowManager::new(registry, super::super::model::VIEWPORT, UiScale::default()).unwrap();
        windows.insert_layout(
            "ui/hud/command_list.cslayout".into(),
            layout::read(
                b"format = 1\ndesign_size = [300, 200]\n[root]\nkind = 'window'\nid = 'frame'\nrect = [0, 0, 300, 200]\n\
                  [[root.children]]\nkind = 'list'\nid = 'list_curtailment'\nrect = [10, 10, 110, 190]\n\
                  font = { role = 'ui', size = 12 }\n\
                  [[root.children]]\nkind = 'list'\nid = 'list_content'\nrect = [120, 10, 290, 190]\n\
                  font = { role = 'ui', size = 12 }\n",
            )
            .unwrap(),
        );
        let id = windows.create("command_list", 1).unwrap();
        windows.show(id, true);
        let none = MessageBoxes::default();
        let tables = BTreeMap::new();
        let ids = Some((&profile, &tables));
        let layout_id = position(&windows, &none, ids, "command_list.list_curtailment", None).unwrap();
        assert_eq!(
            position(&windows, &none, ids, "command_list.list_categories", None).unwrap(),
            layout_id
        );
        let unmapped = position(&windows, &none, None, "command_list.list_categories", None).unwrap_err();
        assert!(
            unmapped.to_string().contains("has no visible layout node"),
            "{unmapped}"
        );
        // A canonical ID the map leaves alone is the layout's own.
        assert!(position(&windows, &none, ids, "command_list.list_commands", None).is_err());
    }

    /// A synthetic box layout: a 200 x 90 frame whose buttons sit under a full-size base.
    const BOX_LAYOUT: &str = "format = 1\ndesign_size = [200, 90]\n[root]\nkind = 'window'\nid = 'frame'\n\
         rect = [0, 0, 200, 90]\n[[root.children]]\nkind = 'static'\nid = 'base'\nrect = [0, 0, 200, 90]\n\
         [[root.children.children]]\nkind = 'button'\nmode = 'push'\nid = 'Btn_Ok'\nrect = [70, 45, 130, 75]\n\
         [[root.children.children]]\nkind = 'button'\nmode = 'push'\nid = 'Btn_Yes'\nrect = [5, 45, 65, 75]";

    fn box_windows() -> WindowManager {
        let registry = registry::read(b"[message_box]\nlayout = 'ui/box.cslayout'").unwrap();
        let mut windows =
            WindowManager::new(registry, super::super::model::VIEWPORT, UiScale::default()).unwrap();
        windows.insert_layout(
            "ui/box.cslayout".into(),
            layout::read(BOX_LAYOUT.as_bytes()).unwrap(),
        );
        windows
    }

    fn post_box(messages: &mut MessageBoxes, windows: &WindowManager, role: &str, style: BoxStyle) {
        let request = BoxRequest {
            role: role.into(),
            text: format!("{role} text"),
            style,
            ..BoxRequest::default()
        };
        let controls = BoxControls {
            ok: "base/Btn_Ok",
            yes: "base/Btn_Yes",
            ..BoxControls::default()
        };
        messages.post(windows, 1, request, controls);
    }

    #[test]
    fn ref_033_named_control_resolves_in_the_front_posted_message_box() {
        let windows = box_windows();
        let mut messages = MessageBoxes::default();
        let closed = position(&windows, &messages, None, "message_box.Btn_Ok", None).unwrap_err();
        assert_eq!(
            closed.to_string(),
            r#"window "message_box" is closed for control "message_box.Btn_Ok""#
        );
        // The 200 x 90 box is centred in the 1024 x 768 viewport at (412, 339).
        post_box(&mut messages, &windows, "warning", BoxStyle::Ok);
        assert_eq!(
            position(&windows, &messages, None, "message_box.Btn_Ok", None).unwrap(),
            point(512, 399)
        );
        assert_eq!(
            position(&windows, &messages, None, "message_box.base/Btn_Ok", None).unwrap(),
            point(512, 399)
        );
        let hidden = position(&windows, &messages, None, "message_box.Btn_Yes", None).unwrap_err();
        assert!(
            hidden.to_string().contains("has no visible layout node"),
            "{hidden}"
        );
        // A box posted later is drawn over the first and takes the click.
        post_box(&mut messages, &windows, "question", BoxStyle::YesNo);
        assert!(position(&windows, &messages, None, "message_box.Btn_Ok", None).is_err());
        assert_eq!(
            position(&windows, &messages, None, "message_box.Btn_Yes", None).unwrap(),
            point(447, 399)
        );
        assert!(messages.hide("question text"));
        assert_eq!(
            position(&windows, &messages, None, "message_box.Btn_Ok", None).unwrap(),
            point(512, 399)
        );
        messages.clear();
        let closed = position(&windows, &messages, None, "message_box.Btn_Ok", None).unwrap_err();
        assert_eq!(
            closed.to_string(),
            r#"window "message_box" is closed for control "message_box.Btn_Ok""#
        );
    }

    /// REF-033 (Q-1735): a step naming a control that is not shown, in a closed window or as a hidden node, is
    /// reported with the reason and presses the step's window pixel; a malformed control name still fails the step.
    #[test]
    fn q1735_hidden_control_is_reported_and_the_step_presses_its_pixel() {
        let windows = box_windows();
        let mut messages = MessageBoxes::default();
        let click = |control: &str, x: i32, y: i32| -> Action {
            super::super::model::parse_toml(
                format!("action = 'click'\nx = {x}\ny = {y}\ncontrol = '{control}'\nhold = 0.1").as_bytes(),
            )
            .unwrap()
        };
        let schedule = |gestures: &mut Gestures, messages: &MessageBoxes, action: &Action| {
            gestures.schedule(
                action,
                Controls {
                    windows: &windows,
                    messages,
                    ids: None,
                },
                |_| unreachable!("control click"),
                0,
                RATE,
            )
        };
        let pressed = |gestures: &mut Gestures| {
            let events = gestures.take(0, None);
            let [
                InputEvent::CursorMoved(moved),
                InputEvent::MouseButton {
                    position,
                    state: ButtonState::Pressed,
                    ..
                },
            ] = events.as_slice()
            else {
                panic!("{events:?}")
            };
            assert_eq!(moved, position);
            *position
        };
        let mut gestures = Gestures::default();
        let hidden = schedule(&mut gestures, &messages, &click("message_box.Btn_Ok", 100, 200)).unwrap();
        assert_eq!(
            hidden,
            [Hidden {
                reason: r#"window "message_box" is closed for control "message_box.Btn_Ok""#.into(),
                pixel: [100, 200],
            }]
        );
        assert_eq!(pressed(&mut gestures), point(100, 200));
        // An open box without the control: its node is not visible.
        post_box(&mut messages, &windows, "warning", BoxStyle::Ok);
        let mut gestures = Gestures::default();
        let hidden = schedule(&mut gestures, &messages, &click("message_box.Btn_Yes", 30, 40)).unwrap();
        assert_eq!(
            hidden,
            [Hidden {
                reason: r#"control "message_box.Btn_Yes" has no visible layout node"#.into(),
                pixel: [30, 40],
            }]
        );
        assert_eq!(pressed(&mut gestures), point(30, 40));
        // A shown control is pressed at its centre and reports nothing.
        let mut gestures = Gestures::default();
        let hidden = schedule(&mut gestures, &messages, &click("message_box.Btn_Ok", 30, 40)).unwrap();
        assert!(hidden.is_empty());
        assert_eq!(pressed(&mut gestures), point(512, 399));
        // A malformed control name is the step's own fault, and fails it.
        let error = schedule(&mut Gestures::default(), &messages, &click("Btn_Ok", 30, 40))
            .unwrap_err()
            .to_string();
        assert_eq!(error, "control needs a window and ID");
    }

    struct NoPlatform;

    impl UiPlatform for NoPlatform {
        fn set_ime_allowed(&mut self, _: bool) {}
        fn set_ime_purpose(&mut self, _: ImePurpose) {}
        fn set_ime_cursor_area(&mut self, _: Rect) {}
        fn clipboard_text(&mut self) -> Option<String> {
            None
        }
        fn set_clipboard_text(&mut self, _: &str) {}
        fn set_cursor_shape(&mut self, _: CursorShape) {}
    }

    #[test]
    fn ref_033_replayed_click_on_the_box_ok_answers_and_closes_the_front_box() {
        let mut ui = UiRuntime::new(box_windows(), InputSampler::new(Duration::from_millis(500), 5));
        post_box(&mut ui.messages, &ui.windows, "below", BoxStyle::YesNo);
        post_box(&mut ui.messages, &ui.windows, "front", BoxStyle::Ok);
        let click = super::super::model::parse_toml(
            b"action = 'click'\nx = 0\ny = 0\ncontrol = 'message_box.Btn_Ok'\nhold = 0.1",
        )
        .unwrap();
        let mut gestures = Gestures::default();
        gestures
            .schedule(
                &click,
                Controls {
                    windows: &ui.windows,
                    messages: &ui.messages,
                    ids: None,
                },
                |_| unreachable!("control click"),
                0,
                RATE,
            )
            .unwrap();
        let mut answers = Vec::new();
        for tick in 0..=3 {
            let time = UiFrameTime {
                now: Duration::from_secs_f64(tick as f64 / RATE),
                elapsed: Duration::from_secs_f64(1.0 / RATE),
            };
            let frame = ui.frame(time, gestures.take(tick, None), &mut NoPlatform, &mut ());
            answers.extend(frame.events.into_iter().filter_map(|event| match event {
                UiEvent::BoxAnswered { role, answer, .. } => Some((role, answer)),
                _ => None,
            }));
        }
        assert!(gestures.is_empty());
        assert_eq!(answers, [("front".to_owned(), BoxAnswer::Ok)]);
        let roles: Vec<_> = ui
            .messages
            .visible()
            .map(|message| message.request().role.as_str())
            .collect();
        assert_eq!(roles, ["below"]);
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
    let none = MessageBoxes::default();
    let mut gestures = Gestures::default();
    gestures
        .schedule(
            &action,
            Controls {
                windows: &windows,
                messages: &none,
                ids: None,
            },
            |_| unreachable!("drag has no entity"),
            0,
            60.0,
        )
        .unwrap();
    assert!(
        matches!(gestures.take(0, None).first(), Some(InputEvent::CursorMoved(point)) if *point == position(&windows, &none, None, from, Some([0, 0])).unwrap())
    );
    assert!(
        matches!(gestures.take(1, None).first(), Some(InputEvent::CursorMoved(point)) if *point == position(&windows, &none, None, to, Some([0, 0])).unwrap())
    );
}
