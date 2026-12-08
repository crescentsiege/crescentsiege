//! Town, recommendations and helper event routing (HLP-080 to HLP-093).

use super::*;
use crate::m10::{
    field, profile_str,
    town::{self, row_int},
};
use cs_profile::ProfileValue;

impl FrontRuntime {
    pub(in crate::front) fn helper_town_only(&self) -> bool {
        town::listed(
            &self.content.profile,
            "hlp.town.only_levels",
            self.input.world.gm_level.into(),
        )
    }

    pub(in crate::front) fn helper_server_action(&mut self, action: &str) -> bool {
        match action {
            "town" => self.return_to_town(),
            "recommend" => {
                if let Some(target) = self.world_entities.as_ref().and_then(|entities| {
                    let target = entities.store.get(entities.selected?)?;
                    (target.kind == cs_world::entities::Kind::Player).then_some(target.id)
                }) {
                    self.nqp_send(ClientMessage::Recommend { target });
                }
            }
            _ => return false,
        }
        true
    }

    fn return_to_town(&mut self) {
        if self.nqp.chat_room
            || self
                .world_controls
                .as_ref()
                .is_some_and(|controls| controls.mover.locks.stunned)
        {
            return;
        }
        let Some(player) = &self.player else { return };
        if let Some(reason) = town::refusal(
            &self.content.profile,
            player.zone,
            player.character.hp,
            player.character.hp_max,
        ) {
            self.nqp_info(self.nqp_text(reason, &[]), self.helper_colour("hlp.town.colour"));
            return;
        }
        let seq = self.nqp.town_seq.wrapping_add(1);
        if self.nqp_send(ClientMessage::TownReturn { seq }) {
            self.nqp.town_seq = seq;
        }
    }

    fn helper_colour(&self, key: &str) -> u32 {
        self.content.profile.int(key).unwrap_or(i64::from(u32::MAX)) as u32
    }

    pub(super) fn helper_observe(&mut self, message: &ServerMessage) {
        use crate::session::social::RoomEventKind;
        let own = self.world_entities.as_ref().and_then(|world| world.store.own());
        match message {
            ServerMessage::RoomState { .. } => {
                self.nqp.chat_room = true;
                if let Some(id) = self.nqp_window("task_bar_sub") {
                    self.ui.windows.hide(id);
                }
            }
            ServerMessage::RoomEvent { kind, name } => {
                if *kind == RoomEventKind::Closed
                    || matches!(kind, RoomEventKind::Left | RoomEventKind::Kicked)
                        && name.as_ref().is_none_or(|name| {
                            self.player
                                .as_ref()
                                .is_some_and(|player| &player.character.summary.name == name)
                        })
                {
                    self.nqp.chat_room = false;
                }
            }
            ServerMessage::TownResult { code, .. } => {
                if let Some(line) = town::result(*code).and_then(|id| self.helper_optional_text(id)) {
                    self.nqp_info(line, self.helper_colour("hlp.town.colour"));
                }
            }
            ServerMessage::MoneyBonus { id, times } => {
                if own == Some(*id) {
                    self.raise_helper_bonus("hlp.events.money_bonus", *times);
                }
            }
            ServerMessage::ExperienceBonus { id, times } if own == Some(*id) => {
                self.raise_helper_bonus("hlp.events.experience_bonus", *times);
            }
            ServerMessage::InventoryUpdate { reason, changes, .. } => {
                let Some(reason) = inventory_reason(*reason) else {
                    return;
                };
                let mut events = Vec::new();
                for inst in changes.iter().filter_map(|change| change.inst.as_ref()) {
                    let Some(rarity) = self.helper_rarity(inst.item) else {
                        continue;
                    };
                    if let Some(event) = self.content.profile.list("hlp.events.items").unwrap_or_default().iter().find_map(|row| {
                        let has = |key, value| matches!(field(row, key), Some(ProfileValue::List(list)) if list.contains(&value));
                        (has("reasons", reason.into()) && has("rarities", i64::from(rarity).into()))
                            .then(|| field(row, "event").and_then(profile_str)).flatten()
                    }) {
                        events.push(event.to_owned());
                    }
                }
                for event in events {
                    self.enqueue_helper_event(&event, None);
                }
            }
            _ => {}
        }
    }

    fn helper_rarity(&self, item: u32) -> Option<u8> {
        use cs_world::items::{ItemValue, resolve_rows};
        let profile = self.content.item_profile.as_ref()?;
        let rows = resolve_rows(
            self.content.tables.get("items")?,
            self.content.tables.get("item_variants"),
            profile.variant_divisor(),
            profile.missing_variant_uses_base(),
            item,
        )?;
        match rows.view(profile, item).get("rarity")? {
            ItemValue::UInt(value) => u8::try_from(value).ok(),
            _ => None,
        }
    }

    fn raise_helper_bonus(&mut self, key: &str, times: u16) {
        let raised = self
            .content
            .profile
            .list(key)
            .unwrap_or_default()
            .iter()
            .find_map(|row| {
                if row_int(row, "times") != Some(times.into()) {
                    return None;
                }
                Some((
                    field(row, "event").and_then(profile_str)?.to_owned(),
                    row_int(row, "key").map(|v| v as i32),
                ))
            });
        if let Some((event, key)) = raised {
            self.enqueue_helper_event(&event, key);
        }
    }
}

fn inventory_reason(reason: crate::session::messages::InventoryReason) -> Option<&'static str> {
    use crate::session::messages::InventoryReason::*;
    Some(match reason {
        Move => "move",
        PickUp => "pick_up",
        Buy => "buy",
        Sell => "sell",
        Use => "use",
        Wear => "wear",
        Repair => "repair",
        Service => "service",
        Trade => "trade",
        Storage => "storage",
        Script => "script",
        Gm => "gm",
        Expire => "expire",
        Destroy => "destroy",
        Drop => "drop",
        Other => "other",
        Mail => "mail",
        Clan => "clan",
        War => "war",
        Quest => "quest",
        Skill => "skill",
        Fee => "fee",
        Companion => "companion",
        Stall => "stall",
        Mall => "mall",
        Seal => "seal",
        Unknown(_) => return None,
    })
}
