//! Nation selection and confirmation (GST-070 to GST-073) and its pages (GST-071A).

use std::collections::BTreeSet;

use cs_formats::table::Value;
use cs_profile::engine::front::{NATION_PAGE_FADE, nation_pages};
use cs_ui::{
    BoxAnswer, NodeId, UiBehaviour, UiFrame,
    controls::Controls,
    cursor::{CursorMode, CursorState},
    draw::{UiDrawList, UiTexture},
    input::NamedKey,
    placement::select_layout,
    tree::UiTree,
    windows::WindowId,
};

use super::world_list::clicked;
use crate::front::{FrontRuntime, Screen, ScreenAction, roles::PostedBox};

/// GST-071A: with `front.nation.pages`, the nation whose page shows and a turn under way.
#[derive(Debug, Default)]
pub(in crate::front) struct NationPages {
    /// The page shown: the nation turned to during a turn.
    page: Option<u32>,
    /// A turn: the nation whose page is left and when the turn started.
    turn: Option<(u32, f64)>,
}

/// GST-071A: what a frame of a page turn draws in the nation window.
#[derive(Debug, Clone, Copy)]
pub(in crate::front) struct NationTurn {
    root: NodeId,
    left: NodeId,
    new: NodeId,
    /// a = elapsed ÷ `front.nation.page_fade`.
    a: f64,
}

impl NationTurn {
    /// The nation window first without its pages, then the page left at opacity 1 − a, then the new page over it at
    /// opacity a with its texts at full opacity. Any other window draws as usual.
    pub(in crate::front) fn paint(&self, controls: &mut Controls, tree: &UiTree, list: &mut UiDrawList) {
        if tree.root() != Some(self.root) {
            controls.draw_tree(tree, list);
            return;
        }
        let mut draw = |root: NodeId, skip: &[NodeId], list: &mut UiDrawList| {
            if let Err(error) = controls.draw_control_tree(tree, root, skip, list) {
                tracing::warn!(%error, "nation page draw failed");
            }
        };
        draw(self.root, &[self.left, self.new], list);
        for (page, opacity, keep_text) in [(self.left, 1.0 - self.a, false), (self.new, self.a, true)] {
            let start = list.quads.len();
            draw(page, &[], list);
            fade(list.quads.iter_mut().skip(start), opacity, keep_text);
        }
    }
}

/// Scales the quads' alpha by `opacity`, leaving text (glyph quads) at its own when `keep_text`.
fn fade<'a>(quads: impl Iterator<Item = &'a mut cs_ui::draw::UiQuad>, opacity: f64, keep_text: bool) {
    let opacity = opacity.clamp(0.0, 1.0);
    for quad in quads {
        if keep_text && matches!(quad.texture, UiTexture::GlyphAtlas(_)) {
            continue;
        }
        let alpha = (f64::from(quad.colour >> 24) * opacity).round() as u32;
        quad.colour = (alpha << 24) | (quad.colour & 0x00ff_ffff);
    }
}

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
            // GST-071A: the screen opens on the first nation's page on every entry.
            if nation_pages(&self.content.profile) {
                self.nation_pages = NationPages {
                    page: self
                        .content
                        .profile
                        .front_data()
                        .creation
                        .nation_ids()
                        .first()
                        .copied(),
                    turn: None,
                };
                self.show_nation_pages(window);
            }
        }
    }

    /// GST-071A: each nation's page control, in the nations table's order.
    fn nation_page_nodes(&mut self, window: WindowId) -> Vec<(u32, NodeId)> {
        self.content
            .profile
            .front_data()
            .creation
            .nation_ids()
            .into_iter()
            .filter_map(|nation| Some((nation, self.control(window, &format!("page.{nation}"))?)))
            .collect()
    }

    /// GST-071A: the page shown (and during a turn the page left) is visible, the other pages are hidden, and so is
    /// every control of the window outside the pages.
    fn show_nation_pages(&mut self, window: WindowId) {
        let pages = self.nation_page_nodes(window);
        let shown = [
            self.nation_pages.page,
            self.nation_pages.turn.map(|(left, _)| left),
        ];
        let Some(tree) = self.ui.windows.window_mut(window).map(|window| &mut window.tree) else {
            return;
        };
        let page_ids: BTreeSet<NodeId> = pages.iter().map(|(_, id)| *id).collect();
        let holders: BTreeSet<NodeId> = page_ids
            .iter()
            .flat_map(|&id| {
                std::iter::successors(tree.node(id).and_then(|node| node.parent()), |&id| {
                    tree.node(id)?.parent()
                })
            })
            .collect();
        let outside: Vec<NodeId> = holders
            .iter()
            .filter_map(|&id| tree.node(id))
            .flat_map(|node| node.children().iter().copied())
            .filter(|child| !holders.contains(child) && !page_ids.contains(child))
            .collect();
        for id in outside {
            tree.set_hidden(id, true);
        }
        for (nation, id) in pages {
            tree.set_hidden(id, !shown.contains(&Some(nation)));
        }
    }

    /// GST-071A: `next.{nation}` turns to the next nation's page, the last page's to the first. The turn takes
    /// `front.nation.page_fade` seconds, during which no control of the window takes a press.
    fn turn_nation_page(&mut self, window: WindowId) {
        let nations = self.content.profile.front_data().creation.nation_ids();
        let Some(left) = self.nation_pages.page else {
            return;
        };
        let Some(index) = nations.iter().position(|&nation| nation == left) else {
            return;
        };
        let Some(&next) = nations
            .get((index + 1) % nations.len())
            .filter(|&&next| next != left)
        else {
            return;
        };
        let fade = self.content.profile.float(NATION_PAGE_FADE).unwrap_or(3.0);
        self.nation_pages = NationPages {
            page: Some(next),
            turn: (fade > 0.0).then_some((left, self.time.now)),
        };
        self.ui
            .windows
            .suspend_pointer(window, self.nation_pages.turn.is_some());
        self.show_nation_pages(window);
    }

    /// GST-071A: with `front.nation.pages`, the nation whose page shows (during a turn the one turned to) and whether a
    /// turn is under way; `None` without pages.
    pub fn nation_page(&self) -> Option<(u32, bool)> {
        let page = self.nation_pages.page?;
        Some((page, self.nation_pages.turn.is_some()))
    }

    /// GST-071A, once per nation-select frame: a turn ends once its time has passed, leaving the new page alone.
    pub(in crate::front) fn tick_nation(&mut self) {
        let Some((_, started)) = self.nation_pages.turn else {
            return;
        };
        let fade = self.content.profile.float(NATION_PAGE_FADE).unwrap_or(3.0);
        if self.time.now - started < fade {
            return;
        }
        self.nation_pages.turn = None;
        if let Some(window) = self.ui.windows.named_window("nation_select") {
            self.ui.windows.suspend_pointer(window, false);
            self.show_nation_pages(window);
        }
    }

    /// GST-071A: the turn this frame draws, with a = elapsed ÷ `front.nation.page_fade`.
    pub(in crate::front) fn nation_turn(&mut self) -> Option<NationTurn> {
        if self.screen != Screen::NationSelect {
            return None;
        }
        let (left, started) = self.nation_pages.turn?;
        let new = self.nation_pages.page?;
        let window = self.ui.windows.named_window("nation_select")?;
        let root = self.ui.windows.window(window)?.tree.root()?;
        let left = self.control(window, &format!("page.{left}"))?;
        let new = self.control(window, &format!("page.{new}"))?;
        let fade = self.content.profile.float(NATION_PAGE_FADE).unwrap_or(3.0);
        Some(NationTurn {
            root,
            left,
            new,
            a: ((self.time.now - started) / fade).clamp(0.0, 1.0),
        })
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
            || self.nation_pages.turn.is_some()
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
            if nation_pages(&self.content.profile) {
                // GST-071A: a press during a turn is lost.
                if self.nation_pages.turn.is_some() {
                    return;
                }
                for nation in self.content.profile.front_data().creation.nation_ids() {
                    if self
                        .control(window, &format!("next.{nation}"))
                        .is_some_and(|id| clicked(frame, id))
                    {
                        self.turn_nation_page(window);
                        return;
                    }
                    // `back.{nation}`, the page's own, does what `back` does (GST-072).
                    if self
                        .control(window, &format!("back.{nation}"))
                        .is_some_and(|id| clicked(frame, id))
                    {
                        self.queue_action(ScreenAction::NationBack);
                        return;
                    }
                }
            }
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
