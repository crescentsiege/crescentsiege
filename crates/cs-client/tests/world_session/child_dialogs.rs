//! T-UIS-07 (UIS-023, Q-2484): a child dialog with its owner, through pointer and key input only. Each step
//! finds a control by its place on the screen and goes through the client's whole input path.

use cs_client::front::FrontRuntime;
use cs_engine::frame::FrameLoop;
use cs_platform::input::{
    ButtonState, CursorPosition, InputEvent, KeyCode, KeyEvent, LogicalKey, MouseButton, PhysicalKey,
    TextEvent,
};
use cs_ui::{NodeId, windows::WindowId};

/// A shown child dialog and its owner.
pub(crate) struct ChildDialog<'a> {
    pub(crate) dialog: &'a str,
    pub(crate) owner: &'a str,
    /// The dialog's entry, where it has one, and the text typed into it.
    pub(crate) entry: Option<(NodeId, &'a str)>,
    /// The dialog's Cancel (its OK where that is its only button).
    pub(crate) cancel: NodeId,
    /// The owner's close button.
    pub(crate) close: Option<NodeId>,
}

fn id(front: &FrontRuntime, name: &str) -> WindowId {
    let id = front.ui.windows.named_window(name);
    assert!(id.is_some(), "{name} is registered");
    id.unwrap()
}

fn shown(front: &FrontRuntime, name: &str) -> bool {
    front
        .ui
        .windows
        .window(id(front, name))
        .is_some_and(|window| window.visible())
}

fn inside([l, t, r, b]: [i32; 4], point: CursorPosition) -> bool {
    point.x >= f64::from(l) && point.x < f64::from(r) && point.y >= f64::from(t) && point.y < f64::from(b)
}

pub(crate) fn centre(front: &FrontRuntime, window: &str, node: NodeId) -> CursorPosition {
    let placed = front
        .ui
        .windows
        .window(id(front, window))
        .and_then(|window| window.tree.node(node));
    assert!(placed.is_some(), "{window} has the control");
    let [l, t, r, b] = placed.unwrap().rect;
    CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    }
}

/// The front-most shown window whose rectangle holds `point`.
fn front_window_at(front: &FrontRuntime, point: CursorPosition) -> Option<WindowId> {
    front
        .ui
        .windows
        .visible()
        .find(|(_, window)| window.accepts_input() && inside(window.rect(), point))
        .map(|(id, _)| id)
}

/// Three places of the owner outside its dialog where the owner is the front-most window: its close button first,
/// then points of a grid over it.
fn owner_places(front: &FrontRuntime, child: &ChildDialog<'_>) -> Vec<CursorPosition> {
    let owner = id(front, child.owner);
    let [l, t, r, b] = front.ui.windows.window(owner).unwrap().rect();
    let mut candidates: Vec<_> = child
        .close
        .map(|close| centre(front, child.owner, close))
        .into_iter()
        .collect();
    for row in 1..8 {
        for column in 1..8 {
            candidates.push(CursorPosition {
                x: f64::from(l) + f64::from(r - l) * f64::from(column) / 8.0,
                y: f64::from(t) + f64::from(b - t) * f64::from(row) / 8.0,
            });
        }
    }
    let places: Vec<_> = candidates
        .into_iter()
        .filter(|&point| front_window_at(front, point) == Some(owner))
        .take(3)
        .collect();
    assert_eq!(
        places.len(),
        3,
        "{}: three free places of {}",
        child.dialog,
        child.owner
    );
    places
}

pub(crate) fn click_at(front: &mut FrontRuntime, clock: &mut FrameLoop, position: CursorPosition) {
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

fn key_code(character: char) -> KeyCode {
    let code = [
        ('c', KeyCode::KeyC),
        ('h', KeyCode::KeyH),
        ('i', KeyCode::KeyI),
        ('j', KeyCode::KeyJ),
        ('3', KeyCode::Digit3),
        ('7', KeyCode::Digit7),
    ]
    .into_iter()
    .find_map(|(key, code)| (key == character).then_some(code));
    assert!(code.is_some(), "no key for {character:?}");
    code.unwrap()
}

/// Types `text` as a player does: each character's key press with its text, then its release.
pub(crate) fn type_keys(front: &mut FrontRuntime, clock: &mut FrameLoop, text: &str) {
    for character in text.chars() {
        let key = |state| {
            InputEvent::Key(KeyEvent {
                physical: PhysicalKey::Code(key_code(character)),
                logical: LogicalKey::Character(character.to_string()),
                location: Default::default(),
                state,
                repeat: false,
                synthetic: false,
            })
        };
        front.queue_input(key(ButtonState::Pressed));
        front.queue_input(InputEvent::Text(TextEvent::Chars(character.to_string())));
        clock.run(front);
        front.queue_input(key(ButtonState::Released));
        clock.run(front);
    }
}

/// The dialog is shown directly in front of its shown owner, with focus.
pub(crate) fn assert_in_front(front: &FrontRuntime, dialog: &str, owner: &str, step: &str) {
    let windows = &front.ui.windows;
    let order: Vec<_> = windows
        .visible()
        .filter(|(_, window)| window.accepts_input())
        .map(|(_, window)| window.name())
        .collect();
    let at = |name| order.iter().position(|shown| *shown == name);
    let (dialog_at, owner_at) = (at(dialog), at(owner));
    assert!(
        dialog_at.is_some() && owner_at.is_some(),
        "{step}: {dialog} and {owner} are shown: {order:?}"
    );
    let (dialog_at, owner_at) = (dialog_at.unwrap(), owner_at.unwrap());
    assert_eq!(
        dialog_at + 1,
        owner_at,
        "{step}: {dialog} directly in front of {owner}: {order:?}"
    );
    assert_eq!(
        windows.focused(),
        Some(id(front, dialog)),
        "{step}: {dialog} has focus: {order:?}"
    );
}

/// Setting-up for fixtures whose dialog has its owner's rectangle: moves the dialog over the owner's lower right
/// quarter, so the rest of the owner can be clicked.
pub(crate) fn uncover_owner(front: &mut FrontRuntime, dialog: &str, owner: &str) {
    let [l, t, r, b] = front.ui.windows.window(id(front, owner)).unwrap().rect();
    let dialog = id(front, dialog);
    front
        .ui
        .windows
        .move_to(dialog, [l + (r - l) / 2, t + (b - t) / 2]);
}

/// T-UIS-07: clicks three places of the owner outside the dialog, types, presses Cancel at its place on the screen,
/// then the owner's close button. The dialog stays directly in front with focus, the text goes into its entry and
/// no key binding runs (`sit`, KeyC, is pressed first), Cancel closes it and leaves the owner, whose close button
/// then works.
pub(crate) fn check(front: &mut FrontRuntime, clock: &mut FrameLoop, child: &ChildDialog<'_>) {
    let ChildDialog { dialog, owner, .. } = *child;
    assert_in_front(front, dialog, owner, "opened");
    for (index, place) in owner_places(front, child).into_iter().enumerate() {
        click_at(front, clock, place);
        assert_in_front(front, dialog, owner, &format!("click {index} at {place:?}"));
    }
    if let Some((entry, text)) = child.entry {
        type_keys(front, clock, "c");
        type_keys(front, clock, text);
        crate::step_player(front, clock);
        let typed = front
            .ui
            .windows
            .window(id(front, dialog))
            .and_then(|window| window.tree.node(entry)?.text.clone())
            .unwrap_or_default();
        assert!(
            typed.contains(text),
            "{dialog}: {text:?} is in its entry: {typed:?}"
        );
        assert!(
            !front
                .world_controls()
                .is_some_and(|controls| controls.mover.sitting),
            "{dialog}: no key binding ran"
        );
    } else {
        type_keys(front, clock, "j");
    }
    assert_in_front(front, dialog, owner, "typed");
    let cancel = centre(front, dialog, child.cancel);
    click_at(front, clock, cancel);
    assert!(!shown(front, dialog), "{dialog}: Cancel closes it");
    assert!(shown(front, owner), "{dialog}: Cancel leaves {owner}");
    if let Some(close) = child.close {
        let close = centre(front, owner, close);
        click_at(front, clock, close);
        assert!(
            !shown(front, owner),
            "{dialog}: {owner}'s close button works afterwards"
        );
    }
}
