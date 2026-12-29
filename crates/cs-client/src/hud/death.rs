//! Local death, the M6 respawn prompt and the dead-player request policy.

use cs_formats::{layout::WindowStyle, strings::format::Value, table::Table};
use cs_profile::{
    Profile,
    engine::hud::{HudString, WindowRole},
};
use cs_ui::{
    NodeId, UiEvent, UiFrame,
    controls::{ControlState, list::Row},
    tree::UiTree,
    windows::WindowManager,
};
use cs_world::entities::Entity;

use super::{
    Alert, Event, Hud, Line, Text,
    row_list::{RowControls, RowList},
    windows::Lookup,
};
use crate::{
    front::{FrontRuntime, item_runtime},
    items::{
        core::{Place, pos},
        hotkey, tooltip,
    },
    session::messages::{ClientMessage, MoveMode},
};

pub(crate) const RESPAWN_PROMPT: &str = "hud.death.respawn_prompt";
pub(crate) const RESPAWN_REFUSED: &str = "hud.death.res_refused";

#[derive(Debug, Default)]
pub(super) struct Death {
    pub dead: bool,
    pub requested: bool,
    last_line: Option<f64>,
    pub last_killing_striker: Option<u32>,
    scrolls: Vec<Scroll>,
    /// UIS-035A (Q-2408): the choice list when `List_item` is bound to row controls.
    rows: RowList,
}

impl Hud {
    pub(super) fn died(
        &mut self,
        ui: &mut WindowManager,
        text: Text<'_>,
        killer: Option<&Entity>,
        npcs: Option<&Table>,
        now: f64,
    ) {
        if self.death.dead {
            return;
        }
        if let Some(killer) = killer.filter(|killer| {
            killer.kind.is_npc()
                && (!self.settings.death_killed_by_strikes_only
                    || self.death.last_killing_striker == Some(killer.id))
        }) && self
            .death
            .last_line
            .is_none_or(|then| now - then >= f64::from(self.settings.death_line_interval))
        {
            self.death.last_line = Some(now);
            self.information(
                ui,
                text,
                Line {
                    text: text.hud(
                        HudString::KilledBy,
                        &[
                            ("name", Value::Text(&text.entity_name(killer, npcs))),
                            ("id", Value::UInt(killer.template.into())),
                        ],
                    ),
                    colour: 0xffff8080,
                },
            );
        }
        self.death.dead = true;
        self.task.clear_pending();
        self.alerts.push((now, Alert::Death));
        let hide: Vec<_> = ui
            .visible()
            .filter_map(|(id, window)| window.has_style(WindowStyle::HideOnMove).then_some(id))
            .collect();
        for id in hide {
            ui.hide(id);
        }
    }

    pub(super) fn respawned(&mut self, ui: &mut WindowManager, player: Option<&Entity>) {
        self.death.dead = false;
        self.death.requested = false;
        self.death.last_killing_striker = None;
        self.death.scrolls.clear();
        self.windows.show(ui, WindowRole::Resurrection, false);
        self.windows.show(ui, WindowRole::TargetBar, false);
        if let Some(player) = player {
            self.nation_effect("respawn", player.id, player.nation);
        }
        self.events.push(Event::HelperRespawn);
    }

    pub(crate) fn permits_world_request(&self, message: &ClientMessage) -> bool {
        match message {
            ClientMessage::RespawnRequest => self.death.dead && !self.death.requested,
            ClientMessage::MoveInput {
                mode: MoveMode::Stop, ..
            }
            | ClientMessage::ChatSend { .. }
            | ClientMessage::GmCommand { .. }
            | ClientMessage::WhisperBlock { .. }
            | ClientMessage::ItemMove { .. }
            | ClientMessage::ItemUse { .. }
            | ClientMessage::SkillCast { .. }
            | ClientMessage::ProjectileHit { .. }
            | ClientMessage::InventoryRequest
            | ClientMessage::SealInfoRequest { .. }
            | ClientMessage::MallRequest { .. }
            | ClientMessage::NpcWindowClose { .. }
            | ClientMessage::StatusCancel { .. }
            | ClientMessage::SkillPointSpend { .. } => true,
            _ => !self.death.dead,
        }
    }

    pub(crate) fn needs_respawn_prompt(&self) -> bool {
        self.death.dead && !self.death.requested
    }

    pub(crate) fn respawn_requested(&mut self) {
        self.death.requested = true;
    }
}

#[derive(Debug)]
struct Scroll {
    item: u32,
    at: Place,
    serial: u64,
    label: String,
}

impl FrontRuntime {
    pub(crate) fn update_respawn_choice(&mut self) {
        let Some(hud) = self.hud.as_ref() else { return };
        if !hud.needs_respawn_prompt() || hud.windows.visible(&self.ui.windows, WindowRole::Resurrection) {
            return;
        }
        let scrolls = self.respawn_scrolls(hud);
        let text = Text {
            profile: &self.content.profile,
            catalog: &self.content.strings,
            language: &self.options.language,
        };
        let role = WindowRole::Resurrection;
        if let Some(hud) = &mut self.hud
            && !scrolls.is_empty()
            && set_scroll_list(hud, &mut self.ui.windows, text, &scrolls).is_some()
        {
            hud.death.scrolls = scrolls;
            hud.windows.show(&mut self.ui.windows, role, true);
        } else {
            let prompt = text.format(RESPAWN_PROMPT, &[]);
            self.hud_notice_box(RESPAWN_PROMPT, prompt);
        }
    }

    fn respawn_scrolls(&self, hud: &Hud) -> Vec<Scroll> {
        let profile = &self.content.profile;
        if hud.settings.respawn_scroll_zones_excluded.contains(&hud.zone) {
            return Vec::new();
        }
        let rule = cs_profile::engine::hud::respawn_scroll_rule(profile);
        let options = cs_profile::engine::items_ui::Options::from_profile(profile);
        let data = item_runtime::data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let text = Text {
            profile,
            catalog: data.catalog,
            language: data.language,
        };
        let mut scrolls: Vec<_> = hotkey::carried(&hud.items.core.copy, &data)
            .filter_map(|(at, item)| {
                use cs_world::items::ItemValue;
                if data.item(item.item)?.get("use_dead") != Some(ItemValue::Bool(true)) {
                    return None;
                }
                let skill = hotkey::item_skill(&data, item.item)?;
                if !self.respawn_scroll_allowed(skill, rule) {
                    return None;
                }
                let name = tooltip::display_name(&data, item.item, "");
                Some(Scroll {
                    item: item.item,
                    at,
                    serial: item.serial,
                    label: text.hud(HudString::ResurrectionItem, &[("item", Value::Text(&name))]),
                })
            })
            .collect();
        scrolls.sort_by_key(|scroll| (scroll.item, scroll.at));
        scrolls.dedup_by_key(|scroll| scroll.item);
        scrolls
    }

    pub(crate) fn respawn_choice_input(&mut self, frame: &UiFrame) {
        let Some(hud) = self.hud.as_mut() else { return };
        let role = WindowRole::Resurrection;
        if !hud.needs_respawn_prompt() || !hud.windows.visible(&self.ui.windows, role) {
            return;
        }
        let Some(tree) = hud.windows.tree(&self.ui.windows, role) else {
            return;
        };
        let lookup = Lookup::new(&self.content.profile, role, tree, None);
        let ok = lookup.find(tree, "btn_ok");
        let clicked = |selected| {
            ok.filter(|&node| frame.events.contains(&UiEvent::Click { node }))
                .and(selected)
        };
        let row = match scroll_list(&self.content.profile, tree, &lookup) {
            Some(ScrollList::Node(list_node)) => {
                let Some(ControlState::List(list)) = tree.node(list_node).map(|node| &node.control) else {
                    return;
                };
                frame.events.iter().find_map(|event| match event {
                    UiEvent::RowDoubleClick { node, row } if *node == list_node => Some(*row),
                    UiEvent::Click { node } if Some(*node) == ok => list.selected(),
                    _ => None,
                })
            }
            // UIS-035A (Q-2408): the rows take the presses and the wheel as the list does. The window's own wheel,
            // not what the camera keeps: while the window has the focus the windows take the wheel from the camera,
            // and the rows must still scroll under it.
            Some(ScrollList::Rows(controls)) => {
                let window = hud.windows.id(role);
                let wheel = frame
                    .input
                    .cursor
                    .filter(|&point| {
                        self.ui.messages.focused().is_none()
                            && crate::items::core::window_at(&self.ui.windows, point, |_| true) == window
                    })
                    .map_or(0.0, |_| frame.input.wheel[1]);
                let events = hud.death.rows.input(tree, &controls, frame, wheel);
                if let Some(tree) = hud.windows.tree_mut(&mut self.ui.windows, role) {
                    hud.death.rows.sync(tree, &controls);
                }
                events.double.or_else(|| clicked(hud.death.rows.selected()))
            }
            None => return,
        };
        let Some(row) = row else { return };
        let message = if row == 0 {
            ClientMessage::RespawnRequest
        } else {
            let Some(scroll) = hud.death.scrolls.get(row - 1) else {
                return;
            };
            let Some(own) = self.world_entities.as_ref().and_then(|world| world.store.own()) else {
                return;
            };
            ClientMessage::ItemUse {
                seq: hud.items.core.sequence(),
                at: pos(scroll.at),
                serial: scroll.serial,
                target: Some(own),
                point: None,
                status: None,
            }
        };
        hud.windows.show(&mut self.ui.windows, role, false);
        if let Err(error) = self.send_world(message) {
            tracing::warn!(%error, "resurrection choice send failed");
        }
        if row != 0 {
            let text = Text {
                profile: &self.content.profile,
                catalog: &self.content.strings,
                language: &self.options.language,
            };
            self.hud_notice_box(RESPAWN_REFUSED, text.hud(HudString::ResurrectionRefused, &[]));
        }
    }
}

/// The resurrection choice list: its list node, or the row controls `hud.windows.resurrection.rows.List_item` binds
/// it to (UIS-035A, Q-2408).
enum ScrollList {
    Node(NodeId),
    Rows(RowControls),
}

fn scroll_list(profile: &Profile, tree: &UiTree, lookup: &Lookup<'_>) -> Option<ScrollList> {
    match cs_profile::engine::hud::list_rows(profile, WindowRole::Resurrection.name(), "List_item") {
        Some(binding) => {
            RowControls::resolve(&binding, tree, |path| lookup.find_any(tree, path)).map(ScrollList::Rows)
        }
        None => lookup.find(tree, "List_item").map(ScrollList::Node),
    }
}

fn set_scroll_list(hud: &mut Hud, ui: &mut WindowManager, text: Text<'_>, scrolls: &[Scroll]) -> Option<()> {
    let role = WindowRole::Resurrection;
    let tree = hud.windows.tree_mut(ui, role)?;
    let lookup = Lookup::new(text.profile, role, tree, None);
    lookup.find(tree, "btn_ok")?;
    let town = Row::new(text.hud(HudString::ResurrectionTown, &[]));
    let rows = std::iter::once(town)
        .chain(scrolls.iter().map(|scroll| Row::new(&scroll.label)))
        .collect();
    match scroll_list(text.profile, tree, &lookup)? {
        ScrollList::Node(node) => {
            let ControlState::List(list) = &mut tree.node_mut(node)?.control else {
                return None;
            };
            list.set_rows(rows);
            list.set_row_height(hud.settings.respawn_row_height);
            list.set_first_row(0);
            list.set_selected(Some(0));
        }
        // UIS-035A (Q-2408): the entries go into the rows from the first, the first selected.
        ScrollList::Rows(controls) => {
            let list = &mut hud.death.rows;
            list.set_entries(rows);
            list.set_first(0);
            list.set_selected(Some(0));
            list.sync(tree, &controls);
        }
    }
    Some(())
}
