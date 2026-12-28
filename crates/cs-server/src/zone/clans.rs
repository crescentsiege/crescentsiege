use cs_proto::{EntitySocial, InventoryReason, Role, ServerMessage};
use cs_storage::{CharId, clans::Response, world::WorldResponse};
use tokio::time::Instant;

use crate::clans::{Actor, Request};

use super::{Zone, rules};

impl Zone {
    pub(super) fn clan_request(&mut self, character: CharId, request: Request) {
        let Some(service) = self.simulation.clans(self.world).cloned() else {
            return;
        };
        let Ok(entity) = self.entity(character) else {
            return;
        };
        let Some(player) = self
            .residents
            .get(&entity)
            .filter(|player| !player.frozen && !player.warping)
        else {
            return;
        };
        let mut nearby = self.neighbours(entity);
        let mut viewers = nearby.clone();
        nearby.retain(|&target| self.in_interest(entity, target));
        viewers.retain(|&viewer| self.in_interest(viewer, entity));
        let is_create = matches!(request, Request::Create(_));
        let rule_view = is_create || matches!(request, Request::Donate(_));
        let actor = Actor {
            session: &player.session,
            zone: self.map.server.id,
            class: player.character.class,
            level: player.character.state.level,
            money: player.character.state.money,
            state: &player.character.state,
            revision: player.character.state.item_revision,
            familiar_area: player.familiar.area,
            item_busy: player.inventory.transfer_pending
                || player.inventory.trading()
                || self.pending_events.contains_key(&entity),
            npc: is_create && self.clan_npc_session(player),
            nearby: &nearby,
            viewers: &viewers,
            rule_view: if rule_view {
                rules::player_view(
                    &player.character,
                    &player.spawn,
                    &player.rule_stats,
                    player.gm_level,
                    rules::posture(player),
                )
                .value()
            } else {
                cs_script::Value::Nil
            },
        };
        if let Some(write) = service.request(actor, request, Instant::now(), &self.simulation) {
            if (write.payment() > 0 || write.counter().is_some())
                && let Some(player) = self.residents.get_mut(&entity)
            {
                player.inventory.transfer_pending = true;
            }
            self.clan_writes.push(write);
        }
    }

    pub(super) fn complete_clan_writes(&mut self) {
        #[cfg(feature = "test-hooks")]
        if self.hold_clan_writes {
            return;
        }
        let Some(service) = self.simulation.clans(self.world).cloned() else {
            return;
        };
        for mut write in std::mem::take(&mut self.clan_writes) {
            let outcome = match write.reply.try_recv() {
                Ok(None) => {
                    self.clan_writes.push(write);
                    continue;
                }
                Ok(Some(response)) => Ok(response),
                Err(error) => Err(error),
            };
            if let Some(payer) = write.payer()
                && let Ok(entity) = self.entity(payer)
                && let Some(player) = self.residents.get_mut(&entity)
            {
                player.inventory.transfer_pending = false;
                if matches!(
                    outcome,
                    Ok(WorldResponse::Clan(Response::Created(_) | Response::Changed(_)))
                ) {
                    let state = &mut player.character.state;
                    state.money = state.money.saturating_sub(write.payment());
                    state.item_revision += 1;
                    let previous = state.inventory.clone();
                    player.publish_inventory(
                        &self.simulation.inventory,
                        &self.rules,
                        &previous,
                        InventoryReason::Clan,
                        None,
                    );
                }
                for freeze in player.inventory.after_transfer_freeze.drain(..) {
                    let _ = freeze.send(());
                }
            }
            if let Some(counter) = write.counter().map(|counter| (counter.character, counter.change)) {
                let committed = matches!(outcome, Ok(WorldResponse::Clan(Response::Changed(_))));
                self.finish_clan_counter(counter.0, committed.then_some(counter.1));
            }
            let (complete, _) = service.finish(write.plan, outcome);
            complete.queue_after_tag();
        }
    }

    pub(super) fn reserve_clan_counter(
        &mut self,
        id: CharId,
    ) -> Result<(cs_storage::CharacterState, cs_script::Value), cs_proto::SocialCode> {
        use cs_proto::SocialCode;
        let entity = self.entity(id).map_err(|_| SocialCode::Busy)?;
        let view = self
            .entity_view(entity)
            .ok()
            .flatten()
            .ok_or(SocialCode::Busy)?
            .value();
        let player = self.residents.get_mut(&entity).ok_or(SocialCode::Busy)?;
        if player.frozen
            || player.warping
            || player.inventory.transfer_pending
            || player.inventory.trading()
            || self.pending_events.contains_key(&entity)
        {
            return Err(SocialCode::Busy);
        }
        player.inventory.transfer_pending = true;
        // engine#216: as a save writes it, since the refund writes it with the counter.
        Ok((player.persistent_state(), view))
    }

    pub(super) fn finish_clan_counter(
        &mut self,
        id: CharId,
        counter: Option<cs_storage::clans::CounterChange>,
    ) {
        use cs_storage::clans::CounterChange;
        let Ok(entity) = self.entity(id) else { return };
        let Some(player) = self.residents.get_mut(&entity) else {
            return;
        };
        player.inventory.transfer_pending = false;
        if let Some(change) = counter {
            let state = &mut player.character.state;
            match change {
                CounterChange::NationalPoints { after, .. } => state.standing.points = after,
                CounterChange::Stat { id, after, .. } => {
                    if let Some(stat) = state.stats.iter_mut().find(|stat| stat.id == id) {
                        stat.value = after;
                    } else {
                        state.stats.push(cs_storage::StatValue { id, value: after });
                    }
                    if let Some(stat) = player.stats.stats.iter_mut().find(|stat| stat.id == id) {
                        stat.value = after;
                    } else if player.stats.stats.len() < 64 {
                        player.stats.stats.push(cs_proto::StatValue { id, value: after });
                    }
                }
            }
            state.item_revision += 1;
            if matches!(change, CounterChange::NationalPoints { .. }) {
                self.simulation.stats.refresh_point_stats(
                    &player.character,
                    &mut player.rule_stats,
                    &mut player.stats,
                );
            }
            player.send_stats();
            player.publish_snapshot();
        }
        for freeze in player.inventory.after_transfer_freeze.drain(..) {
            let _ = freeze.send(());
        }
    }

    pub(super) fn tick_clans(&mut self) {
        self.complete_clan_writes();
        // NQS-022 `clan_tier` changes that waited for a clan write in flight (Q-2215).
        if let Some(service) = self.simulation.clans(self.world).cloned() {
            self.clan_writes.extend(service.begin_waiting_tiers());
        }
        let Some(service) = self.simulation.clans(self.world) else {
            return;
        };
        service.tick(Instant::now());
        if service.has_rankings() {
            service.tick_rankings(self.time.ranking_day(), self.time.ranking_now());
        }
        let room_tags_dirty = std::mem::take(&mut self.rooms.tags_dirty);
        if self.clan_revision != service.revision() || room_tags_dirty {
            let (revision, tags) = service.tags(self.residents.values().map(|player| player.character.id));
            let clans_changed = self.clan_revision != revision;
            self.clan_revision = revision;
            let mut changed = Vec::new();
            for (player, (mut tag, ranking)) in self.residents.values_mut().zip(tags) {
                player.rule_stats.clan_ranking = ranking;
                tag.room = self.rooms.tag(player.spawn.id);
                if player.spawn.social.as_ref() != Some(&tag) {
                    player.spawn.social = Some(tag.clone());
                    if !player.frozen {
                        let message = ServerMessage::EntitySocial(EntitySocial {
                            id: player.spawn.id,
                            social: tag,
                        });
                        player.output.send(Role::World, message.clone());
                        changed.push((player.spawn.id, message));
                    }
                }
            }
            for (entity, message) in changed {
                self.send_entity_update(entity, &self.neighbours(entity), &message);
            }
            if clans_changed && let Some(war) = self.simulation.wars.open_id(self.world, self.map.server.id) {
                self.refresh_siege_standings(war, false);
            }
        }
        for (session, reply) in self.clan_after_tag.drain(..) {
            session.send_clan(reply);
        }
        for player in self.residents.values().filter(|player| !player.frozen) {
            player.session.flush_clan_events(self.clan_revision);
        }
    }
}

impl super::ZoneHandle {
    pub(crate) async fn reserve_counter(
        &self,
        id: CharId,
    ) -> Result<(cs_storage::CharacterState, cs_script::Value), cs_proto::SocialCode> {
        self.request(|reply| super::Command::ClanCounterReserve(id, reply))
            .await
            .map_err(|_| cs_proto::SocialCode::Busy)?
    }

    pub(crate) async fn finish_counter(&self, id: CharId, counter: Option<cs_storage::clans::CounterChange>) {
        let _ = self
            .request(|reply| super::Command::ClanCounterFinish(id, counter, reply))
            .await;
    }
}
