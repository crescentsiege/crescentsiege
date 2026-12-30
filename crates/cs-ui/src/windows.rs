//! Window lifecycle, focus and pointer routing (UIS-020 to UIS-028).

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::{Arc, Mutex},
};

use cs_formats::layout::{
    Layout, LayoutNode, Rect, TextValue, WindowStyle,
    registry::{self, Placement, SlideEdge, Window, WindowRegistry},
};

use crate::{
    UiBehaviour, UiEvent, UiPlatform,
    input::{CursorPosition, KeyboardEvent, UiInput},
    placement::{
        LayoutScale, UiScale, clamp_origin, contains_exclusive, place_root, select_layout, size, translate,
        viewport_rect, with_origin,
    },
    tree::{NodeId, UiNode, UiTree},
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
    keep_entry_focus: bool,
    hidden_by_hide_all: bool,
    restore_eligible: bool,
    slide: Option<Sliding>,
    attached_popup: Option<WindowId>,
    /// UIS-020 (Q-2059): the window this one is asked as a child of ([WindowManager::set_mouse_parent]).
    mouse_parent: Option<WindowId>,
    stacked_below: Option<WindowId>,
    /// The window this one belongs to, and when it was attached ([WindowManager::set_owner]).
    owner: Option<(WindowId, u64)>,
    /// UIS-023 (Q-2473): the window this one last opened as a child dialog of ([WindowManager::show_child]).
    dialog_owner: Option<WindowId>,
    pointer: WindowPointer,
}

/// Live pointer regions in a window's placed tree.
#[derive(Debug, Default)]
pub struct WindowPointer {
    pub hit: Option<NodeId>,
    /// HUD-031A (Q-2400): when not empty, the window's rectangle for UIS-020 is the union of these controls' that
    /// are shown, tested one by one, so a press between them is not the window's. It replaces `hit`.
    pub hits: Vec<NodeId>,
    pub popup: Option<NodeId>,
    pub entry: Option<NodeId>,
    pub pass_through: Vec<NodeId>,
    /// None leaves the layout's drag rectangle in use.
    pub drag_handles: Option<Vec<NodeId>>,
    /// HUD-108 (Q-2283): the layout's drag rectangle starts a move beside the `drag_handles` listed, on a press that
    /// is inside the window's hit rectangle and over no `pass_through` control. With `hits` (NQP-025, Q-2460) the
    /// drag rectangle also counts as the window's for UIS-020, beside the shown `hits`, so a press there that no
    /// child takes starts a drag; a press outside both is still not the window's.
    pub drag_area: bool,
}

#[derive(Debug, Clone, Copy)]
struct Sliding {
    outgoing: bool,
    resting: Rect,
    current: f64,
}

/// Whether a window has `style` (LAY-010): its registry entry's styles or its layout's own root styles.
// Q-2227
fn styled(definition: &Window, layout_styles: &[WindowStyle], style: WindowStyle) -> bool {
    definition.styles.contains(&style) || layout_styles.contains(&style)
}

/// The styles a layout's root window sets itself.
fn root_styles(layout: &Layout) -> Vec<WindowStyle> {
    match &layout.root.kind {
        cs_formats::layout::NodeKind::Window { styles } => styles.clone(),
        _ => Vec::new(),
    }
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
        styled(&self.definition, &self.layout_styles, style)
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
        if !self.pointer.hits.is_empty() {
            return self.pointer.popup.is_some_and(|id| self.hit_control(id, point))
                || self.pointer.entry.is_some_and(|id| self.hit_control(id, point))
                || self.pointer.hits.iter().any(|&id| {
                    self.tree.is_visible(id)
                        && self
                            .tree
                            .node(id)
                            .is_some_and(|node| contains_exclusive(node.rect, point))
                })
                // NQP-025 (Q-2460): with `drag_area` the layout's drag rectangle is the window's beside the `hits`.
                || self.pointer.drag_area
                    && self
                        .tree
                        .root()
                        .and_then(|root| self.tree.node(root)?.drag)
                        .is_some_and(|drag| contains_exclusive(drag, point));
        }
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

    /// UIS-020's hit test (Q-2594): whether `point` is the window's for the mouse. A window made of parts (`hits`,
    /// HUD-031A) holds it only over a shown part, never by its whole rectangle, and a shown `pass_through` control
    /// does not count. Every behaviour that asks which window is under the cursor uses this test, through
    /// [WindowManager::window_at] or, for one window, [Self::holds_cursor].
    #[must_use]
    pub fn claims_pointer(&self, point: CursorPosition) -> bool {
        self.pointer.popup.is_some_and(|id| self.hit_control(id, point))
            || self.hit_window(point) && !self.passes_through(point)
    }

    /// UIS-020 (Q-2594): whether the mouse walk would stop at this window for `point`: it takes input, its pointer is
    /// not suspended and [Self::claims_pointer] holds.
    #[must_use]
    pub fn holds_cursor(&self, point: CursorPosition) -> bool {
        self.accepts_input() && !self.tree.pointer_suspended && self.claims_pointer(point)
    }

    /// Whether `point` is over a shown `pass_through` control.
    fn passes_through(&self, point: CursorPosition) -> bool {
        self.pointer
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
    next_owned: u64,
    instances: HashMap<WindowId, UiWindow>,
    named: HashMap<String, WindowId>,
    order: Vec<WindowId>,
    focus: Option<WindowId>,
    drag: Option<Drag>,
    tooltip: Option<TooltipTarget>,
    cursor_windows: HashSet<WindowId>,
    /// The cursor [`Self::sample_cursor`] was given this frame, and the one it was given the frame before: UIS-021's
    /// group bound (Q-2045) holds a group open while either is inside it.
    sampled_cursor: Option<CursorPosition>,
    previous_cursor: Option<CursorPosition>,
    events: Vec<UiEvent>,
    /// LAY-040 (Q-2400): the windows and `to` controls already warned missing, so each is warned once.
    anchor_warnings: Mutex<BTreeSet<(String, String)>>,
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
            next_owned: 0,
            instances: HashMap::new(),
            named: HashMap::new(),
            order: Vec::new(),
            focus: None,
            drag: None,
            tooltip: None,
            cursor_windows: HashSet::new(),
            sampled_cursor: None,
            previous_cursor: None,
            events: Vec::new(),
            anchor_warnings: Mutex::new(BTreeSet::new()),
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

    /// The layout a registry entry would use for this nation at the current width, whether or not it has a window.
    #[must_use]
    pub fn registered_layout(&self, name: &str, nation: u32) -> Option<&Layout> {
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

    /// UIS-020 (Q-2594): the shown windows that hold `point`, front to back, by the mouse walk's own test
    /// ([UiWindow::holds_cursor]). The routing notes these as the windows holding the cursor each frame.
    pub fn windows_at(&self, point: CursorPosition) -> impl Iterator<Item = (WindowId, &UiWindow)> {
        self.visible()
            .filter(move |&(_, window)| window.holds_cursor(point))
    }

    /// UIS-020 (Q-2594): the front-most window under `point` that `eligible` accepts, by the mouse walk's order and
    /// hit test: a drop, a pick-up, a right press, a slot's tooltip and a press in the world all find their window
    /// here. A window made of parts holds `point` only over a shown part, so the window behind it gets the rest.
    pub fn window_at(
        &self,
        point: CursorPosition,
        mut eligible: impl FnMut(&UiWindow) -> bool,
    ) -> Option<WindowId> {
        self.windows_at(point)
            .find(|&(_, window)| eligible(window))
            .map(|(id, _)| id)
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
            keep_entry_focus: false,
            hidden_by_hide_all: false,
            restore_eligible: true,
            mouse_parent: None,
            slide: None,
            attached_popup: None,
            stacked_below: None,
            owner: None,
            dialog_owner: None,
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
            centre_halves: false,
            styles: Vec::new(),
            save_position: false,
            slide: None,
            template: false,
            close_button: None,
            form: Default::default(),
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
        let mut tree = UiTree::empty(self.scale);
        tree.nation = Some(nation);
        tree.copy_reverses_children = self.copy_reverses_children;
        let Some(layout) = asset.and_then(|asset| self.layout(asset)) else {
            return (tree, Vec::new());
        };
        tree.design_size = Some(layout.design_size);
        let styles = root_styles(layout);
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
            chain.push((current, definition));
            let Placement::Anchor(anchor) = &definition.place else {
                break;
            };
            let Some(after) = &anchor.after else {
                break;
            };
            if use_live_anchors && let Some(window) = self.named_window(after).and_then(|id| self.window(id))
            {
                reference = Some(self.live_reference(window, anchor.to.as_deref()));
                break;
            }
            current = after;
        }
        let mut previous: Option<(&str, &Window)> = None;
        for (current, definition) in chain.into_iter().rev() {
            // LAY-040 (Q-2400): `to` places against a control of the window placed just before.
            if let Some((name, placed_definition)) = previous
                && let Placement::Anchor(anchor) = &definition.place
                && let Some(path) = anchor.to.as_deref()
                && let Some(placed) = reference
            {
                reference = Some(self.placed_control(name, placed_definition, nation, placed, path));
            }
            previous = Some((current, definition));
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
                definition.centre_halves,
            ));
        }
        reference.unwrap_or([0; 4])
    }

    /// LAY-040 (Q-2400): the rectangle an anchor with `after` is placed against in the live `reference` window: the
    /// window's, or with `to` that control's in its placed tree (after any rule that moved it). A control the tree
    /// lacks falls back to the window's, warned once.
    fn live_reference(&self, reference: &UiWindow, to: Option<&str>) -> Rect {
        let Some(path) = to else {
            return reference.rect;
        };
        match reference
            .tree
            .find(path.split('/'))
            .and_then(|id| reference.tree.node(id))
        {
            Some(node) => node.rect,
            None => {
                self.warn_anchor_control(reference.name(), path);
                reference.rect
            }
        }
    }

    /// LAY-040 (Q-2400): control `path`'s rectangle in window `name`'s layout (`definition`, for `nation`) once its
    /// root is placed at `placed`; `placed` itself, warned once, when the layout lacks the control.
    fn placed_control(&self, name: &str, definition: &Window, nation: u32, placed: Rect, path: &str) -> Rect {
        let [width, _] = self.viewport;
        let control = select_layout(definition, width, nation)
            .and_then(|asset| self.layout(asset))
            .and_then(|layout| {
                let scale = LayoutScale::for_window(
                    &definition.place,
                    self.scale,
                    Some(layout.design_size),
                    self.viewport,
                );
                let rect = scale.rect(registry::control_rect(&layout.root, path)?);
                let [x, y, _, _] = scale.rect(layout.root.rect);
                let [left, top, _, _] = placed;
                Some(translate(rect, [left.saturating_sub(x), top.saturating_sub(y)]))
            });
        control.unwrap_or_else(|| {
            self.warn_anchor_control(name, path);
            placed
        })
    }

    fn warn_anchor_control(&self, window: &str, path: &str) {
        if let Ok(mut warned) = self.anchor_warnings.lock()
            && warned.insert((window.to_owned(), path.to_owned()))
        {
            tracing::warn!(
                window,
                control = path,
                "anchor control not found; placing against the window"
            );
        }
    }

    /// Every live window anchored after `reference` with a `to` control (LAY-040, Q-2400).
    #[must_use]
    pub fn anchored_to_controls_of(&self, reference: WindowId) -> Vec<WindowId> {
        let Some(name) = self.window(reference).map(UiWindow::name) else {
            return Vec::new();
        };
        let mut ids: Vec<_> = self
            .instances
            .iter()
            .filter(|(_, window)| {
                matches!(&window.definition.place, Placement::Anchor(anchor)
                    if anchor.to.is_some() && anchor.after.as_deref() == Some(name))
            })
            .map(|(&id, _)| id)
            .collect();
        ids.sort_unstable_by_key(|id| id.0);
        ids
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

    /// Lays window `id` out in a shared frame: its layout's coordinates in the design frame `design`, scaled to a
    /// frame of `frame` pixels whose top-left corner is `origin`; its controls, text and hit areas scale with it.
    /// [`Self::restore_placement`] returns it to its registry placement.
    pub fn place_in_frame(&mut self, id: WindowId, design: [u32; 2], frame: [u32; 2], origin: [i32; 2]) {
        if design.contains(&0) {
            return;
        }
        let viewport = viewport_rect(self.viewport);
        let Some(window) = self.window_mut(id) else { return };
        let scale = LayoutScale::Viewport {
            design,
            viewport: frame,
            fonts: true,
        };
        let Some(root) = window.tree.authored_root(scale) else {
            return;
        };
        let rect = translate(root, origin);
        window.slide = None;
        window.rect = rect;
        window.tree.place(rect, scale);
        window.update_capture(viewport);
    }

    /// Places window `id` again by its registry rule at the current viewport and UI scale.
    pub fn restore_placement(&mut self, id: WindowId) {
        self.relayout(id, viewport_rect(self.viewport), false);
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
            Some(self.live_reference(reference, anchor.to.as_deref())),
            window.definition.centre_halves,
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
        let Some(group) = window.tree.node(group).map(|node| node.rect) else {
            return;
        };
        if window.anchor_uses_group && window.rect == group {
            return;
        }
        let nation = window.tree.nation().unwrap_or_default();
        let Some(rect) = self.displayed_group_rect(&window.definition, nation, group, |target| {
            window.saved_origin(window.rect, target)
        }) else {
            return;
        };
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

    /// Places window `name`'s [`Self::preview_tree`], whose displayed group is `group`, as
    /// [`Self::anchor_displayed_group`] places a newly created window of it (no saved position): an anchored window
    /// sits on the group's rectangle by its anchor rule, and other windows are left as they are (ENG-160, Q-2227).
    // Q-2227
    pub fn anchor_preview_group(&self, name: &str, tree: &mut UiTree, group: NodeId) {
        let Some(definition) = self.registry.get(name) else {
            return;
        };
        let Some(group) = tree.node(group).map(|node| node.rect) else {
            return;
        };
        let nation = tree.nation().unwrap_or_default();
        let Some(rect) = self.displayed_group_rect(definition, nation, group, |[x, y, _, _]| [x, y]) else {
            return;
        };
        let [left, top, _, _] = group;
        let [x, y, _, _] = rect;
        tree.translate([x.saturating_sub(left), y.saturating_sub(top)]);
        if let Some(root) = tree.root().and_then(|root| tree.node_mut(root)) {
            root.rect = rect;
        }
    }

    /// Where an anchored window of `definition` whose displayed group has the rectangle `group` goes: the group
    /// placed by the window's anchor rule against its reference (the live window when there is one), at the origin
    /// `origin` picks from that target, clamped to the viewport. `None` when the window is not anchored or the group
    /// is empty. [`Self::anchor_displayed_group`] and [`Self::anchor_preview_group`] both place by it.
    // Q-2227
    fn displayed_group_rect(
        &self,
        definition: &Window,
        nation: u32,
        group: Rect,
        origin: impl FnOnce(Rect) -> [i32; 2],
    ) -> Option<Rect> {
        let Placement::Anchor(anchor) = &definition.place else {
            return None;
        };
        let [width, height] = size(group);
        if width == 0 || height == 0 {
            return None;
        }
        let to = anchor.to.as_deref();
        let reference = anchor.after.as_deref().map(|name| {
            match self.named_window(name).and_then(|id| self.window(id)) {
                Some(window) => self.live_reference(window, to),
                None => {
                    let placed = self.placement_for(name, nation, true);
                    match (to, self.registry.get(name)) {
                        (Some(path), Some(definition)) => {
                            self.placed_control(name, definition, nation, placed, path)
                        }
                        _ => placed,
                    }
                }
            }
        });
        let target = place_root(
            &definition.place,
            group,
            self.viewport,
            self.scale,
            reference,
            definition.centre_halves,
        );
        Some(clamp_origin(
            with_origin(group, origin(target)),
            viewport_rect(self.viewport),
        ))
    }

    /// Whether window `name`'s [`Self::preview_tree`] for `nation` has `style`, read as [`UiWindow::has_style`]
    /// reads a window: its registry entry's styles or its layout's own root styles (ENG-160, Q-2227).
    // Q-2227
    #[must_use]
    pub fn preview_has_style(&self, name: &str, nation: u32, style: WindowStyle) -> bool {
        let Some(definition) = self.registry.get(name) else {
            return false;
        };
        let layout_styles = self
            .registered_layout(name, nation)
            .map(root_styles)
            .unwrap_or_default();
        styled(definition, &layout_styles, style)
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
        let [x, y, _, _] = place_root(
            rule,
            full,
            self.viewport,
            self.scale,
            centre_on,
            window.definition.centre_halves,
        );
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
        // UIS-023 (Q-2484): focus given to a window with a shown child dialog goes to the dialog.
        let id = self.front_dialog(id);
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

    /// Whether the registry has an entry named `name`.
    #[must_use]
    pub fn registered(&self, name: &str) -> bool {
        self.registry.contains_key(name)
    }

    /// The control path the registry gives window `name` as its `close_button` (LAY-040, Q-2471).
    #[must_use]
    pub fn close_button(&self, name: &str) -> Option<&str> {
        self.registry.get(name)?.close_button.as_deref()
    }

    /// Moves the given shown windows in front of the others, the first front-most, without changing focus.
    /// `always_on_top` windows stay in front of them (UIS-022, UIS-024); windows not shown are left alone.
    pub fn bring_to_front(&mut self, ids: &[WindowId]) {
        for &id in ids.iter().rev() {
            if self.order.contains(&id) {
                self.raise(id);
            }
        }
    }

    fn raise(&mut self, id: WindowId) {
        self.order.retain(|&other| other != id);
        self.order.insert(0, id);
        self.order_by_style();
    }

    /// UIS-022: a click on an owned window raises its owner, which keeps the owned windows in front of it. A click on
    /// a window with mouse children ([Self::set_mouse_parent]), or on one of them, raises the parent and then its shown
    /// children, which stay in front of it as children of one window would. Focus goes where it would without them.
    /// UIS-023 (Q-2484): a click on a shown child dialog, or on its owner, raises the owner and so both, the dialog
    /// still directly in front ([Self::order_by_style]).
    fn click(&mut self, id: WindowId) {
        // UIS-023 (Q-2484): a click on an owner is its dialog's, so a dialog's own priority entry keeps the keyboard.
        self.clear_priority_entries_except(self.front_dialog(id));
        let top = self.dialog_root(id);
        let top = self.owner(top).unwrap_or(top);
        let parent = self
            .window(top)
            .and_then(|window| window.mouse_parent)
            .unwrap_or(top);
        self.raise(parent);
        if parent == top {
            self.focus = self.front_focus(UiWindow::can_focus);
        }
        let children: Vec<_> = self
            .order
            .iter()
            .rev()
            .copied()
            .filter(|&child| {
                self.window(child)
                    .is_some_and(|window| window.mouse_parent == Some(parent) && window.showing())
            })
            .collect();
        for child in children {
            self.raise(child);
        }
        if parent != top {
            self.focus = self.front_focus(UiWindow::can_focus);
        }
    }

    /// UIS-020 (Q-2059): asks `id` for the mouse as a child of `parent`, or of no window with `None`. While both are
    /// shown and `parent` takes input, a mouse frame in which nothing in `id` acts goes on to `parent`, and a press
    /// on `id`'s background is `parent`'s; the walk still ends there. Used for the `status` frame's pages, which in
    /// some versions are as large as the frame and cover its tab row.
    pub fn set_mouse_parent(&mut self, id: WindowId, parent: Option<WindowId>) {
        if let Some(window) = self.window_mut(id) {
            window.mouse_parent = parent.filter(|&parent| parent != id);
        }
    }

    /// The window `id` is asked as a child of, while it is shown and takes input.
    fn active_mouse_parent(&self, id: WindowId) -> Option<WindowId> {
        self.window(id)?.mouse_parent.filter(|&parent| {
            self.window(parent)
                .is_some_and(|window| window.accepts_input() && !window.tree.pointer_suspended)
        })
    }

    /// The window `id` belongs to ([Self::set_owner]).
    #[must_use]
    pub fn owner(&self, id: WindowId) -> Option<WindowId> {
        self.window(id)?.owner.map(|(owner, _)| owner)
    }

    /// Makes `id` part of `owner` (GST-055), or of no window with `None`. While both are shown, the owned windows
    /// sit directly in front of their owner, the last attached front-most, so they draw after it and are asked for
    /// the mouse before it; raising the owner keeps them there and `always_on_top` windows still go in front of
    /// both. A click on an owned window raises its owner (UIS-022), and focus passes over owned windows to the
    /// window behind them. One level only: an owner cannot itself be owned, and an owned window cannot own.
    pub fn set_owner(&mut self, id: WindowId, owner: Option<WindowId>) -> bool {
        if let Some(owner) = owner
            && (owner == id
                || self.window(owner).is_none_or(|window| window.owner.is_some())
                || self
                    .instances
                    .values()
                    .any(|window| window.owner.is_some_and(|(other, _)| other == id)))
        {
            return false;
        }
        let sequence = self.next_owned;
        let Some(window) = self.window_mut(id) else {
            return false;
        };
        window.owner = owner.map(|owner| (owner, sequence));
        self.next_owned += 1;
        self.order_by_style();
        true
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
        // GST-055: owned windows directly in front of their shown owner, in the order they were attached.
        let mut owned: Vec<_> = self
            .order
            .iter()
            .filter_map(|&id| {
                let (owner, sequence) = self.instances.get(&id)?.owner?;
                self.order.contains(&owner).then_some((sequence, id, owner))
            })
            .collect();
        owned.sort_unstable_by_key(|&(sequence, _, _)| sequence);
        self.order
            .retain(|id| !owned.iter().any(|&(_, owned, _)| owned == *id));
        for &(_, id, owner) in owned.iter().rev() {
            if let Some(at) = self.order.iter().position(|&window| window == owner) {
                self.order.insert(at, id);
            }
        }
        // UIS-023 (Q-2484): a child dialog whose owner is shown sits directly in front of its owner, and a dialog's
        // own dialogs directly in front of it, whatever their styles, so nothing raised can come between them.
        let attached: Vec<_> = self
            .order
            .iter()
            .copied()
            .filter(|id| {
                self.instances
                    .get(id)
                    .and_then(|window| window.dialog_owner)
                    .is_some_and(|owner| self.order.contains(&owner))
            })
            .collect();
        if !attached.is_empty() {
            let mut order = Vec::with_capacity(self.order.len());
            for &id in self.order.iter().filter(|id| !attached.contains(id)) {
                self.place_with_dialogs(id, &attached, &mut order);
            }
            // A cycle of owners, which `show_child` refuses, keeps its order behind the rest.
            let rest: Vec<_> = self
                .order
                .iter()
                .copied()
                .filter(|id| !order.contains(id))
                .collect();
            order.extend(rest);
            self.order = order;
        }
    }

    /// Pushes `id`'s attached child dialogs, each after its own, front to back, then `id` ([Self::order_by_style]).
    fn place_with_dialogs(&self, id: WindowId, attached: &[WindowId], order: &mut Vec<WindowId>) {
        for &dialog in attached {
            if !order.contains(&dialog)
                && self.instances.get(&dialog).and_then(|window| window.dialog_owner) == Some(id)
            {
                self.place_with_dialogs(dialog, attached, order);
            }
        }
        if !order.contains(&id) {
            order.push(id);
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
            .find_map(|(id, window)| (window.owner.is_none() && eligible(window)).then_some(id))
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
        if let Some(window) = self.window_mut(id) {
            window.dialog_owner = None;
        }
        self.open(id, silent);
        true
    }

    /// UIS-023 (Q-2473): opens `id` as a child dialog of `owner`, a window that asks something for it (a count, a
    /// price, a text, a yes or no). It opens without step (1), so it hides no window whatever the styles of either,
    /// moves in front and gets focus; a refocus that reopens it skips step (1) too, and its owner opening again
    /// does not hide it. When its owner hides, it hides too ([Self::hide] and every other hiding), answering
    /// nothing: the behaviour that opened it sees it hidden. Refused (nothing shown) when `owner` is not showing,
    /// is `id`, or is itself a child dialog of `id`. A dialog already showing is moved to `owner` and raised.
    /// `silent` leaves out its opening sound, as for [Self::show].
    ///
    /// Q-2484: while shown, it is `owner`'s attached popup. It alone gets `owner`'s mouse (UIS-021) and keys
    /// (UIS-050), it is drawn and asked directly in front of `owner` ([Self::order_by_style]), and a click on either
    /// raises both, the dialog still in front ([Self::click]); focus given to `owner` goes to it. Its first entry
    /// takes the keyboard each time it is shown, unless the caller has focused another ([Self::focus_child_entry]).
    pub fn show_child(&mut self, id: WindowId, owner: WindowId, silent: bool) -> bool {
        if id == owner
            || self.window(id).is_none()
            || self.window(owner).is_none_or(|window| !window.showing())
            || self.child_of(owner, id)
        {
            return false;
        }
        if let Some(window) = self.window_mut(id) {
            window.dialog_owner = Some(owner);
        }
        self.open(id, silent);
        self.focus_child_entry(id);
        true
    }

    /// NQP-074 (Q-2484): [Self::show_child], also before `owner` has been shown. Then `id` opens as an ordinary
    /// window (UIS-023's three steps) and is attached to `owner` as soon as `owner` shows: `owner`'s opening leaves it
    /// shown, it moves directly in front of `owner` and takes `owner`'s mouse and keys from then on. Its entry takes
    /// the keyboard from the moment it shows. Refused when `owner` is `id` or a child dialog of `id`.
    pub fn show_child_awaiting_owner(&mut self, id: WindowId, owner: WindowId, silent: bool) -> bool {
        if self.window(owner).is_some_and(UiWindow::showing) {
            return self.show_child(id, owner, silent);
        }
        if id == owner
            || self.window(id).is_none()
            || self.window(owner).is_none()
            || self.child_of(owner, id)
        {
            return false;
        }
        if let Some(window) = self.window_mut(id) {
            window.dialog_owner = None;
        }
        self.open(id, silent);
        if let Some(window) = self.window_mut(id) {
            window.dialog_owner = Some(owner);
        }
        self.focus_child_entry(id);
        true
    }

    /// UIS-023 (Q-2484): a child dialog with an entry focuses it each time it is shown, so what is typed goes into it
    /// and never to the key bindings: its first shown entry, unless one is focused already. A chat or command entry
    /// that had the keyboard loses it. A disabled entry, or one that ignores input (UIS-030, Q-2474), is passed over.
    fn focus_child_entry(&mut self, id: WindowId) {
        let Some(window) = self.window_mut(id) else {
            return;
        };
        if window.tree.focused_entry().is_none() {
            let entry = window
                .tree
                .visible_nodes()
                .find(|(_, node)| {
                    !node.disabled
                        && !node.ignores_input
                        && matches!(node.kind, cs_formats::layout::NodeKind::Entry(_))
                })
                .map(|(node, _)| node);
            window.tree.focus_entry(entry);
        }
        if window.tree.focused_entry().is_some() {
            self.clear_priority_entries_except(id);
        }
    }

    /// UIS-023 (Q-2484): the front-most shown child dialog of `owner`, its attached popup.
    fn child_dialog(&self, owner: WindowId) -> Option<WindowId> {
        self.order.iter().copied().find(|&id| {
            self.window(id)
                .is_some_and(|window| window.dialog_owner == Some(owner) && window.accepts_input())
        })
    }

    /// The window focus given to `id` goes to: `id`'s front-most child dialog that can take focus, and that one's in
    /// turn (UIS-023, Q-2484).
    fn front_dialog(&self, mut id: WindowId) -> WindowId {
        for _ in 0..self.instances.len() {
            match self
                .child_dialog(id)
                .filter(|&dialog| self.window(dialog).is_some_and(UiWindow::can_focus))
            {
                Some(dialog) => id = dialog,
                None => break,
            }
        }
        id
    }

    /// The window a click on `id` raises as one with its child dialogs: the first owner, through shown owners, of
    /// the child dialog `id` (UIS-023, Q-2484), else `id`.
    fn dialog_root(&self, mut id: WindowId) -> WindowId {
        for _ in 0..self.instances.len() {
            match self
                .dialog_owner(id)
                .filter(|&owner| self.window(owner).is_some_and(UiWindow::showing))
            {
                Some(owner) if self.window(id).is_some_and(UiWindow::showing) => id = owner,
                _ => break,
            }
        }
        id
    }

    /// The window `id` last opened as a child dialog of ([Self::show_child]); `None` after an ordinary opening.
    #[must_use]
    pub fn dialog_owner(&self, id: WindowId) -> Option<WindowId> {
        self.window(id)?.dialog_owner
    }

    /// Whether `id` is a child dialog of `owner`, directly or through other child dialogs.
    fn child_of(&self, id: WindowId, owner: WindowId) -> bool {
        let mut current = self.dialog_owner(id);
        for _ in 0..self.instances.len() {
            match current {
                Some(window) if window == owner => return true,
                Some(window) => current = self.dialog_owner(window),
                None => return false,
            }
        }
        false
    }

    /// A child dialog whose owner is showing ([Self::show_child]).
    fn open_child(&self, id: WindowId) -> bool {
        self.dialog_owner(id)
            .and_then(|owner| self.window(owner))
            .is_some_and(UiWindow::showing)
    }

    fn open(&mut self, id: WindowId, silent: bool) {
        let Some(window) = self.window(id) else { return };
        let hide_others = window.has_style(WindowStyle::HidesOthers);
        let keep = window.has_style(WindowStyle::KeepOnHideAll);
        let left = window.has_style(WindowStyle::DockLeft);
        let right = window.has_style(WindowStyle::DockRight);
        let child = self.open_child(id);
        let raise = child || !window.has_style(WindowStyle::NeverFocus);
        // UIS-023 (Q-2473): a child dialog skips step (1), and a window's own child dialogs stay open under its
        // step (1).
        if !child {
            let children: Vec<_> = self
                .instances
                .keys()
                .copied()
                .filter(|&other| self.child_of(other, id))
                .collect();
            self.hide_matching(false, |other, window| {
                other != id
                    && !window.has_style(WindowStyle::KeepOnHideAll)
                    && !children.contains(&other)
                    && (hide_others
                        || !keep
                            && (window.has_style(WindowStyle::HidesOthers)
                                || (left && window.has_style(WindowStyle::DockLeft))
                                || (right && window.has_style(WindowStyle::DockRight))))
            });
        }
        let newly_shown = self.window(id).is_some_and(|window| !window.showing());
        if newly_shown {
            self.show_without_opening(id, silent);
        }
        if raise {
            // UIS-023 (Q-2484): a child dialog moves in front with its owner, directly in front of it.
            self.raise(if child { self.dialog_root(id) } else { id });
        } else if newly_shown {
            self.place_never_focus(id);
        }
        self.focus = if child && self.window(id).is_some_and(UiWindow::can_focus) {
            Some(id)
        } else {
            self.front_focus(UiWindow::can_open_focus)
        };
    }

    /// UIS-023 (Q-2253): a `never_focus` window newly shown by an opening goes directly behind the rearmost visible
    /// window that is neither `never_focus` nor `keep_on_hide_all`, so in front of the HUD windows behind that one;
    /// with no such window it goes in front. `always_on_top` windows then move in front as usual.
    fn place_never_focus(&mut self, id: WindowId) {
        self.order.retain(|&other| other != id);
        let behind = self.order.iter().rposition(|other| {
            self.instances.get(other).is_some_and(|window| {
                !window.has_style(WindowStyle::NeverFocus) && !window.has_style(WindowStyle::KeepOnHideAll)
            })
        });
        self.order.insert(behind.map_or(0, |index| index + 1), id);
        self.order_by_style();
    }

    /// UIS-023 "Shown by the engine" (Q-1787) and "Where a `never_focus` window goes" (Q-2253): shows a window the
    /// engine shows itself rather than a behaviour opening it. It hides no window and changes no focus. A `never_focus`
    /// window that wasn't showing goes directly behind the rearmost visible window that is neither `never_focus` nor
    /// `keep_on_hide_all` (in front of the HUD windows behind that one; in front with no such window), any other in
    /// front; `always_on_top` windows stay in front. A window already showing keeps its place. `silent` only skips
    /// the `open` sound (UIS-024). Returns whether the window was shown now.
    pub fn show_by_engine(&mut self, id: WindowId, silent: bool) -> bool {
        if !self.show_without_opening(id, silent) {
            return false;
        }
        if self
            .window(id)
            .is_some_and(|window| window.has_style(WindowStyle::NeverFocus))
        {
            self.place_never_focus(id);
        } else {
            self.raise(id);
        }
        true
    }

    /// Show without changing focus or applying opening styles, behind the windows already shown (UIS-023's
    /// hide-all restore replays the previous front-to-back order with it). Start-up shows use
    /// [Self::show_silently].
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

    /// Show silently in front of the windows already shown, as start-up windows and the per-character restore do
    /// (UIS-024 silent order, Q-1778); `always_on_top` windows then move in front of it. Focus does not change.
    /// The hide-all restore replays the previous order through [Self::show_without_opening] instead.
    pub fn show_silently(&mut self, id: WindowId) -> bool {
        if !self.show_without_opening(id, true) {
            return false;
        }
        self.raise(id);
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
            let definition = &window.definition;
            target = place_root(
                &definition.place,
                resting,
                dimensions,
                scale,
                centre_on,
                definition.centre_halves,
            );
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
        if self.hide_inner(id, true)
            && self
                .focus
                .is_some_and(|focus| self.window(focus).is_none_or(|window| !window.showing()))
        {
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
        // UIS-023 (Q-2473): its child dialogs hide with it, answering nothing.
        let children: Vec<_> = self
            .instances
            .iter()
            .filter(|(_, window)| window.dialog_owner == Some(id) && window.visible)
            .map(|(&child, _)| child)
            .collect();
        for child in children {
            self.hide_inner(child, immediate);
        }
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
            if window.owner.is_some_and(|(owner, _)| owner == id) {
                window.owner = None;
            }
            if window.dialog_owner == Some(id) {
                window.dialog_owner = None;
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
        if visibility_changed && visible {
            // A window the restore shows goes in front, as a silent show does (UIS-024, Q-1778); one already
            // shown keeps its place.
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

    /// `id`'s visible attached popup ([Self::attach_popup]); a shown child dialog is its owner's attached popup, before
    /// any other (UIS-023, Q-2484).
    fn popup(&self, id: WindowId) -> Option<WindowId> {
        if let Some(dialog) = self.child_dialog(id) {
            return Some(dialog);
        }
        let popup = self.window(id)?.attached_popup?;
        self.window(popup).filter(|window| window.accepts_input())?;
        Some(popup)
    }

    fn input_target(&self, mut id: WindowId) -> WindowId {
        for _ in 0..self.instances.len() {
            match self.popup(id) {
                Some(popup) => id = popup,
                None => break,
            }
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

    /// Lets a left press on the window's background leave its entry's text focus where it is (UIS-034 gives focus
    /// on a click inside an entry; IWN-086 keeps it on a click elsewhere in an item service window).
    pub fn set_keep_entry_focus(&mut self, id: WindowId, keep: bool) {
        if let Some(window) = self.window_mut(id) {
            window.keep_entry_focus = keep;
        }
    }

    pub fn priority_entry_window(&self) -> Option<WindowId> {
        self.visible().find_map(|(id, window)| {
            (window.priority_entry && window.accepts_input() && window.tree.focused_entry().is_some())
                .then_some(id)
        })
    }

    /// UIS-050A (Q-2529): a message box's entry took the text focus, so every window's entry gives it up, a chat or
    /// command entry included. Nothing gives it back when the box closes.
    pub(crate) fn yield_entries(&mut self) {
        for window in self.instances.values_mut() {
            window.tree.focus_entry(None);
        }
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

    /// Notes the frame's cursor, once per frame before any mouse pass, and returns the windows that held the last one.
    pub(crate) fn sample_cursor(&mut self, cursor: Option<CursorPosition>) -> HashSet<WindowId> {
        self.previous_cursor = std::mem::replace(&mut self.sampled_cursor, cursor);
        // UIS-020 (Q-2594): the same walk and test every behaviour asking for the window under the cursor uses.
        let current: HashSet<WindowId> = cursor
            .map(|point| self.windows_at(point).map(|(id, _)| id).collect())
            .unwrap_or_default();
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
            let acted = offered.insert(target) && self.mouse_in_window(target, input, behaviour, events);
            let holds = self.cursor_windows.contains(&target)
                || (previous.contains(&target)
                    && self.window(target).is_some_and(|window| {
                        window.pointer.hit.is_none()
                            && window.pointer.pass_through.is_empty()
                            && window.pointer.drag_handles.is_none()
                    }));
            // UIS-020 (Q-2059): a page asked as a child of its frame passes a frame in which nothing in it acted on to
            // the frame, and the walk ends there.
            if !acted
                && holds
                && let Some(parent) = self.active_mouse_parent(target)
            {
                if offered.insert(parent) {
                    self.mouse_in_window(parent, input, behaviour, events);
                }
                return true;
            }
            if acted || holds {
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
        let cursors = [input.cursor, self.previous_cursor];
        let capture = behaviour.pointer_capture();
        // UIS-020 (Q-2059): a press on a child window's background is its parent's, asked next.
        let child = self.active_mouse_parent(id).is_some();
        let Some(window) = self.window_mut(id) else {
            return false;
        };
        let root = window.tree.root();
        let point = input.cursor;
        // HUD-031A (Q-2400): `hits` replaces `hit`, so a press outside the shown ones is not the window's either.
        if (input.left.press || input.right.press)
            && (window.pointer.hit.is_some() || !window.pointer.hits.is_empty())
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
            if window.tree.is_visible(node)
                && (Some(node) == capture || walk_reaches(&window.tree, node, cursors))
                && behaviour.mouse(&mut window.tree, node, input, events)
            {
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
            && (handle.is_some() || !child)
        {
            if handle.is_some()
                || !window.locked
                    && (window.pointer.drag_handles.is_none() || window.pointer.drag_area)
                    && !window.passes_through(point)
                    && root
                        .and_then(|node| window.tree.node(node)?.drag)
                        .is_some_and(|drag| contains_exclusive(drag, point))
            {
                self.drag = Some(make_drag(point, None));
                self.click(id);
                return true;
            }
            if window.claims_pointer(point) {
                if !window.keep_entry_focus {
                    window.tree.focus_entry(None);
                }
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
        // UIS-037 (Q-2005): hidden windows too, so a slider resized while hidden is remembered.
        for window in self.instances.values_mut() {
            crate::controls::fit_slider_tracks(&mut window.tree);
        }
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

/// UIS-021 (Q-2045): a group is a node whose children the walk asks as a container's: a child window, or a control
/// that hands the pointer to its children ([`UiNode::pointer_children`]). Composite controls (lists, trees,
/// scrollbars, entries) route the pointer to their own parts and are not groups.
fn is_group(node: &UiNode) -> bool {
    !node.children().is_empty()
        && (node.pointer_children || matches!(node.kind, cs_formats::layout::NodeKind::Window { .. }))
}

/// UIS-021 (Q-2045): whether a window's walk reaches `node`. Every group from `node` itself up to, but not including,
/// the window's root must hold one of `cursors` (this frame's and last frame's) in its hit area; otherwise neither the
/// group nor anything inside it sees the frame. The root is the window itself, which the window walk has chosen.
fn walk_reaches(tree: &UiTree, node: NodeId, cursors: [Option<CursorPosition>; 2]) -> bool {
    let root = tree.root();
    let mut current = Some(node);
    while let Some(id) = current.filter(|&id| Some(id) != root) {
        let Some(node) = tree.node(id) else {
            return false;
        };
        if is_group(node) && !cursors.into_iter().flatten().any(|point| node.hit_test(point)) {
            return false;
        }
        current = node.parent();
    }
    true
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
            false,
        );
        tree.place(rect, scale);
    }

    /// Places a message box tree: centred on the screen (UIS-051), or centred on its window (IWN-088, Q-2021). A box
    /// whose window is gone stays where it is.
    pub(crate) fn place_message(&self, tree: &mut UiTree, placement: crate::message_box::BoxPlacement) {
        match placement {
            crate::message_box::BoxPlacement::Screen => self.centre_message(tree),
            crate::message_box::BoxPlacement::Window(id) => {
                if let Some(rect) = self.message_on_window(tree, id) {
                    tree.place(rect, LayoutScale::Uniform(self.scale));
                }
            }
        }
    }

    /// Re-centres a window's own box on its window when the window has moved since (IWN-088, Q-2021).
    pub(crate) fn follow_message(&self, tree: &mut UiTree, window: WindowId) {
        let Some(rect) = self.message_on_window(tree, window) else {
            return;
        };
        if tree.root().and_then(|base| tree.node(base)).map(|node| node.rect) != Some(rect) {
            tree.place(rect, LayoutScale::Uniform(self.scale));
        }
    }

    /// The rectangle of a box tree centred on `window`'s rectangle.
    fn message_on_window(&self, tree: &UiTree, window: WindowId) -> Option<Rect> {
        let root = tree.authored_root(LayoutScale::Uniform(self.scale))?;
        let [left, top, right, bottom] = self.window(window)?.rect();
        let [width, height] = [root[2] - root[0], root[3] - root[1]];
        let x = left.saturating_add((right - left - width).div_euclid(2));
        let y = top.saturating_add((bottom - top - height).div_euclid(2));
        Some([x, y, x.saturating_add(width), y.saturating_add(height)])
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

    // LAY-040 (Q-2471): the registry's `close_button` reads back per window; none without the key or the entry.
    #[test]
    fn lay_040_q2471_close_button_reads_from_the_registry() {
        let registry = registry::read(b"[panel]\nclose_button = 'base/btn_x'\n[plain]\n").unwrap();
        let windows = WindowManager::new(registry, [400, 200], UiScale::default()).unwrap();
        assert_eq!(windows.close_button("panel"), Some("base/btn_x"));
        assert_eq!(windows.close_button("plain"), None);
        assert_eq!(windows.close_button("missing"), None);
    }

    // UIS-034, IWN-086 (Q-1893): a left press on a window's background takes its entry's text focus away, unless
    // the window keeps it.
    #[test]
    fn iwn_086_background_press_keeps_entry_focus_only_where_asked() {
        let registry = registry::read(b"[panel]\nlayout = 'ui/panel.cslayout'\nplace = 'file'").unwrap();
        let mut windows = WindowManager::new(registry, [400, 200], UiScale::default()).unwrap();
        let layout = layout::read(
            b"format = 1\ndesign_size = [400, 200]\n[root]\nkind = 'window'\nrect = [0, 0, 100, 60]\n\
              [[root.children]]\nkind = 'entry'\nid = 'edit'\nrect = [10, 10, 90, 25]\nfont = { role = 'ui', size = 10 }\n\
              [[root.children]]\nkind = 'text'\nid = 'label'\nrect = [10, 35, 90, 50]\nfont = { role = 'ui', size = 10 }",
        )
        .unwrap();
        let encoded = layout::write(&layout).unwrap();
        windows.insert_layout(
            "ui/panel.cslayout".into(),
            layout::read(encoded.as_bytes()).unwrap(),
        );
        let id = windows.create("panel", 0).unwrap();
        assert!(windows.show(id, true));
        let press = UiInput {
            cursor: Some(CursorPosition { x: 50.0, y: 42.0 }),
            left: MouseButtonState {
                press: true,
                held: true,
                ..MouseButtonState::default()
            },
            ..UiInput::default()
        };
        for keep in [false, true] {
            windows.set_keep_entry_focus(id, keep);
            let tree = &mut windows.window_mut(id).unwrap().tree;
            let entry = tree.find(["edit"]).unwrap();
            tree.focus_entry(Some(entry));
            let previous = windows.cursor_windows.clone();
            assert!(windows.mouse(&press, &previous, &mut (), &mut Vec::new()));
            let focused = windows.window(id).unwrap().tree.focused_entry();
            assert_eq!(focused, keep.then_some(entry), "keep = {keep}");
        }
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

    // ENG-160 (Q-2227): a preview tree reads its styles and is placed on its displayed group as a newly created
    // window is: `preview_has_style` counts the layout file's own root styles as `has_style` does, and
    // `anchor_preview_group` puts an anchored window's tree where `anchor_displayed_group` puts the window's.
    // Q-2227
    #[test]
    fn eng_160_q2227_a_preview_tree_is_styled_and_anchored_as_a_window_is() {
        let registry = registry::read(
            br#"
[reference]
layout = 'ui/first.cslayout'
[panel]
layout = 'ui/panel.cslayout'
place = { anchor = { edge = 'top-right', after = 'reference', offset = [-3, 4] } }
[plain]
layout = 'ui/plain.cslayout'
place = 'file'
styles = ['never_focus']
"#,
        )
        .unwrap();
        let mut windows = WindowManager::new(registry, [400, 200], UiScale::default()).unwrap();
        insert_panel(&mut windows, "ui/first.cslayout", [200, 100, 300, 160]);
        insert_panel(&mut windows, "ui/panel.cslayout", [0, 0, 100, 40]);
        let plain = layout::read(
            b"format = 1\ndesign_size = [400, 200]\n[root]\nkind = 'window'\nstyles = ['hides_others']\n\
              rect = [0, 0, 50, 50]",
        )
        .unwrap();
        windows.insert_layout("ui/plain.cslayout".into(), plain);
        for (name, style, expected) in [
            ("plain", WindowStyle::HidesOthers, true),
            ("plain", WindowStyle::NeverFocus, true),
            ("plain", WindowStyle::AlwaysOnTop, false),
            ("panel", WindowStyle::HidesOthers, false),
        ] {
            assert_eq!(
                windows.preview_has_style(name, 0, style),
                expected,
                "{name} {style:?}"
            );
            let id = windows.create(name, 0).unwrap();
            assert_eq!(
                windows.window(id).unwrap().has_style(style),
                expected,
                "{name} {style:?}"
            );
        }
        assert!(!windows.preview_has_style("missing", 0, WindowStyle::HidesOthers));

        let (_, mut preview) = windows.preview_tree("panel", 0).unwrap();
        let handle = preview.find(["handle"]).unwrap();
        let unanchored = preview.node(handle).unwrap().rect;
        windows.anchor_preview_group("panel", &mut preview, handle);
        let id = windows.named_window("panel").unwrap();
        let group = windows.window(id).unwrap().tree.find(["handle"]).unwrap();
        windows.anchor_displayed_group(id, group);
        let window = windows.window(id).unwrap();
        let placed = window.tree.node(group).unwrap().rect;
        assert_ne!(placed, unanchored, "the fixture does not move the group");
        assert_eq!(preview.node(handle).unwrap().rect, placed);
        assert_eq!(preview.node(preview.root().unwrap()).unwrap().rect, window.rect());
        assert_eq!(window.rect(), placed);
        // A window that is not anchored is left as it is.
        let (_, mut plain) = windows.preview_tree("plain", 0).unwrap();
        let before = plain.node(plain.root().unwrap()).unwrap().rect;
        let root = plain.root().unwrap();
        windows.anchor_preview_group("plain", &mut plain, root);
        assert_eq!(plain.node(root).unwrap().rect, before);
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

    // HUD-108 (Q-2283): with `drag_area` the layout's drag rectangle starts a move beside the drag handles, on a
    // press that no child takes, inside the hit control and over no `pass_through` control, and not while locked;
    // without it a handle list turns the drag rectangle off.
    #[test]
    fn hud_108_q2283_the_drag_area_moves_the_window_beside_its_handles() {
        let registry = registry::read(b"[panel]\nlayout = 'ui/panel.cslayout'\nplace = 'file'").unwrap();
        let mut windows = WindowManager::new(registry, [400, 200], UiScale::default()).unwrap();
        let layout = layout::read(
            b"format = 1\ndesign_size = [400, 200]\n[root]\nkind = 'window'\nrect = [0, 0, 100, 40]\n\
              drag = [0, 0, 100, 20]\n\
              [[root.children]]\nkind = 'window'\nid = 'handle'\nrect = [10, 25, 30, 35]\n\
              [[root.children]]\nkind = 'window'\nid = 'glass'\nrect = [40, 0, 60, 20]\n\
              [[root.children]]\nkind = 'window'\nid = 'top'\nrect = [0, 0, 100, 20]",
        )
        .unwrap();
        let encoded = layout::write(&layout).unwrap();
        windows.insert_layout(
            "ui/panel.cslayout".into(),
            layout::read(encoded.as_bytes()).unwrap(),
        );
        let id = windows.create("panel", 0).unwrap();
        assert!(windows.show(id, true));
        let tree = &windows.window(id).unwrap().tree;
        let [handle, glass, top] = ["handle", "glass", "top"].map(|name| tree.find([name]).unwrap());
        // Presses at `from` and moves 30 px right and 20 px down, returning how far the window went.
        let drag = |windows: &mut WindowManager, pointer: WindowPointer, locked: bool, from: [f64; 2]| {
            windows.move_to(id, [0, 0]);
            windows.set_window_pointer(id, pointer);
            windows.set_locked(id, locked);
            let at = |[x, y]: [f64; 2]| Some(CursorPosition { x, y });
            let button = |press, held, release| MouseButtonState {
                press,
                held,
                release,
                ..MouseButtonState::default()
            };
            let mut events = Vec::new();
            for (cursor, left) in [
                (at(from), button(true, true, false)),
                (at([from[0] + 30.0, from[1] + 20.0]), button(false, true, false)),
                (at([from[0] + 30.0, from[1] + 20.0]), button(false, false, true)),
            ] {
                let previous = windows.sample_cursor(cursor);
                let input = UiInput {
                    cursor,
                    left,
                    ..UiInput::default()
                };
                windows.mouse(&input, &previous, &mut (), &mut events);
            }
            let [x, y, _, _] = windows.window(id).unwrap().rect();
            [x, y]
        };
        let pointer = |drag_area, hit, pass_through: &[NodeId]| WindowPointer {
            hit,
            pass_through: pass_through.to_vec(),
            drag_handles: Some(vec![handle]),
            drag_area,
            ..WindowPointer::default()
        };
        let strip = [80.0, 10.0];
        assert_eq!(
            drag(&mut windows, pointer(false, None, &[]), false, strip),
            [0, 0]
        );
        assert_eq!(
            drag(&mut windows, pointer(true, None, &[]), false, strip),
            [30, 20]
        );
        assert_eq!(
            drag(&mut windows, pointer(true, None, &[]), false, [20.0, 30.0]),
            [30, 20]
        );
        assert_eq!(
            drag(&mut windows, pointer(true, None, &[]), false, [80.0, 30.0]),
            [0, 0]
        );
        assert_eq!(drag(&mut windows, pointer(true, None, &[]), true, strip), [0, 0]);
        assert_eq!(
            drag(&mut windows, pointer(true, None, &[glass]), false, [50.0, 10.0]),
            [0, 0]
        );
        assert_eq!(
            drag(&mut windows, pointer(true, None, &[glass]), false, strip),
            [30, 20]
        );
        assert_eq!(
            drag(&mut windows, pointer(true, Some(top), &[]), false, strip),
            [30, 20]
        );
        assert_eq!(
            drag(&mut windows, pointer(true, Some(handle), &[]), false, strip),
            [0, 0]
        );
        // Without handles the drag rectangle works as before, `drag_area` or not.
        let plain = WindowPointer::default();
        assert_eq!(drag(&mut windows, plain, false, strip), [30, 20]);
    }

    // UIS-020 (Q-2594), HUD-031A: `window_at` walks the windows front to back with the routing's own test. A bar made
    // of parts raised over a key bar holds a point only over a shown part: the key bar gets the gaps, a hidden part
    // and a part the pointer passes through, and nothing gets the bar's gap outside the key bar. A press on a shown
    // part is the bar's, one in a gap the key bar's, and the routing notes the same windows as holding the cursor.
    #[test]
    fn uis_020_q2594_window_at_finds_the_window_by_the_routing_walk_and_hit_test() {
        let registry = registry::read(
            b"[keys]\nlayout = 'ui/keys.cslayout'\nplace = 'file'\n\
              [bar]\nlayout = 'ui/bar.cslayout'\nplace = 'file'",
        )
        .unwrap();
        let mut windows = WindowManager::new(registry, [400, 200], UiScale::default()).unwrap();
        insert_panel(&mut windows, "ui/keys.cslayout", [0, 0, 400, 40]);
        let layout = layout::read(
            b"format = 1\ndesign_size = [400, 200]\n[root]\nkind = 'window'\nrect = [0, 0, 400, 108]\n\
              [[root.children]]\nkind = 'window'\nid = 'base'\nrect = [0, 60, 400, 108]\n\
              [[root.children]]\nkind = 'window'\nid = 'part'\nrect = [300, 0, 400, 40]\n\
              [[root.children]]\nkind = 'window'\nid = 'gone'\nrect = [100, 0, 200, 40]\n\
              [[root.children]]\nkind = 'window'\nid = 'glass'\nrect = [0, 0, 60, 40]",
        )
        .unwrap();
        let encoded = layout::write(&layout).unwrap();
        windows.insert_layout(
            "ui/bar.cslayout".into(),
            layout::read(encoded.as_bytes()).unwrap(),
        );
        let keys = windows.create("keys", 0).unwrap();
        let bar = windows.create("bar", 0).unwrap();
        assert!(windows.show(keys, true));
        assert!(windows.show(bar, true));
        let tree = &windows.window(bar).unwrap().tree;
        let [base, part, gone, glass] = ["base", "part", "gone", "glass"].map(|id| tree.find([id]).unwrap());
        windows.window_mut(bar).unwrap().tree.set_hidden(gone, true);
        windows.set_window_pointer(
            bar,
            WindowPointer {
                hits: vec![base, part, gone, glass],
                pass_through: vec![glass],
                ..WindowPointer::default()
            },
        );
        assert_eq!(
            windows.visible().map(|(id, _)| id).collect::<Vec<_>>(),
            [bar, keys]
        );
        let at = |x, y| CursorPosition { x, y };
        for (point, expected, what) in [
            (at(350.0, 20.0), Some(bar), "a shown part"),
            (at(200.0, 80.0), Some(bar), "the strip below the key bar"),
            (at(250.0, 20.0), Some(keys), "a gap"),
            (at(150.0, 20.0), Some(keys), "a hidden part"),
            (at(30.0, 20.0), Some(keys), "a part the pointer passes through"),
            (at(250.0, 50.0), None, "the bar's gap outside the key bar"),
        ] {
            assert_eq!(windows.window_at(point, |_| true), expected, "{what}");
            windows.sample_cursor(Some(point));
            let walked: HashSet<_> = windows.windows_at(point).map(|(id, _)| id).collect();
            assert_eq!(windows.cursor_windows, walked, "{what}");
            assert_eq!(walked.contains(&bar), expected == Some(bar), "{what}");
        }
        assert_eq!(
            windows.window_at(at(350.0, 20.0), |window| window.name() == "keys"),
            Some(keys),
            "a window `eligible` turns down is passed over"
        );

        let press = |windows: &mut WindowManager, point: CursorPosition| {
            let previous = windows.sample_cursor(Some(point));
            let input = UiInput {
                cursor: Some(point),
                left: MouseButtonState {
                    press: true,
                    held: true,
                    ..MouseButtonState::default()
                },
                ..UiInput::default()
            };
            let taken = windows.mouse(&input, &previous, &mut (), &mut Vec::new());
            (taken, windows.focused())
        };
        assert_eq!(
            press(&mut windows, at(350.0, 20.0)),
            (true, Some(bar)),
            "the part takes its press"
        );
        assert_eq!(
            press(&mut windows, at(250.0, 20.0)),
            (true, Some(keys)),
            "the gap's press is the key bar's"
        );
    }

    // NQP-025 (Q-2460): with `hits` and `drag_area` the layout's drag rectangle is the window's beside the shown hits,
    // so a press there starts a drag; a press outside both is not the window's. Without `drag_area` `hits` alone holds.
    #[test]
    fn nqp_025_q2460_hits_with_the_drag_area_take_the_drag_rectangle() {
        let registry = registry::read(b"[panel]\nlayout = 'ui/panel.cslayout'\nplace = 'file'").unwrap();
        let mut windows = WindowManager::new(registry, [400, 200], UiScale::default()).unwrap();
        let layout = layout::read(
            b"format = 1\ndesign_size = [400, 200]\n[root]\nkind = 'window'\nrect = [0, 0, 100, 40]\n\
              drag = [0, 0, 100, 20]\n\
              [[root.children]]\nkind = 'window'\nid = 'button'\nrect = [10, 25, 30, 35]",
        )
        .unwrap();
        let encoded = layout::write(&layout).unwrap();
        windows.insert_layout(
            "ui/panel.cslayout".into(),
            layout::read(encoded.as_bytes()).unwrap(),
        );
        let id = windows.create("panel", 0).unwrap();
        assert!(windows.show(id, true));
        let button = windows.window(id).unwrap().tree.find(["button"]).unwrap();
        // Presses at `from` and moves 30 px right and 20 px down: whether the press was the window's, and how far the
        // window went.
        let drag = |windows: &mut WindowManager, drag_area: bool, from: [f64; 2]| {
            windows.move_to(id, [0, 0]);
            windows.set_window_pointer(
                id,
                WindowPointer {
                    hits: vec![button],
                    drag_area,
                    ..WindowPointer::default()
                },
            );
            let at = |[x, y]: [f64; 2]| Some(CursorPosition { x, y });
            let state = |press, held, release| MouseButtonState {
                press,
                held,
                release,
                ..MouseButtonState::default()
            };
            let mut events = Vec::new();
            let mut taken = Vec::new();
            for (cursor, left) in [
                (at(from), state(false, false, false)),
                (at(from), state(true, true, false)),
                (at([from[0] + 30.0, from[1] + 20.0]), state(false, true, false)),
                (at([from[0] + 30.0, from[1] + 20.0]), state(false, false, true)),
            ] {
                let previous = windows.sample_cursor(cursor);
                let input = UiInput {
                    cursor,
                    left,
                    ..UiInput::default()
                };
                taken.push(windows.mouse(&input, &previous, &mut (), &mut events));
            }
            let [x, y, _, _] = windows.window(id).unwrap().rect();
            (taken[1], [x, y])
        };
        let strip = [80.0, 10.0];
        assert_eq!(drag(&mut windows, true, strip), (true, [30, 20]));
        assert_eq!(
            drag(&mut windows, true, [80.0, 30.0]),
            (false, [0, 0]),
            "outside the hits and the drag rectangle the press falls through"
        );
        assert_eq!(
            drag(&mut windows, true, [20.0, 30.0]),
            (true, [0, 0]),
            "the hit takes its press"
        );
        assert_eq!(
            drag(&mut windows, false, strip),
            (false, [0, 0]),
            "without `drag_area` the drag rectangle is not the window's"
        );
        windows.window_mut(id).unwrap().tree.set_hidden(button, true);
        assert_eq!(
            drag(&mut windows, true, strip),
            (true, [30, 20]),
            "the drag rectangle holds with every hit hidden"
        );
        assert_eq!(drag(&mut windows, true, [20.0, 30.0]), (false, [0, 0]));
    }

    fn front_to_back(windows: &WindowManager) -> Vec<&str> {
        windows.visible().map(|(_, window)| window.name()).collect()
    }

    fn silent_stack() -> WindowManager {
        let registry = registry::read(
            b"[top]\nlayout = 'ui/top.cslayout'\nstyles = ['always_on_top', 'never_focus']\n\
              [a]\nlayout = 'ui/a.cslayout'\nsave_position = true\n\
              [b]\nlayout = 'ui/b.cslayout'\nsave_position = true\n\
              [c]\nlayout = 'ui/c.cslayout'\nsave_position = true",
        )
        .unwrap();
        let mut windows = WindowManager::new(registry, [400, 200], UiScale::default()).unwrap();
        // Each window overlaps the next; a's left part is uncovered.
        for (asset, rect) in [
            ("ui/top.cslayout", [250, 100, 350, 140]),
            ("ui/a.cslayout", [0, 50, 100, 90]),
            ("ui/b.cslayout", [50, 50, 150, 90]),
            ("ui/c.cslayout", [100, 50, 200, 90]),
        ] {
            insert_panel(&mut windows, asset, rect);
        }
        for name in ["top", "a", "b", "c"] {
            windows.create(name, 0).unwrap();
        }
        windows
    }

    // UIS-024 (Q-1778): each silent show goes in front of the windows already shown; an always_on_top window shown
    // first stays in front; focus does not move, and a click (UIS-022) still raises a window afterwards.
    #[test]
    fn uis_024_silent_shows_stack_each_in_front_and_clicks_still_raise() {
        let mut windows = silent_stack();
        for name in ["top", "a", "b", "c"] {
            let id = windows.named_window(name).unwrap();
            assert!(windows.show_silently(id));
            assert!(!windows.show_silently(id), "{name} is already shown");
        }
        assert_eq!(front_to_back(&windows), ["top", "c", "b", "a"]);
        assert_eq!(windows.focused(), None);
        let press = UiInput {
            cursor: Some(CursorPosition { x: 20.0, y: 70.0 }),
            left: MouseButtonState {
                press: true,
                held: true,
                ..MouseButtonState::default()
            },
            ..UiInput::default()
        };
        let previous = windows.cursor_windows.clone();
        assert!(windows.mouse(&press, &previous, &mut (), &mut Vec::new()));
        assert_eq!(front_to_back(&windows), ["top", "a", "c", "b"]);
        assert_eq!(windows.focused(), windows.named_window("a"));
    }

    // UIS-026 (Q-1778): a window the per-character restore shows goes in front, as a silent show; a restored row
    // for a window already shown leaves its place.
    #[test]
    fn uis_026_restore_raises_only_the_windows_it_shows() {
        let mut windows = silent_stack();
        let [a, b, c] = ["a", "b", "c"].map(|name| windows.named_window(name).unwrap());
        assert!(windows.show_silently(a));
        assert!(windows.show_silently(b));
        let shown = SavedWindowFields {
            visible: Some(true),
            ..SavedWindowFields::default()
        };
        assert!(windows.restore_fields(a, shown));
        assert_eq!(front_to_back(&windows), ["b", "a"]);
        assert!(windows.restore_fields(c, shown));
        assert_eq!(front_to_back(&windows), ["c", "b", "a"]);
    }

    fn hud_stack() -> WindowManager {
        let registry = registry::read(
            b"[hp_bar]\nlayout = 'ui/hp.cslayout'\nstyles = ['never_focus', 'keep_on_hide_all']\n\
              [chat]\nlayout = 'ui/chat.cslayout'\nstyles = ['keep_on_hide_all']\n\
              [minimap]\nlayout = 'ui/minimap.cslayout'\nstyles = ['never_focus', 'keep_on_hide_all']\n\
              [top]\nlayout = 'ui/top.cslayout'\nstyles = ['always_on_top', 'never_focus']\n\
              [inventory]\nlayout = 'ui/inventory.cslayout'",
        )
        .unwrap();
        let mut windows = WindowManager::new(registry, [400, 200], UiScale::default()).unwrap();
        for (asset, rect) in [
            ("ui/hp.cslayout", [0, 0, 120, 40]),
            ("ui/chat.cslayout", [0, 150, 120, 200]),
            ("ui/minimap.cslayout", [0, 30, 100, 130]),
            ("ui/top.cslayout", [250, 100, 350, 140]),
            ("ui/inventory.cslayout", [0, 20, 200, 180]),
        ] {
            insert_panel(&mut windows, asset, rect);
        }
        for name in ["hp_bar", "chat", "minimap", "top", "inventory"] {
            windows.create(name, 0).unwrap();
        }
        for name in ["hp_bar", "chat", "top"] {
            let id = windows.named_window(name).unwrap();
            assert!(windows.show_silently(id));
        }
        windows
    }

    // UIS-023 (Q-2253): with only HUD windows shown, an opened `never_focus` window goes in front of them (the
    // minimap over the HP bar), behind `always_on_top` windows, and takes no focus.
    #[test]
    fn uis_023_q_2253_never_focus_opens_over_the_hud() {
        let mut windows = hud_stack();
        assert_eq!(front_to_back(&windows), ["top", "chat", "hp_bar"]);
        let minimap = windows.named_window("minimap").unwrap();
        assert!(windows.show(minimap, false));
        assert_eq!(front_to_back(&windows), ["top", "minimap", "chat", "hp_bar"]);
        assert_eq!(windows.focused(), None);
    }

    // UIS-023 (Q-2253): with an ordinary window open, an opened `never_focus` window goes directly behind the
    // rearmost such window (the minimap under the inventory, still over the HP bar); focus stays on the inventory.
    // Already showing, it keeps its place.
    #[test]
    fn uis_023_q_2253_never_focus_opens_under_an_open_window() {
        let mut windows = hud_stack();
        let [inventory, minimap, hp_bar] =
            ["inventory", "minimap", "hp_bar"].map(|name| windows.named_window(name).unwrap());
        assert!(windows.show(inventory, false));
        assert_eq!(front_to_back(&windows), ["top", "inventory", "chat", "hp_bar"]);
        assert!(windows.show(minimap, false));
        assert_eq!(
            front_to_back(&windows),
            ["top", "inventory", "minimap", "chat", "hp_bar"]
        );
        assert_eq!(windows.focused(), Some(inventory));
        windows.open(hp_bar, false);
        assert_eq!(
            front_to_back(&windows),
            ["top", "inventory", "minimap", "chat", "hp_bar"]
        );
    }

    // UIS-023 (Q-2253, Q-1787): a `never_focus` window the engine shows goes over the `keep_on_hide_all` HUD windows
    // and directly under the rearmost open ordinary window, `always_on_top` windows staying in front; with no ordinary
    // window it goes in front of the HUD. It hides nothing (not even a `hides_others` window, which an opening of a
    // window that isn't `keep_on_hide_all` would hide), changes no focus, and one already showing keeps its place.
    #[test]
    fn uis_023_q_2253_an_engine_shown_never_focus_window_goes_under_the_open_window_and_over_the_hud() {
        let registry = registry::read(
            b"[hp_bar]\nlayout = 'ui/hp.cslayout'\nstyles = ['never_focus', 'keep_on_hide_all']\n\
              [chat]\nlayout = 'ui/chat.cslayout'\nstyles = ['keep_on_hide_all']\n\
              [top]\nlayout = 'ui/top.cslayout'\nstyles = ['always_on_top', 'never_focus', 'keep_on_hide_all']\n\
              [inventory]\nlayout = 'ui/inventory.cslayout'\nstyles = ['hides_others']\n\
              [sign]\nlayout = 'ui/sign.cslayout'\nstyles = ['never_focus']",
        )
        .unwrap();
        let mut windows = WindowManager::new(registry, [400, 200], UiScale::default()).unwrap();
        for (asset, rect) in [
            ("ui/hp.cslayout", [0, 0, 120, 40]),
            ("ui/chat.cslayout", [0, 150, 120, 200]),
            ("ui/top.cslayout", [250, 100, 350, 140]),
            ("ui/inventory.cslayout", [0, 20, 200, 180]),
            ("ui/sign.cslayout", [40, 60, 140, 80]),
        ] {
            insert_panel(&mut windows, asset, rect);
        }
        let [hp_bar, chat, top, inventory, sign] =
            ["hp_bar", "chat", "top", "inventory", "sign"].map(|name| windows.create(name, 0).unwrap());
        for id in [hp_bar, chat, top] {
            assert!(windows.show_silently(id));
        }
        assert!(windows.show(inventory, false));
        assert_eq!(windows.focused(), Some(inventory));
        assert_eq!(front_to_back(&windows), ["top", "inventory", "chat", "hp_bar"]);

        assert!(windows.show_by_engine(sign, true));
        assert_eq!(
            front_to_back(&windows),
            ["top", "inventory", "sign", "chat", "hp_bar"]
        );
        assert_eq!(windows.focused(), Some(inventory));
        // Already showing: it keeps its place, even after the open window is raised again.
        windows.raise(inventory);
        assert!(!windows.show_by_engine(sign, true));
        assert_eq!(
            front_to_back(&windows),
            ["top", "inventory", "sign", "chat", "hp_bar"]
        );

        // With no ordinary window open it goes in front of the HUD, still behind `always_on_top`.
        windows.hide(inventory);
        windows.hide(sign);
        let focus = windows.focused();
        assert!(windows.show_by_engine(sign, true));
        assert_eq!(front_to_back(&windows), ["top", "sign", "chat", "hp_bar"]);
        assert_eq!(windows.focused(), focus);
    }

    // REF-020A (Q-1794): the listed shown windows go in front of the others in the given order, focus unchanged;
    // `always_on_top` windows stay in front of them (UIS-022, UIS-024), and windows not shown are left alone.
    #[test]
    fn bring_to_front_orders_the_listed_windows_and_keeps_focus() {
        let mut windows = silent_stack();
        let [top, a, b, c] = ["top", "a", "b", "c"].map(|name| windows.named_window(name).unwrap());
        for id in [a, b, c] {
            assert!(windows.show_silently(id));
        }
        windows.focus(c);
        assert_eq!(front_to_back(&windows), ["c", "b", "a"]);
        windows.bring_to_front(&[a, b]);
        assert_eq!(front_to_back(&windows), ["a", "b", "c"]);
        assert_eq!(windows.focused(), Some(c));
        // `top` is not shown: nothing changes for it.
        windows.bring_to_front(&[top, b]);
        assert_eq!(front_to_back(&windows), ["b", "a", "c"]);
        assert!(windows.show_silently(top));
        windows.bring_to_front(&[c, top, a]);
        assert_eq!(front_to_back(&windows), ["top", "c", "a", "b"]);
        assert_eq!(windows.focused(), Some(c));
        assert!(windows.registered("a") && !windows.registered("missing"));
    }

    fn dialog_stack() -> WindowManager {
        let registry = registry::read(
            b"[hp_bar]\nlayout = 'ui/hp.cslayout'\nstyles = ['never_focus', 'keep_on_hide_all']\n\
              [top]\nlayout = 'ui/top.cslayout'\nstyles = ['always_on_top', 'never_focus', 'keep_on_hide_all']\n\
              [setup]\nlayout = 'ui/setup.cslayout'\nstyles = ['hides_others']\n\
              [other]\nlayout = 'ui/other.cslayout'\nstyles = ['hides_others']\n\
              [plain]\nlayout = 'ui/plain.cslayout'\n\
              [count]\nlayout = 'ui/count.cslayout'\n\
              [price]\nlayout = 'ui/price.cslayout'\nstyles = ['hides_others']",
        )
        .unwrap();
        let mut windows = WindowManager::new(registry, [400, 200], UiScale::default()).unwrap();
        for (asset, rect) in [
            ("ui/hp.cslayout", [0, 0, 120, 40]),
            ("ui/top.cslayout", [250, 100, 350, 140]),
            ("ui/setup.cslayout", [0, 20, 200, 180]),
            ("ui/other.cslayout", [200, 20, 380, 180]),
            ("ui/plain.cslayout", [100, 20, 300, 180]),
            ("ui/count.cslayout", [50, 50, 150, 100]),
            ("ui/price.cslayout", [60, 60, 160, 110]),
        ] {
            insert_panel(&mut windows, asset, rect);
        }
        for name in ["hp_bar", "top", "setup", "other", "plain", "count", "price"] {
            windows.create(name, 0).unwrap();
        }
        for name in ["hp_bar", "top"] {
            let id = windows.named_window(name).unwrap();
            assert!(windows.show_silently(id));
        }
        windows
    }

    // UIS-023 (Q-2473): a child dialog opens without step (1): it hides no window whatever the styles of either (a
    // `hides_others` owner, a `hides_others` dialog), moves in front of its owner and gets focus. A refocus that
    // reopens it, and its owner opening again, keep both shown. An ordinary `hides_others` opening still hides
    // the others, the dialogs included.
    #[test]
    fn uis_023_q_2473_a_child_dialog_hides_no_window_and_takes_focus() {
        let mut windows = dialog_stack();
        let [setup, other, plain, count, price] =
            ["setup", "other", "plain", "count", "price"].map(|name| windows.named_window(name).unwrap());
        assert!(windows.show(setup, false));
        assert_eq!(front_to_back(&windows), ["top", "setup", "hp_bar"]);
        assert!(windows.show_child(count, setup, false));
        assert_eq!(front_to_back(&windows), ["top", "count", "setup", "hp_bar"]);
        assert_eq!(windows.focused(), Some(count));
        assert_eq!(windows.dialog_owner(count), Some(setup));
        // A refocus reopens the dialog by the opening steps, still without step (1).
        windows.refocus();
        assert_eq!(front_to_back(&windows), ["top", "count", "setup", "hp_bar"]);
        assert_eq!(windows.focused(), Some(count));
        // The owner opening again keeps its own dialog, which stays in front of it with focus (Q-2484).
        windows.open(setup, true);
        assert!(windows.window(count).unwrap().visible());
        assert_eq!(front_to_back(&windows), ["top", "count", "setup", "hp_bar"]);
        assert_eq!(windows.focused(), Some(count));
        windows.open(count, true);
        assert!(windows.hide(count));
        assert_eq!(windows.focused(), Some(setup));
        // A `hides_others` dialog over the owner hides nothing either.
        assert!(windows.show_child(price, setup, false));
        assert_eq!(front_to_back(&windows), ["top", "price", "setup", "hp_bar"]);
        assert_eq!(windows.focused(), Some(price));
        assert!(windows.hide(price));
        // No owner that is not shown, no owner of itself, no cycle.
        assert!(!windows.show_child(count, plain, false));
        assert!(!windows.show_child(setup, setup, false));
        assert!(!windows.window(count).unwrap().visible());
        assert!(windows.show_child(count, setup, false));
        assert!(!windows.show_child(setup, count, false));
        // UIS-023 step (1) as before: an ordinary `hides_others` window hides every other window, the owner and
        // its dialog with it; an ordinary window hides the `hides_others` one.
        assert!(windows.show(other, false));
        assert_eq!(front_to_back(&windows), ["top", "other", "hp_bar"]);
        assert_eq!(windows.focused(), Some(other));
        assert!(windows.show(plain, false));
        assert_eq!(front_to_back(&windows), ["top", "plain", "hp_bar"]);
        // A window opened ordinarily is no longer a child dialog.
        assert!(windows.show(count, false));
        assert_eq!(windows.dialog_owner(count), None);
    }

    // UIS-023 (Q-2473): when its owner hides, by its close, by another window's step (1), by movement or by an
    // immediate hide, a child dialog hides too and focus goes on as for any hide; a dialog hidden on its own
    // leaves the owner open.
    #[test]
    fn uis_023_q_2473_a_child_dialog_hides_with_its_owner() {
        let mut windows = dialog_stack();
        let [setup, other, plain, count, price] =
            ["setup", "other", "plain", "count", "price"].map(|name| windows.named_window(name).unwrap());
        let shown = |windows: &WindowManager, id| windows.window(id).unwrap().visible();
        assert!(windows.show(setup, false));
        assert!(windows.show_child(count, setup, false));
        assert!(windows.hide(setup));
        assert!(!shown(&windows, count));
        assert_eq!(windows.focused(), None);
        // Another window's step (1).
        assert!(windows.show(setup, false));
        assert!(windows.show_child(count, setup, false));
        assert!(windows.show(plain, false));
        assert!(!shown(&windows, setup) && !shown(&windows, count));
        assert_eq!(windows.focused(), Some(plain));
        assert!(windows.hide(plain));
        // A dialog of a dialog hides with the first owner; an immediate hide is the same.
        assert!(windows.show(setup, false));
        assert!(windows.show_child(count, setup, false));
        assert!(windows.show_child(price, count, false));
        assert!(windows.hide_immediately(setup));
        assert!(!shown(&windows, count) && !shown(&windows, price));
        // Movement hides a `hide_on_move` owner, and its dialog with it.
        assert!(windows.show(other, false));
        windows.add_layout_style(other, WindowStyle::HideOnMove);
        assert!(windows.show_child(count, other, false));
        windows.player_moved();
        assert!(!shown(&windows, other) && !shown(&windows, count));
        // The dialog's own close leaves its owner open and focused.
        assert!(windows.show(setup, false));
        assert!(windows.show_child(count, setup, false));
        assert!(windows.hide(count));
        assert!(shown(&windows, setup));
        assert_eq!(windows.focused(), Some(setup));
    }

    /// Records the controls that acted: a left press inside a button or an entry.
    #[derive(Default)]
    struct Pressed(Vec<NodeId>);

    impl UiBehaviour for Pressed {
        fn mouse(&mut self, tree: &mut UiTree, id: NodeId, input: &UiInput, _: &mut Vec<UiEvent>) -> bool {
            let acted = tree.node(id).is_some_and(|node| {
                matches!(
                    node.kind,
                    cs_formats::layout::NodeKind::Button { .. } | cs_formats::layout::NodeKind::Entry(_)
                ) && input.left.press
                    && input
                        .cursor
                        .is_some_and(|point| contains_exclusive(node.rect, point))
            });
            if acted {
                self.0.push(id);
            }
            acted
        }
    }

    fn press(windows: &mut WindowManager, behaviour: &mut Pressed, [x, y]: [i32; 2]) -> bool {
        let cursor = Some(CursorPosition {
            x: f64::from(x),
            y: f64::from(y),
        });
        // The cursor arrives in a frame of its own, as it does on screen, so the window it left has its last frame.
        let previous = windows.sample_cursor(cursor);
        let hover = UiInput {
            cursor,
            ..UiInput::default()
        };
        windows.mouse(&hover, &previous, behaviour, &mut Vec::new());
        let previous = windows.sample_cursor(cursor);
        let input = UiInput {
            cursor,
            left: MouseButtonState {
                press: true,
                held: true,
                ..MouseButtonState::default()
            },
            ..UiInput::default()
        };
        let used = windows.mouse(&input, &previous, behaviour, &mut Vec::new());
        let previous = windows.sample_cursor(cursor);
        let release = UiInput {
            cursor,
            left: MouseButtonState {
                release: true,
                ..MouseButtonState::default()
            },
            ..UiInput::default()
        };
        windows.mouse(&release, &previous, behaviour, &mut Vec::new());
        used
    }

    /// An owner with a close button at its top right and a button at its bottom left, a dialog with an entry and a
    /// Cancel over the owner's middle, another window over the owner's right part, an `always_on_top` strip and a
    /// chat line.
    fn popup_stack(dialog_styles: &str) -> WindowManager {
        let registry = registry::read(
            format!(
                "[owner]\nlayout = 'ui/owner.cslayout'\nstyles = ['hides_others']\n\
                 [dialog]\nlayout = 'ui/dialog.cslayout'\nstyles = [{dialog_styles}]\n\
                 [inner]\nlayout = 'ui/inner.cslayout'\n\
                 [other]\nlayout = 'ui/other.cslayout'\nstyles = ['keep_on_hide_all']\n\
                 [top]\nlayout = 'ui/top.cslayout'\nstyles = ['always_on_top', 'never_focus', 'keep_on_hide_all']\n\
                 [chat]\nlayout = 'ui/chat.cslayout'\nstyles = ['keep_on_hide_all']"
            )
            .as_bytes(),
        )
        .unwrap();
        let mut windows = WindowManager::new(registry, [400, 200], UiScale::default()).unwrap();
        let entry = |id: &str, rect: &str| {
            format!(
                "[[root.children]]\nkind = 'entry'\nid = '{id}'\nrect = {rect}\nfont = {{ role = 'ui', size = 10 }}\n"
            )
        };
        let button = |id: &str, rect: &str| {
            format!("[[root.children]]\nkind = 'button'\nid = '{id}'\nrect = {rect}\n")
        };
        for (asset, rect, children) in [
            (
                "ui/owner.cslayout",
                "[0, 0, 200, 160]",
                button("close", "[180, 0, 200, 20]") + &button("act", "[10, 130, 60, 150]"),
            ),
            (
                "ui/dialog.cslayout",
                "[50, 40, 150, 110]",
                entry("edit", "[10, 10, 90, 25]") + &button("cancel", "[10, 40, 50, 60]"),
            ),
            (
                "ui/inner.cslayout",
                "[60, 50, 120, 90]",
                button("ok", "[5, 5, 30, 20]"),
            ),
            (
                "ui/other.cslayout",
                "[150, 20, 350, 160]",
                button("go", "[150, 100, 190, 120]"),
            ),
            ("ui/top.cslayout", "[300, 0, 400, 15]", String::new()),
            (
                "ui/chat.cslayout",
                "[0, 170, 200, 200]",
                entry("line", "[0, 0, 200, 30]"),
            ),
        ] {
            let layout = layout::read(
                format!(
                    "format = 1\ndesign_size = [400, 200]\n[root]\nkind = 'window'\nrect = {rect}\n{children}"
                )
                .as_bytes(),
            )
            .unwrap();
            let encoded = layout::write(&layout).unwrap();
            windows.insert_layout(asset.into(), layout::read(encoded.as_bytes()).unwrap());
        }
        for name in ["owner", "dialog", "inner", "other", "top", "chat"] {
            windows.create(name, 0).unwrap();
        }
        for name in ["chat", "top"] {
            let id = windows.named_window(name).unwrap();
            assert!(windows.show_silently(id));
        }
        let chat = windows.named_window("chat").unwrap();
        windows.prioritise_entry(chat);
        windows
    }

    fn control(windows: &WindowManager, window: WindowId, name: &str) -> NodeId {
        windows.window(window).unwrap().tree.find([name]).unwrap()
    }

    // UIS-023 (Q-2484), UIS-021, UIS-050: a shown child dialog is its owner's attached popup. It takes the
    // keyboard with its entry focused, even from a chat line that had it; focus given to the owner goes to it; a
    // press on the owner, its close button included, reaches no control of the owner and raises both, the dialog
    // directly in front; its own Cancel acts. Once it hides, the owner's controls act again.
    #[test]
    fn uis_023_q_2484_a_child_dialog_alone_gets_its_owners_mouse_and_keys() {
        let mut windows = popup_stack("");
        let [owner, dialog, other, chat] =
            ["owner", "dialog", "other", "chat"].map(|name| windows.named_window(name).unwrap());
        let line = control(&windows, chat, "line");
        windows.window_mut(chat).unwrap().tree.focus_entry(Some(line));
        assert_eq!(windows.keyboard_target(), Some(chat));
        assert!(windows.show(other, false));
        assert!(windows.show(owner, false));
        assert!(windows.show_child(dialog, owner, false));
        assert_eq!(
            front_to_back(&windows),
            ["top", "dialog", "owner", "other", "chat"]
        );
        let edit = control(&windows, dialog, "edit");
        assert_eq!(windows.window(dialog).unwrap().tree.focused_entry(), Some(edit));
        assert_eq!(windows.window(chat).unwrap().tree.focused_entry(), None);
        assert_eq!(windows.focused(), Some(dialog));
        assert_eq!(windows.keyboard_target(), Some(dialog));
        windows.focus(owner);
        assert_eq!(windows.focused(), Some(dialog));
        assert_eq!(windows.keyboard_target(), Some(dialog));

        let mut pressed = Pressed::default();
        for at in [[190, 10], [30, 140], [10, 10]] {
            assert!(press(&mut windows, &mut pressed, at), "{at:?}");
            assert!(pressed.0.is_empty(), "{at:?}: the owner's controls get nothing");
            assert_eq!(
                front_to_back(&windows),
                ["top", "dialog", "owner", "other", "chat"]
            );
            assert_eq!(windows.focused(), Some(dialog));
        }
        // Another window raised over both by a press on its button; a press on the owner raises the owner and its dialog
        // again.
        assert!(
            press(&mut windows, &mut Pressed::default(), [320, 130]),
            "the other window's button"
        );
        assert_eq!(
            front_to_back(&windows),
            ["top", "other", "dialog", "owner", "chat"]
        );
        assert_eq!(windows.focused(), Some(other));
        assert!(press(&mut windows, &mut pressed, [20, 120]));
        assert!(pressed.0.is_empty());
        assert_eq!(
            front_to_back(&windows),
            ["top", "dialog", "owner", "other", "chat"]
        );
        assert_eq!(windows.focused(), Some(dialog));
        assert_eq!(windows.keyboard_target(), Some(dialog));
        // The other window raised again; a press on the dialog raises both too, and its Cancel acts.
        assert!(
            press(&mut windows, &mut Pressed::default(), [320, 130]),
            "the other window's button"
        );
        let cancel = control(&windows, dialog, "cancel");
        assert!(press(&mut windows, &mut pressed, [70, 90]));
        assert_eq!(pressed.0, [cancel]);
        assert_eq!(
            front_to_back(&windows),
            ["top", "dialog", "owner", "other", "chat"]
        );
        assert_eq!(windows.focused(), Some(dialog));

        assert!(windows.hide(dialog));
        assert_eq!(windows.focused(), Some(owner));
        assert_eq!(windows.keyboard_target(), Some(owner));
        assert!(press(&mut windows, &mut pressed, [190, 10]));
        assert_eq!(pressed.0, [cancel, control(&windows, owner, "close")]);
        // Shown again, the dialog's entry takes the keyboard again.
        assert!(windows.show_child(dialog, owner, true));
        assert_eq!(windows.window(dialog).unwrap().tree.focused_entry(), Some(edit));
        assert_eq!(windows.keyboard_target(), Some(dialog));
    }

    // UIS-023 (Q-2484): whatever raises a window, a shown child dialog stays directly in front of its owner, and a
    // dialog's own dialog in front of both: a silent show, a list of windows brought to the front, a click on
    // another window, its own `always_on_top` style. A dialog's opening raises its owner with it; a press on the
    // inner dialog raises all three. Hidden, it leaves the order.
    #[test]
    fn uis_023_q_2484_nothing_raised_comes_between_a_dialog_and_its_owner() {
        let mut windows = popup_stack("'always_on_top'");
        let [owner, dialog, inner, other] =
            ["owner", "dialog", "inner", "other"].map(|name| windows.named_window(name).unwrap());
        assert!(windows.show(owner, false));
        assert!(windows.show_child(dialog, owner, false));
        assert_eq!(front_to_back(&windows), ["top", "dialog", "owner", "chat"]);
        assert!(windows.show_silently(other));
        assert_eq!(
            front_to_back(&windows),
            ["top", "other", "dialog", "owner", "chat"]
        );
        windows.bring_to_front(&[owner, other]);
        assert_eq!(
            front_to_back(&windows),
            ["top", "dialog", "owner", "other", "chat"]
        );
        let mut pressed = Pressed::default();
        assert!(
            press(&mut windows, &mut Pressed::default(), [320, 130]),
            "the other window's button"
        );
        assert_eq!(
            front_to_back(&windows),
            ["top", "other", "dialog", "owner", "chat"]
        );
        assert!(windows.show_child(inner, dialog, false));
        assert_eq!(
            front_to_back(&windows),
            ["top", "inner", "dialog", "owner", "other", "chat"]
        );
        assert_eq!(windows.focused(), Some(inner));
        assert!(
            press(&mut windows, &mut Pressed::default(), [320, 130]),
            "the other window's button"
        );
        assert_eq!(
            front_to_back(&windows),
            ["top", "other", "inner", "dialog", "owner", "chat"]
        );
        assert!(press(&mut windows, &mut pressed, [100, 85]));
        assert!(pressed.0.is_empty());
        assert_eq!(
            front_to_back(&windows),
            ["top", "inner", "dialog", "owner", "other", "chat"]
        );
        assert_eq!(windows.focused(), Some(inner));
        // The owner's mouse goes to the front-most dialog: the inner one's button acts.
        assert!(press(&mut windows, &mut pressed, [70, 60]));
        assert_eq!(pressed.0, [control(&windows, inner, "ok")]);
        assert!(windows.hide(dialog));
        assert!(!windows.window(inner).unwrap().visible());
        assert_eq!(front_to_back(&windows), ["top", "owner", "other", "chat"]);
        assert_eq!(windows.focused(), Some(owner));
    }

    // NQP-074 (Q-2484): a dialog opened for an owner not yet shown opens as an ordinary window with its entry
    // focused; the owner's opening (`hides_others`) leaves it shown, it goes directly in front of the owner with
    // focus and takes the owner's mouse, and it hides with the owner.
    #[test]
    fn uis_023_q_2484_a_dialog_opened_before_its_owner_is_attached_when_the_owner_shows() {
        let mut windows = popup_stack("");
        let [owner, dialog] = ["owner", "dialog"].map(|name| windows.named_window(name).unwrap());
        assert!(!windows.show_child(dialog, owner, false));
        assert!(!windows.window(dialog).unwrap().visible());
        assert!(windows.show_child_awaiting_owner(dialog, owner, false));
        let edit = control(&windows, dialog, "edit");
        assert_eq!(windows.window(dialog).unwrap().tree.focused_entry(), Some(edit));
        assert_eq!(windows.focused(), Some(dialog));
        assert_eq!(front_to_back(&windows), ["top", "dialog", "chat"]);
        assert!(windows.show(owner, false));
        assert_eq!(front_to_back(&windows), ["top", "dialog", "owner", "chat"]);
        assert_eq!(windows.focused(), Some(dialog));
        assert_eq!(windows.keyboard_target(), Some(dialog));
        assert_eq!(windows.window(dialog).unwrap().tree.focused_entry(), Some(edit));
        let mut pressed = Pressed::default();
        assert!(press(&mut windows, &mut pressed, [190, 10]));
        assert!(pressed.0.is_empty());
        assert_eq!(front_to_back(&windows), ["top", "dialog", "owner", "chat"]);
        assert!(windows.hide(owner));
        assert!(!windows.window(dialog).unwrap().visible());
        // No owner of itself, and no cycle.
        assert!(!windows.show_child_awaiting_owner(dialog, dialog, false));
        assert!(windows.show(owner, false));
        assert!(windows.show_child(dialog, owner, false));
        assert!(!windows.show_child_awaiting_owner(owner, dialog, false));
    }
}
