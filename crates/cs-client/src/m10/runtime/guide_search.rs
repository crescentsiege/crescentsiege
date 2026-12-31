//! The quest guide's search modes, its list of matches, its page entry (NQP-048, Q-2501) and the entry's hint
//! (Q-2525). Each control is optional: without them the guide searches by level only, as before.

use std::collections::BTreeSet;

use cs_formats::strings::player::fold_case;
use cs_ui::controls::list;

use super::*;

/// What `btn_check` and Enter search for (Q-2501).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(in crate::front) enum GuideMode {
    /// The entered level (NQP-048).
    #[default]
    Level,
    /// The quests of the player's own level under the entered journal heading.
    Place,
    /// The page of the quest whose title is entered, among the quests of the player's own level.
    Name,
}

/// The guide's search state, kept while the journal is closed: a shown tab starts in the mode last used.
#[derive(Debug, Default)]
pub(in crate::front) struct GuideSearch {
    pub(super) mode: GuideMode,
    /// The entry text `list_matches` was last filled for: the list changes only when the text does.
    seen: String,
    /// The texts `list_matches` shows, in its row order.
    matches: Vec<String>,
}

const MODES: [(&str, GuideMode); 3] = [
    ("btn_mode_level", GuideMode::Level),
    ("btn_mode_place", GuideMode::Place),
    ("btn_mode_name", GuideMode::Name),
];

/// The hint over `edit_level` (Q-2525).
const HINT: &str = "text_hint";

impl GuideMode {
    /// The string `text_hint` reads in this mode (Q-2525).
    fn hint(self) -> &'static str {
        match self {
            Self::Level => "quests.guide.hint.level",
            Self::Place => "quests.guide.hint.place",
            Self::Name => "quests.guide.hint.name",
        }
    }
}

impl FrontRuntime {
    fn nqp_player_level(&self) -> u16 {
        self.player
            .as_ref()
            .map_or(1, |player| player.character.summary.level)
    }

    /// The text in `edit_level`.
    fn nqp_guide_entry(&self) -> String {
        self.nqp_control(JOURNAL, "edit_level")
            .zip(self.nqp_window(JOURNAL))
            .and_then(|(id, window)| self.ui.windows.window(window)?.tree.node(id)?.text.clone())
            .unwrap_or_default()
    }

    /// A quest's journal heading: its `order`, its ID and its title (NQP-048).
    pub(super) fn nqp_quest_heading(&self, quest: RowRef<'_>) -> Option<(u64, u64, String)> {
        let id = number(quest.get("heading"))?;
        let row = self.content.tables.get("quest_headings")?.get(id as u32)?;
        Some((
            number(row.get("order")).unwrap_or_default(),
            id,
            self.nqp_row_text(row, "title"),
        ))
    }

    /// The guide as the journal opens: the player's level in the entry in `level` mode, an empty entry in the others,
    /// and the player's level searched.
    pub(super) fn reset_nqp_guide(&mut self) {
        let level = self.nqp_player_level();
        let text = if self.nqp.quests.search.mode == GuideMode::Level {
            level.to_string()
        } else {
            String::new()
        };
        self.set_nqp_guide_entry(text);
        self.search_nqp_guide(level);
    }

    /// A shown tab starts with the modes closed and no list of matches, in the mode last used.
    pub(super) fn nqp_guide_tab_shown(&mut self) {
        self.show_nqp_guide_modes(false);
        self.nqp.quests.search.seen = self.nqp_guide_entry();
        self.nqp_hidden(JOURNAL, "group_matches", true);
        self.set_nqp_entry_digits("edit_level", self.nqp_guide_digits());
        self.sync_nqp_guide_hint();
    }

    /// Q-2525: `text_hint` shows while `edit_level` is empty, with the keyboard or without, and is hidden while it
    /// holds any text. It reads the mode's string, in the session language, then the default one; without that
    /// string it keeps the layout's text.
    fn sync_nqp_guide_hint(&mut self) {
        let Some((id, window)) = self.nqp_control(JOURNAL, HINT).zip(self.nqp_window(JOURNAL)) else {
            return;
        };
        let empty = self.nqp_guide_entry().is_empty();
        let text = self.helper_optional_text(self.nqp.quests.search.mode.hint());
        self.nqp_hidden(JOURNAL, HINT, !empty);
        if let Some(node) = self
            .ui
            .windows
            .window_mut(window)
            .and_then(|window| window.tree.node_mut(id))
            && node.text != text
        {
            node.text = text;
            if let ControlState::Text(state) = &mut node.control {
                state.spans = None;
                state.first_line = 0;
            }
        }
    }

    /// The mode buttons, the mode group and a click on a match.
    pub(super) fn nqp_guide_modes_input(&mut self, frame: &UiFrame) {
        if self.nqp_clicked(frame, JOURNAL, "btn_modes_open") {
            self.show_nqp_guide_modes(true);
        } else if self.nqp_clicked(frame, JOURNAL, "btn_modes_close") {
            self.show_nqp_guide_modes(false);
        }
        if let Some(&(_, mode)) = MODES
            .iter()
            .find(|(role, _)| self.nqp_clicked(frame, JOURNAL, role))
        {
            self.choose_nqp_guide_mode(mode);
        }
        let list = self.nqp_control(JOURNAL, "list_matches");
        let picked = frame.events.iter().find_map(|event| match event {
            UiEvent::SelectionChanged {
                node,
                selected: Some(row),
            } if Some(*node) == list => self.nqp.quests.search.matches.get(*row).cloned(),
            _ => None,
        });
        if let Some(text) = picked {
            // The pick goes into the entry and the list closes until the text changes again.
            self.set_nqp_guide_entry(text);
        }
    }

    /// `btn_modes_open` shows the mode group and `btn_modes_close` hides it; only the one that applies is shown.
    fn show_nqp_guide_modes(&mut self, open: bool) {
        self.nqp_hidden(JOURNAL, "group_modes", !open);
        self.nqp_hidden(JOURNAL, "btn_modes_open", open);
        self.nqp_hidden(JOURNAL, "btn_modes_close", !open);
    }

    /// A mode button closes the group and empties the entry; `level` puts the player's level back and searches it,
    /// and `name` lists the quests of the player's own level.
    fn choose_nqp_guide_mode(&mut self, mode: GuideMode) {
        self.nqp.quests.search.mode = mode;
        self.show_nqp_guide_modes(false);
        let level = self.nqp_player_level();
        match mode {
            GuideMode::Level => {
                self.set_nqp_guide_entry(level.to_string());
                self.search_nqp_guide(level);
            }
            GuideMode::Place => self.set_nqp_guide_entry(String::new()),
            GuideMode::Name => {
                self.set_nqp_guide_entry(String::new());
                self.search_nqp_guide(level);
            }
        }
    }

    /// `btn_check` or Enter in `place` or `name` mode. The entered text must be a heading or title as it is; the
    /// entry is emptied after the search, whether it found one or not.
    pub(super) fn search_nqp_guide_text(&mut self, mode: GuideMode) {
        let text = self.nqp_guide_entry();
        self.set_nqp_guide_entry(String::new());
        if text.is_empty() {
            return;
        }
        match mode {
            GuideMode::Level => {}
            GuideMode::Place => {
                let found: Vec<_> = self
                    .nqp_guide_quests(self.nqp_player_level())
                    .into_iter()
                    .filter(|&id| {
                        self.nqp_quest(id)
                            .and_then(|quest| self.nqp_quest_heading(quest))
                            .is_some_and(|(_, _, heading)| heading == text)
                    })
                    .collect();
                // No such heading leaves the list.
                if !found.is_empty() {
                    self.nqp.quests.guide = found;
                    self.nqp.quests.guide_page = 0;
                    self.draw_nqp_guide();
                }
            }
            GuideMode::Name => {
                let index = self.nqp.quests.guide.iter().position(|&id| {
                    self.nqp_quest(id)
                        .is_some_and(|quest| self.nqp_quest_text(quest, GiverValue::Title) == text)
                });
                // None leaves the page.
                if let Some(index) = index {
                    self.nqp.quests.guide_page = index / self.nqp_guide_size();
                    self.draw_nqp_guide();
                }
            }
        }
    }

    /// While the entry's text is not empty in `place` or `name` mode, `list_matches` in `group_matches` shows the
    /// headings or titles of the player's own level that contain it, case ignored; the group is hidden with no
    /// match, an empty entry or in `level` mode. Drawn again only when the text changes.
    pub(super) fn refresh_nqp_guide_matches(&mut self) {
        let text = self.nqp_guide_entry();
        if text == self.nqp.quests.search.seen {
            return;
        }
        let mode = self.nqp.quests.search.mode;
        let matches = if text.is_empty() || mode == GuideMode::Level {
            Vec::new()
        } else {
            self.nqp_guide_match_texts(mode, &text)
        };
        self.nqp.quests.search.seen = text;
        self.set_nqp_guide_matches(matches);
        // Q-2525: typing in or erasing the entry shows or hides its hint.
        self.sync_nqp_guide_hint();
    }

    fn nqp_guide_match_texts(&self, mode: GuideMode, text: &str) -> Vec<String> {
        let quests = self.nqp_guide_quests(self.nqp_player_level());
        let rows = quests.iter().filter_map(|&id| self.nqp_quest(id));
        let mut texts: Vec<String> = match mode {
            GuideMode::Level => return Vec::new(),
            // Headings in the journal's order (their `order`, then ID).
            GuideMode::Place => {
                let mut headings: Vec<_> = rows.filter_map(|quest| self.nqp_quest_heading(quest)).collect();
                headings.sort();
                headings.into_iter().map(|(_, _, title)| title).collect()
            }
            // Titles in the guide's order, as the player sees them (Q-2618).
            GuideMode::Name => rows
                .map(|quest| self.nqp_quest_text(quest, GiverValue::Title))
                .collect(),
        };
        let needle = fold_case(text);
        let mut seen = BTreeSet::new();
        texts.retain(|candidate| {
            !candidate.is_empty()
                && fold_case(candidate).contains(needle.as_ref())
                && seen.insert(candidate.clone())
        });
        texts
    }

    fn set_nqp_guide_matches(&mut self, matches: Vec<String>) {
        let hidden = matches.is_empty();
        if let Some(id) = self.nqp_control(JOURNAL, "list_matches")
            && let Some(node) = self
                .nqp_window(JOURNAL)
                .and_then(|window| self.ui.windows.window_mut(window))
                .and_then(|window| window.tree.node_mut(id))
            && let ControlState::List(state) = &mut node.control
        {
            state.set_rows(matches.iter().cloned().map(list::Row::new).collect());
            state.set_first_row(0);
            // A click on the same row again is a new pick.
            state.set_selected(None);
        }
        self.nqp.quests.search.matches = matches;
        self.nqp_hidden(JOURNAL, "group_matches", hidden);
    }

    /// Puts `text` in `edit_level` with no list of matches, in the current mode's characters.
    fn set_nqp_guide_entry(&mut self, text: String) {
        self.nqp.quests.search.seen.clone_from(&text);
        self.nqp_set_text(JOURNAL, "edit_level", text);
        self.set_nqp_guide_matches(Vec::new());
        self.set_nqp_entry_digits("edit_level", self.nqp_guide_digits());
        // Q-2525: the journal opening, a mode, a search that empties the entry and a pick show or hide the hint.
        self.sync_nqp_guide_hint();
    }

    /// `edit_level` takes the layout's characters in `level` mode, and any characters in the others.
    fn nqp_guide_digits(&self) -> Option<bool> {
        (self.nqp.quests.search.mode != GuideMode::Level).then_some(false)
    }

    /// Sets an entry's digits-only flag, or with `None` puts the layout's back.
    pub(super) fn set_nqp_entry_digits(&mut self, role: &str, digits: Option<bool>) {
        let Some((id, window)) = self.nqp_control(JOURNAL, role).zip(self.nqp_window(JOURNAL)) else {
            return;
        };
        let Some(live) = self.ui.windows.window(window) else {
            return;
        };
        let digits = digits.or_else(|| {
            let layout = self.ui.windows.layout(live.layout_asset()?)?;
            match &layout_node(&live.tree, &layout.root, id)?.kind {
                NodeKind::Entry(spec) => Some(spec.digits),
                _ => None,
            }
        });
        if let Some(digits) = digits
            && let Some(node) = self
                .ui
                .windows
                .window_mut(window)
                .and_then(|window| window.tree.node_mut(id))
            && let NodeKind::Entry(spec) = &mut node.kind
        {
            spec.digits = digits;
        }
    }

    /// The page entered in `edit_page` while it has the keyboard, zero-based and limited to the pages there are;
    /// `None` without the entry, the keyboard, a number in it or pages.
    pub(super) fn nqp_guide_page_entry(&self, pages: usize) -> Option<usize> {
        let id = self.nqp_control(JOURNAL, "edit_page")?;
        let tree = &self.ui.windows.window(self.nqp_window(JOURNAL)?)?.tree;
        if tree.focused_entry() != Some(id) {
            return None;
        }
        let text = tree.node(id)?.text.as_deref()?.trim();
        if pages == 0 || text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        // A number too long to read is past the last page.
        let page = text.parse::<u64>().unwrap_or(u64::MAX);
        Some((page.clamp(1, pages as u64) - 1) as usize)
    }
}
