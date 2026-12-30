//! A list made of ready row controls (UIS-035A, Q-2408): a window's list binding written into a run of rows, each a
//! label, a button and a group, with a picture on the selected entry's row and the mark of each entry's state
//! (Q-2482), and a control that follows the last shown row (Q-2578), instead of a list node (UIS-035).

use std::collections::HashMap;

use cs_formats::layout::{NodeKind, Rect, TextValue};
use cs_profile::engine::hud::ListRows;
use cs_ui::{
    NodeId, UiEvent, UiFrame,
    controls::{
        ControlState,
        list::{INHERIT_COLOUR, Row},
    },
    placement::contains,
    tree::{UiNode, UiTree},
};

/// One row's controls in the window's tree; `marks`, by state, the controls of which the row shows only its
/// entry's state's (Q-2482).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RowNodes {
    pub label: NodeId,
    pub button: Option<NodeId>,
    pub group: Option<NodeId>,
    pub marks: Vec<(String, NodeId)>,
}

impl RowNodes {
    /// The row's layout rectangle (UIS-035A, Q-2578): its group's, else its label's and button's bounding one.
    fn layout_rect(&self, tree: &UiTree) -> Option<Rect> {
        if let Some(group) = self.group {
            return tree.layout_rect(group);
        }
        let label = tree.layout_rect(self.label)?;
        let Some(button) = self.button else {
            return Some(label);
        };
        let ([l, t, r, b], [left, top, right, bottom]) = (label, tree.layout_rect(button)?);
        Some([l.min(left), t.min(top), r.max(right), b.max(bottom)])
    }

    /// The row's own controls: its group, label, button and marks.
    fn ids(&self) -> impl Iterator<Item = NodeId> + '_ {
        [self.group, Some(self.label), self.button]
            .into_iter()
            .flatten()
            .chain(self.marks.iter().map(|&(_, id)| id))
    }
}

/// A `hud.windows.<window>.rows` binding resolved in the window's tree (UIS-035A); `below` (Q-2578), the control
/// that follows the last shown row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RowControls {
    pub rows: Vec<RowNodes>,
    pub select: Option<NodeId>,
    pub below: Option<NodeId>,
}

impl RowControls {
    /// Resolves `binding` in `tree` with `find`. `None`, as for a missing list node, when a control it names is
    /// missing or of another kind: a label must be a text, a button a button, a group a group and `select` an image;
    /// a mark (Q-2482) may be any control inside its row's group, and `below` (Q-2578) any control.
    pub(crate) fn resolve(
        binding: &ListRows,
        tree: &UiTree,
        mut find: impl FnMut(&str) -> Option<NodeId>,
    ) -> Option<Self> {
        let mut control = |path: &str, kind: fn(&NodeKind) -> bool| {
            find(path).filter(|&id| tree.node(id).is_some_and(|node| kind(&node.kind)))
        };
        let mut rows = Vec::with_capacity(binding.rows.len());
        for row in &binding.rows {
            let label = control(&row.label, |kind| matches!(kind, NodeKind::Text(_)))?;
            let button = match &row.button {
                Some(path) => Some(control(path, |kind| matches!(kind, NodeKind::Button { .. }))?),
                None => None,
            };
            let group = match &row.group {
                Some(path) => Some(control(path, |kind| matches!(kind, NodeKind::Window { .. }))?),
                None => None,
            };
            let mut marks = Vec::with_capacity(row.marks.len());
            for (state, path) in &row.marks {
                let mark = control(path, |_| true)?;
                group.filter(|&group| inside(tree, mark, group))?;
                marks.push((state.clone(), mark));
            }
            rows.push(RowNodes {
                label,
                button,
                group,
                marks,
            });
        }
        let select = match &binding.select {
            Some(path) => Some(control(path, |kind| matches!(kind, NodeKind::Image { .. }))?),
            None => None,
        };
        let below = match &binding.below {
            Some(path) => Some(control(path, |_| true)?),
            None => None,
        };
        (!rows.is_empty()).then_some(Self { rows, select, below })
    }

    /// The rectangle the rows take, hidden ones included: each row's group, else its label and button.
    fn rect(&self, tree: &UiTree) -> Option<[i32; 4]> {
        self.rows
            .iter()
            .flat_map(|row| match row.group {
                Some(group) => [Some(group), None],
                None => [Some(row.label), row.button],
            })
            .flatten()
            .filter_map(|id| tree.node(id).map(|node| node.rect))
            .reduce(|[l, t, r, b], [left, top, right, bottom]| {
                [l.min(left), t.min(top), r.max(right), b.max(bottom)]
            })
    }
}

/// What a frame did to a list (UIS-035): the selection changed, or an entry was double-clicked.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RowEvents {
    pub changed: bool,
    pub double: Option<usize>,
}

/// What the list changes on a control, as the layout gives it, kept from before the first change (UIS-035A): a
/// label's colour and a row control's tooltip, and `select`'s layout distance from row 0's label. `control_id`
/// tells a control of another tree with the same node ID apart.
#[derive(Debug, Clone)]
struct Authored {
    control_id: String,
    colour: u32,
    tooltip: Option<TextValue>,
    offset: [i32; 2],
}

/// UIS-035A (Q-2408): a list bound to ready row controls: its entries (UIS-035 rows), the first shown (f) and the
/// selection. The behaviour uses it as the list; [`Self::sync`] shows it in the rows and [`Self::input`] takes the
/// rows' presses, double-clicks and the wheel.
#[derive(Debug, Default)]
pub(crate) struct RowList {
    entries: Vec<Row>,
    /// Each entry's state (Q-2482), the behaviour's name for it, `None` for a list without states.
    states: Vec<Option<String>>,
    first: usize,
    selected: Option<usize>,
    remainder: f32,
    authored: HashMap<NodeId, Authored>,
    /// Whether the warning that `below` (Q-2578) is left in place was given.
    below_warned: bool,
}

impl RowList {
    pub(crate) fn entries(&self) -> &[Row] {
        &self.entries
    }

    /// As the list's rows (UIS-035): the first entry shown and the selection stay when still in range. A list set
    /// this way has no states: its rows show no mark.
    pub(crate) fn set_entries(&mut self, entries: Vec<Row>) {
        self.set_entries_with_states(entries.into_iter().map(|entry| (entry, None)).collect());
    }

    /// As [`Self::set_entries`], each entry with its state (Q-2482): its row shows the mark named for that state.
    pub(crate) fn set_entries_with_states(&mut self, entries: Vec<(Row, Option<String>)>) {
        (self.entries, self.states) = entries.into_iter().unzip();
        self.set_first(self.first);
        self.set_selected(self.selected);
    }

    /// f, the first entry shown, entry f + i in row i.
    pub(crate) fn first(&self) -> usize {
        self.first
    }

    pub(crate) fn set_first(&mut self, first: usize) {
        self.first = first.min(self.entries.len());
    }

    pub(crate) fn selected(&self) -> Option<usize> {
        self.selected
    }

    /// Whether the selection changed; an entry out of range selects none.
    pub(crate) fn set_selected(&mut self, selected: Option<usize>) -> bool {
        let selected = selected.filter(|&entry| entry < self.entries.len());
        let changed = selected != self.selected;
        self.selected = selected;
        changed
    }

    /// UIS-035A: a left press in a shown row's `button`, or without one in its label, selects the row's entry, and
    /// a double-click there is the list's. `wheel` (notches, 0 when the cursor is over another window) over the rows
    /// moves f by one with more entries than rows; else, as the list without a scroll bar, the selection.
    pub(crate) fn input(
        &mut self,
        tree: &UiTree,
        controls: &RowControls,
        frame: &UiFrame,
        wheel: f32,
    ) -> RowEvents {
        let mut events = RowEvents::default();
        let over = |id: NodeId| {
            frame
                .input
                .cursor
                .is_some_and(|point| tree.node(id).is_some_and(|node| node.hit_test(point)))
        };
        for (index, row) in controls.rows.iter().enumerate() {
            let entry = self.first + index;
            if entry >= self.entries.len() {
                break;
            }
            let (pressed, double) = match row.button {
                Some(button) => (
                    frame.events.contains(&UiEvent::Down { node: button }),
                    frame.input.left.double
                        && frame.events.contains(&UiEvent::Click { node: button })
                        && over(button),
                ),
                None => (
                    frame.events.contains(&UiEvent::Click { node: row.label }),
                    frame.events.contains(&UiEvent::DoubleClick { node: row.label }),
                ),
            };
            events.changed |= pressed && self.set_selected(Some(entry));
            if double {
                events.double = Some(entry);
            }
        }
        let wheel_over = frame
            .input
            .cursor
            .is_some_and(|point| controls.rect(tree).is_some_and(|rect| contains(rect, point)));
        let delta = if wheel_over && wheel != 0.0 {
            wheel_delta(&mut self.remainder, wheel)
        } else {
            0
        };
        let count = self.entries.len();
        let rows = controls.rows.len();
        if delta != 0 && count > rows {
            self.first = self.first.saturating_add_signed(delta as isize).min(count - rows);
        } else if delta != 0 && count > 0 {
            let entry = self.selected.map_or_else(
                || if delta < 0 { count - 1 } else { 0 },
                |selected| selected.saturating_add_signed(delta as isize).min(count - 1),
            );
            events.changed |= self.set_selected(Some(entry));
        }
        events
    }

    /// UIS-035A: shows the entries in the rows, f kept within 0 … entries − rows. Entry f + i goes into row i's
    /// label, its layout text never shown; an entry's colour other than 0xEFFFFFFF colours its label, else the label
    /// keeps its layout colour; its tooltip is the label's and the button's. A row without an entry is hidden: its
    /// group when given, else its label and button. The selected entry's button is held down, and `select` is
    /// shown on its row at its layout distance from row 0's label, hidden while the selected entry is not among those
    /// shown. Of a row's marks (Q-2482) only its entry's state's is shown; a row without an entry or whose entry has
    /// no state shows none. `below` (Q-2578) follows the last shown row ([`Self::place_below`]).
    pub(crate) fn sync(&mut self, tree: &mut UiTree, controls: &RowControls) {
        // f stays within 0 … entries − rows: with fewer entries left than rows from f, the rows show the last ones.
        self.first = self
            .first
            .min(self.entries.len().saturating_sub(controls.rows.len()));
        for (index, row) in controls.rows.iter().enumerate() {
            let entry = self.first + index;
            let shown = self.entries.get(entry).cloned();
            for id in [Some(row.label), row.button].into_iter().flatten() {
                let Some(authored) = self.authored(tree, id, None).cloned() else {
                    continue;
                };
                let Some(node) = tree.node_mut(id) else {
                    continue;
                };
                node.tooltip = shown
                    .as_ref()
                    .and_then(|entry| entry.tooltip.clone())
                    .or(authored.tooltip);
                if id != row.label {
                    continue;
                }
                node.text = Some(shown.as_ref().map(|entry| entry.text.clone()).unwrap_or_default());
                if let NodeKind::Text(text) = &mut node.kind {
                    text.colour = shown
                        .as_ref()
                        .map(|entry| entry.colour)
                        .filter(|&colour| colour != INHERIT_COLOUR)
                        .unwrap_or(authored.colour);
                }
                if let ControlState::Text(state) = &mut node.control {
                    state.spans = None;
                    state.first_line = 0;
                }
            }
            let state = self.states.get(entry).and_then(Option::as_deref);
            for (mark, id) in &row.marks {
                tree.set_hidden(*id, shown.is_none() || state != Some(mark.as_str()));
            }
            match (shown.is_some(), row.group) {
                (false, Some(group)) => tree.set_hidden(group, true),
                (shown, group) => {
                    for id in [group, Some(row.label), row.button].into_iter().flatten() {
                        tree.set_hidden(id, !shown);
                    }
                }
            }
            if let Some(button) = row.button
                && let Some(node) = tree.node_mut(button)
            {
                node.set_checked(shown.is_some() && self.selected == Some(entry));
            }
        }
        self.place_below(tree, controls);
        let Some(select) = controls.select else { return };
        let origin = controls.rows.first().map(|row| row.label);
        let Some(offset) = self
            .authored(tree, select, origin)
            .map(|authored| authored.offset)
        else {
            return;
        };
        let row = self
            .selected
            .and_then(|selected| selected.checked_sub(self.first))
            .and_then(|index| controls.rows.get(index));
        match row.and_then(|row| tree.layout_rect(row.label)) {
            Some([x, y, _, _]) => {
                move_layout(tree, select, [x + offset[0], y + offset[1]]);
                tree.set_hidden(select, false);
            }
            None => tree.set_hidden(select, true),
        }
    }

    /// UIS-035A (Q-2578): moves `below`, with all it holds, so that its left and top are the left and the bottom of
    /// the last shown row ([`RowNodes::layout_rect`]); with no row shown, row 0's left and top. Only `below` moves:
    /// the window's rectangle stays. `below` needs the rows in one column from top to bottom, each starting lower
    /// than the one before and sharing some of its width, and must neither be, hold nor lie inside a row's control;
    /// otherwise it stays where it is, with one warning.
    fn place_below(&mut self, tree: &mut UiTree, controls: &RowControls) {
        let Some(below) = controls.below else { return };
        let Some(rects) = controls
            .rows
            .iter()
            .map(|row| row.layout_rect(tree))
            .collect::<Option<Vec<_>>>()
        else {
            return;
        };
        let column = rects.iter().zip(rects.iter().skip(1)).all(
            |(&[left, top, right, _], &[next_left, next_top, next_right, _])| {
                next_top > top && next_left < right && left < next_right
            },
        );
        let apart = controls
            .rows
            .iter()
            .flat_map(RowNodes::ids)
            .all(|id| id != below && !inside(tree, id, below) && !inside(tree, below, id));
        if !column || !apart {
            if !std::mem::replace(&mut self.below_warned, true) {
                let control = tree
                    .node(below)
                    .map(|node| node.control_id.clone())
                    .unwrap_or_default();
                if column {
                    tracing::warn!(%control, "the control below a list of rows is a row's own: it is not moved");
                } else {
                    tracing::warn!(%control, "the rows above this control are not one column: it is not moved");
                }
            }
            return;
        }
        let shown = self
            .entries
            .len()
            .saturating_sub(self.first)
            .min(controls.rows.len());
        let at = match shown.checked_sub(1).and_then(|last| rects.get(last)) {
            Some(&[left, _, _, bottom]) => [left, bottom],
            None => match rects.first() {
                Some(&[left, top, _, _]) => [left, top],
                None => return,
            },
        };
        move_layout(tree, below, at);
    }

    /// The layout's values of `id`, kept the first time the list sees it; `origin` is the control `select`'s
    /// distance is measured from.
    fn authored(&mut self, tree: &UiTree, id: NodeId, origin: Option<NodeId>) -> Option<&Authored> {
        let node = tree.node(id)?;
        if self
            .authored
            .get(&id)
            .is_none_or(|kept| kept.control_id != node.control_id)
        {
            let offset = origin
                .and_then(|origin| {
                    let [x, y, _, _] = tree.layout_rect(id)?;
                    let [ox, oy, _, _] = tree.layout_rect(origin)?;
                    Some([x - ox, y - oy])
                })
                .unwrap_or_default();
            let colour = match &node.kind {
                NodeKind::Text(text) => text.colour,
                _ => INHERIT_COLOUR,
            };
            self.authored.insert(
                id,
                Authored {
                    control_id: node.control_id.clone(),
                    colour,
                    tooltip: node.tooltip.clone(),
                    offset,
                },
            );
        }
        self.authored.get(&id)
    }
}

/// Moves `node` and its children so that its layout rectangle ([`UiTree::layout_rect`]) starts at `at`, its size
/// kept. The distance from its parent is turned into layout units by the tree's UI scale.
pub(crate) fn move_layout(tree: &mut UiTree, node: NodeId, [x, y]: [i32; 2]) {
    let Some(parent) = tree.node(node).and_then(UiNode::parent) else {
        return;
    };
    let Some([left, top, _, _]) = tree.layout_rect(parent) else {
        return;
    };
    let factor = tree.scale().factor();
    let authored = |distance: i32| (f64::from(distance) / factor).round() as i32;
    tree.move_subtree(node, parent, [authored(x - left), authored(y - top)]);
}

/// Whether `node` lies inside `group`, below it in the tree.
fn inside(tree: &UiTree, node: NodeId, group: NodeId) -> bool {
    let mut current = tree.node(node).and_then(UiNode::parent);
    while let Some(id) = current {
        if id == group {
            return true;
        }
        current = tree.node(id).and_then(UiNode::parent);
    }
    false
}

/// Whole wheel notches as rows, up negative, the rest kept for the next frame (as the list's wheel, UIS-035).
fn wheel_delta(remainder: &mut f32, notches: f32) -> i32 {
    if !notches.is_finite() {
        return 0;
    }
    let total = *remainder - notches;
    *remainder = total.fract();
    total as i32
}

#[cfg(test)]
mod tests {
    use cs_formats::layout;
    use cs_profile::engine::hud::{ListRow, ListRows};
    use cs_ui::{
        input::{CursorPosition, MouseButtonState, UiInput},
        placement::UiScale,
    };

    use super::*;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const LAYOUT_COLOUR: u32 = 0xff10_2030;

    /// Three 20 px rows at 10, 30 and 50, each a group `row_N` holding (its children placed from the group's corner)
    /// the text `label_N` (layout text "layout",
    /// colour [`LAYOUT_COLOUR`]), the button `btn_N` and the images `on_N` and `off_N`; a fourth row at 70 of a
    /// label only, `label_3`; and the image `img_select` 4 px left of and 2 px above row 0's label.
    fn tree() -> TestResult<UiTree> {
        tree_with("")
    }

    /// [`tree`] with the root's children `extra` after its own.
    fn tree_with(extra: &str) -> TestResult<UiTree> {
        let mut source =
            String::from("format=1\ndesign_size=[200,100]\n[root]\nkind='window'\nrect=[0,0,200,100]\n");
        for row in 0..3 {
            let top = 10 + 20 * row;
            source.push_str(&format!(
                "[[root.children]]\nid='row_{row}'\nkind='window'\nrect=[0,{top},200,{bottom}]\n\
                 [[root.children.children]]\nid='btn_{row}'\nkind='button'\nrect=[0,0,200,20]\n\
                 [[root.children.children]]\nid='label_{row}'\nkind='text'\nfont={{role='ui',size=12}}\n\
                 colour={LAYOUT_COLOUR}\ntext={{literal='layout'}}\nrect=[10,0,190,20]\n\
                 [[root.children.children]]\nid='on_{row}'\nkind='image'\ntexture='ui/on.ktx2'\nrect=[0,0,8,8]\n\
                 [[root.children.children]]\nid='off_{row}'\nkind='image'\ntexture='ui/off.ktx2'\nrect=[0,0,8,8]\n",
                bottom = top + 20
            ));
        }
        source.push_str(&format!(
            "[[root.children]]\nid='label_3'\nkind='text'\nfont={{role='ui',size=12}}\ncolour={LAYOUT_COLOUR}\n\
             text={{literal='layout'}}\nrect=[10,70,190,90]\n\
             [[root.children]]\nid='img_select'\nkind='image'\ntexture='ui/select.ktx2'\nrect=[6,8,194,32]\n"
        ));
        source.push_str(extra);
        Ok(UiTree::new(
            &layout::read(source.as_bytes())?.root,
            UiScale::default(),
        ))
    }

    /// The rows of [`tree`]: the three grouped rows with their buttons and the label-only row, with `img_select`.
    fn controls(tree: &UiTree) -> TestResult<RowControls> {
        resolved(tree, &binding())
    }

    fn resolved(tree: &UiTree, binding: &ListRows) -> TestResult<RowControls> {
        Ok(
            RowControls::resolve(binding, tree, |path| tree.find(path.split('/')))
                .ok_or("rows not resolved")?,
        )
    }

    /// [`tree`] with `base_after`, a 180 × 8 group at (0, 92) holding the button `btn_after` 20 px right of and 2 px
    /// below its corner; a free label `text_free` at (30, 60)–(120, 70) with the button `btn_free` at
    /// (40, 58)–(100, 74); and the label `text_side` at (200, 40)–(240, 60), right of the rows.
    fn below_tree() -> TestResult<UiTree> {
        tree_with(
            "[[root.children]]\nid='base_after'\nkind='window'\nrect=[0,92,180,100]\n\
             [[root.children.children]]\nid='btn_after'\nkind='button'\nrect=[20,2,60,8]\n\
             [[root.children]]\nid='text_free'\nkind='text'\nfont={role='ui',size=12}\n\
             text={literal='free'}\nrect=[30,60,120,70]\n\
             [[root.children]]\nid='btn_free'\nkind='button'\nrect=[40,58,100,74]\n\
             [[root.children]]\nid='text_side'\nkind='text'\nfont={role='ui',size=12}\n\
             text={literal='side'}\nrect=[200,40,240,60]\n",
        )
    }

    /// [`binding`] with `below` = `base_after`.
    fn below_binding() -> ListRows {
        ListRows {
            below: Some("base_after".into()),
            ..binding()
        }
    }

    /// The rectangle of the control at `path`.
    fn rect(tree: &UiTree, path: &str) -> TestResult<[i32; 4]> {
        Ok(node(tree, path)?.rect)
    }

    /// `base_after`'s and `btn_after`'s rectangles with `base_after`'s top-left at `at`.
    fn after_at([x, y]: [i32; 2]) -> [[i32; 4]; 2] {
        [[x, y, x + 180, y + 8], [x + 20, y + 2, x + 60, y + 8]]
    }

    fn after(tree: &UiTree) -> TestResult<[[i32; 4]; 2]> {
        Ok([rect(tree, "base_after")?, rect(tree, "base_after/btn_after")?])
    }

    /// The binding of [`controls`].
    fn binding() -> ListRows {
        let row = |index: usize| ListRow {
            label: format!("row_{index}/label_{index}"),
            button: Some(format!("row_{index}/btn_{index}")),
            group: Some(format!("row_{index}")),
            marks: Default::default(),
        };
        ListRows {
            rows: vec![
                row(0),
                row(1),
                row(2),
                ListRow {
                    label: "label_3".into(),
                    button: None,
                    group: None,
                    marks: Default::default(),
                },
            ],
            select: Some("img_select".into()),
            below: None,
        }
    }

    /// The three grouped rows of [`tree`] with the marks `online` = `on_N` and `offline` = `off_N` (Q-2482), no
    /// button, no `select`.
    fn marked_controls(tree: &UiTree) -> TestResult<RowControls> {
        let binding = ListRows {
            rows: (0..3)
                .map(|index| ListRow {
                    label: format!("row_{index}/label_{index}"),
                    button: None,
                    group: Some(format!("row_{index}")),
                    marks: [("online", "on"), ("offline", "off")]
                        .map(|(state, mark)| (state.to_owned(), format!("row_{index}/{mark}_{index}")))
                        .into(),
                })
                .collect(),
            select: None,
            below: None,
        };
        resolved(tree, &binding)
    }

    /// Each grouped row's marks shown, "on" or "off", empty when none; `None` when the row is hidden.
    fn marks(tree: &UiTree) -> TestResult<Vec<Option<String>>> {
        (0..3)
            .map(|row| -> TestResult<Option<String>> {
                let group = tree.find([format!("row_{row}")]).ok_or("missing row")?;
                if !tree.is_visible(group) {
                    return Ok(None);
                }
                let mut shown = Vec::new();
                for mark in ["on", "off"] {
                    let id = tree
                        .find([format!("row_{row}"), format!("{mark}_{row}")])
                        .ok_or("missing mark")?;
                    if tree.is_visible(id) {
                        shown.push(mark);
                    }
                }
                Ok(Some(shown.join(",")))
            })
            .collect()
    }

    /// Entries named `name` with their states.
    fn stated(entries: &[(&str, Option<&str>)]) -> Vec<(Row, Option<String>)> {
        entries
            .iter()
            .map(|&(name, state)| (Row::new(name), state.map(str::to_owned)))
            .collect()
    }

    fn entries(count: usize) -> Vec<Row> {
        (0..count)
            .map(|index| Row::new(format!("entry {index}")))
            .collect()
    }

    fn node<'a>(tree: &'a UiTree, path: &str) -> TestResult<&'a UiNode> {
        let id = tree.find(path.split('/')).ok_or("missing control")?;
        Ok(tree.node(id).ok_or("missing node")?)
    }

    /// Each row's label text when its row is shown, `None` when hidden.
    fn shown(tree: &UiTree) -> TestResult<Vec<Option<String>>> {
        ["row_0/label_0", "row_1/label_1", "row_2/label_2", "label_3"]
            .into_iter()
            .map(|path| -> TestResult<Option<String>> {
                let id = tree.find(path.split('/')).ok_or("missing label")?;
                let text = tree.node(id).ok_or("missing node")?.text.clone();
                Ok(tree.is_visible(id).then(|| text.unwrap_or_default()))
            })
            .collect()
    }

    fn checked(tree: &UiTree, path: &str) -> TestResult<bool> {
        let ControlState::Button(state) = &node(tree, path)?.control else {
            return Err("not a button".into());
        };
        Ok(state.checked())
    }

    /// The top-left of `img_select` when shown.
    fn select_at(tree: &UiTree) -> TestResult<Option<[i32; 2]>> {
        let id = tree.find(["img_select"]).ok_or("missing select")?;
        let [x, y, _, _] = tree.node(id).ok_or("missing node")?.rect;
        Ok(tree.is_visible(id).then_some([x, y]))
    }

    fn frame(events: Vec<UiEvent>, cursor: Option<[f64; 2]>, double: bool) -> UiFrame {
        UiFrame {
            events,
            input: UiInput {
                cursor: cursor.map(|[x, y]| CursorPosition { x, y }),
                left: MouseButtonState {
                    double,
                    ..MouseButtonState::default()
                },
                ..UiInput::default()
            },
            ..UiFrame::default()
        }
    }

    fn text(count: usize, range: std::ops::Range<usize>) -> Vec<Option<String>> {
        let mut rows: Vec<_> = range.map(|index| Some(format!("entry {index}"))).collect();
        rows.resize(count, None);
        rows
    }

    #[test] // UIS-035A (Q-2408): entry f + i fills row i; rows without an entry are hidden, by their group if any.
    fn uis_035a_q2408_fewer_as_many_and_more_entries_than_rows() -> TestResult {
        let mut tree = tree()?;
        let controls = controls(&tree)?;
        let mut list = RowList::default();
        for (count, labels) in [
            (0, text(4, 0..0)),
            (2, text(4, 0..2)),
            (4, text(4, 0..4)),
            (6, text(4, 0..4)),
        ] {
            list.set_entries(entries(count));
            list.set_first(0);
            list.sync(&mut tree, &controls);
            assert_eq!(shown(&tree)?, labels, "{count} entries");
            // The layout text is never shown: a row without an entry has none.
            assert_eq!(
                node(&tree, "label_3")?.text.as_deref(),
                Some(if count < 4 { "" } else { "entry 3" })
            );
            // A hidden grouped row hides its group, its button with it; the label-only row hides its label.
            assert_eq!(
                tree.is_visible(tree.find(["row_1"]).ok_or("missing row")?),
                count > 1
            );
        }
        // With more entries than rows the wheel over the rows moves f by one, within 0 … entries − rows.
        let over = Some([100.0, 40.0]);
        for (wheel, first) in [(-1.0, 1), (-1.0, 2), (-1.0, 2), (1.0, 1)] {
            let events = list.input(&tree, &controls, &frame(vec![], over, false), wheel);
            list.sync(&mut tree, &controls);
            assert_eq!((events, list.first()), (RowEvents::default(), first), "{wheel}");
            assert_eq!(shown(&tree)?, text(4, first..first + 4));
        }
        // Not when the cursor is off the rows.
        list.input(&tree, &controls, &frame(vec![], Some([100.0, 95.0]), false), -1.0);
        assert_eq!(list.first(), 1);
        // With no more entries than rows the wheel moves the selection, as the list's.
        list.set_entries(entries(3));
        list.set_first(0);
        list.set_selected(None);
        for (wheel, selected, changed) in [
            (-1.0, 0, true),
            (-1.0, 1, true),
            (-1.0, 2, true),
            (-1.0, 2, false),
            (1.0, 1, true),
        ] {
            let events = list.input(&tree, &controls, &frame(vec![], over, false), wheel);
            assert_eq!(
                (list.selected(), events.changed),
                (Some(selected), changed),
                "{wheel}"
            );
            assert_eq!(list.first(), 0);
        }
        Ok(())
    }

    #[test] // UIS-035A (Q-2408): a press on a row's button, or on a label without one, selects its entry.
    fn uis_035a_q2408_a_press_on_the_button_or_the_label_selects_and_holds_the_button() -> TestResult {
        let mut tree = tree()?;
        let controls = controls(&tree)?;
        let mut list = RowList::default();
        list.set_entries(entries(6));
        list.set_first(1);
        list.set_selected(Some(1));
        list.sync(&mut tree, &controls);
        // `select` keeps its layout distance from row 0's label (−4, −2) on the selected entry's row.
        assert_eq!(select_at(&tree)?, Some([6, 8]));
        assert!(checked(&tree, "row_0/btn_0")?);
        let button = tree.find(["row_1", "btn_1"]).ok_or("missing button")?;
        let events = list.input(
            &tree,
            &controls,
            &frame(vec![UiEvent::Down { node: button }], None, false),
            0.0,
        );
        list.sync(&mut tree, &controls);
        assert_eq!(
            events,
            RowEvents {
                changed: true,
                double: None
            }
        );
        assert_eq!(list.selected(), Some(2));
        assert_eq!(select_at(&tree)?, Some([6, 28]));
        assert!(checked(&tree, "row_1/btn_1")? && !checked(&tree, "row_0/btn_0")?);
        // A press on the label of a row with a button does nothing; on a label without one it selects.
        let grouped = tree.find(["row_2", "label_2"]).ok_or("missing label")?;
        let single = tree.find(["label_3"]).ok_or("missing label")?;
        let events = list.input(
            &tree,
            &controls,
            &frame(vec![UiEvent::Click { node: grouped }], None, false),
            0.0,
        );
        assert_eq!((events.changed, list.selected()), (false, Some(2)));
        let events = list.input(
            &tree,
            &controls,
            &frame(vec![UiEvent::Click { node: single }], None, false),
            0.0,
        );
        list.sync(&mut tree, &controls);
        assert_eq!((events.changed, list.selected()), (true, Some(4)));
        assert_eq!(select_at(&tree)?, Some([6, 68]));
        assert!(!checked(&tree, "row_1/btn_1")?);
        // Pressing the selected entry again changes nothing.
        let events = list.input(
            &tree,
            &controls,
            &frame(vec![UiEvent::Click { node: single }], None, false),
            0.0,
        );
        assert_eq!(events, RowEvents::default());
        // `select` hides while the selected entry is not among those shown, and comes back with it.
        list.set_selected(Some(0));
        list.sync(&mut tree, &controls);
        assert_eq!(select_at(&tree)?, None);
        for row in 0..3 {
            assert!(!checked(&tree, &format!("row_{row}/btn_{row}"))?, "{row}");
        }
        list.set_first(0);
        list.sync(&mut tree, &controls);
        assert_eq!(select_at(&tree)?, Some([6, 8]));
        // A row without an entry takes no press.
        list.set_entries(entries(1));
        let events = list.input(
            &tree,
            &controls,
            &frame(vec![UiEvent::Down { node: button }], None, false),
            0.0,
        );
        assert_eq!((events, list.selected()), (RowEvents::default(), Some(0)));
        Ok(())
    }

    #[test] // UIS-035A (Q-2408): a double-click on a row's button, or on a label without one, is the list's.
    fn uis_035a_q2408_a_double_click_on_a_row_reports_its_entry() -> TestResult {
        let mut tree = tree()?;
        let controls = controls(&tree)?;
        let mut list = RowList::default();
        list.set_entries(entries(6));
        list.set_first(2);
        list.sync(&mut tree, &controls);
        let button = tree.find(["row_1", "btn_1"]).ok_or("missing button")?;
        let label = tree.find(["label_3"]).ok_or("missing label")?;
        // The second release over the button: its click with a double-click.
        let double = list.input(
            &tree,
            &controls,
            &frame(vec![UiEvent::Click { node: button }], Some([100.0, 40.0]), true),
            0.0,
        );
        assert_eq!(double.double, Some(3));
        // A single click, or a double-click released off the button, is not one.
        for (cursor, is_double) in [(Some([100.0, 40.0]), false), (Some([100.0, 95.0]), true)] {
            let events = list.input(
                &tree,
                &controls,
                &frame(vec![UiEvent::Click { node: button }], cursor, is_double),
                0.0,
            );
            assert_eq!(events.double, None, "{cursor:?}");
        }
        let events = list.input(
            &tree,
            &controls,
            &frame(vec![UiEvent::DoubleClick { node: label }], None, false),
            0.0,
        );
        assert_eq!(events.double, Some(5));
        // A double-click on a row's label when it has a button is not the row's.
        let other = tree.find(["row_0", "label_0"]).ok_or("missing label")?;
        let events = list.input(
            &tree,
            &controls,
            &frame(vec![UiEvent::DoubleClick { node: other }], None, false),
            0.0,
        );
        assert_eq!(events.double, None);
        Ok(())
    }

    #[test] // UIS-035A (Q-2408), UIS-035: an entry's colour colours its label; 0xEFFFFFFF keeps the layout colour.
    fn uis_035a_q2408_a_coloured_entry_colours_its_label_until_it_inherits_again() -> TestResult {
        let colour = |tree: &UiTree, path: &str| -> TestResult<u32> {
            let NodeKind::Text(text) = &node(tree, path)?.kind else {
                return Err("not a text".into());
            };
            Ok(text.colour)
        };
        let mut tree = tree()?;
        let controls = controls(&tree)?;
        let mut list = RowList::default();
        let mut rows = entries(4);
        if let Some(row) = rows.get_mut(1) {
            row.colour = 0xff00_ff00;
            row.tooltip = Some(cs_formats::layout::TextValue::Literal("a tip".into()));
        }
        list.set_entries(rows);
        list.sync(&mut tree, &controls);
        assert_eq!(colour(&tree, "row_1/label_1")?, 0xff00_ff00);
        assert_eq!(colour(&tree, "row_0/label_0")?, LAYOUT_COLOUR);
        assert_eq!(
            node(&tree, "row_1/btn_1")?.tooltip,
            Some(cs_formats::layout::TextValue::Literal("a tip".into()))
        );
        // The coloured entry scrolls to row 0: row 1 takes back its layout colour and loses the tooltip.
        list.set_entries(
            entries(4)
                .into_iter()
                .chain([Row {
                    colour: 0xff00_00ff,
                    ..Row::new("blue")
                }])
                .collect(),
        );
        list.set_first(1);
        list.sync(&mut tree, &controls);
        assert_eq!(colour(&tree, "row_1/label_1")?, LAYOUT_COLOUR);
        assert_eq!(colour(&tree, "label_3")?, 0xff00_00ff);
        assert_eq!(node(&tree, "row_1/btn_1")?.tooltip, None);
        list.set_entries(entries(5));
        list.sync(&mut tree, &controls);
        assert_eq!(colour(&tree, "label_3")?, LAYOUT_COLOUR);
        Ok(())
    }

    #[test] // UIS-035A (Q-2482): a row shows its entry's state's mark only; no state, or none named, shows none.
    fn uis_035a_q2482_each_state_shows_its_mark_only() -> TestResult {
        let mut tree = tree()?;
        let controls = marked_controls(&tree)?;
        let mut list = RowList::default();
        list.set_entries_with_states(stated(&[
            ("Ash", Some("online")),
            ("Elm", Some("offline")),
            ("Mica", Some("party")),
        ]));
        list.sync(&mut tree, &controls);
        let some = |marks: [&str; 3]| marks.map(|mark| Some(mark.to_owned())).to_vec();
        // `party` names no control on these rows: its row shows no mark.
        assert_eq!(marks(&tree)?, some(["on", "off", ""]));
        list.set_entries_with_states(stated(&[("Ash", Some("offline")), ("Elm", None)]));
        list.sync(&mut tree, &controls);
        assert_eq!(marks(&tree)?, [Some("off".to_owned()), Some(String::new()), None]);
        // A list without states shows no mark.
        list.set_entries(entries(3));
        list.sync(&mut tree, &controls);
        assert_eq!(marks(&tree)?, some(["", "", ""]));
        Ok(())
    }

    #[test] // UIS-035A (Q-2482): a state change shows the new state's mark at once, and a row reused after scrolling
    // shows the mark of the entry it now holds.
    fn uis_035a_q2482_a_changed_state_and_a_reused_row_show_the_new_mark() -> TestResult {
        let mut tree = tree()?;
        let controls = marked_controls(&tree)?;
        let mut list = RowList::default();
        let some = |marks: [&str; 3]| marks.map(|mark| Some(mark.to_owned())).to_vec();
        let five = |third: &str| {
            stated(&[
                ("Ash", Some("online")),
                ("Elm", Some("online")),
                ("Fir", Some(third)),
                ("Mica", Some("offline")),
                ("Oak", Some("online")),
            ])
        };
        list.set_entries_with_states(five("online"));
        list.sync(&mut tree, &controls);
        assert_eq!(marks(&tree)?, some(["on", "on", "on"]));
        list.set_entries_with_states(five("offline"));
        list.sync(&mut tree, &controls);
        assert_eq!(marks(&tree)?, some(["on", "on", "off"]));
        // The wheel over the rows moves f by one: each row shows the next entry's mark.
        let over = Some([100.0, 40.0]);
        for (first, expected) in [(1, ["on", "off", "off"]), (2, ["off", "off", "on"])] {
            list.input(&tree, &controls, &frame(vec![], over, false), -1.0);
            list.sync(&mut tree, &controls);
            assert_eq!(list.first(), first);
            assert_eq!(marks(&tree)?, some(expected), "{first}");
        }
        list.set_first(0);
        list.sync(&mut tree, &controls);
        assert_eq!(marks(&tree)?, some(["on", "on", "off"]));
        Ok(())
    }

    #[test] // UIS-035A (Q-2482): a mark that is missing or not inside its row's group leaves the rows unresolved.
    fn uis_035a_q2482_a_mark_outside_its_group_is_unresolved() -> TestResult {
        let tree = tree()?;
        let find = |path: &str| tree.find(path.split('/'));
        for (group, mark) in [
            (Some("row_0"), "row_0/missing"),
            (Some("row_0"), "row_1/on_1"),
            (Some("row_0"), "img_select"),
            (None, "row_0/on_0"),
        ] {
            let binding = ListRows {
                rows: vec![ListRow {
                    label: "row_0/label_0".into(),
                    button: None,
                    group: group.map(str::to_owned),
                    marks: [("online".to_owned(), mark.to_owned())].into(),
                }],
                select: None,
                below: None,
            };
            assert_eq!(
                RowControls::resolve(&binding, &tree, find),
                None,
                "{group:?} {mark}"
            );
        }
        assert!(marked_controls(&tree).is_ok());
        Ok(())
    }

    #[test] // UIS-035A: a binding whose control is missing or of another kind is unresolved, as a missing list.
    fn uis_035a_q2408_rows_with_a_missing_or_wrong_control_are_unresolved() -> TestResult {
        let tree = tree()?;
        let find = |path: &str| tree.find(path.split('/'));
        for (label, button, select) in [
            ("label_9", None, None),
            ("row_0/btn_0", None, None),
            ("label_3", Some("label_3"), None),
            ("label_3", None, Some("label_3")),
        ] {
            let binding = ListRows {
                rows: vec![ListRow {
                    label: label.into(),
                    button: button.map(str::to_owned),
                    group: None,
                    marks: Default::default(),
                }],
                select: select.map(str::to_owned),
                below: None,
            };
            assert_eq!(
                RowControls::resolve(&binding, &tree, find),
                None,
                "{label} {button:?} {select:?}"
            );
        }
        Ok(())
    }

    #[test] // UIS-035A (Q-2578): `below` moves, with all it holds, to the left and the bottom of the last shown row's
    // group (the label-only row's label), to row 0's top with no row shown; the window's rectangle stays.
    fn uis_035a_q2578_below_follows_the_last_shown_row_with_all_it_holds() -> TestResult {
        let mut tree = below_tree()?;
        let controls = resolved(&tree, &below_binding())?;
        let root = tree.root().ok_or("missing root")?;
        let window = tree.node(root).ok_or("missing node")?.rect;
        let mut list = RowList::default();
        for (count, at) in [
            // 2 of the 4 rows shown: row 1's group, (0, 30)–(200, 50).
            (2, [0, 50]),
            // None shown: row 0's top.
            (0, [0, 10]),
            // All shown: the last row is the label-only row, (10, 70)–(190, 90).
            (4, [10, 90]),
            (6, [10, 90]),
            (3, [0, 70]),
            (1, [0, 30]),
        ] {
            list.set_entries(entries(count));
            list.sync(&mut tree, &controls);
            assert_eq!(after(&tree)?, after_at(at), "{count} entries");
            assert_eq!(
                tree.node(root).ok_or("missing node")?.rect,
                window,
                "{count} entries"
            );
        }
        // Scrolled to the last entries, all rows stay shown.
        list.set_entries(entries(6));
        list.input(&tree, &controls, &frame(vec![], Some([100.0, 40.0]), false), -1.0);
        list.sync(&mut tree, &controls);
        assert_eq!(list.first(), 1);
        assert_eq!(after(&tree)?, after_at([10, 90]));
        // The rows themselves stay.
        assert_eq!(rect(&tree, "row_1")?, [0, 30, 200, 50]);
        assert_eq!(rect(&tree, "label_3")?, [10, 70, 190, 90]);
        Ok(())
    }

    #[test] // UIS-035A (Q-2578): a row without a group is its label's and button's bounding rectangle.
    fn uis_035a_q2578_a_row_without_a_group_takes_its_label_and_button() -> TestResult {
        let mut tree = below_tree()?;
        let mut binding = below_binding();
        binding.rows.truncate(1);
        binding.rows.push(ListRow {
            label: "text_free".into(),
            button: Some("btn_free".into()),
            group: None,
            marks: Default::default(),
        });
        let controls = resolved(&tree, &binding)?;
        let mut list = RowList::default();
        // (30, 60)–(120, 70) and (40, 58)–(100, 74) make (30, 58)–(120, 74).
        for (count, at) in [(2, [30, 74]), (1, [0, 30]), (0, [0, 10]), (3, [30, 74])] {
            list.set_entries(entries(count));
            list.sync(&mut tree, &controls);
            assert_eq!(after(&tree)?, after_at(at), "{count} entries");
        }
        Ok(())
    }

    #[test] // UIS-035A (Q-2578): a list without `below` moves no control.
    fn uis_035a_q2578_a_list_without_below_moves_nothing() -> TestResult {
        let paths = [
            "base_after",
            "base_after/btn_after",
            "text_free",
            "btn_free",
            "row_0",
            "row_2/label_2",
            "label_3",
        ];
        let rects = |tree: &UiTree| -> TestResult<Vec<[i32; 4]>> {
            paths.iter().map(|path| rect(tree, path)).collect()
        };
        let mut tree = below_tree()?;
        let layout = rects(&tree)?;
        let controls = controls(&tree)?;
        assert_eq!(controls.below, None);
        let mut list = RowList::default();
        for count in [2, 0, 4, 6] {
            list.set_entries(entries(count));
            list.sync(&mut tree, &controls);
            assert_eq!(rects(&tree)?, layout, "{count} entries");
        }
        Ok(())
    }

    #[test] // UIS-035A (Q-2578): `below` stays where it is when the rows are not one column from top to bottom, or
    // when it is, holds or lies inside a row's control; a missing `below` leaves the rows unresolved.
    fn uis_035a_q2578_below_stays_unless_the_rows_are_one_column_apart_from_it() -> TestResult {
        let free = |label: &str| ListRow {
            label: label.into(),
            button: None,
            group: None,
            marks: Default::default(),
        };
        let reordered = |order: &[usize]| {
            let mut binding = below_binding();
            let rows = binding.rows.clone();
            binding.rows = order
                .iter()
                .filter_map(|&index| rows.get(index).cloned())
                .collect();
            binding
        };
        let below = |path: &str| ListRows {
            below: Some(path.into()),
            ..binding()
        };
        let side = {
            let mut binding = below_binding();
            binding.rows.truncate(1);
            binding.rows.push(free("text_side"));
            binding
        };
        for (binding, path) in [
            // Bottom to top.
            (reordered(&[1, 0, 2, 3]), "base_after"),
            // Side by side.
            (side, "base_after"),
            // A row's group, and a control inside one.
            (below("row_1"), "row_1"),
            (below("row_0/on_0"), "row_0/on_0"),
        ] {
            let mut tree = below_tree()?;
            let before = rect(&tree, path)?;
            let rows = rect(&tree, "row_0")?;
            let controls = resolved(&tree, &binding)?;
            let mut list = RowList::default();
            for count in [2, 0, 4] {
                list.set_entries(entries(count));
                list.sync(&mut tree, &controls);
                assert_eq!(rect(&tree, path)?, before, "{path} {count} entries");
                assert_eq!(rect(&tree, "row_0")?, rows, "{path} {count} entries");
            }
        }
        // One column again: it moves.
        let mut tree = below_tree()?;
        let controls = resolved(&tree, &reordered(&[0, 1, 3]))?;
        let mut list = RowList::default();
        list.set_entries(entries(3));
        list.sync(&mut tree, &controls);
        assert_eq!(after(&tree)?, after_at([10, 90]));
        // A `below` the window lacks leaves the rows unresolved, as any missing control.
        let tree = below_tree()?;
        let find = |path: &str| tree.find(path.split('/'));
        assert_eq!(RowControls::resolve(&below("base_missing"), &tree, find), None);
        Ok(())
    }
}
