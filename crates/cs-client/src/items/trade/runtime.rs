//! Connects the trade window to the world session and HUD.

use cs_profile::engine::items_ui::Options;
use cs_ui::{BoxAnswer, windows::WindowId};

use super::{FrontRuntime, item_runtime::data};
use crate::{
    hud::plates::PlateMarks,
    items::{
        ItemUi,
        inventory::Effect,
        tooltip::Kind,
        trade::{self, Trade},
    },
    session::messages::{ItemInst, NpcWindow, ServerMessage, TradePhase},
};

impl FrontRuntime {
    pub(super) fn observe_trade(&mut self, message: &ServerMessage) {
        if !matches!(
            message,
            ServerMessage::TradeState { .. }
                | ServerMessage::TradeAsked { .. }
                | ServerMessage::TradeOffers { .. }
                | ServerMessage::ShopOpen { .. }
                | ServerMessage::NpcWindowClose {
                    window: NpcWindow::Shop,
                    ..
                }
        ) {
            return;
        }
        let refuse = self
            .current_setting("social.refuse_trade")
            .and_then(toml::Value::as_bool)
            == Some(true);
        let name = self
            .player
            .as_ref()
            .map_or("", |player| player.character.summary.name.as_str());
        let Some(hud) = &mut self.hud else { return };
        // IWN-083A (Q-2597): a log line's item takes the colour of its tooltip's name line in the context `trade`.
        let info = &hud.item_info;
        let carried = &info.tooltip.carried;
        let values = self.player.as_ref().map(|player| {
            info.status.values(
                &player.character,
                &self.content.tables,
                &self.content.profile,
                carried.money,
                carried.weight,
                carried.capacity,
            )
        });
        let tooltip_data = crate::items::tooltip::source::Data {
            profile: self.content.item_profile.as_ref(),
            tables: &self.content.tables,
        };
        let name_colour = |item: &ItemInst| {
            info.tooltip.name_colour(
                (&info.rows, &self.content.profile),
                tooltip_data,
                values.as_ref()?,
                (item, Kind::Trade),
            )
        };
        let ItemUi {
            core,
            trade,
            player,
            rows,
            ..
        } = &mut hud.items;
        let options = Options::from_profile(&self.content.profile);
        let data = data(&self.content, &self.options.language, player, rows, &options);
        let effects = trade.observe(
            core,
            &mut self.ui.windows,
            &hud.item_windows,
            &data,
            (name, refuse),
            (message, &name_colour),
        );
        self.item_effects(effects);
    }

    pub(super) fn trade_box_answer(&mut self, role: &str, answer: BoxAnswer) -> bool {
        if !Trade::is_box(role) {
            return false;
        }
        if let Some(effect) = self
            .hud
            .as_mut()
            .and_then(|hud| hud.items.trade.answer(&hud.items.core, role, answer))
        {
            self.item_effects(vec![effect]);
        }
        true
    }

    pub(crate) fn trade_ask(&mut self) {
        let target = match self.world_target() {
            Some(crate::world::pick::Selection::Entity(id)) => Some(id),
            _ => None,
        };
        self.trade_ask_target(target);
    }

    pub(crate) fn trade_ask_target(&mut self, target: Option<u32>) {
        if self.merchant_trade_refused(target) {
            self.merchant_trade_notice();
            return;
        }
        let own_name = self
            .player
            .as_ref()
            .map_or("", |player| player.character.summary.name.as_str());
        let Some(hud) = &mut self.hud else { return };
        let options = Options::from_profile(&self.content.profile);
        let ItemUi {
            core,
            trade,
            player,
            rows,
            ..
        } = &mut hud.items;
        let data = data(&self.content, &self.options.language, player, rows, &options);
        let store = self.world_entities.as_ref().map(|world| &world.store);
        let mover = self.world_controls.as_ref().map(|controls| &controls.mover);
        let own = store.and_then(|store| store.own_entity()).zip(mover);
        let entity = target.and_then(|id| store?.get(id));
        if let Some(message) = trade.ask(core, &self.ui.windows, &data, target, entity, own) {
            trade.asking(core, &data, own_name);
            self.item_effects(vec![Effect::Send(message)]);
        }
        self.item_notices();
    }

    pub(crate) fn trade_blocks_window(&self, name: &str) -> bool {
        self.hud
            .as_ref()
            .is_some_and(|hud| trade::blocks_window(&hud.items.core, &self.content.profile, name))
    }

    pub(crate) fn trade_active(&self) -> bool {
        self.hud
            .as_ref()
            .is_some_and(|hud| trade::active(&hud.items.core))
    }

    pub(super) fn restrict_trade_pointer(&mut self) -> Vec<WindowId> {
        let Some(hud) = &self.hud else { return Vec::new() };
        let windows: Vec<_> = self
            .ui
            .windows
            .visible()
            .filter(|(_, window)| {
                window.name() != "confirm_box" && !trade::icon_window(&hud.item_windows, window.name())
            })
            .map(|(id, _)| id)
            .collect();
        windows
            .into_iter()
            .filter(|&id| !self.ui.windows.suspend_pointer(id, true))
            .collect()
    }

    pub(super) fn refresh_trade(&mut self) {
        let Some(hud) = &self.hud else { return };
        if hud.items.core.copy.trade_phase != Some(TradePhase::Open) {
            return;
        }
        let options = Options::from_profile(&self.content.profile);
        let ItemUi {
            core,
            trade,
            player,
            rows,
            ..
        } = &hud.items;
        let data = data(&self.content, &self.options.language, player, rows, &options);
        let name = self
            .player
            .as_ref()
            .map_or("", |player| player.character.summary.name.as_str());
        let event_player = self.merchant_event_player();
        let marks = self.world_entities.as_ref().map(|world| PlateMarks {
            entities: &world.store,
            hostility: world.hostility(&self.content),
            event_player,
            party: &world.targeting.party,
        });
        trade.refresh(
            core,
            &mut self.ui.windows,
            &hud.item_windows,
            &data,
            name,
            (
                |id| {
                    let marks = marks?;
                    trade::partner_colour(&data, marks.entities, id, |entity, own, name| {
                        hud.plate_colour_mark(marks, entity, own, name)
                    })
                },
                self.controls.text_metrics(),
            ),
        );
    }
}
