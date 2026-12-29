use cs_formats::strings::format::Value;
use cs_profile::ProfileValue;
use cs_ui::{
    BoxAnswer, NodeId, UiEvent, UiFrame,
    controls::{ControlState, list::Row},
    windows::WindowId,
};

use crate::{
    front::{FrontRuntime, roles::PostedBox},
    hud::row_list::{RowControls, RowEvents, RowList},
    session::{
        m10::ClientMessage,
        messages::{ClientMessage as WorldRequest, Detail, EntityId, NpcWindow, ServerMessage},
        npc::{StatResetCode, WarpCode, WarpEntry, WarpSource},
    },
};

const WARP: &str = "warp_list";
const WARP_LIST: &str = "list_warps";
/// NQP-032A (Q-2488): a destination's picture and levels, by the warp's name.
const WARP_LOOKS: &str = "warp_looks";
const BILL: &str = "reset_bill";
const OBJECT_CONFIRM: &str = "nqp.object.confirm";
/// NQP-031 (Q-2199): the default of `nqp.reset.money_text`.
const RESET_MONEY: &str = "{money:int}";

#[derive(Debug)]
struct Warp {
    window: WindowId,
    token: u32,
    source: WarpSource,
    source_id: u32,
    entries: Vec<WarpEntry>,
    /// NQP-032A (Q-2488): the entry the player has chosen in the list; none for the first entry selected when the
    /// window opens.
    chosen: Option<usize>,
}

/// A shown stat reset bill (NQP-031); `menu` when it opened over the NPC's open menu (Q-2199).
#[derive(Debug, Clone, Copy)]
struct Bill {
    window: WindowId,
    npc: EntityId,
    price: u64,
    menu: bool,
}

/// The warp list: its list node, or the row controls `hud.windows.warp_list.rows.list_warps` binds it to (UIS-035A,
/// Q-2408).
enum WarpList {
    Node(NodeId),
    Rows(RowControls),
}

#[derive(Debug, Default)]
pub(super) struct State {
    warp: Option<Warp>,
    /// UIS-035A (Q-2408): the warp list when it is bound to row controls.
    warp_rows: RowList,
    selected_warp: Option<(u32, String)>,
    movement_until: Option<f64>,
    stat_request: Option<(EntityId, bool)>,
    bill: Option<Bill>,
    confirmed_object: Option<u32>,
}

impl State {
    pub(super) fn owns(&self, window: WindowId) -> bool {
        self.warp.as_ref().is_some_and(|warp| warp.window == window)
            || self.bill.is_some_and(|bill| bill.window == window)
    }

    pub(super) fn warp_pending(&self) -> bool {
        self.selected_warp.is_some()
    }

    pub(super) fn movement_held(&self, now: f64) -> bool {
        self.movement_until.is_some_and(|until| now < until)
    }
}

impl FrontRuntime {
    pub(in crate::front) fn nqp_menu_open(&self, npc: EntityId) -> bool {
        self.hud.as_ref().is_some_and(|hud| {
            hud.items
                .npc_windows
                .npc
                .menu_for(npc, &hud.item_windows)
                .and_then(|id| self.ui.windows.window(id))
                .is_some_and(|window| window.visible())
        })
    }

    /// NQP-031, SKC-018 (Q-2199): a reset bill's price as `nqp.reset.money_text` (default `{money:int}`, ungrouped),
    /// with the price as `{money}`.
    pub(in crate::front) fn nqp_reset_money(&self, price: u64) -> String {
        let format = self
            .content
            .profile
            .str("nqp.reset.money_text")
            .unwrap_or(RESET_MONEY);
        cs_formats::strings::format::Formatter::new(&self.options.language)
            .format(format, |field| (field == "money").then_some(Value::UInt(price)))
    }

    /// NQP-031 (Q-2199, Q-2281), UIS-023 (Q-2473): a reset bill over the NPC's open menu is a child dialog of the
    /// menu: it hides no window, so even a `hides_others` menu stays open under it until its own close, and it
    /// hides with the menu. Without an open menu the bill opens as an ordinary window. Either way it takes focus.
    pub(in crate::front) fn nqp_show_bill(&mut self, bill: WindowId, npc: EntityId, silent: bool) {
        let menu = self
            .hud
            .as_ref()
            .and_then(|hud| hud.items.npc_windows.npc.menu_for(npc, &hud.item_windows));
        if !menu.is_some_and(|menu| self.ui.windows.show_child(bill, menu, silent)) {
            self.ui.windows.show(bill, silent);
            self.ui.windows.focus(bill);
        }
    }

    /// Q-2199: a reset bill shown over the NPC's open menu closes when that menu closes, whatever closed it.
    pub(super) fn close_reset_bills_without_menu(&mut self) {
        if self
            .nqp
            .services
            .bill
            .is_some_and(|bill| bill.menu && !self.nqp_menu_open(bill.npc))
        {
            self.close_nqp_bill();
        }
        self.close_skill_bill_without_menu();
    }

    pub(super) fn nqp_close_npc_window(&mut self, npc: EntityId, window: NpcWindow) {
        if let Err(error) = self.send_world(WorldRequest::NpcWindowClose {
            npc,
            window,
            code: None,
            detail: None,
        }) {
            tracing::warn!(%error, "NPC window close failed");
        }
    }

    pub(in crate::front) fn permit_nqp_stat_reset(&mut self, query: bool) -> bool {
        if self.nqp.services.stat_request.is_some() {
            return false;
        }
        let Some(hud) = &self.hud else { return true };
        if hud.item_core().has_pending_requests() {
            return false;
        }
        let worn = if hud.item_core().copy.areas.is_empty() {
            self.world_entities()
                .and_then(|store| store.own_entity())
                .map_or_else(
                    || {
                        self.player
                            .as_ref()
                            .is_some_and(|player| !player.character.summary.equipment.is_empty())
                    },
                    |entity| !entity.outfit.equipment.is_empty(),
                )
        } else {
            let options = cs_profile::engine::items_ui::Options::from_profile(&self.content.profile);
            let data = crate::front::item_runtime::data(
                &self.content,
                &self.options.language,
                &hud.items.player,
                &hud.items.rows,
                &options,
            );
            let copy = &hud.item_core().copy;
            copy.areas(&data).into_iter().any(|area| {
                area.kind == crate::items::moves::AreaKind::Worn
                    && copy
                        .slots
                        .range((area.id, 0)..=(area.id, u16::MAX))
                        .next()
                        .is_some()
            })
        };
        if query
            && worn
            && self
                .content
                .profile
                .bool("nqp.reset.unequipped_first")
                .unwrap_or(false)
        {
            self.nqp_info(
                self.nqp_text("reset.result.equipped", &[]),
                self.nqp_colour("nqp.reset.colour"),
            );
            return false;
        }
        true
    }

    pub(in crate::front) fn nqp_stat_sent(&mut self, npc: EntityId, query: bool) {
        self.nqp.services.stat_request = Some((npc, query));
    }

    pub(super) fn observe_nqp_services(&mut self, message: &ServerMessage) {
        match message {
            ServerMessage::StatResetResult {
                query,
                code,
                price,
                detail,
                ..
            } => {
                let Some((npc, pending_query)) = self.nqp.services.stat_request else {
                    return;
                };
                if *query != pending_query {
                    return;
                }
                self.nqp.services.stat_request = None;
                if *query
                    && *code == StatResetCode::Ok
                    && let Some(window) = self.nqp_window(BILL)
                {
                    let money = self.nqp_reset_money(*price);
                    self.nqp_set_text(BILL, "string_gold", money);
                    // Q-2199: over the NPC's open menu the bill takes the mouse while it has focus, so the menu's
                    // controls do not react; its keys are the focused bill's.
                    let menu = self.nqp_menu_open(npc);
                    self.ui.windows.set_exclusive_mouse(window, menu);
                    self.nqp.services.bill = Some(Bill {
                        window,
                        npc,
                        price: *price,
                        menu,
                    });
                    self.nqp_show_bill(window, npc, false);
                } else {
                    let code = match code {
                        StatResetCode::Ok => "ok",
                        StatResetCode::NotEnoughMoney => "not_enough_money",
                        StatResetCode::NothingToReset => "nothing_to_reset",
                        StatResetCode::Equipped => "equipped",
                        StatResetCode::Level => "level",
                        StatResetCode::Class => "class",
                        StatResetCode::PriceChanged => "price_changed",
                        StatResetCode::TooFar => "too_far",
                        StatResetCode::Other => "other",
                    };
                    self.nqp_result(
                        "reset.result",
                        code,
                        detail,
                        &[("price", Value::UInt(*price))],
                        false,
                    );
                }
            }
            ServerMessage::WarpList {
                token,
                source,
                source_id,
                entries,
            } => {
                let Some(window) = self.nqp_window(WARP) else {
                    return;
                };
                let Some(list) = self.nqp_warp_list() else {
                    return;
                };
                let colours = self.nqp_warp_row_colours(entries, None);
                let rows = entries
                    .iter()
                    .enumerate()
                    .map(|(index, entry)| {
                        let mut row = Row::new(self.nqp_text(entry.name.as_str(), &[]));
                        if let Some(colour) = colours.as_ref().and_then(|colours| colours.get(index)) {
                            row.colour = *colour;
                        }
                        row
                    })
                    .collect();
                let selected = (!entries.is_empty()).then_some(0);
                match list {
                    WarpList::Node(list) => {
                        if let Some(node) = self
                            .ui
                            .windows
                            .window_mut(window)
                            .and_then(|window| window.tree.node_mut(list))
                            && let ControlState::List(list) = &mut node.control
                        {
                            list.set_rows(rows);
                            list.set_first_row(0);
                            list.set_selected(selected);
                        }
                    }
                    // UIS-035A (Q-2408): the entries go into the rows from the first, the first selected.
                    WarpList::Rows(controls) => {
                        let list = &mut self.nqp.services.warp_rows;
                        list.set_entries(rows);
                        list.set_first(0);
                        list.set_selected(selected);
                        if let Some(window) = self.ui.windows.window_mut(window) {
                            list.sync(&mut window.tree, &controls);
                        }
                    }
                }
                self.nqp.services.warp = Some(Warp {
                    window,
                    token: *token,
                    source: *source,
                    source_id: *source_id,
                    entries: entries.clone(),
                    chosen: None,
                });
                self.refresh_nqp_warp_notice();
                self.refresh_nqp_warp_look();
                self.ui.windows.show(window, false);
                self.ui.windows.focus(window);
            }
            ServerMessage::WarpResult {
                id,
                name,
                code,
                args,
                detail,
            } => {
                self.nqp.services.movement_until = None;
                let sent = self.nqp.services.selected_warp.take();
                let name = name
                    .as_ref()
                    .map(|name| self.nqp_text(name.as_str(), &[]))
                    .or_else(|| sent.filter(|(entry, _)| entry == id).map(|(_, name)| name))
                    .or_else(|| {
                        self.nqp
                            .services
                            .warp
                            .as_ref()?
                            .entries
                            .iter()
                            .find(|entry| entry.id == *id)
                            .map(|entry| self.nqp_text(entry.name.as_str(), &[]))
                    })
                    .unwrap_or_default();
                let extra: &[_] = match code {
                    WarpCode::Level => &["level"],
                    WarpCode::LevelRange => &["low", "high"],
                    WarpCode::War | WarpCode::Siege => &["code"],
                    _ => &[],
                };
                // STR-012: resolve `@` string-ID arguments before `nqp_result` needs `self` mutably.
                let resolved: Vec<String> = args
                    .iter()
                    .map(|arg| {
                        self.content
                            .strings
                            .argument(&self.options.language, arg)
                            .to_owned()
                    })
                    .collect();
                let mut bound = vec![("name", Value::Text(&name))];
                bound.extend(
                    extra
                        .iter()
                        .copied()
                        .zip(resolved.iter().map(|arg| Value::Text(arg))),
                );
                let code = warp_code(*code);
                let boxed = self.nqp_box_code("nqp.warp.box_codes", code);
                self.nqp_result("warp.result", code, detail, &bound, boxed);
            }
            ServerMessage::NpcWindowClose {
                npc,
                window,
                code,
                detail,
            } if matches!(window, NpcWindow::Quests | NpcWindow::StatReset | NpcWindow::Warp) => {
                match window {
                    NpcWindow::StatReset => {
                        if self.nqp.services.bill.is_some_and(|bill| bill.npc == *npc) {
                            self.close_nqp_bill();
                        }
                        if self.nqp.services.stat_request.is_some_and(|(id, _)| id == *npc) {
                            self.nqp.services.stat_request = None;
                        }
                    }
                    NpcWindow::Warp => {
                        if self
                            .nqp
                            .services
                            .warp
                            .as_ref()
                            .is_some_and(|warp| warp.source == WarpSource::Object || warp.source_id == *npc)
                        {
                            self.close_nqp_warp(false);
                        }
                        self.nqp.services.movement_until = None;
                    }
                    _ => {}
                }
                if let Some(code) = code.and_then(|code| code.name())
                    && code != "ok"
                {
                    self.nqp_result("items.code", code, detail, &[], false);
                }
            }
            ServerMessage::ObjectResult {
                event_id,
                service,
                code,
            } => {
                self.nqp_object_result(*event_id, *service, *code);
            }
            _ => {}
        }
    }

    pub(super) fn nqp_result(
        &mut self,
        prefix: &str,
        code: &str,
        detail: &Detail,
        args: &[(&str, Value<'_>)],
        boxed: bool,
    ) {
        let colour = match prefix {
            "reset.result" => self.nqp_colour("nqp.reset.colour"),
            "warp.result" => self.nqp_colour("nqp.warp.colour"),
            _ => u32::MAX,
        };
        let id = format!("{prefix}.{code}");
        if let Some(detail) = detail {
            self.nqp_report(
                self.nqp_personal(detail.text.as_str(), &detail.args),
                boxed,
                colour,
            );
        } else if self.nqp_package_has(&id) || super::strings::english(&id).is_some() {
            self.nqp_report(self.nqp_text(&id, args), boxed, colour);
        }
    }

    pub(super) fn nqp_box_code(&self, key: &str, code: &str) -> bool {
        self.content
            .profile
            .list(key)
            .unwrap_or_default()
            .iter()
            .any(|value| matches!(value, ProfileValue::Str(name) if name == code))
    }

    fn nqp_report(&mut self, text: String, boxed: bool, colour: u32) {
        if boxed {
            self.nqp_box("nqp.result", text, false);
        } else {
            self.nqp_info(text, colour);
        }
    }

    pub(super) fn nqp_box(&mut self, role: &str, text: String, yes_no: bool) {
        use cs_profile::engine::front::{MessageBehaviour, MessageStyle};
        self.close_box(role);
        self.post_resolved_box(PostedBox {
            role: role.to_owned(),
            text_id: role.to_owned(),
            text,
            title_id: None,
            title: None,
            style: if yes_no {
                MessageStyle::YesNo
            } else {
                MessageStyle::Ok
            },
            behaviour: MessageBehaviour::None,
        });
    }

    fn selected_nqp_warp(&self) -> Option<&WarpEntry> {
        let selected = self.selected_nqp_warp_index()?;
        self.nqp.services.warp.as_ref()?.entries.get(selected)
    }

    /// The warp list's selected entry, from its list node or its rows.
    fn selected_nqp_warp_index(&self) -> Option<usize> {
        let warp = self.nqp.services.warp.as_ref()?;
        match self.nqp_warp_list()? {
            WarpList::Node(id) => {
                let node = self.ui.windows.window(warp.window)?.tree.node(id)?;
                let ControlState::List(list) = &node.control else {
                    return None;
                };
                list.selected()
            }
            WarpList::Rows(_) => self.nqp.services.warp_rows.selected(),
        }
    }

    /// The warp list's node, or its rows when `hud.windows.warp_list.rows.list_warps` binds it to row controls
    /// (UIS-035A, Q-2408); `None` when what it needs is missing.
    fn nqp_warp_list(&self) -> Option<WarpList> {
        match cs_profile::engine::hud::list_rows(&self.content.profile, WARP, WARP_LIST) {
            Some(binding) => {
                let tree = &self.ui.windows.window(self.nqp_window(WARP)?)?.tree;
                RowControls::resolve(&binding, tree, |path| self.nqp_control(WARP, path)).map(WarpList::Rows)
            }
            None => self.nqp_control(WARP, WARP_LIST).map(WarpList::Node),
        }
    }

    /// UIS-035A (Q-2408): the warp rows' presses, double-clicks and wheel, then the rows shown again, and whether a
    /// shown entry's row was pressed (NQP-032A: that chooses it, the selected one too). Nothing for a list node.
    fn nqp_warp_rows_input(&mut self, frame: &UiFrame, window: WindowId) -> (RowEvents, bool) {
        let Some(WarpList::Rows(controls)) = self.nqp_warp_list() else {
            return (RowEvents::default(), false);
        };
        // The window's own wheel, not what the camera keeps: while the window has the focus the windows take the
        // wheel from the camera, and the rows must still scroll under it.
        let wheel = frame
            .input
            .cursor
            .filter(|&point| {
                self.ui.messages.focused().is_none()
                    && crate::items::core::window_at(&self.ui.windows, point, |_| true) == Some(window)
            })
            .map_or(0.0, |_| frame.input.wheel[1]);
        let Some(view) = self.ui.windows.window_mut(window) else {
            return (RowEvents::default(), false);
        };
        let list = &mut self.nqp.services.warp_rows;
        let shown = list.entries().len().saturating_sub(list.first());
        let pressed = controls.rows.iter().take(shown).any(|row| match row.button {
            Some(button) => frame.events.contains(&UiEvent::Down { node: button }),
            None => frame.events.contains(&UiEvent::Click { node: row.label }),
        });
        let events = list.input(&view.tree, &controls, frame, wheel);
        list.sync(&mut view.tree, &controls);
        (events, pressed)
    }

    fn refresh_nqp_warp_notice(&mut self) {
        let text = self
            .selected_nqp_warp()
            .and_then(|entry| entry.notice.as_ref())
            .map(|notice| self.nqp_personal(notice.as_str(), &[]))
            .unwrap_or_default();
        self.nqp_set_text(WARP, "txt_notice", text);
    }

    /// NQP-032A (Q-2488): the selected entry's `warp_looks` picture in `img_picture` (swapped as LAY-022 says) and its
    /// levels as `warp.levels` (`{low}`, `{high}`) in `txt_levels`; without a row, a picture or levels, that control
    /// shows nothing.
    fn refresh_nqp_warp_look(&mut self) {
        let look = self
            .selected_nqp_warp()
            .and_then(|entry| self.content.tables.get(WARP_LOOKS)?.get(entry.name.as_str()));
        let picture = look.and_then(|row| match row.get("picture") {
            Some(cs_formats::table::Value::Asset(picture)) => Some(picture.to_owned()),
            _ => None,
        });
        let levels = look.and_then(|row| warp_levels(&row));
        let text = levels
            .map(|(low, high)| {
                self.nqp_text(
                    "warp.levels",
                    &[("low", Value::UInt(low)), ("high", Value::UInt(high))],
                )
            })
            .unwrap_or_default();
        self.nqp_texture(WARP, "img_picture", picture);
        self.nqp_set_text(WARP, "txt_levels", text);
    }

    /// NQP-032A (Q-2488): with `nqp.warp.row_colours`, each entry's colour: `chosen` for the entry the player has
    /// chosen, else `too_low` while the player's level is below the `low` of its `warp_looks` levels, else `open`.
    /// `None` without the setting: the rows keep the list's own colours.
    fn nqp_warp_row_colours(&self, entries: &[WarpEntry], chosen: Option<usize>) -> Option<Vec<u32>> {
        let ProfileValue::Record(colours) = self.content.profile.get("nqp.warp.row_colours")? else {
            return None;
        };
        let colour = |name: &str| match colours.get(name) {
            Some(ProfileValue::Int(argb)) => u32::try_from(*argb).ok(),
            _ => None,
        };
        let [picked, open, too_low] = [colour("chosen")?, colour("open")?, colour("too_low")?];
        let level = self
            .player
            .as_ref()
            .map_or(0, |player| u64::from(player.character.summary.level));
        let looks = self.content.tables.get(WARP_LOOKS);
        let low = |entry: &WarpEntry| {
            let row = looks?.get(entry.name.as_str())?;
            warp_levels(&row).map(|(low, _)| low)
        };
        Some(
            entries
                .iter()
                .enumerate()
                .map(|(index, entry)| {
                    if chosen == Some(index) {
                        picked
                    } else if low(entry).is_some_and(|low| level < low) {
                        too_low
                    } else {
                        open
                    }
                })
                .collect(),
        )
    }

    /// NQP-032A (Q-2488): the player chose the selected entry: the rows take their colours again.
    fn choose_nqp_warp_row(&mut self) {
        let selected = self.selected_nqp_warp_index();
        let Some(warp) = &mut self.nqp.services.warp else {
            return;
        };
        warp.chosen = selected;
        let window = warp.window;
        let Some(colours) = self
            .nqp
            .services
            .warp
            .as_ref()
            .and_then(|warp| self.nqp_warp_row_colours(&warp.entries, warp.chosen))
        else {
            return;
        };
        let recolour = |rows: &[Row]| -> Vec<Row> {
            rows.iter()
                .zip(&colours)
                .map(|(row, colour)| Row {
                    colour: *colour,
                    ..row.clone()
                })
                .collect()
        };
        match self.nqp_warp_list() {
            Some(WarpList::Node(list)) => {
                if let Some(node) = self
                    .ui
                    .windows
                    .window_mut(window)
                    .and_then(|window| window.tree.node_mut(list))
                    && let ControlState::List(list) = &mut node.control
                {
                    let rows = recolour(list.rows());
                    list.set_rows(rows);
                }
            }
            Some(WarpList::Rows(controls)) => {
                let list = &mut self.nqp.services.warp_rows;
                let rows = recolour(list.entries());
                list.set_entries(rows);
                if let Some(window) = self.ui.windows.window_mut(window) {
                    list.sync(&mut window.tree, &controls);
                }
            }
            None => {}
        }
    }

    fn close_nqp_warp(&mut self, send: bool) {
        if let Some(warp) = self.nqp.services.warp.take() {
            self.ui.windows.hide_immediately(warp.window);
            if send && warp.source == WarpSource::Npc && !self.nqp_menu_open(warp.source_id) {
                self.nqp_close_npc_window(warp.source_id, NpcWindow::Warp);
            }
        }
    }

    fn close_nqp_bill(&mut self) {
        if let Some(bill) = self.nqp.services.bill.take() {
            self.ui.windows.hide_immediately(bill.window);
        }
    }

    pub(super) fn close_all_nqp_services(&mut self) {
        self.close_nqp_warp(false);
        self.close_nqp_bill();
        self.close_box(OBJECT_CONFIRM);
        // UIS-035A: the rows keep what they know of their layout.
        let warp_rows = std::mem::take(&mut self.nqp.services.warp_rows);
        self.nqp.services = State {
            warp_rows,
            ..State::default()
        };
    }

    pub(super) fn nqp_service_input(&mut self, frame: &UiFrame, escape: Option<WindowId>) {
        let focused = self.ui.windows.focused();
        // Q-2199: the bill's buttons and keys close the bill only; a menu under it stays.
        if let Some(Bill {
            window, npc, price, ..
        }) = self.nqp.services.bill
        {
            if escape == Some(window) || self.nqp_clicked(frame, BILL, "btn_cancel") {
                self.close_nqp_bill();
            } else if self.nqp_clicked(frame, BILL, "btn_ok")
                || focused == Some(window) && super::enter(frame)
            {
                if let Err(error) = self.send_world(WorldRequest::StatReset {
                    npc,
                    query: false,
                    price,
                }) {
                    tracing::warn!(%error, "stat reset send failed");
                } else {
                    self.close_nqp_bill();
                }
            }
        }
        let Some(warp) = &self.nqp.services.warp else {
            return;
        };
        let list = self.nqp_control(WARP, WARP_LIST);
        if escape == Some(warp.window) || self.nqp_clicked(frame, WARP, "btn_cancel") {
            self.close_nqp_warp(true);
            return;
        }
        let token = warp.token;
        let window = warp.window;
        let (rows, pressed) = self.nqp_warp_rows_input(frame, window);
        let choose = self.nqp_clicked(frame, WARP, "btn_ok")
            || focused == Some(window) && super::enter(frame)
            || rows.double.is_some()
            || frame
                .events
                .iter()
                .any(|event| matches!(event, UiEvent::RowDoubleClick { node, .. } if Some(*node) == list));
        let changed = rows.changed
            || frame
                .events
                .iter()
                .any(|event| matches!(event, UiEvent::SelectionChanged { node, .. } if Some(*node) == list));
        if changed {
            self.refresh_nqp_warp_notice();
            self.refresh_nqp_warp_look();
        }
        if changed || pressed {
            self.choose_nqp_warp_row();
        }
        if choose && self.selected_nqp_warp().is_some() && self.social_room_warp() {
            return;
        }
        if choose && let Some(entry) = self.selected_nqp_warp() {
            let name = self.nqp_text(entry.name.as_str(), &[]);
            let money = self.hud.as_ref().map_or(0, |hud| hud.item_core().copy.money);
            if self.content.profile.bool("nqp.warp.check_money").unwrap_or(true) && entry.price > money {
                self.nqp_info(
                    self.nqp_text(
                        "warp.no_money",
                        &[("name", Value::Text(&name)), ("price", Value::UInt(entry.price))],
                    ),
                    self.nqp_colour("nqp.warp.no_money_colour"),
                );
                return;
            }
            let id = entry.id;
            if self.nqp_send(ClientMessage::WarpChoose { token, id }) {
                self.nqp.services.selected_warp = Some((id, name));
                if self
                    .content
                    .profile
                    .bool("nqp.warp.hold_movement")
                    .unwrap_or(true)
                {
                    self.nqp.services.movement_until =
                        Some(self.time.now + self.content.profile.float("nqp.warp.hold_max").unwrap_or(10.0));
                    if let Some(controls) = &mut self.world_controls {
                        controls.stop_for_target();
                    }
                }
                self.close_nqp_warp(false);
            }
        }
    }

    pub(in crate::front) fn nqp_confirm_object(&mut self, id: u32, kind: u16) -> bool {
        let text = self
            .content
            .profile
            .list("nqp.object.confirm")
            .unwrap_or_default()
            .iter()
            .find_map(|row| {
                let ProfileValue::Int(value) = crate::m10::field(row, "kind")? else {
                    return None;
                };
                if *value != i64::from(kind) {
                    return None;
                }
                crate::m10::field(row, "text").and_then(crate::m10::profile_str)
            });
        let Some(text) = text else { return false };
        let text = self.nqp_text(text, &[]);
        self.nqp.services.confirmed_object = Some(id);
        self.nqp_box(OBJECT_CONFIRM, text, true);
        true
    }

    pub(in crate::front) fn nqp_service_box(&mut self, role: &str, answer: BoxAnswer) -> bool {
        if role != OBJECT_CONFIRM {
            return false;
        }
        if let Some(event_id) = self.nqp.services.confirmed_object.take()
            && answer == BoxAnswer::Yes
            && let Err(error) = self.send_world(WorldRequest::ObjectUse { event_id })
        {
            tracing::warn!(%error, "object use failed");
        }
        true
    }

    fn nqp_object_result(
        &mut self,
        event_id: u32,
        service: crate::session::npc::ObjectService,
        code: crate::session::npc::ObjectCode,
    ) {
        use crate::session::{
            messages::state_bits,
            npc::{ObjectCode, ObjectService},
        };
        let service = match service {
            ObjectService::Switch => "switch",
            ObjectService::Bind => "bind",
            ObjectService::Warp => "warp",
            ObjectService::Event => "event",
            ObjectService::Service => "service",
            ObjectService::None => "none",
        };
        let code = match code {
            ObjectCode::Ok => "ok",
            ObjectCode::Failed => "failed",
            ObjectCode::NotAllowed => "not_allowed",
            ObjectCode::TooFar => "too_far",
            ObjectCode::Nation => "nation",
            ObjectCode::Busy => "busy",
        };
        let open = self.world_entities().and_then(|store| {
            store
                .get(store.object_entity(event_id)?)
                .map(|entity| entity.state & state_bits::OPEN != 0)
        });
        let indoor = self.player.as_ref().is_some_and(|player| {
            self.content
                .profile
                .list("move.indoor.zones")
                .unwrap_or_default()
                .iter()
                .any(|value| matches!(value, ProfileValue::Int(zone) if *zone == i64::from(player.zone)))
        });
        if let Some((text, colour)) = object_result(&self.content.profile, service, code, open, indoor) {
            self.nqp_info(self.nqp_text(text, &[]), colour);
        }
    }
}

fn object_result<'a>(
    profile: &'a cs_profile::Profile,
    service: &str,
    code: &str,
    open: Option<bool>,
    indoor: bool,
) -> Option<(&'a str, u32)> {
    use crate::m10::{field, profile_str};
    profile
        .list("nqp.object.texts")
        .unwrap_or_default()
        .iter()
        .find_map(|row| {
            let text = field(row, "text").and_then(profile_str)?;
            let matching = field(row, "service")
                .and_then(profile_str)
                .is_none_or(|value| value == service)
                && field(row, "code")
                    .and_then(profile_str)
                    .is_none_or(|value| value == code)
                && field(row, "state")
                    .is_none_or(|value| matches!(value, ProfileValue::Bool(value) if Some(*value) == open))
                && field(row, "indoor")
                    .is_none_or(|value| matches!(value, ProfileValue::Bool(value) if *value == indoor));
            let colour = match field(row, "colour") {
                Some(ProfileValue::Int(value)) => *value as u32,
                _ => 0xffff_ffff,
            };
            matching.then_some((text, colour))
        })
}

fn warp_code(code: WarpCode) -> &'static str {
    match code {
        WarpCode::Ok => "ok",
        WarpCode::Level => "level",
        WarpCode::LevelRange => "level_range",
        WarpCode::Money => "money",
        WarpCode::Nation => "nation",
        WarpCode::War => "war",
        WarpCode::Siege => "siege",
        WarpCode::Points => "points",
        WarpCode::NotAllowed => "not_allowed",
        WarpCode::Closed => "closed",
        WarpCode::Busy => "busy",
        WarpCode::Cooldown => "cooldown",
        WarpCode::TooFar => "too_far",
        WarpCode::Full => "full",
        WarpCode::Other => "other",
    }
}

/// NQP-032A (Q-2488): a `warp_looks` row's `levels`, `[low, high]`; `None` when null.
fn warp_levels(row: &cs_formats::table::RowRef<'_>) -> Option<(u64, u64)> {
    use cs_formats::table::Value;
    let Some(Value::List(levels)) = row.get("levels") else {
        return None;
    };
    match levels.as_slice() {
        [Value::UInt(low), Value::UInt(high)] => Some((*low, *high)),
        _ => None,
    }
}
