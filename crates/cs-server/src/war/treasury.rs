//! WAR-094 treasury requests and WAR-094/WAR-103 shop tax settlement.

use cs_proto::{ItemCode, TreasuryOp, TreasuryReply, TreasuryRequest, WkcCode};
use cs_storage::{
    Character, ItemLogEntry, WarPayout, WorldId, ZoneId, castles::CastleCommit, rulers::Change,
};

use crate::zone::Simulation;

use super::{
    Wars, World,
    rulers::{failed, payout},
};

#[derive(Clone, Copy)]
pub(crate) enum TaxAuthority {
    Nation(u8),
    Castle { id: u8, town: u8 },
}

impl TaxAuthority {
    pub(crate) fn kind(self) -> &'static str {
        match self {
            Self::Nation(_) => "nation",
            Self::Castle { .. } => "castle",
        }
    }
}

impl Wars {
    pub(crate) fn tax(&self, world: WorldId, zone: ZoneId) -> Option<(TaxAuthority, u8)> {
        let row = self.data.zones.get(&zone)?;
        if let Some(rate) = self.nation_tax_rate(world, row.tax_nation) {
            return Some((TaxAuthority::Nation(row.tax_nation), rate));
        }
        let id = row.tax_castle;
        let town = row.tax_town;
        self.castle_rate(world, id, town, zone)
            .map(|rate| (TaxAuthority::Castle { id, town }, rate))
    }

    pub(crate) async fn treasury(
        &self,
        simulation: &Simulation,
        character: &Character,
        request: TreasuryRequest,
        allowed: bool,
        prepare_item: impl FnOnce() -> Result<WarPayout, WkcCode>,
    ) -> (TreasuryReply, Option<WarPayout>) {
        let mut reply = TreasuryReply {
            op: request.op,
            code: WkcCode::NotAllowed,
            amount: None,
            rate: None,
            text: None,
        };
        let mut payment = None;
        if allowed
            && character.nation != 0
            && let Some(runtime) = self.worlds.get(&character.world)
        {
            match self
                .apply_treasury(simulation, runtime, character, request, &mut reply, prepare_item)
                .await
            {
                Ok(payout) => {
                    reply.code = WkcCode::Ok;
                    payment = payout;
                }
                Err(code) => reply.code = code,
            }
        }
        (reply, payment)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "request and projected reply are separate"
    )]
    async fn apply_treasury(
        &self,
        simulation: &Simulation,
        runtime: &World,
        character: &Character,
        request: TreasuryRequest,
        reply: &mut TreasuryReply,
        prepare_item: impl FnOnce() -> Result<WarPayout, WkcCode>,
    ) -> Result<Option<WarPayout>, WkcCode> {
        use TreasuryOp as Op;
        let _guard = runtime.ruler_writes.lock().await;
        let mut rows = self.nation_rows(runtime, character.nation);
        let nation = &mut rows.nation;
        if request.op != Op::Check && nation.ruler != Some(character.id) {
            return Err(WkcCode::NotRuler);
        }
        // An op reads only its own fields; a stray `rate` or `text` is ignored (WAR-094, Q-2557).
        let missing = match request.op {
            Op::SetRate => request.rate.is_none(),
            Op::WriteIntroduction => request.text.is_none(),
            _ => false,
        };
        if missing {
            return Err(WkcCode::Invalid);
        }
        let settings = &self.data.rulers;
        let mut payment = None;
        match request.op {
            Op::Check => reply.amount = Some(nation.treasury),
            Op::Rate => reply.rate = Some(nation.rate),
            Op::Introduction => reply.text = Some(nation.introduction.clone()),
            Op::Collect => {
                let amount = nation.fund;
                let money = character
                    .state
                    .money
                    .checked_add(amount)
                    .filter(|&money| money <= simulation.inventory.money_max)
                    .ok_or(WkcCode::MoneyLimit)?;
                if amount != 0 {
                    payment = Some(payout(
                        character,
                        money,
                        None,
                        simulation.inventory.companion_area(),
                    ));
                }
                nation.fund = 0;
                reply.amount = Some(amount);
            }
            Op::SetRate => {
                let rate = request
                    .rate
                    .filter(|&rate| rate <= settings.tax_max)
                    .ok_or(WkcCode::Invalid)?;
                nation.rate = rate;
                reply.rate = Some(rate);
            }
            Op::RulerItem => {
                if settings.item == 0 {
                    return Err(WkcCode::NotAllowed);
                }
                let given = if settings.item_limit_bag {
                    character.state.inventory.iter().any(|slot| {
                        simulation.inventory.is_bag(slot.place.area) && slot.item.item == settings.item
                    })
                } else {
                    nation.item_given
                };
                if given {
                    return Err(WkcCode::Already);
                }
                payment = Some(prepare_item()?);
                nation.item_given = true;
            }
            Op::WriteIntroduction => {
                nation.introduction = settings.clean(request.text.as_deref(), settings.intro_max, true)?;
            }
        }
        if !matches!(request.op, Op::Check | Op::Rate | Op::Introduction) {
            let mut durable = payment.clone();
            if let (Some(area), Some(slots)) = (
                simulation.inventory.companion_area(),
                durable.as_mut().and_then(|payout| payout.inventory.as_mut()),
            ) {
                slots.retain(|slot| slot.place.area != area);
            }
            self.write_rulers(
                &simulation.storage,
                character.world,
                runtime,
                Change {
                    nation: Some((character.nation, rows)),
                    payout: durable,
                    ..Change::default()
                },
            )
            .await
            .map_err(failed)?;
        }
        Ok(payment)
    }

    pub(crate) fn ruler_item(&self) -> u32 {
        self.data.rulers.item
    }

    pub(crate) async fn commit_taxed_purchase(
        &self,
        simulation: &Simulation,
        world: WorldId,
        tax: (TaxAuthority, u8, u64),
        payout: WarPayout,
        audit: Vec<ItemLogEntry>,
    ) -> Result<(), ItemCode> {
        let (authority, rate, amount) = tax;
        let runtime = self.worlds.get(&world).ok_or(ItemCode::Other)?;
        match authority {
            TaxAuthority::Nation(nation) => {
                let _guard = runtime.ruler_writes.lock().await;
                let mut rows = self.nation_rows(runtime, nation);
                if rows.nation.rate != rate {
                    return Err(ItemCode::PriceChanged);
                }
                let settings = &self.data.rulers;
                let fund = (u128::from(amount) * u128::from(settings.fund_share) / 100) as u64;
                rows.nation.fund = rows.nation.fund.saturating_add(fund).min(settings.treasury_max);
                rows.nation.treasury = rows
                    .nation
                    .treasury
                    .saturating_add(amount - fund)
                    .min(settings.treasury_max);
                self.write_rulers(
                    &simulation.storage,
                    world,
                    runtime,
                    Change {
                        nation: Some((nation, rows)),
                        payout: Some(payout),
                        audit,
                        ..Change::default()
                    },
                )
                .await
                .map_err(tax_write_failed)
            }
            TaxAuthority::Castle { id, town } => {
                let definition = self.data.castles.definitions.get(&id).ok_or(ItemCode::Other)?;
                let _guard = runtime.castle_writer.lock().await;
                let mut castle = definition.state(&runtime.state());
                if castle.rates.get(usize::from(town)).copied() != Some(rate) {
                    return Err(ItemCode::PriceChanged);
                }
                castle.collected = castle.collected.saturating_add(amount).min(definition.tax_max);
                simulation
                    .storage
                    .commit_castle(CastleCommit {
                        world,
                        castles: vec![castle.clone()],
                        purchase: Some(payout),
                        item_log: audit,
                        ..CastleCommit::default()
                    })
                    .map_err(tax_write_failed)?
                    .await
                    .map_err(tax_write_failed)?;
                runtime.state().castles.insert(id, castle);
                Ok(())
            }
        }
    }
}

fn tax_write_failed(error: impl std::fmt::Display) -> ItemCode {
    tracing::warn!(%error, "taxed purchase write failed");
    ItemCode::Other
}
