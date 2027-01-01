use super::{BTreeMap, CharId, Context, Room, Wars, WkcCode, ZoneSession};
use crate::{
    inventory::{ItemError, ItemPlayer, check_weight, credit_reward, from_slots, into_slots, log},
    war::Error,
    zone::{
        ZoneHandle,
        inventory::arena::{Edit, Prepared},
    },
};
use cs_proto::{BetSlot, LobbyBet, LobbyBetOp, LobbyBets, ServerMessage};
use cs_storage::{
    ItemHoldings, ItemInstance, ItemLogKind, ItemPlace, ItemTransfer,
    arena::{Action, Asset, Delivery, Entry, Request},
    world::{WorldRequest, WorldResponse},
};

#[derive(Default)]
struct Awards {
    money: u64,
    items: Vec<ItemInstance>,
}

#[derive(Default)]
struct Transfer {
    online: Vec<(ZoneHandle, CharId, Prepared)>,
    characters: Vec<(CharId, ItemHoldings)>,
    quests: BTreeMap<CharId, BTreeMap<u32, cs_storage::QuestRecord>>,
    audit: Vec<cs_storage::ItemLogEntry>,
    mail: Vec<Delivery>,
}

impl Transfer {
    fn add(&mut self, host: ZoneHandle, id: CharId, mut prepared: Prepared) {
        if let Some(holdings) = prepared.holdings.take() {
            self.characters.push((id, holdings));
        }
        self.quests
            .extend(prepared.quests.take().map(|quests| (id, quests)));
        self.mail.append(&mut prepared.mail);
        self.audit.append(&mut prepared.log);
        self.online.push((host, id, prepared));
    }

    fn plan(&mut self) -> ItemTransfer {
        ItemTransfer {
            characters: std::mem::take(&mut self.characters),
            storage: None,
            log: std::mem::take(&mut self.audit),
            quests: std::mem::take(&mut self.quests),
        }
    }

    async fn finish(self, committed: bool) {
        for (zone, id, prepared) in self.online {
            zone.finish_arena_inventory(id, committed.then_some(prepared))
                .await;
        }
    }
}

impl Wars {
    pub(in crate::war) async fn recover_arena_escrow(&self, ctx: &Context<'_>) -> Result<(), Error> {
        let now = self.wall_time();
        store(
            ctx,
            Action::Recover {
                now,
                expires: now.saturating_add(self.data.arenas.mail_seconds),
            },
        )
        .await
    }

    pub(super) async fn take_arena_stakes(
        &self,
        ctx: &Context<'_>,
        room: &Room,
    ) -> Result<Vec<Entry>, WkcCode> {
        let mut transfer = Transfer::default();
        let result = async {
            let mut entries = Vec::new();
            for group in &room.groups {
                for (member, money) in group.members.iter().zip(shares(room.stake, group.members.len())) {
                    if money == 0 {
                        continue;
                    }
                    let player = &member.session;
                    let (host, prepared) = edit(ctx, player, Edit::Stake(money)).await?;
                    transfer.add(host, player.char_id, prepared);
                    entries.push(Entry {
                        owner: player.char_id,
                        asset: Asset::Stake(money),
                    });
                }
            }
            if !entries.is_empty() {
                store(
                    ctx,
                    Action::Take {
                        room: room.id,
                        entries: entries.clone(),
                        transfer: transfer.plan(),
                    },
                )
                .await
                .map_err(store_error)?;
            }
            Ok(entries)
        }
        .await;
        transfer.finish(result.is_ok()).await;
        result
    }

    pub(crate) async fn lobby_bet(
        &self,
        ctx: &Context<'_>,
        player: &ZoneSession,
        request: LobbyBet,
    ) -> Option<ServerMessage> {
        let world = self.worlds.get(&ctx.world)?;
        let _actor = world.actor.lock().await;
        let room = world
            .state()
            .arenas
            .rooms
            .iter()
            .find(|room| room.contains(player.char_id))
            .cloned();
        let Some(room) = room else {
            return Some(bets(&[], WkcCode::NotMember));
        };
        let result = self.change_bet(ctx, player, &room, &request).await;
        let changed = match result {
            Ok(replacement) => replacement,
            Err(code) => return Some(bets(&room.escrow, code)),
        };
        let mut state = world.state();
        let current = state
            .arenas
            .rooms
            .iter_mut()
            .find(|current| current.id == room.id)?;
        current
            .escrow
            .retain(|entry| !matches!(entry.asset, Asset::Bet(slot, _) if slot == request.slot));
        current.escrow.extend(changed);
        let update = bets(&current.escrow, WkcCode::Ok);
        for peer in current.members() {
            peer.send_war(update.clone());
        }
        None
    }

    async fn change_bet(
        &self,
        ctx: &Context<'_>,
        player: &ZoneSession,
        room: &Room,
        request: &LobbyBet,
    ) -> Result<Option<Entry>, WkcCode> {
        let side = room.member_side(player.char_id).ok_or(WkcCode::NotMember)?;
        if room.fight.is_some() || room.closing.is_some() {
            return Err(WkcCode::Busy);
        }
        if request.slot > 3 {
            return Err(WkcCode::Invalid);
        }
        if usize::from(request.slot / 2) != side
            || room
                .groups
                .get(side)
                .and_then(|g| g.members.first())
                .is_none_or(|member| member.session.char_id != player.char_id)
        {
            return Err(WkcCode::NotLeader);
        }
        let held = room
            .escrow
            .iter()
            .find(|entry| matches!(entry.asset, Asset::Bet(slot, _) if slot == request.slot));
        match request.op {
            LobbyBetOp::Remove => {
                if request.at.is_some() || request.serial.is_some() || request.count != 0 {
                    return Err(WkcCode::Invalid);
                }
                let held = held.ok_or(WkcCode::Nothing)?;
                self.settle_escrow(
                    ctx,
                    room.id,
                    Some(request.slot),
                    std::slice::from_ref(held),
                    refunds(std::slice::from_ref(held)),
                )
                .await?;
                Ok(None)
            }
            LobbyBetOp::Place => {
                let (Some(at), Some(serial)) = (&request.at, request.serial) else {
                    return Err(WkcCode::Invalid);
                };
                if request.count == 0 {
                    return Err(WkcCode::Invalid);
                }
                if held.is_some() {
                    return Err(WkcCode::Already);
                }
                let (host, prepared) = edit(
                    ctx,
                    player,
                    Edit::Bet {
                        at: ItemPlace {
                            area: at.area,
                            index: at.index,
                        },
                        serial,
                        count: request.count,
                    },
                )
                .await?;
                let bet = prepared.bet.clone();
                let mut transfer = Transfer::default();
                transfer.add(host, player.char_id, prepared);
                let result = async {
                    let item = bet.ok_or(WkcCode::Failed)?;
                    let entry = Entry {
                        owner: player.char_id,
                        asset: Asset::Bet(request.slot, item),
                    };
                    store(
                        ctx,
                        Action::Take {
                            room: room.id,
                            entries: vec![entry.clone()],
                            transfer: transfer.plan(),
                        },
                    )
                    .await
                    .map_err(store_error)?;
                    Ok(Some(entry))
                }
                .await;
                transfer.finish(result.is_ok()).await;
                result
            }
        }
    }

    pub(super) async fn settle_room(
        &self,
        ctx: &Context<'_>,
        room: &Room,
        winner: Option<usize>,
    ) -> Result<(), WkcCode> {
        if room.escrow.is_empty() {
            return Ok(());
        }
        let awards = if let Some(group) = winner.and_then(|side| room.groups.get(side)) {
            let total = room
                .escrow
                .iter()
                .filter_map(|entry| match entry.asset {
                    Asset::Stake(amount) => Some(amount),
                    Asset::Bet(..) => None,
                })
                .sum::<u64>();
            let mut awards = group
                .members
                .iter()
                .zip(shares(total, group.members.len()))
                .map(|(member, money)| {
                    (
                        member.session.char_id,
                        Awards {
                            money,
                            items: Vec::new(),
                        },
                    )
                })
                .collect::<BTreeMap<_, _>>();
            if let Some(first) = group
                .members
                .first()
                .and_then(|member| awards.get_mut(&member.session.char_id))
            {
                first
                    .items
                    .extend(room.escrow.iter().filter_map(|entry| match &entry.asset {
                        Asset::Bet(_, item) => Some(item.clone()),
                        Asset::Stake(_) => None,
                    }));
            }
            awards
        } else {
            refunds(&room.escrow)
        };
        self.settle_escrow(ctx, room.id, None, &room.escrow, awards).await
    }

    async fn settle_escrow(
        &self,
        ctx: &Context<'_>,
        room: u16,
        slot: Option<u8>,
        expected: &[Entry],
        awards: BTreeMap<CharId, Awards>,
    ) -> Result<(), WkcCode> {
        let owners: Vec<_> = awards.keys().map(|&id| self.character_entry(id)).collect();
        let mut guards = Vec::with_capacity(owners.len());
        for owner in &owners {
            guards.push(owner.lock().await);
        }
        let mut transfer = Transfer::default();
        let now = self.wall_time();
        let result = async {
            for (id, award) in awards {
                if award.money == 0 && award.items.is_empty() {
                    continue;
                }
                if let Some(player) = ctx
                    .simulation
                    .session_by_character(ctx.world, id)
                    .filter(ZoneSession::online)
                {
                    let (host, prepared) = edit(
                        ctx,
                        &player,
                        Edit::Deliver {
                            money: award.money,
                            items: award.items,
                        },
                    )
                    .await?;
                    transfer.add(host, id, prepared);
                } else {
                    if ctx.simulation.selecting_or_present(ctx.world, id) {
                        return Err(WkcCode::Busy);
                    }
                    self.offline_arena_delivery(ctx, id, award, &mut transfer).await?;
                }
            }
            let recipients: std::collections::BTreeSet<_> =
                transfer.mail.iter().map(|mail| mail.receiver).collect();
            store(
                ctx,
                Action::Settle {
                    room,
                    slot,
                    expected: expected.to_vec(),
                    transfer: transfer.plan(),
                    mail: std::mem::take(&mut transfer.mail),
                    now,
                    expires: now.saturating_add(self.data.arenas.mail_seconds),
                },
            )
            .await
            .map_err(store_error)?;
            Ok(recipients)
        }
        .await;
        transfer.finish(result.is_ok()).await;
        drop(guards);
        if let Some(service) = ctx.simulation.social(ctx.world) {
            for &id in result.as_ref().into_iter().flatten() {
                service.changed(id, true).await;
            }
        }
        result.map(|_| ())
    }

    async fn offline_arena_delivery(
        &self,
        ctx: &Context<'_>,
        id: CharId,
        award: Awards,
        transfer: &mut Transfer,
    ) -> Result<(), WkcCode> {
        let Some(mut owner) = ctx
            .storage
            .load_character(id)
            .map_err(|_| WkcCode::Busy)?
            .await
            .map_err(|_| WkcCode::Failed)?
            .filter(|owner| owner.world == ctx.world)
        else {
            return Err(WkcCode::NotFound);
        };
        if owner.deleted_at.is_some() {
            for item in award.items {
                transfer.mail.push(Delivery {
                    receiver: id,
                    money: 0,
                    item: Some(item),
                });
            }
            if award.money != 0 {
                transfer.mail.push(Delivery {
                    receiver: id,
                    money: award.money,
                    item: None,
                });
            }
            return Ok(());
        }
        let profile = &ctx.simulation.inventory;
        let previous = owner.state.clone();
        let (carried, overflow) = credit_reward(previous.money, award.money, profile.money_max);
        owner.state.money = carried;
        let now = self.wall_time();
        if carried != previous.money {
            transfer.audit.push(log(
                &owner,
                ItemLogKind::War,
                None,
                carried - previous.money,
                true,
                now,
            ));
        }
        if overflow > 0 {
            transfer.mail.push(Delivery {
                receiver: id,
                money: overflow,
                item: None,
            });
        }
        let mut places = from_slots(&previous.inventory);
        if !award.items.is_empty() {
            let view = self
                .character_view(ctx.simulation, &owner, false)
                .await
                .map_err(store_error)?;
            let item_player = ItemPlayer {
                character: &owner,
                rule_view: view,
                rules: None,
                familiar: None,
            };
            for item in award.items {
                match profile
                    .put_displaced(&places, &item, &item_player)
                    .and_then(|after| {
                        check_weight(profile.weight(&after, false), profile.default_capacity).map(|()| after)
                    }) {
                    Ok(after) => {
                        places = after;
                        transfer
                            .audit
                            .push(log(&owner, ItemLogKind::War, Some(item), 0, true, now));
                    }
                    Err(_) => transfer.mail.push(Delivery {
                        receiver: id,
                        money: 0,
                        item: Some(item),
                    }),
                }
            }
        }
        let slots = into_slots(places);
        if carried != previous.money || slots.as_slice() != previous.inventory.as_ref() {
            owner.state.inventory = slots.clone().into();
            if !crate::zone::quest_updates_after_load(
                ctx.simulation,
                &mut owner.state,
                &previous.inventory,
                previous.money,
            )
            .is_empty()
            {
                transfer.quests.insert(id, owner.state.events.quests);
            }
            transfer.characters.push((
                id,
                ItemHoldings {
                    slots,
                    money: carried,
                    revision: previous.item_revision,
                },
            ));
        }
        Ok(())
    }
}

fn shares(amount: u64, count: usize) -> impl Iterator<Item = u64> {
    let divisor = (count as u64).max(1);
    (0..count).map(move |index| amount / divisor + if index == 0 { amount % divisor } else { 0 })
}

fn refunds(entries: &[Entry]) -> BTreeMap<CharId, Awards> {
    let mut awards = BTreeMap::<_, Awards>::new();
    for entry in entries {
        let award = awards.entry(entry.owner).or_default();
        match &entry.asset {
            Asset::Stake(amount) => award.money += amount,
            Asset::Bet(_, item) => award.items.push(item.clone()),
        }
    }
    awards
}

pub(super) fn bets(entries: &[Entry], code: WkcCode) -> ServerMessage {
    let mut slots: Vec<_> = entries
        .iter()
        .filter_map(|entry| match &entry.asset {
            Asset::Bet(slot, item) => Some(BetSlot {
                slot: *slot,
                item: item.item,
                count: item.count,
            }),
            Asset::Stake(_) => None,
        })
        .collect();
    slots.sort_by_key(|slot| slot.slot);
    ServerMessage::LobbyBets(LobbyBets { slots, code })
}

async fn edit(
    ctx: &Context<'_>,
    player: &ZoneSession,
    request: Edit,
) -> Result<(ZoneHandle, Prepared), WkcCode> {
    let host = player
        .resident_key()
        .and_then(|zone| ctx.simulation.zone_at(ctx.world, zone))
        .ok_or(WkcCode::Busy)?;
    let prepared = host
        .prepare_arena_inventory(player.char_id, request)
        .await
        .map_err(|error| match error {
            ItemError::Funds => WkcCode::NotEnoughMoney,
            ItemError::Busy => WkcCode::Busy,
            ItemError::Stale => WkcCode::Invalid,
            ItemError::MoneyLimit => WkcCode::MoneyLimit,
            ItemError::NotAllowed | ItemError::Requirements => WkcCode::NotAllowed,
            _ => WkcCode::Failed,
        })?;
    Ok((host, prepared))
}

async fn store(ctx: &Context<'_>, action: Action) -> Result<(), Error> {
    let request = Request {
        world: ctx.world,
        action,
    };
    match ctx
        .storage
        .world_request(WorldRequest::Arena(Box::new(request)))?
        .await?
    {
        WorldResponse::Done => Ok(()),
        _ => Err(Error::ArenaReply),
    }
}

fn store_error(error: Error) -> WkcCode {
    tracing::warn!(%error, "arena escrow transaction failed");
    WkcCode::Failed
}
