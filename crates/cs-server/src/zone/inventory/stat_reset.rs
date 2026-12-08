use cs_proto::{EntityId, Role, ServerMessage, StatReset, StatResetCode as Code, StatResetResult};
use cs_script::Value;
use cs_storage::{CharId, GmLevel, ItemLogKind};
use tokio::sync::oneshot;

use super::{TransferReply, Zone, windows::Window};
use crate::inventory::{ItemOutcome, log};
use crate::zone::{Resident, ZoneError};

pub(super) struct Commit {
    pub(super) entity: EntityId,
    pub(super) stats: Vec<cs_storage::StatValue>,
    result: StatResetResult,
    /// GM-002 `statreset` (Q-1603): the GM's answer, the free points or the refusal.
    gm: Option<oneshot::Sender<Result<u32, ZoneError>>>,
}

impl Zone {
    pub(in crate::zone) fn stat_reset(&mut self, entity: EntityId, request: StatReset) {
        let Some(player) = self.residents.get(&entity) else {
            return;
        };
        let stats = &self.simulation.stats;
        let mut result = StatResetResult {
            query: request.query,
            code: Code::TooFar,
            price: 0,
            free_points: stats.free_stat_points(&player.character.state),
            detail: None,
        };
        let menu = self.checked_window(player, request.npc, |window| {
            matches!(window, Window::Menu(_) | Window::StatReset(_))
        });
        let authorized = match menu {
            Ok(Window::Menu(menu) | Window::StatReset(menu)) => {
                self.menu_has_action(menu, "stat_reset").then_some(menu)
            }
            _ => None,
        };
        let Some(menu) = authorized.filter(|_| player.alive() && !player.inventory.trading()) else {
            player
                .output
                .send(Role::World, ServerMessage::StatResetResult(result));
            return;
        };
        let character = stat_reset_view(player);
        let args = std::slice::from_ref(&character);
        result.price = self
            .rules
            .call_override("stat_reset_price", args)
            .and_then(|value| value.as_int().and_then(|price| u64::try_from(price).ok()))
            .unwrap_or(0);
        result.code = self.stat_reset_code(player, args);
        let state = &player.character.state;
        if !request.query && request.price != result.price {
            result.code = Code::PriceChanged;
        } else if !request.query && result.code == Code::Ok && state.money < result.price {
            result.code = Code::NotEnoughMoney;
        }
        let reset = (!request.query && result.code == Code::Ok)
            .then(|| self.stat_reset_effect(player, args))
            .flatten();
        let plan = if let Some((next, free_points)) = reset {
            result.free_points = free_points;
            let payment = self.world_fee(
                player,
                result.price,
                Some(log(
                    &player.character,
                    ItemLogKind::Fee,
                    None,
                    result.price,
                    false,
                    crate::login::now(),
                )),
            );
            Some((payment, next))
        } else {
            if !request.query && result.code == Code::Ok {
                result.code = Code::Other;
            }
            None
        };
        if let Some(player) = self.residents.get_mut(&entity)
            && let Some(session) = &mut player.inventory.window
            && matches!(session.window, Window::Menu(_))
        {
            session.window = Window::StatReset(menu);
        }
        if let Some((plan, next)) = plan {
            self.begin_item_transfer_with(
                plan,
                TransferReply::StatReset(Commit {
                    entity,
                    stats: next,
                    result,
                    gm: None,
                }),
            );
        } else if let Some(player) = self.residents.get(&entity) {
            player
                .output
                .send(Role::World, ServerMessage::StatResetResult(result));
        }
    }

    /// NQS-091's check code: `stat_reset_check`'s, or, when it names none, `equipped` while an
    /// item is worn.
    fn stat_reset_code(&self, player: &Resident, args: &[Value]) -> Code {
        let check = self.rules.call_override("stat_reset_check", args);
        match check.as_ref().and_then(Value::as_str) {
            Some("not_enough_money") => Code::NotEnoughMoney,
            Some("nothing_to_reset") => Code::NothingToReset,
            Some("equipped") => Code::Equipped,
            Some("level") => Code::Level,
            Some("class") => Code::Class,
            Some("price_changed") => Code::PriceChanged,
            Some("too_far") => Code::TooFar,
            Some("other") => Code::Other,
            _ if player
                .character
                .state
                .inventory
                .iter()
                .any(|slot| slot.place.area == self.simulation.inventory.worn()) =>
            {
                Code::Equipped
            }
            _ => Code::Ok,
        }
    }

    /// NQS-091's effect: the stats after `stat_reset(character)` (or the creation base) and the
    /// free points; none when the rule's answer cannot be applied.
    fn stat_reset_effect(
        &self,
        player: &Resident,
        args: &[Value],
    ) -> Option<(Vec<cs_storage::StatValue>, u32)> {
        let default = self.simulation.creation.creation_base(&player.character);
        let custom = self.rules.call_override("stat_reset", args);
        self.simulation
            .stats
            .reset_stats(&player.character.state, default, custom.as_ref())
    }

    /// GM-002 `statreset` (Q-1603): NQS-091 with price 0 and no NPC. `stat_reset_check` applies
    /// except `not_enough_money`; the effect is written as the NPC's is (a fee of 0, logged), and
    /// the character gets `SelfStats` and `StatResetResult { ok }`. The GM is answered with the
    /// free points after the write, or the refusal.
    pub(in crate::zone) fn gm_stat_reset(
        &mut self,
        target: CharId,
        caller_level: GmLevel,
        reply: oneshot::Sender<Result<u32, ZoneError>>,
    ) {
        let player = match self.resident_in_zone(target) {
            Some(player) => player,
            None => {
                let _ = reply.send(Err(ZoneError::GmPlayer));
                return;
            }
        };
        let refusal =
            if let Err(error) = crate::zone::gm::check_target(caller_level, player.session.gm_level()) {
                Some(error)
            } else if !player.alive() {
                Some(ZoneError::GmDead)
            } else if player.inventory.trading() || player.inventory.transfer_pending {
                Some(ZoneError::InventoryBusy)
            } else {
                None
            };
        if let Some(error) = refusal {
            let _ = reply.send(Err(error));
            return;
        }
        let character = stat_reset_view(player);
        let args = std::slice::from_ref(&character);
        let code = match self.stat_reset_code(player, args) {
            Code::NotEnoughMoney => Code::Ok,
            code => code,
        };
        if code != Code::Ok {
            let _ = reply.send(Err(ZoneError::GmStatReset(code)));
            return;
        }
        let Some((next, free_points)) = self.stat_reset_effect(player, args) else {
            let _ = reply.send(Err(ZoneError::GmStatReset(Code::Other)));
            return;
        };
        let entry = log(
            &player.character,
            ItemLogKind::Fee,
            None,
            0,
            false,
            crate::login::now(),
        );
        let plan = self.world_fee(player, 0, Some(entry));
        let entity = player.spawn.id;
        self.begin_item_transfer_with(
            plan,
            TransferReply::StatReset(Commit {
                entity,
                stats: next,
                result: StatResetResult {
                    query: false,
                    code: Code::Ok,
                    price: 0,
                    free_points,
                    detail: None,
                },
                gm: Some(reply),
            }),
        );
    }

    pub(super) fn finish_stat_reset(&mut self, mut commit: Commit, outcome: ItemOutcome<()>) {
        let Some(player) = self.residents.get(&commit.entity) else {
            if let Some(gm) = commit.gm {
                let _ = gm.send(Err(ZoneError::GmPlayer));
            }
            return;
        };
        let free_points = commit.result.free_points;
        let answer = match outcome {
            Err(error) => {
                commit.result.code = Code::Other;
                commit.result.free_points = self.simulation.stats.free_stat_points(&player.character.state);
                Err(ZoneError::from(error))
            }
            Ok(()) => {
                player.send_stats();
                Ok(free_points)
            }
        };
        player
            .output
            .send(Role::World, ServerMessage::StatResetResult(commit.result));
        if let Some(gm) = commit.gm {
            let _ = gm.send(answer);
        }
    }
}

/// The character view NQS-091's rules take.
fn stat_reset_view(player: &Resident) -> Value {
    crate::zone::rules::CharacterRuleInput::live(
        &player.character,
        &player.rule_stats.base,
        player.spawn.form,
        player.spawn.state,
        player.rule_stats.equipment.clone(),
        player.rule_stats.inventory_profile.as_deref(),
    )
    .for_player_rule(&player.rule_stats)
    .into_value()
}
