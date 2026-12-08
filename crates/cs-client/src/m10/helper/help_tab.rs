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
use cs_profile::engine::{
    front::screen_path,
    helper::{HelpMenu, TOPICS},
};
use cs_ui::{NodeId, UiEvent, UiFrame, controls::ControlState, tree::UiTree, windows::WindowId};

use crate::front::{FrontContent, FrontRuntime, Screen};

const WINDOW: &str = "helper";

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
}

impl Controls {
    fn find(content: &FrontContent, tree: &UiTree, hud: Option<&crate::hud::Hud>, nation: u32) -> Self {
        let resolve = |role| {
            hud.and_then(|hud| hud.m10_control(WINDOW, role))
                .or_else(|| {
                    crate::m10::resolve_control_for_nation(&content.profile, tree, WINDOW, role, nation)
                })
                .or_else(|| {
                    let remap = crate::m10::control_binding(&content.profile, WINDOW)
                        .and_then(|binding| crate::m10::field(binding, "ids"))
                        .and_then(|ids| crate::m10::field(ids, role));
                    if matches!(remap, Some(cs_profile::ProfileValue::Record(_))) {
                        return None;
                    }
                    let path = screen_path(&content.profile, WINDOW, role)?;
                    tree.find(path.split('/'))
                })
        };
        Self {
            tree: resolve("tree_help"),
            body: resolve("txt_help"),
            search: resolve("edit_find"),
            back: resolve("txt_back"),
        }
    }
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
        let query = query.map(str::to_ascii_lowercase);
        let descendants = query
            .as_ref()
            .and_then(|_| self.current.map(|root| descendants(topics, root)));
        for topic in topics.iter().filter(|topic| {
            descendants
                .as_ref()
                .map_or(topic.parent == self.current, |ids| ids.contains(&topic.id))
        }) {
            let caption = resolve(topic.title);
            if query
                .as_ref()
                .is_some_and(|query| !caption.to_ascii_lowercase().contains(query))
            {
                continue;
            }
            if let Some(row) = add_row(tree, tree_id, topic.id.to_string(), caption) {
                self.rows.push((row, topic.id));
            }
        }
        if self.rows.is_empty() && query.is_some() {
            add_row(tree, tree_id, "empty".into(), resolve("quests.help.none"));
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

fn add_row(tree: &mut UiTree, parent: NodeId, id: String, caption: String) -> Option<NodeId> {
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
    tree.node_mut(row)?.text = Some(caption);
    Some(row)
}

fn check_button(tree: &mut UiTree, id: NodeId, checked: bool) {
    if let Some(node) = tree.node_mut(id)
        && let (NodeKind::Button { mode, .. }, ControlState::Button(button)) =
            (&mut node.kind, &mut node.control)
    {
        *mode = ButtonMode::Push;
        button.set_checked(checked);
        node.button_visual = if checked {
            cs_ui::tree::ButtonVisual::Pressed
        } else {
            cs_ui::tree::ButtonVisual::Normal
        };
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
        let Some(window) = window.and_then(|id| self.ui.windows.window_mut(id)) else {
            return;
        };
        let tree = &mut window.tree;
        let controls = Controls::find(&self.content, tree, self.hud.as_deref(), nation);
        let config = Config::new(&self.content.profile, tree);
        let active_help =
            active.filter(|&index| helper.tabs.get(index).is_some_and(|tab| tab.name == "help"));
        if active_help.is_none() {
            self.help_tab.views.reset(tree, &config, false);
            if self.help_tab.tab.take().is_some() {
                self.help_tab.clear(tree, &controls);
            }
            return;
        }
        let resolve = |id: &str| {
            if self.content.strings.get(&self.options.language, id).is_none()
                && let Some(text) = crate::front::nqp_runtime::strings::english(id)
            {
                return text.to_owned();
            }
            self.content.format(&self.options.language, id, &[])
        };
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
