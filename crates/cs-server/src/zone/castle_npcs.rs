//! WAR-007 zone-side NPC sessions for siege and cloaks.

use cs_proto::{
    CloakBuy, CloakResult, EntityId, NpcWindow, ServerMessage, SiegeRequest, SiegeWindow, WkcCode,
};
use cs_storage::CharId;

use crate::{data::NpcFeature, war::siege};

use super::{Command, Resident, Zone, ZoneError, ZoneHandle, inventory::windows::Window};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Feature {
    Castle { id: u8, window: SiegeWindow },
    Cloaks,
}

pub(crate) enum Request {
    Siege(SiegeRequest),
    Cloak(CloakBuy),
}

pub(crate) enum Response {
    Reply(Box<ServerMessage>),
    Assault { request: SiegeRequest, clan: u32 },
}

impl ZoneHandle {
    pub(crate) async fn castle_npc_request(
        &self,
        id: CharId,
        request: Request,
    ) -> Result<Response, ZoneError> {
        self.request(|reply| Command::CastleNpc(id, request, reply)).await
    }
}

impl Zone {
    pub(super) fn open_castle_npc(&mut self, entity: EntityId, npc: EntityId, feature: NpcFeature, arg: u32) {
        let Some(player) = self.residents.get(&entity) else {
            return;
        };
        let wars = &self.simulation.wars;
        let (feature, message) = if feature == NpcFeature::Cloaks {
            (
                Feature::Cloaks,
                wars.cloak_list(&player.character, self.simulation.clans(self.world), npc),
            )
        } else {
            let window = if feature == NpcFeature::CastleGuard {
                SiegeWindow::Guard
            } else {
                SiegeWindow::Administration
            };
            let chief_clan = self
                .simulation
                .clans(self.world)
                .and_then(|clans| clans.clan_for(player.character.id))
                .filter(|clan| clan.chief == player.character.id)
                .map(|clan| clan.id);
            let Some((id, message)) = wars
                .castle_at_npc(self.world, self.map.server.id, arg)
                .and_then(|id| Some((id, wars.castle_open(self.world, npc, id, window, chief_clan)?)))
            else {
                self.refuse_open(entity, npc, NpcWindow::War);
                return;
            };
            (Feature::Castle { id, window }, message)
        };
        self.set_npc_window(entity, npc, Window::Castle(feature), 0, message);
    }

    pub(super) async fn handle_castle_npc(&mut self, id: CharId, request: Request) -> Response {
        let response = match request {
            Request::Siege(request) => match self.handle_siege(id, &request).await {
                Ok(result) => return result,
                Err(code) => ServerMessage::SiegeReply(siege::reply(&request, code)),
            },
            Request::Cloak(request) => {
                let code = self.handle_cloak(id, &request).await.err().unwrap_or(WkcCode::Ok);
                ServerMessage::CloakResult(CloakResult {
                    cloak: request.cloak,
                    code,
                })
            }
        };
        Response::Reply(Box::new(response))
    }

    async fn handle_siege(&mut self, id: CharId, request: &SiegeRequest) -> Result<Response, WkcCode> {
        if !siege::valid_fields(request) {
            return Err(WkcCode::Invalid);
        }
        let window = if siege::administration(request.op) {
            SiegeWindow::Administration
        } else {
            SiegeWindow::Guard
        };
        let player = self.castle_npc_player(
            id,
            request.npc,
            Feature::Castle {
                id: request.castle,
                window,
            },
            false,
        )?;
        let clans = self.simulation.clans(self.world);
        if request.op == cs_proto::SiegeOp::Assault {
            let clan = clans
                .and_then(|clans| clans.membership(id))
                .ok_or(WkcCode::NotAllowed)?;
            return Ok(Response::Assault {
                request: request.clone(),
                clan: clan.clan,
            });
        }
        let entity = player.spawn.id;
        let clerk = siege::Clerk {
            storage: &self.simulation.storage,
            clans,
            character: &player.character,
            money_max: self.simulation.inventory.money_max,
            familiar_area: self.simulation.inventory.companion_area(),
        };
        let (reply, balance) = self.simulation.wars.siege_request(&clerk, request).await?;
        if let Some(balance) = balance {
            self.finish_castle_money(entity, balance, None);
        }
        Ok(Response::Reply(Box::new(ServerMessage::SiegeReply(reply))))
    }

    async fn handle_cloak(&mut self, id: CharId, request: &CloakBuy) -> Result<(), WkcCode> {
        let player = self.castle_npc_player(id, request.npc, Feature::Cloaks, true)?;
        let entity = player.spawn.id;
        let balance = self
            .simulation
            .wars
            .buy_cloak(
                &self.simulation.storage,
                self.simulation.clans(self.world),
                &player.character,
                request,
                self.simulation.inventory.companion_area(),
            )
            .await?;
        if let Some(balance) = balance {
            self.finish_castle_money(entity, balance, None);
        }
        Ok(())
    }

    fn castle_npc_player(
        &self,
        id: CharId,
        npc: EntityId,
        feature: Feature,
        cloak_buy: bool,
    ) -> Result<&Resident, WkcCode> {
        let player = self.resident_in_zone(id).ok_or(WkcCode::NotAllowed)?;
        if !player.alive() {
            return Err(if cloak_buy {
                WkcCode::Dead
            } else {
                WkcCode::NotAllowed
            });
        }
        if player.frozen
            || self
                .checked_window(player, npc, |window| window == Window::Castle(feature))
                .is_err()
        {
            return Err(WkcCode::NotAllowed);
        }
        if player.inventory.transfer_pending
            || player.inventory.trading()
            || player.inventory.quest_save_pending()
        {
            return Err(WkcCode::Busy);
        }
        Ok(player)
    }

    pub(super) fn finish_castle_money(
        &mut self,
        entity: EntityId,
        money: u64,
        arrival: Option<super::Placement>,
    ) {
        if let Some(player) = self.residents.get_mut(&entity) {
            let old = player.character.state.inventory.clone();
            player.character.state.item_revision += 1;
            player.character.state.money = money;
            if let Some(arrival) = arrival {
                // Publish the new revision with the same destination committed by storage.
                player.character.state.zone = arrival.zone;
                player.character.state.position = arrival.position;
                player.character.state.heading = arrival.heading;
            }
            player.publish_inventory(
                &self.simulation.inventory,
                &self.rules,
                &old,
                cs_proto::InventoryReason::War,
                None,
            );
        }
    }
}
