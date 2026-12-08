//! Character rename prompt bindings and the in-process stub extension (GST-130).

use std::collections::VecDeque;

use cs_formats::strings::{format::Value, player::NameRule};
use cs_profile::engine::{fonts, front::message_ids};
use cs_ui::{UiEvent, UiFrame, input::NamedKey, windows::WindowId};

use super::world_list::clicked;
use crate::front::{CharacterSummary, FrontRuntime, Screen, ScreenAction, messages::*};

/// Adds a rename requirement for a character to the offline session. Authored answers are
/// consumed in order, then the stub falls back to checking for occupied names.
#[derive(Debug)]
pub struct StubRename {
    id: u64,
    required: bool,
    answers: VecDeque<RenameResult>,
}

impl StubRename {
    pub fn new(id: u64, answers: impl IntoIterator<Item = RenameResult>) -> Self {
        Self {
            id,
            required: true,
            answers: answers.into_iter().collect(),
        }
    }

    pub(in crate::front) fn required(&self, id: u64) -> bool {
        self.required && self.id == id
    }

    pub(in crate::front) fn result(
        &self,
        id: u64,
        name: &str,
        slots: &[Option<CharacterSummary>],
    ) -> RenameResult {
        if !self.required(id) || !slots.iter().flatten().any(|character| character.id == id) {
            return RenameResult::Failed;
        }
        self.answers.front().copied().unwrap_or_else(|| {
            if slots.iter().flatten().any(|character| character.name == name) {
                RenameResult::NameTaken
            } else {
                RenameResult::Accepted
            }
        })
    }

    pub(in crate::front) fn apply(
        &mut self,
        id: u64,
        name: String,
        slots: &mut [Option<CharacterSummary>],
        result: RenameResult,
    ) {
        if !self.required(id) {
            return;
        }
        self.answers.pop_front();
        if result == RenameResult::Accepted
            && let Some(character) = slots.iter_mut().flatten().find(|character| character.id == id)
        {
            character.name = name;
            self.required = false;
        }
    }
}

pub(in crate::front) struct Rename {
    id: u64,
    window: WindowId,
    mode: Mode,
}

enum Mode {
    Entry,
    Pending(String),
    Message,
}

impl FrontRuntime {
    pub(in crate::front) fn require_rename(&mut self, id: u64) {
        if self.screen != Screen::CharacterSelect || self.select.selecting != Some(id) {
            return;
        }
        self.select.selecting = None;
        self.ui_enabled = true;
        if let Some(window) = self.open_window("rename", true, false) {
            self.centre_front_window(window);
            if let Some(bar) = self.ui.windows.named_window("character_select") {
                self.ui.windows.attach_popup(bar, Some(window));
            }
            self.rename = Some(Rename {
                id,
                window,
                mode: Mode::Entry,
            });
            self.show_rename("rename.required", true);
        }
    }

    fn show_rename(&mut self, role: &str, entry: bool) {
        let Some(rename) = &mut self.rename else { return };
        rename.mode = if entry { Mode::Entry } else { Mode::Message };
        let window = rename.window;
        let name = self
            .slots
            .iter()
            .flatten()
            .find(|character| character.id == rename.id)
            .map_or("", |character| character.name.as_str());
        let text = message_ids(&self.content.profile, role).map_or_else(String::new, |(id, _)| {
            self.content
                .format(&self.options.language, &id, &[("name", Value::Text(name))])
        });
        self.hide_role(window, "message_panel", entry);
        self.hide_role(window, "entry_panel", !entry);
        if entry {
            self.set_role_text(window, "entry_text", text);
            self.clear_entry(window, "entry_name", String::new());
            let node = self.control(window, "entry_name");
            if let Some(window) = self.ui.windows.window_mut(window) {
                window.tree.focus_entry(node);
            }
        } else {
            self.set_role_text(window, "message_text", text);
        }
    }

    pub(super) fn rename_input(&mut self, frame: &UiFrame) {
        let Some(rename) = &self.rename else { return };
        let window = rename.window;
        let action = match rename.mode {
            Mode::Entry => {
                if self
                    .control(window, "entry_cancel")
                    .is_some_and(|id| clicked(frame, id))
                {
                    Some(ScreenAction::RenameCancel)
                } else {
                    let entry = self.control(window, "entry_name");
                    let submit = entry.is_some_and(|node| frame.events.contains(&UiEvent::Submit { node }));
                    let click = self
                        .control(window, "entry_ok")
                        .is_some_and(|id| clicked(frame, id));
                    (submit || click).then(|| self.rename_submit_action(window))
                }
            }
            Mode::Message => self
                .control(window, "message_ok")
                .is_some_and(|id| clicked(frame, id))
                .then_some(ScreenAction::RenameDismiss),
            Mode::Pending(_) => None,
        };
        if let Some(action) = action {
            self.queue_action(action);
        }
    }

    pub(super) fn rename_key(&mut self, key: &NamedKey) -> Option<ScreenAction> {
        let rename = self.rename.as_ref()?;
        match (&rename.mode, key) {
            (Mode::Entry, NamedKey::Escape) => Some(ScreenAction::RenameCancel),
            (Mode::Entry, NamedKey::Enter) => Some(self.rename_submit_action(rename.window)),
            (Mode::Message, NamedKey::Escape | NamedKey::Enter) => Some(ScreenAction::RenameDismiss),
            _ => None,
        }
    }

    fn rename_submit_action(&mut self, window: WindowId) -> ScreenAction {
        let name = self
            .role_node_mut(window, "entry_name")
            .and_then(|node| node.text.clone())
            .unwrap_or_default();
        ScreenAction::RenameSubmit { name }
    }

    pub(in crate::front) fn rename_action(&mut self, action: ScreenAction) -> bool {
        let Some(rename) = &self.rename else { return false };
        match (&rename.mode, action) {
            (Mode::Entry, ScreenAction::RenameCancel) | (Mode::Message, ScreenAction::RenameDismiss) => {
                self.close_rename();
            }
            (Mode::Entry, ScreenAction::RenameSubmit { name }) => {
                self.submit_rename(rename.id, name);
            }
            _ => return false,
        }
        true
    }

    fn submit_rename(&mut self, id: u64, raw: String) {
        let name = NameRule::normalize(&raw);
        let rule = fonts::name_rule(&self.content.profile);
        if name.is_empty() {
            self.close_rename();
        } else if !rule.charset_ok(&name)
            || rule.is_forbidden(&name)
            || self
                .content
                .name_filter
                .is_blocked(fonts::NameUse::Character, &name)
        {
            self.show_rename("rename.invalid", true);
        } else if name.len() > rule.max_bytes {
            self.show_rename("rename.too_long", true);
        } else if let Some(rename) = &mut self.rename {
            rename.mode = Mode::Pending(name.clone());
            let window = rename.window;
            if let Some(window) = self.ui.windows.window_mut(window) {
                window.tree.focus_entry(None);
            }
            self.ui_enabled = false;
            self.outbox
                .push((SessionRole::World, ClientMessage::RenameCharacter { id, name }));
        }
    }

    pub(in crate::front) fn finish_rename(&mut self, id: u64, result: RenameResult) {
        let Some(rename) = self.rename.as_mut().filter(|rename| rename.id == id) else {
            return;
        };
        let Mode::Pending(name) = &mut rename.mode else {
            return;
        };
        let name = std::mem::take(name);
        self.ui_enabled = true;
        let (role, entry) = match result {
            RenameResult::Accepted => {
                if let Some(character) = self
                    .slots
                    .iter_mut()
                    .flatten()
                    .find(|character| character.id == id)
                {
                    character.name = name;
                }
                self.refresh_select_labels();
                ("rename.done", false)
            }
            RenameResult::NameTaken => ("rename.taken", true),
            RenameResult::Failed => ("rename.failed", false),
        };
        self.show_rename(role, entry);
    }

    pub(super) fn close_rename(&mut self) {
        if self.rename.take().is_some() {
            self.close_window("rename");
        }
    }
}
