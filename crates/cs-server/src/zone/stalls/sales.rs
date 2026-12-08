use std::collections::{BTreeSet, VecDeque};

use cs_proto::{EntityId, ItemCode, ItemDetail, Role, ServerMessage, StallBuy, StallSold};
use cs_storage::{ItemHoldings, ItemLogKind, ItemParty, ItemTransfer};
use tokio::sync::oneshot;

use crate::inventory::{ItemOutcome, check_weight, from_slots, into_slots, log, prices::read_price, take};

use super::{Refusal, carried_place, check_alive_and_trade, exact, item_rule};
use crate::zone::{Resident, Zone};

#[derive(Default)]
pub(super) struct Sales {
    pending: bool,
    requests: VecDeque<Buy>,
    emptied: BTreeSet<EntityId>,
}

struct Buy {
    buyer: EntityId,
    request: StallBuy,
    done: oneshot::Sender<()>,
}

pub(in crate::zone) struct Sale {
    buyer: EntityId,
    owner: EntityId,
    place: u8,
    seq: u16,
    sold: StallSold,
    done: oneshot::Sender<()>,
}

impl Zone {
    pub(super) fn request_stall_sale(
        &mut self,
        buyer: EntityId,
        request: StallBuy,
        done: oneshot::Sender<()>,
    ) {
        self.stalls.sales.requests.push_back(Buy { buyer, request, done });
        self.drain_stall_sales();
    }

    pub(in crate::zone) fn drain_stall_sales(&mut self) {
        // A second request must see the committed state of an earlier sale even if
        // both requests reached the actor while the first write was in flight.
        while !self.stalls.sales.pending {
            let Some(buy) = self.stalls.sales.requests.pop_front() else {
                for owner in std::mem::take(&mut self.stalls.sales.emptied) {
                    self.close_empty_stall(owner);
                }
                break;
            };
            match self.plan_stall_sale(buy.buyer, &buy.request) {
                Ok((transfer, sold)) => {
                    self.stalls.sales.pending = true;
                    self.begin_stall_sale(
                        transfer,
                        Sale {
                            buyer: buy.buyer,
                            owner: buy.request.owner,
                            place: buy.request.place,
                            seq: buy.request.seq,
                            sold,
                            done: buy.done,
                        },
                    );
                }
                Err(refusal) => {
                    if refusal.refresh_listing {
                        self.send_stall_contents(buy.buyer, buy.request.owner);
                    }
                    self.send_item_result(buy.buyer, buy.request.seq, refusal.code, refusal.detail);
                    let _ = buy.done.send(());
                }
            }
        }
    }

    fn plan_stall_sale(
        &self,
        buyer_id: EntityId,
        request: &StallBuy,
    ) -> Result<(ItemTransfer, StallSold), Refusal> {
        let buyer = self.stall_player(buyer_id)?;
        let profile = &self.simulation.inventory;
        let buyer_before = from_slots(&buyer.character.state.inventory);
        let target = request.to.as_ref().map(carried_place);
        if target.is_some_and(|at| !profile.exists(at, &buyer_before, false)) {
            return Err(ItemCode::Stale.into());
        }
        check_alive_and_trade(buyer)?;
        if buyer.inventory.transfer_pending || target.is_some_and(|at| buyer.inventory.place_locked(at)) {
            return Err(ItemCode::Busy.into());
        }
        if buyer.browsing != Some(request.owner) || buyer_id == request.owner {
            return Err(ItemCode::WrongState.into());
        }
        let owner = self
            .stall_player(request.owner)
            .map_err(|_| ItemCode::WrongState)?;
        let stall = owner
            .inventory
            .stall
            .as_ref()
            .filter(|stall| stall.sign.is_some())
            .ok_or(ItemCode::WrongState)?;
        let listing = stall
            .listings
            .get(usize::from(request.place))
            .and_then(Option::as_ref)
            .filter(|listing| {
                listing.item.serial == request.serial && (1..=listing.count).contains(&request.count)
            })
            .ok_or_else(|| listing_refusal(ItemCode::Stale))?;
        if request.price != listing.price {
            return Err(listing_refusal(ItemCode::PriceChanged));
        }
        let mut owner_after = from_slots(&owner.character.state.inventory);
        let now = u64::try_from(self.simulation.item_expiry_time()).unwrap_or_default();
        let live = owner_after
            .get(&listing.at)
            .filter(|item| *item == &listing.item)
            .filter(|item| item.expires.is_none_or(|until| until > now))
            .ok_or_else(|| listing_refusal(ItemCode::Stale))?;
        crate::inventory::check_familiar(Some(&owner.familiar), live).map_err(|detail| super::Refusal {
            code: ItemCode::NotAllowed,
            detail: Some(detail),
            refresh_listing: true,
        })?;
        let whole = live.count == request.count;
        if whole && !profile.can_remove(listing.at, &owner_after) {
            return Err(ItemCode::NotAllowed.into());
        }
        let receive = profile
            .plan_stall_put(
                &buyer_before,
                live,
                request.count,
                &buyer.item_player(&self.rules),
                target,
                |at| buyer.inventory.place_locked(at),
            )
            .map_err(ItemCode::from)?;
        check_weight(
            profile.weight(&receive.places, false),
            buyer.inventory.summary.weight.capacity,
        )
        .map_err(ItemCode::from)?;
        let total = u128::from(listing.price) * u128::from(request.count);
        let buyer_money = buyer.character.state.money;
        if total > u128::from(buyer_money) {
            return Err(ItemCode::NotEnoughMoney.into());
        }
        let total = total as u64;
        let fee = self.stall_fee(owner, listing, request.count).min(total);
        let received = total - fee;
        let owner_money = u128::from(owner.character.state.money) + u128::from(received);
        if owner_money > u128::from(profile.money_max) {
            return Err(Refusal {
                code: ItemCode::MoneyLimit,
                detail: Some(ItemDetail {
                    text: "items.stall.owner_limit".into(),
                    args: Vec::new(),
                }),
                refresh_listing: false,
            });
        }
        if owner.inventory.transfer_pending {
            return Err(ItemCode::Busy.into());
        }
        let taken =
            take(&mut owner_after, listing.at, request.serial, request.count).map_err(ItemCode::from)?;
        let keep_serial = whole && receive.moves_whole_into_empty(taken.count);
        let buyer_after = receive
            .finish(|count| {
                if count == 0 {
                    return Ok(Vec::new());
                }
                if keep_serial {
                    return Ok(vec![taken.serial]);
                }
                let serials = self
                    .simulation
                    .serials
                    .get(&self.world)
                    .ok_or(crate::inventory::ItemError::Other)?;
                serials.refill(&self.simulation.storage, self.world);
                serials.allocate(self.world, count)
            })
            .map_err(ItemCode::from)?;
        let time = crate::login::now();
        let mut audit = Vec::new();
        for (at, item) in &buyer_after {
            let count = item.count - buyer_before.get(at).map_or(0, |item| item.count);
            if count > 0 {
                let mut moved = item.clone();
                moved.count = count;
                let mut row = log(&owner.character, ItemLogKind::Stall, Some(moved), 0, false, time);
                row.to = Some(party(buyer));
                row.related_serial = (item.serial != taken.serial).then_some(taken.serial);
                audit.push(row);
            }
        }
        let mut payment = log(&buyer.character, ItemLogKind::Stall, None, received, false, time);
        payment.to = Some(party(owner));
        audit.push(payment);
        if fee != 0 {
            let mut payment = log(&buyer.character, ItemLogKind::Stall, None, fee, false, time);
            payment.to = Some(ItemParty::Discarded);
            audit.push(payment);
        }
        let holdings = |player: &Resident, places, money| {
            (
                player.character.id,
                ItemHoldings {
                    slots: into_slots(places),
                    money,
                    revision: player.character.state.item_revision,
                },
            )
        };
        Ok((
            ItemTransfer {
                quests: Default::default(),
                characters: vec![
                    holdings(buyer, buyer_after, buyer_money - total),
                    holdings(owner, owner_after, owner_money as u64),
                ],
                storage: None,
                log: audit,
            },
            StallSold {
                buyer: buyer.character.name.clone(),
                item: taken.item,
                count: request.count,
                price: listing.price,
                received,
            },
        ))
    }

    fn stall_fee(&self, owner: &Resident, listing: &super::Listing, count: u32) -> u64 {
        let profile = &self.simulation.inventory;
        let Some(item) = profile.catalog.resolve(listing.item.item) else {
            return 0;
        };
        if !self.rules.is_scripted("stall_fee") {
            return 0;
        }
        item_rule(
            Some(&self.rules),
            "stall_fee",
            &[
                owner.inventory_rule_view(),
                profile.item_view(item, &listing.item),
                exact(listing.price),
                cs_script::Value::Int(count.into()),
            ],
        )
        .as_ref()
        .and_then(read_price)
        .unwrap_or_default()
    }

    pub(in crate::zone) fn finish_stall_sale(&mut self, sale: Sale, outcome: ItemOutcome<()>) {
        self.stalls.sales.pending = false;
        let code = outcome.map_or_else(ItemCode::from, |()| ItemCode::Ok);
        if code == ItemCode::Ok {
            let mut updated = false;
            if let Some(owner) = self.residents.get_mut(&sale.owner)
                && let Some(stall) = owner.inventory.stall.as_mut()
                && let Some(slot) = stall.listings.get_mut(usize::from(sale.place))
                && let Some(listing) = slot.as_mut()
            {
                let source = listing.at;
                listing.count -= sale.sold.count;
                if listing.count == 0 {
                    *slot = None;
                }
                if let Some(live) = owner
                    .character
                    .state
                    .inventory
                    .iter()
                    .find(|slot| slot.place == source)
                {
                    for sibling in stall
                        .listings
                        .iter_mut()
                        .flatten()
                        .filter(|entry| entry.at == source)
                    {
                        sibling.item = live.item.clone();
                    }
                }
                updated = true;
            }
            if updated {
                self.send_stall_places(sale.owner);
            }
            if let Ok(owner) = self.stall_player(sale.owner) {
                owner
                    .output
                    .send(Role::World, ServerMessage::StallSold(sale.sold));
            }
            self.send_item_result(sale.buyer, sale.seq, code, None);
            if updated {
                self.refresh_stall_browsers(sale.owner);
                self.refresh_stall_board(sale.owner);
                self.stalls.sales.emptied.insert(sale.owner);
            }
        } else {
            self.send_item_result(sale.buyer, sale.seq, code, None);
        }
        let _ = sale.done.send(());
    }
}

fn listing_refusal(code: ItemCode) -> Refusal {
    Refusal {
        refresh_listing: true,
        ..code.into()
    }
}

fn party(player: &Resident) -> ItemParty {
    ItemParty::Character {
        id: player.character.id,
        name: player.character.name.clone(),
    }
}
