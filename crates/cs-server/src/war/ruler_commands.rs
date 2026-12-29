//! WAR-093 command validation, payments and temporary national effects.

use cs_proto::{RulerCommand, RulerCommandKind, WkcCode};
use cs_script::Value;
use cs_storage::{
    CharId, Character, WarPayout, WorldId, ZoneId,
    rulers::{Change, Event, Nation, Weather},
};

use crate::zone::Simulation;

use super::{
    Wars,
    rulers::{failed, payout},
};

#[derive(Clone, Copy, Debug)]
pub(crate) struct CommandCaller {
    pub world: WorldId,
    pub nation: u8,
    pub id: CharId,
}

impl From<&Character> for CommandCaller {
    fn from(row: &Character) -> Self {
        Self {
            world: row.world,
            nation: row.nation,
            id: row.id,
        }
    }
}

enum Effect {
    Coin(u8),
    Experience(u8),
    Prize(u64),
    Weather(u16, u8),
    Order(String),
}

impl Effect {
    fn name(&self) -> &'static str {
        match self {
            Self::Coin(_) => "coin_event",
            Self::Experience(_) => "exp_event",
            Self::Prize(_) => "prize",
            Self::Weather(..) => "weather",
            Self::Order(_) => "royal_order",
        }
    }
}

impl Wars {
    fn command_effect(&self, request: &RulerCommand) -> Result<Effect, WkcCode> {
        use RulerCommandKind as Kind;
        let settings = &self.data.rulers;
        // A command reads only its own fields; any other is ignored (WAR-093, Q-2557).
        match request.command {
            Kind::CoinEvent => request
                .rate
                .filter(|n| settings.coin_rates.contains(n))
                .map(Effect::Coin)
                .ok_or(WkcCode::Invalid),
            Kind::ExpEvent => request
                .rate
                .filter(|n| settings.exp_rates.contains(n))
                .map(Effect::Experience)
                .ok_or(WkcCode::Invalid),
            Kind::Prize => match (&request.name, request.amount) {
                (Some(_), Some(amount)) if (1..=settings.prize_max).contains(&amount) => {
                    Ok(Effect::Prize(amount))
                }
                (Some(_), Some(_)) => Err(WkcCode::Limit),
                _ => Err(WkcCode::Invalid),
            },
            Kind::Weather => {
                let intensity = request.rate.unwrap_or(100);
                request
                    .weather
                    .filter(|n| settings.weathers.contains(n) && intensity <= 100)
                    .map(|preset| Effect::Weather(preset, intensity))
                    .ok_or(WkcCode::Invalid)
            }
            Kind::RoyalOrder => match request.text.as_deref() {
                Some(text) => self.royal_order(Some(text)).map(Effect::Order),
                None => Err(WkcCode::Invalid),
            },
        }
    }

    fn royal_order(&self, input: Option<&str>) -> Result<String, WkcCode> {
        // Q: RulerCommand.text is string<256>; the profile limit and Notice.literal can reach 512.
        let max = self.data.rulers.order_max.min(256);
        if input.is_some_and(|text| text.len() > max) {
            return Err(WkcCode::Invalid);
        }
        self.data
            .rulers
            .clean(input, max, false)
            .map_err(|_| WkcCode::Invalid)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "prize target and weather validation come from their zone actor"
    )]
    pub(crate) async fn run_ruler_command(
        &self,
        simulation: &Simulation,
        caller: CommandCaller,
        request: RulerCommand,
        target: Option<&Character>,
        current_weather: impl Fn(ZoneId) -> u16,
    ) -> Result<Option<WarPayout>, WkcCode> {
        let CommandCaller { world, nation, id } = caller;
        let runtime = self.worlds.get(&world).ok_or(WkcCode::NotRuler)?;
        let _guard = runtime.ruler_writes.lock().await;
        let mut rows = self.nation_rows(runtime, nation);
        if rows.nation.ruler != Some(id) {
            return Err(WkcCode::NotRuler);
        }
        let effect = self.command_effect(&request)?;
        let now = self.wall_time();
        let settings = &self.data.rulers;
        let mut payment = None;
        let mut prize_notice = None;
        let amount = match effect {
            Effect::Prize(amount) => {
                let target = target
                    .filter(|target| target.world == world && target.nation == nation)
                    .ok_or(WkcCode::NotFound)?;
                let money = target
                    .state
                    .money
                    .saturating_add(amount)
                    .min(simulation.inventory.money_max);
                payment = Some(payout(target, money, None, simulation.inventory.companion_area()));
                prize_notice = Some((target.name.clone(), amount));
                amount
            }
            Effect::Weather(preset, _) => {
                let zones = self.home_zones(nation);
                if zones.is_empty() {
                    return Err(WkcCode::Invalid);
                }
                if zones.iter().all(|&zone| {
                    self.royal_weather(world, zone)
                        .map_or_else(|| current_weather(zone), |weather| weather.preset)
                        == preset
                }) {
                    return Err(WkcCode::Already);
                }
                0
            }
            _ => 0,
        };
        // The cost rule sees only the command's own fields (Q-2557).
        let rate = match (&effect, request.rate) {
            (Effect::Coin(_) | Effect::Experience(_) | Effect::Weather(..), Some(rate)) => {
                Value::Int(rate.into())
            }
            _ => Value::Nil,
        };
        let price = match &effect {
            Effect::Prize(n) => i64::try_from(*n).map_or(Value::Nil, Value::Int),
            _ => Value::Nil,
        };
        let cost = self
            .call_rule(
                "ruler_command_cost",
                &[Value::enum_name(effect.name()), rate, price],
            )
            .await
            .and_then(|value| u64::try_from(value.as_int()?).ok())
            .unwrap_or_default();
        spend(&mut rows.nation, cost, amount)?;
        match effect {
            Effect::Coin(rate) => {
                rows.nation.coin = Some(Event {
                    rate,
                    until: now + settings.event_minutes * 60,
                })
            }
            Effect::Experience(rate) => {
                rows.nation.experience = Some(Event {
                    rate,
                    until: now + settings.event_minutes * 60,
                })
            }
            Effect::Weather(preset, intensity) => {
                rows.nation.weather = Some(Weather {
                    preset,
                    intensity,
                    until: now + settings.weather_minutes * 60,
                })
            }
            _ => {}
        }
        self.write_rulers(
            &simulation.storage,
            world,
            runtime,
            Change {
                nation: Some((nation, rows)),
                payout: payment.clone(),
                ..Change::default()
            },
        )
        .await
        .map_err(failed)?;
        drop(_guard);
        if let Some((name, amount)) = prize_notice {
            self.ruler_notice(
                simulation,
                world,
                "prize",
                nation,
                vec![
                    self.nation_arg(nation),
                    crate::notice_args::plain_arg(&name),
                    amount.to_string(),
                ],
            );
        }
        match effect {
            Effect::Order(text) => {
                let args = [self.nation_arg(nation)];
                for message in self.ruler_notice_messages("royal_order", nation, &args, Some(&text)) {
                    self.send_ruler_notice(simulation, world, message, Some(nation));
                }
            }
            Effect::Weather(..) => self.refresh_royal_weather(simulation, world, nation),
            _ => {}
        }
        Ok(payment)
    }

    fn home_zones(&self, nation: u8) -> Vec<ZoneId> {
        self.data
            .zones
            .iter()
            .filter_map(|(&id, row)| (row.home == nation).then_some(id))
            .collect()
    }

    pub(super) fn refresh_royal_weather(&self, simulation: &Simulation, world: WorldId, nation: u8) {
        for zone in self.home_zones(nation) {
            if let Some(handle) = simulation.zone(world, zone) {
                handle.refresh_time();
            }
        }
    }
}

fn spend(nation: &mut Nation, cost: u64, prize: u64) -> Result<(), WkcCode> {
    let purse = &mut nation.treasury;
    let remaining = purse
        .checked_sub(cost)
        .and_then(|amount| amount.checked_sub(prize))
        .ok_or(WkcCode::NotEnoughTreasury)?;
    *purse = remaining;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn royal_order_checks_the_request_bound_when_the_profile_limit_is_larger() {
        let mut data = crate::war::data::Data::default();
        data.rulers.order_max = 512;
        let wars = Wars::with_worlds(data, crate::war::Settings::default(), [1]);
        assert!(wars.royal_order(Some(&"x".repeat(256))).is_ok());
        assert_eq!(wars.royal_order(Some(&"x".repeat(257))), Err(WkcCode::Invalid));
    }
}
