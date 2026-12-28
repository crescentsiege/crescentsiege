//! Profile-driven settings windows (SET-050 to SET-058, SET-061 to SET-064).

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use cs_formats::{
    layout::{LayoutNode, NodeKind},
    strings::format::{Formatter, Value as Text},
};
use cs_platform::input::KeyCode;
use cs_profile::{
    Profile,
    engine::{
        controls,
        front::{MessageBehaviour, MessageStyle},
    },
    settings_schema::{Applies, Availability, Setting, SettingType},
};
use cs_ui::{
    BoxAnswer, NodeId, UiEvent, UiFrame,
    controls::{ControlState, list::Row},
    input::{KeyboardEvent, UiInput},
    tree::{ButtonVisual, MissingControls, UiTree},
    windows::{WindowId, WindowManager},
};
use serde::Deserialize;
use toml::Value;

use super::{
    files,
    rebind::{self, BINDINGS},
    store::SettingsStore,
};
use crate::{
    front::roles::{FrontContent, PostedBox},
    input::keys::KeyStates,
};

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum CloseRule {
    Apply,
    Discard,
    #[default]
    Ask,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Reopen {
    First,
    #[default]
    Last,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Definition {
    name: String,
    root: String,
    tab: Option<String>,
    hide: Vec<String>,
    open_on: Vec<String>,
    pages: Vec<Page>,
    controls: Vec<Binding>,
    commands: Vec<Command>,
    on_close: CloseRule,
    on_close_by: BTreeMap<String, CloseRule>,
    on_page_change: Option<String>,
    reopen: Reopen,
    stats_line: Option<Stats>,
}

#[derive(Deserialize)]
struct Page {
    id: String,
    group: String,
    selector: Option<Selector>,
    title: Option<String>,
    generate: Option<Generate>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Selector {
    Button {
        button: String,
    },
    Tree {
        tree: String,
        entry: u8,
    },
    Template {
        template: String,
        origin: [i32; 2],
        step: [i32; 2],
        entry: u8,
        #[serde(default)]
        mark: Mark,
    },
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mark {
    #[default]
    Current,
    Chosen,
}

#[derive(Deserialize)]
struct Generate {
    template: String,
    area: String,
    scroll: String,
    row_height: i32,
    rows: Vec<GeneratedRow>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum GeneratedRow {
    Setting(String),
    Header { header: String },
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Toggle,
    Radio,
    Slider,
    Stepper,
    List,
    Number,
    Value,
    Binding,
}

#[derive(Clone, Deserialize)]
struct Binding {
    setting: String,
    control: Option<String>,
    kind: Kind,
    on: Option<Value>,
    off: Option<Value>,
    value: Option<Value>,
    positions: Option<[f64; 2]>,
    offset: Option<f64>,
    scale: Option<f64>,
    /// SET-053 (Q-2459): the last position sets 0, and 0 shows there.
    #[serde(default)]
    max_none: bool,
    prev: Option<String>,
    next: Option<String>,
    label: Option<String>,
    values: Option<Vec<Value>>,
    format: Option<String>,
    commit: Option<String>,
    action: Option<String>,
    slot: Option<usize>,
    enable_if: Option<Condition>,
    #[serde(default)]
    wrap: bool,
    #[serde(default)]
    click_sets: Vec<Assignment>,
    #[serde(default)]
    immediate: bool,
}

impl Binding {
    fn generated(setting: &str, kind: Kind) -> Self {
        Self {
            setting: setting.into(),
            kind,
            control: None,
            on: None,
            off: None,
            value: None,
            positions: None,
            offset: None,
            scale: None,
            max_none: false,
            prev: None,
            next: None,
            label: None,
            values: None,
            format: None,
            commit: None,
            action: None,
            slot: None,
            enable_if: None,
            wrap: false,
            click_sets: vec![],
            immediate: false,
        }
    }
}

#[derive(Clone, Deserialize)]
struct Condition {
    setting: String,
    equals: Value,
}

#[derive(Clone, Deserialize)]
struct Assignment {
    setting: String,
    value: Value,
}

#[derive(Deserialize)]
struct Command {
    control: String,
    command: String,
}

#[derive(Deserialize)]
struct Stats {
    control: String,
    text: String,
    #[serde(default = "one_second")]
    interval: f64,
}

/// The values a statistics line shows (SET-063): `fps` and `frame_ms` from the 1 s window of the ENG-120 snapshot,
/// and the GST-151 version.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StatsLine<'a> {
    pub fps: f64,
    pub frame_ms: f64,
    pub version: &'a str,
}

fn one_second() -> f64 {
    1.0
}

#[derive(Default)]
struct Draft {
    values: BTreeMap<String, Value>,
    edits: BTreeMap<String, Edit>,
    revision: Option<u64>,
    binding_slots: BTreeMap<String, Vec<usize>>,
}

enum Edit {
    Value(Value),
    Reset,
}

impl Draft {
    fn update(&mut self, store: &SettingsStore) -> bool {
        if self.revision.replace(store.revision()) == Some(store.revision()) {
            return false;
        }
        for key in store.schema().keys() {
            if !self.edits.contains_key(key)
                && let Some(effective) = store.effective(key)
                && self.values.get(key) != Some(&effective.value)
            {
                if key == BINDINGS {
                    self.binding_slots.clear();
                }
                self.values.insert(key.clone(), effective.value.clone());
            }
        }
        true
    }

    fn change(&mut self, store: &SettingsStore, key: &str, value: Value) -> bool {
        if !store.can_change(key) || self.values.get(key).is_some_and(|current| equal(current, &value)) {
            return false;
        }
        self.values.insert(key.into(), value.clone());
        if !store
            .effective(key)
            .is_some_and(|current| equal(&current.value, &value))
        {
            self.edits.insert(key.into(), Edit::Value(value));
        } else {
            self.edits.remove(key);
        }
        true
    }

    fn cell_slots(&self, action: &str) -> Vec<usize> {
        self.binding_slots.get(action).cloned().unwrap_or_else(|| {
            let count = self
                .values
                .get(BINDINGS)
                .and_then(|bindings| bindings.get(action))
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            (0..count).collect()
        })
    }

    fn chord_index(&self, action: &str, slot: usize) -> Option<usize> {
        self.binding_slots
            .get(action)
            .map_or(Some(slot), |slots| slots.iter().position(|&cell| cell == slot))
    }

    fn reset(&mut self, store: &SettingsStore, key: &str) {
        if store.can_change(key)
            && let Some(default) = store.default_value(
                key,
                self.values
                    .get("video.monitor")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            )
        {
            if key == BINDINGS {
                self.binding_slots.clear();
            }
            self.values.insert(key.into(), default);
            self.edits.insert(key.into(), Edit::Reset);
        }
    }
}

#[derive(Default)]
struct Instance {
    window: Option<WindowId>,
    root: Option<NodeId>,
    tab: Option<NodeId>,
    hide: Vec<NodeId>,
    page: usize,
    template: Option<NodeId>,
    chosen: Option<usize>,
    pages: Vec<LivePage>,
    controls: Vec<LiveBinding>,
    commands: Vec<(NodeId, String)>,
    stats: Option<NodeId>,
    next_stats: f64,
    draft: Option<Draft>,
    refresh: bool,
}

#[derive(Default)]
struct LivePage {
    group: Option<NodeId>,
    button: Option<NodeId>,
    copy: Option<(NodeId, Mark)>,
    tree: Option<(NodeId, NodeId)>,
    generated: Option<Rows>,
}

struct Rows {
    area: NodeId,
    scroll: Option<NodeId>,
    height: i32,
    nodes: Vec<NodeId>,
    first: i32,
    wheel: f32,
}

impl Rows {
    fn show(&mut self, tree: &mut UiTree, first: i32) {
        let Some(area) = tree.node(self.area) else { return };
        let [_, top, _, bottom] = area.rect;
        let row_px = tree.scale().rect([0, 0, 0, self.height])[3].max(1);
        let visible = (bottom.saturating_sub(top) / row_px).max(0);
        let last = (self.nodes.len() as i32 - visible).max(0);
        self.first = first.clamp(0, last);
        for (i, &node) in self.nodes.iter().enumerate() {
            let row = i as i32 - self.first;
            let shown = (0..visible).contains(&row);
            tree.set_hidden(node, !shown);
            if shown {
                tree.move_subtree(node, self.area, [0, row * self.height]);
            }
        }
        if let Some(slider) = self.scroll.and_then(|node| slider_state(tree, node)) {
            slider.page = 1;
            slider.set(0, last, self.first);
        }
    }
}

struct LiveBinding {
    spec: Binding,
    page: Option<usize>,
    control: Option<NodeId>,
    previous: Option<NodeId>,
    next: Option<NodeId>,
    label: Option<NodeId>,
    commit: Option<NodeId>,
    offered: Vec<Value>,
}

struct ActiveCapture {
    entry: usize,
    binding: usize,
    key: rebind::Capture,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    OpenLogs,
    OpenScreenshots,
    WriteDiagnostics,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DisplayEdit {
    pub setting: String,
    /// None removes the player override after a successful display change.
    pub value: Option<Value>,
}

#[derive(Default)]
pub(crate) struct Effects {
    pub boxes: Vec<PostedBox>,
    pub services: Vec<Service>,
    pub display: Vec<DisplayEdit>,
    pub clear_glyphs: bool,
}

pub(crate) struct SettingsWindows {
    pub store: SettingsStore,
    definitions: Vec<Definition>,
    helper_managed: bool,
    instances: Vec<Instance>,
    missing: MissingControls,
    message_ids: BTreeMap<String, String>,
    profile_bindings: Vec<controls::Binding>,
    reserved: Vec<controls::Chord>,
    binding_columns: usize,
    gm_level: u8,
    gm_required: u8,
    active: Option<ActiveCapture>,
    ask: VecDeque<(usize, Draft)>,
    labels: HashMap<&'static str, String>,
    pub(crate) effects: Effects,
}

impl SettingsWindows {
    pub(crate) fn new(profile: &Profile, developer: bool) -> Self {
        let data = profile.settings().map(|settings| &settings.document);
        let get = |key| data.and_then(|data| data.get(key)).cloned();
        let definitions: Vec<Definition> = get("window")
            .and_then(|value| value.try_into().ok())
            .unwrap_or_default();
        let instances = (0..definitions.len()).map(|_| Instance::default()).collect();
        Self {
            store: SettingsStore::in_memory(profile, developer),
            definitions,
            helper_managed: !profile.front_data().helper.tabs.is_empty(),
            instances,
            missing: MissingControls::default(),
            message_ids: get("messages")
                .and_then(|value| value.try_into().ok())
                .unwrap_or_default(),
            profile_bindings: profile
                .front_data()
                .bindings
                .clone()
                .unwrap_or_else(controls::default_bindings),
            reserved: get("reserved_chords")
                .and_then(|value| value.try_into::<Vec<String>>().ok())
                .into_iter()
                .flatten()
                .filter_map(|value| controls::Chord::parse(&value).ok())
                .collect(),
            binding_columns: get("binding_columns").and_then(|v| v.as_integer()).unwrap_or(2) as usize,
            gm_level: 0,
            gm_required: profile.int("controls.gm_level").unwrap_or(1) as u8,
            active: None,
            ask: VecDeque::new(),
            labels: HashMap::new(),
            effects: Effects::default(),
        }
    }

    pub(crate) fn for_trigger(&self, trigger: &str) -> Option<&str> {
        Some(
            &self
                .definitions
                .iter()
                .find(|definition| definition.open_on.iter().any(|s| s == trigger))?
                .name,
        )
    }

    pub(crate) fn open(
        &mut self,
        windows: &mut WindowManager,
        name: &str,
        nation: u32,
        page: Option<&str>,
        text: &Strings<'_>,
    ) -> bool {
        let Some(entry) = self
            .definitions
            .iter()
            .position(|definition| definition.name == name)
        else {
            return false;
        };
        let Some(window) = windows.create(name, nation) else {
            return false;
        };
        if self.ask.iter().any(|(pending, _)| *pending == entry) || !self.attach(entry, window, windows, text)
        {
            return false;
        }
        let showing = windows.window(window).is_some_and(|window| {
            window.accepts_input()
                && self
                    .instances
                    .get(entry)
                    .and_then(|instance| instance.root)
                    .is_some_and(|root| window.tree.is_visible(root))
        });
        if !showing {
            self.close(entry, Cause::Hide, windows, text);
            if self.ask.iter().any(|(pending, _)| *pending == entry) {
                return false;
            }
        }
        windows.show(window, false);
        windows.focus(window);
        self.open_root(entry, windows, page, text);
        true
    }

    fn attach(
        &mut self,
        entry: usize,
        id: WindowId,
        windows: &mut WindowManager,
        text: &Strings<'_>,
    ) -> bool {
        let (Some(definition), Some(instance)) = (self.definitions.get(entry), self.instances.get_mut(entry))
        else {
            return false;
        };
        let Some(window) = windows.window_mut(id) else {
            return false;
        };
        if instance.window == Some(id) && instance.root.is_some_and(|root| window.tree.node(root).is_some()) {
            return true;
        }
        let asset = window.layout_asset().unwrap_or(&definition.name).to_owned();
        let tree = &mut window.tree;
        let Some(base) = tree.root() else { return false };
        let mut paths = Paths {
            asset: &asset,
            window: &definition.name,
            missing: &mut self.missing,
        };
        let Some(root) = (if definition.root.is_empty() {
            Some(base)
        } else {
            paths.find(tree, base, &definition.root)
        }) else {
            return false;
        };
        let tab = paths.optional(tree, base, definition.tab.as_deref());
        let hide = definition
            .hide
            .iter()
            .filter_map(|path| paths.find(tree, base, path))
            .collect();
        let commands = definition
            .commands
            .iter()
            .filter_map(|command| Some((paths.find(tree, root, &command.control)?, command.command.clone())))
            .collect();
        let mut controls: Vec<_> = definition
            .controls
            .iter()
            .filter_map(|binding| LiveBinding::resolve(binding.clone(), root, None, tree, &mut paths))
            .collect();
        let stats = definition
            .stats_line
            .as_ref()
            .and_then(|stats| paths.find(tree, root, &stats.control));
        let pages = pages(definition, tree, base, root, &mut paths, text);
        let template = definition.pages.iter().find_map(|page| match &page.selector {
            Some(Selector::Template { template, .. }) => paths.find(tree, base, template),
            _ => None,
        });
        if let Some(template) = template {
            tree.set_hidden(template, true);
        }
        for binding in &mut controls {
            let mut node = binding.previous.or(binding.control);
            while let Some(id) = node {
                if let Some(page) = pages.iter().position(|page| page.group == Some(id)) {
                    binding.page = Some(page);
                    break;
                }
                node = tree.node(id).and_then(|node| node.parent());
            }
        }
        *instance = Instance {
            window: Some(id),
            root: Some(root),
            tab,
            hide,
            page: instance.page,
            template,
            pages,
            controls,
            commands,
            stats,
            ..Instance::default()
        };
        true
    }

    fn open_root(
        &mut self,
        entry: usize,
        windows: &mut WindowManager,
        page: Option<&str>,
        text: &Strings<'_>,
    ) {
        let (Some(instance), Some(definition)) = (self.instances.get_mut(entry), self.definitions.get(entry))
        else {
            return;
        };
        let Some(tree) = instance
            .window
            .and_then(|id| windows.window_mut(id))
            .map(|window| &mut window.tree)
        else {
            return;
        };
        if let Some(root) = instance.root {
            tree.set_hidden(root, false);
        }
        if let Some(tab) = instance.tab {
            checked(tree, tab, true);
        }
        if instance.draft.is_none() {
            if instance.tab.is_some() {
                for &node in &instance.hide {
                    tree.set_hidden(node, true);
                }
            }
            let mut draft = Draft::default();
            draft.update(&self.store);
            instance.draft = Some(draft);
            if matches!(definition.reopen, Reopen::First) {
                instance.page = 0;
            }
            instantiate_page_selectors(instance, definition, tree, text);
        }
        let page =
            if let Some(page) = page.and_then(|page| definition.pages.iter().position(|p| p.id == page)) {
                // The developer capture route reproduces the click that reached a later page.
                instance.chosen =
                    (page != 0 && instance.pages.get(page).is_some_and(|p| p.copy.is_some())).then_some(page);
                page
            } else {
                instance.page
            };
        instance.next_stats = 0.0;
        self.show_page(entry, page, windows, text);
        self.refresh(entry, windows, text);
    }

    pub(crate) fn toggle(
        &mut self,
        windows: &mut WindowManager,
        name: &str,
        nation: u32,
        text: &Strings<'_>,
    ) {
        let Some(entry) = self
            .definitions
            .iter()
            .position(|definition| definition.name == name)
        else {
            return;
        };
        if let Some(id) = self.instances.get(entry).and_then(|instance| instance.window)
            && windows.window(id).is_some_and(|window| window.accepts_input())
        {
            windows.hide(id);
            self.close(entry, Cause::Toggle, windows, text);
        } else {
            self.open(windows, name, nation, None, text);
        }
    }

    pub(crate) fn draft_open(&self, name: &str) -> bool {
        self.definitions
            .iter()
            .zip(&self.instances)
            .any(|(definition, instance)| definition.name == name && instance.draft.is_some())
    }

    pub(crate) fn handles(&self, name: &str) -> bool {
        self.definitions.iter().any(|definition| definition.name == name)
    }

    pub(crate) fn screen_change(&mut self, windows: &mut WindowManager, text: &Strings<'_>) {
        self.active = None;
        self.ask.clear();
        for entry in 0..self.instances.len() {
            self.close(entry, Cause::Screen, windows, text);
            if let Some(id) = self.instances.get(entry).and_then(|instance| instance.window) {
                windows.hide_immediately(id);
            }
        }
    }

    pub(crate) fn set_gm_level(&mut self, level: u8) {
        if level != self.gm_level {
            self.gm_level = level;
            for instance in &mut self.instances {
                instance.refresh = true;
            }
        }
    }

    pub(crate) fn value(&self, key: &str) -> Option<&Value> {
        let preview = self
            .store
            .schema()
            .get(key)
            .is_some_and(|setting| setting.preview);
        if preview {
            for draft in self
                .instances
                .iter()
                .rev()
                .filter_map(|instance| instance.draft.as_ref())
                .chain(self.ask.iter().rev().map(|(_, draft)| draft))
            {
                if draft.edits.contains_key(key) {
                    return draft.values.get(key);
                }
            }
        }
        self.store.applied(key)
    }

    pub(crate) fn before_input(
        &mut self,
        windows: &mut WindowManager,
        input: &mut UiInput,
        keys: &mut KeyStates,
        now: f64,
        box_owns_keys: bool,
        text: &Strings<'_>,
    ) {
        self.visibility(windows, text);
        for event in &input.keyboard {
            if let KeyboardEvent::Key(key) = event {
                rebind::remember_label(&mut self.labels, key);
            }
        }
        if let Some(active) = &self.active {
            let outside = input.left.press
                && self
                    .instances
                    .get(active.entry)
                    .and_then(|instance| {
                        Some((instance.window?, instance.controls.get(active.binding)?.control?))
                    })
                    .and_then(|(id, node)| windows.window(id)?.tree.node(node))
                    .is_none_or(|node| !input.cursor.is_some_and(|point| node.hit_test(point)));
            if active.key.expired(now) || outside {
                self.cancel_capture();
            }
        }
        for entry in 0..self.instances.len() {
            let Some(instance) = self.instances.get_mut(entry) else {
                continue;
            };
            if let Some(draft) = &mut instance.draft {
                instance.refresh |= draft.update(&self.store);
            }
            self.refresh(entry, windows, text);
        }
        let capture = !box_owns_keys && self.active.is_some();
        input.keyboard.retain(|event| {
            if capture {
                self.key(event, now, text);
            }
            let intercepted = keys.intercept(event, capture);
            box_owns_keys || !intercepted
        });
    }

    pub(crate) fn window_actions(
        &mut self,
        windows: &mut WindowManager,
        actions: &[String],
        nation: u32,
        text: &Strings<'_>,
    ) {
        for name in actions.iter().filter_map(|action| action.strip_prefix("window:")) {
            if self.handles(name) && !(name == "helper" && self.helper_managed) {
                self.toggle(windows, name, nation, text);
            }
        }
    }

    /// Consumes every keyboard event while a cell is capturing.
    fn key(&mut self, event: &KeyboardEvent, now: f64, text: &Strings<'_>) -> bool {
        let Some(active) = &mut self.active else {
            return false;
        };
        let KeyboardEvent::Key(key) = event else {
            return true;
        };
        let (entry, binding) = (active.entry, active.binding);
        let kind = self
            .instances
            .get(entry)
            .and_then(|instance| instance.controls.get(binding))
            .and_then(|binding| controls::action(binding.spec.action.as_deref()?))
            .map_or(controls::ActionKind::Press, |action| action.kind);
        match active.key.key(key, now, kind) {
            rebind::Result::Continue => {}
            rebind::Result::Cancel => self.cancel_capture(),
            rebind::Result::Chord(chord) => {
                self.cancel_capture();
                self.edit_chord(entry, binding, Some(&chord), text);
            }
        }
        true
    }

    pub(crate) fn escape(&mut self, windows: &mut WindowManager, text: &Strings<'_>) -> bool {
        let Some(focused) = windows.focused_target() else {
            return false;
        };
        let Some(entry) = self
            .instances
            .iter()
            .position(|instance| instance.window == Some(focused) && instance.draft.is_some())
        else {
            return false;
        };
        self.hide(entry, windows);
        self.close(entry, Cause::Hide, windows, text);
        true
    }

    pub(crate) fn frame(
        &mut self,
        windows: &mut WindowManager,
        frame: &UiFrame,
        time: f64,
        stats: StatsLine<'_>,
        held: impl Fn(KeyCode) -> bool + Copy,
        text: &Strings<'_>,
    ) {
        self.visibility(windows, text);
        for event in &frame.events {
            for entry in 0..self.instances.len() {
                self.event(entry, windows, event, time, held, text);
            }
        }
        for entry in 0..self.instances.len() {
            let (Some(definition), Some(instance)) =
                (self.definitions.get(entry), self.instances.get_mut(entry))
            else {
                continue;
            };
            if instance.draft.is_none() {
                continue;
            }
            let Some(tree) = instance
                .window
                .and_then(|id| windows.window_mut(id))
                .map(|window| &mut window.tree)
            else {
                continue;
            };
            if let Some(rows) = instance
                .pages
                .get_mut(instance.page)
                .and_then(|page| page.generated.as_mut())
                && frame.input.wheel[1] != 0.0
                && frame.input.wheel[1].is_finite()
                && tree
                    .node(rows.area)
                    .is_some_and(|area| frame.input.cursor.is_some_and(|point| area.hit_test(point)))
            {
                let [_, vertical] = frame.input.wheel;
                let delta = rows.wheel - vertical;
                rows.wheel = delta.fract();
                rows.show(tree, rows.first.saturating_add(delta as i32));
                instance.refresh = true;
            }
            if let (Some(line), Some(node)) = (&definition.stats_line, instance.stats)
                && tree.is_visible(node)
                && time >= instance.next_stats
            {
                set_text(
                    tree,
                    node,
                    text.format(
                        &line.text,
                        &[
                            ("fps", Text::Float(stats.fps)),
                            ("frame_ms", Text::Float(stats.frame_ms)),
                            ("version", Text::Text(stats.version)),
                        ],
                    ),
                );
                instance.next_stats = time + line.interval;
            }
            self.refresh(entry, windows, text);
        }
    }

    fn visibility(&mut self, windows: &mut WindowManager, text: &Strings<'_>) {
        for entry in 0..self.definitions.len() {
            let Some(definition) = self.definitions.get(entry) else {
                continue;
            };
            let Some(id) = windows.named_window(&definition.name) else {
                self.close(entry, Cause::Hide, windows, text);
                continue;
            };
            if !windows.window(id).is_some_and(|window| window.accepts_input()) {
                self.close(entry, Cause::Hide, windows, text);
                continue;
            }
            if !self.attach(entry, id, windows, text) {
                continue;
            }
            let Some(instance) = self.instances.get(entry) else {
                continue;
            };
            if instance.root.is_some_and(|root| {
                windows
                    .window(id)
                    .is_some_and(|window| window.tree.is_visible(root))
            }) {
                if instance.draft.is_none() && !self.ask.iter().any(|(index, _)| *index == entry) {
                    self.open_root(entry, windows, None, text);
                }
            } else {
                self.close(entry, Cause::Hide, windows, text);
            }
        }
    }

    fn hide(&self, entry: usize, windows: &mut WindowManager) {
        if let Some(id) = self.instances.get(entry).and_then(|instance| instance.window) {
            windows.hide(id);
        }
    }

    fn cancel_capture(&mut self) {
        if let Some(active) = self.active.take()
            && let Some(instance) = self.instances.get_mut(active.entry)
        {
            instance.refresh = true;
        }
    }

    fn close(&mut self, entry: usize, cause: Cause, windows: &mut WindowManager, text: &Strings<'_>) {
        if self.active.as_ref().is_some_and(|active| active.entry == entry) {
            self.cancel_capture();
        }
        let (Some(instance), Some(definition)) = (self.instances.get_mut(entry), self.definitions.get(entry))
        else {
            return;
        };
        instance.chosen = None;
        let tree = instance
            .window
            .and_then(|id| windows.window_mut(id))
            .map(|window| &mut window.tree);
        if let Some(tree) = tree {
            for page in &mut instance.pages {
                if let Some((id, _)) = page.copy.take() {
                    tree.remove_subtree(id);
                }
            }
        }
        let Some(draft) = instance.draft.take() else {
            return;
        };
        if draft.edits.is_empty() {
            return;
        }
        let close = if cause == Cause::Toggle {
            definition
                .on_close_by
                .get("toggle")
                .copied()
                .unwrap_or(definition.on_close)
        } else {
            definition.on_close
        };
        match close {
            CloseRule::Apply => self.apply(draft, text),
            CloseRule::Ask
                if cause != Cause::Screen
                    && (!self.ask.is_empty() || self.post("settings.unsaved", &[], text)) =>
            {
                self.ask.push_back((entry, draft));
            }
            _ => {}
        }
    }

    pub(crate) fn answer(&mut self, role: &str, answer: BoxAnswer, text: &Strings<'_>) -> bool {
        if role != "settings.unsaved" {
            return false;
        }
        let Some((_, draft)) = self.ask.pop_front() else {
            return false;
        };
        if answer == BoxAnswer::Yes {
            self.apply(draft, text);
        }
        if !self.ask.is_empty() {
            self.post("settings.unsaved", &[], text);
        }
        true
    }

    fn apply_open(&mut self, entry: usize, text: &Strings<'_>) {
        let Some(mut draft) = self
            .instances
            .get_mut(entry)
            .and_then(|instance| instance.draft.take())
        else {
            return;
        };
        let slots = std::mem::take(&mut draft.binding_slots);
        self.apply(draft, text);
        if let Some(instance) = self.instances.get_mut(entry) {
            let mut draft = Draft::default();
            draft.update(&self.store);
            draft.binding_slots = slots;
            instance.draft = Some(draft);
            instance.refresh = true;
        }
    }

    fn apply(&mut self, draft: Draft, text: &Strings<'_>) {
        let mut edits: Vec<_> = draft.edits.into_iter().collect();
        edits.sort_by_key(|(key, _)| apply_order(key));
        let mut restart = false;
        for (key, edit) in edits {
            if !self.store.can_change(&key) {
                continue;
            }
            let value = match edit {
                Edit::Value(value) => Some(value),
                Edit::Reset => None,
            };
            if apply_order(&key) == 5 {
                self.effects.display.push(DisplayEdit { setting: key, value });
            } else {
                restart |= self.commit(&key, value) == Some(Applies::Restart);
            }
        }
        if restart {
            self.post("settings.restart_needed", &[], text);
        }
        if let Err(error) = self.store.flush() {
            tracing::warn!(%error, "settings flush failed");
        }
    }

    fn commit(&mut self, key: &str, value: Option<Value>) -> Option<Applies> {
        let result = match value {
            Some(value) => self.store.commit(key, value),
            None => self.store.reset(key),
        };
        match result {
            Ok(applies) => Some(applies),
            Err(error) => {
                tracing::warn!(%error, "settings change failed");
                None
            }
        }
    }

    fn edit(&mut self, entry: usize, key: &str, value: Value, immediate: bool, text: &Strings<'_>) {
        if let Some(instance) = self.instances.get_mut(entry) {
            instance.refresh = true;
        }
        let Some(definition) = self.store.schema().get(key) else {
            return;
        };
        let Some((value, _)) = files::normalize(&definition.ty, &value) else {
            return;
        };
        if !self.store.offered(key, &value) {
            return;
        }
        let Some(instance) = self.instances.get_mut(entry) else {
            return;
        };
        let Some(draft) = &mut instance.draft else { return };
        if !self.store.can_change(key) {
            return;
        }
        if immediate {
            draft.edits.remove(key);
            instance.refresh = true;
            if apply_order(key) == 5 {
                self.effects.display.push(DisplayEdit {
                    setting: key.into(),
                    value: Some(value),
                });
            } else if self.commit(key, Some(value)) == Some(Applies::Restart) {
                self.post("settings.restart_needed", &[], text);
            }
            if let Some(draft) = self
                .instances
                .get_mut(entry)
                .and_then(|instance| instance.draft.as_mut())
            {
                draft.update(&self.store);
            }
        } else {
            instance.refresh |= draft.change(&self.store, key, value);
        }
    }

    pub(crate) fn message_id<'a>(&'a self, role: &'a str) -> &'a str {
        self.message_ids
            .get(role)
            .or_else(|| {
                self.message_ids
                    .get(role.strip_prefix("settings.").unwrap_or(role))
            })
            .map_or(role, String::as_str)
    }

    fn post(&mut self, role: &str, args: &[(&str, Text<'_>)], text: &Strings<'_>) -> bool {
        let id = self.message_id(role);
        if text.content.strings.languages().next().is_none() {
            tracing::warn!(role, "settings message posted before strings loaded");
            return false;
        }
        self.effects.boxes.push(PostedBox {
            role: role.into(),
            text_id: id.into(),
            title_id: None,
            text: text.format(id, args),
            title: None,
            behaviour: MessageBehaviour::None,
            style: if role == "settings.unsaved" {
                MessageStyle::YesNo
            } else {
                MessageStyle::Ok
            },
        });
        true
    }

    fn edit_chord(
        &mut self,
        entry: usize,
        index: usize,
        chord: Option<&controls::Chord>,
        text: &Strings<'_>,
    ) {
        let Some(instance) = self.instances.get(entry) else {
            return;
        };
        let (Some(draft), Some(binding)) = (&instance.draft, instance.controls.get(index)) else {
            return;
        };
        let (Some(action), Some(slot)) = (binding.spec.action.as_deref(), binding.spec.slot) else {
            return;
        };
        let action = action.to_owned();
        let mut slots = draft.cell_slots(&action);
        let index = slots.partition_point(|&cell| cell < slot);
        let occupied = slots.get(index) == Some(&slot);
        match rebind::edit(
            draft.values.get(BINDINGS),
            &action,
            (index, occupied),
            chord,
            &self.reserved,
        ) {
            rebind::Edit::Changed(value) => {
                let spec = binding.spec.clone();
                self.edit(entry, BINDINGS, value, spec.immediate, text);
                if chord.is_none() {
                    slots.remove(index);
                } else if !occupied {
                    slots.insert(index, slot);
                }
                if let Some(draft) = self
                    .instances
                    .get_mut(entry)
                    .and_then(|instance| instance.draft.as_mut())
                {
                    draft.binding_slots.insert(action, slots);
                }
                if chord.is_some() {
                    self.click_sets(entry, &spec, text);
                }
            }
            rebind::Edit::Conflict(action) => {
                if let Some(chord) = chord {
                    let key = text.chord(chord, &self.labels);
                    let action = text.label(&action_label_id(&action), &action);
                    self.post(
                        "settings.binding_conflict",
                        &[("key", Text::Text(&key)), ("action", Text::Text(&action))],
                        text,
                    );
                }
            }
            rebind::Edit::Reserved => {
                if let Some(chord) = chord {
                    let key = text.chord(chord, &self.labels);
                    self.post("settings.binding_reserved", &[("key", Text::Text(&key))], text);
                }
            }
            rebind::Edit::Unchanged => {}
        }
    }

    fn click_sets(&mut self, entry: usize, spec: &Binding, text: &Strings<'_>) {
        for assignment in &spec.click_sets {
            self.edit(
                entry,
                &assignment.setting,
                assignment.value.clone(),
                spec.immediate,
                text,
            );
        }
    }

    fn event(
        &mut self,
        entry: usize,
        windows: &mut WindowManager,
        event: &UiEvent,
        now: f64,
        held: impl Fn(KeyCode) -> bool,
        text: &Strings<'_>,
    ) {
        let Some(instance) = self.instances.get(entry) else {
            return;
        };
        let Some(id) = instance.window else { return };
        if let UiEvent::Click { node } = *event
            && instance.tab == Some(node)
        {
            self.open_root(entry, windows, None, text);
            return;
        }
        if instance.draft.is_none() {
            return;
        }
        let Some(window) = windows.window_mut(id) else {
            return;
        };
        let tree = &mut window.tree;
        let clicked = match *event {
            UiEvent::Click { node } => Some(node),
            _ => None,
        };
        if let Some(page) = instance.pages.iter().position(|page| match *event {
            UiEvent::Click { node } => {
                page.button == Some(node) || page.copy.is_some_and(|(id, _)| id == node)
            }
            UiEvent::TreeSelected { node, selected } => page.tree == Some((node, selected)),
            _ => false,
        }) {
            if let Some(instance) = self.instances.get_mut(entry)
                && instance.pages.get(page).is_some_and(|page| page.copy.is_some())
            {
                instance.chosen = Some(page);
            }
            self.select_page(entry, page, windows, text);
            return;
        }
        if let Some((_, command)) = instance.commands.iter().find(|(node, _)| Some(*node) == clicked) {
            let command = command.clone();
            self.command(entry, &command, windows, text);
            return;
        }
        if let UiEvent::ValueChanged { node, value } = *event
            && let Some(rows) = self.instances.get_mut(entry).and_then(|instance| {
                let rows = instance.pages.get_mut(instance.page)?.generated.as_mut()?;
                if rows.scroll != Some(node) {
                    return None;
                }
                instance.refresh = true;
                Some(rows)
            })
        {
            rows.show(tree, value);
            return;
        }
        let Some(instance) = self.instances.get(entry) else {
            return;
        };
        let Some(draft) = &instance.draft else { return };
        for (index, binding) in instance.controls.iter().enumerate() {
            let spec = &binding.spec;
            let Some(current) = draft.values.get(&spec.setting) else {
                continue;
            };
            if !binding.enabled(&self.store, draft, self.gm_level >= self.gm_required) {
                continue;
            }
            let on_control = clicked.is_some() && clicked == binding.control;
            if matches!(spec.kind, Kind::Binding) {
                if on_control {
                    self.cancel_capture();
                    self.active = Some(ActiveCapture {
                        entry,
                        binding: index,
                        key: rebind::Capture::new(
                            now,
                            rebind::MODIFIERS.into_iter().filter(|&key| held(key)),
                        ),
                    });
                    if let Some(instance) = self.instances.get_mut(entry) {
                        instance.refresh = true;
                    }
                    return;
                }
                if matches!(*event, UiEvent::RightClick { node } if Some(node) == binding.control) {
                    self.cancel_capture();
                    self.edit_chord(entry, index, None, text);
                    return;
                }
            }
            let Some(definition) = self.store.schema().get(&spec.setting) else {
                continue;
            };
            if let Some(value) = binding.event_value(event, current, definition, tree) {
                let spec = spec.clone();
                self.edit(entry, &spec.setting, value, spec.immediate, text);
                if let Kind::Number = spec.kind
                    && let Some(id) = self
                        .instances
                        .get(entry)
                        .and_then(|instance| instance.controls.get(index)?.control)
                    && let Some(value) = self
                        .instances
                        .get(entry)
                        .and_then(|instance| instance.draft.as_ref()?.values.get(&spec.setting)?.as_integer())
                {
                    set_text(tree, id, value.to_string());
                }
                if clicked.is_some() {
                    self.click_sets(entry, &spec, text);
                }
                return;
            }
            if matches!(spec.kind, Kind::Slider | Kind::List)
                && (on_control
                    || clicked.is_some_and(|clicked| {
                        let Some(parent) = tree.node(clicked).and_then(|node| node.parent()) else {
                            return false;
                        };
                        tree.node(parent)
                            .is_some_and(|node| matches!(node.kind, NodeKind::Scrollbar { .. }))
                            && binding.control.and_then(|control| tree.node(control)?.parent())
                                == Some(parent)
                    }))
            {
                let spec = spec.clone();
                self.click_sets(entry, &spec, text);
                return;
            }
        }
    }

    fn command(&mut self, entry: usize, command: &str, windows: &mut WindowManager, text: &Strings<'_>) {
        match command {
            "apply" | "ok" => {
                self.apply_open(entry, text);
                if command == "ok" {
                    self.hide(entry, windows);
                    self.close(entry, Cause::Hide, windows, text);
                }
            }
            "cancel" => {
                self.cancel_capture();
                if let Some(instance) = self.instances.get_mut(entry) {
                    instance.draft = None;
                }
                self.hide(entry, windows);
                self.close(entry, Cause::Hide, windows, text);
            }
            "close" => {
                self.hide(entry, windows);
                self.close(entry, Cause::Hide, windows, text);
            }
            "clear_glyphs" => self.effects.clear_glyphs = true,
            "open_logs" => self.effects.services.push(Service::OpenLogs),
            "open_screenshots" => self.effects.services.push(Service::OpenScreenshots),
            "write_diagnostics" => self.effects.services.push(Service::WriteDiagnostics),
            "defaults_all" | "defaults_page" | "reset_bindings" => self.defaults(entry, command),
            _ => {
                if let Some(page) = command.strip_prefix("page:")
                    && let Some(index) = self
                        .definitions
                        .get(entry)
                        .and_then(|definition| definition.pages.iter().position(|p| p.id == page))
                {
                    self.select_page(entry, index, windows, text);
                }
            }
        }
    }

    fn defaults(&mut self, entry: usize, command: &str) {
        let (Some(instance), Some(definition)) = (self.instances.get_mut(entry), self.definitions.get(entry))
        else {
            return;
        };
        let Some(draft) = &mut instance.draft else { return };
        if command == "reset_bindings" {
            draft.reset(&self.store, BINDINGS);
        } else {
            let all = command == "defaults_all";
            let mut keys = BTreeSet::new();
            for binding in &instance.controls {
                if all || binding.page == Some(instance.page) || definition.pages.is_empty() {
                    keys.insert(binding.spec.setting.as_str());
                }
            }
            for (index, page) in definition.pages.iter().enumerate() {
                if (all || index == instance.page)
                    && let Some(generate) = &page.generate
                {
                    keys.extend(generate.rows.iter().filter_map(|row| match row {
                        GeneratedRow::Setting(key) => Some(if key == "bindings" { BINDINGS } else { key }),
                        _ => None,
                    }));
                }
            }
            for key in keys {
                draft.reset(&self.store, key);
            }
        }
        instance.refresh = true;
    }

    fn select_page(&mut self, entry: usize, page: usize, windows: &mut WindowManager, text: &Strings<'_>) {
        let (Some(instance), Some(definition)) = (self.instances.get(entry), self.definitions.get(entry))
        else {
            return;
        };
        if page != instance.page && definition.on_page_change.as_deref() == Some("apply") {
            self.apply_open(entry, text);
        }
        self.cancel_capture();
        self.show_page(entry, page, windows, text);
    }

    fn show_page(&mut self, entry: usize, page: usize, windows: &mut WindowManager, text: &Strings<'_>) {
        let (Some(instance), Some(definition)) = (self.instances.get_mut(entry), self.definitions.get(entry))
        else {
            return;
        };
        let Some(window) = instance.window.and_then(|id| windows.window_mut(id)) else {
            return;
        };
        let asset = window.layout_asset().unwrap_or(&definition.name).to_owned();
        let tree = &mut window.tree;
        instance.page = page;
        for (index, other) in instance.pages.iter().enumerate() {
            if let Some(group) = other.group {
                tree.set_hidden(group, page != index);
            }
            if let Some(button) = other.button {
                checked(tree, button, page == index);
            }
            if let Some((button, mark)) = other.copy {
                let marked = match mark {
                    Mark::Current => page == index,
                    Mark::Chosen => instance.chosen == Some(index),
                };
                checked(tree, button, marked);
            }
            if let Some((selector, row)) = other.tree
                && let Some(ControlState::Tree(state)) = tree.node_mut(selector).map(|node| &mut node.control)
                && (page == index || state.selected == Some(row))
            {
                state.selected = (page == index).then_some(row);
            }
        }
        if let Some(live) = instance.pages.get_mut(page)
            && let Some(group) = live.group
            && live.generated.is_none()
            && let Some(generate) = definition.pages.get(page).and_then(|page| page.generate.as_ref())
        {
            let mut paths = Paths {
                asset: &asset,
                window: &definition.name,
                missing: &mut self.missing,
            };
            let source = RowSource {
                store: &self.store,
                bindings: &self.profile_bindings,
                columns: self.binding_columns,
                gm: self.gm_level >= self.gm_required,
            };
            live.generated = source.build(
                generate,
                tree,
                group,
                &mut paths,
                &mut instance.controls,
                page,
                text,
            );
        }
        instance.refresh = true;
    }

    fn refresh(&mut self, entry: usize, windows: &mut WindowManager, text: &Strings<'_>) {
        let Some(instance) = self.instances.get_mut(entry).filter(|instance| instance.refresh) else {
            return;
        };
        let Some(draft) = &instance.draft else { return };
        let Some(tree) = instance
            .window
            .and_then(|id| windows.window_mut(id))
            .map(|window| &mut window.tree)
        else {
            return;
        };
        for (index, binding) in instance.controls.iter_mut().enumerate() {
            if binding.page.is_some_and(|page| page != instance.page) {
                continue;
            }
            let Some(definition) = self.store.schema().get(&binding.spec.setting) else {
                continue;
            };
            let Some(current) = draft.values.get(&binding.spec.setting) else {
                continue;
            };
            let enabled = binding.enabled(&self.store, draft, self.gm_level >= self.gm_required);
            let capturing = self
                .active
                .as_ref()
                .is_some_and(|active| active.entry == entry && active.binding == index);
            if !binding
                .control
                .or(binding.previous)
                .or(binding.label)
                .is_some_and(|node| tree.is_visible(node))
            {
                continue;
            }
            if matches!(binding.spec.kind, Kind::Stepper | Kind::List) {
                binding.offered = offered(&self.store, &binding.spec, definition, current, draft);
            }
            binding.sync(
                tree,
                definition,
                current,
                enabled,
                &CellText {
                    text,
                    store: &self.store,
                    draft,
                    labels: &self.labels,
                    capturing,
                },
            );
        }
        instance.refresh = false;
    }
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Cause {
    Hide,
    Toggle,
    Screen,
}

fn apply_order(key: &str) -> u8 {
    match key {
        "video.window_mode" | "video.resolution" | "video.monitor" | "video.refresh_rate" => 5,
        "interface.language" => 4,
        "video.view_distance" => 3,
        _ if key.starts_with("video.") || key.starts_with("effects.") => 2,
        _ if key.starts_with("audio.") => 1,
        _ => 0,
    }
}

struct Paths<'a> {
    asset: &'a str,
    window: &'a str,
    missing: &'a mut MissingControls,
}

impl Paths<'_> {
    fn find(&mut self, tree: &UiTree, root: NodeId, path: &str) -> Option<NodeId> {
        if path.is_empty() {
            return None;
        }
        self.missing
            .find_from(tree, root, self.asset, path, |layout, path| {
                tracing::warn!(window = self.window, layout, path, "unresolved settings control");
            })
    }

    fn optional(&mut self, tree: &UiTree, root: NodeId, path: Option<&str>) -> Option<NodeId> {
        self.find(tree, root, path?)
    }
}

fn pages(
    definition: &Definition,
    tree: &mut UiTree,
    base: NodeId,
    root: NodeId,
    paths: &mut Paths<'_>,
    text: &Strings<'_>,
) -> Vec<LivePage> {
    let mut pages: Vec<_> = definition
        .pages
        .iter()
        .map(|page| LivePage {
            group: paths.find(tree, root, &page.group),
            button: match &page.selector {
                Some(Selector::Button { button }) => paths.find(tree, base, button),
                _ => None,
            },
            ..LivePage::default()
        })
        .collect();
    let mut trees = BTreeMap::<&str, Vec<_>>::new();
    for (index, page) in definition.pages.iter().enumerate() {
        if let Some(Selector::Tree { tree, entry }) = &page.selector {
            trees
                .entry(tree)
                .or_default()
                .push((*entry, index, page.title.as_deref().unwrap_or_default()));
        }
    }
    for (path, mut entries) in trees {
        entries.sort_unstable();
        let Some(selector) = paths.find(tree, base, path) else {
            continue;
        };
        let authored: Vec<_> = tree
            .node(selector)
            .into_iter()
            .flat_map(|node| node.children())
            .copied()
            .filter(|&id| {
                tree.node(id)
                    .is_some_and(|node| matches!(node.kind, NodeKind::TreeNode))
            })
            .collect();
        for &row in &authored {
            tree.set_hidden(row, true);
        }
        for (offset, (_, index, title)) in entries.into_iter().enumerate() {
            let row = authored.get(offset).copied().or_else(|| {
                tree.append_layout(
                    selector,
                    &LayoutNode {
                        kind: NodeKind::TreeNode,
                        id: format!("entry_{offset}"),
                        rect: [0; 4],
                        drag: None,
                        role: 0,
                        tooltip: None,
                        sounds: Default::default(),
                        resident: Default::default(),
                        hidden: false,
                        children: vec![],
                    },
                )
            });
            if let Some(row) = row
                && let Some(page) = pages.get_mut(index)
            {
                tree.set_hidden(row, false);
                set_text(tree, text_child(tree, row).unwrap_or(row), text.resolve(title));
                page.tree = Some((selector, row));
            }
        }
    }
    pages
}

fn instantiate_page_selectors(
    instance: &mut Instance,
    definition: &Definition,
    tree: &mut UiTree,
    text: &Strings<'_>,
) {
    let Some(template) = instance.template else { return };
    let Some(parent) = tree.node(template).and_then(|node| node.parent()) else {
        return;
    };

    if instance.tab.is_some() {
        // HLP-014: an options tab can reuse the help menu's parent group.
        let mut ancestor = Some(parent);
        while let Some(id) = ancestor {
            if id == parent || instance.hide.contains(&id) {
                tree.set_hidden(id, false);
            }
            ancestor = tree.node(id).and_then(|node| node.parent());
        }
        let children = tree
            .node(parent)
            .map_or_else(Vec::new, |node| node.children().to_vec());
        for id in std::iter::once(parent).chain(children) {
            if !instance
                .pages
                .iter()
                .any(|page| page.tree.is_some_and(|(selector, _)| selector == id))
            {
                tree.clear_tree_rows(id);
            }
        }
    }

    let mut selectors = definition
        .pages
        .iter()
        .enumerate()
        .filter_map(|(index, page)| {
            let Some(Selector::Template {
                origin,
                step,
                entry,
                mark,
                ..
            }) = page.selector
            else {
                return None;
            };
            Some((entry, index, origin, step, mark, page.title.as_deref()?))
        })
        .collect::<Vec<_>>();
    selectors.sort_by_key(|&(entry, ..)| entry);
    let mut sibling = template;
    for (entry, index, [x, y], [dx, dy], mark, title) in selectors {
        let coordinate_at = |origin, step| {
            let coordinate = i64::from(origin) + i64::from(entry) * i64::from(step);
            coordinate.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
        };
        let position = [coordinate_at(x, dx), coordinate_at(y, dy)];
        let caption = text.resolve(title);
        let Some(copy) = tree.copy_captioned_button_after(template, sibling, position, &caption) else {
            continue;
        };
        sibling = copy;
        if let Some(page) = instance.pages.get_mut(index) {
            page.copy = Some((copy, mark));
        }
    }
}

struct RowSource<'a> {
    store: &'a SettingsStore,
    bindings: &'a [controls::Binding],
    columns: usize,
    gm: bool,
}

impl RowSource<'_> {
    #[expect(
        clippy::too_many_arguments,
        reason = "generated rows extend the page tree and its control index together"
    )]
    fn build(
        &self,
        generate: &Generate,
        tree: &mut UiTree,
        group: NodeId,
        paths: &mut Paths<'_>,
        controls: &mut Vec<LiveBinding>,
        page: usize,
        text: &Strings<'_>,
    ) -> Option<Rows> {
        let template = paths.find(tree, group, &generate.template)?;
        let area = paths.find(tree, group, &generate.area)?;
        let scroll = paths
            .find(tree, group, &generate.scroll)
            .and_then(|id| slider_node(tree, id));
        tree.set_hidden(template, true);
        let [toggle, stepper, slider, binding, header] = [
            "row_toggle",
            "row_stepper",
            "row_slider",
            "row_binding",
            "row_header",
        ]
        .map(|path| tree.find_from(template, [path]));
        let mut rows = Rows {
            area,
            scroll,
            height: generate.row_height,
            nodes: vec![],
            first: 0,
            wheel: 0.0,
        };
        let area_height = tree
            .node(area)
            .map(|node| node.rect[3].saturating_sub(node.rect[1]))
            .unwrap_or(0);
        let row_px = tree.scale().rect([0, 0, 0, generate.row_height])[3].max(1);
        let visible = (area_height / row_px).max(0) as usize;
        let mut append = |tree: &mut UiTree, style: Option<NodeId>, label: String| {
            if rows.nodes.len() >= 256 {
                return None;
            }
            let index = rows.nodes.len();
            let node = tree.copy_subtree(style?, area, [0, index as i32 * generate.row_height])?;
            rows.nodes.push(node);
            if index >= visible {
                tree.set_hidden(node, true);
            }
            if let Some(id) = tree.find_from(node, ["label"]) {
                set_text(tree, id, label);
            }
            Some(node)
        };
        for spec in &generate.rows {
            let key = match spec {
                GeneratedRow::Header { header: title } => {
                    append(tree, header, text.resolve(title));
                    continue;
                }
                GeneratedRow::Setting(key) => key,
            };
            if key == "bindings" {
                if self.store.is_locked(BINDINGS) {
                    continue;
                }
                for action in self
                    .bindings
                    .iter()
                    .filter(|binding| binding.action != "escape" && (self.gm || !gm_action(&binding.action)))
                {
                    if let Some(root) = append(
                        tree,
                        binding,
                        text.label(&action_label_id(&action.action), &action.action),
                    ) {
                        for slot in 0..4 {
                            let path = format!("binding_{slot}");
                            if slot >= self.columns {
                                if let Some(node) = tree.find_from(root, [&path]) {
                                    tree.set_hidden(node, true);
                                }
                                continue;
                            }
                            let mut spec = Binding::generated(BINDINGS, Kind::Binding);
                            spec.control = Some(path);
                            spec.action = Some(action.action.clone());
                            spec.slot = Some(slot);
                            controls.extend(LiveBinding::resolve(spec, root, Some(page), tree, paths));
                        }
                    }
                }
                continue;
            }
            let Some(setting) = self
                .store
                .schema()
                .get(key)
                .filter(|_| !self.store.is_locked(key))
            else {
                continue;
            };
            let (kind, style, path) = match setting.ty {
                SettingType::Bool => (Kind::Toggle, toggle, "toggle"),
                SettingType::Int { .. } | SettingType::Float { auto: false, .. }
                    if setting.availability != Availability::RefreshRate =>
                {
                    (Kind::Slider, slider, "slider")
                }
                _ => (Kind::Stepper, stepper, "value"),
            };
            let Some(root) = append(tree, style, text.resolve(&format!("settings.label.{key}"))) else {
                continue;
            };
            let mut spec = Binding::generated(key, kind);
            spec.control = Some(path.into());
            if matches!(kind, Kind::Stepper) {
                spec.prev = Some("prev".into());
                spec.next = Some("next".into());
                spec.label = Some("value".into());
            }
            controls.extend(LiveBinding::resolve(spec, root, Some(page), tree, paths));
            if matches!(kind, Kind::Slider) {
                let mut value = Binding::generated(key, Kind::Value);
                value.control = Some("value".into());
                controls.extend(LiveBinding::resolve(value, root, Some(page), tree, paths));
            }
        }
        if let Some(slider) = scroll.and_then(|id| slider_state(tree, id)) {
            slider.page = 1;
            slider.set(0, rows.nodes.len().saturating_sub(visible) as i32, 0);
        }
        Some(rows)
    }
}

fn gm_action(name: &str) -> bool {
    matches!(name, "gm_turbo" | "gm_cursor")
}

impl LiveBinding {
    fn resolve(
        spec: Binding,
        root: NodeId,
        page: Option<usize>,
        tree: &mut UiTree,
        paths: &mut Paths<'_>,
    ) -> Option<Self> {
        let control = paths.optional(tree, root, spec.control.as_deref());
        let control = if matches!(spec.kind, Kind::Slider) {
            control.and_then(|node| slider_node(tree, node))
        } else {
            control
        };
        let previous = paths.optional(tree, root, spec.prev.as_deref());
        let next = paths.optional(tree, root, spec.next.as_deref());
        let mut label = paths.optional(tree, root, spec.label.as_deref());
        let commit = paths.optional(tree, root, spec.commit.as_deref());
        if matches!(spec.kind, Kind::Slider | Kind::List)
            && !spec.click_sets.is_empty()
            && let Some(node) = control.and_then(|node| tree.node_mut(node))
        {
            node.click_on_press = true;
        }
        if matches!(spec.kind, Kind::Binding)
            && let Some(node) = control
        {
            label = text_child(tree, node);
            if let Some(node) = tree.node_mut(node) {
                node.right_click = true;
            }
        }
        control.or(previous).or(next).or(label)?;
        Some(Self {
            spec,
            page,
            control,
            previous,
            next,
            label,
            commit,
            offered: vec![],
        })
    }

    fn enabled(&self, store: &SettingsStore, draft: &Draft, gm: bool) -> bool {
        store.can_change(&self.spec.setting)
            && self.spec.enable_if.as_ref().is_none_or(|condition| {
                draft
                    .values
                    .get(&condition.setting)
                    .is_some_and(|value| equal(value, &condition.equals))
            })
            && self
                .spec
                .action
                .as_ref()
                .is_none_or(|action| gm || !gm_action(action))
    }

    fn sync(
        &self,
        tree: &mut UiTree,
        setting: &Setting,
        current: &Value,
        mut enabled: bool,
        text: &CellText<'_>,
    ) {
        let spec = &self.spec;
        let text_value = || text.text.value_label(setting, current, spec.format.as_deref());
        let index = self.offered.iter().position(|value| equal(value, current));
        if let Some(node) = self.control {
            match spec.kind {
                Kind::Toggle => {
                    let on = spec.on.as_ref().unwrap_or(&Value::Boolean(true));
                    let off = spec.off.as_ref().unwrap_or(&Value::Boolean(false));
                    checked(tree, node, equal(current, on));
                    enabled &=
                        text.store.offered(&spec.setting, on) && text.store.offered(&spec.setting, off);
                }
                Kind::Radio => {
                    if let Some(value) = &spec.value {
                        checked(tree, node, equal(current, value));
                        enabled &= text.store.offered(&spec.setting, value);
                    }
                }
                Kind::Slider => {
                    if let Some(state) = slider_state(tree, node) {
                        let slider = SliderRange::new(spec, setting);
                        state.set(0, slider.ticks, slider.position(current, setting));
                        enabled &= slider.ticks > 0;
                    }
                }
                Kind::List => {
                    if let Some(ControlState::List(state)) = tree.node_mut(node).map(|node| &mut node.control)
                    {
                        state.set_rows(
                            self.offered
                                .iter()
                                .map(|value| {
                                    Row::new(text.text.value_label(setting, value, spec.format.as_deref()))
                                })
                                .collect(),
                        );
                        state.set_selected(index);
                        enabled &= self.offered.len() > 1;
                    }
                }
                Kind::Number => {
                    if tree.focused_entry() != Some(node)
                        || tree.node(node).is_none_or(|node| node.text.is_none())
                    {
                        set_text(tree, node, current.as_integer().unwrap_or_default().to_string());
                    }
                }
                Kind::Value => set_text(tree, node, text_value()),
                Kind::Binding => {
                    if let Some(label) = self.label {
                        let value = if text.capturing {
                            text.text.label("settings.binding_press", "")
                        } else {
                            spec.action
                                .as_ref()
                                .and_then(|action| current.get(action))
                                .and_then(|list| {
                                    let index =
                                        text.draft.chord_index(spec.action.as_deref()?, spec.slot?)?;
                                    rebind::keys(list).nth(index)
                                })
                                .map_or_else(String::new, |chord| text.text.chord(&chord, text.labels))
                        };
                        set_text(tree, label, value);
                    }
                }
                Kind::Stepper => {}
            }
            disabled(tree, node, !enabled);
            if let Some(parent) = tree.node(node).and_then(|node| node.parent())
                && tree
                    .node(parent)
                    .is_some_and(|node| matches!(node.kind, NodeKind::Scrollbar { .. }))
            {
                disabled(tree, parent, !enabled);
                for child in tree
                    .node(parent)
                    .map(|node| node.children().to_vec())
                    .unwrap_or_default()
                {
                    disabled(tree, child, !enabled);
                }
            }
        }
        if matches!(spec.kind, Kind::Stepper) {
            if let Some(node) = self.label {
                set_text(tree, node, text_value());
            }
            for node in [self.previous, self.next].into_iter().flatten() {
                disabled(tree, node, !enabled);
            }
        }
        if let Some(node) = self.commit {
            disabled(tree, node, !enabled);
        }
    }

    fn event_value(
        &self,
        event: &UiEvent,
        current: &Value,
        definition: &Setting,
        tree: &UiTree,
    ) -> Option<Value> {
        let control = self.control;
        let spec = &self.spec;
        let active = |id: NodeId| tree.is_visible(id) && tree.node(id).is_some_and(|node| !node.disabled);
        match (spec.kind, event) {
            (Kind::Toggle, UiEvent::Click { node }) if Some(*node) == control && active(*node) => {
                let checked =
                    matches!(&tree.node(*node)?.control, ControlState::Button(button) if button.checked());
                let value = if checked { &spec.on } else { &spec.off };
                Some(value.clone().unwrap_or(Value::Boolean(checked)))
            }
            (Kind::Radio, UiEvent::Click { node }) if Some(*node) == control && active(*node) => {
                spec.value.clone()
            }
            (Kind::Slider, UiEvent::ValueChanged { node, value })
                if Some(*node) == control && active(*node) =>
            {
                SliderRange::new(spec, definition).value(*value, definition)
            }
            (Kind::Stepper, UiEvent::Click { node }) if active(*node) => {
                let dir = if Some(*node) == self.next {
                    1
                } else if Some(*node) == self.previous {
                    -1
                } else {
                    return None;
                };
                self.step(definition, current, dir)
            }
            (
                Kind::List,
                UiEvent::SelectionChanged {
                    node,
                    selected: Some(row),
                },
            ) if Some(*node) == control && active(*node) => self.offered.get(*row).cloned(),
            (Kind::Number, UiEvent::Submit { node })
                if Some(*node) == control && self.commit.is_none() && active(*node) =>
            {
                entry_number(tree, *node)
            }
            (Kind::Number, UiEvent::Click { node }) if Some(*node) == self.commit && active(*node) => {
                entry_number(tree, control?)
            }
            _ => None,
        }
    }

    fn step(&self, setting: &Setting, current: &Value, delta: i32) -> Option<Value> {
        if self.offered.is_empty()
            && self.spec.values.is_none()
            && setting.availability == Availability::Always
        {
            let (min, max, step) = numeric_range(setting)?;
            let current = number(current)?;
            if includes_zero(&setting.ty) {
                if delta > 0 && current == 0.0 {
                    return Some(Value::Integer(min as i64));
                }
                if delta < 0 && current == min {
                    return Some(Value::Integer(0));
                }
            }
            let mut next = current + f64::from(delta) * step;
            let epsilon = step * 1e-8;
            if next < min - epsilon || next > max + epsilon {
                if !self.spec.wrap {
                    return None;
                }
                next = if delta < 0 {
                    max
                } else if includes_zero(&setting.ty) {
                    0.0
                } else {
                    min
                };
            }
            if next == 0.0 && includes_zero(&setting.ty) {
                return Some(Value::Integer(0));
            }
            return Some(numeric_value(&setting.ty, next.clamp(min, max)));
        }
        let last = self.offered.len().checked_sub(1)?;
        let index = self.offered.iter().position(|value| equal(value, current));
        let next = match index {
            Some(index) => match index.checked_add_signed(delta as isize) {
                Some(next) if next <= last => next,
                _ if self.spec.wrap => {
                    if delta < 0 {
                        last
                    } else {
                        0
                    }
                }
                _ => return None,
            },
            None if delta < 0 => last,
            None => 0,
        };
        self.offered
            .get(next)
            .filter(|next| !equal(next, current))
            .cloned()
    }
}

fn numeric_range(setting: &Setting) -> Option<(f64, f64, f64)> {
    match setting.ty {
        SettingType::Float { min, max, step, .. } => Some((min, max, step)),
        SettingType::Int { min, max, .. } => Some((min as f64, max as f64, 1.0)),
        _ => None,
    }
}

fn numeric_value(ty: &SettingType, n: f64) -> Value {
    if matches!(ty, SettingType::Float { .. }) {
        Value::Float(n)
    } else {
        Value::Integer(n.round() as i64)
    }
}

fn includes_zero(ty: &SettingType) -> bool {
    matches!(ty, SettingType::Int { min, or_zero: true, .. } if *min > 0)
}

struct SliderRange {
    zero: bool,
    /// `max_none`: the last tick stands for 0.
    none: bool,
    origin: f64,
    delta: f64,
    ticks: i32,
}

impl SliderRange {
    fn new(spec: &Binding, setting: &Setting) -> Self {
        let (min, max, step) = numeric_range(setting).unwrap_or_else(|| {
            let last = if let SettingType::Enum(values) = &setting.ty {
                values.len().saturating_sub(1)
            } else {
                0
            };
            (0.0, last as f64, 1.0)
        });
        let offset = spec.offset.unwrap_or_default();
        let scale = spec.scale.unwrap_or(1.0);
        let unit = step / scale.abs();
        let [position_min, position_max] = spec.positions.unwrap_or([min, max]);
        let position_step =
            if spec.positions.is_some() && position_min.fract() == 0.0 && position_max.fract() == 0.0 {
                1.0
            } else {
                unit
            };
        let zero = includes_zero(&setting.ty)
            && !spec.max_none
            && spec.positions.is_none()
            && spec.offset.is_none()
            && spec.scale.is_none();
        let ticks =
            (((position_max - position_min) / position_step).round() as i32).saturating_add(i32::from(zero));
        Self {
            zero,
            none: spec.max_none,
            origin: offset + position_min * scale,
            delta: position_step * scale,
            ticks,
        }
    }

    fn position(&self, current: &Value, setting: &Setting) -> i32 {
        let target = match &setting.ty {
            SettingType::Enum(values) => values
                .iter()
                .position(|s| Some(s.as_str()) == current.as_str())
                .unwrap_or(0) as f64,
            // A value that is no number (`auto`) shows at the first position (SET-053).
            _ => match number(current) {
                Some(n) => n,
                None => return 0,
            },
        };
        if self.zero && target == 0.0 {
            return 0;
        }
        if self.none && target == 0.0 {
            return self.ticks;
        }
        (((target - self.origin) / self.delta).round() as i32).saturating_add(i32::from(self.zero))
    }

    fn value(&self, tick: i32, setting: &Setting) -> Option<Value> {
        if (self.zero && tick == 0) || (self.none && tick >= self.ticks) {
            return Some(Value::Integer(0));
        }
        let n = self.origin + f64::from(tick - i32::from(self.zero)) * self.delta;
        match &setting.ty {
            SettingType::Enum(values) => values
                .get(n.round().clamp(0.0, values.len().saturating_sub(1) as f64) as usize)
                .cloned()
                .map(Value::String),
            ty => Some(numeric_value(ty, n)),
        }
    }
}

fn offered(
    store: &SettingsStore,
    spec: &Binding,
    def: &Setting,
    current: &Value,
    draft: &Draft,
) -> Vec<Value> {
    let display = matches!(
        def.availability,
        Availability::Resolution | Availability::RefreshRate
    )
    .then(|| store.display_lists(&draft.values))
    .flatten();

    let limits = store.runtime_limits();
    let values = if let Some(values) = &spec.values {
        values.clone()
    } else {
        match (&def.ty, def.availability) {
            (_, Availability::Resolution) => display
                .as_ref()
                .map(|lists| &lists.resolutions)
                .or(limits.resolutions.as_ref())
                .map(|rows| {
                    rows.iter()
                        .map(|&[w, h]| Value::Array(vec![Value::Integer(w.into()), Value::Integer(h.into())]))
                        .collect()
                })
                .unwrap_or_else(|| vec![current.clone()]),
            (_, Availability::Monitor) => std::iter::once(Value::String(String::new()))
                .chain(limits.monitors.iter().flatten().cloned().map(Value::String))
                .collect(),
            (_, Availability::Language) => std::iter::once(Value::String(String::new()))
                .chain(limits.languages.iter().flatten().cloned().map(Value::String))
                .collect(),
            (_, Availability::RefreshRate) => std::iter::once(Value::Integer(0))
                .chain(
                    display
                        .as_ref()
                        .map(|lists| &lists.refresh_rates)
                        .or(limits.refresh_rates.as_ref())
                        .into_iter()
                        .flatten()
                        .map(|&hz| Value::Integer(hz.into())),
                )
                .collect(),
            (SettingType::Enum(values), _) => values.iter().cloned().map(Value::String).collect(),
            (
                SettingType::Float {
                    auto: true,
                    min,
                    max,
                    step,
                },
                _,
            ) => std::iter::once(Value::String("auto".into()))
                .chain(
                    (0..=((max - min) / step).round() as usize).map(|i| Value::Float(min + i as f64 * step)),
                )
                .collect(),
            (_, _) if matches!(spec.kind, Kind::List) => {
                let Some((min, max, step)) = numeric_range(def) else {
                    return vec![];
                };
                let end = (((max - min) / step).round() as usize).min(65_535);
                includes_zero(&def.ty)
                    .then_some(Value::Integer(0))
                    .into_iter()
                    .chain((0..=end).map(|i| numeric_value(&def.ty, min + i as f64 * step)))
                    .collect()
            }
            _ => vec![],
        }
    };
    values
        .into_iter()
        .filter(|value| {
            store.offered(&def.key, value)
                && display.as_ref().is_none_or(|lists| match def.availability {
                    Availability::Resolution => lists.resolutions.iter().any(|size| {
                        value.as_array().is_some_and(|parts| {
                            parts
                                .iter()
                                .map(Value::as_integer)
                                .eq(size.iter().map(|&n| Some(i64::from(n))))
                        })
                    }),
                    Availability::RefreshRate => value.as_integer().is_some_and(|rate| {
                        rate == 0 || lists.refresh_rates.iter().any(|&n| i64::from(n) == rate)
                    }),
                    _ => true,
                })
        })
        .collect()
}

#[derive(Clone, Copy)]
pub(crate) struct Strings<'a> {
    pub content: &'a FrontContent,
    pub language: &'a str,
}

impl<'a> Strings<'a> {
    pub fn new(content: &'a FrontContent, language: &'a str) -> Self {
        Self { content, language }
    }

    fn label(&self, id: &str, fallback: &str) -> String {
        self.defined(id)
            .map_or_else(|| fallback.into(), |resolved| resolved.text.into_owned())
    }

    /// STR-004: the package's string for `id` in this language or else its default language, the lookup `format`
    /// makes; `None` when the package does not define it, so a built-in label stands in.
    fn defined(&self, id: &str) -> Option<cs_formats::strings::Resolved<'a>> {
        crate::hud::Text {
            profile: &self.content.profile,
            catalog: &self.content.strings,
            language: self.language,
        }
        .optional_string(id)
    }

    fn resolve(&self, id: &str) -> String {
        self.content.strings.resolve(self.language, id).text.into_owned()
    }

    fn format(&self, id: &str, args: &[(&str, Text<'_>)]) -> String {
        self.content.format(self.language, id, args)
    }

    fn chord(&self, chord: &controls::Chord, labels: &HashMap<&'static str, String>) -> String {
        chord
            .modifiers
            .iter()
            .map(|key| key.name())
            .chain(std::iter::once(chord.key.as_str()))
            .map(|key| {
                self.label(
                    &format!("settings.key.{}", key.to_ascii_lowercase()),
                    labels.get(key).map_or(key, String::as_str),
                )
            })
            .collect::<Vec<_>>()
            .join("+")
    }

    fn value_label(&self, setting: &Setting, value: &Value, format: Option<&str>) -> String {
        let raw = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
        let id = format!("settings.value.{}.{raw}", setting.key);
        let n = value
            .as_integer()
            .map(Text::Int)
            .or_else(|| value.as_float().map(Text::Float));
        let resolution = value
            .as_array()
            .and_then(|values| {
                let [width, height] = values.as_slice() else {
                    return None;
                };
                Some((width.as_integer()?, height.as_integer()?))
            })
            .filter(|_| setting.availability == Availability::Resolution);
        let plain = if let Some((width, height)) = resolution {
            let id = "settings.resolution";
            if self.defined(id).is_some() {
                self.format(id, &[("width", Text::Int(width)), ("height", Text::Int(height))])
            } else {
                format!("{width} × {height}")
            }
        } else if setting.availability == Availability::RefreshRate
            && self.defined("settings.refresh").is_some()
        {
            self.format("settings.refresh", &[("hz", n.unwrap_or(Text::Int(0)))])
        } else if setting.availability == Availability::Language {
            self.label(&format!("lang.{raw}"), &raw)
        } else if let Some(n) = n {
            Formatter::new(self.language).format("{value}", |key| (key == "value").then_some(n))
        } else {
            raw
        };
        let label = self.label(&id, &plain);
        if let Some(format) = format {
            let value = n.unwrap_or(Text::Text(&label));
            let mut args = vec![("value", value)];
            if let Some((width, height)) = resolution {
                args.extend([("width", Text::Int(width)), ("height", Text::Int(height))]);
            }
            if setting.availability == Availability::RefreshRate {
                args.push(("hz", value));
            }
            self.format(format, &args)
        } else {
            label
        }
    }
}

struct CellText<'a> {
    store: &'a SettingsStore,
    draft: &'a Draft,
    text: &'a Strings<'a>,
    labels: &'a HashMap<&'static str, String>,
    capturing: bool,
}

fn disabled(tree: &mut UiTree, id: NodeId, disabled: bool) {
    if let Some(node) = tree.node_mut(id) {
        node.disabled = disabled;
        if matches!(node.kind, NodeKind::Button { .. }) {
            if disabled {
                node.button_visual = ButtonVisual::Disabled;
            } else if node.button_visual == ButtonVisual::Disabled {
                node.button_visual = ButtonVisual::Normal;
            }
        }
    }
}

/// UIS-030 (#219): the look follows the state; a disabled look stays.
fn checked(tree: &mut UiTree, id: NodeId, checked: bool) {
    if let Some(node) = tree.node_mut(id) {
        node.set_checked(checked);
    }
}

fn set_text(tree: &mut UiTree, id: NodeId, text: String) {
    if let Some(node) = tree.node_mut(id) {
        node.text = Some(text);
    }
}

fn text_child(tree: &UiTree, parent: NodeId) -> Option<NodeId> {
    tree.node(parent)?.children().iter().copied().find(|&node| {
        tree.node(node)
            .is_some_and(|node| matches!(node.kind, NodeKind::Text(_)))
    })
}

/// The slider a `slider` binding drives: the control itself, or a scroll bar's slider, its child of role 0 (LAY's
/// scroll bar: buttons of roles 0 and 1 and a slider of role 0).
fn slider_node(tree: &UiTree, node: NodeId) -> Option<NodeId> {
    match tree.node(node)?.kind {
        NodeKind::Slider { .. } => Some(node),
        NodeKind::Scrollbar { .. } => tree.node(node)?.children().iter().copied().find(|&id| {
            tree.node(id)
                .is_some_and(|node| node.role == 0 && matches!(node.kind, NodeKind::Slider { .. }))
        }),
        _ => None,
    }
}

fn slider_state(tree: &mut UiTree, node: NodeId) -> Option<&mut cs_ui::controls::slider::Slider> {
    let ControlState::Slider(slider) = &mut tree.node_mut(node)?.control else {
        return None;
    };
    Some(slider)
}

fn entry_number(tree: &UiTree, node: NodeId) -> Option<Value> {
    let text = tree.node(node)?.text.as_deref()?;
    Some(Value::Integer(text.parse().unwrap_or_else(|_| {
        if text.is_empty() {
            0
        } else if text.starts_with('-') {
            i64::MIN
        } else {
            i64::MAX
        }
    })))
}

fn equal(a: &Value, b: &Value) -> bool {
    a == b || number(a).zip(number(b)).is_some_and(|(a, b)| a == b)
}

pub(crate) fn apply_audio<'a>(
    mixer: &mut cs_audio::mixer::Mixer,
    value: impl Fn(&str) -> Option<&'a Value>,
    background: bool,
) {
    let mut settings = mixer.settings();
    settings.background = background;
    for (key, target) in [
        ("audio.music", &mut settings.music),
        ("audio.effects", &mut settings.effects),
        ("audio.mute_in_background", &mut settings.mute_in_background),
    ] {
        if let Some(value) = value(key).and_then(Value::as_bool) {
            *target = value;
        }
    }
    for (key, target) in [
        ("audio.master_volume", &mut settings.master_volume),
        ("audio.music_volume", &mut settings.music_volume),
        ("audio.effects_volume", &mut settings.effects_volume),
        ("audio.ambience_volume", &mut settings.ambience_volume),
    ] {
        if let Some(value) = value(key).and_then(number) {
            *target = value as f32;
        }
    }
    if let Some(distance) = value("audio.effect_distance")
        .and_then(Value::as_integer)
        .and_then(|distance| u8::try_from(distance).ok())
    {
        settings.effect_distance = distance;
    }
    if settings != mixer.settings() {
        mixer.set_settings(settings);
    }
}

pub(crate) fn number(value: &Value) -> Option<f64> {
    value.as_float().or_else(|| value.as_integer().map(|n| n as f64))
}

#[cfg(feature = "dev")]
pub(crate) fn hosted_page(profile: &Profile, page: &str) -> Option<String> {
    let entries = profile.settings()?.document.get("window")?.as_array()?;
    let mut found = entries.iter().filter_map(Value::as_table).filter(|entry| {
        entry.contains_key("tab")
            && entry.get("pages").and_then(Value::as_array).is_some_and(|pages| {
                pages
                    .iter()
                    .filter_map(Value::as_table)
                    .any(|spec| spec.get("id").and_then(Value::as_str) == Some(page))
            })
    });
    let name = found.next()?.get("name")?.as_str()?;
    found.next().is_none().then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use cs_platform::window::PixelSize;
    use cs_profile::engine::{engine_tables, profile_schema};
    use cs_ui::placement::UiScale;
    use std::time::Instant;

    #[test]
    fn t_set_10_generated_page_build_time() {
        let source = cs_testdata::front::settings::source(256, true, false).unwrap();
        let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
        let content = FrontContent::load(profile, &source).unwrap();
        let text = Strings::new(&content, "en");
        let mut windows = WindowManager::new(
            content.profile.front_data().windows.clone(),
            [1024, 768],
            UiScale::resolve(Some(1.0), 1.0),
        )
        .unwrap();
        for (id, layout) in &content.layouts {
            windows.insert_layout(id.clone(), layout.clone());
        }
        let mut settings = SettingsWindows::new(&content.profile, true);
        assert!(settings.open(&mut windows, "preferences", 1, None, &text));
        let start = Instant::now();
        settings.show_page(0, 1, &mut windows, &text);
        let elapsed = start.elapsed();
        let rows = settings
            .instances
            .first()
            .unwrap()
            .pages
            .get(1)
            .unwrap()
            .generated
            .as_ref()
            .unwrap();
        assert_eq!(rows.nodes.len(), 256);
        println!("T-SET-10: generated and placed 256 rows in {elapsed:?}");
    }

    fn layout_node(id: &str, kind: NodeKind, role: u32, children: Vec<LayoutNode>) -> LayoutNode {
        LayoutNode {
            kind,
            id: id.into(),
            rect: [0, 0, 100, 20],
            drag: None,
            role,
            tooltip: None,
            sounds: Default::default(),
            resident: Default::default(),
            hidden: false,
            children,
        }
    }

    #[test]
    fn slider_binding_on_a_scroll_bar_drives_its_role_0_slider() {
        // SET-053 `slider` on a scroll bar; LAY: a scroll bar holds buttons of roles 0 and 1 and a slider of role 0.
        let button = |id: &str, role| {
            layout_node(
                id,
                NodeKind::Button {
                    mode: Default::default(),
                    hit: None,
                },
                role,
                vec![],
            )
        };
        let bar = layout_node(
            "scroll",
            NodeKind::Scrollbar { vertical: true },
            0,
            vec![
                button("left", 0),
                button("right", 1),
                layout_node("thumb_track", NodeKind::Slider { vertical: false }, 0, vec![]),
            ],
        );
        let root = layout_node("root", NodeKind::Window { styles: vec![] }, 0, vec![bar]);
        let tree = UiTree::new(&root, UiScale::resolve(Some(1.0), 1.0));
        let bar = tree.find(["scroll"]).unwrap();
        let slider = tree.find(["scroll", "thumb_track"]).unwrap();
        assert_eq!(slider_node(&tree, bar), Some(slider));
        assert_eq!(slider_node(&tree, slider), Some(slider));
    }

    /// The fixture's preferences window with `binding` in place of its brightness slider (`primary/bright`).
    fn slider_content(binding: &str) -> FrontContent {
        use cs_profile::ProfileSource;
        const BRIGHT: &str = "  { control = 'primary/bright', setting = 'video.brightness', kind = 'slider', \
                              positions = [0, 30], offset = 0.5, scale = 0.05,\n    \
                              enable_if = { setting = 'audio.effects', equals = true } },";
        let file = cs_profile::engine::settings::FILE;
        let mut source = cs_testdata::front::settings::source(8, true, false).unwrap();
        let settings = String::from_utf8(source.read(file, 1 << 20).unwrap()).unwrap();
        assert!(settings.contains(BRIGHT));
        source.insert(file, settings.replace(BRIGHT, &format!("  {binding},")));
        let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
        FrontContent::load(profile, &source).unwrap()
    }

    /// The preferences window, open, with its `primary/bright` slider binding.
    struct SliderWindow<'a> {
        settings: SettingsWindows,
        windows: WindowManager,
        text: Strings<'a>,
        entry: usize,
        node: NodeId,
        key: &'static str,
    }

    impl<'a> SliderWindow<'a> {
        fn open(content: &'a FrontContent, key: &'static str) -> Self {
            let text = Strings::new(content, "en");
            let mut windows = WindowManager::new(
                content.profile.front_data().windows.clone(),
                [1024, 768],
                UiScale::resolve(Some(1.0), 1.0),
            )
            .unwrap();
            for (id, layout) in &content.layouts {
                windows.insert_layout(id.clone(), layout.clone());
            }
            let mut settings = SettingsWindows::new(&content.profile, true);
            assert!(settings.open(&mut windows, "preferences", 1, None, &text));
            let entry = settings
                .definitions
                .iter()
                .position(|definition| definition.name == "preferences")
                .unwrap();
            let node = settings.instances[entry]
                .controls
                .iter()
                .find(|binding| binding.spec.control.as_deref() == Some("primary/bright"))
                .and_then(|binding| binding.control)
                .unwrap();
            Self {
                settings,
                windows,
                text,
                entry,
                node,
                key,
            }
        }

        /// The slider's position, in ticks from its first position.
        fn tick(&mut self) -> i32 {
            let window = self.settings.instances[self.entry].window.unwrap();
            let tree = &mut self.windows.window_mut(window).unwrap().tree;
            slider_state(tree, self.node).unwrap().value()
        }

        /// Refreshes the window's controls from the draft, with no input.
        fn refresh(&mut self) -> i32 {
            self.settings.instances[self.entry].refresh = true;
            self.settings.refresh(self.entry, &mut self.windows, &self.text);
            self.tick()
        }

        /// Puts `value` in the draft and returns the position the slider shows it at.
        fn show(&mut self, value: Value) -> i32 {
            let draft = self.settings.instances[self.entry].draft.as_mut().unwrap();
            draft.values.insert(self.key.into(), value);
            self.refresh()
        }

        /// Commits `value` to the store and takes it into the draft, as a frame's input pass does.
        fn commit(&mut self, value: Value) {
            self.settings.store.commit(self.key, value).unwrap();
            let instance = &mut self.settings.instances[self.entry];
            instance.refresh |= instance.draft.as_mut().unwrap().update(&self.settings.store);
            assert!(instance.refresh);
        }

        fn draft(&self) -> Value {
            self.settings.instances[self.entry].draft.as_ref().unwrap().values[self.key].clone()
        }

        /// Moves the slider to `tick` and returns the draft value it set.
        fn move_to(&mut self, tick: i32) -> Value {
            let event = UiEvent::ValueChanged {
                node: self.node,
                value: tick,
            };
            self.settings
                .event(self.entry, &mut self.windows, &event, 0.0, |_| false, &self.text);
            self.draft()
        }
    }

    const FRAME_CAP: &str =
        "{ control = 'primary/bright', setting = 'video.frame_cap', kind = 'slider', positions = [30, 120]";

    // SET-053 (Q-2459): `max_none` is optional and false unless given.
    #[test]
    fn set_053_slider_max_none_defaults_to_false() {
        let binding = |extra: &str| -> Binding {
            toml::from_str(&format!("setting = 'video.frame_cap'\nkind = 'slider'\n{extra}")).unwrap()
        };
        assert!(!binding("").max_none);
        assert!(!binding("max_none = false").max_none);
        assert!(binding("max_none = true").max_none);
    }

    // SET-053 (Q-2459): with `max_none`, the last position sets 0 and the others keep offset + position × scale;
    // 0 shows at the last position and other values where they fall.
    #[test]
    fn set_053_slider_max_none_last_position_is_zero() {
        let content = slider_content(&format!("{FRAME_CAP}, max_none = true }}"));
        let mut window = SliderWindow::open(&content, "video.frame_cap");
        let position = |tick: i32| tick + 30;
        let tick = |position: i32| position - 30;
        assert_eq!(window.move_to(tick(119)), Value::Integer(119));
        assert_eq!(window.move_to(tick(120)), Value::Integer(0));
        assert_eq!(window.move_to(tick(30)), Value::Integer(30));
        assert_eq!(position(window.show(Value::Integer(0))), 120);
        assert_eq!(position(window.show(Value::Integer(60))), 60);
        assert_eq!(position(window.show(Value::Integer(119))), 119);
        assert_eq!(position(window.show(Value::Integer(0))), 120);
    }

    // SET-053: without `max_none`, the last position sets the value it stands for.
    #[test]
    fn set_053_slider_without_max_none_last_position_is_its_value() {
        let content = slider_content(&format!("{FRAME_CAP} }}"));
        let mut window = SliderWindow::open(&content, "video.frame_cap");
        assert_eq!(window.move_to(90), Value::Integer(120));
        assert_eq!(window.move_to(29), Value::Integer(59));
        assert_eq!(window.show(Value::Integer(120)), 90);
    }

    // SET-053 (Q-2459): a value that is no number (`auto`) shows at the first position and stays in the draft
    // until the control is moved.
    #[test]
    fn set_053_slider_shows_auto_at_the_first_position_until_moved() {
        let content = slider_content(
            "{ control = 'primary/bright', setting = 'ui.scale', kind = 'slider', positions = [0, 8], offset = 1, \
             scale = 0.25 }",
        );
        let mut window = SliderWindow::open(&content, "ui.scale");
        assert_eq!(window.show(Value::Float(2.0)), 4);
        let auto = Value::String("auto".into());
        window.commit(auto.clone());
        assert_eq!(window.draft(), auto);
        assert_eq!(window.refresh(), 0);
        assert_eq!(window.refresh(), 0);
        assert_eq!(window.draft(), auto);
        assert_eq!(window.move_to(2), Value::Float(1.5));
    }

    fn content_with_strings(settings: &str, languages: &str) -> FrontContent {
        use cs_profile::ProfileSource;
        let mut source = cs_testdata::front::settings::source(8, true, false).unwrap();
        let mut strings = source.read("strings/en/settings.toml", 64 * 1024).unwrap();
        strings.extend_from_slice(settings.as_bytes());
        source.insert("strings/en/settings.toml", strings);
        if !languages.is_empty() {
            source.insert("strings/en/lang.toml", languages.to_owned());
        }
        let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
        FrontContent::load(profile, &source).unwrap()
    }

    // SET-055: `settings.value.<key>.<value>` wins; otherwise resolutions, refresh rates and languages use
    // their strings, numbers are formatted and other values show as written.
    #[test]
    fn set_055_value_labels_follow_the_fallback_order() {
        let content = content_with_strings(
            "\nsettings.value.\"video.msaa\".x2 = 'Double'\nsettings.refresh = '{hz} Hz'\n",
            "lang.de = 'Deutsch'\n",
        );
        let text = Strings::new(&content, "en");
        let schema = cs_profile::settings_schema::schema(&content.profile);
        let label = |key: &str, value: Value| text.value_label(&schema[key], &value, None);
        assert_eq!(label("video.msaa", Value::String("x2".into())), "Double");
        assert_eq!(label("video.msaa", Value::String("x4".into())), "x4");
        assert_eq!(
            label(
                "video.resolution",
                Value::Array(vec![Value::Integer(1280), Value::Integer(720)])
            ),
            "1280 x 720"
        );
        assert_eq!(label("video.refresh_rate", Value::Integer(144)), "144 Hz");
        assert_eq!(label("interface.language", Value::String("de".into())), "Deutsch");
        assert_eq!(label("interface.language", Value::String("fr".into())), "fr");
        assert_eq!(label("effects.primitive_limit", Value::Integer(16384)), "16384");
        assert_eq!(
            label("interface.stats_corner", Value::String("top_left".into())),
            "top_left"
        );
    }

    // STR-004 with SET-055: a label the package defines in its default language is shown in a language the package
    // lacks, an empty one or a regional one, before the built-in label.
    #[test]
    fn str_004_value_labels_use_the_default_language_string_in_any_language() {
        let content = content_with_strings(
            "\nsettings.value.\"video.msaa\".x2 = 'Double'\nsettings.refresh = '{hz} Hz'\n",
            "lang.de = 'Deutsch'\n",
        );
        let schema = cs_profile::settings_schema::schema(&content.profile);
        for language in ["", "xx", "en-GB"] {
            let text = Strings::new(&content, language);
            let label = |key: &str, value: Value| text.value_label(&schema[key], &value, None);
            assert_eq!(
                label("video.msaa", Value::String("x2".into())),
                "Double",
                "{language}"
            );
            assert_eq!(
                label("video.refresh_rate", Value::Integer(144)),
                "144 Hz",
                "{language}"
            );
            assert_eq!(
                label(
                    "video.resolution",
                    Value::Array(vec![Value::Integer(1280), Value::Integer(720)])
                ),
                "1280 x 720",
                "{language}"
            );
            assert_eq!(
                label("interface.language", Value::String("de".into())),
                "Deutsch",
                "{language}"
            );
            assert_eq!(
                label("video.msaa", Value::String("x4".into())),
                "x4",
                "{language}"
            );
        }
    }

    // SET-057: input, interface, social and custom settings first; then audio; effects and video; view
    // distance; language (posting the restart notice); the display settings last, through SET-059.
    #[test]
    fn set_057_apply_order_restart_notice_and_deferred_display() {
        let groups: [&[&str]; 6] = [
            &[
                "input.mouse_scale",
                "interface.names",
                "social.refuse_trade",
                "custom.autoplay",
            ],
            &["audio.music", "audio.master_volume"],
            &["video.shadows", "video.brightness", "effects.detail"],
            &["video.view_distance"],
            &["interface.language"],
            &[
                "video.window_mode",
                "video.resolution",
                "video.monitor",
                "video.refresh_rate",
            ],
        ];
        for (rank, keys) in groups.iter().enumerate() {
            for key in *keys {
                assert_eq!(usize::from(apply_order(key)), rank, "{key}");
            }
        }

        let content = content_with_strings("", "");
        let text = Strings::new(&content, "en");
        let mut settings = SettingsWindows::new(&content.profile, true);
        let draft = Draft {
            edits: BTreeMap::from([
                (
                    "video.resolution".to_owned(),
                    Edit::Value(Value::Array(vec![Value::Integer(1600), Value::Integer(900)])),
                ),
                (
                    "interface.language".to_owned(),
                    Edit::Value(Value::String("en".into())),
                ),
                ("video.shadows".to_owned(), Edit::Value(Value::Boolean(false))),
                ("audio.music".to_owned(), Edit::Value(Value::Boolean(false))),
            ]),
            ..Draft::default()
        };
        settings.apply(draft, &text);
        assert_eq!(
            settings.store.effective("video.shadows").unwrap().value,
            Value::Boolean(false)
        );
        assert_eq!(
            settings.store.effective("audio.music").unwrap().value,
            Value::Boolean(false)
        );
        assert_eq!(
            settings.store.effective("interface.language").unwrap().value,
            Value::String("en".into())
        );
        assert_ne!(
            settings
                .store
                .effective("video.resolution")
                .map(|entry| &entry.value),
            Some(&Value::Array(vec![Value::Integer(1600), Value::Integer(900)]))
        );
        assert_eq!(
            settings
                .effects
                .display
                .iter()
                .map(|edit| edit.setting.as_str())
                .collect::<Vec<_>>(),
            ["video.resolution"]
        );
        assert_eq!(
            settings
                .effects
                .boxes
                .iter()
                .map(|posted| posted.text.as_str())
                .collect::<Vec<_>>(),
            ["Restart required"]
        );
    }

    // SET-011: the audio settings set the mixer's switches, linear volumes, effect distance and background mute.
    #[test]
    fn set_011_apply_audio_moves_the_settings_into_the_mixer() {
        use cs_audio::mixer::{Config, Mixer, Settings};
        let mut mixer = Mixer::new(Config::default(), Settings::default()).unwrap();
        let values = BTreeMap::from([
            ("audio.master_volume", Value::Float(0.5)),
            ("audio.music", Value::Boolean(false)),
            ("audio.music_volume", Value::Float(0.25)),
            ("audio.effects", Value::Boolean(false)),
            ("audio.effects_volume", Value::Integer(1)),
            ("audio.ambience_volume", Value::Float(0.75)),
            ("audio.effect_distance", Value::Integer(20)),
            ("audio.mute_in_background", Value::Boolean(true)),
        ]);
        apply_audio(&mut mixer, |key| values.get(key), true);
        assert_eq!(
            mixer.settings(),
            Settings {
                master_volume: 0.5,
                music: false,
                music_volume: 0.25,
                effects: false,
                effects_volume: 1.0,
                ambience_volume: 0.75,
                effect_distance: 20,
                mute_in_background: true,
                background: true,
            }
        );
    }

    /// One 3840 x 2160 panel at 150 % scale whose window takes every mode it is asked for.
    struct Hidpi;

    impl crate::settings::display::DisplayPlatform for Hidpi {
        fn snapshot(&self) -> crate::settings::display::DisplaySnapshot {
            use cs_platform::window::{DisplayCapabilities, MonitorInfo};
            crate::settings::display::DisplaySnapshot {
                monitors: vec![MonitorInfo {
                    name: Some("Panel".into()),
                    position: (0, 0),
                    size: PixelSize::new(3840, 2160),
                    work_area: None,
                    scale_factor: 1.5,
                    refresh_millihertz: Some(60_000),
                    video_modes: Vec::new(),
                    primary: true,
                    current: true,
                }],
                capabilities: DisplayCapabilities {
                    exclusive_fullscreen: true,
                },
                window_size: self.window_size(),
            }
        }

        fn apply(&mut self, _: &crate::settings::display::Target, _: Option<[i32; 2]>) -> bool {
            true
        }

        fn ready(&mut self, _: &crate::settings::display::Target, _: PixelSize) -> bool {
            true
        }

        fn position(&self) -> Option<[i32; 2]> {
            None
        }

        fn window_size(&self) -> PixelSize {
            PixelSize::new(1920, 1080)
        }

        fn window_visible(&self) -> bool {
            true
        }
    }

    // SET-054, SET-020's `video.resolution` row (Q-1659): "defaults" sets a schema-default `video.resolution` in the
    // draft at the size a reset applies, 1280 x 720 logical pixels on the draft's monitor once the monitors are
    // known (the schema's 1280 x 720 before); a profile's default stays as it is.
    #[test]
    fn set_054_defaults_show_the_scaled_default_resolution() {
        use cs_profile::{MANIFEST_ID, MemorySource};
        let size =
            |width: i64, height: i64| Value::Array(vec![Value::Integer(width), Value::Integer(height)]);
        let profile = |settings: &str| {
            let source = MemorySource::new()
                .with(
                    MANIFEST_ID,
                    "name = 'defaults-test'\nversion = '1.0.0'\nprofile_api = '3.0'",
                )
                .with("profile/ui/settings.toml", settings);
            Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap()
        };
        for (settings, before, after) in [
            ("", size(1280, 720), size(1920, 1080)),
            (
                "[defaults]\n'video.resolution' = [1366, 768]",
                size(1366, 768),
                size(1366, 768),
            ),
        ] {
            let profile = profile(settings);
            let root = tempfile::tempdir().unwrap();
            let mut store = SettingsStore::open(root.path(), &profile, false).unwrap();
            store.install_profile(&profile);
            let reset = |store: &SettingsStore| {
                let mut draft = Draft::default();
                draft.update(store);
                assert!(draft.change(store, "video.resolution", size(1600, 900)));
                draft.reset(store, "video.resolution");
                assert!(matches!(draft.edits.get("video.resolution"), Some(Edit::Reset)));
                draft.values.get("video.resolution").cloned()
            };
            assert_eq!(reset(&store), Some(before.clone()), "{settings:?}: no monitors");
            let (_display, _) = crate::settings::display::Display::start(
                &mut store,
                None,
                &mut Hidpi,
                std::time::Duration::ZERO,
            )
            .unwrap();
            assert_eq!(reset(&store), Some(after), "{settings:?}: at 150 %");
            assert!(store.quit());
        }
    }
}

/// The string ID labelling an action: `settings.action.<action>` with each `:` of a parameterised action name
/// (`hotkey:3`, `window:inventory`) written as `.`, since string IDs allow no colon (STR-002; spec#65 default).
fn action_label_id(action: &str) -> String {
    format!("settings.action.{}", action.replace(':', "."))
}

#[cfg(test)]
mod action_label_tests {
    #[test]
    fn parameterised_actions_label_with_valid_string_ids() {
        for (action, id) in [
            ("screenshot", "settings.action.screenshot"),
            ("hotkey:3", "settings.action.hotkey.3"),
            ("window:inventory", "settings.action.window.inventory"),
        ] {
            assert_eq!(super::action_label_id(action), id);
            assert!(cs_formats::table::ids::is_valid_string_id(id), "{id}");
        }
    }
}
