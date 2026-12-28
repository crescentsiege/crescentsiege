//! Task bar variants, viewport geometry and delayed buttons (HUD-030 to HUD-035), and a bar made of parts with its
//! rules, states, experience controls and mouse rectangles (HUD-031A, Q-2400).

use std::collections::{BTreeMap, BTreeSet};

use cs_formats::layout::Rect;
use cs_profile::{
    Profile,
    engine::hud::{
        self, Action, ActionArgument, RuleEdge, RulePlace, TaskbarButton, TaskbarRule, TaskbarStateRow,
        VIEWPORT, WindowRole,
    },
};
use cs_ui::{
    NodeId, UiEvent, UiFrame,
    controls::ControlState,
    tree::{ButtonVisual, UiTree},
    windows::{WindowManager, WindowPointer},
};

use super::{
    Text,
    hp_bar::scaled,
    windows::{Lookup, Windows},
};

pub(super) const VARIANTS: [&str; 2] = ["base_task00", "base_task01"];
const ROLE: WindowRole = WindowRole::TaskBar;

/// HUD-031A's settings (Q-2400). With them all at their defaults the bar is HUD-030's and HUD-031's.
#[derive(Debug, Default)]
pub(super) struct Parts {
    rules: Vec<TaskbarRule>,
    states: Vec<TaskbarStateRow>,
    /// HUD-032's controls in the bar, shown or not.
    pub exp_bars: Vec<String>,
    pub exp_texts: Vec<String>,
    hit: Vec<String>,
    /// HUD-035 (Q-2407): the ticker's regions, the first shown one used.
    pub notices: Vec<String>,
}

impl Parts {
    pub fn from_profile(profile: &Profile) -> Self {
        Self {
            rules: hud::taskbar_rules(profile),
            states: hud::taskbar_states(profile),
            exp_bars: hud::taskbar_exp_bars(profile),
            exp_texts: hud::taskbar_exp_texts(profile),
            hit: hud::taskbar_hit(profile),
            notices: hud::taskbar_notices(profile),
        }
    }
}

#[derive(Debug)]
pub(super) struct TaskBar {
    pub variant: usize,
    pub buttons: Vec<TaskbarButton>,
    pending: Vec<(f64, usize)>,
    blinking: BTreeSet<String>,
    pub parts: Parts,
    /// HUD-031A: the state that holds, an index of `parts.states`; the first on entering the world.
    state: usize,
    /// The states before it, the latest last. Q-2400 reading: a stack, so going back from a state entered from
    /// another that was itself entered goes back one step at a time; it is at most as deep as there are states (8).
    before: Vec<usize>,
    /// The `taskbar_control` controls shown, by lower-case path; every other one is hidden (HUD-031A).
    shown_controls: BTreeSet<String>,
    /// The rule controls already warned missing, so each is warned once (HUD-031A).
    warned: BTreeSet<String>,
}

impl TaskBar {
    /// A new bar on entering the world: HUD-031A's first state holds and every `taskbar_control` control is hidden.
    pub fn new(start: u8, buttons: Vec<TaskbarButton>, parts: Parts) -> Self {
        Self {
            variant: usize::from(start == 1),
            buttons,
            pending: Vec::new(),
            blinking: BTreeSet::new(),
            parts,
            state: 0,
            before: Vec::new(),
            shown_controls: BTreeSet::new(),
            warned: BTreeSet::new(),
        }
    }

    /// HUD-031A: with `states` set, HUD-030's variants are not used, so lookups search no variant group.
    fn states(&self) -> bool {
        !self.parts.states.is_empty()
    }

    /// The variant group lookups search: the shown one, or none with HUD-031A's states.
    pub fn lookup_variant(&self) -> Option<&'static str> {
        if self.states() {
            None
        } else {
            VARIANTS.get(self.variant).copied()
        }
    }

    /// The variant groups lookups search, one lookup each: HUD-030's two, or with HUD-031A's states none.
    pub fn lookup_variants(&self) -> &'static [Option<&'static str>] {
        if self.states() {
            &[None]
        } else {
            &[Some(VARIANTS[0]), Some(VARIANTS[1])]
        }
    }

    /// The variants laid out together: both of HUD-030's, or with HUD-031A's states none.
    fn variants(&self) -> &'static [Option<usize>] {
        if self.states() {
            &[None]
        } else {
            &[Some(0), Some(1)]
        }
    }

    /// HUD-031 on placement and when the viewport changes, or with `hud.taskbar.rules` set HUD-031A's rules; then
    /// the mouse rectangles of `hud.taskbar.hit`.
    pub fn place(&mut self, ui: &mut WindowManager, windows: &Windows, text: Text<'_>, overlap: f32) {
        if self.parts.rules.is_empty() {
            self.stretch(ui, windows, text, overlap);
        } else {
            self.place_parts(ui, windows);
        }
        self.set_pointer(ui, windows);
    }

    pub fn stretch(&self, ui: &mut WindowManager, windows: &Windows, text: Text<'_>, overlap: f32) {
        let viewport = ui.viewport()[0].min(i32::MAX as u32) as i32;
        let overlap = scaled(ui, overlap);
        let Some(id) = windows.id(ROLE) else { return };
        let Some(window) = ui.window(id) else { return };
        let [_, top, _, bottom] = window.rect();
        ui.move_to(id, [0, top]);
        ui.set_region(id, [0, top, viewport, bottom]);
        let Some(tree) = windows.tree_mut(ui, ROLE) else {
            return;
        };
        for variant in VARIANTS {
            let lookup = Lookup::new(text.profile, ROLE, tree, Some(variant));
            if let Some(group) = lookup.find(tree, variant).and_then(|id| tree.node_mut(id)) {
                group.rect[2] = viewport.max(group.rect[0]);
            }
            let Some(group) = lookup.find(tree, "base_right") else {
                continue;
            };
            let Some(right) = tree.node(group).map(|node| node.rect[2]) else {
                continue;
            };
            shift(tree, group, [viewport.saturating_sub(right), 0]);
            let Some(right_start) = tree.node(group).map(|node| node.rect[0]) else {
                continue;
            };
            for (id, edge) in [
                ("progress_exp", right_start.saturating_add(overlap)),
                ("str_usernotice", right_start.saturating_add(overlap)),
                ("img_bg", right_start),
            ] {
                if let Some(node) = lookup.find(tree, id).and_then(|id| tree.node_mut(id)) {
                    node.rect[2] = edge.max(node.rect[0]);
                }
            }
            if let Some([left, _, right, _]) = lookup
                .find(tree, "img_bg")
                .and_then(|id| tree.node(id))
                .map(|node| node.rect)
                && let Some(exp) = lookup.find(tree, "str_exp").and_then(|id| tree.node_mut(id))
            {
                let centre = left.saturating_add(right.saturating_sub(left) / 2);
                let half = exp.rect[2].saturating_sub(exp.rect[0]) / 2;
                exp.rect[0] = centre.saturating_sub(half);
                exp.rect[2] = centre.saturating_add(half);
            }
        }
    }

    /// HUD-031A (Q-2400): the window is put at x 0 with its bottom on the viewport's bottom (reading: the bar's
    /// bottom is the viewport's whatever its registry placement left), the rules run in list order on its placed
    /// controls, and the root then takes the viewport's width.
    fn place_parts(&mut self, ui: &mut WindowManager, windows: &Windows) {
        let [width, height] = ui.viewport().map(|value| value.min(i32::MAX as u32) as i32);
        let Some(id) = windows.id(ROLE) else { return };
        let Some(window) = ui.window(id) else { return };
        let [_, top, _, bottom] = window.rect();
        let top = height.saturating_sub(bottom.saturating_sub(top));
        ui.move_to(id, [0, top]);
        if let Some(tree) = windows.tree_mut(ui, ROLE) {
            let warned = &mut self.warned;
            apply_rules(tree, &self.parts.rules, [0, 0, width, height], |path| {
                if warned.insert(path.to_ascii_lowercase()) {
                    tracing::warn!(
                        control = path,
                        "task bar rule names a control the layout lacks; skipped"
                    );
                }
            });
        }
        ui.set_region(id, [0, top, width, height]);
    }

    /// HUD-031A: with `hud.taskbar.hit` set, the window takes the mouse only over the listed controls that are shown.
    fn set_pointer(&self, ui: &mut WindowManager, windows: &Windows) {
        if self.parts.hit.is_empty() {
            return;
        }
        let Some(id) = windows.id(ROLE) else { return };
        let Some(tree) = windows.tree(ui, ROLE) else {
            return;
        };
        let hits = self
            .parts
            .hit
            .iter()
            .filter_map(|path| find_path(tree, path))
            .collect();
        ui.set_window_pointer(
            id,
            WindowPointer {
                hits,
                ..WindowPointer::default()
            },
        );
    }

    pub fn visibility(&self, tree: &mut UiTree, text: Text<'_>, player: Player) {
        let mut buttons = BTreeMap::new();
        for &index in self.variants() {
            let variant = index.and_then(|index| VARIANTS.get(index).copied());
            let lookup = Lookup::new(text.profile, ROLE, tree, variant);
            if let (Some(index), Some(variant)) = (index, variant)
                && let Some(group) = lookup.find(tree, variant)
            {
                tree.set_hidden(group, self.variant != index);
            }
            for row in &self.buttons {
                if let Some(id) = lookup.find(tree, &row.control).filter(|&id| is_button(tree, id)) {
                    let shown = buttons.entry(id).or_insert(false);
                    *shown |= row.show_when.iter().all(|term| player.matches(term));
                }
            }
        }
        let hidden = self.apply_state(tree);
        for (id, shown) in buttons {
            tree.set_hidden(id, !shown || hidden.contains(&id));
        }
        self.apply_controls(tree, text);
    }

    /// HUD-031A: the governed controls (those any state's `show` names) are shown in the state that holds when its
    /// `show` names them, else hidden. Returns the governed controls it hid.
    fn apply_state(&self, tree: &mut UiTree) -> BTreeSet<NodeId> {
        let Some(state) = self.parts.states.get(self.state) else {
            return BTreeSet::new();
        };
        let shown: BTreeSet<_> = state
            .show
            .iter()
            .filter_map(|path| find_path(tree, path))
            .collect();
        let governed: BTreeSet<_> = self
            .parts
            .states
            .iter()
            .flat_map(|row| &row.show)
            .filter_map(|path| find_path(tree, path))
            .collect();
        let hidden: BTreeSet<_> = governed.difference(&shown).copied().collect();
        for &id in &governed {
            tree.set_hidden(id, hidden.contains(&id));
        }
        hidden
    }

    /// HUD-031A: each `taskbar_control` control is shown or hidden as its buttons left it (hidden at first), whatever
    /// the state; each `taskbar_state` button is held down while its state holds.
    fn apply_controls(&self, tree: &mut UiTree, text: Text<'_>) {
        let lookup = Lookup::new(text.profile, ROLE, tree, self.lookup_variant());
        for row in &self.buttons {
            let Some(ActionArgument::Text(arg)) = &row.arg else {
                continue;
            };
            match row.action {
                Action::TaskbarControl => {
                    if let Some(id) = find_path(tree, arg) {
                        tree.set_hidden(id, !self.shown_controls.contains(&arg.to_ascii_lowercase()));
                    }
                }
                Action::TaskbarState => {
                    let holds = self
                        .parts
                        .states
                        .get(self.state)
                        .is_some_and(|state| state.name == *arg);
                    if let Some(node) = lookup.find(tree, &row.control).and_then(|id| tree.node_mut(id))
                        && let ControlState::Button(button) = &mut node.control
                    {
                        button.set_checked(holds);
                        if !holds && node.button_visual == ButtonVisual::Pressed {
                            node.button_visual = ButtonVisual::Normal;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    pub fn blink(&mut self, controls: impl IntoIterator<Item = String>) {
        self.blinking
            .extend(controls.into_iter().map(|id| id.to_ascii_lowercase()));
    }

    pub fn show_blink(&self, tree: &mut UiTree, text: Text<'_>, controls: &[String]) {
        for &index in self.variants() {
            let variant = index.and_then(|index| VARIANTS.get(index).copied());
            let lookup = Lookup::new(text.profile, ROLE, tree, variant);
            for id in controls {
                if let Some(node) = lookup.find(tree, id).and_then(|id| tree.node_mut(id))
                    && matches!(node.control, ControlState::Button(_))
                    && node.button_visual != ButtonVisual::Disabled
                {
                    if self.blinking.contains(&id.to_ascii_lowercase()) {
                        node.button_visual = ButtonVisual::Blinking;
                    } else if node.button_visual == ButtonVisual::Blinking {
                        node.button_visual = ButtonVisual::Normal;
                    }
                }
            }
        }
    }

    #[cfg(feature = "dev")]
    pub(super) fn visible_control(
        &self,
        tree: &UiTree,
        profile: &cs_profile::Profile,
        role: &str,
    ) -> Option<[i32; 4]> {
        let lookup = Lookup::new(profile, ROLE, tree, self.lookup_variant());
        let id = lookup.find(tree, role)?;
        tree.is_visible(id)
            .then(|| tree.node(id).map(|node| node.rect))
            .flatten()
    }

    pub fn click(&mut self, tree: &UiTree, text: Text<'_>, frame: &UiFrame, player: Player, now: f64) {
        let lookup = Lookup::new(text.profile, ROLE, tree, self.lookup_variant());
        let clicked = |canonical: &str| clicked(tree, &lookup, frame, canonical);
        self.blinking.retain(|control| !clicked(control.as_str()));
        if !self.states() && clicked("btn_change") {
            self.variant ^= 1;
            return;
        }
        // HUD-031A: a click on a control the state lists in `inert`, or on one inside it, does nothing.
        let inert: Vec<_> = self
            .parts
            .states
            .get(self.state)
            .into_iter()
            .flat_map(|state| &state.inert)
            .filter_map(|path| find_path(tree, path))
            .collect();
        let is_inert = |control: &str| {
            lookup
                .find(tree, control)
                .is_some_and(|id| inert.iter().any(|&inert| descends_from(tree, id, inert)))
        };
        for (index, button) in self.buttons.iter().enumerate() {
            if player.button_block(button).is_none() && clicked(&button.control) && !is_inert(&button.control)
            {
                let deadline = now + f64::from(button.delay);
                let next = self.pending.partition_point(|&(time, _)| time <= deadline);
                self.pending.insert(next, (deadline, index));
            }
        }
    }

    /// The buttons whose delay has run out, in order. HUD-031A's `taskbar_state` and `taskbar_control` act on the bar
    /// here and are not returned.
    pub fn ready(&mut self, now: f64) -> Vec<TaskbarButton> {
        let end = self.pending.partition_point(|&(time, _)| time <= now + 0.000_001);
        let due: Vec<_> = self
            .pending
            .drain(..end)
            .filter_map(|(_, index)| self.buttons.get(index).cloned())
            .collect();
        due.into_iter().filter_map(|button| self.act(button)).collect()
    }

    /// A pressed button's row: HUD-031A's `taskbar_state` and `taskbar_control` act on the bar here and give `None`,
    /// any other row is given back to be carried out. The chat window's buttons (HUD-108A) come here too.
    pub fn act(&mut self, button: TaskbarButton) -> Option<TaskbarButton> {
        let arg = match &button.arg {
            Some(ActionArgument::Text(arg)) => Some(arg.clone()),
            _ => None,
        };
        match (button.action, arg) {
            (Action::TaskbarState, Some(name)) => self.enter_state(&name),
            (Action::TaskbarControl, Some(path)) => self.toggle_control(&path),
            _ => return Some(button),
        }
        None
    }

    /// HUD-031A: `taskbar_state` enters the state `name`, or goes back to the state before when it already holds.
    fn enter_state(&mut self, name: &str) {
        let Some(index) = self.parts.states.iter().position(|state| state.name == name) else {
            return;
        };
        if index == self.state {
            if let Some(previous) = self.before.pop() {
                self.state = previous;
            }
            return;
        }
        // Q-2400 reading: a stack, at most as deep as there are states (8); the oldest entry goes first.
        if self.before.len() >= self.parts.states.len() {
            self.before.remove(0);
        }
        self.before.push(self.state);
        self.state = index;
    }

    /// HUD-031A: `taskbar_control` shows the hidden control `path` or hides the shown one.
    fn toggle_control(&mut self, path: &str) {
        let key = path.to_ascii_lowercase();
        if !self.shown_controls.remove(&key) {
            self.shown_controls.insert(key);
        }
    }

    pub fn clear_pending(&mut self) {
        self.pending.clear();
    }
}

/// HUD-031A: a control path in the task bar, from its root.
fn find_path(tree: &UiTree, path: &str) -> Option<NodeId> {
    tree.find(path.split('/'))
}

fn descends_from(tree: &UiTree, mut node: NodeId, ancestor: NodeId) -> bool {
    while node != ancestor {
        let Some(parent) = tree.node(node).and_then(|node| node.parent()) else {
            return false;
        };
        node = parent;
    }
    true
}

/// HUD-031A (Q-2400): runs `rules` in list order, each on the rectangles the earlier ones left. A rule that names a
/// control the tree lacks, as its `control` or as an edge's `to`, is skipped and `missing` is told the path.
fn apply_rules(tree: &mut UiTree, rules: &[TaskbarRule], viewport: Rect, mut missing: impl FnMut(&str)) {
    'rules: for rule in rules {
        let Some(id) = find_path(tree, &rule.control) else {
            missing(&rule.control);
            continue;
        };
        let mut edges = [None; 5];
        for (slot, place) in
            edges
                .iter_mut()
                .zip([&rule.left, &rule.right, &rule.centre, &rule.top, &rule.bottom])
        {
            let Some(place) = place else { continue };
            let Some(position) = position(tree, place, viewport) else {
                missing(&place.to);
                continue 'rules;
            };
            *slot = Some(position);
        }
        let [left, right, centre, top, bottom] = edges;
        let Some(rect) = tree.node(id).map(|node| node.rect) else {
            continue;
        };
        let [l, t, r, b] = rect;
        let (x, stretch_x) = axis(l, r, left, right, centre);
        let (y, stretch_y) = axis(t, b, top, bottom, None);
        // A move takes the control's children with it; a stretch leaves them where they are.
        let delta = [
            if stretch_x { 0 } else { x[0].saturating_sub(l) },
            if stretch_y { 0 } else { y[0].saturating_sub(t) },
        ];
        if delta != [0, 0] {
            shift(tree, id, delta);
        }
        if stretch_x || stretch_y {
            stretch(tree, id, stretch_x.then_some(x), stretch_y.then_some(y));
        }
    }
}

/// HUD-031A: `to`'s `edge` plus `offset`, `to` being a control of the bar or the viewport; `None` for a missing
/// control. Positions are whole pixels, rounded down (a middle of an odd span).
fn position(tree: &UiTree, place: &RulePlace, viewport: Rect) -> Option<i32> {
    let [l, t, r, b] = if place.to == VIEWPORT {
        viewport
    } else {
        tree.node(find_path(tree, &place.to)?)?.rect
    };
    let edge = match place.edge {
        RuleEdge::Left => l,
        RuleEdge::Right => r,
        RuleEdge::Top => t,
        RuleEdge::Bottom => b,
        RuleEdge::Centre => l.saturating_add(r).div_euclid(2),
    };
    Some(edge.saturating_add(place.offset))
}

/// One axis of a HUD-031A rule: the new start and end, and whether both edges were given (a stretch). One edge moves
/// the control and keeps its size; `middle` puts its middle there, starting at `middle` − ⌊size ÷ 2⌋ (Q-2400 reading:
/// the size is kept, where HUD-031 centres to 2 × ⌊size ÷ 2⌋).
fn axis(start: i32, end: i32, low: Option<i32>, high: Option<i32>, middle: Option<i32>) -> ([i32; 2], bool) {
    let size = end.saturating_sub(start);
    match (low, high, middle) {
        (Some(low), Some(high), _) => ([low, high.max(low)], true),
        (Some(low), None, _) => ([low, low.saturating_add(size)], false),
        (None, Some(high), _) => ([high.saturating_sub(size), high], false),
        (None, None, Some(middle)) => {
            let low = middle.saturating_sub(size.div_euclid(2));
            ([low, low.saturating_add(size)], false)
        }
        (None, None, None) => ([start, end], false),
    }
}

/// HUD-031A: gives control `id` the new edges of the stretched axes; its direct children whose rectangle was its own
/// take the new one (as in HUD-108), the others stay where they are.
fn stretch(tree: &mut UiTree, id: NodeId, x: Option<[i32; 2]>, y: Option<[i32; 2]>) {
    let Some(node) = tree.node(id) else { return };
    let old = node.rect;
    let mut new = old;
    if let Some([l, r]) = x {
        new[0] = l;
        new[2] = r;
    }
    if let Some([t, b]) = y {
        new[1] = t;
        new[3] = b;
    }
    let children = node.children().to_vec();
    for id in std::iter::once(id).chain(children) {
        let Some(node) = tree.node_mut(id) else { continue };
        if node.rect == old {
            node.rect = new;
            if node.hit == Some(old) {
                node.hit = Some(new);
            }
            if node.drag == Some(old) {
                node.drag = Some(new);
            }
        }
    }
}

fn shift(tree: &mut UiTree, id: NodeId, [x, y]: [i32; 2]) {
    let Some(node) = tree.node_mut(id) else { return };
    node.rect = moved(node.rect, [x, y]);
    node.drag = node.drag.map(|rect| moved(rect, [x, y]));
    node.hit = node.hit.map(|rect| moved(rect, [x, y]));
    for child in node.children().to_vec() {
        shift(tree, child, [x, y]);
    }
}

fn moved([l, t, r, b]: Rect, [x, y]: [i32; 2]) -> Rect {
    [
        l.saturating_add(x),
        t.saturating_add(y),
        r.saturating_add(x),
        b.saturating_add(y),
    ]
}

pub(super) fn clicked(tree: &UiTree, lookup: &Lookup<'_>, frame: &UiFrame, control: &str) -> bool {
    lookup.find(tree, control).is_some_and(|id| {
        tree.is_visible(id) && is_button(tree, id) && frame.events.contains(&UiEvent::Click { node: id })
    })
}

fn is_button(tree: &UiTree, id: NodeId) -> bool {
    tree.node(id)
        .is_some_and(|node| matches!(node.control, ControlState::Button(_)))
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Player {
    pub zone: u16,
    pub nation: u8,
    pub gm_level: u8,
    pub gm: bool,
    pub sitting: bool,
    pub still: bool,
    pub helper_ready: bool,
    pub party: bool,
    pub in_party: bool,
    pub party_leader: bool,
    pub recruiting: bool,
    /// The gait (HLP-020's `running` and `walking`): `Some(true)` running, `None` before the world controls exist.
    pub running: Option<bool>,
    /// HLP-020's `party_invite_shown` (Q-2057): in no party, or leading one with a player selected who is not in it.
    pub party_invite_shown: bool,
    /// What HUD-011's other marks read for the local player (CSC-010, Q-2483).
    pub marks: OwnMarks,
}

/// The local player's own record and standing, from which HUD-011's marks are taken for it (CSC-010, WKC-031, WKC-065;
/// Q-2483). The party marks are [`Player`]'s own fields.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct OwnMarks {
    /// The own record's clan id; 0 outside a clan.
    pub clan: u32,
    /// The own clan's alliance; 0 outside one.
    pub alliance: u32,
    /// The own record's duty, read only in a clan.
    pub duty: u8,
    /// The own `Standing.title`; 0 without one.
    pub title: u16,
    /// The own `Standing` flag bit 0 (WKC-031).
    pub reported: bool,
    /// The local player is the player the last `EventMarks` lists (WKC-065).
    pub event: bool,
    /// CSC-010's relation marks tested on the local player itself: its own name in the friend or the block list, its
    /// own clan with that relation in the last `ClanRelations`.
    pub friend: bool,
    pub blocked: bool,
    pub clan_war: bool,
    pub clan_battle_opponent: bool,
}

impl Player {
    pub(crate) fn button_block(self, button: &TaskbarButton) -> Option<&str> {
        if button.off_zones.contains(&self.zone) {
            return Some("off_zones excludes the current zone");
        }
        button
            .show_when
            .iter()
            .find(|term| !self.matches(term))
            .map(String::as_str)
    }

    /// A term of a chat channel's `requires` (HUD-100), a button's `show_when` (HLP-020) or a CSC-003 condition's
    /// party terms: a mark of HUD-011 taken for the local player or a state of HLP-020 (Q-2483). Any other term is
    /// false.
    pub(crate) fn matches(self, term: &str) -> bool {
        let term = match term {
            "me:in_party" | "me:party_leader" | "me:recruiting" => term.get(3..).unwrap_or(term),
            _ => term,
        };
        self.mark(term).or_else(|| self.state(term)).unwrap_or(false)
    }

    /// The mark `term` of HUD-011 ([`hud::HUD_MARKS`], [`hud::HUD_NUMBERED_MARKS`]) taken for the local player
    /// (CSC-010, Q-2483); None when `term` is not a mark.
    pub(crate) fn mark(self, term: &str) -> Option<bool> {
        let marks = self.marks;
        let in_clan = marks.clan != 0;
        Some(match term {
            // CSC-010: for the local player `own_clan` is "in a clan" and `allied_clan` "in an alliance".
            "own_clan" => in_clan,
            "allied_clan" => in_clan && marks.alliance != 0,
            "friend" => marks.friend,
            "blocked" => marks.blocked,
            "clan_war" => marks.clan_war,
            "clan_battle_opponent" => marks.clan_battle_opponent,
            "reported" => marks.reported,
            "event" => marks.event,
            // WAR-006: a character is never hostile to itself.
            "hostile" => false,
            // NQP-068, NQP-069: the party copy is not empty; the own state bits.
            "party" => self.party,
            "in_party" => self.in_party,
            "party_leader" => self.party_leader,
            "recruiting" => self.recruiting,
            _ => {
                let (prefix, value) = term.split_once(':')?;
                let value = value.parse::<u16>().ok()?;
                match prefix {
                    "clan_duty" => in_clan && u16::from(marks.duty) == value,
                    "title" => marks.title == value,
                    _ => return None,
                }
            }
        })
    }

    /// The state `term` of HLP-020 ([`hud::SHOW_WHEN_STATES`] and `nation:<n>`); None when `term` is not a state.
    pub(crate) fn state(self, term: &str) -> Option<bool> {
        Some(match term {
            "sitting" => self.sitting,
            "standing" => !self.sitting,
            "helper_locked" => !self.helper_ready,
            "helper_ready" => self.helper_ready,
            "in_party" => self.in_party,
            "party_leader" => self.party_leader,
            "never" => false,
            "running" => self.running == Some(true),
            "walking" => self.running == Some(false),
            "party_invite_shown" => self.party_invite_shown,
            "party_button_shown" => !self.party_invite_shown,
            _ => term.strip_prefix("nation:")?.parse::<u8>().ok()? == self.nation,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cs_ui::placement::UiScale;

    /// A bar of parts: `bar` with a `frame` of its own rectangle and a `knob`, its `fill` beside them, and a `badge`.
    const LAYOUT: &str = "format=1\ndesign_size=[1000,100]\n[root]\nkind='window'\nrect=[0,0,1000,100]\n\
        [[root.children]]\nid='bar'\nkind='window'\nrect=[100,60,400,100]\n\
        [[root.children.children]]\nid='frame'\nkind='window'\nrect=[0,0,300,40]\n\
        [[root.children.children]]\nid='knob'\nkind='window'\nrect=[20,10,30,20]\n\
        [[root.children.children]]\nid='fill'\nkind='window'\nrect=[0,10,300,20]\n\
        [[root.children]]\nid='badge'\nkind='window'\nrect=[0,0,50,20]\n";

    fn place(to: &str, edge: RuleEdge, offset: i32) -> Option<RulePlace> {
        Some(RulePlace {
            to: to.into(),
            edge,
            offset,
        })
    }

    fn rule(control: &str) -> TaskbarRule {
        TaskbarRule {
            control: control.into(),
            left: None,
            right: None,
            top: None,
            bottom: None,
            centre: None,
        }
    }

    fn rect(tree: &UiTree, path: &str) -> Rect {
        tree.node(find_path(tree, path).unwrap()).unwrap().rect
    }

    // HUD-031A (Q-2400): the rules run in order on the rectangles the earlier ones left. One edge moves a control with
    // its children and keeps its size; two stretch it, its children staying, except one whose rectangle was its own;
    // `centre` puts its middle on the viewport's (rounded down); a rule naming a missing control is skipped.
    #[test]
    fn hud_031a_q2400_rules_move_stretch_and_centre_in_order_and_skip_missing_controls() {
        let layout = cs_formats::layout::read(LAYOUT.as_bytes()).unwrap();
        let mut tree = UiTree::new(&layout.root, UiScale::default());
        let viewport = [0, 0, 1281, 768];
        let rules = [
            TaskbarRule {
                right: place(VIEWPORT, RuleEdge::Right, 0),
                ..rule("bar")
            },
            TaskbarRule {
                left: place("bar", RuleEdge::Left, 31),
                right: place("bar", RuleEdge::Right, -22),
                ..rule("bar/fill")
            },
            TaskbarRule {
                left: place(VIEWPORT, RuleEdge::Left, 0),
                right: place(VIEWPORT, RuleEdge::Right, 0),
                ..rule("bar")
            },
            TaskbarRule {
                centre: place(VIEWPORT, RuleEdge::Centre, 0),
                bottom: place("bar", RuleEdge::Top, 0),
                ..rule("badge")
            },
            TaskbarRule {
                left: place(VIEWPORT, RuleEdge::Left, 0),
                ..rule("gone")
            },
            TaskbarRule {
                top: place("bar/nowhere", RuleEdge::Top, 0),
                ..rule("badge")
            },
        ];
        let mut missing = Vec::new();
        apply_rules(&mut tree, &rules, viewport, |path| missing.push(path.to_owned()));
        assert_eq!(rect(&tree, "bar"), [0, 60, 1281, 100]);
        // Moved with the bar by the first rule, then given the stretched bar's rectangle as its own.
        assert_eq!(rect(&tree, "bar/frame"), [0, 60, 1281, 100]);
        // Moved with the bar, then left where it was by the stretch.
        assert_eq!(rect(&tree, "bar/knob"), [1001, 70, 1011, 80]);
        assert_eq!(rect(&tree, "bar/fill"), [1012, 70, 1259, 80]);
        // ⌊1281 ÷ 2⌋ = 640, so the 50 px badge starts at 615; its bottom is the bar's top.
        assert_eq!(rect(&tree, "badge"), [615, 40, 665, 60]);
        assert_eq!(missing, ["gone", "bar/nowhere"]);
    }

    fn state(name: &str) -> TaskbarStateRow {
        TaskbarStateRow {
            name: name.into(),
            show: Vec::new(),
            inert: Vec::new(),
        }
    }

    fn button(control: &str, action: Action, arg: &str) -> TaskbarButton {
        TaskbarButton {
            control: control.into(),
            action,
            arg: Some(ActionArgument::Text(arg.into())),
            delay: 0.0,
            show_when: Vec::new(),
            off_zones: Vec::new(),
            confirm: None,
        }
    }

    // HUD-031A (Q-2400): `taskbar_state` enters its state or, when it holds, goes back to the one before; going back
    // walks the stack one step at a time (Q-2400 reading), which is at most as deep as there are states.
    // `taskbar_control` shows and hides its control; both act on the bar and are not returned, other buttons are.
    #[test]
    fn hud_031a_q2400_state_buttons_enter_and_go_back_and_control_buttons_toggle() {
        let buttons = vec![
            button("btn_long", Action::TaskbarState, "long"),
            button("btn_fold", Action::TaskbarState, "folded"),
            button("btn_short", Action::TaskbarState, "short"),
            button("btn_panel", Action::TaskbarControl, "Base_Panel"),
            button("btn_status", Action::Window, "status"),
        ];
        let parts = Parts {
            states: vec![state("short"), state("long"), state("folded")],
            ..Parts::default()
        };
        let mut bar = TaskBar::new(1, buttons, parts);
        let press = |bar: &mut TaskBar, index: usize| {
            bar.pending.push((0.0, index));
            bar.ready(0.0)
        };
        assert_eq!(bar.state, 0);
        assert!(press(&mut bar, 0).is_empty());
        assert_eq!((bar.state, bar.before.as_slice()), (1, [0].as_slice()));
        press(&mut bar, 1);
        assert_eq!((bar.state, bar.before.as_slice()), (2, [0, 1].as_slice()));
        press(&mut bar, 1);
        assert_eq!((bar.state, bar.before.as_slice()), (1, [0].as_slice()));
        press(&mut bar, 0);
        assert_eq!(bar.state, 0);
        assert!(bar.before.is_empty());
        // Back with nothing before: the state stays.
        press(&mut bar, 2);
        assert_eq!(bar.state, 0);
        // Entering other states keeps at most three before.
        for index in [0, 1, 2, 0, 1] {
            press(&mut bar, index);
        }
        assert_eq!(bar.before.len(), 3);
        assert!(press(&mut bar, 3).is_empty());
        assert!(bar.shown_controls.contains("base_panel"));
        press(&mut bar, 3);
        assert!(bar.shown_controls.is_empty());
        let others = press(&mut bar, 4);
        assert_eq!(others.len(), 1);
        assert_eq!(others[0].control, "btn_status");
    }

    // HUD-100, HUD-115 (Q-2483): the client has an answer for every mark of the list the profile check takes, numbered
    // ones included, and for every HLP-020 state, so no name the check accepts in `requires` or `show_when` can be one
    // the client takes for false unknowingly. A name outside the lists has none.
    #[test]
    fn hud_100_q_2483_every_mark_and_state_of_the_shared_lists_has_an_answer() {
        let player = Player::default();
        for name in hud::HUD_MARKS {
            assert!(player.mark(name).is_some(), "mark {name}");
        }
        for prefix in hud::HUD_NUMBERED_MARKS {
            for value in ["0", "1", "100", "65535"] {
                let name = format!("{prefix}:{value}");
                assert!(hud::hud_mark(&name), "{name}");
                assert!(player.mark(&name).is_some(), "mark {name}");
            }
        }
        for name in hud::SHOW_WHEN_STATES {
            assert!(player.state(name).is_some(), "state {name}");
        }
        assert!(player.state("nation:2").is_some());
        for name in ["in_clan", "clan_duty:x", "title:65536", "gm", "flying"] {
            assert_eq!(player.mark(name), None, "{name}");
            assert_eq!(player.state(name), None, "{name}");
        }
    }

    // CSC-010 (Q-2483): for the local player `own_clan` is "in a clan", `allied_clan` "in an alliance" and
    // `clan_duty:<n>` the own record's duty while in a clan; `title:<n>` is the own standing's title.
    #[test]
    fn csc_010_q_2483_clan_marks_read_the_own_record() {
        let player = |clan, alliance, duty, title| Player {
            marks: OwnMarks {
                clan,
                alliance,
                duty,
                title,
                ..OwnMarks::default()
            },
            ..Player::default()
        };
        let outside = player(0, 0, 0, 0);
        for term in ["own_clan", "allied_clan", "clan_duty:0", "clan_duty:100"] {
            assert!(!outside.matches(term), "{term}");
        }
        assert!(outside.matches("title:0"));
        let member = player(7, 0, 1, 3);
        assert!(member.matches("own_clan") && !member.matches("allied_clan"));
        assert!(member.matches("clan_duty:1") && !member.matches("clan_duty:100"));
        assert!(member.matches("title:3") && !member.matches("title:4"));
        let chief = player(7, 4, 100, 0);
        assert!(chief.matches("own_clan") && chief.matches("allied_clan") && chief.matches("clan_duty:100"));
        assert!(
            !chief.matches("clan_duty:356"),
            "a duty is a byte; 356 is not 100"
        );
    }
}
