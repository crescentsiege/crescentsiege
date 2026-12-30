//! Journal help tab and its template menu (HLP-014, HLP-015).

#[path = "help_tab/views.rs"]
mod views;

pub(crate) use views::HelpPaint;
use views::{Config, Views};

use std::collections::{BTreeMap, BTreeSet};

use cs_formats::{
    layout::{ButtonMode, LayoutNode, NodeKind},
    table::{KeyRef, Table, Value},
};
use cs_profile::engine::helper::{HelpMenu, TOPICS};
use cs_ui::{
    NodeId, UiEvent, UiFrame,
    controls::{
        ControlState,
        tree::{ListMetrics, RowMetrics},
    },
    tree::UiTree,
    windows::WindowId,
};

use crate::front::{
    FrontContent, FrontRuntime, Screen,
    nqp_runtime::{heading_min_pitch, tree_heading_buttons},
};

const WINDOW: &str = "helper";
/// `tree_help`'s item gap, line gap and indent (Q-2086).
const ITEM_GAP: i32 = 3;
const LINE_GAP: i32 = 3;
const INDENT: i32 = 35;

#[derive(Default)]
pub(in crate::front) struct HelpTab {
    window: Option<WindowId>,
    tab: Option<usize>,
    root: Option<u32>,
    current: Option<u32>,
    copies: Vec<(NodeId, u32)>,
    rows: Vec<(NodeId, u32)>,
    views: Views,
}

#[derive(Clone, Copy)]
struct Topic<'a> {
    id: u32,
    parent: Option<u32>,
    kind: &'a str,
    title: &'a str,
    body: Option<&'a str>,
    order: u64,
}

fn topics(table: Option<&Table>) -> Vec<Topic<'_>> {
    let mut topics: Vec<_> = table
        .into_iter()
        .flat_map(Table::rows)
        .take(4096)
        .filter_map(|row| {
            let KeyRef::U32(id) = row.key() else { return None };
            let Value::Enum { name: kind, .. } = row.get("kind")? else {
                return None;
            };
            let Value::Text(title) = row.get("title")? else {
                return None;
            };
            let Value::UInt(order) = row.get("order")? else {
                return None;
            };
            let parent = match row.get("parent") {
                Some(Value::UInt(parent)) => u32::try_from(parent).ok(),
                _ => None,
            };
            let body = match row.get("body") {
                Some(Value::Text(body)) => Some(body),
                _ => None,
            };
            Some(Topic {
                id,
                parent,
                kind,
                title,
                body,
                order,
            })
        })
        .collect();
    topics.sort_by_key(|topic| (topic.order, topic.id));
    topics
}

struct Controls {
    tree: Option<NodeId>,
    body: Option<NodeId>,
    search: Option<NodeId>,
    back: Option<NodeId>,
    /// `tree_help`'s entry template: the `txt_default` beside it (HLP-014, Q-2086).
    row: Option<NodeId>,
    /// `tree_help`'s template buttons for an entry with children, the expanded one first (Q-1807).
    heading: Vec<LayoutNode>,
}

impl Controls {
    /// The roles resolve as the window's binding list binds them, so a control is found exactly when the missing
    /// control report and LAY-060 leave it out: the `ids` entry, else the `profile/ui/screens.toml` path (GST-012),
    /// else the canonical ID.
    fn find(content: &FrontContent, tree: &UiTree, hud: Option<&crate::hud::Hud>, nation: u32) -> Self {
        let resolve = |role| {
            hud.and_then(|hud| hud.m10_control(WINDOW, role)).or_else(|| {
                crate::m10::resolve_control_for_nation(&content.profile, tree, WINDOW, role, nation)
            })
        };
        let tree_help = resolve("tree_help");
        Self {
            tree: tree_help,
            body: resolve("txt_help"),
            search: resolve("edit_find"),
            back: resolve("txt_back"),
            row: row_template(tree, tree_help),
            heading: Vec::new(),
        }
    }

    /// Hides the entry template at load: only its copies draw (HLP-014, Q-2086). The views' own templates are
    /// hidden by [Config::new].
    fn hide_templates(&self, tree: &mut UiTree) {
        if let Some(id) = self.row {
            tree.set_hidden(id, true);
        }
    }
}

/// The `txt_default` in the group holding `tree` (HLP-014, Q-2086).
fn row_template(tree: &UiTree, tree_help: Option<NodeId>) -> Option<NodeId> {
    let group = tree.node(tree_help?)?.parent()?;
    tree.find_from(group, ["txt_default"])
}

impl HelpTab {
    fn clear(&mut self, tree: &mut UiTree, controls: &Controls) {
        for (id, _) in self.copies.drain(..) {
            tree.remove_subtree(id);
        }
        self.clear_rows(tree, controls);
        self.root = None;
        self.current = None;
    }

    fn clear_rows(&mut self, tree: &mut UiTree, controls: &Controls) {
        self.rows.clear();
        if let Some(id) = controls.tree {
            tree.clear_tree_rows(id);
        }
    }

    fn show(
        &mut self,
        tree: &mut UiTree,
        controls: &Controls,
        menu: Option<&HelpMenu>,
        topics: &[Topic<'_>],
        resolve: &impl Fn(&str) -> String,
    ) {
        self.clear(tree, controls);
        self.root = topics
            .iter()
            .find(|topic| topic.parent.is_none())
            .map(|topic| topic.id);
        self.current = self.root;
        let Some((menu, template)) =
            menu.and_then(|menu| tree.find(menu.template.split('/')).map(|node| (menu, node)))
        else {
            self.show_topic(tree, controls, topics, resolve);
            return;
        };
        tree.set_hidden(template, true);
        if let Some(parent) = tree.node(template).and_then(|node| node.parent()) {
            let siblings = tree
                .node(parent)
                .map(|node| node.children().to_vec())
                .unwrap_or_default();
            for id in siblings {
                tree.clear_tree_rows(id);
            }
        }
        let mut sibling = template;
        let roots = topics.iter().filter(|topic| topic.parent.is_none()).take(16);
        self.root = roots.clone().next().map(|topic| topic.id);
        for (index, topic) in roots.enumerate() {
            let [x, y] = menu.origin.map(i32::from);
            let [dx, dy] = menu.step.map(i32::from);
            let n = index as i32;
            let position = [x + n * dx, y + n * dy];
            if let Some(copy) =
                tree.copy_captioned_button_after(template, sibling, position, &resolve(topic.title))
            {
                self.copies.push((copy, topic.id));
                sibling = copy;
            }
        }
        self.current = self.root;
        self.show_topic(tree, controls, topics, resolve);
    }

    fn show_topic(
        &mut self,
        tree: &mut UiTree,
        controls: &Controls,
        topics: &[Topic<'_>],
        resolve: &impl Fn(&str) -> String,
    ) {
        let current = topics.iter().find(|topic| Some(topic.id) == self.current);
        let faq = current.is_some_and(|topic| topic.kind == "faq");
        let body = current
            .filter(|topic| topic.kind == "page")
            .and_then(|topic| topic.body);
        if let Some(id) = controls.search {
            tree.set_hidden(id, !faq);
            if let Some(node) = tree.node_mut(id) {
                node.text = Some(String::new());
            }
        }
        if let Some(id) = controls.body {
            tree.set_hidden(id, body.is_none());
            if let Some(node) = tree.node_mut(id) {
                node.text = Some(body.map_or_else(String::new, resolve));
                if let ControlState::Text(state) = &mut node.control {
                    state.markup = true;
                }
            }
        }
        for id in [controls.back, controls.tree, controls.body]
            .into_iter()
            .flatten()
        {
            if let Some(node) = tree.node_mut(id) {
                node.right_click = true;
            }
        }
        self.list_rows(tree, controls, topics, resolve, faq.then_some(""));
    }

    fn list_rows(
        &mut self,
        tree: &mut UiTree,
        controls: &Controls,
        topics: &[Topic<'_>],
        resolve: &impl Fn(&str) -> String,
        query: Option<&str>,
    ) {
        self.clear_rows(tree, controls);
        let Some(tree_id) = controls.tree else { return };
        if let Some(ControlState::Tree(state)) = tree.node_mut(tree_id).map(|node| &mut node.control) {
            // Q-2086: Q-1807's tree rule with item gap 3, line gap 3 and indent 35; the first entry starts the item gap
            // right of the tree, and each entry's text draws by its template's alignment (Q-2190).
            state.metrics = RowMetrics {
                min_pitch: heading_min_pitch(&controls.heading),
                button_gap: ITEM_GAP,
                item_gap: ITEM_GAP,
                aligned_text: true,
            };
            state.lists = Some(ListMetrics {
                indent: INDENT,
                item_gap: ITEM_GAP,
                line_gap: LINE_GAP,
            });
        }
        let Some(query) = query.map(str::to_ascii_lowercase) else {
            let mut listed = BTreeSet::new();
            self.add_entries(
                tree,
                controls,
                topics,
                resolve,
                tree_id,
                self.current,
                &mut listed,
            );
            return;
        };
        let descendants = self.current.map(|root| descendants(topics, root));
        for topic in topics.iter().filter(|topic| {
            descendants
                .as_ref()
                .map_or(topic.parent == self.current, |ids| ids.contains(&topic.id))
        }) {
            let caption = resolve(topic.title);
            if !caption.to_ascii_lowercase().contains(&query) {
                continue;
            }
            if let Some(row) = add_entry(tree, controls, tree_id, topic.id.to_string(), caption, false) {
                self.rows.push((row, topic.id));
            }
        }
        if self.rows.is_empty() {
            add_entry(
                tree,
                controls,
                tree_id,
                "empty".into(),
                resolve("quests.help.none"),
                false,
            );
        }
    }

    /// Adds the children of topic `of` under `parent`, each with its own children below it, folded (Q-2086).
    #[allow(clippy::too_many_arguments)]
    fn add_entries(
        &mut self,
        tree: &mut UiTree,
        controls: &Controls,
        topics: &[Topic<'_>],
        resolve: &impl Fn(&str) -> String,
        parent: NodeId,
        of: Option<u32>,
        listed: &mut BTreeSet<u32>,
    ) {
        for topic in topics.iter().filter(|topic| topic.parent == of) {
            if !listed.insert(topic.id) {
                continue;
            }
            let children = topics.iter().any(|child| child.parent == Some(topic.id));
            let caption = resolve(topic.title);
            if let Some(row) = add_entry(tree, controls, parent, topic.id.to_string(), caption, children) {
                self.rows.push((row, topic.id));
                if children {
                    self.add_entries(tree, controls, topics, resolve, row, Some(topic.id), listed);
                }
            }
        }
    }

    fn event(
        &mut self,
        tree: &mut UiTree,
        controls: &Controls,
        config: &Config<'_>,
        topics: &[Topic<'_>],
        resolve: &impl Fn(&str) -> String,
        event: &UiEvent,
    ) {
        if let UiEvent::Click { node } = *event
            && let Some((_, topic)) = self.copies.iter().find(|&&(id, _)| id == node)
        {
            self.views.reset(tree, config, true);
            self.root = Some(*topic);
            self.current = self.root;
            for &(id, _) in &self.copies {
                check_button(tree, id, id == node);
            }
            if let Some(topic) = topics.iter().find(|topic| Some(topic.id) == self.current)
                && self.views.open_topic(tree, config, controls, *topic, resolve)
            {
                return;
            }
            self.show_topic(tree, controls, topics, resolve);
            return;
        }
        match *event {
            UiEvent::TreeSelected { node, selected } if Some(node) == controls.tree => {
                let Some((_, topic)) = self.rows.iter().find(|&&(id, _)| id == selected) else {
                    return;
                };
                if let Some(topic) = topics.iter().find(|entry| entry.id == *topic)
                    && self.views.open_topic(tree, config, controls, *topic, resolve)
                {
                    return;
                }
                self.current = Some(*topic);
                self.show_topic(tree, controls, topics, resolve);
            }
            UiEvent::Click { node } | UiEvent::RightClick { node }
                if Some(node) == controls.back
                    || [controls.tree, controls.body].contains(&Some(node))
                        && matches!(event, UiEvent::RightClick { .. }) =>
            {
                if self.current != self.root {
                    self.current = topics
                        .iter()
                        .find(|topic| Some(topic.id) == self.current)
                        .and_then(|topic| topic.parent);
                    self.show_topic(tree, controls, topics, resolve);
                }
            }
            UiEvent::Submit { node } if Some(node) == controls.search && !self.views.in_faq() => {
                let query = tree
                    .node(node)
                    .and_then(|node| node.text.clone())
                    .unwrap_or_default();
                self.list_rows(tree, controls, topics, resolve, Some(&query));
            }
            _ => {}
        }
    }
}

fn descendants(topics: &[Topic<'_>], root: u32) -> BTreeSet<u32> {
    let mut children = BTreeMap::<u32, Vec<u32>>::new();
    for topic in topics {
        if let Some(parent) = topic.parent {
            children.entry(parent).or_default().push(topic.id);
        }
    }
    let mut visited = BTreeSet::from([root]);
    let mut pending = vec![root];
    while let Some(id) = pending.pop() {
        if let Some(children) = children.get(&id) {
            pending.extend(children.iter().copied().filter(|child| visited.insert(*child)));
        }
    }
    visited.remove(&root);
    visited
}

/// A `tree_help` entry (HLP-014, Q-2086): a copy of the row template showing `caption` (the caption on the row
/// itself without a template), and copies of the tree template's buttons, hidden unless the entry has children.
fn add_entry(
    tree: &mut UiTree,
    controls: &Controls,
    parent: NodeId,
    id: String,
    caption: String,
    children: bool,
) -> Option<NodeId> {
    let row = tree.append_layout(
        parent,
        &LayoutNode {
            kind: NodeKind::TreeNode,
            id,
            rect: [0; 4],
            drag: None,
            role: 0,
            tooltip: None,
            sounds: Default::default(),
            resident: Default::default(),
            hidden: false,
            children: vec![],
        },
    )?;
    match controls
        .row
        .and_then(|template| tree.copy_subtree(template, row, [0, 0]))
    {
        Some(text) => {
            let node = tree.node_mut(text)?;
            // The window must still resolve the authored template while copies are present.
            node.control_id.clear();
            node.text = Some(caption);
        }
        None => tree.node_mut(row)?.text = Some(caption),
    }
    for button in &controls.heading {
        if let Some(copy) = tree.append_layout(row, button) {
            tree.set_hidden(copy, !children);
        }
    }
    Some(row)
}

/// HLP-015: a menu copy checked or cleared. UIS-030A (#234): its look comes with the checked state, so a cleared copy
/// under the pointer keeps its hover.
fn check_button(tree: &mut UiTree, id: NodeId, checked: bool) {
    if let Some(node) = tree.node_mut(id)
        && let NodeKind::Button { mode, .. } = &mut node.kind
    {
        *mode = ButtonMode::Push;
        node.set_checked(checked);
    }
}

impl FrontRuntime {
    pub(in crate::front) fn helper_help_input(&mut self, frame: &UiFrame) {
        if self.screen != Screen::World {
            return;
        }
        let active = self.nqp_journal_tab();
        let helper = &self.content.profile.front_data().helper;
        let window = self.ui.windows.named_window(WINDOW);
        if window != self.help_tab.window {
            self.help_tab = HelpTab {
                window,
                ..HelpTab::default()
            };
        }
        let focused = self.ui.windows.focused() == window && self.ui.messages.focused().is_none();
        let nation = self.nqp_nation();
        let Some(window) = window else { return };
        let Some(live) = self.ui.windows.window(window) else {
            return;
        };
        let mut controls = Controls::find(&self.content, &live.tree, self.hud.as_deref(), nation);
        // Q-1807: the tree template's buttons come from the authored layout, as the live template goes with the rows.
        if let Some(tree_id) = controls.tree
            && let Some(layout) = live
                .layout_asset()
                .and_then(|asset| self.ui.windows.layout(asset))
        {
            controls.heading = tree_heading_buttons(&live.tree, &layout.root, tree_id);
        }
        let Some(window) = self.ui.windows.window_mut(window) else {
            return;
        };
        let tree = &mut window.tree;
        let config = Config::new(&self.content.profile, tree).with_image_sizes(&self.content.image_sizes);
        controls.hide_templates(tree);
        let active_help =
            active.filter(|&index| helper.tabs.get(index).is_some_and(|tab| tab.name == "help"));
        if active_help.is_none() {
            self.help_tab.views.reset(tree, &config, false);
            if self.help_tab.tab.take().is_some() {
                self.help_tab.clear(tree, &controls);
            }
            return;
        }
        let resolve =
            |id: &str| crate::front::nqp_runtime::help_text(&self.content, &self.options.language, id);
        let topics = topics(self.content.tables.get(TOPICS));
        let selected_tab = active_help
            .and_then(|i| helper.tabs.get(i))
            .and_then(|tab| tree.find(tab.button.split('/')))
            .is_some_and(|node| frame.events.contains(&UiEvent::Click { node }));
        if self.help_tab.tab != active_help || selected_tab {
            self.help_tab.views.reset(tree, &config, true);
            self.help_tab.tab = active_help;
            self.help_tab
                .show(tree, &controls, helper.help_menu.as_ref(), &topics, &resolve);
        }
        for event in &frame.events {
            self.help_tab
                .event(tree, &controls, &config, &topics, &resolve, event);
        }
        if focused {
            self.help_tab
                .views
                .input(tree, &config, &controls, &topics, &resolve, frame);
        }
        self.help_tab.views.render(
            tree,
            &config,
            &topics,
            &resolve,
            frame,
            self.controls.text_metrics(),
        );
    }

    pub(in crate::front) fn helper_paint(&self) -> Option<&HelpPaint> {
        self.help_tab.views.paint.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use cs_formats::layout;
    use cs_ui::{
        NodeId, UiBehaviour, UiFrame,
        controls::{ControlState, Controls},
        input::CursorPosition,
        placement::UiScale,
        text::TextEngine,
        tree::{ButtonVisual, UiTree},
    };

    use super::check_button;

    /// UIS-030A (#234), HLP-015: the menu copy a click chose is checked and drawn pressed and the others cleared; a
    /// cleared copy under the pointer draws hover, also when the copies are checked again with the pointer still on
    /// it; the other copy chosen, the pressed look moves to it. The copies are toggles, as a template may be.
    #[test]
    fn uis_030a_234_menu_copies_take_their_look_from_the_checked_state() {
        let layout = layout::read(
            b"format=1\ndesign_size=[640,480]\n[root]\nid='root'\nkind='window'\nrect=[0,0,160,60]\n\
              [[root.children]]\nid='topic_1'\nkind='button'\nmode='toggle'\nrect=[0,0,100,20]\n\
              [[root.children]]\nid='topic_2'\nkind='button'\nmode='toggle'\nrect=[0,25,100,45]\n",
        )
        .unwrap();
        let mut tree = UiTree::new(&layout.root, UiScale::default());
        let [one, two] = ["topic_1", "topic_2"].map(|id| tree.find([id]).unwrap());
        let mut controls = Controls::new(
            TextEngine::new(Default::default(), |_| None).unwrap(),
            Default::default(),
        );
        let look = |tree: &UiTree, id: NodeId| {
            let node = tree.node(id).unwrap();
            let checked = matches!(&node.control, ControlState::Button(button) if button.checked());
            (node.button_visual, checked)
        };
        let choose = |tree: &mut UiTree, chosen: NodeId| {
            for id in [one, two] {
                check_button(tree, id, id == chosen);
            }
        };
        let [down, normal, hover] = [
            (ButtonVisual::Pressed, true),
            (ButtonVisual::Normal, false),
            (ButtonVisual::Hover, false),
        ];
        choose(&mut tree, one);
        assert_eq!((look(&tree, one), look(&tree, two)), (down, normal));
        // The copy's own pass with the pointer on the cleared copy.
        let mut frame = UiFrame::default();
        frame.input.cursor = Some(CursorPosition { x: 50.0, y: 35.0 });
        controls.begin_frame(&frame.input, 0.0);
        controls.mouse(&mut tree, two, &frame.input, &mut frame.events);
        assert_eq!(look(&tree, two), hover);
        choose(&mut tree, one);
        assert_eq!(
            (look(&tree, one), look(&tree, two)),
            (down, hover),
            "chosen again"
        );
        choose(&mut tree, two);
        assert_eq!(
            (look(&tree, one), look(&tree, two)),
            (normal, down),
            "the other chosen"
        );
    }
}
