//! A ranking board (CSC-090A, Q-2432): one window for several rankings, with a title chooser, the names of the top
//! three, rows scrolled by one entry over all pages, the own place and an arrow for how it moved.

use std::{
    cell::OnceCell,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use cs_formats::strings::format::Value;
use cs_profile::engine::ui_bindings::social::{BOARD_INFORMATION, RankingBoard, ranking_board};
use cs_ui::{
    UiEvent, UiFrame,
    controls::list::Row,
    windows::{WindowId, WindowManager},
};

use super::{OwnRank, RankEntry, Reply};
use crate::front::FrontRuntime;

/// CSC-091: a window shown again within this many seconds of its last answer re-uses it.
const REUSE: f64 = 60.0;

/// CSC-090A: the board's chosen title, the lists it has asked for and where its rows are scrolled to.
#[derive(Debug, Default)]
pub(in crate::front) struct State {
    /// `rankings.board`, read once a world entry.
    config: OnceCell<Option<Arc<RankingBoard>>>,
    /// The window, once opened.
    id: Option<WindowId>,
    /// The chosen title: the first at first, later the last one used in this session.
    chosen: usize,
    /// The ranking whose list is shown; what is shown stays until the chosen ranking's answer.
    shown: Option<u8>,
    /// The chosen ranking's first page is to be asked for (CSC-091).
    refresh: bool,
    lists: BTreeMap<u8, List>,
    /// The first entry shown in the rows, over all pages.
    first: usize,
    wheel: f32,
}

/// CSC-090A: a ranking's pages as the board has them.
#[derive(Debug, Default)]
struct List {
    /// When its first page came.
    received: f64,
    computed: u64,
    pages: u16,
    /// Entries per page, from a page that is not the last.
    size: usize,
    loaded: BTreeMap<u16, Vec<RankEntry>>,
    own: Option<OwnRank>,
    /// Pages asked for and not answered yet.
    asked: BTreeSet<u16>,
}

impl List {
    fn entry(&self, index: usize) -> Option<&RankEntry> {
        let page = u16::try_from(index.checked_div(self.size)?).ok()?;
        self.loaded.get(&page)?.get(index % self.size)
    }

    fn page_of(&self, index: usize) -> Option<u16> {
        u16::try_from(index.checked_div(self.size)?)
            .ok()
            .filter(|&page| page < self.pages)
    }

    /// The entries over all pages: exact once the last page came, else as if every page were full.
    fn len(&self) -> usize {
        let last = self.pages.saturating_sub(1);
        match self.loaded.get(&last) {
            Some(entries) => usize::from(last) * self.size + entries.len(),
            None => usize::from(self.pages) * self.size,
        }
    }
}

impl State {
    /// CSC-090A: what a new world entry keeps, the title last used in this session.
    pub(in crate::front) fn carry(&self) -> Self {
        Self {
            chosen: self.chosen,
            ..Self::default()
        }
    }

    /// CSC-090A: Escape over the focused board closes it.
    pub(in crate::front) fn escape(&self, ui: &mut WindowManager) -> bool {
        let Some(id) = self.id.filter(|&id| {
            ui.focused() == Some(id) && ui.window(id).is_some_and(|window| window.accepts_input())
        }) else {
            return false;
        };
        ui.hide(id);
        true
    }
}

impl FrontRuntime {
    /// CSC-090A: `rankings.board` while the package has its window; otherwise there is no board.
    fn board_config(&self) -> Option<Arc<RankingBoard>> {
        let config = self
            .clan
            .rankings
            .board
            .config
            .get_or_init(|| ranking_board(&self.content.profile).map(Arc::new))
            .clone()?;
        self.clan_window(&config.window).is_some().then_some(config)
    }

    /// CSC-090A (Q-2432): the action `window` with the board's name opens it, and closes it when shown unless the
    /// action only opens. False for another name or without the board, so the action does what it did.
    pub(in crate::front) fn ranking_board_window(&mut self, name: &str, toggle: bool) -> bool {
        let Some(config) = self.board_config().filter(|config| config.window == name) else {
            return false;
        };
        if self.clan_visible(name) {
            if toggle {
                self.clan_hide(name);
            }
            return true;
        }
        self.clan.rankings.board.id = self.clan_window(name);
        self.clan_control_show(name, &config.chooser.group, false);
        let titles = config
            .titles
            .iter()
            .map(|title| Row::new(self.clan_string(&title.title, &[]).unwrap_or_default()))
            .collect();
        self.clan_set_rows(name, &[config.chooser.list.as_str()], &[titles]);
        let chosen = self
            .clan
            .rankings
            .board
            .chosen
            .min(config.titles.len().saturating_sub(1));
        self.board_choose(&config, chosen);
        self.clan_show(name, false);
        self.board_tick();
        self.board_render(&config);
        true
    }

    /// CSC-090A: choosing a title writes `current` and `information_0` to `_2` and asks for its ranking, or, within
    /// 60 s of that ranking's last answer, shows it again (CSC-091).
    fn board_choose(&mut self, config: &RankingBoard, index: usize) {
        let Some(title) = config.titles.get(index) else {
            return;
        };
        let window = config.window.as_str();
        let current = self.clan_string(&title.title, &[]).unwrap_or_default();
        let information: Vec<_> = (0..BOARD_INFORMATION.len())
            .map(|n| {
                title
                    .info
                    .get(n)
                    .and_then(|id| self.clan_string(id, &[]))
                    .unwrap_or_default()
            })
            .collect();
        self.clan_set_text(window, &config.chooser.current, current);
        for (control, value) in BOARD_INFORMATION.into_iter().zip(information) {
            self.clan_set_text(window, control, value);
        }
        self.clan_list_position(window, &[config.chooser.list.as_str()], Some(index), 0);
        let now = self.time.now;
        let board = &mut self.clan.rankings.board;
        board.chosen = index;
        let list = board.lists.entry(title.ranking).or_default();
        if list.loaded.contains_key(&0) && now - list.received <= REUSE {
            board.refresh = false;
            board_show(board, title.ranking);
        } else {
            // A request lost on the way is asked for again.
            list.asked.clear();
            board.refresh = true;
        }
    }

    /// CSC-090A: the page the board needs next: the chosen ranking's first page when it is to be asked for, else the
    /// first page of the top three and of the rows in view that has not come and is not asked for.
    fn board_wish(&self, config: &RankingBoard) -> Option<(u8, u16)> {
        let board = &self.clan.rankings.board;
        let ranking = config.titles.get(board.chosen)?.ranking;
        let list = board.lists.get(&ranking);
        let asked = |page| list.is_some_and(|list| list.asked.contains(&page));
        if board.refresh || board.shown != Some(ranking) {
            return (board.refresh && !asked(0)).then_some((ranking, 0));
        }
        let list = list?;
        if !list.loaded.contains_key(&0) {
            return (!asked(0)).then_some((ranking, 0));
        }
        (0..3)
            .chain((0..config.rows.len()).map(|row| board.first + row))
            .filter(|&index| index < list.len())
            .filter_map(|index| list.page_of(index))
            .find(|page| !list.loaded.contains_key(page) && !asked(*page))
            .map(|page| (ranking, page))
    }

    /// CSC-090A, CSC-091: while the board shows, the page it needs is asked for through the gate `ranking`; one the
    /// gate holds back is asked for when it opens. A partitioned ranking is asked for with the own nation.
    pub(super) fn board_tick(&mut self) {
        let Some(config) = self.board_config() else {
            return;
        };
        if !self.clan_visible(&config.window) {
            return;
        }
        let Some((ranking, page)) = self.board_wish(&config) else {
            return;
        };
        let nation = self
            .world_player()
            .map_or(0, |player| player.character.summary.nation);
        if self.send_ranking(ranking, nation, page) {
            let list = self.clan.rankings.board.lists.entry(ranking).or_default();
            list.asked.insert(page);
        }
    }

    /// CSC-090A: an answer to a page the board asked for. A new computing drops the pages of the one before; the
    /// chosen ranking's first page shows it.
    pub(super) fn board_observe(&mut self, message: &Reply) {
        let Reply::RankingPage {
            ranking,
            page,
            pages,
            computed,
            entries,
            own,
        } = message
        else {
            return;
        };
        let Some(config) = self.board_config() else {
            return;
        };
        let now = self.time.now;
        let board = &mut self.clan.rankings.board;
        // CSS-093 may clamp the page asked for, so any answer to an open request of the ranking is taken.
        let Some(list) = board.lists.get_mut(ranking).filter(|list| !list.asked.is_empty()) else {
            return;
        };
        let pages = (*pages).max(1);
        list.asked.remove(page);
        list.asked.retain(|&asked| asked < pages);
        if list.computed != *computed || list.pages != pages {
            list.loaded.clear();
            list.size = 0;
            list.computed = *computed;
            list.pages = pages;
        }
        if *page == 0 || (list.size == 0 && *page < pages - 1) {
            list.size = entries.len();
        }
        list.loaded.insert(*page, entries.clone());
        list.own.clone_from(own);
        if *page == 0 {
            list.received = now;
            if config.titles.get(board.chosen).map(|title| title.ranking) == Some(*ranking) {
                board.refresh = false;
                board_show(board, *ranking);
            }
        }
        if self.clan_visible(&config.window) {
            self.board_render(&config);
        }
    }

    /// CSC-090A (Q-2432): the window's presses: `btn_close`, the chooser's button and its list, the scroll bar and the
    /// wheel over the window, by one entry over all pages.
    pub(in crate::front) fn ranking_board_input(&mut self, frame: &UiFrame) {
        let Some(config) = self.board_config() else {
            return;
        };
        let window = config.window.as_str();
        if !self.clan_visible(window) {
            return;
        }
        let chooser = &config.chooser;
        for event in &frame.events {
            match *event {
                UiEvent::Click { node } if self.clan_hit(window, "btn_close", node) => {
                    self.clan_hide(window);
                    return;
                }
                UiEvent::Click { node } if self.clan_hit(window, &chooser.button, node) => {
                    let open = self
                        .clan_node(window, &chooser.group)
                        .zip(self.clan_window(window))
                        .and_then(|(group, id)| Some(self.ui.windows.window(id)?.tree.is_visible(group)))
                        .unwrap_or(false);
                    self.clan_control_show(window, &chooser.group, !open);
                }
                UiEvent::SelectionChanged {
                    node,
                    selected: Some(index),
                } if self.clan_hit(window, &chooser.list, node) && index < config.titles.len() => {
                    self.clan_control_show(window, &chooser.group, false);
                    self.board_choose(&config, index);
                }
                _ => {}
            }
        }
        self.board_scroll(frame, &config);
        self.board_tick();
        self.board_render(&config);
    }

    /// CSC-090A: `scroll` and the wheel over the window move the rows by one entry, as far as the last row shows the
    /// last entry.
    fn board_scroll(&mut self, frame: &UiFrame, config: &RankingBoard) {
        let window = config.window.as_str();
        let Some(id) = self.clan_window(window) else {
            return;
        };
        let bar = self.clan_node(window, &config.scroll);
        let tree = self.ui.windows.window(id).map(|window| &window.tree);
        let moved = frame.events.iter().rev().find_map(|event| match *event {
            UiEvent::ValueChanged { node, value }
                if bar.is_some()
                    && (Some(node) == bar
                        || tree
                            .and_then(|tree| tree.node(node))
                            .and_then(|node| node.parent())
                            == bar) =>
            {
                Some(usize::try_from(value).unwrap_or_default())
            }
            _ => None,
        });
        let over = frame.input.cursor.is_some_and(|point| {
            crate::items::core::window_at(&self.ui.windows, point, |_| true) == Some(id)
        });
        let board = &mut self.clan.rankings.board;
        let max = board_max(board, config);
        if let Some(first) = moved {
            board.first = first.min(max);
        } else if over && frame.camera_wheel[1].is_finite() && frame.camera_wheel[1] != 0.0 {
            let steps = board.wheel - frame.camera_wheel[1];
            board.wheel = steps.fract();
            board.first = board.first.saturating_add_signed(steps as isize).min(max);
        }
    }

    /// CSC-090A: the top three, the rows from the scroll position on, the own place, its change and arrow, and the
    /// scroll bar. Unused controls are blank; without an own place `own_none` shows and the change and arrows hide.
    fn board_render(&mut self, config: &RankingBoard) {
        let window = config.window.as_str();
        let board = &mut self.clan.rankings.board;
        let max = board_max(board, config);
        board.first = board.first.min(max);
        let first = board.first;
        let list = board.shown.and_then(|ranking| board.lists.get(&ranking));
        let name = |index| {
            list.and_then(|list| list.entry(index))
                .map(|entry| entry.name.clone())
        };
        let top: Vec<_> = (0..3).map(|index| name(index).unwrap_or_default()).collect();
        let rows: Vec<_> = (0..config.rows.len())
            .map(|row| {
                let entry = list.and_then(|list| list.entry(first + row));
                (
                    entry.map(|entry| entry.place.to_string()).unwrap_or_default(),
                    entry.map(|entry| entry.name.clone()).unwrap_or_default(),
                )
            })
            .collect();
        let own = list.map(|list| list.own.clone());
        let own_text = match &own {
            Some(Some(own)) => self
                .clan_string(&config.own.text, &[("place", Value::Int(i64::from(own.place)))])
                .unwrap_or_default(),
            Some(None) => self.clan_string(&config.own_none, &[]).unwrap_or_default(),
            None => String::new(),
        };
        for (control, value) in config.top.iter().zip(top) {
            self.clan_set_text(window, control, value);
        }
        for ((place, row), (place_text, name_text)) in config.places.iter().zip(&config.rows).zip(rows) {
            self.clan_set_text(window, place, place_text);
            self.clan_set_text(window, row, name_text);
        }
        self.clan_set_text(window, &config.own.control, own_text);
        let change = own.flatten().map(|own| own.change);
        self.clan_set_text(
            window,
            &config.change,
            change
                .map(|change| change.unsigned_abs().to_string())
                .unwrap_or_default(),
        );
        self.clan_control_show(window, &config.change, change.is_some());
        // CSS-091: `change` is the previous place less the new one, so above 0 moved up.
        let arrow = change.map(|change| match change.signum() {
            1 => 0,
            0 => 1,
            _ => 2,
        });
        for (index, control) in config.arrows.iter().enumerate() {
            self.clan_control_show(window, control, arrow == Some(index));
        }
        self.clan_slider(window, &config.scroll, first, max, false);
    }
}

/// CSC-090A: the last scroll position, where the last row shows the last entry.
fn board_max(board: &State, config: &RankingBoard) -> usize {
    board
        .shown
        .and_then(|ranking| board.lists.get(&ranking))
        .map_or(0, |list| list.len().saturating_sub(config.rows.len()))
}

/// CSC-090A: shows `ranking`'s list; another ranking's starts at its first entry.
fn board_show(board: &mut State, ranking: u8) {
    if board.shown != Some(ranking) {
        board.first = 0;
        board.wheel = 0.0;
    }
    board.shown = Some(ranking);
}

#[cfg(test)]
#[path = "ranking_board_tests.rs"]
mod tests;
