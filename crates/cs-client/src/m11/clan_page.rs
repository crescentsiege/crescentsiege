//! Clan and alliance status pages, member selection and shared scrolling.

use cs_formats::table::Value as Column;
use cs_ui::{
    NodeId, UiEvent, UiFrame,
    controls::{ControlState, list::Row},
    text::TextMetrics,
    windows::WindowManager,
};

use super::*;
use cs_profile::engine::ui_bindings::social::{ALLIANCE_WINDOW, CLAN_WINDOW};

const MEMBER_COLUMNS: [&str; 4] = [
    "List_clan_Grade",
    "List_clan_ChrID",
    "List_clan_Level",
    "List_clan_Job",
];
const ALLIANCE_COLUMNS: [&str; 2] = ["list_member", "list_count"];
const CLAN_PAGES: [&str; 2] = ["clan", "clan_alt"];
const ALLIANCE_PAGES: [&str; 2] = ["alliance_leader", "alliance_member"];
const DIALOGS: [&str; 6] = [
    "clan_points",
    "clan_points_menu",
    "clan_donations",
    "clan_points_method",
    "clan_transfer",
    "clan_name",
];

impl State {
    pub(in crate::front) fn escape(&self, ui: &mut WindowManager) -> bool {
        if Self::dismiss_dialog(ui)
            || self.window.escape(ui)
            || self.ally_window.escape(ui)
            || self.rankings.board.escape(ui)
        {
            return true;
        }
        if self.page.is_some()
            && let Some(status) = ui.named_window("status")
            && ui.focused().is_some_and(|focus| {
                focus == status
                    || ui
                        .window(focus)
                        .is_some_and(|window| self.page == Some(window.name()))
            })
        {
            ui.hide(status);
            return true;
        }
        false
    }

    pub(in crate::front) fn dismiss_dialog(ui: &mut WindowManager) -> bool {
        let top = ui
            .visible()
            .find(|(_, window)| DIALOGS.contains(&window.name()) && window.accepts_input())
            .map(|(id, _)| id);
        if let Some(id) = top {
            ui.hide(id);
        }
        top.is_some()
    }
}

impl FrontRuntime {
    pub(in crate::front) fn open_clan_page(&mut self) {
        // CSC-025 (Q-2425): with `clans.window` the clan window shows in place of the pages.
        if self.clan_window_open() {
            return;
        }
        let page = self.clan_page();
        if self.clan_switch_tab(page) {
            self.clan_sync_page();
        }
    }

    pub(super) fn clan_sync_page(&mut self) {
        let tab = self
            .hud
            .as_ref()
            .and_then(|hud| hud.item_info.status.tab())
            .map(str::to_owned);
        self.clan_window_sync(tab.as_deref().is_some_and(|name| CLAN_PAGES.contains(&name)));
        // CSC-052 (Q-2447): with `alliances.window` the alliance window shows in place of the pages.
        self.alliance_window_sync(tab.as_deref().is_some_and(|name| ALLIANCE_PAGES.contains(&name)));
        let mut page = tab.as_deref().filter(|name| {
            self.clan_visible("status") && (CLAN_PAGES.contains(name) || ALLIANCE_PAGES.contains(name))
        });
        if let Some(old) = page {
            let desired = if CLAN_PAGES.contains(&old) || !self.clan_can_view_alliance() {
                self.clan_page()
            } else {
                self.clan_alliance_page()
            };
            if old != desired && self.clan_switch_tab(desired) {
                page = Some(desired);
            }
        }
        if self.clan.page != page {
            self.clan.page = page.and_then(|name| {
                CLAN_PAGES
                    .into_iter()
                    .chain(ALLIANCE_PAGES)
                    .find(|page| *page == name)
            });
            match self.clan.page {
                Some(page) if CLAN_PAGES.contains(&page) => self.clan_members_request(false),
                Some(_) => self.clan_alliance_request(),
                None => {}
            }
        }
        self.clan_tabs();
        if let Some(page) = self.clan.page {
            self.clan_render_page(page);
            self.clan_alliance_symbols(page);
        }
    }

    pub(crate) fn clan_page(&self) -> &'static str {
        if self.clan_feature("alt_page")
            || self
                .clan
                .record
                .as_ref()
                .is_some_and(|record| record.alliance != 0)
        {
            "clan_alt"
        } else {
            "clan"
        }
    }

    fn clan_alliance_page(&self) -> &'static str {
        if self.clan.record.as_ref().is_some_and(|record| {
            record.alliance_leader || (record.alliance == 0 && self.clan_permission("alliance"))
        }) {
            "alliance_leader"
        } else {
            "alliance_member"
        }
    }

    pub(super) fn clan_can_view_alliance(&self) -> bool {
        self.clan_feature("alliance")
            || self
                .clan
                .record
                .as_ref()
                .is_some_and(|record| record.alliance != 0)
    }

    fn clan_switch_tab(&mut self, name: &str) -> bool {
        let Some(page) = self.clan_window(name) else {
            return false;
        };
        let Some(hud) = &mut self.hud else { return false };
        let ui = &mut self.ui.windows;
        let Some(frame) = hud.item_windows.id("status") else {
            return false;
        };
        if ui.window(frame).and_then(|window| window.tree.root()).is_none() {
            return false;
        }
        ui.show(frame, true);
        hud.item_info
            .status
            .select_m11_tab(&hud.item_windows, ui, name, page);
        true
    }

    fn clan_tabs(&mut self) {
        let alternate = self.clan_page() == "clan_alt";
        let selected = self.clan.page.is_some();
        let Some(ids) = self.clan_tab_ids() else { return };
        if let Some(tree) = self.clan_tree("status") {
            // UIS-030A (#234): the look goes with the checked state (UIS-030's own rule keeps hover, a held press and
            // the disabled picture), so a tab authored as a toggle that a click flipped draws as the selection is. With
            // a second button the shown one of the pair is the selection and neither stays checked; without one the
            // shown tab is checked while selected, and the hidden one never.
            for (alt, (idle, active)) in [false, true].into_iter().zip(ids) {
                if let Some(id) = idle {
                    tree.set_hidden(id, alternate != alt || selected && active.is_some());
                    if let Some(button) = tree.node_mut(id) {
                        button.set_checked(selected && active.is_none() && alternate == alt);
                    }
                }
                if let Some(id) = active {
                    tree.set_hidden(id, alternate != alt || !selected);
                    if let Some(button) = tree.node_mut(id) {
                        button.set_checked(false);
                    }
                }
            }
        }
    }

    pub(super) fn diagnose_clan_tabs(&mut self) {
        let Some(ids) = self.clan_tab_ids() else { return };
        let Some(asset) = self
            .clan_window("status")
            .and_then(|id| self.ui.windows.window(id)?.layout_asset())
        else {
            return;
        };
        let names = clan::tab_ids(&self.content.profile);
        let registry = &self.content.profile.front_data().windows;
        if let Some(hud) = &mut self.hud {
            for (([idle, active], (idle_node, active_node)), page) in
                names.into_iter().zip(ids).zip(CLAN_PAGES)
            {
                if !registry.contains_key(page) {
                    continue;
                }
                if idle_node.is_none() {
                    hud.windows.warn("status", asset, idle);
                }
                // Q-1839: an empty active name asks for no active image.
                if !active.is_empty() && active_node.is_none() {
                    hud.windows.warn("status", asset, active);
                }
            }
        }
    }

    fn clan_tab_ids(&self) -> Option<[(Option<NodeId>, Option<NodeId>); 2]> {
        let hud = self.hud.as_ref()?;
        let ui = &self.ui.windows;
        let tree = &ui.window(self.clan_window("status")?)?.tree;
        let find = |name: &str| {
            hud.item_windows
                .control(ui, "status", name)
                .or_else(|| tree.find(name.split('/')))
        };
        Some(clan::tab_ids(&self.content.profile).map(|[idle, active]| {
            let idle = find(idle).filter(|&id| {
                tree.node(id)
                    .is_some_and(|node| matches!(node.kind, NodeKind::Button { .. }))
            });
            // CSC-020 (Q-1839): an empty active name uses no control; the idle tab shows the pressed state.
            let active = Some(active)
                .filter(|name| !name.is_empty())
                .and_then(find)
                .filter(|&id| {
                    tree.node(id).is_some_and(|node| {
                        matches!(node.kind, NodeKind::Button { .. } | NodeKind::Image { .. })
                    })
                });
            (idle, active)
        }))
    }

    pub(super) fn clan_render_page(&mut self, window: &str) {
        let text = self.clan_text();
        let record = self.clan.record.as_ref();
        let alliance = ALLIANCE_PAGES.contains(&window) || window == ALLIANCE_WINDOW;
        let tier = record.and_then(|record| row(&self.content.tables, "clan_tiers", record.tier));
        let duty = record.and_then(|_| row(&self.content.tables, "clan_duties", self.clan.duty));
        let grade = record.map(|record| record.grade);
        let grade_text = grade
            .and_then(|grade| {
                let shown = match tier?.get("display_grade") {
                    Some(Column::UInt(value)) => value as u8,
                    _ => grade,
                };
                text.optional_format(
                    label(tier, "grade_text")?,
                    &[("grade", Value::UInt(u64::from(shown)))],
                )
            })
            .unwrap_or_default();
        let mark = record.and_then(|record| {
            if record.symbol > 0 && feature(tier, "features", "symbol") && !self.symbol_cleared(record.id) {
                Some(self.symbol_texture(record.id, record.symbol))
            } else {
                None
            }
        });
        let asset = record
            .filter(|_| mark.is_none())
            .and_then(|record| {
                clan::picture(tier, "picture").or_else(|| {
                    text.profile
                        .list("clans.grade_pictures")?
                        .get(usize::from(record.grade.checked_sub(1)?))
                        .and_then(clan::as_str)
                })
            })
            .map(str::to_owned);
        let count = if alliance {
            let id = if window == "alliance_leader" {
                "alliances.count_text"
            } else {
                "alliances.count_text_member"
            };
            self.clan.alliance.as_ref().and_then(|rows| {
                text.optional_format(
                    text.profile.str(id).filter(|id| !id.is_empty()).unwrap_or(id),
                    &[("count", Value::UInt(rows.len() as u64))],
                )
            })
        } else if self.clan.refreshing_members {
            text.profile
                .str("clans.refresh_clears")
                .map(|id| text.format(id, &[]))
        } else if record.is_none() {
            None
        } else {
            self.clan.members.as_ref().map_or_else(
                // CSC-180: both strings are required, so a missing one shows its ID (STR-004).
                || Some(text.format(self.social_id("clans.no_clan"), &[])),
                |(count, max, _)| {
                    Some(text.format(
                        self.social_id("clans.member_count"),
                        &[
                            ("count", Value::UInt(*count as u64)),
                            ("max", Value::UInt(u64::from(*max))),
                        ],
                    ))
                },
            )
        };
        let fields = [
            record.map(|record| record.name.clone()).unwrap_or_default(),
            label(duty, "field_label")
                .and_then(|id| text.optional_format(id, &[]))
                .unwrap_or_default(),
            count.unwrap_or_default(),
            grade_text,
        ];
        let controls = if alliance {
            [
                "text_knightsname",
                "text_knights_duty",
                "text_membercount",
                "text_knightsgrade",
            ]
        } else {
            [
                "Text_ClansName",
                "Text_clan_Duty",
                "Text_clan_MemberCount",
                "Text_ClansGrade",
            ]
        };
        let notice = record.map(|record| record.notice.clone()).unwrap_or_default();
        let in_clan = record.is_some();
        for (id, value) in controls.into_iter().zip(fields) {
            self.clan_set_text(window, id, value);
        }
        if let Some(symbol) = mark {
            self.clan_image(window, "img_symbol", symbol);
        } else {
            self.clan_image(window, "img_symbol", asset);
        }
        if window == ALLIANCE_WINDOW {
            // CSC-052: the window's buttons follow its own rules (`alliance_window_render`).
            return;
        }
        if alliance {
            for button in clan::ALLIANCE.iter().filter(|name| name.starts_with("btn_")) {
                let show = match *button {
                    "btn_knights_admit" | "btn_remove" => window == "alliance_leader",
                    "btn_knights_leave" => window == "alliance_member" && self.clan_permission("alliance"),
                    "btn_knights_join" => false,
                    _ => true,
                };
                self.clan_control_show(window, button, show);
            }
            return;
        }
        self.clan_set_text(window, "text_notice", notice);
        for n in 0..5 {
            self.clan_control_show(window, &format!("image_grade0{n}"), grade == Some(n + 1));
        }
        for button in clan::PAGE
            .iter()
            .filter(|name| name.to_ascii_lowercase().starts_with("btn_"))
        {
            let show = if !in_clan {
                *button == "btn_clan_refresh"
            } else {
                self.clan_button_shown(button)
            };
            self.clan_control_show(window, button, show);
        }
        if window == CLAN_WINDOW {
            self.clan_window_fields();
        }
    }

    fn clan_button_shown(&self, button: &str) -> bool {
        let profile = &self.content.profile;
        if let Some(rows) = profile.list("clans.buttons") {
            return rows
                .iter()
                .find(|row| {
                    string_field(Some(row), "control").is_some_and(|name| name.eq_ignore_ascii_case(button))
                })
                .and_then(|row| string_field(Some(row), "shown_when"))
                .is_none_or(|when| self.clan_condition(when));
        }
        match button {
            "btn_clan_admit" => self.clan_permission("invite"),
            "Btn_clan_Appoint" => self.clan_permission("appoint") && !self.clan_local_mark("selected_self"),
            "Btn_clan_Remove" => self.clan_permission("remove"),
            "Btn_clan_transfer" => self.clan_permission("transfer") && self.clan_local_mark("selected_self"),
            "btn_union" => self.clan_can_view_alliance(),
            "btn_clan_save" | "btn_clan_point" => self.clan_feature("donate"),
            _ => true,
        }
    }

    pub(super) fn clan_image(&mut self, window: &str, control: &str, asset: Option<String>) {
        let sizes = std::sync::Arc::clone(&self.content.image_sizes);
        if let Some(id) = self.clan_node(window, control)
            && let Some(tree) = self.clan_tree(window)
            && let Some(node) = tree.node_mut(id)
            && matches!(node.kind, NodeKind::Image { .. })
        {
            node.hidden = asset.is_none();
            // LAY-022 (Q-1942): the new picture keeps the authored `uv`'s fraction of the authored texture.
            node.set_image_texture(asset, |id| sizes.size_of(id));
        }
    }

    pub(super) fn clan_control_show(&mut self, window: &str, control: &str, show: bool) {
        if let Some(id) = self.clan_node(window, control)
            && let Some(tree) = self.clan_tree(window)
        {
            tree.set_hidden(id, !show);
        }
    }

    pub(super) fn clan_render_members(&mut self) {
        let text = self.clan_text();
        let colours = text.profile.get("clans.member_colours");
        let online = uint_field(colours, "online").unwrap_or(0xff00ff00);
        let offline = uint_field(colours, "offline").unwrap_or(0xff808080);
        let offline_duty = text
            .profile
            .str("clans.offline_duty")
            .and_then(|id| text.optional_format(id, &[]))
            .unwrap_or_default();
        let mut columns: [Vec<Row>; 4] = Default::default();
        if let Some((_, _, members)) = &self.clan.members {
            for member in members {
                let (duty, level, class, colour) = if member.online {
                    let duty = label(row(&self.content.tables, "clan_duties", member.duty), "label");
                    let class = self
                        .content
                        .table("classes")
                        .and_then(|classes| classes.get(u32::from(member.class)));
                    let class = label(class, "name");
                    (
                        duty.and_then(|id| text.optional_format(id, &[]))
                            .unwrap_or_default(),
                        member.level.to_string(),
                        class
                            .and_then(|id| text.optional_format(id, &[]))
                            .unwrap_or_default(),
                        online,
                    )
                } else {
                    (offline_duty.clone(), String::new(), String::new(), offline)
                };
                for (column, text) in columns.iter_mut().zip([duty, member.name.clone(), level, class]) {
                    column.push(Row {
                        text,
                        colour,
                        tooltip: None,
                    });
                }
            }
        }
        for window in CLAN_PAGES {
            self.clan_set_rows(window, &MEMBER_COLUMNS, &columns);
            self.clan_list_position(
                window,
                &MEMBER_COLUMNS,
                self.clan.selected,
                self.clan.member_scroll.first,
            );
        }
        self.clan_window_rows();
        // CSC-025: a member list refreshes the shown window's counts at once.
        if self.clan_visible(CLAN_WINDOW) {
            self.clan_render_page(CLAN_WINDOW);
        }
    }

    pub(super) fn clan_refresh_symbol_views(&mut self) {
        if let Some(page) = self.clan.page.filter(|page| self.clan_visible(page)) {
            self.clan_render_page(page);
            self.clan_alliance_symbols(page);
        }
    }

    fn clan_alliance_symbols(&mut self, window: &str) {
        if !ALLIANCE_PAGES.contains(&window) || !self.clan_visible(window) {
            return;
        }
        let icons = self
            .clan
            .alliance
            .iter()
            .flatten()
            .map(|clan| self.symbol_texture(clan.clan, clan.symbol))
            .collect();
        if let Some(id) = self.clan_node(window, "list_member")
            && let Some(list) = self.clan_tree(window).and_then(|tree| tree.node_mut(id))
            && let cs_ui::controls::ControlState::List(list) = &mut list.control
        {
            list.set_row_icons(icons);
        }
    }

    pub(super) fn clan_render_alliances(&mut self) {
        let mut columns: [Vec<Row>; 2] = Default::default();
        if let Some(clans) = &self.clan.alliance {
            for clan in clans {
                for (column, text) in columns
                    .iter_mut()
                    .zip([clan.name.clone(), clan.members.to_string()])
                {
                    column.push(Row::new(text));
                }
            }
        }
        for window in ALLIANCE_PAGES {
            self.clan_set_rows(window, &ALLIANCE_COLUMNS, &columns);
            self.clan_list_position(window, &ALLIANCE_COLUMNS, self.clan.ally_selected, 0);
            self.clan_alliance_symbols(window);
        }
        self.alliance_window_render();
    }

    pub(super) fn clan_set_rows<const N: usize>(
        &mut self,
        window: &str,
        controls: &[&str; N],
        rows: &[Vec<Row>; N],
    ) {
        let ids = controls.map(|control| self.clan_node(window, control));
        if let Some(tree) = self.clan_tree(window) {
            for (id, rows) in ids.into_iter().zip(rows) {
                if let Some(ControlState::List(list)) =
                    id.and_then(|id| tree.node_mut(id)).map(|node| &mut node.control)
                {
                    list.set_rows(rows.clone());
                }
            }
        }
    }

    pub(super) fn clan_list_position<const N: usize>(
        &mut self,
        window: &str,
        controls: &[&str; N],
        selected: Option<usize>,
        first: usize,
    ) {
        let ids = controls.map(|control| self.clan_node(window, control));
        if let Some(tree) = self.clan_tree(window) {
            for id in ids.into_iter().flatten() {
                if let Some(ControlState::List(list)) = tree.node_mut(id).map(|node| &mut node.control) {
                    list.set_first_row(first);
                    list.set_selected(selected);
                }
            }
        }
    }

    pub(super) fn clan_scroll_limit<const N: usize>(&mut self, window: &str, columns: &[&str; N]) -> usize {
        let Some(id) = self.clan_window(window) else {
            return 0;
        };
        let ids = columns.map(|column| self.clan_node(window, column));
        let Some(window) = self.ui.windows.window(id) else {
            return 0;
        };
        let tree = &window.tree;
        let metrics = self.controls.text_metrics();
        ids.into_iter()
            .flatten()
            .filter_map(|id| {
                let node = tree.node(id)?;
                let (NodeKind::List { font, .. }, ControlState::List(list)) = (&node.kind, &node.control)
                else {
                    return None;
                };
                let cell = metrics
                    .measure(font, tree.scale().factor() as f32, "")
                    .line_height
                    .round() as i32;
                if cell <= 0 {
                    return None;
                }
                let advance = cell.saturating_add(tree.scale().pixels(list.spacing)).max(1);
                let [_, top, _, bottom] = node.rect;
                let height = bottom - top;
                let visible = if height > cell {
                    1 + (height - cell - 1) / advance
                } else {
                    0
                };
                Some(list.rows().len().saturating_sub(visible as usize))
            })
            .min()
            .unwrap_or_default()
    }

    pub(super) fn clan_scrollbar(&mut self, window: &str, first: usize, max: usize, hide_empty: bool) {
        self.clan_slider(window, "scrollbar_list", first, max, hide_empty);
    }

    /// The scroll bar `control` of `window` at `first` of 0 to `max`, hidden with `hide_empty` when there is nothing
    /// to scroll.
    pub(super) fn clan_slider(
        &mut self,
        window: &str,
        control: &str,
        first: usize,
        max: usize,
        hide_empty: bool,
    ) {
        let Some(bar) = self.clan_node(window, control) else {
            return;
        };
        let Some(tree) = self.clan_tree(window) else {
            return;
        };
        if hide_empty {
            tree.set_hidden(bar, max == 0);
        }
        let slider = tree.node(bar).and_then(|node| {
            node.children().iter().copied().find(|&id| {
                tree.node(id)
                    .is_some_and(|node| matches!(node.control, ControlState::Slider(_)))
            })
        });
        if let Some(ControlState::Slider(slider)) = slider
            .and_then(|id| tree.node_mut(id))
            .map(|node| &mut node.control)
        {
            slider.set(0, max as i32, first as i32);
        }
    }

    pub(super) fn clan_scrolling(&self, frame: &UiFrame, window: &str, old: &Scroll, max: usize) -> Scroll {
        let scroll = self.clan_node(window, "scrollbar_list");
        let mut first = old.first;
        let mut wheel = old.wheel;
        if let Some(value) = frame.events.iter().rev().find_map(|event| match *event {
            UiEvent::ValueChanged { node, value } if Some(node) == scroll => Some(value.max(0) as usize),
            _ => None,
        }) {
            first = value;
        } else if frame.input.wheel[1].is_finite()
            && frame.input.wheel[1] != 0.0
            && self.clan_hover(frame, window)
        {
            let steps = wheel - frame.input.wheel[1];
            wheel = steps.fract();
            first = first.saturating_add_signed(steps as isize);
        }
        Scroll {
            first: first.min(max),
            max,
            wheel,
        }
    }

    fn clan_hover(&self, frame: &UiFrame, window: &str) -> bool {
        let Some(point) = frame.input.cursor else {
            return false;
        };
        // UIS-020 (Q-2594): the window under the cursor by the mouse walk's own test, so a window in front of the
        // page that holds the cursor (a shown part of a bar made of parts) keeps the hover from it.
        let ui = &self.ui.windows;
        ui.window_at(point, |_| true)
            .filter(|&id| ui.window(id).is_some_and(cs_ui::windows::UiWindow::allows_hover))
            .is_some_and(|id| self.clan_window(window) == Some(id))
    }

    pub(super) fn clan_members_request(&mut self, button: bool) {
        let minimum = self.content.profile.float("clans.list_interval").unwrap_or(2.0);
        let gate = if button { "clan_refresh" } else { "clan_members" };
        let now = self.time.now;
        if self
            .clan
            .sent
            .get("clan_members")
            .is_some_and(|last| now < last + minimum)
        {
            return;
        }
        if (!button || self.clan_gate(gate, minimum)) && self.clan_send(Request::ClanMembersRequest {}) {
            self.clan.sent.insert("clan_members", now);
            if button
                && self
                    .content
                    .profile
                    .str("clans.refresh_clears")
                    .is_some_and(|id| !id.is_empty())
            {
                self.clan.members = None;
                self.clan.refreshing_members = true;
                self.clan.selected = None;
                self.clan.member_scroll = Scroll::default();
                self.clan_render_members();
                for page in CLAN_PAGES.into_iter().chain([CLAN_WINDOW]) {
                    self.clan_render_page(page);
                }
            }
        }
    }

    pub(super) fn clan_alliance_request(&mut self) {
        if self.clan_gate("alliance_list", 3.0) {
            self.clan_send(Request::AllianceListRequest {});
        }
    }

    /// CSC-051 (Q-1806): a `ClanInfo` that changed the clan's alliance asks for the list again while an
    /// alliance page is shown, so the page shows the new list.
    pub(super) fn clan_alliance_changed(&mut self) {
        if self
            .clan
            .page
            .is_some_and(|page| ALLIANCE_PAGES.contains(&page) && self.clan_visible(page))
            || self.clan_visible(ALLIANCE_WINDOW)
        {
            self.clan_alliance_request();
        }
    }

    pub(super) fn clan_remove_alliance(&mut self) {
        if self.clan_permission("alliance")
            && self.clan_alliance_page() == "alliance_leader"
            && let Some(clan) = self
                .clan
                .alliance
                .as_ref()
                .and_then(|rows| rows.get(self.clan.ally_selected?))
        {
            self.clan_send(Request::AllianceRemove { clan: clan.clan });
        }
    }

    pub(super) fn clan_leave_alliance(&mut self) {
        if !self.clan_permission("alliance")
            || self
                .clan
                .record
                .as_ref()
                .is_none_or(|record| record.alliance == 0)
        {
            return;
        }
        let request = Request::AllianceLeave {};
        if self.clan_string("alliances.leave_confirm", &[]).is_some() {
            self.clan_decision(DECISION, "alliances.leave_confirm", &[], Decision::Send(request));
        } else {
            self.clan_send(request);
        }
    }

    pub(super) fn clan_page_input(&mut self, frame: &UiFrame) {
        self.clan_window_input(frame);
        self.alliance_window_input(frame);
        if let Some(window) = self.clan.page.filter(|window| self.clan_visible(window)) {
            let member = CLAN_PAGES.contains(&window);
            for event in &frame.events {
                if let UiEvent::SelectionChanged { node, selected } = *event {
                    let columns: &[&str] = if member {
                        &MEMBER_COLUMNS
                    } else {
                        &ALLIANCE_COLUMNS
                    };
                    if columns.iter().any(|control| self.clan_hit(window, control, node)) {
                        if member && frame.input.wheel[1] == 0.0 {
                            self.clan.selected = selected;
                        } else if !member {
                            self.clan.ally_selected = selected;
                        }
                    }
                }
            }
            if member {
                let max = self.clan_scroll_limit(window, &MEMBER_COLUMNS);
                self.clan.member_scroll = self.clan_scrolling(frame, window, &self.clan.member_scroll, max);
                let scroll = &self.clan.member_scroll;
                self.clan_scrollbar(window, scroll.first, scroll.max, false);
                self.clan_list_position(
                    window,
                    &MEMBER_COLUMNS,
                    self.clan.selected,
                    self.clan.member_scroll.first,
                );
                self.clan_render_page(window);
            } else {
                self.clan_list_position(window, &ALLIANCE_COLUMNS, self.clan.ally_selected, 0);
            }
        }
        for event in &frame.events {
            let UiEvent::Click { node } = *event else { continue };
            if self.clan_visible("status")
                && self.clan_tab_ids().is_some_and(|tabs| {
                    tabs.into_iter()
                        .any(|(idle, active)| idle == Some(node) || active == Some(node))
                })
            {
                self.open_clan_page();
                continue;
            }
            if let Some(window) = self.clan.page.filter(|window| self.clan_visible(window)) {
                let buttons = if CLAN_PAGES.contains(&window) {
                    clan::PAGE
                } else {
                    clan::ALLIANCE
                };
                if let Some(control) = buttons
                    .iter()
                    .find(|control| self.clan_hit(window, control, node))
                {
                    self.clan_page_button(control);
                }
            }
        }
    }

    pub(super) fn clan_page_button(&mut self, button: &str) {
        match button {
            "btn_clan_refresh" => self.clan_members_request(true),
            "btn_clan_admit" => self.clan_invite(false),
            "Btn_clan_Appoint" => self.clan_appoint(self.clan_member().map(|member| member.name.clone())),
            "Btn_clan_Remove" => self.clan_remove(self.clan_member().map(|member| member.name.clone())),
            "btn_clan_whisper" => {
                if let Some(name) = self.clan_member().map(|member| member.name.clone())
                    && let Some(hud) = &mut self.hud
                {
                    hud.chat.select_partner(name);
                }
            }
            "btn_Clan_party" => {
                if let Some(member) = self.clan_member().filter(|member| member.online) {
                    self.party_invite_name(member.name.clone());
                }
            }
            "Btn_clan_transfer" => {
                if self.clan_permission("transfer")
                    && self
                        .clan_member()
                        .is_some_and(|member| self.clan_is_self(&member.name))
                    && self.clan_gate("clan_transfer", 0.0)
                {
                    self.clan_send(Request::ClanTransferCandidatesRequest {});
                }
            }
            "btn_union" => {
                // CSC-052 (Q-2447): the alliance window opens in the place of the window the press came from.
                if self.clan_can_view_alliance() && !self.alliance_window_open() {
                    // CSC-025: from the clan window the alliance page shows in `status` where the window was.
                    self.clan_window_leave();
                    if self.clan_switch_tab(self.clan_alliance_page()) {
                        self.clan_sync_page();
                    }
                }
            }
            "btn_clan_save" => {
                if self.clan_permission("points_method") {
                    self.clan_show("clan_points_menu", true);
                } else {
                    self.clan_request_donations();
                }
            }
            "btn_clan_point" => self.clan_open_points(false),
            "btn_knights" => self.open_clan_page(),
            "btn_refresh" => self.clan_alliance_request(),
            "btn_knights_admit" => self.clan_invite(true),
            "btn_remove" => self.clan_remove_alliance(),
            "btn_knights_leave" => self.clan_leave_alliance(),
            "btn_union_chat" | "btn_knights_chat" => {
                if let Some(hud) = &mut self.hud {
                    let channel = if button == "btn_union_chat" {
                        "alliance"
                    } else {
                        "clan"
                    };
                    let text = Text {
                        profile: &self.content.profile,
                        catalog: &self.content.strings,
                        language: &self.options.language,
                    };
                    if let Some(channel) = hud.chat.channel(channel) {
                        hud.chat
                            .select_channel(&mut self.ui.windows, &hud.windows, text, channel);
                    }
                }
            }
            _ => {}
        }
    }
}
