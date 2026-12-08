//! Nation selection and confirmation (GST-070 to GST-073).

use cs_formats::table::Value;
use cs_ui::{
    BoxAnswer, UiFrame,
    cursor::{CursorMode, CursorState},
    input::NamedKey,
    placement::select_layout,
    tree::UiTree,
    windows::WindowId,
};

use super::world_list::clicked;
use crate::front::{FrontRuntime, Screen, ScreenAction, roles::PostedBox};

impl FrontRuntime {
    pub(in crate::front) fn after_character_list(&mut self) {
        self.nation = self
            .slots
            .iter()
            .flatten()
            .next()
            .map(|character| character.nation);
        let profile = &self.content.profile;
        let nations = profile.front_data().creation.nation_ids();
        let choose = self.nation.is_none()
            && match profile.str("front.nation_select") {
                Some("always") => !nations.is_empty(),
                Some("never") => false,
                _ => nations.len() > 1,
            };
        if choose {
            self.request_screen(Screen::NationSelect);
        } else {
            self.nation = self.nation.or_else(|| u8::try_from(*nations.first()?).ok());
            self.request_screen(Screen::CharacterSelect);
        }
    }

    pub(in crate::front) fn nation_string(&self, nation: u32, field: &str) -> String {
        if let Some(Value::Text(id)) = self
            .content
            .profile
            .front_data()
            .creation
            .table("nations")
            .and_then(|table| table.get(nation))
            .and_then(|row| row.get(field))
        {
            self.content.format(&self.options.language, id, &[])
        } else {
            String::new()
        }
    }

    pub(in crate::front) fn enter_nation(&mut self) {
        if let Some(window) = self.open_window("nation_select", false, false) {
            self.centre_front_window(window);
            for nation in self.content.profile.front_data().creation.nation_ids() {
                let history = self.nation_string(nation, "history");
                self.set_role_text(window, &format!("nation_text.{nation}"), history);
            }
        }
    }

    pub(super) fn centre_front_window(&mut self, id: WindowId) {
        if let Some(window) = self.ui.windows.window(id) {
            let [l, t, r, b] = window.rect();
            let [width, height] = self
                .ui
                .windows
                .viewport()
                .map(|pixels| i32::try_from(pixels).unwrap_or(i32::MAX));
            self.ui.windows.move_to(
                id,
                [
                    (width - r.saturating_sub(l)) / 2,
                    (height - b.saturating_sub(t)) / 2,
                ],
            );
            self.ui.windows.focus(id);
        }
    }

    pub(in crate::front) fn choose_nation(&mut self, nation: u8) -> bool {
        if self.pending_nation.is_some()
            || !self
                .content
                .profile
                .front_data()
                .creation
                .nation_ids()
                .contains(&u32::from(nation))
        {
            return false;
        }
        if self
            .content
            .profile
            .front_data()
            .windows
            .contains_key("nation_confirm")
            && let Some(window) = self.open_window("nation_confirm", false, false)
        {
            self.centre_front_window(window);
            if let Some(owner) = self.ui.windows.named_window("nation_select") {
                self.ui.windows.attach_popup(owner, Some(window));
            }
            if let Some(posted) = PostedBox::resolve(
                &self.content,
                &self.options.language,
                "nation.confirm",
                &[],
                false,
            ) {
                self.set_role_text(window, "text", posted.text);
            }
        } else if !self.post_box("nation.confirm", &[]) {
            return false;
        }
        if let Some(window) = self.ui.windows.named_window("nation_select") {
            self.ui.windows.suspend_pointer(window, true);
        }
        self.pending_nation = Some(nation);
        true
    }

    pub(in crate::front) fn confirm_nation(&mut self, answer: BoxAnswer) -> bool {
        let Some(nation) = self.pending_nation.take() else {
            return false;
        };
        self.close_box("nation.confirm");
        self.close_window("nation_confirm");
        if let Some(window) = self.ui.windows.named_window("nation_select") {
            self.ui.windows.suspend_pointer(window, false);
        }
        if matches!(answer, BoxAnswer::Yes | BoxAnswer::Ok) {
            self.nation = Some(nation);
            self.slots.fill(None);
            self.request_screen(Screen::CharacterSelect);
        }
        true
    }

    pub(in crate::front) fn nation_input(&mut self, frame: &UiFrame) {
        if self.pending_nation.is_some() {
            if let Some(window) = self.ui.windows.named_window("nation_confirm") {
                for (role, answer) in [("ok", BoxAnswer::Ok), ("cancel", BoxAnswer::Cancel)] {
                    if self.control(window, role).is_some_and(|id| clicked(frame, id)) {
                        self.queue_action(ScreenAction::NationConfirm { answer });
                        return;
                    }
                }
            }
        } else if let Some(window) = self.ui.windows.named_window("nation_select") {
            for nation in self.content.profile.front_data().creation.nation_ids() {
                if let Ok(nation) = u8::try_from(nation)
                    && self
                        .control(window, &format!("nation_button.{nation}"))
                        .is_some_and(|id| clicked(frame, id))
                {
                    self.queue_action(ScreenAction::NationChoose { nation });
                    return;
                }
            }
            if self.control(window, "back").is_some_and(|id| clicked(frame, id)) {
                self.queue_action(ScreenAction::NationBack);
            }
        }
    }

    pub(in crate::front) fn nation_key(&self, key: &NamedKey) -> Option<ScreenAction> {
        self.pending_nation?;
        self.ui.windows.named_window("nation_confirm")?;
        Some(ScreenAction::NationConfirm {
            answer: match key {
                NamedKey::Enter => BoxAnswer::Ok,
                NamedKey::Escape => BoxAnswer::Cancel,
                _ => return None,
            },
        })
    }

    pub(in crate::front) fn bind_front_cursor(&mut self) {
        self.ui.cursor.clear_images();
        let Some(window) = self.content.profile.front_data().windows.get("cursor") else {
            return;
        };
        let [width, _] = self.ui.windows.viewport();
        let scale = self.ui.windows.scale();
        let nations = self.content.profile.front_data().creation.nation_ids();
        for nation in std::iter::once(None).chain(nations.into_iter().map(Some)) {
            let Some(layout) = select_layout(window, width, nation.unwrap_or_else(|| self.default_nation()))
                .and_then(|id| self.content.layouts.get(id))
            else {
                continue;
            };
            let tree = UiTree::new(&layout.root, scale);
            for (path, state) in CursorState::LAYOUT_IDS {
                if let Some(image) = tree.find([path]) {
                    self.ui.cursor.bind_image(nation, state, &tree, image);
                }
            }
        }
    }

    /// Apply the player's interface.cursor setting when a corresponding layout is available.
    pub fn set_front_cursor_mode(&mut self, image: bool) {
        self.ui.cursor.mode = if image && cs_profile::engine::ui::has_cursor_layout(&self.content.profile) {
            CursorMode::Image
        } else {
            CursorMode::System
        };
    }
}
