//! World map page selection, finder and character-local note editing.

#[path = "notes.rs"]
mod notes;
#[path = "paint.rs"]
mod paint;

use super::*;
use crate::m10::{
    field,
    map::{self, MAP, NOTES, Note},
    profile_str,
    town::row_int,
};
use cs_formats::table::{RowRef, Value as Cell};
use cs_profile::ProfileValue;
use cs_ui::{
    controls::list::Row,
    input::{ButtonState, KeyboardEvent, LogicalKey, NamedKey},
    tree::UiTree,
};

const POPUPS: &[&str] = &[
    "grp_page_list",
    "grp_finder",
    "grp_note_edit",
    "grp_kind",
    "grp_note_tip",
    "grp_msg",
];
const ENTRY: &str = "grp_note_edit/edit_note";

#[derive(Debug, Default)]
pub(super) struct State {
    page: Option<u16>,
    open: bool,
    before_open: Vec<WindowId>,
    restore_minimap: bool,
    finder: Option<String>,
    finder_start: usize,
    finder_at: f64,
    editor: Option<Editor>,
    zone_areas: Vec<cs_formats::zone::Area>,
    cursor: Option<[f32; 2]>,
}

#[derive(Debug)]
struct Editor {
    index: Option<usize>,
    note: Note,
}

impl FrontRuntime {
    pub(in crate::front) fn helper_map_zone(&mut self, zone: &cs_formats::zone::Zone) {
        self.nqp.map.zone_areas.clone_from(&zone.areas);
    }

    pub(in crate::front) fn helper_map_before(&mut self) {
        // HUD refresh can run again after a task-bar click has shown the map and hidden the HUD.
        // Keep the snapshot from before that click until map input has processed the open.
        if !self.nqp.map.open && self.screen == Screen::World && !self.helper_map_shown() {
            self.nqp.map.before_open = self
                .ui
                .windows
                .visible()
                .filter(|(_, window)| window.name() != MAP)
                .map(|(id, _)| id)
                .collect();
        }
    }

    pub(in crate::front) fn helper_map_shown(&self) -> bool {
        self.nqp_window(MAP)
            .and_then(|id| self.ui.windows.window(id))
            .is_some_and(|window| window.accepts_input())
    }

    pub(super) fn advance_war_map(&mut self, frame: Option<&UiFrame>) {
        self.war_map_input(frame, self.nqp.map.page);
    }

    pub(super) fn helper_map_input(&mut self, frame: &mut UiFrame, escape: Option<WindowId>) {
        let Some(id) = self.nqp_window(MAP) else { return };
        if !self.helper_map_shown() {
            if std::mem::take(&mut self.nqp.map.open) {
                self.nqp.map.page = None;
                self.close_war_map();
                self.close_map_popups();
                self.input.restore_hud_after_map(&mut self.ui.windows);
                if std::mem::take(&mut self.nqp.map.restore_minimap) {
                    self.hud_window("minimap", false);
                }
                self.ui.boxes_hidden = false;
            }
            self.minimap_note_tip(frame);
            return;
        }
        if !self.nqp.map.open {
            self.nqp.map.open = true;
            let previous = std::mem::take(&mut self.nqp.map.before_open);
            self.nqp.map.restore_minimap = self
                .nqp_window("minimap")
                .is_some_and(|id| previous.contains(&id));
            self.input.hide_hud_for_map(&mut self.ui.windows, id, previous);
            self.ui.boxes_hidden = true;
            if let Some(window) = self.ui.windows.window(id) {
                let tree = &window.tree;
                let layout = tree
                    .root()
                    .and_then(|root| tree.layout_rect(root))
                    .unwrap_or(window.rect());
                let [left, top, right, bottom] = cs_ui::placement::place_root(
                    &cs_formats::layout::registry::Placement::Centre { offset: [0, 0] },
                    layout,
                    self.ui.windows.viewport(),
                    tree.scale(),
                    None,
                );
                let [x, y] = [left.max(0), top.max(0)];
                self.ui.windows.move_to(id, [x, y]);
                self.ui.windows.set_region(
                    id,
                    [
                        x,
                        y,
                        x.saturating_add(right.saturating_sub(left)),
                        y.saturating_add(bottom.saturating_sub(top)),
                    ],
                );
            }
            if let Some(page) = self.map_initial_page() {
                self.select_map_page(page);
            }
        }
        let Some(page) = self.nqp.map.page else {
            if escape == Some(id) || self.nqp_clicked(frame, MAP, "btn_close") {
                self.ui.windows.hide(id);
            }
            return;
        };
        if self.war_map_waiting() {
            if escape == Some(id) {
                self.ui.windows.hide(id);
                self.close_war_map();
            }
            return;
        }
        let focused = self.ui.windows.focused() == Some(id);
        let pressed = |key| {
            focused && frame.unhandled_keyboard.iter().any(|event| {
            matches!(event, KeyboardEvent::Key(event) if event.state == ButtonState::Pressed && event.logical == LogicalKey::Named(key))
        })
        };
        let enter = pressed(NamedKey::Enter);
        let direction = isize::from(pressed(NamedKey::ArrowDown)) - isize::from(pressed(NamedKey::ArrowUp));
        let point = frame.input.cursor.map(|point| [point.x as f32, point.y as f32]);
        self.nqp.map.cursor = point.filter(|&point| {
            focused
                && self
                    .ui
                    .windows
                    .window(id)
                    .is_some_and(|window| map::contains(window.rect().map(|value| value as f32), point))
        });
        if self.nqp_clicked(frame, MAP, "btn_close") {
            self.ui.windows.hide(id);
            return;
        }
        if self.map_shown("grp_msg") {
            if escape == Some(id) || enter || self.nqp_clicked(frame, MAP, "grp_msg/btn_msg_ok") {
                self.nqp_hidden(MAP, "grp_msg", true);
                self.focus_note_entry();
            }
            return;
        }
        if self.nqp.map.editor.is_some() {
            self.note_editor_input(frame, escape == Some(id));
            self.position_note_popups();
            return;
        }
        if escape == Some(id) {
            if self.map_shown("grp_page_list") {
                self.nqp_hidden(MAP, "grp_page_list", true);
            } else {
                self.ui.windows.hide(id);
            }
            return;
        }
        if self.nqp_clicked(frame, MAP, "btn_page_list") && self.nqp_control(MAP, "grp_page_list").is_some() {
            let was_shown = self.map_shown("grp_page_list");
            self.nqp_hidden(MAP, "grp_page_list", was_shown);
            self.nqp_hidden(MAP, "grp_finder", true);
            if !was_shown {
                self.fill_map_page_list();
            }
            return;
        }
        if self.nqp_clicked(frame, MAP, "btn_finder") && self.nqp_control(MAP, "grp_finder").is_some() {
            let was_shown = self.map_shown("grp_finder");
            self.nqp_hidden(MAP, "grp_finder", was_shown);
            self.nqp_hidden(MAP, "grp_page_list", true);
            self.nqp_hidden(MAP, "grp_note_tip", true);
            if !was_shown {
                self.map_finder(frame, 0, false);
            }
            return;
        }
        if self.map_shown("grp_page_list") {
            self.map_page_list_input(frame, direction, enter);
            return;
        }
        if self.map_shown("grp_finder") {
            self.map_finder(frame, direction, true);
            return;
        }
        let Some(row) = self.map_page(page) else { return };
        let point = self.nqp.map.cursor;
        if map::column(row.get("kind")) == Some("world") {
            self.map_overview(frame, point);
        } else {
            self.note_input(frame, point, page);
        }
    }

    fn map_page(&self, id: u16) -> Option<RowRef<'_>> {
        self.content.tables.get("world_map_pages")?.get(u32::from(id))
    }

    fn overview(&self) -> Option<u16> {
        self.content
            .tables
            .get("world_map_pages")?
            .rows()
            .find(|row| map::column(row.get("kind")) == Some("world"))
            .and_then(|row| map::number(row.get("id")))
            .map(|id| id as u16)
    }

    fn map_initial_page(&self) -> Option<u16> {
        let player = self.player.as_ref()?;
        let [x, _, z] = player.position;
        let profile = &self.content.profile;
        let opened = profile
            .list("hlp.world_map.open")
            .unwrap_or_default()
            .iter()
            .find_map(|row| {
                let zones = map_list(row, "zones");
                let areas = map_list(row, "areas");
                if !zones.contains(&i64::from(player.zone).into())
                    || !areas.is_empty()
                        && !cs_world::zone::area_codes(&self.nqp.map.zone_areas, [x, z])
                            .any(|area| areas.contains(&i64::from(area).into()))
                {
                    return None;
                }
                let page = row_int(row, "page")? as u16;
                self.map_page(page).map(|_| page)
            });
        opened.or_else(|| self.overview())
    }

    fn select_map_page(&mut self, page: u16) {
        if self.map_page(page).is_none() {
            return;
        }
        self.close_map_popups();
        self.nqp.map.page = Some(page);
        self.request_war_map(page);
        self.nqp.map.finder = None;
        self.nqp.map.finder_start = 0;
        self.nqp_set_text(MAP, "txt_finder", String::new());
        let title = self
            .map_page(page)
            .and_then(|row| map::column(row.get("title")))
            .map(|id| self.nqp_text(id, &[]))
            .unwrap_or_default();
        self.nqp_set_text(MAP, "txt_page", title);
        let Some(id) = self.nqp_window(MAP) else { return };
        let nation = self.nqp_nation();
        let Some(window) = self.ui.windows.window_mut(id) else {
            return;
        };
        let profile = &self.content.profile;
        let tree = &mut window.tree;
        if let Some(table) = self.content.tables.get("world_map_pages") {
            for row in table.rows() {
                if let Some(node) = map::column(row.get("group"))
                    .and_then(|path| crate::m10::resolve_control_for_nation(profile, tree, MAP, path, nation))
                {
                    tree.set_hidden(node, map::number(row.get("id")) != Some(page.into()));
                }
            }
        }
        for row in profile.list("hlp.world_map.links").unwrap_or_default() {
            if let Some(node) = field(row, "highlight")
                .and_then(profile_str)
                .and_then(|path| crate::m10::resolve_control_for_nation(profile, tree, MAP, path, nation))
            {
                tree.set_hidden(node, true);
            }
        }
    }

    fn close_map_popups(&mut self) {
        self.nqp.map.editor = None;
        for path in POPUPS {
            self.nqp_hidden(MAP, path, true);
        }
    }

    fn map_tree(&self) -> Option<&UiTree> {
        Some(&self.ui.windows.window(self.nqp_window(MAP)?)?.tree)
    }

    fn map_shown(&self, path: &str) -> bool {
        self.nqp_control(MAP, path)
            .is_some_and(|node| self.map_tree().is_some_and(|tree| tree.is_visible(node)))
    }

    fn map_rect(&self, path: &str) -> Option<[f32; 4]> {
        map::node_rect(self.map_tree()?, self.nqp_control(MAP, path)?)
    }

    fn map_overview(&mut self, frame: &UiFrame, point: Option<[f32; 2]>) {
        let Some(point) = point else { return };
        let links = self
            .content
            .profile
            .list("hlp.world_map.links")
            .unwrap_or_default();
        let Some(index) = links.iter().position(|row| {
            field(row, "area")
                .and_then(profile_str)
                .and_then(|area| self.map_rect(area))
                .is_some_and(|area| map::contains(area, point))
        }) else {
            return;
        };
        let page = links.get(index).and_then(|row| row_int(row, "page"));
        let highlights: Vec<_> = links
            .iter()
            .enumerate()
            .filter_map(|(i, row)| {
                Some((
                    i != index,
                    field(row, "highlight").and_then(profile_str)?.to_owned(),
                ))
            })
            .collect();
        for (hidden, path) in highlights {
            self.nqp_hidden(MAP, &path, hidden);
        }
        if frame.input.left.press
            && let Some(page) = page
        {
            self.select_map_page(page as u16);
        }
    }

    fn map_pages(&self) -> Vec<(u16, String)> {
        let mut pages = self
            .content
            .tables
            .get("world_map_pages")
            .into_iter()
            .flat_map(|table| table.rows())
            .filter_map(|row| {
                let world = map::column(row.get("kind"))? == "world";
                let order = map::number(row.get("list_order"))?;
                if !world && order == 0 {
                    return None;
                }
                let page = map::number(row.get("id"))? as u16;
                let label = self.nqp_text(map::column(row.get("title"))?, &[]);
                Some((!world, order, page, label))
            })
            .collect::<Vec<_>>();
        pages.sort_by_key(|row| (row.0, row.1, row.2));
        pages.into_iter().map(|(_, _, id, title)| (id, title)).collect()
    }

    fn page_list(&mut self) -> Option<&mut cs_ui::controls::list::List> {
        let node = self.nqp_control(MAP, "grp_page_list/list_pages")?;
        let id = self.nqp_window(MAP)?;
        match &mut self.ui.windows.window_mut(id)?.tree.node_mut(node)?.control {
            ControlState::List(list) => Some(list),
            _ => None,
        }
    }

    fn fill_map_page_list(&mut self) {
        let pages = self.map_pages();
        let selected = pages
            .iter()
            .position(|(id, _)| Some(*id) == self.nqp.map.page)
            .unwrap_or(0);
        if let Some(list) = self.page_list() {
            list.set_rows(
                pages
                    .into_iter()
                    .map(|(_, text)| Row {
                        text,
                        colour: u32::MAX,
                        tooltip: None,
                    })
                    .collect(),
            );
            list.set_selected(Some(selected));
        }
    }

    fn map_page_list_input(&mut self, frame: &UiFrame, direction: isize, enter: bool) {
        let node = self.nqp_control(MAP, "grp_page_list/list_pages");
        let Some(list) = self.page_list() else { return };
        let len = list.rows().len();
        if len == 0 {
            return;
        }
        if direction != 0 {
            let current = list.selected().unwrap_or(0) as isize;
            list.set_selected(Some((current + direction).rem_euclid(len as isize) as usize));
        }
        let double = frame.events.iter().find_map(|event| match event {
            UiEvent::RowDoubleClick { node: clicked, row } if Some(*clicked) == node => Some(*row),
            _ => None,
        });
        let selected = double.or_else(|| enter.then(|| list.selected()).flatten());
        if let Some((page, _)) = selected.and_then(|index| self.map_pages().into_iter().nth(index)) {
            self.select_map_page(page);
        }
    }

    fn find_rows(&self) -> impl Iterator<Item = RowRef<'_>> {
        let page = self.nqp.map.page;
        self.content
            .tables
            .get("world_map_finds")
            .into_iter()
            .flat_map(|table| table.rows())
            .filter(move |row| map::number(row.get("page")) == page.map(u64::from))
    }

    fn map_finder(&mut self, frame: &mut UiFrame, direction: isize, input: bool) {
        let mut names = std::collections::BTreeMap::new();
        for row in self.find_rows() {
            if let (Some(id), Some(kind)) = (map::column(row.get("name")), map::column(row.get("kind"))) {
                names.entry(self.nqp_text(id, &[])).or_insert(kind);
            }
        }
        let rows: Vec<_> = (0..32)
            .map(|i| format!("grp_finder/txt_find_{i}"))
            .filter_map(|path| Some((self.nqp_control(MAP, &path)?, path)))
            .collect();
        let last = names.len().saturating_sub(rows.len());
        let mut start = self.nqp.map.finder_start.min(last);
        let scroll = self.nqp_control(MAP, "grp_finder/scroll");
        let slider = scroll.and_then(|id| slider(self.map_tree()?, id));
        let changed = frame.events.iter().find_map(|event| match event {
            UiEvent::ValueChanged { node, value } if Some(*node) == scroll || Some(*node) == slider => {
                Some((*value).max(0) as usize)
            }
            _ => None,
        });
        if input {
            let wheel = frame.camera_wheel[1];
            start = changed
                .unwrap_or_else(|| start.saturating_add_signed(-(wheel as isize)))
                .min(last);
            frame.camera_wheel = [0.0; 2];
        }
        let mut chosen = self
            .nqp
            .map
            .finder
            .as_ref()
            .and_then(|name| names.keys().position(|key| key == name));
        if input && direction != 0 && !names.is_empty() {
            let index = chosen.map_or(0, |index| {
                index.saturating_add_signed(direction).min(names.len() - 1)
            });
            chosen = Some(index);
            start = start
                .max(index.saturating_sub(rows.len().saturating_sub(1)))
                .min(index);
        }
        if input
            && frame.input.left.press
            && let Some(point) = self.nqp.map.cursor
            && let Some(index) = rows.iter().position(|(id, _)| {
                self.map_tree()
                    .and_then(|tree| map::node_rect(tree, *id))
                    .is_some_and(|rect| map::contains(rect, point))
            })
        {
            chosen = (start + index < names.len()).then_some(start + index).or(chosen);
        }
        let choice = chosen.and_then(|i| names.keys().nth(i)).cloned();
        let colours = self.content.profile.get("hlp.world_map.find_colours");
        let formatted: Vec<_> = names
            .into_iter()
            .skip(start)
            .take(rows.len())
            .enumerate()
            .map(|(offset, (name, kind))| {
                let role = if chosen == Some(start + offset) {
                    "chosen"
                } else {
                    kind
                };
                let colour = colours
                    .and_then(|row| row_int(row, role))
                    .unwrap_or(if role == "chosen" { 0xffffff00 } else { 0xffffffff });
                (name, colour as u32)
            })
            .collect();
        self.nqp.map.finder_start = start;
        if choice != self.nqp.map.finder {
            self.nqp.map.finder_at = self.time.now;
            self.nqp.map.finder.clone_from(&choice);
            self.nqp_set_text(MAP, "txt_finder", choice.unwrap_or_default());
        }
        if let Some(window) = self.nqp_window(MAP).and_then(|id| self.ui.windows.window_mut(id)) {
            for (i, (id, _)) in rows.into_iter().enumerate() {
                if let Some(node) = window.tree.node_mut(id)
                    && let NodeKind::Text(spec) = &mut node.kind
                {
                    let (label, colour) = formatted.get(i).cloned().unwrap_or_default();
                    spec.colour = colour;
                    node.text = Some(label);
                }
            }
            if let Some(node) = slider.and_then(|node| window.tree.node_mut(node))
                && let ControlState::Slider(state) = &mut node.control
            {
                state.set(0, last as i32, start as i32);
            }
        }
    }
}

fn map_list<'a>(row: &'a ProfileValue, key: &str) -> &'a [ProfileValue] {
    match field(row, key) {
        Some(ProfileValue::List(values)) => values,
        _ => &[],
    }
}

fn slider(tree: &UiTree, node: NodeId) -> Option<NodeId> {
    let current = tree.node(node)?;
    if matches!(current.control, ControlState::Slider(_)) {
        Some(node)
    } else {
        current.children().iter().find_map(|&child| slider(tree, child))
    }
}

#[cfg(test)]
mod tests {
    use cs_platform::input::{CursorPosition, KeyEvent, PhysicalKey};
    use cs_ui::controls::list::List;

    use super::*;

    const LAYOUT: &str = r#"
[[root.children]]
id='overview'
kind='window'
rect=[0,0,400,300]
[[root.children]]
id='east'
kind='window'
rect=[0,0,400,300]
[[root.children.children]]
id='area'
kind='area'
area_kind='group'
rect=[0,0,400,300]
[[root.children]]
id='west'
kind='window'
rect=[0,0,400,300]
[[root.children]]
id='area_notes'
kind='area'
area_kind='group'
rect=[40,40,360,260]
[[root.children]]
id='txt_page'
kind='text'
font={role='ui',size=12}
rect=[0,0,100,20]
[[root.children]]
id='btn_close'
kind='button'
rect=[380,0,400,20]
[[root.children]]
id='btn_page_list'
kind='button'
rect=[100,0,120,20]
[[root.children]]
id='grp_page_list'
kind='window'
rect=[0,0,100,90]
[[root.children.children]]
id='list_pages'
kind='list'
font={role='ui',size=12}
rect=[0,0,100,90]
[[root.children]]
id='btn_finder'
kind='button'
rect=[120,0,140,20]
[[root.children]]
id='txt_finder'
kind='text'
font={role='ui',size=12}
rect=[140,0,240,20]
[[root.children]]
id='grp_finder'
kind='window'
rect=[0,0,100,90]
[[root.children.children]]
id='txt_find_0'
kind='text'
font={role='ui',size=12}
rect=[0,0,100,20]
[[root.children.children]]
id='txt_find_1'
kind='text'
font={role='ui',size=12}
rect=[0,20,100,40]
[[root.children.children]]
id='txt_find_2'
kind='text'
font={role='ui',size=12}
rect=[0,40,100,60]
[[root.children]]
id='grp_note_edit'
kind='window'
rect=[0,0,100,70]
[[root.children.children]]
id='edit_note'
kind='entry'
font={role='ui',size=12}
rect=[0,0,100,30]
[[root.children.children]]
id='btn_save'
kind='button'
rect=[0,30,20,50]
[[root.children.children]]
id='btn_cancel'
kind='button'
rect=[20,30,40,50]
[[root.children.children]]
id='btn_revise'
kind='button'
rect=[0,30,20,50]
[[root.children.children]]
id='btn_delete'
kind='button'
rect=[20,30,40,50]
[[root.children.children]]
id='btn_kind'
kind='button'
rect=[40,30,60,50]
[[root.children.children]]
id='btn_close_edit'
kind='button'
rect=[80,0,100,20]
[[root.children]]
id='grp_kind'
kind='window'
rect=[0,0,40,20]
[[root.children.children]]
id='btn_kind_1'
kind='button'
rect=[0,0,20,20]
[[root.children]]
id='grp_note_tip'
kind='window'
rect=[0,0,100,20]
[[root.children.children]]
id='txt_note'
kind='text'
font={role='ui',size=12}
rect=[0,0,100,20]
"#;

    const PAGES: &str = "
[[row]]
id=1
kind='world'
title='fx.world'
group='overview'
list_order=0
npc_marks=false
[[row]]
id=2
kind='zone'
title='fx.east'
group='east'
area='east/area'
world=[-100.0,-50.0,100.0,50.0]
zones=[14]
list_order=2
npc_marks=false
[[row]]
id=3
kind='zone'
title='fx.west'
group='west'
list_order=1
npc_marks=false
[[row]]
id=4
kind='close_up'
title='fx.close'
group='close'
list_order=0
npc_marks=false
";

    const FINDS: &str = "
[[row]]
id=1
page=2
name='fx.well'
kind='npc'
x=0.0
z=0.0
[[row]]
id=2
page=2
name='fx.boar'
kind='monster'
x=-10.0
z=20.0
[[row]]
id=3
page=2
name='fx.boar'
kind='monster'
x=5.0
z=-20.0
[[row]]
id=4
page=3
name='fx.ash'
kind='npc'
x=0.0
z=0.0
";

    const STRINGS: &str = "'fx.world'='Overview'\n'fx.east'='East field'\n'fx.west'='West field'\n\
                           'fx.close'='Close up'\n'fx.well'='Well'\n'fx.boar'='Boar'\n'fx.ash'='Ash keeper'\n";

    /// A runtime with the world map open in zone 14.
    fn open(helper: &str) -> FrontRuntime {
        let (mut front, _) = super::super::helper_tests::front_with(
            &format!(
                "[hlp.world_map]\nfind_colours={{npc=0xff0000ff,monster=0xffff0000,chosen=0xff00ff00}}\n\
                 find_arrow={{frames=['tex/find.ktx2'],step=0.5,size=10}}\n\
                 note_kinds=[{{kind=0,image='tex/pin.ktx2',size=10,button='btn_kind_0'}},\
                 {{kind=1,image='tex/star.ktx2',size=16,button='btn_kind_1'}}]\n{helper}"
            ),
            "",
            &[("world_map_pages", PAGES), ("world_map_finds", FINDS)],
            &[(MAP, LAYOUT)],
            STRINGS,
        );
        front.settings.store.login_ok(1).unwrap();
        front.settings.store.select_character(1, 1).unwrap();
        assert!(front.settings.store.character_ready());
        front.open_window(MAP, true, true).unwrap();
        input(&mut front, UiFrame::default(), false);
        front
    }

    fn input(front: &mut FrontRuntime, mut frame: UiFrame, escape: bool) {
        let id = front.nqp_window(MAP).filter(|_| escape);
        front.helper_map_input(&mut frame, id);
    }

    fn click(front: &FrontRuntime, role: &str) -> UiFrame {
        let mut frame = UiFrame::default();
        frame.events.push(UiEvent::Click {
            node: front.nqp_control(MAP, role).unwrap(),
        });
        frame
    }

    fn press(front: &mut FrontRuntime, role: &str) {
        let frame = click(front, role);
        input(front, frame, false);
    }

    /// Points at `area_notes` at the given fractions, pressing the left or right button.
    fn point_at(front: &mut FrontRuntime, fraction: [f32; 2], left: bool, right: bool) {
        let frame = at(note_point(front, fraction), left, right);
        input(front, frame, false);
    }

    /// Puts `text` in the note editor's entry, as typing does.
    fn type_note(front: &mut FrontRuntime, text: &str) {
        let entry = front.nqp_control(MAP, ENTRY).unwrap();
        let window = front.nqp_window(MAP).unwrap();
        front
            .ui
            .windows
            .window_mut(window)
            .unwrap()
            .tree
            .node_mut(entry)
            .unwrap()
            .text = Some(text.into());
    }

    fn key(named: NamedKey) -> UiFrame {
        let mut frame = UiFrame::default();
        frame.unhandled_keyboard.push(KeyboardEvent::Key(KeyEvent {
            physical: PhysicalKey::Unidentified(None),
            logical: LogicalKey::Named(named),
            location: Default::default(),
            state: ButtonState::Pressed,
            repeat: false,
            synthetic: false,
        }));
        frame
    }

    fn at([x, y]: [f32; 2], left: bool, right: bool) -> UiFrame {
        let mut frame = UiFrame::default();
        frame.input.cursor = Some(CursorPosition {
            x: f64::from(x),
            y: f64::from(y),
        });
        frame.input.left.press = left;
        frame.input.right.press = right;
        frame
    }

    fn node<'a>(front: &'a FrontRuntime, role: &str) -> &'a cs_ui::tree::UiNode {
        let id = front.nqp_control(MAP, role).unwrap();
        front.map_tree().unwrap().node(id).unwrap()
    }

    fn text(front: &FrontRuntime, role: &str) -> String {
        node(front, role).text.clone().unwrap_or_default()
    }

    fn colour(front: &FrontRuntime, role: &str) -> u32 {
        match &node(front, role).kind {
            NodeKind::Text(spec) => spec.colour,
            _ => panic!("{role} is a text"),
        }
    }

    fn list_rows(front: &FrontRuntime) -> Vec<String> {
        match &node(front, "grp_page_list/list_pages").control {
            ControlState::List(list) => List::rows(list).iter().map(|row| row.text.clone()).collect(),
            _ => panic!("list_pages is a list"),
        }
    }

    /// The overlay's quads drawn with `asset`.
    fn quads(front: &FrontRuntime, asset: &str) -> Vec<[f32; 4]> {
        front
            .helper_map_overlay()
            .unwrap()
            .quads
            .into_iter()
            .filter(|quad| quad.texture.asset_id() == Some(asset))
            .map(|quad| quad.rect)
            .collect()
    }

    /// A point of `area_notes` at the given fractions.
    fn note_point(front: &FrontRuntime, [u, v]: [f32; 2]) -> [f32; 2] {
        let [l, t, r, b] = front.map_rect("area_notes").unwrap();
        [l + u * (r - l), t + v * (b - t)]
    }

    #[test]
    fn hlp_060_hlp_064_pages_show_their_group_and_the_list_orders_and_wraps() {
        let mut front = open("");
        // No `open` row: the `world` page is the overview, and only its group is shown.
        assert_eq!(text(&front, "txt_page"), "Overview");
        assert!(front.map_shown("overview") && !front.map_shown("east") && !front.map_shown("west"));
        // The finder closes when the page list opens.
        press(&mut front, "btn_finder");
        assert!(front.map_shown("grp_finder"));
        press(&mut front, "btn_page_list");
        assert!(front.map_shown("grp_page_list") && !front.map_shown("grp_finder"));
        // The `world` page, then `list_order` 1 and 2; `list_order` 0 is not listed.
        assert_eq!(list_rows(&front), ["Overview", "West field", "East field"]);
        // Up from the first row wraps to the last; Enter opens it and closes the list.
        input(&mut front, key(NamedKey::ArrowUp), false);
        input(&mut front, key(NamedKey::Enter), false);
        assert_eq!(text(&front, "txt_page"), "East field");
        assert!(!front.map_shown("grp_page_list"));
        assert!(front.map_shown("east") && !front.map_shown("overview"));
        // Down from the last row wraps to the first.
        press(&mut front, "btn_page_list");
        input(&mut front, key(NamedKey::ArrowDown), false);
        input(&mut front, key(NamedKey::ArrowDown), false);
        input(&mut front, key(NamedKey::Enter), false);
        assert_eq!(text(&front, "txt_page"), "West field");
        // A right click on a non-`world` page, away from a note, opens the `world` page.
        point_at(&mut front, [0.5, 0.5], false, true);
        assert_eq!(text(&front, "txt_page"), "Overview");
        assert!(front.map_shown("overview") && !front.map_shown("west"));
    }

    #[test]
    fn hlp_067_finder_lists_sorted_distinct_names_and_points_at_every_row_of_the_choice() {
        let mut front = open("open=[{zones=[14],page=2}]");
        assert_eq!(text(&front, "txt_page"), "East field");
        press(&mut front, "btn_finder");
        assert!(front.map_shown("grp_finder"));
        // The shown page's names, deduplicated and sorted by their text, in their kind's colour.
        let rows = |front: &FrontRuntime| {
            (0..3)
                .map(|i| {
                    let role = format!("grp_finder/txt_find_{i}");
                    (text(front, &role), colour(front, &role))
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            rows(&front),
            [
                ("Boar".to_owned(), 0xffff0000),
                ("Well".to_owned(), 0xff0000ff),
                (String::new(), 0)
            ]
        );
        assert!(quads(&front, "tex/find.ktx2").is_empty());
        // Down chooses the first name: it shows in `txt_finder`, in the chosen colour, with an arrow whose
        // bottom is centred on each of its rows.
        input(&mut front, key(NamedKey::ArrowDown), false);
        assert_eq!(text(&front, "txt_finder"), "Boar");
        assert_eq!(rows(&front)[0], ("Boar".to_owned(), 0xff00ff00));
        let area = front.map_rect("east/area").unwrap();
        let projection = map::Projection::new(area, [-100.0, -50.0, 100.0, 50.0], false).unwrap();
        let foot = |point| {
            let [x, y] = projection.project(point);
            [x - 5.0, y - 10.0, x + 5.0, y]
        };
        assert_eq!(
            quads(&front, "tex/find.ktx2"),
            [foot([-10.0, 20.0]), foot([5.0, -20.0])]
        );
        input(&mut front, key(NamedKey::ArrowDown), false);
        assert_eq!(text(&front, "txt_finder"), "Well");
        assert_eq!(quads(&front, "tex/find.ktx2"), [foot([0.0, 0.0])]);
        // A page change clears the choice and its arrows.
        press(&mut front, "btn_finder");
        point_at(&mut front, [0.5, 0.5], false, true);
        assert_eq!(text(&front, "txt_page"), "Overview");
        assert_eq!(text(&front, "txt_finder"), "");
        assert!(!front.map_shown("grp_finder"));
        assert!(front.nqp.map.finder.is_none());
    }

    #[test]
    fn hlp_071_to_hlp_075_notes_are_placed_kinded_saved_shown_revised_and_deleted() {
        let mut front = open("open=[{zones=[14],page=2}]\nmax_notes=1");
        let edit = |front: &FrontRuntime| {
            ["btn_save", "btn_cancel", "btn_revise", "btn_delete"]
                .map(|role| front.map_shown(&format!("grp_note_edit/{role}")))
        };
        // A left click inside `area_notes` creates a kind-0 note centred on the click, in new mode.
        let place = note_point(&front, [0.25, 0.5]);
        input(&mut front, at(place, true, false), false);
        assert!(front.map_shown("grp_note_edit"));
        assert_eq!(edit(&front), [true, true, false, false]);
        assert_eq!(text(&front, ENTRY), "");
        let entry = front.nqp_control(MAP, ENTRY);
        assert_eq!(front.map_tree().unwrap().focused_entry(), entry);
        let editor = &front.nqp.map.editor.as_ref().unwrap().note;
        assert_eq!((editor.page, editor.kind, editor.u, editor.v), (2, 0, 0.25, 0.5));
        let [x, y] = place;
        assert_eq!(
            quads(&front, "tex/pin.ktx2"),
            [[x - 5.0, y - 5.0, x + 5.0, y + 5.0]]
        );
        // A kind button changes the kind at once, keeping the centre; save stores the text without line breaks.
        press(&mut front, "grp_note_edit/btn_kind");
        assert!(front.map_shown("grp_kind"));
        press(&mut front, "grp_kind/btn_kind_1");
        assert!(!front.map_shown("grp_kind"));
        assert_eq!(
            quads(&front, "tex/star.ktx2"),
            [[x - 8.0, y - 8.0, x + 8.0, y + 8.0]]
        );
        type_note(&mut front, "Camp\nnorth");
        press(&mut front, "grp_note_edit/btn_save");
        assert!(!front.map_shown("grp_note_edit"));
        let saved = Note {
            page: 2,
            kind: 1,
            u: 0.25,
            v: 0.5,
            text: "Camp north".into(),
        };
        assert_eq!(front.stored_map_notes(), std::slice::from_ref(&saved));
        // Pointing at it shows its text in `grp_note_tip`.
        input(&mut front, at(place, false, false), false);
        assert!(front.map_shown("grp_note_tip"));
        assert_eq!(text(&front, "grp_note_tip/txt_note"), "Camp north");
        // At `max_notes` a click elsewhere places nothing.
        point_at(&mut front, [0.75, 0.5], true, false);
        assert!(front.nqp.map.editor.is_none() && !front.map_shown("grp_note_edit"));
        // A right click on the note opens edit mode with its text; Escape restores it unchanged.
        input(&mut front, at(place, false, true), false);
        assert_eq!(edit(&front), [false, false, true, true]);
        assert_eq!(text(&front, ENTRY), "Camp north");
        type_note(&mut front, "changed");
        input(&mut front, UiFrame::default(), true);
        assert!(!front.map_shown("grp_note_edit"));
        assert_eq!(front.stored_map_notes(), [saved]);
        // Delete removes it and stores.
        input(&mut front, at(place, false, true), false);
        press(&mut front, "grp_note_edit/btn_delete");
        assert!(front.stored_map_notes().is_empty());
        assert!(quads(&front, "tex/star.ktx2").is_empty());
        // Escape on a new note removes it; nothing is stored.
        input(&mut front, at(place, true, false), false);
        assert!(front.nqp.map.editor.is_some());
        input(&mut front, UiFrame::default(), true);
        assert!(front.nqp.map.editor.is_none());
        assert!(quads(&front, "tex/pin.ktx2").is_empty());
        assert!(front.stored_map_notes().is_empty());
    }

    #[test]
    fn hlp_072_the_world_page_places_no_note() {
        let mut front = open("");
        assert_eq!(text(&front, "txt_page"), "Overview");
        point_at(&mut front, [0.5, 0.5], true, false);
        assert!(front.nqp.map.editor.is_none() && !front.map_shown("grp_note_edit"));
    }
}
