//! Command list rows and argument prompt (HLP-040 to HLP-043).

use cs_formats::{layout::TextValue, strings::format::Value};
use cs_profile::engine::hud::{self, Command, Prompt, WindowRole};
use cs_ui::{
    NodeId, UiEvent, UiFrame,
    controls::{ControlState, list::Row},
    input::{ButtonState, KeyboardEvent, LogicalKey, NamedKey},
    tree::UiTree,
    windows::WindowManager,
};

use crate::hud::{
    Text,
    windows::{Lookup, Windows, set_text},
};

#[derive(Debug, Default)]
pub(in crate::hud) struct CommandList {
    open: bool,
    category: usize,
    commands_focused: bool,
    gm_level: u8,
    pending: Option<String>,
    keys: Vec<NamedKey>,
    selection: Option<usize>,
}

fn listed_commands(
    rows: &[Command],
    category: Option<usize>,
    gm_level: u8,
) -> impl Iterator<Item = &Command> + Clone {
    rows.iter().filter(move |row| {
        Some(usize::from(row.category)) == category && row.listed && row.gm_level <= gm_level
    })
}

fn list_row(
    text: Text<'_>,
    label: String,
    colour: u32,
    tooltip: Option<&str>,
    args: &[(&str, Value<'_>)],
) -> Row {
    let tooltip = tooltip
        .and_then(|id| text.optional_format(id, args))
        .map(TextValue::Literal);
    Row {
        text: label,
        colour,
        tooltip,
    }
}

fn list(tree: &mut UiTree, id: Option<NodeId>) -> Option<&mut cs_ui::controls::list::List> {
    match &mut tree.node_mut(id?)?.control {
        ControlState::List(list) => Some(list),
        _ => None,
    }
}

fn key_press(frame: &UiFrame, expected: NamedKey) -> bool {
    frame.unhandled_keyboard.iter().any(|event| {
        matches!(event, KeyboardEvent::Key(key)
        if key.state == ButtonState::Pressed && key.logical == LogicalKey::Named(expected))
    })
}

impl CommandList {
    pub(in crate::hud) fn key(
        &mut self,
        ui: &WindowManager,
        windows: &Windows,
        event: &KeyboardEvent,
    ) -> bool {
        let Some(id) = windows.id(WindowRole::CommandList) else {
            return false;
        };
        if ui.focused() != Some(id) {
            return false;
        }
        let KeyboardEvent::Key(event) = event else {
            return false;
        };
        let LogicalKey::Named(
            key @ (NamedKey::Enter
            | NamedKey::Escape
            | NamedKey::ArrowUp
            | NamedKey::ArrowDown
            | NamedKey::Tab),
        ) = event.logical
        else {
            return false;
        };
        if event.state == ButtonState::Pressed {
            self.keys.push(key);
        }
        true
    }

    pub(in crate::hud) fn update(
        &mut self,
        ui: &mut WindowManager,
        windows: &Windows,
        text: Text<'_>,
        settings: &hud::HudSettings,
        frame: &mut UiFrame,
        (player, player_target): (crate::hud::Player, bool),
    ) -> Option<String> {
        use WindowRole::{CommandList as List, CommandPrompt as Argument};
        let gm_level = player.gm_level;

        let keys = std::mem::take(&mut self.keys);
        let pressed = |key| keys.contains(&key) || key_press(frame, key);
        if !windows
            .id(List)
            .and_then(|id| ui.window(id))
            .is_some_and(|window| window.accepts_input())
        {
            self.open = false;
            self.pending = None;
            windows.show(ui, Argument, false);
            return None;
        }

        if windows.visible(ui, Argument) {
            let closed = windows.tree(ui, List).is_some_and(|tree| {
                clicked(
                    frame,
                    Lookup::new(text.profile, List, tree, None).find(tree, "btn_close"),
                )
            });
            if closed {
                windows.show(ui, Argument, false);
                windows.show(ui, List, false);
                self.open = false;
                self.pending = None;
                return None;
            }
            return self.prompt_input(ui, windows, text, frame);
        }
        self.pending = None;

        let focused = ui.focused() == windows.id(List);
        if focused && pressed(NamedKey::Escape) {
            windows.show(ui, List, false);
            self.open = false;
            return None;
        }

        let tree = windows.tree_mut(ui, List)?;
        let lookup = Lookup::new(text.profile, List, tree, None);
        let categories = lookup.find(tree, "list_categories");
        let commands = lookup.find(tree, "list_commands");
        for node in [categories, commands].into_iter().flatten() {
            if let Some(node) = tree.node_mut(node) {
                node.tooltip_colour = Some(settings.cmd_tooltip_colour);
            }
        }
        if clicked(frame, lookup.find(tree, "btn_close")) {
            windows.show(ui, List, false);
            self.open = false;
            return None;
        }

        let category_rows = hud::command_categories(text.profile);
        let profiles = hud::commands(text.profile);
        let reopen = !self.open;
        if reopen {
            self.open = true;
            self.commands_focused = false;
            self.category = self.category.min(category_rows.len().saturating_sub(1));
            if let Some(list) = list(tree, categories) {
                list.spacing = text.profile.int("hlp.cmd.row_gap").unwrap_or(2) as i32;
                list.set_rows(
                    category_rows
                        .iter()
                        .map(|row| {
                            list_row(
                                text,
                                text.format(&row.text, &[]),
                                settings.cmd_category_colour,
                                row.tooltip.as_deref(),
                                &[],
                            )
                        })
                        .collect(),
                );
                list.set_selected(Some(self.category));
            }
        }
        if frame.input.left.press
            && let Some(point) = frame.input.cursor
        {
            for (id, commands) in [(categories, false), (commands, true)] {
                if id
                    .and_then(|node| tree.node(node))
                    .is_some_and(|node| cs_ui::placement::contains(node.rect, point))
                {
                    self.commands_focused = commands;
                }
            }
        }
        if focused && pressed(NamedKey::Tab) {
            self.commands_focused = !self.commands_focused;
        }
        if focused {
            let wheel = frame.input.wheel[1];
            let wheel_step = if wheel.is_finite() {
                -(wheel.signum() as isize) * isize::from(wheel != 0.0)
            } else {
                0
            };
            let steps = wheel_step + isize::from(pressed(NamedKey::ArrowDown))
                - isize::from(pressed(NamedKey::ArrowUp));
            for (id, current, is_commands) in [
                (categories, Some(self.category), false),
                (commands, self.selection, true),
            ] {
                let focus = is_commands == self.commands_focused;
                if (focus && steps != 0 || wheel_step != 0)
                    && let Some(list) = list(tree, id)
                {
                    let delta = if focus { steps } else { 0 };
                    let index = current.unwrap_or_default().saturating_add_signed(delta);
                    list.set_selected(Some(index.min(list.rows().len().saturating_sub(1))));
                }
            }
        }
        for (node, is_commands) in [(categories, false), (commands, true)] {
            if let Some(list) = list(tree, node) {
                let colour = |key| text.profile.int(key).and_then(|value| u32::try_from(value).ok());
                list.selection_colour = colour("hlp.cmd.selection_colour");
                list.focus_outline = (focused && self.commands_focused == is_commands)
                    .then(|| colour("hlp.cmd.focus_colour").unwrap_or(0xffffff00));
            }
        }
        let previous = self.category;
        if let Some(index) = list(tree, categories).and_then(|list| list.selected()) {
            self.category = index;
        }
        let category = category_rows.get(self.category).map(|_| self.category);
        let eligible = listed_commands(&profiles, category, gm_level);
        let list = list(tree, commands)?;
        if reopen || previous != self.category || self.gm_level != gm_level {
            self.gm_level = gm_level;
            list.spacing = text.profile.int("hlp.cmd.row_gap").unwrap_or(2) as i32;
            list.set_rows(
                eligible
                    .clone()
                    .map(|row| {
                        let word = text.format(&row.word, &[]);
                        let args = [("word", Value::Text(&word))];
                        list_row(
                            text,
                            word.clone(),
                            settings.cmd_entry_colour,
                            row.tooltip.as_deref(),
                            &args,
                        )
                    })
                    .collect(),
            );
            list.set_first_row(0);
            list.set_selected(Some(0));
        }
        self.selection = list.selected();
        let run = focused && pressed(NamedKey::Enter);
        if focused {
            frame.camera_wheel = [0.0; 2];
        }
        let double = frame.events.iter().find_map(|event| match event {
            UiEvent::RowDoubleClick { node, row } if Some(*node) == commands => Some(*row),
            _ => None,
        });
        let selected = double.or(if run { list.selected() } else { None })?;
        let row = eligible.into_iter().nth(selected)?;
        let line = format!(
            "{}{}",
            hud::chat_command_prefix(text.profile),
            text.format(&row.word, &[])
        );
        if row.prompt == Prompt::Always || (row.prompt == Prompt::UnlessPlayerTarget && !player_target) {
            // UIS-023 (Q-2484): the prompt is a child dialog of the command list: in front of it, with its mouse and
            // keys, and hidden with it.
            let child = match (windows.id(Argument), windows.id(List)) {
                (Some(prompt), Some(list)) if windows.has_layout(ui, Argument) => {
                    ui.show_child(prompt, list, true)
                }
                _ => false,
            };
            if !child {
                windows.show(ui, Argument, true);
            }
            let tree = windows.tree_mut(ui, Argument)?;
            let lookup = Lookup::new(text.profile, Argument, tree, None);
            let label = lookup.find(tree, "txt_command");
            let entry = lookup.find(tree, "edit_arg");
            set_text(tree, label, line.clone());
            if let Some(node) = entry.and_then(|id| tree.node_mut(id)) {
                node.text = Some(String::new());
                tree.focus_entry(entry);
                self.pending = Some(line);
            } else {
                windows.show(ui, Argument, false);
            }
            None
        } else {
            Some(line)
        }
    }

    fn prompt_input(
        &mut self,
        ui: &mut WindowManager,
        windows: &Windows,
        text: Text<'_>,
        frame: &UiFrame,
    ) -> Option<String> {
        let role = WindowRole::CommandPrompt;
        let focused = ui.focused() == windows.id(role);
        let tree = windows.tree_mut(ui, role)?;
        let lookup = Lookup::new(text.profile, role, tree, None);
        if (focused && key_press(frame, NamedKey::Escape)) || clicked(frame, lookup.find(tree, "btn_cancel"))
        {
            windows.show(ui, role, false);
            self.pending = None;
            return None;
        }
        let entry = lookup.find(tree, "edit_arg");
        let submit = frame
            .events
            .iter()
            .any(|event| matches!(event, UiEvent::Submit { node } if Some(*node) == entry));
        if !submit
            && !(focused && key_press(frame, NamedKey::Enter))
            && !clicked(frame, lookup.find(tree, "btn_ok"))
        {
            return None;
        }
        let node = tree.node_mut(entry?)?;
        let arg = node.text.as_deref()?.trim();
        if arg.is_empty() {
            return None;
        }
        let line = format!("{} {arg}", self.pending.as_ref()?);
        node.text = Some(String::new());
        // The prompt stays ready for the next argument; a box with an entry that the line posts takes the keyboard
        // from it and does not give it back when it closes (UIS-050A, Q-2529).
        tree.focus_entry(entry);
        Some(line)
    }
}

fn clicked(frame: &UiFrame, id: Option<NodeId>) -> bool {
    frame
        .events
        .iter()
        .any(|event| matches!(event, UiEvent::Click { node } if Some(*node) == id))
}
