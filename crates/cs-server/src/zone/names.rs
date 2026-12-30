use std::collections::BTreeSet;

use cs_proto::{
    EntityName, InventoryReason, NameChange, NameChangeReason, Role, ServerMessage, SocialAction, SocialCode,
};
use cs_storage::social::HoldingsChange;
use cs_storage::world::{NameSubject, WorldResponse};
use cs_storage::{CharId, ItemHoldings, ItemLogKind};
use tokio::sync::oneshot;

use crate::clans::{api::ClanService, names::Write, result};
use crate::inventory::{find_by_serial, from_slots, into_slots, log, take};

use super::{Resident, Zone, ZoneSession};

type GmReply = oneshot::Sender<Result<String, SocialCode>>;

pub(super) struct Pending {
    owner: ZoneSession,
    write: Write,
    gm_reply: Option<GmReply>,
}

impl Zone {
    pub(super) fn name_change(&mut self, id: CharId, request: NameChange) {
        let Some(service) = self.simulation.clans(self.world).cloned() else {
            return;
        };
        let Some(player) = self.resident_in_zone(id) else {
            return;
        };
        let owner = player.session.clone();
        let outcome = self.prepare_ticket(&service, player, request);
        match outcome {
            Ok(write) => self.queue_rename(owner, write, None),
            Err(message) => {
                owner.send_clan(*message);
            }
        }
    }

    fn prepare_ticket(
        &self,
        service: &ClanService,
        player: &Resident,
        request: NameChange,
    ) -> Result<Write, Box<ServerMessage>> {
        let id = player.character.id;
        let refuse = |code| Box::new(result(SocialAction::NameChange, code, None, None));
        let ticket = service.ticket(id, request.ticket).map_err(refuse)?;
        let name = service
            .checked_name(ticket.subject, &request.name)
            .map_err(|_| Box::new(ticket.message(NameChangeReason::Invalid)))?;
        self.rename_ready(player).map_err(refuse)?;
        let payment = ticket
            .serial
            .map(|serial| self.rename_payment(player, serial))
            .transpose()
            .map_err(refuse)?;
        service
            .begin_rename(Some(id), ticket.subject, name, payment, Some(ticket))
            .map_err(refuse)
    }

    pub(super) fn gm_rename(
        &mut self,
        actor: CharId,
        target: CharId,
        level: u8,
        name: String,
        reply: GmReply,
    ) {
        let outcome = (|| {
            let service = self.simulation.clans(self.world).ok_or(SocialCode::Unavailable)?;
            let player = self
                .resident_in_zone(target)
                .filter(|player| player.gm_level.as_u8() <= level)
                .ok_or(SocialCode::Offline)?;
            self.rename_ready(player)?;
            let subject = NameSubject::Character(target);
            let name = service.checked_name(subject, &name)?;
            let write = service.begin_rename(Some(actor), subject, name, None, None)?;
            Ok((player.session.clone(), write))
        })();
        match outcome {
            Ok((owner, write)) => self.queue_rename(owner, write, Some(reply)),
            Err(code) => {
                let _ = reply.send(Err(code));
            }
        }
    }

    fn rename_ready(&self, player: &Resident) -> Result<(), SocialCode> {
        if player.inventory.transfer_pending
            || player.inventory.trading()
            || self.pending_events.contains_key(&player.spawn.id)
        {
            Err(SocialCode::Busy)
        } else {
            Ok(())
        }
    }

    fn rename_payment(&self, player: &Resident, serial: u64) -> Result<HoldingsChange, SocialCode> {
        let state = &player.character.state;
        let profile = &self.simulation.inventory;
        let mut places = from_slots(&state.inventory);
        let (at, item) = find_by_serial(&places, serial).ok_or(SocialCode::Stale)?;
        if player.inventory.place_locked(at) {
            return Err(SocialCode::Busy);
        }
        if item.count == 1 && !profile.can_remove(at, &places) {
            return Err(SocialCode::NotAllowed);
        }
        let item = take(&mut places, at, serial, 1).map_err(|_| SocialCode::Stale)?;
        Ok(HoldingsChange {
            owner: player.character.id,
            holdings: ItemHoldings {
                slots: into_slots(places),
                money: state.money,
                revision: state.item_revision,
            },
            log: vec![log(
                &player.character,
                ItemLogKind::Use,
                Some(item),
                0,
                false,
                crate::login::now(),
            )],
        })
    }

    fn queue_rename(&mut self, owner: ZoneSession, write: Write, gm_reply: Option<GmReply>) {
        if let Some(player) = self.residents.get_mut(&owner.entity) {
            player.inventory.transfer_pending = true;
        }
        self.name_writes.push(Pending {
            owner,
            write,
            gm_reply,
        });
    }

    pub(super) fn complete_names(&mut self) {
        let Some(service) = self.simulation.clans(self.world).cloned() else {
            return;
        };
        for mut pending in std::mem::take(&mut self.name_writes) {
            let response = match pending.write.reply.try_recv() {
                Ok(None) => {
                    self.name_writes.push(pending);
                    continue;
                }
                Ok(Some(response)) => Ok(response),
                Err(error) => Err(error),
            };
            let Pending {
                owner,
                write,
                gm_reply,
            } = pending;

            if let Some(player) = self.residents.get_mut(&owner.entity) {
                if matches!(response, Ok(WorldResponse::Renamed(_)))
                    && let Some(payment) = &write.request.payment
                {
                    let previous = player.character.state.inventory.clone();
                    player.character.state.item_revision += 1;
                    player.commit_inventory(
                        &self.simulation.inventory,
                        &self.rules,
                        &self.simulation.stats,
                        &previous,
                        from_slots(&payment.holdings.slots),
                        InventoryReason::Use,
                    );
                }
                player.inventory.transfer_pending = false;
                for freeze in player.inventory.after_transfer_freeze.drain(..) {
                    let _ = freeze.send(());
                }
            }
            let outcome = service.finish_rename(&write.request, write.actor, write.ticket, response);
            let mut remote = Default::default();
            if let Ok(old) = &outcome {
                match write.request.subject {
                    NameSubject::Character(_) => {
                        self.publish_character_rename(&owner, old, &write.request.name)
                    }
                    NameSubject::Clan(id) => {
                        self.tick_clans();
                        remote = service.member_zones(id);
                        remote.remove(&self.map.server.id);
                    }
                }
            }
            if let Some(reply) = gm_reply {
                let _ = reply.send(outcome.map(|_| write.request.name));
            } else {
                let message = match (outcome, write.ticket) {
                    (Ok(_), _) => result(
                        SocialAction::NameChange,
                        SocialCode::Ok,
                        Some(&write.request.name),
                        None,
                    ),
                    (Err(SocialCode::NameTaken), Some(ticket)) => ticket.message(NameChangeReason::Taken),
                    (Err(code), _) => result(SocialAction::NameChange, code, None, None),
                };
                if remote.is_empty() {
                    owner.send_clan(message);
                } else {
                    let simulation = self.simulation.clone();
                    let world = self.world;
                    tokio::spawn(async move {
                        simulation.flush_clan_tags(world, remote).await;
                        owner.send_clan(message);
                    });
                }
            }
        }
    }

    fn publish_character_rename(&mut self, owner: &ZoneSession, old: &str, name: &str) {
        self.simulation.rename_session(self.world, owner, name);
        // The characters `EntityName` reaches; the party tells its other members (CSS-142, Q-2592).
        let mut reached = BTreeSet::from([owner.char_id]);
        if let Some(player) = self.residents.get_mut(&owner.entity) {
            player.character.name = name.to_owned();
            player.spawn.name = name.to_owned();
            let message = ServerMessage::EntityName(EntityName {
                id: owner.entity,
                name: name.to_owned(),
            });
            player.output.send(Role::World, message.clone());
            reached.extend(self.send_entity_update_to(
                owner.entity,
                &self.neighbours(owner.entity),
                &message,
            ));
        }
        self.publish_room_roster(owner.entity);
        if let Some(parties) = self.simulation.parties(self.world) {
            parties.renamed(owner.char_id, old, name, &reached);
        }
        self.simulation
            .publish_contact_rename(self.world, owner.char_id, name);
    }
}
