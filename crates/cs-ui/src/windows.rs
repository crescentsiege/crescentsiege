//! Window lifecycle, focus and pointer routing (UIS-020 to UIS-028).

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

use cs_formats::layout::{
    Layout, LayoutNode, Rect, TextValue, WindowStyle,
    registry::{self, Placement, SlideEdge, Window, WindowRegistry},
};

use crate::{
    UiBehaviour, UiEvent, UiPlatform,
    input::{CursorPosition, KeyboardEvent, UiInput},
    placement::{
        LayoutScale, UiScale, clamp_origin, contains_exclusive, place_root, select_layout, size,
        viewport_rect, with_origin,
    },
    tree::{NodeId, UiTree},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WindowId(u64);

/// Runs on every window tree the manager builds from a layout, with what it was built from ([BuiltFrom]), before
/// any behaviour can see the tree: at creation, and again whenever a nation, width or layout change rebuilds it. The
/// caller uses it to apply rules that hold from the start, such as UIS-023's blank run-time text.
#[derive(Clone)]
pub struct TreeBuilt(Arc<TreeHook>);

type TreeHook = dyn Fn(&BuiltFrom<'_>, &mut UiTree) + Send + Sync;

impl TreeBuilt {
    pub fn new(hook: impl Fn(&BuiltFrom<'_>, &mut UiTree) + Send + Sync + 'static) -> Self {
        Self(Arc::new(hook))
    }
}

/// What a [TreeBuilt] hook's tree was built from.
#[derive(Debug, Clone, Copy)]
pub struct BuiltFrom<'a> {
    /// The window's registry name (a template's name for its copies).
    pub window: &'a str,
    /// The layout root the tree was built from.
    pub layout: &'a LayoutNode,
    /// The copy's children were built in reverse order (UIS-028).
    reversed: bool,
}

impl BuiltFrom<'_> {
    /// The node built from the layout node at `path`, the child indices from the layout root in layout order.
    #[must_use]
    pub fn node(&self, tree: &UiTree, path: &[usize]) -> Option<NodeId> {
        path.iter().try_fold(tree.root()?, |parent, &index| {
            let children = tree.node(parent)?.children();
            let index = if self.reversed {
                children.len().checked_sub(index.checked_add(1)?)?
            } else {
                index
            };
            children.get(index).copied()
        })
    }
}

impl std::fmt::Debug for TreeBuilt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TreeBuilt")
    }
}

/// The per-character window state passed to and from the settings store (UIS-026, SET-015).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SavedWindow {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub visible: bool,
    pub locked: bool,
}

/// The fields present in a saved row. Missing fields retain their current values.
#[derive(Debug, Clone, Copy, Default)]
pub struct SavedWindowFields {
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub w: Option<i32>,
    pub h: Option<i32>,
    pub visible: Option<bool>,
    pub locked: Option<bool>,
}

#[derive(Debug)]
pub struct UiWindow {
    pub tree: UiTree,
    name: String,
    definition: Window,
    layout_asset: Option<String>,
    layout_styles: Vec<WindowStyle>,
    is_copy: bool,
    rect: Rect,
    visible: bool,
    locked: bool,
    position_saved: [bool; 2],
    size_saved: [bool; 2],
    anchor_uses_group: bool,
    capturing: bool,
    passive: bool,
    priority_entry: bool,
    hidden_by_hide_all: bool,
    restore_eligible: bool,
    slide: Option<Sliding>,
    attached_popup: Option<WindowId>,
    stacked_below: Option<WindowId>,
    pointer: WindowPointer,
}

/// Live pointer regions in a window's placed tree.
#[derive(Debug, Default)]
pub struct WindowPointer {
    pub hit: Option<NodeId>,
    pub popup: Option<NodeId>,
    pub entry: Option<NodeId>,
    pub pass_through: Vec<NodeId>,
    /// None leaves the layout's drag rectangle in use.
    pub drag_handles: Option<Vec<NodeId>>,
}

#[derive(Debug, Clone, Copy)]
struct Sliding {
    outgoing: bool,
    resting: Rect,
    current: f64,
}

impl UiWindow {
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn layout_asset(&self) -> Option<&str> {
        self.layout_asset.as_deref()
    }

    #[must_use]
    pub fn rect(&self) -> Rect {
        self.rect
    }

    #[must_use]
    pub fn visible(&self) -> bool {
        self.visible
    }

    #[must_use]
    pub fn has_style(&self, style: WindowStyle) -> bool {
        self.definition.styles.contains(&style) || self.layout_styles.contains(&style)
    }

    #[must_use]
    pub fn hidden_by_hide_all(&self) -> bool {
        self.hidden_by_hide_all
    }

    pub fn restore_eligible(&self) -> bool {
        self.restore_eligible
    }

    fn showing(&self) -> bool {
        self.visible && !self.slide.is_some_and(|slide| slide.outgoing)
    }

    /// True while interactive, including during a slide into view.
    pub fn accepts_input(&self) -> bool {
        self.showing() && !self.passive
    }

    /// Whether the window's opening or closing slide is still in progress.
    pub fn sliding(&self) -> bool {
        self.slide.is_some()
    }

    fn can_focus(&self) -> bool {
        self.accepts_input() && !self.has_style(WindowStyle::NeverFocus)
    }

    fn can_open_focus(&self) -> bool {
        self.can_focus() && !self.has_style(WindowStyle::KeepOnHideAll)
    }

    /// A window whose contents should suspend hover behaviour while in motion or locked.
    pub fn allows_hover(&self) -> bool {
        self.accepts_input() && !self.locked && self.slide.is_none() && !self.tree.pointer_suspended
    }

    fn translate_to(&mut self, offset: [i32; 2]) {
        let [x, y, _, _] = self.rect;
        let [new_x, new_y] = offset;
        self.tree
            .translate([new_x.saturating_sub(x), new_y.saturating_sub(y)]);
        self.rect = with_origin(self.rect, offset);
    }

    fn saved_origin(&self, rect: Rect, defaults: Rect) -> [i32; 2] {
        let [x, y, _, _] = rect;
        let [default_x, default_y, _, _] = defaults;
        let [save_x, save_y] = self.position_saved;
        [
            if save_x { x } else { default_x },
            if save_y { y } else { default_y },
        ]
    }

    fn place(&mut self, rect: Rect, scale: UiScale, viewport: [u32; 2]) {
        self.rect = rect;
        let scale = LayoutScale::for_window(&self.definition.place, scale, self.tree.design_size, viewport);
        self.tree.place(rect, scale);
        self.update_capture(viewport_rect(viewport));
    }

    fn captures_pointer(&self) -> bool {
        self.capturing || matches!(self.definition.place, Placement::FullViewport)
    }

    fn update_capture(&mut self, viewport: Rect) {
        self.tree.set_capture(self.captures_pointer().then_some(viewport));
    }

    fn hit_control(&self, id: NodeId, point: CursorPosition) -> bool {
        self.tree.is_visible(id) && self.tree.node(id).is_some_and(|node| node.hit_test(point))
    }

    fn hit_window(&self, point: CursorPosition) -> bool {
        self.pointer.popup.is_some_and(|id| self.hit_control(id, point))
            || self.pointer.entry.is_some_and(|id| self.hit_control(id, point))
            || self.pointer.hit.map_or_else(
                || self.tree.hit_root(point),
                |id| {
                    self.tree
                        .node(id)
                        .is_some_and(|node| contains_exclusive(node.rect, point))
                },
            )
    }

    fn claims_pointer(&self, point: CursorPosition) -> bool {
        self.pointer.popup.is_some_and(|id| self.hit_control(id, point))
            || self.hit_window(point)
                && !self
                    .pointer
                    .pass_through
                    .iter()
                    .any(|&id| self.hit_control(id, point))
    }

    fn sound(&self, opening: bool) -> Option<UiEvent> {
        let sounds = &self.tree.node(self.tree.root()?)?.sounds;
        let asset = if opening { &sounds.open } else { &sounds.close };
        asset.clone().map(|asset| UiEvent::PlaySound { asset })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TooltipTarget {
    pub window: WindowId,
    pub node: NodeId,
    pub text: TextValue,
    pub colour: Option<u32>,
}

#[derive(Debug)]
struct Drag {
    window: WindowId,
    start: CursorPosition,
    origin: [i32; 2],
    control: Option<NodeId>,
    explicit_handle: bool,
    moved: bool,
}

/// An independent stack of registry windows. Layouts are supplied by the caller's asset resolver.
#[derive(Debug)]
pub struct WindowManager {
    registry: WindowRegistry,
    layouts: BTreeMap<String, Layout>,
    viewport: [u32; 2],
    scale: UiScale,
    copy_reverses_children: bool,
    tree_built: Option<TreeBuilt>,
    next_id: u64,
    instances: HashMap<WindowId, UiWindow>,
    named: HashMap<String, WindowId>,
    order: Vec<WindowId>,
    focus: Option<WindowId>,
    drag: Option<Drag>,
    tooltip: Option<TooltipTarget>,
    cursor_windows: HashSet<WindowId>,
    events: Vec<UiEvent>,
}

impl WindowManager {
    pub fn new(
        registry: WindowRegistry,
        viewport: [u32; 2],
        scale: UiScale,
    ) -> Result<Self, registry::Error> {
        registry::validate(&registry)?;
        Ok(Self {
            registry,
            layouts: BTreeMap::new(),
            viewport,
            scale,
            copy_reverses_children: false,
            tree_built: None,
            next_id: 0,
            instances: HashMap::new(),
            named: HashMap::new(),
            order: Vec::new(),
            focus: None,
            drag: None,
            tooltip: None,
            cursor_windows: HashSet::new(),
            events: Vec::new(),
        })
    }

    /// Configures child order for run-time copies in windows created by this manager (UIS-028).
    #[must_use]
    pub fn with_copy_reverses_children(mut self, enabled: bool) -> Self {
        self.copy_reverses_children = enabled;
        self
    }

    /// Installs the hook run on each tree built from now on ([TreeBuilt]).
    #[must_use]
    pub fn with_tree_built(mut self, hook: TreeBuilt) -> Self {
        self.tree_built = Some(hook);
        self
    }

    /// Registers a decoded layout before its window is created.
    pub fn insert_layout(&mut self, asset: String, layout: Layout) {
        self.layouts.insert(asset, layout);
    }

    #[must_use]
    pub fn layout(&self, asset: &str) -> Option<&Layout> {
        self.layouts.get(asset)
    }

    pub(crate) fn registered_layouts(&self) -> impl Iterator<Item = &Layout> {
        self.layouts.values()
    }

    pub(crate) fn registered_layout(&self, name: &str, nation: u32) -> Option<&Layout> {
        let [width, _] = self.viewport;
        self.layout(select_layout(self.registry.get(name)?, width, nation)?)
    }

    #[must_use]
    pub fn viewport(&self) -> [u32; 2] {
        self.viewport
    }

    #[must_use]
    pub fn scale(&self) -> UiScale {
        self.scale
    }

    #[must_use]
    pub fn window(&self, id: WindowId) -> Option<&UiWindow> {
        self.instances.get(&id)
    }

    pub fn window_mut(&mut self, id: WindowId) -> Option<&mut UiWindow> {
        self.instances.get_mut(&id)
    }

    #[must_use]
    pub fn named_window(&self, name: &str) -> Option<WindowId> {
        self.named.get(name).copied()
    }

    /// The live instances of a registry entry, including its runtime copies.
    pub fn instances_named(&self, name: &str) -> Vec<WindowId> {
        let mut ids: Vec<_> = self
            .instances
            .iter()
            .filter_map(|(&id, window)| (window.name() == name && window.restore_eligible).then_some(id))
            .collect();
        ids.sort_unstable_by_key(|id| id.0);
        ids
    }

    /// Mark dormant copies and inactive HUD widgets so a restore cannot show them.
    pub fn set_restore_eligible(&mut self, id: WindowId, eligible: bool) {
        if let Some(window) = self.window_mut(id) {
            window.restore_eligible = eligible;
        }
    }

    /// Refresh an active HUD window without reopening one suppressed by hide-all.
    pub fn show_managed(&mut self, id: WindowId) -> bool {
        if self.window(id).is_some_and(UiWindow::hidden_by_hide_all) {
            return false;
        }
        self.show(id, true)
    }

    #[must_use]
    pub fn focused(&self) -> Option<WindowId> {
        self.focus
    }

    #[must_use]
    pub fn tooltip(&self) -> Option<&TooltipTarget> {
        self.tooltip.as_ref()
    }

    /// Visible windows, front to back. Reverse this iterator for drawing.
    pub fn visible(&self) -> impl DoubleEndedIterator<Item = (WindowId, &UiWindow)> {
        self.order.iter().copied().filter_map(|id| {
            let window = self.instances.get(&id)?;
            window.visible.then_some((id, window))
        })
    }

    pub fn drain_events(&mut self) -> impl Iterator<Item = UiEvent> + '_ {
        self.events.drain(..)
    }

    /// Creates the ordinary instance of a registry window. Missing definitions create inert windows.
    /// A template must be instantiated through [Self::instantiate].
    pub fn create(&mut self, name: &str, nation: u32) -> Option<WindowId> {
        if let Some(&id) = self.named.get(name) {
            self.set_nation(id, nation);
            return Some(id);
        }
        if self
            .registry
            .get(name)
            .is_some_and(|definition| definition.template)
        {
            return None;
        }
        let id = self.new_instance(name, nation, false);
        self.named.insert(name.to_owned(), id);
        Some(id)
    }

    /// Creates an independent, initially hidden copy of a template (UIS-027).
    pub fn instantiate(&mut self, name: &str, nation: u32) -> Option<WindowId> {
        self.registry.get(name).filter(|definition| definition.template)?;
        Some(self.new_instance(name, nation, true))
    }

    /// Creates an independent, initially hidden copy of a registry window, whether or not the entry is
    /// marked `template`. The ordinary instance, if any, is unaffected.
    pub fn instantiate_copy(&mut self, name: &str, nation: u32) -> Option<WindowId> {
        self.registry.get(name)?;
        Some(self.new_instance(name, nation, true))
    }

    /// Builds an independent window directly from its layout, preserving authored child order.
    pub fn instantiate_layout(&mut self, name: &str, nation: u32) -> Option<WindowId> {
        self.registry.get(name)?;
        Some(self.new_instance(name, nation, false))
    }

    fn new_instance(&mut self, name: &str, nation: u32, is_copy: bool) -> WindowId {
        let definition = self.definition(name);
        let layout_asset = self.asset(&definition, nation);
        let (tree, layout_styles) = self.build_tree(name, layout_asset.as_deref(), is_copy, nation);
        let rect = self.placement_for(name, nation, true);
        let id = WindowId(self.next_id);
        self.next_id += 1;
        let mut window = UiWindow {
            tree,
            name: name.to_owned(),
            definition,
            layout_asset,
            layout_styles,
            is_copy,
            rect,
            visible: false,
            locked: false,
            position_saved: [false; 2],
            size_saved: [false; 2],
            anchor_uses_group: false,
            capturing: false,
            passive: false,
            priority_entry: false,
            hidden_by_hide_all: false,
            restore_eligible: true,
            slide: None,
            attached_popup: None,
            stacked_below: None,
            pointer: WindowPointer::default(),
        };
        window.place(rect, self.scale, self.viewport);
        self.instances.insert(id, window);
        id
    }

    fn definition(&self, name: &str) -> Window {
        self.registry.get(name).cloned().unwrap_or(Window {
            layout: None,
            place: Placement::File,
            centre_on: None,
            styles: Vec::new(),
            save_position: false,
            slide: None,
            template: false,
        })
    }

    fn asset(&self, definition: &Window, nation: u32) -> Option<String> {
        let [width, _] = self.viewport;
        select_layout(definition, width, nation).map(str::to_owned)
    }

    fn build_tree(
        &self,
        name: &str,
        asset: Option<&str>,
        is_copy: bool,
        nation: u32,
    ) -> (UiTree, Vec<WindowStyle>) {
        use cs_formats::layout::NodeKind::Window;

        let mut tree = UiTree::empty(self.scale);
        tree.nation = Some(nation);
        tree.copy_reverses_children = self.copy_reverses_children;
        let Some(layout) = asset.and_then(|asset| self.layout(asset)) else {
            return (tree, Vec::new());
        };
        tree.design_size = Some(layout.design_size);
        let styles = match &layout.root.kind {
            Window { styles } => styles.clone(),
            _ => Vec::new(),
        };
        let reversed = is_copy && self.copy_reverses_children;
        let root = tree.add(&layout.root, None, [0, 0], reversed);
        // The manager owns root visibility. Descendants keep their authored visibility.
        tree.set_hidden(root, false);
        if let Some(TreeBuilt(hook)) = &self.tree_built {
            let from = BuiltFrom {
                window: name,
                layout: &layout.root,
                reversed,
            };
            hook(&from, &mut tree);
        }
        (tree, styles)
    }

    /// Computes a named window's placement, including anchors to registry windows not yet created.
    /// Uses the live reference rectangle when the referenced ordinary window has been created.
    #[must_use]
    pub fn placement_for(&self, name: &str, nation: u32, use_live_anchors: bool) -> Rect {
        let [width, _] = self.viewport;
        let mut chain = Vec::new();
        let mut current = name;
        let mut reference = None;
        while let Some(definition) = self.registry.get(current) {
            chain.push(definition);
            let Placement::Anchor(anchor) = &definition.place else {
                break;
            };
            let Some(after) = &anchor.after else {
                break;
            };
            if use_live_anchors && let Some(window) = self.named_window(after).and_then(|id| self.window(id))
            {
                reference = Some(window.rect);
                break;
            }
            current = after;
        }
        for definition in chain.into_iter().rev() {
            let layout = select_layout(definition, width, nation).and_then(|asset| self.layout(asset));
            let scale = LayoutScale::for_window(
                &definition.place,
                self.scale,
                layout.map(|layout| layout.design_size),
                self.viewport,
            );
            let root = layout.map_or([0; 4], |layout| scale.rect(layout.root.rect));
            let centre_on = layout
                .zip(definition.centre_on.as_deref())
                .and_then(|(layout, path)| registry::control_rect(&layout.root, path))
                .map(|rect| self.scale.rect(rect));
            reference = Some(place_root(
                &definition.place,
                root,
                self.viewport,
                self.scale,
                centre_on.or(reference),
            ));
        }
        reference.unwrap_or([0; 4])
    }

    /// Builds a placed window tree at rest, without creating a live instance.
    pub fn preview_tree(&self, name: &str, nation: u32) -> Option<(&str, UiTree)> {
        let definition = self.registry.get(name)?;
        let [width, _] = self.viewport;
        let asset = select_layout(definition, width, nation)?;
        self.layout(asset)?;
        let (mut tree, _) = self.build_tree(name, Some(asset), false, nation);
        let scale = LayoutScale::for_window(&definition.place, self.scale, tree.design_size, self.viewport);
        tree.place(self.placement_for(name, nation, false), scale);
        Some((asset, tree))
    }

    /// Replaces a window's layout when a nation or width variant changes. Its WindowId is stable.
    pub fn set_nation(&mut self, id: WindowId, nation: u32) {
        if let Some(window) = self.window_mut(id) {
            if window.tree.nation() == Some(nation) {
                return;
            }
            window.tree.nation = Some(nation);
            self.relayout(id, viewport_rect(self.viewport), false);
            self.order_by_style();
            self.ensure_focus();
        }
    }

    /// Places all instances again using their authored coordinates and their new width variants.
    pub fn resize(&mut self, viewport: [u32; 2], scale: UiScale) {
        if self.viewport == viewport && self.scale == scale {
            return;
        }
        let previous_viewport = viewport_rect(self.viewport);
        self.viewport = viewport;
        self.scale = scale;
        self.relayout_all(previous_viewport, |_| false);
    }

    /// Replace decoded assets and reapply changed layouts through the width/nation variant path.
    #[cfg(feature = "dev")]
    pub fn reload_layouts(&mut self, registry: WindowRegistry, layouts: BTreeMap<String, Layout>) {
        let changed_registry = self.registry != registry;
        self.registry = registry;
        if changed_registry {
            for instance in self.instances.values_mut() {
                if let Some(definition) = self.registry.get(&instance.name) {
                    instance.definition = definition.clone();
                }
            }
        }
        let previous = std::mem::replace(&mut self.layouts, layouts);
        let changed: std::collections::BTreeSet<_> = previous
            .keys()
            .chain(self.layouts.keys())
            .filter(|id| previous.get(*id) != self.layouts.get(*id))
            .cloned()
            .collect();
        if changed_registry || !changed.is_empty() {
            self.tooltip = None;
            self.relayout_all(viewport_rect(self.viewport), |asset| changed.contains(asset));
        }
    }

    fn relayout_all(&mut self, previous_viewport: Rect, changed: impl Fn(&str) -> bool) {
        self.drag = None;
        // Compute each rule against the new viewport, independent of instance iteration order.
        let mut ids: Vec<_> = self.instances.keys().copied().collect();
        ids.sort_unstable_by_key(|id| {
            let mut depth = 0;
            let mut current = self.window(*id).map(UiWindow::name);
            while let Some(name) = current {
                current = match self.registry.get(name).map(|entry| &entry.place) {
                    Some(Placement::Anchor(anchor)) => anchor.after.as_deref(),
                    _ => None,
                };
                depth += 1;
            }
            depth
        });
        for id in ids {
            let force = self
                .window(id)
                .and_then(UiWindow::layout_asset)
                .is_some_and(&changed);
            self.relayout(id, previous_viewport, force);
        }
        self.order_by_style();
        self.ensure_focus();
    }

    fn relayout(&mut self, id: WindowId, previous_viewport: Rect, force: bool) {
        let Some(window) = self.window(id) else { return };
        let nation = window.tree.nation().unwrap_or_default();
        let rect = self.placement_for(&window.name, nation, true);
        let asset = self.asset(&window.definition, nation);
        let replacement = (force || asset != window.layout_asset)
            .then(|| self.build_tree(&window.name, asset.as_deref(), window.is_copy, nation));
        let scale = self.scale;
        let dimensions = self.viewport;
        let viewport = viewport_rect(dimensions);
        if let Some(window) = self.window_mut(id) {
            if let Some((tree, styles)) = replacement {
                window.tree = tree;
                window.layout_styles = styles;
                window.layout_asset = asset;
            }
            let resting = window.slide.map_or(window.rect, |slide| slide.resting);
            let [saved_w, saved_h] = size(resting);
            let [authored_w, authored_h] = size(rect);
            let [viewport_w, viewport_h] = size(viewport);
            let [save_w, save_h] = window.size_saved;
            let width = if save_w {
                saved_w.min(viewport_w)
            } else {
                authored_w
            };
            let height = if save_h {
                saved_h.min(viewport_h)
            } else {
                authored_h
            };
            let rect = with_origin([0, 0, width, height], window.saved_origin(resting, rect));
            // An active group supplies its own clamp after its scaled geometry is ready.
            let rect = if window.anchor_uses_group {
                rect
            } else {
                let clamped = clamp_origin(rect, viewport);
                with_origin(rect, window.saved_origin(clamped, rect))
            };
            let mut placed = rect;
            if let (Some(slide), Some(config)) = (&mut window.slide, window.definition.slide) {
                let from = slide_axis(slide.resting, config.from);
                let span = outside(slide.resting, previous_viewport, config.from) - from;
                let fraction = if span == 0.0 {
                    0.0
                } else {
                    (slide.current - from) / span
                };
                let to = slide_axis(rect, config.from);
                slide.current = to + fraction * (outside(rect, viewport, config.from) - to);
                slide.resting = rect;
                placed = with_origin(rect, slide_origin(rect, config.from, slide.current));
            }
            window.place(placed, scale, dimensions);
            window.anchor_uses_group = false;
        }
    }

    pub fn set_capturing(&mut self, id: WindowId, capturing: bool) {
        let viewport = viewport_rect(self.viewport);
        if let Some(window) = self.window_mut(id) {
            window.capturing = capturing;
            window.update_capture(viewport);
        }
    }

    /// Keep a display-only window visible while routing input to other windows and boxes.
    pub fn add_layout_style(&mut self, id: WindowId, style: WindowStyle) {
        if let Some(window) = self.window_mut(id)
            && !window.has_style(style)
        {
            window.layout_styles.push(style);
        }
    }

    /// Discard authored root styles for a window whose behavior comes from its owner.
    pub fn clear_layout_styles(&mut self, id: WindowId) {
        if let Some(window) = self.window_mut(id) {
            window.layout_styles.clear();
        }
    }

    pub fn set_passive(&mut self, id: WindowId) {
        if let Some(window) = self.window_mut(id) {
            window.passive = true;
        }
        self.ensure_focus();
    }

    /// Pause pointer routing, preserving the hover picture, and return the previous suspension.
    pub fn suspend_pointer(&mut self, id: WindowId, suspended: bool) -> bool {
        let previous = self
            .window_mut(id)
            .is_some_and(|window| std::mem::replace(&mut window.tree.pointer_suspended, suspended));
        if suspended && self.drag.as_ref().is_some_and(|drag| drag.window == id) {
            self.drag = None;
        }
        previous
    }

    pub fn move_to(&mut self, id: WindowId, position: [i32; 2]) {
        if let Some(window) = self.window_mut(id) {
            window.slide = None;
            window.translate_to(position);
        }
    }

    /// Reapply an anchor to its live reference, for controls shown as a separate window.
    pub fn follow_anchor(&mut self, id: WindowId, reference: WindowId) {
        let Some(window) = self.window(id) else { return };
        let Some(reference) = self.window(reference) else {
            return;
        };
        let Placement::Anchor(anchor) = &window.definition.place else {
            return;
        };
        if window.position_saved == [true; 2] || anchor.after.as_deref() != Some(reference.name()) {
            return;
        }
        let resting = window.slide.map_or(window.rect, |slide| slide.resting);
        let target = place_root(
            &window.definition.place,
            resting,
            self.viewport,
            self.scale,
            Some(reference.rect),
        );
        let [left, top, _, _] = resting;
        let [x, y] = window.saved_origin(resting, target);
        let offset = [x.saturating_sub(left), y.saturating_sub(top)];
        if offset != [0; 2] {
            self.offset_window(id, offset);
        }
    }

    /// Place an anchored window using the displayed group's bounds and hit region.
    pub fn anchor_displayed_group(&mut self, id: WindowId, group: NodeId) {
        let Some(window) = self.window(id) else { return };
        let Placement::Anchor(anchor) = &window.definition.place else {
            return;
        };
        let Some(group) = window.tree.node(group).map(|node| node.rect) else {
            return;
        };
        let [width, height] = size(group);
        if width == 0 || height == 0 || (window.anchor_uses_group && window.rect == group) {
            return;
        }
        let viewport = viewport_rect(self.viewport);
        let reference = anchor.after.as_deref().map(|name| {
            self.named_window(name)
                .and_then(|id| self.window(id))
                .map_or_else(
                    || self.placement_for(name, window.tree.nation().unwrap_or_default(), true),
                    UiWindow::rect,
                )
        });
        let target = place_root(
            &window.definition.place,
            group,
            self.viewport,
            self.scale,
            reference,
        );
        let origin = window.saved_origin(window.rect, target);
        let rect = clamp_origin(with_origin(group, origin), viewport);
        if group != rect || window.rect != rect {
            let [left, top, _, _] = group;
            let [x, y, _, _] = rect;
            self.offset_window(id, [x.saturating_sub(left), y.saturating_sub(top)]);
            self.set_region(id, rect);
        }
        if let Some(window) = self.window_mut(id) {
            window.anchor_uses_group = true;
        }
    }

    /// Places a window by its show-time rule as if it were newly shown, even when it is already open
    /// (LAY-041; NQP-046, Q-1565). Centring uses the window's full layout rectangle, whatever region a
    /// behaviour narrowed or controls it moved. A rule applied only on load leaves the window where it is.
    pub fn place_as_shown(&mut self, id: WindowId) {
        let Some(window) = self.window(id) else { return };
        let rule = &window.definition.place;
        if !matches!(rule, Placement::CentreOnShow { .. }) {
            return;
        }
        let layout = window.layout_asset().and_then(|asset| self.layout(asset));
        let resting = window.slide.map_or(window.rect, |slide| slide.resting);
        let full = layout.map_or(resting, |layout| {
            LayoutScale::for_window(rule, self.scale, Some(layout.design_size), self.viewport)
                .rect(layout.root.rect)
        });
        let centre_on = layout
            .zip(window.definition.centre_on.as_deref())
            .and_then(|(layout, path)| registry::control_rect(&layout.root, path))
            .map(|rect| self.scale.rect(rect));
        let [x, y, _, _] = place_root(rule, full, self.viewport, self.scale, centre_on);
        let [left, top, _, _] = resting;
        self.offset_window(id, [x.saturating_sub(left), y.saturating_sub(top)]);
    }

    /// Translate a window and its resting position without interrupting its slide.
    pub fn offset_window(&mut self, id: WindowId, delta: [i32; 2]) {
        let Some(window) = self.window_mut(id) else { return };
        let [x, y, _, _] = window.rect;
        window.translate_to([x.saturating_add(delta[0]), y.saturating_add(delta[1])]);
        if let (Some(slide), Some(config)) = (&mut window.slide, window.definition.slide) {
            let resting = crate::placement::translate(slide.resting, delta);
            slide.current += slide_axis(resting, config.from) - slide_axis(slide.resting, config.from);
            slide.resting = resting;
        }
    }

    /// Changes the live window region without moving or re-laying out its child controls.
    pub fn set_region(&mut self, id: WindowId, rect: Rect) {
        if let Some(window) = self.window_mut(id) {
            window.rect = rect;
            if let Some(root) = window.tree.root().and_then(|root| window.tree.node_mut(root)) {
                root.rect = rect;
            }
        }
    }

    /// The window currently being moved by the pointer.
    pub fn dragged_window(&self) -> Option<WindowId> {
        self.drag
            .as_ref()
            .filter(|drag| drag.moved || !drag.explicit_handle)
            .map(|drag| drag.window)
    }

    pub fn set_window_pointer(&mut self, id: WindowId, pointer: WindowPointer) {
        if let Some(window) = self.window_mut(id) {
            window.pointer = pointer;
        }
    }

    /// Set the live move lock independently of whether the registry saves the window.
    pub fn set_locked(&mut self, id: WindowId, locked: bool) {
        if let Some(window) = self.window_mut(id) {
            window.locked = locked;
        }
        if locked && self.drag.as_ref().is_some_and(|drag| drag.window == id) {
            self.drag = None;
        }
    }

    /// Give a live dialog exclusive pointer input while it has focus.
    pub fn set_exclusive_mouse(&mut self, id: WindowId, exclusive: bool) {
        if let Some(window) = self.window_mut(id) {
            window
                .layout_styles
                .retain(|style| *style != WindowStyle::ExclusiveMouse);
            if exclusive {
                window.layout_styles.push(WindowStyle::ExclusiveMouse);
            }
        }
    }

    /// Attaches an existing window as a popup. The focused owner routes mouse and keys to it while
    /// it is shown. Rejects multiple owners and attachment cycles.
    pub fn attach_popup(&mut self, owner: WindowId, popup: Option<WindowId>) -> bool {
        if popup.is_some()
            && self
                .instances
                .iter()
                .any(|(other, window)| *other != owner && window.attached_popup == popup)
        {
            return false;
        }
        let mut current = popup;
        while let Some(id) = current {
            if id == owner {
                return false;
            }
            let Some(window) = self.window(id) else {
                return false;
            };
            current = window.attached_popup;
        }
        let Some(window) = self.window_mut(owner) else {
            return false;
        };
        window.attached_popup = popup;
        true
    }

    pub fn focus(&mut self, id: WindowId) {
        if self.window(id).is_some_and(UiWindow::can_open_focus) {
            self.set_focus(id);
        }
    }

    /// Give an interactive overlay focus even when it stays visible through other windows opening.
    pub fn focus_overlay(&mut self, id: WindowId) {
        if self.window(id).is_some_and(UiWindow::can_focus) {
            self.set_focus(id);
        }
    }

    fn set_focus(&mut self, id: WindowId) {
        self.clear_priority_entries_except(id);
        self.raise(id);
        self.focus = Some(id);
    }

    /// INP-025: Reopen the next eligible window and offer it Escape once.
    /// An ignored Escape, or a second pass, ends dispatch.
    pub(crate) fn stop_escape(&mut self) -> bool {
        if let Some(entry) = self
            .priority_entry_window()
            .filter(|id| Some(*id) != self.focused_target())
        {
            return self
                .window(entry)
                .is_some_and(|window| window.has_style(WindowStyle::IgnoresEscape));
        }
        if self.target_has_style(WindowStyle::IgnoresEscape) {
            return true;
        }
        if self.target_has_style(WindowStyle::PassesEscape) {
            self.refocus();
            return self.focus.is_none()
                || self.target_has_style(WindowStyle::IgnoresEscape)
                || self.target_has_style(WindowStyle::PassesEscape);
        }
        false
    }

    fn target_has_style(&self, style: WindowStyle) -> bool {
        [self.focused(), self.focused_target()]
            .into_iter()
            .flatten()
            .any(|id| self.window(id).is_some_and(|window| window.has_style(style)))
    }

    fn raise(&mut self, id: WindowId) {
        self.order.retain(|&other| other != id);
        self.order.insert(0, id);
        self.order_by_style();
    }

    fn click(&mut self, id: WindowId) {
        self.clear_priority_entries_except(id);
        self.raise(id);
        self.focus = self.front_focus(UiWindow::can_focus);
    }

    fn order_by_style(&mut self) {
        self.order.sort_by_key(|id| {
            !self
                .instances
                .get(id)
                .is_some_and(|window| window.has_style(WindowStyle::AlwaysOnTop))
        });
        for (&id, window) in &self.instances {
            let Some(above) = window.stacked_below else {
                continue;
            };
            let Some(from) = self.order.iter().position(|&window| window == id) else {
                continue;
            };
            if let Some(to) = self.order.iter().position(|&window| window == above)
                && from < to
            {
                self.order.remove(from);
                self.order.insert(to, id);
            }
        }
    }

    /// Keep a window behind another visible window, even when the lower window takes focus.
    pub fn stack_below(&mut self, id: WindowId, above: WindowId) {
        if id != above
            && let Some(window) = self.window_mut(id)
        {
            window.stacked_below = Some(above);
            self.order_by_style();
        }
    }

    fn front_focus(&self, eligible: impl Fn(&UiWindow) -> bool) -> Option<WindowId> {
        self.visible()
            .find_map(|(id, window)| eligible(window).then_some(id))
    }

    fn refocus(&mut self) {
        let next = self.front_focus(UiWindow::can_open_focus);
        self.focus = None;
        if let Some(id) = next {
            self.open(id, true);
        }
    }

    fn ensure_focus(&mut self) {
        if self
            .focus
            .is_some_and(|id| !self.window(id).is_some_and(UiWindow::can_focus))
        {
            self.refocus();
        }
    }

    pub fn show(&mut self, id: WindowId, silent: bool) -> bool {
        if self.window(id).is_none_or(UiWindow::showing) {
            return false;
        }
        self.open(id, silent);
        true
    }

    fn open(&mut self, id: WindowId, silent: bool) {
        let Some(window) = self.window(id) else { return };
        let hide_others = window.has_style(WindowStyle::HidesOthers);
        let keep = window.has_style(WindowStyle::KeepOnHideAll);
        let left = window.has_style(WindowStyle::DockLeft);
        let right = window.has_style(WindowStyle::DockRight);
        let raise = !window.has_style(WindowStyle::NeverFocus);
        self.hide_matching(false, |other, window| {
            other != id
                && !window.has_style(WindowStyle::KeepOnHideAll)
                && (hide_others
                    || !keep
                        && (window.has_style(WindowStyle::HidesOthers)
                            || (left && window.has_style(WindowStyle::DockLeft))
                            || (right && window.has_style(WindowStyle::DockRight))))
        });
        if self.window(id).is_some_and(|window| !window.showing()) {
            self.show_without_opening(id, silent);
        }
        if raise {
            self.raise(id);
        }
        self.focus = self.front_focus(UiWindow::can_open_focus);
    }

    /// Show at start-up or restore from hide-all without changing focus or applying opening styles.
    pub fn show_without_opening(&mut self, id: WindowId, silent: bool) -> bool {
        if self.window(id).is_none_or(UiWindow::showing) {
            return false;
        }
        self.show_instance(id, silent);
        if !self.order.contains(&id) {
            self.order.push(id);
        }
        self.order_by_style();
        true
    }

    /// Present a display-only window without applying its interactive show policies.
    pub fn show_passive(&mut self, id: WindowId) {
        self.set_passive(id);
        self.show_without_opening(id, true);
        self.raise(id);
    }

    fn show_instance(&mut self, id: WindowId, silent: bool) -> bool {
        let dimensions = self.viewport;
        let viewport = viewport_rect(dimensions);
        let scale = self.scale;
        let centre_on = self.window(id).and_then(|window| {
            let path = window.definition.centre_on.as_deref()?;
            let layout = self.layout(window.layout_asset()?)?;
            registry::control_rect(&layout.root, path).map(|rect| scale.rect(rect))
        });
        let Some(window) = self.window_mut(id) else {
            return false;
        };
        let was_sliding_out = window.slide.filter(|slide| slide.outgoing);
        let resting = was_sliding_out.map_or(window.rect, |slide| slide.resting);
        let mut target = resting;
        if matches!(window.definition.place, Placement::CentreOnShow { .. }) {
            target = place_root(&window.definition.place, resting, dimensions, scale, centre_on);
        }
        if let Some(config) = window.definition.slide {
            let current =
                was_sliding_out.map_or_else(|| outside(target, viewport, config.from), |old| old.current);
            window.slide = Some(Sliding {
                outgoing: false,
                resting: target,
                current,
            });
            window.translate_to(slide_origin(target, config.from, current));
        } else if target != window.rect {
            let [x, y, _, _] = target;
            window.translate_to([x, y]);
        }
        window.visible = true;
        window.hidden_by_hide_all = false;
        let sound = if silent { None } else { window.sound(true) };
        self.events.extend(sound);
        true
    }

    pub fn hide(&mut self, id: WindowId) -> bool {
        if let Some(window) = self.window_mut(id) {
            window.hidden_by_hide_all = false;
        }
        let hidden = self.hide_inner(id, false);
        self.ensure_focus();
        hidden
    }

    /// Hides at once, for screen teardown and settings restoration.
    pub fn hide_immediately(&mut self, id: WindowId) -> bool {
        if let Some(window) = self.window_mut(id) {
            window.hidden_by_hide_all = false;
        }
        let hidden = self.hide_inner(id, true);
        self.ensure_focus();
        hidden
    }

    /// Hide a temporary overlay before its host restores the suspended window stack.
    pub fn hide_without_refocus(&mut self, id: WindowId) {
        if self.hide_inner(id, true) && self.focus == Some(id) {
            self.focus = None;
        }
    }

    fn hide_inner(&mut self, id: WindowId, immediate: bool) -> bool {
        let Some(window) = self.window_mut(id) else {
            return false;
        };
        if !window.visible || (!immediate && !window.showing()) {
            return false;
        }
        let sound = window.accepts_input().then(|| window.sound(false)).flatten();
        let resting = window.slide.map_or(window.rect, |slide| slide.resting);
        window.tree.reset_for_hide();
        if let Some(config) = window.definition.slide.filter(|_| !immediate) {
            let current = slide_axis(window.rect, config.from);
            window.slide = Some(Sliding {
                outgoing: true,
                resting,
                current,
            });
        } else {
            window.visible = false;
            window.slide = None;
            let [x, y, _, _] = resting;
            window.translate_to([x, y]);
            self.order.retain(|&other| other != id);
        }
        if self.drag.as_ref().is_some_and(|drag| drag.window == id) {
            self.drag = None;
        }
        if self.tooltip.as_ref().is_some_and(|target| target.window == id) {
            self.tooltip = None;
        }
        self.cursor_windows.remove(&id);
        self.events.extend(sound);
        true
    }

    pub fn drop_window(&mut self, id: WindowId) -> bool {
        self.hide_immediately(id);
        let Some(window) = self.instances.remove(&id) else {
            return false;
        };
        if self.named_window(&window.name) == Some(id) {
            self.named.remove(&window.name);
        }
        for window in self.instances.values_mut() {
            if window.attached_popup == Some(id) {
                window.attached_popup = None;
            }
            if window.stacked_below == Some(id) {
                window.stacked_below = None;
            }
        }
        true
    }

    pub fn hide_all(&mut self) {
        self.hide_all_except(None, &[]);
    }

    /// Hide the entire stack immediately, preserving an already opened full-screen window.
    /// The opening policy may already have hidden some of the previous stack.
    pub fn hide_all_except(&mut self, keep: Option<WindowId>, previous: &[WindowId]) {
        for &id in &self.order {
            if Some(id) != keep
                && let Some(window) = self.instances.get_mut(&id).filter(|window| window.showing())
            {
                window.hidden_by_hide_all = true;
            }
        }
        for &id in previous {
            if Some(id) != keep
                && let Some(window) = self.window_mut(id)
            {
                window.hidden_by_hide_all = true;
            }
        }
        self.hide_matching(true, |id, _| Some(id) != keep);
        self.focus = keep.filter(|&id| self.window(id).is_some_and(UiWindow::can_focus));
    }

    pub fn player_moved(&mut self) {
        if self.hide_matching(false, |_, window| window.has_style(WindowStyle::HideOnMove)) {
            self.refocus();
        }
    }

    fn hide_matching(&mut self, immediate: bool, matches: impl Fn(WindowId, &UiWindow) -> bool) -> bool {
        let ids: Vec<_> = self
            .visible()
            .filter(|(id, window)| matches(*id, window))
            .map(|(id, _)| id)
            .collect();
        let mut hidden = false;
        for id in ids {
            hidden |= self.hide_inner(id, immediate);
        }
        hidden
    }

    /// Exports the registered instances that opted into per-character window state.
    pub fn saved_windows(&self) -> impl Iterator<Item = (&str, SavedWindow)> {
        self.named.iter().filter_map(|(name, id)| {
            let window = self.window(*id)?;
            if !window.definition.save_position {
                return None;
            }
            let rect = window.slide.map_or(window.rect, |slide| slide.resting);
            let [x, y, _, _] = rect;
            let [w, h] = size(rect);
            Some((
                name.as_str(),
                SavedWindow {
                    x,
                    y,
                    w,
                    h,
                    visible: window.showing(),
                    locked: window.locked,
                },
            ))
        })
    }

    /// Restore saved coordinates without changing the window's size, visibility or focus.
    pub fn restore_position(&mut self, id: WindowId, [saved_x, saved_y]: [Option<i32>; 2]) {
        if saved_x.is_none() && saved_y.is_none() {
            return;
        }
        let [screen_width, screen_height] = size(viewport_rect(self.viewport));
        let Some(window) = self.window_mut(id) else { return };
        let [x, y, _, _] = window.rect;
        let [width, height] = size(window.rect);
        let x = saved_x.map_or(x, |value| value.clamp(0, (screen_width - width).max(0)));
        let y = saved_y.map_or(y, |value| value.clamp(0, (screen_height - height).max(0)));
        if window.definition.save_position {
            window.position_saved[0] |= saved_x.is_some();
            window.position_saved[1] |= saved_y.is_some();
        }
        self.move_to(id, [x, y]);
    }

    /// Restores physical-pixel bounds and visibility without opening sounds, slides or hide effects.
    pub fn restore(&mut self, id: WindowId, saved: SavedWindow) -> bool {
        self.restore_fields(
            id,
            SavedWindowFields {
                x: Some(saved.x),
                y: Some(saved.y),
                w: Some(saved.w),
                h: Some(saved.h),
                visible: Some(saved.visible),
                locked: Some(saved.locked),
            },
        )
    }

    /// Restores only the supplied fields, clamping saved coordinates and dimensions.
    pub fn restore_fields(&mut self, id: WindowId, saved: SavedWindowFields) -> bool {
        let viewport = viewport_rect(self.viewport);
        let Some(window) = self.window_mut(id) else {
            return false;
        };
        if !window.definition.save_position || window.definition.template {
            return false;
        }
        let resting = window.slide.map_or(window.rect, |slide| slide.resting);
        let [left, top, _, _] = resting;
        let [old_w, old_h] = size(resting);
        let [width, height] = size(viewport);
        let w = saved.w.map_or(old_w, |w| w.clamp(0, width));
        let h = saved.h.map_or(old_h, |h| h.clamp(0, height));
        let x = saved.x.map_or(left, |x| x.clamp(0, (width - w).max(0)));
        let y = saved.y.map_or(top, |y| y.clamp(0, (height - h).max(0)));
        window.locked = saved.locked.unwrap_or(window.locked);
        window.position_saved[0] |= saved.x.is_some();
        window.position_saved[1] |= saved.y.is_some();
        window.size_saved[0] |= saved.w.is_some();
        window.size_saved[1] |= saved.h.is_some();
        let visible = saved.visible.unwrap_or_else(|| window.showing());
        if saved.visible.is_some() {
            window.hidden_by_hide_all = false;
        }
        let visibility_changed =
            saved.visible.is_some() && (visible != window.visible || window.slide.is_some());
        if visibility_changed {
            window.visible = visible;
            window.slide = None;
            window.translate_to([left, top]);
        }
        if visibility_changed && !visible {
            window.tree.reset_for_hide();
            self.cursor_windows.remove(&id);
            if self.tooltip.as_ref().is_some_and(|target| target.window == id) {
                self.tooltip = None;
            }
            self.order.retain(|&other| other != id);
        }
        let offset = [x.saturating_sub(left), y.saturating_sub(top)];
        self.offset_window(id, offset);
        if let Some(window) = self.window_mut(id)
            && [w, h] != [old_w, old_h]
        {
            let [x, y, _, _] = window.rect;
            let rect = with_origin([0, 0, w, h], [x, y]);
            window.rect = rect;
            if let Some(root) = window.tree.root().and_then(|id| window.tree.node_mut(id)) {
                root.rect = rect;
            }
            if let Some(slide) = &mut window.slide {
                slide.resting = with_origin(
                    [0, 0, w, h],
                    [left.saturating_add(offset[0]), top.saturating_add(offset[1])],
                );
            }
            window.update_capture(viewport);
        }
        if saved.visible == Some(true) {
            self.raise(id);
        }
        if (saved.locked == Some(true) || visibility_changed || offset != [0, 0])
            && self.dragged_window() == Some(id)
        {
            self.drag = None;
        }
        if self.focus == Some(id) && !self.window(id).is_some_and(UiWindow::can_focus) {
            self.focus = self.front_focus(UiWindow::can_open_focus);
        }
        true
    }

    fn popup(&self, id: WindowId) -> Option<WindowId> {
        let popup = self.window(id)?.attached_popup?;
        self.window(popup).filter(|window| window.accepts_input())?;
        Some(popup)
    }

    fn input_target(&self, mut id: WindowId) -> WindowId {
        while let Some(popup) = self.popup(id) {
            id = popup;
        }
        id
    }

    /// The focused window's attached popup receives keys when it is visible.
    pub fn focused_target(&self) -> Option<WindowId> {
        self.focus.map(|id| self.input_target(id))
    }

    /// Let chat and command entries receive keys independently of window focus.
    pub fn prioritise_entry(&mut self, id: WindowId) {
        if let Some(window) = self.window_mut(id) {
            window.priority_entry = true;
        }
    }

    pub fn priority_entry_window(&self) -> Option<WindowId> {
        self.visible().find_map(|(id, window)| {
            (window.priority_entry && window.accepts_input() && window.tree.focused_entry().is_some())
                .then_some(id)
        })
    }

    fn clear_priority_entries_except(&mut self, keep: WindowId) {
        for (&id, window) in &mut self.instances {
            if id != keep && window.priority_entry {
                window.tree.focus_entry(None);
            }
        }
    }

    pub fn keyboard_target(&self) -> Option<WindowId> {
        self.priority_entry_window().or_else(|| self.focused_target())
    }

    pub(crate) fn key(
        &mut self,
        event: &KeyboardEvent,
        platform: &mut dyn UiPlatform,
        behaviour: &mut impl UiBehaviour,
        events: &mut Vec<UiEvent>,
    ) -> bool {
        let Some(target) = self.keyboard_target() else {
            return false;
        };
        let Some(window) = self.window_mut(target) else {
            return false;
        };
        behaviour.key(&mut window.tree, event, platform, events)
    }

    pub(crate) fn wheel(
        &mut self,
        wheel: [f32; 2],
        behaviour: &mut impl UiBehaviour,
        events: &mut Vec<UiEvent>,
    ) -> bool {
        let Some(target) = self.focused_target() else {
            return false;
        };
        let Some(window) = self
            .window_mut(target)
            .filter(|window| !window.tree.pointer_suspended)
        else {
            return false;
        };
        behaviour.wheel(&mut window.tree, wheel, events);
        true
    }

    pub(crate) fn sample_cursor(&mut self, cursor: Option<CursorPosition>) -> HashSet<WindowId> {
        let current = self
            .visible()
            .filter_map(|(id, window)| {
                (window.accepts_input()
                    && !window.tree.pointer_suspended
                    && cursor.is_some_and(|point| window.claims_pointer(point)))
                .then_some(id)
            })
            .collect();
        std::mem::replace(&mut self.cursor_windows, current)
    }

    pub(crate) fn mouse(
        &mut self,
        input: &UiInput,
        previous: &HashSet<WindowId>,
        behaviour: &mut impl UiBehaviour,
        events: &mut Vec<UiEvent>,
    ) -> bool {
        self.tooltip = None;
        let exclusive = self.focus.filter(|&id| {
            self.window(id)
                .is_some_and(|window| window.has_style(WindowStyle::ExclusiveMouse))
        });
        if let Some(mut drag) = self.drag.take()
            && exclusive.is_none_or(|id| self.input_target(id) == drag.window)
        {
            let window = drag.window;
            let update_position = if input.left.release {
                drag.explicit_handle
            } else {
                input.left.held
            };
            if update_position && let Some(point) = input.cursor {
                let [x, y] = drag.origin;
                let dx = (point.x - drag.start.x).round() as i32;
                let dy = (point.y - drag.start.y).round() as i32;
                if !drag.moved && (dx != 0 || dy != 0) {
                    drag.moved = true;
                    if let Some(window) = self.window_mut(window) {
                        if let Some(control) = drag.control {
                            behaviour.cancel_pointer_capture(&mut window.tree, control);
                        }
                        if window.definition.save_position {
                            window.position_saved = [true; 2];
                        }
                    }
                }
                if drag.moved {
                    self.move_to(window, [x.saturating_add(dx), y.saturating_add(dy)]);
                }
            }
            if drag.moved || drag.control.is_none() || input.left.held {
                if input.left.held && !input.left.release {
                    self.drag = Some(drag);
                }
                return true;
            }
            if input.left.release {
                self.mouse_in_window(window, input, behaviour, events);
                return true;
            }
        }

        if let Some(id) = exclusive {
            self.mouse_in_window(self.input_target(id), input, behaviour, events);
            return true;
        }

        let ids: Vec<_> = self
            .visible()
            .filter(|(_, window)| window.accepts_input() && !window.tree.pointer_suspended)
            .map(|(id, _)| id)
            .collect();
        let mut offered = HashSet::new();
        for id in ids {
            let target = self.input_target(id);
            if (offered.insert(target) && self.mouse_in_window(target, input, behaviour, events))
                || self.cursor_windows.contains(&target)
                || (previous.contains(&target)
                    && self.window(target).is_some_and(|window| {
                        window.pointer.hit.is_none()
                            && window.pointer.pass_through.is_empty()
                            && window.pointer.drag_handles.is_none()
                    }))
            {
                return true;
            }
            if target != id && (self.cursor_windows.contains(&id) || previous.contains(&id)) {
                if input.left.press && self.cursor_windows.contains(&id) {
                    self.click(id);
                }
                return true;
            }
        }
        false
    }

    pub(crate) fn block_pointer(&mut self, input: &UiInput) {
        self.tooltip = None;
        if !input.left.held {
            self.drag = None;
        }
    }

    fn mouse_in_window(
        &mut self,
        id: WindowId,
        input: &UiInput,
        behaviour: &mut impl UiBehaviour,
        events: &mut Vec<UiEvent>,
    ) -> bool {
        if self.window(id).is_none_or(|window| window.tree.pointer_suspended) {
            return false;
        }
        let tooltip = self.tooltip_at(id, input.cursor, behaviour);
        if self.tooltip.is_none() {
            self.tooltip = tooltip;
        }
        let Some(window) = self.window_mut(id) else {
            return false;
        };
        let root = window.tree.root();
        let point = input.cursor;
        if (input.left.press || input.right.press)
            && window.pointer.hit.is_some()
            && point.is_some_and(|point| !window.hit_window(point))
        {
            return false;
        }
        let handle = point
            .filter(|_| input.left.press && !window.locked)
            .and_then(|point| {
                window
                    .pointer
                    .drag_handles
                    .as_ref()?
                    .iter()
                    .copied()
                    .find(|&node| window.hit_control(node, point))
            });
        let make_drag = |point, control| Drag {
            window: id,
            start: point,
            origin: [window.rect[0], window.rect[1]],
            control,
            explicit_handle: handle.is_some(),
            moved: false,
        };
        for node in window.tree.child_ids_front_to_back() {
            if window.tree.is_visible(node) && behaviour.mouse(&mut window.tree, node, input, events) {
                if Some(node) == handle
                    && let Some(point) = point
                {
                    self.drag = Some(make_drag(point, handle));
                }
                self.click(id);
                return true;
            }
        }
        if input.left.press
            && let Some(point) = input.cursor
        {
            if handle.is_some()
                || !window.locked
                    && window.pointer.drag_handles.is_none()
                    && root
                        .and_then(|node| window.tree.node(node)?.drag)
                        .is_some_and(|drag| contains_exclusive(drag, point))
            {
                self.drag = Some(make_drag(point, None));
                self.click(id);
                return true;
            }
            if window.claims_pointer(point) {
                window.tree.focus_entry(None);
                self.click(id);
                return true;
            }
        }
        false
    }

    fn tooltip_at(
        &self,
        window: WindowId,
        position: Option<CursorPosition>,
        behaviour: &mut impl UiBehaviour,
    ) -> Option<TooltipTarget> {
        let point = position?;
        let tree = &self.window(window)?.tree;
        if tree.pointer_suspended {
            return None;
        }
        tree.visible_nodes().rev().find_map(|(node, control)| {
            let text = behaviour.tooltip_text(tree, node, point)?;
            Some(TooltipTarget {
                window,
                node,
                text,
                colour: control.tooltip_colour,
            })
        })
    }

    pub(crate) fn tick(&mut self, dt: f64, behaviour: &mut impl UiBehaviour, events: &mut Vec<UiEvent>) {
        let viewport = viewport_rect(self.viewport);
        for id in &self.order {
            if let Some(window) = self.instances.get_mut(id) {
                tick_slide(window, viewport, dt);
                if window.visible {
                    behaviour.tick(&mut window.tree, dt, events);
                }
            }
        }
        self.order
            .retain(|id| self.instances.get(id).is_some_and(UiWindow::visible));
        self.ensure_focus();
    }
}

fn slide_axis([x, y, _, _]: Rect, edge: SlideEdge) -> f64 {
    f64::from(match edge {
        SlideEdge::Left | SlideEdge::Right => x,
        SlideEdge::Top | SlideEdge::Bottom => y,
    })
}

fn slide_origin([x, y, _, _]: Rect, edge: SlideEdge, current: f64) -> [i32; 2] {
    match edge {
        SlideEdge::Left | SlideEdge::Right => [current.round() as i32, y],
        SlideEdge::Top | SlideEdge::Bottom => [x, current.round() as i32],
    }
}

fn outside(rect: Rect, viewport: Rect, edge: SlideEdge) -> f64 {
    let [width, height] = size(rect);
    let [_, _, right, bottom] = viewport;
    f64::from(match edge {
        SlideEdge::Left => -width,
        SlideEdge::Right => right,
        SlideEdge::Top => -height,
        SlideEdge::Bottom => bottom,
    })
}

fn tick_slide(window: &mut UiWindow, viewport: Rect, dt: f64) {
    let (Some(mut slide), Some(config)) = (window.slide, window.definition.slide) else {
        return;
    };
    let target = if slide.outgoing {
        outside(slide.resting, viewport, config.from)
    } else {
        slide_axis(slide.resting, config.from)
    };
    let [width, height] = size(slide.resting);
    let span = match config.from {
        SlideEdge::Left | SlideEdge::Right => width,
        SlideEdge::Top | SlideEdge::Bottom => height,
    };
    let remaining = target - slide.current;
    let speed = if slide.outgoing {
        config.out_speed()
    } else {
        config.speed
    };
    let step = if span == 0 {
        remaining.abs()
    } else {
        (f64::from(speed) * dt * remaining.abs() / f64::from(span)).max(f64::from(config.min_step))
    };
    let arrived = remaining.abs() <= step;
    slide.current = if arrived {
        target
    } else {
        slide.current + remaining.signum() * step
    };
    window.translate_to(slide_origin(slide.resting, config.from, slide.current));
    window.slide = (!arrived).then_some(slide);
    if arrived && slide.outgoing {
        window.visible = false;
        let [x, y, _, _] = slide.resting;
        window.translate_to([x, y]);
    }
}

impl WindowManager {
    pub(crate) fn message_tree(&self, nation: u32) -> UiTree {
        let definition = self.definition(crate::message_box::WINDOW);
        let asset = self.asset(&definition, nation);
        let (mut tree, _) = self.build_tree(crate::message_box::WINDOW, asset.as_deref(), false, nation);
        self.centre_message(&mut tree);
        tree
    }

    pub(crate) fn centre_message(&self, tree: &mut UiTree) {
        let scale = LayoutScale::Uniform(self.scale);
        let Some(root) = tree.authored_root(scale) else {
            return;
        };
        let rect = place_root(
            &Placement::Centre { offset: [0, 0] },
            root,
            self.viewport,
            self.scale,
            None,
        );
        tree.place(rect, scale);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use cs_formats::layout;

    use super::*;
    use crate::input::MouseButtonState;

    fn insert_panel(windows: &mut WindowManager, asset: &str, [l, t, r, b]: Rect) {
        let layout = layout::read(
            format!(
                "format = 1\ndesign_size = [400, 200]\n[root]\nkind = 'window'\nrect = [{l}, {t}, {r}, {b}]\n\
                 [[root.children]]\nkind = 'window'\nid = 'handle'\nrect = [10, 5, 30, 15]"
            )
            .as_bytes(),
        )
        .unwrap();
        let encoded = layout::write(&layout).unwrap();
        windows.insert_layout(asset.into(), layout::read(encoded.as_bytes()).unwrap());
    }

    #[test]
    fn uis_023_tree_built_hook_sees_every_new_tree_before_behaviours() {
        let registry = registry::read(
            b"[panel]\nlayout = { 1 = 'ui/first.cslayout', 2 = 'ui/second.cslayout' }\n[copy]\nlayout = 'ui/first.cslayout'\ntemplate = true",
        )
        .unwrap();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        let mut windows = WindowManager::new(registry, [400, 200], UiScale::default())
            .unwrap()
            .with_tree_built(TreeBuilt::new(move |from, tree| {
                let handle = tree.find(["handle"]);
                if let Some(node) = handle.and_then(|id| tree.node_mut(id)) {
                    node.text = Some(String::new());
                }
                log.lock().unwrap().push((from.window.to_owned(), tree.nation()));
            }));
        insert_panel(&mut windows, "ui/first.cslayout", [0, 0, 100, 40]);
        insert_panel(&mut windows, "ui/second.cslayout", [0, 0, 120, 40]);
        let id = windows.create("panel", 1).unwrap();
        windows.instantiate("copy", 1).unwrap();
        let handle = |windows: &WindowManager| {
            let tree = &windows.window(id).unwrap().tree;
            tree.node(tree.find(["handle"]).unwrap()).unwrap().text.clone()
        };
        assert_eq!(handle(&windows).as_deref(), Some(""));
        let tree = &mut windows.window_mut(id).unwrap().tree;
        let node = tree.find(["handle"]).unwrap();
        tree.node_mut(node).unwrap().text = Some("set".into());
        assert_eq!(handle(&windows).as_deref(), Some("set"));
        // A rebuilt tree starts blank again, as a new tree would.
        windows.set_nation(id, 2);
        assert_eq!(handle(&windows).as_deref(), Some(""));
        assert_eq!(
            *seen.lock().unwrap(),
            [
                ("panel".to_owned(), Some(1)),
                ("copy".to_owned(), Some(1)),
                ("panel".to_owned(), Some(2)),
            ]
        );
    }

    #[test]
    fn uis_023_built_from_finds_layout_paths_in_ordinary_and_reversed_trees() {
        let registry = registry::read(
            b"[panel]\nlayout = 'ui/pair.cslayout'\n[copy]\nlayout = 'ui/pair.cslayout'\ntemplate = true",
        )
        .unwrap();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        let mut windows = WindowManager::new(registry, [400, 200], UiScale::default())
            .unwrap()
            .with_copy_reverses_children(true)
            .with_tree_built(TreeBuilt::new(move |from, tree| {
                let ids: Vec<_> = [&[0, 1][..], &[1], &[0, 0], &[2]]
                    .into_iter()
                    .map(|path| {
                        let layout = path
                            .iter()
                            .try_fold(from.layout, |node, &index| node.children.get(index))
                            .map(|node| node.id.clone());
                        let live = from
                            .node(tree, path)
                            .and_then(|id| tree.node(id))
                            .map(|node| node.control_id.clone());
                        (layout, live)
                    })
                    .collect();
                log.lock().unwrap().push((from.window.to_owned(), ids));
            }));
        let layout = layout::read(
            b"format = 1\ndesign_size = [400, 200]\n[root]\nkind = 'window'\nrect = [0, 0, 100, 40]\n\
              [[root.children]]\nkind = 'window'\nid = 'left'\nrect = [0, 0, 50, 40]\n\
              [[root.children.children]]\nkind = 'window'\nid = 'left_a'\nrect = [0, 0, 10, 10]\n\
              [[root.children.children]]\nkind = 'window'\nid = 'left_b'\nrect = [10, 0, 20, 10]\n\
              [[root.children]]\nkind = 'window'\nid = 'right'\nrect = [50, 0, 100, 40]\n",
        )
        .unwrap();
        windows.insert_layout("ui/pair.cslayout".into(), layout);
        windows.create("panel", 1).unwrap();
        windows.instantiate("copy", 1).unwrap();
        let some = |id: &str| Some(id.to_owned());
        let expected = vec![
            (some("left_b"), some("left_b")),
            (some("right"), some("right")),
            (some("left_a"), some("left_a")),
            (None, None),
        ];
        assert_eq!(
            *seen.lock().unwrap(),
            [
                ("panel".to_owned(), expected.clone()),
                ("copy".to_owned(), expected)
            ]
        );
    }

    #[test]
    fn sparse_saved_bounds_keep_scaled_controls_on_resize() {
        let registry = registry::read(
            b"[panel]\nlayout = 'ui/panel.cslayout'\nplace = { scaled = {} }\nsave_position = true",
        )
        .unwrap();
        let scale = UiScale::resolve(Some(2.0), 1.0);
        let mut windows = WindowManager::new(registry, [800, 600], scale).unwrap();
        insert_panel(&mut windows, "ui/panel.cslayout", [20, 30, 120, 70]);
        let id = windows.create("panel", 0).unwrap();
        assert!(windows.restore_fields(
            id,
            SavedWindowFields {
                x: Some(1_000),
                w: Some(150),
                visible: Some(true),
                ..SavedWindowFields::default()
            },
        ));
        let bounds = |windows: &WindowManager| {
            let window = windows.window(id).unwrap();
            let handle = window.tree.find(["handle"]).unwrap();
            (window.rect(), window.tree.node(handle).unwrap().rect)
        };
        assert_eq!(bounds(&windows), ([650, 90, 800, 210], [670, 105, 710, 135]));
        windows.resize([500, 200], scale);
        assert_eq!(bounds(&windows), ([350, 30, 500, 70], [362, 35, 387, 45]));
    }

    #[test]
    fn anchored_group_uses_its_nation_and_keeps_the_saved_axis() {
        let registry = registry::read(
            br#"
[reference]
layout = { 1 = 'ui/first.cslayout', 2 = 'ui/second.cslayout' }
[panel]
layout = 'ui/panel.cslayout'
place = { anchor = { edge = 'bottom-left', after = 'reference' } }
save_position = true
"#,
        )
        .unwrap();
        let mut windows = WindowManager::new(registry, [400, 200], UiScale::default()).unwrap();
        insert_panel(&mut windows, "ui/first.cslayout", [20, 30, 100, 60]);
        insert_panel(&mut windows, "ui/second.cslayout", [50, 60, 130, 110]);
        insert_panel(&mut windows, "ui/panel.cslayout", [0, 0, 100, 40]);
        let id = windows.create("panel", 2).unwrap();
        assert!(windows.restore_fields(
            id,
            SavedWindowFields {
                x: Some(90),
                ..SavedWindowFields::default()
            },
        ));
        let group = windows.window(id).unwrap().tree.find(["handle"]).unwrap();
        windows.anchor_displayed_group(id, group);
        assert_eq!(windows.window(id).unwrap().rect(), [90, 110, 110, 120]);
        assert!(windows.named_window("reference").is_none());
    }

    #[test]
    fn explicit_handle_release_saves_both_position_axes_for_resize() {
        let registry =
            registry::read(b"[panel]\nlayout = 'ui/panel.cslayout'\nplace = 'centre'\nsave_position = true")
                .unwrap();
        let scale = UiScale::default();
        let mut windows = WindowManager::new(registry, [400, 200], scale).unwrap();
        insert_panel(&mut windows, "ui/panel.cslayout", [0, 0, 100, 40]);
        let id = windows.create("panel", 0).unwrap();
        let handle = windows.window(id).unwrap().tree.find(["handle"]).unwrap();
        windows.set_window_pointer(
            id,
            WindowPointer {
                drag_handles: Some(vec![handle]),
                ..WindowPointer::default()
            },
        );
        assert!(windows.show(id, true));
        let start = UiInput {
            cursor: Some(CursorPosition { x: 170.0, y: 90.0 }),
            left: MouseButtonState {
                press: true,
                held: true,
                ..MouseButtonState::default()
            },
            ..UiInput::default()
        };
        let release = UiInput {
            cursor: Some(CursorPosition { x: 190.0, y: 90.0 }),
            left: MouseButtonState {
                release: true,
                ..MouseButtonState::default()
            },
            ..UiInput::default()
        };
        let mut events = Vec::new();
        for input in [start, release] {
            let previous = windows.cursor_windows.clone();
            assert!(windows.mouse(&input, &previous, &mut (), &mut events));
        }
        assert_eq!(windows.dragged_window(), None);
        assert_eq!(windows.window(id).unwrap().rect(), [170, 80, 270, 120]);
        windows.resize([600, 300], scale);
        assert_eq!(windows.window(id).unwrap().rect(), [170, 80, 270, 120]);
    }
}
