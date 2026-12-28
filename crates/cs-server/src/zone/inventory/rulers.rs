//! NPC and world-session entry points for the ruler features.

use cs_proto::{
    ClientMessage, ElectionReply, ElectionRequest, EntityId, ImpeachReply, ImpeachReplyOp, ImpeachRequest,
    ImpeachRequestOp, InventoryReason, MapVoteReply, MapVoteReplyOp, MapVoteRequest, MapVoteRequestOp,
    RulerCommand, RulerCommandResult, RulerWindow, ServerMessage, TreasuryReply, TreasuryRequest, WkcCode,
};
use cs_storage::{CharId, WarPayout};

use super::{Resident, Zone, windows::Window};
use crate::{
    inventory::{ItemError, from_slots, initial_item, into_slots},
    war::{
        CommandCaller,
        rulers::{Feature, payout},
    },
};

#[derive(Debug)]
pub(crate) enum Request {
    Election(ElectionRequest),
    Impeach(ImpeachRequest),
    Treasury(TreasuryRequest),
    MapVote(MapVoteRequest),
    Command(RulerCommand, Option<CommandCaller>),
}

impl Request {
    pub(crate) fn from_client(message: &ClientMessage) -> Option<Self> {
        Some(match message {
            ClientMessage::ElectionRequest(request) => Self::Election(request.clone()),
            ClientMessage::ImpeachRequest(request) => Self::Impeach(request.clone()),
            ClientMessage::TreasuryRequest(request) => Self::Treasury(request.clone()),
            ClientMessage::MapVoteRequest(request) => Self::MapVote(request.clone()),
            ClientMessage::RulerCommand(request) => Self::Command(request.clone(), None),
            _ => return None,
        })
    }

    pub(crate) fn refusal(&self, code: WkcCode) -> ServerMessage {
        match self {
            Self::Election(request) => ServerMessage::ElectionReply(ElectionReply {
                op: request.op,
                code,
                phase: None,
                starts: None,
                ends: None,
                nominees: Vec::new(),
                text: None,
            }),
            Self::Impeach(request) => ServerMessage::ImpeachReply(ImpeachReply {
                op: match request.op {
                    ImpeachRequestOp::Propose => ImpeachReplyOp::Propose,
                    ImpeachRequestOp::SenateVote => ImpeachReplyOp::SenateVote,
                    ImpeachRequestOp::PublicVote => ImpeachReplyOp::PublicVote,
                    ImpeachRequestOp::Status => ImpeachReplyOp::Status,
                    ImpeachRequestOp::Supporters => ImpeachReplyOp::Supporters,
                },
                code,
                phase: None,
                ends: None,
                names: Vec::new(),
            }),
            Self::Treasury(request) => ServerMessage::TreasuryReply(TreasuryReply {
                op: request.op,
                code,
                amount: None,
                rate: None,
                text: None,
            }),
            Self::MapVote(request) => ServerMessage::MapVoteReply(MapVoteReply {
                npc: request.npc,
                op: match request.op {
                    MapVoteRequestOp::Time => MapVoteReplyOp::Time,
                    MapVoteRequestOp::Maps => MapVoteReplyOp::Maps,
                    MapVoteRequestOp::Vote => MapVoteReplyOp::Vote,
                },
                code,
                closes_in: None,
                zones: Vec::new(),
                voted: None,
            }),
            Self::Command(request, _) => ServerMessage::RulerCommandResult(RulerCommandResult {
                command: request.command,
                code,
            }),
        }
    }
}

impl Zone {
    pub(super) fn open_ruler_feature(&mut self, entity: EntityId, npc: EntityId, feature: Feature) {
        let Some(player) = self.residents.get(&entity) else {
            return;
        };
        let wars = &self.simulation.wars;
        let character = &player.character;
        let message = match feature {
            Feature::Election | Feature::Treasury => wars.ruler_open(
                self.world,
                character.nation,
                character.id,
                npc,
                if feature == Feature::Election {
                    RulerWindow::Election
                } else {
                    RulerWindow::Treasury
                },
            ),
            Feature::MapVote => ServerMessage::MapVoteReply(wars.open_map_vote(self.world, character, npc)),
        };
        self.set_npc_window(entity, npc, Window::Ruler(feature), 0, message);
    }

    fn allowed_ruler_window(&self, player: &Resident, npc: EntityId, feature: Feature) -> bool {
        player.alive()
            && !player.inventory.trading()
            && self
                .checked_window(player, npc, |window| window == Window::Ruler(feature))
                .is_ok()
            && self
                .npcs
                .entities
                .get(&npc)
                .is_some_and(|npc| npc.accepts_interact(player, &self.simulation.npc))
    }

    pub(in crate::zone) async fn ruler_request(
        &mut self,
        character: CharId,
        request: Request,
    ) -> ServerMessage {
        let Some(player) = self.resident_in_zone(character) else {
            return request.refusal(if matches!(request, Request::Command(_, Some(_))) {
                WkcCode::NotFound
            } else {
                WkcCode::NotAllowed
            });
        };
        let entity = player.spawn.id;
        let simulation = self.simulation.clone();
        let wars = &simulation.wars;
        let row = &player.character;
        let (reply, payment) = match request {
            Request::Election(request) => {
                let allowed = self.allowed_ruler_window(player, request.npc, Feature::Election);
                (
                    ServerMessage::ElectionReply(
                        wars.election(
                            &simulation,
                            row,
                            self.war_flags_view(row, &player.spawn, &player.rule_stats),
                            request,
                            allowed,
                        )
                        .await,
                    ),
                    None,
                )
            }
            Request::Impeach(request) => {
                let allowed = match request.npc {
                    Some(npc) => self.allowed_ruler_window(player, npc, Feature::Election),
                    None => request.op == ImpeachRequestOp::SenateVote,
                };
                if request.op == ImpeachRequestOp::Propose && player.inventory.transfer_pending {
                    return Request::Impeach(request).refusal(WkcCode::Busy);
                }
                let (reply, charged) = wars
                    .impeach(
                        &simulation,
                        row,
                        self.war_flags_view(row, &player.spawn, &player.rule_stats),
                        request,
                        allowed,
                    )
                    .await;
                let area = simulation.inventory.companion_area();
                let money = charged.then(|| payout(row, wars.impeachment_money(row.state.money), None, area));
                (ServerMessage::ImpeachReply(reply), money)
            }
            Request::Treasury(request) => {
                let allowed = self.allowed_ruler_window(player, request.npc, Feature::Treasury);
                if player.inventory.transfer_pending
                    && matches!(
                        request.op,
                        cs_proto::TreasuryOp::Collect | cs_proto::TreasuryOp::RulerItem
                    )
                {
                    return Request::Treasury(request).refusal(WkcCode::Busy);
                }
                let (reply, payment) = wars
                    .treasury(&simulation, row, request, allowed, || {
                        self.plan_ruler_item(player)
                    })
                    .await;
                (ServerMessage::TreasuryReply(reply), payment)
            }
            Request::MapVote(request) => {
                let allowed = self.allowed_ruler_window(player, request.npc, Feature::MapVote);
                (
                    ServerMessage::MapVoteReply(
                        wars.map_vote(
                            &simulation,
                            row,
                            self.war_flags_view(row, &player.spawn, &player.rule_stats),
                            request,
                            allowed,
                        )
                        .await,
                    ),
                    None,
                )
            }
            Request::Command(request, caller) => {
                let command = request.command;
                if caller.is_some() && player.inventory.transfer_pending {
                    return Request::Command(request, caller).refusal(WkcCode::Busy);
                }
                let result = wars
                    .run_ruler_command(
                        &simulation,
                        caller.unwrap_or_else(|| row.into()),
                        request,
                        caller.map(|_| row),
                        |zone| self.time.snapshot(zone).weather,
                    )
                    .await;
                match result {
                    Ok(payment) => (
                        ServerMessage::RulerCommandResult(RulerCommandResult {
                            command,
                            code: WkcCode::Ok,
                        }),
                        payment,
                    ),
                    Err(code) => (
                        ServerMessage::RulerCommandResult(RulerCommandResult { command, code }),
                        None,
                    ),
                }
            }
        };
        if let Some(payment) = payment
            && let Some(player) = self.residents.get_mut(&entity)
        {
            let old = player.character.state.inventory.clone();
            player.character.state.money = payment.money;
            player.character.state.item_revision += 1;
            if let Some(slots) = payment.inventory {
                player.commit_inventory(
                    &simulation.inventory,
                    &self.rules,
                    &simulation.stats,
                    &old,
                    from_slots(&slots),
                    InventoryReason::War,
                );
            } else {
                player.publish_inventory(
                    &simulation.inventory,
                    &self.rules,
                    &old,
                    InventoryReason::War,
                    None,
                );
            }
        }
        reply
    }

    fn plan_ruler_item(&self, player: &Resident) -> Result<WarPayout, WkcCode> {
        let simulation = &self.simulation;
        let profile = &simulation.inventory;
        let id = simulation.wars.ruler_item();
        let item = profile.catalog.resolve(id).ok_or(WkcCode::NotAllowed)?;
        let item = initial_item(item, u64::try_from(crate::login::now()).unwrap_or_default());
        let places = from_slots(&player.character.state.inventory);
        let view = player.item_player(&self.rules);
        let place = profile
            .empty_bag_place(&places, &item, &view)
            .ok_or(WkcCode::NoSpace)?;
        let plan = profile
            .plan_put(&places, &item, 1, &view, Some(place))
            .map_err(|_| WkcCode::NoSpace)?;
        let slots = into_slots(
            plan.finish(|count| {
                let serials = simulation.serials.get(&self.world).ok_or(ItemError::Other)?;
                serials.refill(&simulation.storage, self.world);
                serials.allocate(self.world, count)
            })
            .map_err(|_| WkcCode::Failed)?,
        );
        Ok(payout(
            &player.character,
            player.character.state.money,
            Some(slots),
            profile.companion_area(),
        ))
    }
}
