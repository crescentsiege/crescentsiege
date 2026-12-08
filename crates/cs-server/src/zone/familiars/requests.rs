use cs_proto::{
    ClientMessage, CompanionCode, CompanionCommand, CompanionCommandKind as Command, CompanionCommandResult,
    CompanionGoneReason, CompanionSpeech, CompanionStanceChanged, CompanionStanceReason, EntityId,
    FamiliarFeed, FamiliarFeedResult, FamiliarLootFilter, FamiliarSpeak, InventoryReason, ItemCode,
    ItemDetail, ServerMessage, Stance,
};
use cs_script::Value;
use cs_storage::{FamiliarWrite, ItemHoldings, ItemLogKind, ItemPlace, ItemServiceEffects, ItemTransfer};

use crate::inventory::{column, from_slots, into_slots, log, take};
use crate::login::now;

use super::{Zone, detail, distance, progress::record_view};

#[derive(Debug)]
pub(crate) enum Request {
    Command(CompanionCommand),
    Feed(FamiliarFeed),
    Speak(FamiliarSpeak),
    Filter(FamiliarLootFilter),
}

impl Request {
    pub(crate) fn from_client(message: &ClientMessage) -> Option<Self> {
        Some(match message {
            ClientMessage::CompanionCommand(request) => Self::Command(request.clone()),
            ClientMessage::FamiliarFeed(request) => Self::Feed(request.clone()),
            ClientMessage::FamiliarSpeak(request) => Self::Speak(request.clone()),
            ClientMessage::FamiliarLootFilter(request) => Self::Filter(request.clone()),
            _ => return None,
        })
    }
}

impl Zone {
    pub(in crate::zone) async fn companion_request(&mut self, owner: EntityId, request: Request) {
        match request {
            Request::Command(request) => self.command_companion(owner, request).await,
            Request::Feed(request) => {
                let result = self.feed_familiar(owner, &request).await;
                let satiety = self
                    .active_familiar(owner)
                    .and_then(|id| self.live_record(id))
                    .map_or(0, |r| r.satiety);
                let (code, detail, gain) = match result {
                    Ok(gain) => (ItemCode::Ok, None, gain),
                    Err((code, detail)) => (code, detail, 0),
                };
                self.reply_after_vitals(
                    owner,
                    ServerMessage::FamiliarFeedResult(FamiliarFeedResult {
                        seq: request.seq,
                        code,
                        gain,
                        satiety,
                        detail,
                    }),
                );
            }
            Request::Speak(request) => self.speak_familiar(owner, request.message),
            Request::Filter(filter) => {
                if let Some(player) = self.residents.get_mut(&owner) {
                    player.familiar.filter = Some(filter);
                }
            }
        }
    }

    async fn command_companion(&mut self, owner: EntityId, request: CompanionCommand) {
        let id = request.companion;
        let (code, detail) = self.apply_command(owner, &request).await;
        let stance = self
            .npcs
            .entities
            .get(&id)
            .filter(|npc| npc.owner == Some(owner) && npc.alive())
            .and_then(|npc| npc.companion.as_ref())
            .map(|c| c.stance);
        self.send_companion(
            owner,
            ServerMessage::CompanionCommandResult(CompanionCommandResult {
                seq: request.seq,
                companion: stance.map(|_| id),
                command: request.command,
                code,
                stance,
                detail,
            }),
        );
    }

    async fn apply_command(
        &mut self,
        owner: EntityId,
        request: &CompanionCommand,
    ) -> (CompanionCode, Option<ItemDetail>) {
        let id = request.companion;
        let Some(player) = self.residents.get(&owner) else {
            return (CompanionCode::None, None);
        };
        if !player.alive() && request.command != Command::Dismiss {
            return (CompanionCode::Dead, None);
        }
        let Some(npc) = self
            .npcs
            .entities
            .get(&id)
            .filter(|n| n.owner == Some(owner) && n.alive())
        else {
            return (CompanionCode::None, None);
        };
        let Some(companion) = &npc.companion else {
            return (CompanionCode::None, None);
        };
        if distance(npc.position, player.spawn.position) > self.simulation.familiars.command_range {
            return (CompanionCode::TooFar, None);
        }
        let command_name = match request.command {
            Command::Stance => "stance",
            Command::Attack => "attack",
            Command::Stop => "stop",
            Command::Dismiss => "dismiss",
            Command::CancelStatus => "cancel_status",
        };
        if self.rules.is_scripted("companion_command_allowed")
            && let (Ok(Some(player)), Ok(Some(npc))) = (self.entity_view(owner), self.entity_view(id))
            && let Some(result) = self.rules.call_override(
                "companion_command_allowed",
                &[player.value(), npc.value(), Value::Enum(command_name.into())],
            )
            && result
                .field("code")
                .is_some_and(|code| code.as_str() != Some("ok"))
        {
            return (
                CompanionCode::NotAllowed,
                result.field("detail").and_then(|value| {
                    let mut detail = detail(value.field("text")?.as_str()?);
                    if let Some(Value::List(args)) = value.field("args") {
                        detail.args = args
                            .iter()
                            .filter_map(|arg| arg.as_str().map(str::to_owned))
                            .collect();
                    }
                    Some(detail)
                }),
            );
        }
        let code = match request.command {
            Command::Stance => {
                let Some(stance) = request.stance.filter(|s| {
                    self.simulation
                        .familiars
                        .kinds
                        .get(&companion.kind)
                        .is_some_and(|kind| kind.stances.contains(s))
                }) else {
                    return (CompanionCode::Stance, None);
                };
                if stance == Stance::Loot && !self.has_loot_supply(owner) {
                    return (CompanionCode::NoSupply, None);
                }
                self.change_companion_stance(id, stance, CompanionStanceReason::Owner);
                CompanionCode::Ok
            }
            Command::Attack => {
                if matches!(companion.stance, Stance::Hide | Stance::Rest) {
                    return (CompanionCode::NotAllowed, None);
                }
                if self.hungry_refuses(id) {
                    return (CompanionCode::Hungry, None);
                }
                let Some(target) = request
                    .target
                    .filter(|&target| self.companion_may_target(id, target))
                else {
                    return (CompanionCode::NoTarget, None);
                };
                self.set_companion_target(id, Some(target));
                CompanionCode::Ok
            }
            Command::Stop => {
                self.set_companion_target(id, None);
                CompanionCode::Ok
            }
            Command::Dismiss => {
                if self.dismiss_companion(id, CompanionGoneReason::Dismissed).await {
                    CompanionCode::Ok
                } else {
                    CompanionCode::Other
                }
            }
            Command::CancelStatus
                if request
                    .status
                    .is_some_and(|status| self.cancel_companion_status(id, status)) =>
            {
                CompanionCode::Ok
            }
            Command::CancelStatus => CompanionCode::NotAllowed,
        };
        (code, None)
    }

    pub(super) fn change_companion_stance(
        &mut self,
        id: EntityId,
        stance: Stance,
        reason: CompanionStanceReason,
    ) {
        let Some(npc) = self.npcs.entities.get_mut(&id) else {
            return;
        };
        let (Some(owner), Some(companion)) = (npc.owner, npc.companion.as_mut()) else {
            return;
        };
        companion.stance = stance;
        companion.hold = npc.position;
        if !matches!(stance, Stance::Assist | Stance::Protect | Stance::Guard) {
            self.set_companion_target(id, None);
        }
        self.set_companion_hidden(id, stance == Stance::Hide);
        self.send_companion(
            owner,
            ServerMessage::CompanionStanceChanged(CompanionStanceChanged { id, stance, reason }),
        );
    }

    async fn feed_familiar(
        &mut self,
        owner: EntityId,
        request: &FamiliarFeed,
    ) -> Result<u16, (ItemCode, Option<ItemDetail>)> {
        let error = |code| (code, None);
        let refused = |text| (ItemCode::NotAllowed, Some(detail(text)));
        let player = self.residents.get(&owner).ok_or_else(|| error(ItemCode::Stale))?;
        if !player.alive() {
            return Err(error(ItemCode::Dead));
        }
        if player.inventory.transfer_pending {
            return Err(error(ItemCode::Busy));
        }
        let at = ItemPlace {
            area: request.at.area,
            index: request.at.index,
        };
        let previous = player.character.state.inventory.clone();
        let mut planned = from_slots(&previous);
        let food = planned
            .get(&at)
            .filter(|item| item.serial == request.serial)
            .ok_or_else(|| error(ItemCode::Stale))?;
        let id = self
            .active_familiar(owner)
            .ok_or_else(|| refused("familiars.none"))?;
        let mut record = self
            .live_record(id)
            .cloned()
            .ok_or_else(|| refused("familiars.none"))?;
        let profile = &self.simulation.inventory;
        let item = profile
            .catalog
            .resolve(food.item)
            .ok_or_else(|| refused("familiars.not_food"))?;
        let value = column(item, "familiar_food") as u16;
        if value == 0 {
            return Err(refused("familiars.not_food"));
        }
        if !profile.is_bag(at.area) || player.inventory.place_locked(at) {
            return Err(error(ItemCode::NotAllowed));
        }
        if record.satiety == 10_000 {
            return Err(refused("familiars.full"));
        }
        if self
            .rules
            .call_override(
                "familiar_food_ok",
                &[record_view(&record), profile.item_view(item, food)],
            )
            .and_then(|value| value.field("allowed"))
            .and_then(|value| value.as_bool())
            == Some(false)
        {
            return Err(error(ItemCode::NotAllowed));
        }
        let Some(npc) = self.npcs.entities.get(&id) else {
            return Err(refused("familiars.none"));
        };
        let gain = value.min(10_000 - record.satiety);
        record.satiety += gain;
        record.hp = npc.vitals.hp;
        record.mp = npc.vitals.mp;
        let mut consumed = food.clone();
        consumed.count = 1;
        take(&mut planned, at, request.serial, 1).map_err(|_| error(ItemCode::Stale))?;
        let revision = player.character.state.item_revision;
        let transfer = ItemTransfer {
            characters: vec![(
                player.character.id,
                ItemHoldings {
                    slots: into_slots(planned.clone())
                        .into_iter()
                        .filter(|slot| Some(slot.place.area) != profile.companion_area())
                        .collect(),
                    revision,
                    money: player.character.state.money,
                },
            )],
            storage: None,
            log: vec![log(
                &player.character,
                ItemLogKind::Use,
                Some(consumed),
                0,
                false,
                now(),
            )],
            quests: Default::default(),
        };
        let write = self
            .simulation
            .storage
            .commit_item_service(
                transfer,
                ItemServiceEffects {
                    familiar: Some(FamiliarWrite {
                        record: record.clone(),
                        unique_name: false,
                        places: None,
                    }),
                    stats: None,
                    enrolment: None,
                    placement: None,
                },
            )
            .map_err(|_| error(ItemCode::Other))?;
        write.await.map_err(|_| error(ItemCode::Other))?;
        if let Some(player) = self.residents.get_mut(&owner) {
            player.familiar.records.insert(record.serial, record);
            player.character.state.item_revision = revision + 1;
            player.commit_inventory(
                profile,
                &self.rules,
                &self.simulation.stats,
                &previous,
                planned,
                InventoryReason::Use,
            );
        }
        // Inside MSG-097's 250 ms window the new satiety waits for the next tick that may send, and the
        // reply waits for it (reply_after_vitals, MSG-093).
        self.publish_companion_vitals(id);
        Ok(gain)
    }

    fn speak_familiar(&mut self, owner: EntityId, message: u32) {
        let Some(id) = self.active_familiar(owner) else {
            return;
        };
        if self.skill_active(id, crate::data::skills::StatusState::Stealth) {
            return;
        }
        let Some(player) = self.residents.get_mut(&owner).filter(|p| p.alive()) else {
            return;
        };
        let interval = self.simulation.familiars.speech_interval;
        if player
            .familiar
            .last_speech
            .is_some_and(|last| self.tick_at.saturating_duration_since(last).as_secs_f64() < interval)
        {
            return;
        }
        player.familiar.last_speech = Some(self.tick_at);
        let message = ServerMessage::CompanionSpeech(CompanionSpeech {
            id,
            message,
            owner: player.character.name.clone(),
        });
        let mut viewers = self.neighbours(id);
        viewers.remove(&owner);
        self.send_entity_update(id, &viewers, &message);
        self.send_companion(owner, message);
    }
}
