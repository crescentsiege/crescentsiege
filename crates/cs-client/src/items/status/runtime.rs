//! Connects the status, tooltip and durability views to the existing HUD lifecycle.

use cs_profile::engine::{
    front::{MessageBehaviour, MessageStyle},
    items_ui::Options,
};
use cs_ui::UiFrame;

use crate::{
    front::{FrontRuntime, Screen, roles::PostedBox},
    hud::Text,
    items::{
        prices::Prices,
        status::{Presentation, Status, Warning},
        tooltip::{
            HoverFrame,
            source::{Data, Pages},
        },
    },
    session::messages::ClientMessage,
};

impl FrontRuntime {
    /// ITM-077: hands the own player's wear overlay choices from the inventory copy to the entity store,
    /// which dresses the own character again when they change. Until the copy arrives nothing is handed
    /// over, so the own player's `EntityLooks.wear` is used (Q-1571).
    pub(super) fn sync_own_wear(&mut self) {
        let (Some(hud), Some(world)) = (&self.hud, &mut self.world_entities) else {
            return;
        };
        if !hud.item_info.tooltip.inventory_received() {
            return;
        }
        let data = Data {
            profile: self.content.item_profile.as_ref(),
            tables: &self.content.tables,
        };
        let carried = &hud.item_info.tooltip.carried;
        let wear = crate::items::durability::own_wear(
            data,
            data.worn_area().into_iter().flat_map(|area| carried.worn(area)),
        );
        world.store.set_own_wear(wear, self.time.now);
    }

    pub(super) fn refresh_item_info(&mut self, frame: Option<&UiFrame>) {
        if self.screen != Screen::World {
            return;
        }
        if let Some(frame) = frame
            && let Some(hud) = &self.hud
            && let Some(close) = hud.item_windows.control(&self.ui.windows, "status", "btn_close")
            && Status::clicked(&frame.events).any(|node| node == close)
            && super::super::clan_runtime::State::dismiss_dialog(&mut self.ui.windows)
        {
            return;
        }
        let mail = frame
            .and_then(|frame| frame.input.cursor)
            .and_then(|point| self.mail_hover_item(point));
        let quest = frame
            .and_then(|frame| frame.input.cursor)
            .and_then(|point| self.quest_hover_item(point))
            .map(|(window, item)| (window, item.clone()));
        let excluded_zone = self
            .world_entities
            .as_ref()
            .and_then(|world| world.zone_rules(&self.content).hostility)
            .is_some_and(|rule| {
                self.content
                    .profile
                    .list("wkc.zone_rule_not")
                    .unwrap_or_default()
                    .contains(&i64::from(rule).into())
            });
        let drawn_cells = frame
            .and_then(|frame| frame.input.cursor)
            .and_then(|point| self.drawn_item_cells(point));
        let (Some(player), Some(hud)) = (&self.player, &mut self.hud) else {
            return;
        };
        let ui = &mut self.ui.windows;
        let windows = &mut hud.item_windows;
        let info = &mut hud.item_info;
        let text = Text {
            profile: &self.content.profile,
            catalog: &self.content.strings,
            language: &self.options.language,
        };
        let data = Data {
            profile: self.content.item_profile.as_ref(),
            tables: &self.content.tables,
        };
        let presentation = Presentation {
            rows: &info.rows,
            settings: &info.settings,
            text,
        };
        let now = self.time.now;
        let character = &player.character;
        let nation = character.summary.nation;
        let mut request = None;
        let mut boxes = Vec::new();

        let carried = &info.tooltip.carried;
        let totals = [
            carried.money,
            u64::from(carried.weight),
            u64::from(carried.capacity),
        ];
        if let Some(frame) = frame {
            let values = info.status.values(
                character,
                data.tables,
                text.profile,
                carried.money,
                carried.weight,
                carried.capacity,
            );
            let points = Status::points(&values, text.profile);
            let mut ids = std::collections::BTreeMap::new();
            if points {
                ids.extend(
                    info.rows
                        .status_raise
                        .iter()
                        .filter_map(|line| Some((line.stat.as_str(), values.stat_ids(&line.stat)?.0))),
                );
            }
            if let Some(stat) =
                info.status
                    .activate(windows, ui, &info.rows, Status::clicked(&frame.events), &ids)
            {
                request = Some(info.status.spend(
                    &mut hud.items.core,
                    stat,
                    now + f64::from(info.settings.reply_timeout),
                ));
            }
        } else if info.status.timeout(now) {
            request = Some(ClientMessage::InventoryRequest);
        }

        info.status.pages(windows, ui, &info.rows, nation);
        let values = info.status.values(
            character,
            data.tables,
            text.profile,
            carried.money,
            carried.weight,
            carried.capacity,
        );
        info.status.render(windows, ui, &info.rows, text, &values);
        if let Some(frame) = frame {
            let cursor = frame.input.cursor.filter(|_| self.boxes.is_empty());
            let merchant = cursor.and_then(|point| hud.items.merchants.hover(&hud.items.core, ui, point));
            let options = Options::from_profile(&self.content.profile);
            let item_data = crate::front::item_runtime::data(
                &self.content,
                &self.options.language,
                &hud.items.player,
                &hud.items.rows,
                &options,
            );
            // IWN-058A (Q-2596): the compare key's state this frame.
            let keys = &self.input.keys;
            info.tooltip.hold_compare(|code| keys.code(code).down);
            info.tooltip.present(
                windows,
                ui,
                self.controls.text_metrics(),
                presentation,
                HoverFrame {
                    data,
                    player: &values,
                    familiar_records: &hud.items.player.familiar_records,
                    cursor,
                    view_items: [mail.as_ref(), quest.as_ref()]
                        .map(|entry| entry.map(|(window, item)| (*window, item))),
                    merchant: merchant.as_ref().map(|(window, item)| (*window, item)),
                    pages: Pages {
                        shop: hud.items.npc_windows.npc.shop.open_page(),
                        storage: hud
                            .items
                            .npc_windows
                            .storage
                            .page_view(&hud.items.core)
                            .map(|(_, view)| view),
                    },
                    seals: hud.items.merchants.seal_records(),
                    inventory: &hud.items.inventory,
                    loot: &hud.items.npc_windows.loot,
                    rules: self.content.rules.as_deref(),
                    prices: Some(Prices {
                        data: &item_data,
                        copy: &hud.items.core.copy,
                    }),
                    drawn_cells,
                },
            );
        } else {
            info.durability
                .update(windows, ui, data, &values, carried, presentation);
            let warnings = info.status.warnings(
                &info.rows,
                text,
                character,
                data.tables,
                totals,
                (info.settings.fail_colour, excluded_zone),
            );
            for warning in warnings {
                match warning {
                    Warning::Line(line) => hud.information(ui, text, line),
                    Warning::OkBox { row, text } => boxes.push((row, text)),
                }
            }
        }
        for (row, text) in boxes {
            self.status_warning_box(row, text);
        }

        if let Some(request) = request {
            let seq = match request {
                ClientMessage::SpendStatPoint { seq, .. } => Some(seq),
                _ => None,
            };
            if let Err(error) = self.send_world(request) {
                tracing::warn!(%error, "could not send character page request");
                if let (Some(seq), Some(hud)) = (seq, &mut self.hud) {
                    hud.item_info.status.clear_request(seq);
                }
            }
        }
    }

    /// IWN-033: shows a warning row's text in an OK box (UIS-051) unless a box with that text is
    /// already open (Q-1600).
    fn status_warning_box(&mut self, row: usize, text: String) {
        if text.is_empty() || self.boxes.iter().any(|posted| posted.text == text) {
            return;
        }
        let role = format!("{}.{row}", crate::items::STATUS_WARNING_BOX);
        self.post_resolved_box(PostedBox {
            text_id: role.clone(),
            role,
            text,
            title_id: None,
            title: None,
            style: MessageStyle::Ok,
            behaviour: MessageBehaviour::None,
        });
    }
}
