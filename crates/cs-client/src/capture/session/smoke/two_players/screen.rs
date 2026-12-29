//! What a screen shows, read from the live client (windows, texts, the image a button draws, icons, the bag and the
//! money), and the player's input on it: presses at places on the screen and typed keys.

use cs_platform::input::{ButtonState, CursorPosition, InputEvent, MouseButton, TextEvent};
use cs_ui::{
    NodeId,
    controls::ControlState,
    draw::UiDrawList,
    tree::{ButtonVisual, UiTree},
    windows::{UiWindow, WindowId},
};
use cs_world::entities::{EntityId, Kind};

use super::{super::super::input, Live, Side};
use crate::front::FrontRuntime;

/// The other player's entity on this screen, by its name.
pub(in crate::capture::session::smoke) fn other(front: &FrontRuntime, other: Side) -> Option<EntityId> {
    front.world_entities()?.remote().find_map(|entity| {
        (matches!(entity.kind, Kind::Player) && entity.name == other.name()).then_some(entity.id)
    })
}

/// The visible windows and posted boxes, for a failure message.
pub(super) fn summary(front: &FrontRuntime) -> String {
    let windows: Vec<_> = front
        .ui
        .windows
        .visible()
        .map(|(_, window)| window.name())
        .collect();
    let boxes: Vec<_> = front
        .state()
        .boxes
        .iter()
        .map(|posted| posted.text_id.clone())
        .collect();
    format!("windows {windows:?}, boxes {boxes:?}")
}

/// The first visible window named `name` for which `matches` holds.
pub(super) fn window<'f>(
    front: &'f FrontRuntime,
    name: &str,
    mut matches: impl FnMut(&UiWindow) -> bool,
) -> Option<(WindowId, &'f UiWindow)> {
    front
        .ui
        .windows
        .visible()
        .find(|(_, window)| window.name() == name && matches(window))
}

pub(super) fn shown(front: &FrontRuntime, name: &str) -> bool {
    window(front, name, |_| true).is_some()
}

/// A control of `window` by its layout path, else by an ID unique among its visible controls.
pub(super) fn node(window: &UiWindow, path: &str) -> Option<NodeId> {
    let tree = &window.tree;
    tree.find(path.split('/')).or_else(|| {
        let mut found = tree
            .visible_nodes()
            .filter(|(_, node)| node.control_id.eq_ignore_ascii_case(path));
        let (id, _) = found.next()?;
        found.next().is_none().then_some(id)
    })
}

/// Every text a control shows: its own, its rows and spans, a list's rows and its text children's.
pub(super) fn node_text(tree: &UiTree, id: NodeId) -> String {
    let Some(node) = tree.node(id) else {
        return String::new();
    };
    let mut parts = Vec::new();
    parts.extend(node.text.clone());
    match &node.control {
        ControlState::Text(text) => {
            if let Some(rows) = &text.rows {
                parts.extend(rows.iter().map(|(row, _)| row.clone()));
            }
            if let Some(spans) = &text.spans {
                parts.push(spans.iter().map(|span| span.text.as_str()).collect());
            }
        }
        ControlState::List(list) => parts.extend(list.rows().iter().map(|row| row.text.clone())),
        _ => {}
    }
    for &child in node.children() {
        if tree
            .node(child)
            .is_some_and(|child| matches!(child.kind, cs_formats::layout::NodeKind::Text(_)))
        {
            parts.push(node_text(tree, child));
        }
    }
    parts.retain(|part| !part.is_empty());
    parts.join("\n")
}

/// The text a control of the first visible `name` window shows; `None` when the window or control is not shown.
pub(super) fn text(front: &FrontRuntime, name: &str, path: &str) -> Option<String> {
    let (_, window) = window(front, name, |_| true)?;
    let id = node(window, path)?;
    window.tree.is_visible(id).then(|| node_text(&window.tree, id))
}

/// Every text the visible windows of these names show.
pub(super) fn windows_text(front: &FrontRuntime, names: &[&str]) -> String {
    front
        .ui
        .windows
        .visible()
        .filter(|(_, window)| names.contains(&window.name()))
        .flat_map(|(_, window)| {
            window
                .tree
                .visible_nodes()
                .map(|(id, _)| node_text(&window.tree, id))
                .collect::<Vec<_>>()
        })
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The lines a player reads: the chat and the information window.
pub(super) fn lines(front: &FrontRuntime) -> String {
    windows_text(front, &["chat", "info_box"])
}

/// Whether the lines a player reads hold `text`, read across the breaks a window's width wraps a line at.
pub(super) fn said(front: &FrontRuntime, text: &str) -> bool {
    lines(front)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .contains(text)
}

pub(super) fn has_box(front: &FrontRuntime, text_id: &str) -> bool {
    front.state().boxes.iter().any(|posted| posted.text_id == text_id)
}

/// The look a push button draws (UIS-030): which of its state images (role 0 normal, 1 pressed, 2 hover,
/// 3 disabled) the frame's draw list holds inside its rectangle, with the button's visual state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Look {
    pub role: Option<u32>,
    pub visual: ButtonVisual,
}

impl Look {
    pub(super) fn describe(&self) -> String {
        format!("{} (visual {:?})", image_name(self.role), self.visual)
    }
}

/// The state image of `role`, in words.
pub(super) const fn image_name(role: Option<u32>) -> &'static str {
    match role {
        Some(0) => "its normal image",
        Some(1) => "its pressed image",
        Some(2) => "its hover image",
        Some(3) => "its disabled image",
        _ => "no state image",
    }
}

/// The look of `path` in the first visible `name` window, from what the frame draws.
pub(super) fn look(front: &mut FrontRuntime, name: &str, path: &str) -> Result<Look, String> {
    let (rect, visual, images) = {
        let (_, window) = window(front, name, |_| true).ok_or_else(|| format!("{name} is not shown"))?;
        let id = node(window, path).ok_or_else(|| format!("{name} has no {path}"))?;
        let tree = &window.tree;
        let button = tree
            .node(id)
            .ok_or_else(|| format!("{name}.{path} has no node"))?;
        let images: Vec<(u32, String)> = button
            .children()
            .iter()
            .filter_map(|&child| {
                let child = tree.node(child)?;
                Some((child.role, child.authored_texture()?.to_owned()))
            })
            .collect();
        (button.rect, button.button_visual, images)
    };
    if images.is_empty() {
        return Err(format!("{name}.{path} has no state images to tell its look by"));
    }
    let mut list = UiDrawList::default();
    front.draw_ui(&mut list);
    let [left, top, right, bottom] = rect.map(|value| value as f32);
    let role = list
        .quads
        .iter()
        .rev()
        .filter(|quad| {
            let [l, t, r, b] = quad.rect;
            l >= left - 0.5 && t >= top - 0.5 && r <= right + 0.5 && b <= bottom + 0.5
        })
        .find_map(|quad| {
            let asset = quad.texture.asset_id()?;
            images
                .iter()
                .find(|(_, texture)| texture == asset)
                .map(|&(role, _)| role)
        });
    Ok(Look { role, visual })
}

/// The icon texture drawn inside a cell of the first visible `name` window, if any (the cells draw nothing else).
pub(super) fn cell_icon(front: &mut FrontRuntime, name: &str, cell: &str) -> Option<String> {
    let rect = {
        let (_, window) = window(front, name, |_| true)?;
        let id = node(window, cell)?;
        window.tree.node(id)?.rect.map(|value| value as f32)
    };
    let mut list = UiDrawList::default();
    front.draw_ui(&mut list);
    let [left, top, right, bottom] = rect;
    list.quads
        .iter()
        .filter(|quad| {
            let [l, t, r, b] = quad.rect;
            l >= left - 0.5 && t >= top - 0.5 && r <= right + 0.5 && b <= bottom + 0.5
        })
        .find_map(|quad| quad.texture.asset_id())
        .map(str::to_owned)
}

/// How many of `item` the player carries outside the worn area, and the place of the first stack, as the client's
/// copy of the inventory holds them.
pub(super) fn carried(front: &FrontRuntime, item: u32) -> (u32, Option<(u8, u16)>) {
    let Some(hud) = front.hud() else {
        return (0, None);
    };
    let copy = &hud.item_core().copy;
    let worn = copy.areas.keys().next().copied();
    let mut count = 0;
    let mut first = None;
    for (&(area, index), inst) in &copy.slots {
        if inst.item == item && Some(area) != worn {
            count += inst.count;
            first.get_or_insert((area, index));
        }
    }
    (count, first)
}

/// The first place of `area` (else the second area, the bag) that holds nothing.
pub(super) fn empty_place(front: &FrontRuntime, area: Option<u8>) -> Option<u16> {
    let copy = &front.hud()?.item_core().copy;
    let area = area.or_else(|| copy.areas.keys().nth(1).copied())?;
    let size = *copy.areas.get(&area)?;
    (0..size).find(|index| !copy.slots.contains_key(&(area, *index)))
}

pub(super) fn money(front: &FrontRuntime) -> Option<u64> {
    let copy = &front.hud()?.item_core().copy;
    copy.money_known.then_some(copy.money)
}

/// The place on the screen of `window.path`, through the replay's resolver (REF-033): the visible window's layout
/// path, else the canonical ID through the window's ID map; posted boxes as `message_box.<control>`.
pub(super) fn place(front: &FrontRuntime, name: &str) -> Result<CursorPosition, String> {
    input::position(
        &front.ui.windows,
        &front.ui.messages,
        Some((&front.content.profile, &front.content.tables)),
        name,
        None,
    )
    .map_err(|error| error.to_string())
}

/// The centre of a visible window, for a window that is its own control (a chat room's title).
pub(super) fn window_centre(front: &FrontRuntime, name: &str) -> Option<CursorPosition> {
    let (_, window) = window(front, name, |_| true)?;
    let [left, top, right, bottom] = window.rect();
    Some(CursorPosition {
        x: f64::from(left + right) / 2.0,
        y: f64::from(top + bottom) / 2.0,
    })
}

/// A left click at the place of `window.path` on `live`'s screen; the point pressed.
pub(super) fn click(live: &mut Live<'_>, name: &str) -> Result<CursorPosition, String> {
    let point = place(&live.front, name)?;
    super::super::click(live, point, MouseButton::Left).map_err(|error| error.to_string())?;
    Ok(point)
}

/// A double click at `point`: two presses inside the double-click time.
pub(super) fn double_click(live: &mut Live<'_>, point: CursorPosition) -> Result<(), String> {
    let mut frame = |event: InputEvent| {
        live.front.queue_input(event);
        live.step().map_err(|error| error.to_string())
    };
    frame(InputEvent::CursorMoved(point))?;
    for _ in 0..2 {
        frame(input::button(MouseButton::Left, ButtonState::Pressed, point))?;
        frame(input::button(MouseButton::Left, ButtonState::Released, point))?;
    }
    Ok(())
}

/// A drag with the left button from the place of `from` to that of `to`, both `window.path`.
pub(super) fn drag(live: &mut Live<'_>, from: &str, to: &str) -> Result<(), String> {
    let start = place(&live.front, from)?;
    let end = place(&live.front, to)?;
    let middle = CursorPosition {
        x: (start.x + end.x) / 2.0,
        y: (start.y + end.y) / 2.0,
    };
    let mut frame = |event: InputEvent| {
        live.front.queue_input(event);
        live.step().map_err(|error| error.to_string())
    };
    frame(InputEvent::CursorMoved(start))?;
    frame(input::button(MouseButton::Left, ButtonState::Pressed, start))?;
    frame(InputEvent::CursorMoved(middle))?;
    frame(InputEvent::CursorMoved(end))?;
    frame(input::button(MouseButton::Left, ButtonState::Released, end))?;
    frame(InputEvent::CursorMoved(end))
}

/// Types `text` as a keyboard does, one character a frame: each key's press, the character, the key's release.
/// Keys go through the whole input path, so an unfocused entry lets them run key bindings, as a player's would.
pub(super) fn type_keys(live: &mut Live<'_>, text: &str) -> Result<(), String> {
    for character in text.chars() {
        // The key a US layout types the character with; other characters come as text alone.
        let name = match character {
            ' ' => Some("Space".to_owned()),
            '/' => Some("Slash".to_owned()),
            letter if letter.is_ascii_alphabetic() => Some(format!("Key{}", letter.to_ascii_uppercase())),
            digit if digit.is_ascii_digit() => Some(format!("Digit{digit}")),
            _ => None,
        };
        let key = name.and_then(|name| input::key(&name).ok());
        if let Some(key) = &key {
            live.front.queue_input(InputEvent::Key(key.clone()));
        }
        live.front
            .queue_input(InputEvent::Text(TextEvent::Chars(character.to_string())));
        live.step().map_err(|error| error.to_string())?;
        if let Some(mut key) = key {
            key.state = ButtonState::Released;
            live.front.queue_input(InputEvent::Key(key));
            live.step().map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

/// A key's press and release.
pub(super) fn tap(live: &mut Live<'_>, key: &str) -> Result<(), String> {
    super::super::tap(live, key).map_err(|error| error.to_string())
}

/// Clears the focused entry with Backspace (the dialogs start with a value) and types `text`.
pub(super) fn retype(live: &mut Live<'_>, text: &str) -> Result<(), String> {
    tap(live, "End")?;
    for _ in 0..12 {
        tap(live, "Backspace")?;
    }
    type_keys(live, text)
}

/// The entry with keyboard focus: the focused window's name and the entry's control ID.
pub(super) fn focus(front: &FrontRuntime) -> Option<(String, String)> {
    let id = front.ui.windows.focused()?;
    let window = front.ui.windows.window(id)?;
    let entry = window.tree.focused_entry()?;
    Some((
        window.name().to_owned(),
        window.tree.node(entry)?.control_id.clone(),
    ))
}

/// Whether `path` of the window `id` is that window's focused entry and the window has the keyboard.
pub(super) fn entry_focused(front: &FrontRuntime, id: WindowId, path: &str) -> bool {
    front.ui.windows.focused() == Some(id)
        && front.ui.windows.window(id).is_some_and(|window| {
            window.tree.focused_entry().is_some() && window.tree.focused_entry() == node(window, path)
        })
}

/// Whether `path` of the first visible `name` window is shown: the window, the control and every group above it.
pub(super) fn visible(front: &FrontRuntime, name: &str, path: &str) -> bool {
    window(front, name, |_| true)
        .and_then(|(_, window)| node(window, path).map(|id| window.tree.is_visible(id)))
        .unwrap_or(false)
}

/// The value a progress bar of the first visible `name` window shows.
pub(super) fn progress(front: &FrontRuntime, name: &str, path: &str) -> Option<f64> {
    let (_, window) = window(front, name, |_| true)?;
    let id = node(window, path)?;
    match &window.tree.node(id)?.control {
        ControlState::Progress(bar) => Some(bar.value()),
        _ => None,
    }
}

/// A list of the first visible `name` window: its rows' texts and the selected row.
pub(super) fn list(front: &FrontRuntime, name: &str, path: &str) -> Option<(Vec<String>, Option<usize>)> {
    let (_, window) = window(front, name, |_| true)?;
    let id = node(window, path)?;
    match &window.tree.node(id)?.control {
        ControlState::List(list) => Some((
            list.rows().iter().map(|row| row.text.clone()).collect(),
            list.selected(),
        )),
        _ => None,
    }
}

/// The rectangle on the screen of `path` in the first visible `name` window.
pub(super) fn rect(front: &FrontRuntime, name: &str, path: &str) -> Option<[i32; 4]> {
    let (_, window) = window(front, name, |_| true)?;
    let id = node(window, path)?;
    Some(window.tree.node(id)?.rect)
}

/// The zone the player is in.
pub(super) fn zone(front: &FrontRuntime) -> Option<u16> {
    front.world_player().map(|player| player.zone)
}

/// The text of the posted box with `text_id`.
pub(super) fn box_text(front: &FrontRuntime, text_id: &str) -> Option<String> {
    front
        .state()
        .boxes
        .iter()
        .find(|posted| posted.text_id == text_id)
        .map(|posted| posted.text.clone())
}
