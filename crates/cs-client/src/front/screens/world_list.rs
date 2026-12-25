//! World-list controls, notices and world connection selection (GST-050 to GST-063), the flat list
//! (GST-059) and the list-control world list (GST-052A).

use std::collections::BTreeSet;

use cs_formats::{
    layout::{NodeKind, Rect},
    strings::format::Value,
};
use cs_profile::{Profile, ProfileValue};
use cs_ui::{
    NodeId, UiEvent, UiFrame,
    controls::{ControlState, list::Row},
    input::NamedKey,
    tree::ButtonVisual,
    windows::WindowId,
};

use crate::front::{
    FrontCommand, FrontRuntime, ScreenAction,
    actions::{Direction, ListEdge},
    messages::{ClientMessage, Population, SessionRole, WorldRuler, WorldStatus, WorldSummary},
};

#[derive(Default)]
pub(in crate::front) struct WorldList {
    worlds: Vec<WorldSummary>,
    groups: Vec<Group>,
    rulers: Vec<WorldRuler>,
    notices: Vec<(String, String)>,
    notice_open: bool,
    ready: bool,
    group: usize,
    open: bool,
    selected: Option<u16>,
    entries: Vec<(u16, WindowId)>,
    failed: BTreeSet<u16>,
    wheel: f32,
    /// GST-059: the profile maps `group_gauge.{n}.{m}`, so each group is one row and no entries open.
    flat: bool,
    /// GST-059: a click on an unused slot cleared the flat list's selection.
    cleared: bool,
    /// GST-052A: the `world_list` binding names a list control. Each world is a group of its own, one row of the
    /// list in the world list's order; no group names, marks or entries are drawn.
    list: bool,
    /// GST-052B: the classic login's world list and notices sliding in since `ServerList` arrived.
    slide: Option<Slide>,
}

/// GST-052B: the classic login's slide. Each moving group has its own counter c, started together on the frame
/// `ServerList` arrives and grown from the next frame on.
struct Slide {
    started: f64,
    /// The world list's group: c and L, its height.
    list: (f64, f64),
    /// Each shown notice group: c and L, its travel (its width + 3, Q-2280).
    notices: Vec<(f64, f64)>,
}

impl Slide {
    /// GST-052B: one frame's growth, max(2, 5000 × dt × (L − c) ÷ L) px, stopping at L.
    fn advance(counter: &mut (f64, f64), dt: f64) {
        let (c, l) = counter;
        if *l <= 0.0 {
            *c = 0.0;
            return;
        }
        let step = (5000.0 * dt * (*l - *c) / *l).max(2.0);
        *c = (*c + step).min(*l);
    }
}

struct Group {
    name: String,
    worlds: Vec<u16>,
}

impl WorldList {
    pub(in crate::front) fn reset(&mut self) {
        *self = Self {
            failed: std::mem::take(&mut self.failed),
            ..Self::default()
        };
    }

    pub(in crate::front) fn worlds(&self) -> &[WorldSummary] {
        &self.worlds
    }

    pub(in crate::front) fn drop_entries(&mut self, windows: &mut cs_ui::windows::WindowManager) {
        for (_, id) in self.entries.drain(..) {
            windows.drop_window(id);
        }
    }
}

fn pair(profile: &Profile, key: &str, default: [i32; 2]) -> [i32; 2] {
    match profile.list(key) {
        Some([ProfileValue::Int(x), ProfileValue::Int(y)]) => [*x as i32, *y as i32],
        _ => default,
    }
}

fn size([left, top, right, bottom]: Rect) -> [i32; 2] {
    [right.saturating_sub(left), bottom.saturating_sub(top)]
}

impl FrontRuntime {
    fn group_slots(&mut self) -> usize {
        // GST-052A: the list form has no group slots, so their names are never looked up.
        if self.world_list.list {
            return 0;
        }
        let max = self
            .content
            .profile
            .int("front.world_list.max_groups")
            .unwrap_or(20) as usize;
        let Some(window) = self.ui.windows.named_window("login") else {
            return max;
        };
        // An inert window still accepts GST-196 actions.
        if self
            .ui
            .windows
            .window(window)
            .is_none_or(|window| window.tree.root().is_none())
        {
            return max;
        }
        (1..=max)
            .take_while(|n| self.control(window, &format!("group_name.{n}")).is_some())
            .count()
    }

    pub(in crate::front) fn place_world_panels(&mut self, window: WindowId) {
        // GST-052B: the classic login places its groups itself; the layout's places are not used.
        if cs_profile::engine::front::login_classic(&self.content.profile) {
            self.place_classic(window);
            return;
        }
        let [width, height] = self
            .ui
            .windows
            .viewport()
            .map(|pixels| i32::try_from(pixels).unwrap_or(i32::MAX));
        let scale = self.ui.windows.scale();
        let [intro_x, intro_y] =
            pair(&self.content.profile, "front.introduction.offset", [-25, 30]).map(|n| scale.pixels(n));
        let list_offset = scale.pixels(
            self.content
                .profile
                .int("front.world_list.offset_x")
                .unwrap_or(20) as i32,
        );
        let centre_panels = self
            .content
            .profile
            .bool("front.login.centre_panels")
            .unwrap_or(false);
        // GST-052, GST-052A (Q-2132): GST-052 places the world list and introduction windows. A list-form world list
        // names a list control of the login layout instead, which stays where its layout puts it, inside its own
        // group; the introduction, placed beside the world list window, is then left where its layout puts it too.
        let list_form = self.world_list_control(window).is_some();
        let list = self.control(window, "world_list").filter(|_| !list_form);
        let intro = self.control(window, "introduction").filter(|_| !list_form);
        let panel = self.control(window, "panel");
        let notices = (1..=3)
            .filter_map(|i| self.control(window, &format!("notice.{i}")))
            .collect::<Vec<_>>();
        let Some(tree) = self.ui.windows.window_mut(window).map(|window| &mut window.tree) else {
            return;
        };
        let centre = |tree: &mut cs_ui::tree::UiTree, id: NodeId| {
            if let Some(node) = tree.node(id) {
                let [w, h] = size(node.rect);
                translate_to(tree, id, [(width - w) / 2, (height - h) / 2]);
            }
        };
        for notice in notices {
            centre(tree, notice);
        }
        // GST-052, Q-1949: the account panel and the world list are each centred and the introduction stays.
        if centre_panels {
            for id in [panel, list].into_iter().flatten() {
                centre(tree, id);
            }
            return;
        }
        let dimensions =
            |id: Option<NodeId>| id.and_then(|id| tree.node(id)).map_or([0; 2], |n| size(n.rect));
        let [list_w, list_h] = dimensions(list);
        let [intro_w, _] = dimensions(intro);
        let x = (width / 2 - intro_w.saturating_add(list_w) / 2).saturating_add(list_offset);
        let y = (height - list_h) / 2;
        if let Some(list) = list {
            translate_to(tree, list, [x, y]);
        }
        if let Some(intro) = intro {
            translate_to(
                tree,
                intro,
                [
                    x.saturating_add(intro_w / 2).saturating_add(intro_x),
                    y.saturating_add(intro_y),
                ],
            );
        }
    }

    pub(in crate::front) fn set_notices(&mut self, motd: Option<&str>) {
        let literal = self.port.notices();
        self.world_list.notices = if !literal.is_empty() {
            literal.iter().take(3).cloned().collect()
        } else if let Some(id) = motd {
            let text = self.content.strings.resolve(&self.options.language, id);
            let separator = self.content.profile.str("front.notice.separator").unwrap_or("#");
            let mut fields = text.text.split(separator);
            std::iter::from_fn(|| Some((fields.next()?.to_owned(), fields.next()?.to_owned())))
                .take(3)
                .collect()
        } else {
            Vec::new()
        };
        for (title, _) in &mut self.world_list.notices {
            title.retain(|ch| !matches!(ch, '\r' | '\n'));
        }
        // GST-054A: pair 1 fills the last box and pair n (n > 1) box n − 1. No notice, or one, is unaffected.
        if !self.world_list.notices.is_empty()
            && self
                .content
                .profile
                .bool(cs_profile::engine::front::NOTICE_FIRST_LAST)
                .unwrap_or(false)
        {
            self.world_list.notices.rotate_left(1);
        }
    }

    pub(in crate::front) fn install_world_list(
        &mut self,
        mut worlds: Vec<WorldSummary>,
        rulers: Vec<WorldRuler>,
    ) {
        worlds.truncate(64);
        // GST-050A: `population` sorts the worlds by band before grouping, lightest first; the sort is stable, so
        // equal bands keep the order `ServerList` gave.
        if self
            .content
            .profile
            .str(cs_profile::engine::front::WORLD_LIST_ORDER)
            == Some("population")
        {
            worlds.sort_by_key(|world| band_rank(world.population));
        }
        let login = self.ui.windows.named_window("login");
        self.world_list.list = login.is_some_and(|window| self.world_list_control(window).is_some());
        let cap = self.group_slots();
        let flat = !self.world_list.list && self.flat_list(cap);
        let separator = self
            .content
            .profile
            .str("front.world_list.separator")
            .unwrap_or_default();
        let mut groups: Vec<Group> = Vec::new();
        for world in &mut worlds {
            let (group, name) = if separator.is_empty() {
                (world.name.as_str(), world.name.as_str())
            } else {
                world
                    .name
                    .split_once(separator)
                    .unwrap_or((&world.name, &world.name))
            };
            // GST-050A: in a list control (GST-052A) or a flat list (GST-059) every world is its own group, named
            // by its world name; the flat list still has at most its slots.
            if self.world_list.list || flat {
                if self.world_list.list || groups.len() < cap {
                    groups.push(Group {
                        name: name.to_owned(),
                        worlds: vec![world.id],
                    });
                }
            } else if let Some(group) = groups.iter_mut().find(|row| row.name == group) {
                group.worlds.push(world.id);
            } else if groups.len() < cap {
                groups.push(Group {
                    name: group.to_owned(),
                    worlds: vec![world.id],
                });
            }
            world.name = name.to_owned();
        }
        self.world_list.drop_entries(&mut self.ui.windows);
        self.world_list.open = false;
        self.world_list.selected = None;
        self.world_list.flat = flat;
        self.world_list.cleared = false;
        self.world_list.worlds = worlds;
        self.world_list.rulers = rulers;
        self.world_list.group = usize::from(self.last_world_group).min(groups.len().saturating_sub(1));
        self.world_list.groups = groups;
        self.world_list.ready = true;
        let classic = cs_profile::engine::front::login_classic(&self.content.profile);
        // GST-052B: the classic notices have no close control and the world list works while they show.
        self.world_list.notice_open = !classic && !self.world_list.notices.is_empty();
        if let Some(window) = login {
            for n in 1..=cap {
                let text = self
                    .world_list
                    .groups
                    .get(n - 1)
                    .map_or_else(String::new, |group| group.name.clone());
                self.set_role_text(window, &format!("group_name.{n}"), text);
            }
            if self.world_list.flat {
                self.fill_group_gauges(window, cap);
            }
            self.fill_world_rows(window);
            let k = self.world_list.notices.len();
            for (i, (title, body)) in self.world_list.notices.clone().into_iter().enumerate() {
                // GST-052B (Q-2265): each classic notice group holds one pair, read with n = 1.
                let (group, n) = if classic { (i + 1, 1) } else { (k, i + 1) };
                self.set_role_text(window, &format!("notice_title.{group}.{n}"), title);
                self.set_role_text(window, &format!("notice_body.{group}.{n}"), body);
            }
            if classic {
                self.start_classic_slide(window);
            }
        }
        self.refresh_world_panels();
        self.refresh_world_selection();
    }

    /// GST-052B: on `ServerList` the world list's group and the shown notice groups start their slide at c = 0.
    fn start_classic_slide(&mut self, window: WindowId) {
        let extent = |front: &mut Self, role: &str| {
            let node = front.control(window, role)?;
            let rect = front.ui.windows.window(window)?.tree.node(node)?.rect;
            Some(size(rect).map(f64::from))
        };
        let list = extent(self, cs_profile::engine::front::WORLD_PANEL).map_or(0.0, |[_, h]| h);
        // Q-2280: a notice group rests 3 px short of the right edge.
        let inset = f64::from(self.ui.windows.scale().pixels(3));
        let notices = (1..=self.world_list.notices.len())
            .map(|k| {
                (
                    0.0,
                    extent(self, &format!("notice.{k}")).map_or(0.0, |[w, _]| w + inset),
                )
            })
            .collect();
        self.world_list.slide = Some(Slide {
            started: self.time.now,
            list: (0.0, list),
            notices,
        });
        self.place_classic(window);
    }

    /// GST-052B, once per login-screen frame: the sliding groups grow by one frame's step from the frame after
    /// `ServerList` arrived, each stopping at its place.
    pub(in crate::front) fn tick_classic_slide(&mut self) {
        let dt = f64::from(self.time.dt);
        let Some(slide) = &mut self.world_list.slide else {
            return;
        };
        if self.time.now <= slide.started {
            return;
        }
        Slide::advance(&mut slide.list, dt);
        for notice in &mut slide.notices {
            Slide::advance(notice, dt);
        }
        if let Some(window) = self.ui.windows.named_window("login") {
            self.place_classic(window);
        }
    }

    /// GST-052B: the classic login's places in viewport pixels. The world list's group is at x = 0 and y = c − its
    /// height; notice group k has its left edge at W − c (W − its width − 3 at rest) and its top at 42 + ⌊(H − 768) × 7 ÷ 72⌋ +
    /// 171 × (k − 1) (Q-2274, Q-2280: in integers, so 1200 high gives 84);
    /// `rights` is at x = (W − its width) ÷ 2, y = H − its height − 20.
    fn place_classic(&mut self, window: WindowId) {
        let [width, height] = self
            .ui
            .windows
            .viewport()
            .map(|pixels| i32::try_from(pixels).unwrap_or(i32::MAX));
        let scale = self.ui.windows.scale();
        let list = self.control(window, cs_profile::engine::front::WORLD_PANEL);
        let rights = self.control(window, cs_profile::engine::front::RIGHTS);
        let notices = (1..=cs_profile::engine::front::MAX_NOTICES)
            .map(|k| self.control(window, &format!("notice.{k}")))
            .collect::<Vec<_>>();
        let (list_c, notice_c) = self.world_list.slide.as_ref().map_or_else(
            || (0.0, Vec::new()),
            |slide| (slide.list.0, slide.notices.iter().map(|(c, _)| *c).collect()),
        );
        let Some(tree) = self.ui.windows.window_mut(window).map(|window| &mut window.tree) else {
            return;
        };
        let dimensions = |tree: &cs_ui::tree::UiTree, id: NodeId| tree.node(id).map(|node| size(node.rect));
        if let Some(id) = list
            && let Some([_, h]) = dimensions(tree, id)
        {
            translate_to(tree, id, [0, (list_c as i32).saturating_sub(h)]);
        }
        let first = scale
            .pixels(42)
            .saturating_add(((i64::from(height) - 768) * 7).div_euclid(72) as i32);
        for (k, id) in notices.into_iter().enumerate() {
            let Some(id) = id else { continue };
            let c = notice_c.get(k).copied().unwrap_or(0.0) as i32;
            let top = first.saturating_add(scale.pixels(171).saturating_mul(k as i32));
            translate_to(tree, id, [width.saturating_sub(c), top]);
        }
        if let Some(id) = rights
            && let Some([w, h]) = dimensions(tree, id)
        {
            translate_to(
                tree,
                id,
                [
                    (width - w) / 2,
                    height.saturating_sub(h).saturating_sub(scale.pixels(20)),
                ],
            );
        }
    }

    pub(in crate::front) fn refresh_world_panels(&mut self) {
        if let Some(window) = self.ui.windows.named_window("login")
            && cs_profile::engine::front::login_classic(&self.content.profile)
        {
            // GST-052B: until `ServerList` only the account panel shows; then the world list and one notice group
            // per pair show together.
            let show = self.world_list.ready;
            self.hide_role(window, cs_profile::engine::front::WORLD_PANEL, !show);
            self.hide_role(window, "world_list", !show);
            self.hide_role(window, "introduction", !show);
            for k in 1..=cs_profile::engine::front::MAX_NOTICES {
                self.hide_role(
                    window,
                    &format!("notice.{k}"),
                    !show || k > self.world_list.notices.len(),
                );
            }
        } else if let Some(window) = self.ui.windows.named_window("login") {
            let show = self.world_list.ready && !self.world_list.notice_open;
            self.hide_role(window, "world_list", !show);
            self.hide_role(window, "introduction", !show);
            for k in 1..=3 {
                self.hide_role(
                    window,
                    &format!("notice.{k}"),
                    !self.world_list.notice_open || k != self.world_list.notices.len(),
                );
            }
        }
    }

    pub(in crate::front) fn close_notice(&mut self) -> bool {
        if !self.world_list.notice_open {
            return false;
        }
        self.world_list.notice_open = false;
        self.refresh_world_panels();
        true
    }

    fn selected_group_worlds(&self) -> &[u16] {
        if self.world_list.cleared {
            return &[];
        }
        self.world_list
            .groups
            .get(self.world_list.group)
            .map_or(&[], |group| &group.worlds)
    }

    /// GST-059: the list is flat when the profile maps a `group_gauge.{n}.{m}` role; the role has no default path.
    fn flat_list(&self, slots: usize) -> bool {
        (1..=slots).any(|n| {
            cs_profile::engine::front::screen_path(
                &self.content.profile,
                "login",
                &format!("group_gauge.{n}.1"),
            )
            .is_some_and(|path| !path.is_empty())
        })
    }

    /// GST-052A: the `world_list` role's control when it is a list control, the list form of the world list.
    fn world_list_control(&mut self, window: WindowId) -> Option<NodeId> {
        let node = self.control(window, "world_list")?;
        let tree = &self.ui.windows.window(window)?.tree;
        matches!(tree.node(node)?.control, ControlState::List(_)).then_some(node)
    }

    /// GST-052A: the list form's rows are the worlds' names in the world list's order, with no group names or
    /// marks; the rows start at the top.
    fn fill_world_rows(&mut self, window: WindowId) {
        if !self.world_list.list {
            return;
        }
        let rows = self
            .world_list
            .groups
            .iter()
            .map(|group| Row::new(group.name.clone()))
            .collect();
        if let Some(node) = self.world_list_control(window)
            && let Some(node) = self
                .ui
                .windows
                .window_mut(window)
                .and_then(|window| window.tree.node_mut(node))
            && let ControlState::List(list) = &mut node.control
        {
            list.set_rows(rows);
            list.set_first_row(0);
        }
    }

    /// GST-052A: the list control shows the selected row, none while the selection is cleared.
    fn sync_world_rows(&mut self, window: WindowId) {
        let selected = (!self.world_list.cleared && self.world_list.group < self.world_list.groups.len())
            .then_some(self.world_list.group);
        if let Some(node) = self.world_list_control(window)
            && let Some(node) = self
                .ui
                .windows
                .window_mut(window)
                .and_then(|window| window.tree.node_mut(node))
            && let ControlState::List(list) = &mut node.control
        {
            list.set_selected(selected);
        }
    }

    /// GST-059: slot n lights `group_gauge.{n}.1` … `.k` for its group's first world and hides the rest; an unused
    /// slot hides them all. The scan of m stops at the first role that does not resolve.
    fn fill_group_gauges(&mut self, window: WindowId, slots: usize) {
        for n in 1..=slots {
            let lit = self
                .world_list
                .groups
                .get(n - 1)
                .and_then(|group| group.worlds.first())
                .and_then(|&id| self.world_list.worlds.iter().find(|row| row.id == id))
                .map_or(0, |world| self.gauge_step(world));
            for m in 1..=cs_formats::layout::MAX_NODES as i64 {
                let Some(node) = self.role_node_mut(window, &format!("group_gauge.{n}.{m}")) else {
                    break;
                };
                node.hidden = m > lit;
            }
        }
    }

    /// GST-055: the gauge image number of a world's population band; none (0) in maintenance.
    fn gauge_step(&self, world: &WorldSummary) -> i64 {
        let (band, default) = match world.population {
            Population::Low => ("low", 1),
            Population::Medium => ("medium", 4),
            Population::High => ("high", 8),
            Population::Full => ("full", 12),
        };
        if world.status == WorldStatus::Maintenance {
            0
        } else {
            self.content
                .profile
                .int(&format!("front.world_entry.gauge.{band}"))
                .unwrap_or(default)
        }
    }

    fn refresh_world_selection(&mut self) {
        let Some(window) = self.ui.windows.named_window("login") else {
            return;
        };
        let profile = &self.content.profile;
        let selected_colour = profile
            .int("front.world_list.selected_colour")
            .unwrap_or(0xff00_ff00) as u32;
        let colour = profile.int("front.world_list.colour").unwrap_or(0xffff_ffff) as u32;
        for n in 1..=self.group_slots() {
            let selected = n - 1 == self.world_list.group
                && self.world_list.groups.get(n - 1).is_some()
                && !self.world_list.cleared;
            self.colour_role(
                window,
                &format!("group_name.{n}"),
                if selected { selected_colour } else { colour },
            );
            // A mark may be any kind of control (GST-040's role table), so a hidden mark sets the push
            // buttons inside it back to normal (UIS-030, Q-2088).
            for side in ["left", "right"] {
                self.hide_role(window, &format!("group_mark_{side}.{n}"), !selected);
            }
        }
        for (world, entry) in self.world_list.entries.clone() {
            self.colour_role(
                entry,
                "name",
                if Some(world) == self.world_list.selected {
                    selected_colour
                } else {
                    colour
                },
            );
        }
        if self.world_list.list {
            self.sync_world_rows(window);
        }
        self.refresh_introduction(window);
        self.update_world_connect();
    }

    fn colour_role(&mut self, window: WindowId, role: &str, colour: u32) {
        if let Some(node) = self.role_node_mut(window, role)
            && let NodeKind::Text(text) = &mut node.kind
        {
            text.colour = colour;
        }
    }

    fn refresh_introduction(&mut self, window: WindowId) {
        let world = self
            .world_list
            .selected
            .or_else(|| self.selected_group_worlds().first().copied());
        let nations = self.content.profile.front_data().creation.nation_ids();
        let default = self
            .content
            .profile
            .str("front.introduction.default")
            .unwrap_or("front.introduction.default");
        let default = self.content.format(&self.options.language, default, &[]);
        for nation in nations {
            let mut label = self.nation_string(nation, "king_label");
            let ruler = self
                .world_list
                .rulers
                .iter()
                .find(|row| Some(row.world) == world && u32::from(row.nation) == nation);
            let introduction = ruler
                .filter(|row| !row.introduction.is_empty())
                .map_or_else(|| default.clone(), |row| row.introduction.clone());
            if let Some(ruler) = ruler.filter(|row| !row.name.is_empty()) {
                if !label.is_empty() && !label.ends_with(char::is_whitespace) {
                    label.push(' ');
                }
                label.push_str(&ruler.name);
            }
            self.set_role_text(window, &format!("king.{nation}"), label);
            self.set_role_text(window, &format!("intro_text.{nation}"), introduction);
        }
    }

    pub(in crate::front) fn update_world_connect(&mut self) {
        let enabled = if self.world_list.flat || self.world_list.list {
            !self.selected_group_worlds().is_empty()
        } else {
            self.world_list.open
        } && self.login.world_target.is_none();
        if let Some(window) = self.ui.windows.named_window("login")
            && let Some(node) = self.role_node_mut(window, "connect")
        {
            node.button_visual = if enabled {
                ButtonVisual::Normal
            } else {
                ButtonVisual::Disabled
            };
        }
    }

    fn open_world_group(&mut self, open: bool, select_first: bool) {
        self.world_list.drop_entries(&mut self.ui.windows);
        self.world_list.open = open && !self.selected_group_worlds().is_empty();
        self.world_list.selected = None;
        if self.world_list.open {
            if select_first {
                self.world_list.selected = self.selected_group_worlds().first().copied();
            }
            let nation = self.default_nation();
            // GST-055 (Q-2050): the entries belong to `login`, so raising it keeps them in front of it.
            let login = self.ui.windows.named_window("login");
            for world in self.selected_group_worlds().to_vec() {
                if let Some(id) = self.ui.windows.instantiate_layout("world_entry", nation) {
                    self.ui.windows.set_owner(id, login);
                    self.ui.windows.show(id, true);
                    self.init_world_entry(id, world);
                    self.world_list.entries.push((world, id));
                }
            }
            self.place_world_entries();
        }
        self.refresh_world_selection();
    }

    pub(in crate::front) fn place_world_entries(&mut self) {
        let windows = &mut self.ui.windows;
        let [width, height] = windows.viewport().map(|n| n.min(i32::MAX as u32) as i32);
        let scale = windows.scale();
        let profile = &self.content.profile;
        let [x, y] = pair(profile, "front.world_entry.origin", [-40, -245]);
        let step = profile.int("front.world_entry.entry_step").unwrap_or(24) as i32;
        let group_step = profile.int("front.world_entry.group_step").unwrap_or(25) as i32;
        let group_y = y + self.world_list.group as i32 * group_step;
        for (i, &(_, id)) in self.world_list.entries.iter().enumerate() {
            if let Some(entry) = windows.window(id) {
                let [w, h] = size(entry.rect());
                windows.move_to(
                    id,
                    [
                        (width - w).div_euclid(2).saturating_add(scale.pixels(x)),
                        (height - h)
                            .div_euclid(2)
                            .saturating_add(scale.pixels(group_y + i as i32 * step)),
                    ],
                );
            }
        }
    }

    fn init_world_entry(&mut self, window: WindowId, world: u16) {
        let Some(world) = self.world_list.worlds.iter().find(|row| row.id == world) else {
            return;
        };
        let gauge = self.gauge_step(world);
        let name = world.name.clone();
        self.set_role_text(window, "name", name);
        for n in 1..=cs_formats::layout::MAX_NODES as i64 {
            let Some(node) = self.role_node_mut(window, &format!("gauge.{n}")) else {
                break;
            };
            node.hidden = n != gauge;
        }
    }

    fn move_world_list(&mut self, direction: Direction, count: u32) {
        let offset = i64::from(count) * if direction == Direction::Up { -1 } else { 1 };
        if self.world_list.open {
            let worlds = self.selected_group_worlds();
            let current = self
                .world_list
                .selected
                .and_then(|id| worlds.iter().position(|&world| world == id));
            let base = current.map_or(if direction == Direction::Up { 0 } else { -1 }, |index| {
                index as i64
            });
            self.world_list.selected = worlds
                .get((base + offset).rem_euclid(worlds.len() as i64) as usize)
                .copied();
        } else if !self.world_list.groups.is_empty() {
            // GST-059: with the flat list's selection cleared, Down starts at the first group and Up at the last.
            let base = if self.world_list.cleared {
                if direction == Direction::Up { 0 } else { -1 }
            } else {
                self.world_list.group as i64
            };
            self.world_list.cleared = false;
            self.world_list.group = (base + offset).rem_euclid(self.world_list.groups.len() as i64) as usize;
        }
        self.refresh_world_selection();
    }

    /// GST-059's input on the flat list: a slot click selects its group (an unused slot clears the selection), a
    /// double click, `connect` or Enter connects to the selected group's first world, Up / Down and the wheel move
    /// through the groups, and Right, Left, Page Up and Page Down do nothing.
    fn flat_world_action(&mut self, action: ScreenAction) -> bool {
        use ScreenAction::*;
        match action {
            WorldListSelectGroup { group } if group < self.world_list.groups.len() => {
                self.world_list.group = group;
                self.world_list.cleared = false;
                self.refresh_world_selection();
            }
            WorldListSelectGroup { group } if group < self.group_slots() => {
                self.world_list.cleared = true;
                self.refresh_world_selection();
            }
            WorldListConnect { world } => {
                if self.world_list.failed.contains(&world) {
                    return false;
                }
                let Some(group) = self
                    .world_list
                    .groups
                    .iter()
                    .position(|group| group.worlds.contains(&world))
                else {
                    return false;
                };
                self.world_list.group = group;
                self.world_list.cleared = false;
                self.refresh_world_selection();
                return self.connect_world(world);
            }
            WorldListConnectButton | WorldListEnter => {
                return self
                    .selected_group_worlds()
                    .first()
                    .copied()
                    .is_some_and(|world| self.connect_world(world));
            }
            WorldListMove { direction } => self.move_world_list(direction, 1),
            WorldListWheel { notches } if notches != 0 => self.move_world_list(
                if notches > 0 {
                    Direction::Up
                } else {
                    Direction::Down
                },
                notches.unsigned_abs(),
            ),
            // GST-052A, GST-057: Page Up / Page Down select the list's first / last row.
            WorldListJump { edge } if self.world_list.list && !self.world_list.groups.is_empty() => {
                self.world_list.group = match edge {
                    ListEdge::First => 0,
                    ListEdge::Last => self.world_list.groups.len() - 1,
                };
                self.world_list.cleared = false;
                self.refresh_world_selection();
            }
            _ => return false,
        }
        true
    }

    pub(in crate::front) fn world_action(&mut self, action: ScreenAction) -> bool {
        use ScreenAction::*;
        if !self.world_list.ready || self.world_list.notice_open || self.login.world_target.is_some() {
            return false;
        }
        if self.world_list.flat || self.world_list.list {
            return self.flat_world_action(action);
        }
        match action {
            WorldListSelectGroup { group } if group < self.world_list.groups.len() => {
                self.world_list.group = group;
                self.open_world_group(true, false);
            }
            WorldListSelectWorld { world }
                if self.world_list.open && self.selected_group_worlds().contains(&world) =>
            {
                self.world_list.selected = Some(world);
                self.refresh_world_selection();
            }
            WorldListConnect { world } => {
                if self.world_list.failed.contains(&world) {
                    return false;
                }
                let Some(group) = self
                    .world_list
                    .groups
                    .iter()
                    .position(|group| group.worlds.contains(&world))
                else {
                    return false;
                };
                if group != self.world_list.group || !self.world_list.open {
                    self.world_list.group = group;
                    self.open_world_group(true, false);
                }
                if self.world_list.selected != Some(world) {
                    self.world_list.selected = Some(world);
                    self.refresh_world_selection();
                }
                return self.connect_world(world);
            }
            WorldListConnectButton if self.world_list.open => {
                return self
                    .world_list
                    .selected
                    .or_else(|| self.selected_group_worlds().first().copied())
                    .is_some_and(|world| self.connect_world(world));
            }
            WorldListOpenGroup => self.open_world_group(true, true),
            WorldListCloseGroup => self.open_world_group(false, false),
            WorldListMove { direction } => self.move_world_list(direction, 1),
            WorldListWheel { notches } if notches != 0 => self.move_world_list(
                if notches > 0 {
                    Direction::Up
                } else {
                    Direction::Down
                },
                notches.unsigned_abs(),
            ),
            WorldListJump { edge } => {
                if self.world_list.open {
                    self.world_list.selected = match edge {
                        ListEdge::First => self.selected_group_worlds().first(),
                        ListEdge::Last => self.selected_group_worlds().last(),
                    }
                    .copied();
                    self.refresh_world_selection();
                }
            }
            WorldListEnter => {
                if let Some(world) = self.world_list.selected {
                    return self.connect_world(world);
                }
                self.open_world_group(true, true);
            }
            _ => return false,
        }
        true
    }

    fn connect_world(&mut self, id: u16) -> bool {
        if self.world_list.failed.contains(&id) {
            return false;
        }
        let Some(world) = self.world_list.worlds.iter().find(|world| world.id == id) else {
            return false;
        };
        let failure = match (world.population, world.status) {
            (Population::Full, _) => Some("world.full"),
            (_, WorldStatus::Locked | WorldStatus::Maintenance) => Some("world.closed"),
            _ => None,
        };
        if let Some(role) = failure {
            self.post_box(role, &[]);
        } else if !self.login_connected && self.login.kept.is_none() {
            self.return_to_account();
        } else {
            self.login.world_target = Some(id);
            self.post_box("world.connecting", &[]);
            self.update_world_connect();
            if self.login_connected {
                self.request_world_ticket();
            } else {
                self.start_reentry();
            }
        }
        true
    }

    pub(in crate::front) fn request_world_ticket(&mut self) {
        if let Some(world) = self.login.world_target {
            let _ = self.queue_front(SessionRole::Login, ClientMessage::SelectServer { world });
        }
    }

    pub(in crate::front) fn finish_world_login(&mut self, success: bool, failed: bool) {
        if let Some(world) = self.login.world_target.take() {
            if success {
                self.last_world_group = self.world_list.group as u8;
                self.commands
                    .push(FrontCommand::SaveWorldGroup(self.last_world_group));
            }
            if failed {
                self.world_list.failed.insert(world);
            }
        }
        self.update_world_connect();
    }

    pub(in crate::front) fn world_name(&self) -> String {
        self.login
            .world_target
            .and_then(|id| self.world_list.worlds.iter().find(|row| row.id == id))
            .map_or_else(String::new, |world| world.name.clone())
    }

    pub(in crate::front) fn refuse_world(&mut self, role: &str, code: u64, failed: bool) {
        let name = self.world_name();
        self.close_session(SessionRole::World);
        self.clear_boxes();
        self.finish_world_login(false, failed);
        self.post_box(
            role,
            &[("server", Value::Text(&name)), ("code", Value::UInt(code))],
        );
    }

    pub(in crate::front) fn world_list_key(&self, key: &NamedKey) -> Option<ScreenAction> {
        use ScreenAction::*;
        if self.world_list.notice_open {
            return (*key == NamedKey::Enter).then_some(NoticeClose);
        }
        if !self.world_list.ready {
            return None;
        }
        if self.world_list.flat
            && matches!(
                key,
                NamedKey::ArrowRight | NamedKey::ArrowLeft | NamedKey::PageUp | NamedKey::PageDown
            )
        {
            return None;
        }
        // GST-052A: the list form has no groups to open or close.
        if self.world_list.list
            && matches!(key, NamedKey::ArrowRight | NamedKey::ArrowLeft | NamedKey::Escape)
        {
            return None;
        }
        Some(match key {
            NamedKey::ArrowUp => WorldListMove {
                direction: Direction::Up,
            },
            NamedKey::ArrowDown => WorldListMove {
                direction: Direction::Down,
            },
            NamedKey::ArrowRight => WorldListOpenGroup,
            NamedKey::ArrowLeft | NamedKey::Escape => WorldListCloseGroup,
            NamedKey::PageUp => WorldListJump {
                edge: ListEdge::First,
            },
            NamedKey::PageDown => WorldListJump { edge: ListEdge::Last },
            NamedKey::Enter => WorldListEnter,
            _ => return None,
        })
    }

    pub(in crate::front) fn world_list_input(&mut self, window: WindowId, frame: &UiFrame) {
        if self.world_list.notice_open {
            let k = self.world_list.notices.len();
            if let Some(node) = self.control(window, &format!("notice_close.{k}"))
                && clicked(frame, node)
            {
                self.queue_action(ScreenAction::NoticeClose);
            }
            return;
        }
        if !self.world_list.ready || self.login.world_target.is_some() {
            return;
        }
        // GST-052A: a click on a row selects it, and a double click connects to its world. The list moves its own
        // selection under a wheel over it, which then stands for the wheel.
        let mut list_moved = false;
        if self.world_list.list
            && let Some(list) = self.world_list_control(window)
        {
            for event in &frame.events {
                match *event {
                    UiEvent::SelectionChanged {
                        node,
                        selected: Some(row),
                    } if node == list => {
                        list_moved = true;
                        self.queue_action(ScreenAction::WorldListSelectGroup { group: row });
                    }
                    UiEvent::RowDoubleClick { node, row } if node == list => {
                        if let Some(&world) = self
                            .world_list
                            .groups
                            .get(row)
                            .and_then(|group| group.worlds.first())
                        {
                            self.queue_action(ScreenAction::WorldListConnect { world });
                        }
                        return;
                    }
                    _ => {}
                }
            }
        }
        let [_, wheel] = frame.input.wheel;
        if list_moved {
            self.world_list.wheel = 0.0;
        } else if wheel.is_finite() && wheel != 0.0 {
            self.world_list.wheel += wheel;
            let notches = self.world_list.wheel.trunc();
            self.world_list.wheel -= notches;
            if notches != 0.0 {
                self.queue_action(ScreenAction::WorldListWheel {
                    notches: notches as i32,
                });
            }
        }
        let slots = if self.world_list.flat || self.world_list.list {
            self.group_slots()
        } else {
            self.world_list.groups.len()
        };
        for group in 0..slots {
            if let Some(node) = self.control(window, &format!("group_name.{}", group + 1))
                && clicked(frame, node)
            {
                self.queue_action(ScreenAction::WorldListSelectGroup { group });
                return;
            }
            // GST-059: a double click on a used slot connects to its group's first world.
            if self.world_list.flat
                && let Some(node) = self.control(window, &format!("group_name.{}", group + 1))
                && double_clicked(frame, node)
                && let Some(&world) = self
                    .world_list
                    .groups
                    .get(group)
                    .and_then(|row| row.worlds.first())
            {
                self.queue_action(ScreenAction::WorldListConnect { world });
                return;
            }
        }
        if let Some(node) = self.control(window, "connect")
            && clicked(frame, node)
        {
            self.queue_action(ScreenAction::WorldListConnectButton);
            return;
        }
        let world = frame.input.cursor.and_then(|pointer| {
            self.ui.windows.visible().find_map(|(id, window)| {
                if !window.tree.hit_root(pointer) {
                    return None;
                }
                self.world_list
                    .entries
                    .iter()
                    .find_map(|&(world, entry)| (entry == id).then_some(world))
            })
        });
        if (frame.input.left.press || frame.input.left.double)
            && let Some(world) = world
        {
            self.queue_action(ScreenAction::WorldListSelectWorld { world });
            if frame.input.left.double {
                self.queue_action(ScreenAction::WorldListConnect { world });
            }
        }
    }
}

/// GST-050A: population bands from the lightest.
fn band_rank(band: Population) -> u8 {
    match band {
        Population::Low => 0,
        Population::Medium => 1,
        Population::High => 2,
        Population::Full => 3,
    }
}

fn double_clicked(frame: &UiFrame, id: NodeId) -> bool {
    frame
        .events
        .iter()
        .any(|event| matches!(event, UiEvent::DoubleClick { node } if *node == id))
}

pub(super) fn clicked(frame: &UiFrame, id: NodeId) -> bool {
    frame
        .events
        .iter()
        .any(|event| matches!(event, UiEvent::Click { node } if *node == id))
}

pub(super) fn translate_to(tree: &mut cs_ui::tree::UiTree, id: NodeId, [x, y]: [i32; 2]) {
    let Some(node) = tree.node(id) else { return };
    let [left, top, _, _] = node.rect;
    let dx = x.saturating_sub(left);
    let dy = y.saturating_sub(top);
    let mut pending = vec![id];
    while let Some(id) = pending.pop() {
        if let Some(node) = tree.node_mut(id) {
            pending.extend_from_slice(node.children());
            for rect in std::iter::once(&mut node.rect)
                .chain(node.drag.iter_mut())
                .chain(node.hit.iter_mut())
            {
                let [l, t, r, b] = *rect;
                *rect = [
                    l.saturating_add(dx),
                    t.saturating_add(dy),
                    r.saturating_add(dx),
                    b.saturating_add(dy),
                ];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use cs_formats::layout;
    use cs_profile::{
        Profile, ProfileSource,
        engine::{engine_tables, front::SCREENS_FILE, profile_schema},
    };
    use cs_testdata::front::login;
    use cs_ui::tree::ButtonVisual;

    use crate::front::{
        FrontOptions, FrontRuntime,
        messages::{Population, WorldStatus, WorldSummary},
        roles::FrontContent,
        stub::StubConfig,
    };

    /// GST-052A (Q-2132): with `world_list` bound to a list control, each world list that arrives fills the rows
    /// anew with its worlds' names in order, and the selection follows the new rows.
    #[test]
    fn gst_052a_q2132_a_new_world_list_refills_the_rows() {
        use cs_formats::layout::NodeKind;
        use cs_ui::controls::ControlState;

        let mut source = login::source(false, false).unwrap();
        let mut root = layout::read(&source.read("ui/login.cslayout", 1 << 20).unwrap()).unwrap();
        let list = root
            .root
            .children
            .iter_mut()
            .find(|node| node.id == "world_list")
            .unwrap();
        let font = list
            .children
            .iter()
            .find_map(|node| match &node.kind {
                NodeKind::Text(text) => Some(text.font.clone()),
                _ => None,
            })
            .unwrap();
        list.children.clear();
        list.kind = NodeKind::List {
            font,
            row_colour: 0xffff_ffff,
        };
        source.insert("ui/login.cslayout", layout::write(&root).unwrap());

        let schema = profile_schema().unwrap();
        let tables = engine_tables().unwrap();
        let profile = Profile::load(&source, &schema, &tables).unwrap();
        let mut front = FrontRuntime::new(
            FrontOptions::default(),
            Profile::defaults(&schema, &tables),
            FrontContent::load(profile, &source),
            Box::new(StubConfig::default().into_port(3, "|").unwrap()),
        )
        .unwrap();
        front.enter_login();
        let world = |id: u16, name: &str| WorldSummary {
            id,
            name: name.into(),
            population: Population::Low,
            status: WorldStatus::Open,
            characters: 0,
        };
        let rows = |front: &FrontRuntime| {
            let window = front.ui.windows.named_window("login").unwrap();
            let tree = &front.ui.windows.window(window).unwrap().tree;
            let ControlState::List(list) = &tree.node(tree.find(["world_list"]).unwrap()).unwrap().control
            else {
                panic!("expected a list control");
            };
            let names: Vec<_> = list.rows().iter().map(|row| row.text.clone()).collect();
            (names, list.selected())
        };

        front.install_world_list(
            vec![world(7, "A|seven"), world(3, "B|three"), world(5, "A|five")],
            Vec::new(),
        );
        assert!(front.world_list.list);
        assert_eq!(
            rows(&front),
            (vec!["seven".into(), "three".into(), "five".into()], Some(0))
        );
        front.world_list.group = 2;
        front.refresh_world_selection();
        assert_eq!(rows(&front).1, Some(2));

        front.install_world_list(vec![world(9, "nine"), world(8, "eight")], Vec::new());
        assert_eq!(rows(&front), (vec!["nine".into(), "eight".into()], Some(0)));
    }

    /// GST-056, UIS-030 (Q-2088): a group mark may be a window. When its slot loses the selection the mark is
    /// hidden, and a push button inside it that was hovered or pressed is normal again.
    #[test]
    fn gst_056_q2088_a_hidden_group_mark_sets_its_buttons_back_to_normal() {
        let mut source = login::source(false, false).unwrap();
        let mut root = layout::read(&source.read("ui/login.cslayout", 1 << 20).unwrap()).unwrap();
        let list = root
            .root
            .children
            .iter_mut()
            .find(|node| node.id == "world_list")
            .unwrap();
        let mut button = list
            .children
            .iter()
            .find(|node| node.id == "connect")
            .unwrap()
            .clone();
        button.id = "pick".into();
        button.rect = [0, 50, 40, 60];
        let mut mark = list.clone();
        mark.id = "mark_2".into();
        mark.rect = [0, 50, 40, 60];
        mark.children = vec![button];
        list.children.push(mark);
        source.insert("ui/login.cslayout", layout::write(&root).unwrap());
        source.insert(
            SCREENS_FILE,
            "[login]\n'group_mark_left.2' = 'world_list/mark_2'\n",
        );

        let schema = profile_schema().unwrap();
        let tables = engine_tables().unwrap();
        let profile = Profile::load(&source, &schema, &tables).unwrap();
        let mut front = FrontRuntime::new(
            FrontOptions::default(),
            Profile::defaults(&schema, &tables),
            FrontContent::load(profile, &source),
            Box::new(StubConfig::default().into_port(3, "|").unwrap()),
        )
        .unwrap();
        front.enter_login();
        let world = |id: u16, name: &str| WorldSummary {
            id,
            name: name.into(),
            population: Population::Low,
            status: WorldStatus::Open,
            characters: 0,
        };
        front.install_world_list(vec![world(1, "A|one"), world(2, "B|two")], Vec::new());
        let window = front.ui.windows.named_window("login").unwrap();
        let find = |front: &FrontRuntime, path: &str| {
            let tree = &front.ui.windows.window(window).unwrap().tree;
            tree.find(path.split('/')).unwrap()
        };
        let [mark, pick] = ["world_list/mark_2", "world_list/mark_2/pick"].map(|path| find(&front, path));

        for visual in [ButtonVisual::Hover, ButtonVisual::Pressed] {
            front.world_list.group = 1;
            front.refresh_world_selection();
            let tree = &mut front.ui.windows.window_mut(window).unwrap().tree;
            assert!(
                !tree.node(mark).unwrap().hidden,
                "the selected slot shows its mark"
            );
            tree.node_mut(pick).unwrap().button_visual = visual;

            front.world_list.group = 0;
            front.refresh_world_selection();
            let tree = &front.ui.windows.window(window).unwrap().tree;
            assert!(
                tree.node(mark).unwrap().hidden,
                "another slot's selection hides the mark"
            );
            assert_eq!(
                tree.node(pick).unwrap().button_visual,
                ButtonVisual::Normal,
                "{visual:?}"
            );
        }
    }
}
