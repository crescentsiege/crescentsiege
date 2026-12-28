//! Scheduled siege registration, admission, and castle NPC requests (WAR-101 to WAR-104).

use std::collections::BTreeMap;

use cs_proto::{SiegeOp, SiegeRate, SiegeReply, SiegeRequest, SiegeScheduleKind, WkcCode};
use cs_storage::{
    Character, StorageHandle, WorldId,
    castles::{Castle, CastleCommit, MoneyChange, SiegeApplicant},
    clans::Clan,
    social::{Letter, LetterKind},
};
use serde::Deserialize;

use crate::clans::api::ClanService;

use super::{Clock, Context, Error, Wars, World, castles::Definition};

const DAY: i64 = 86_400;
const WEEK: i64 = 7 * DAY;
const MAX_APPLICANTS: usize = 64;
const UNIX_WEEKDAY: i64 = 4;

/// Weekly castle registration and siege start in realm time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiegeSchedule {
    from: Moment,
    until: Moment,
    start: Moment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Moment {
    day: u8,
    minute: u16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMoment {
    day: u8,
    time: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSchedule {
    register_from: RawMoment,
    register_until: RawMoment,
    start: RawMoment,
}

pub(super) fn load_schedules(
    cfg: &cs_platform::config::Config,
) -> Result<BTreeMap<u8, SiegeSchedule>, String> {
    let Some(cs_platform::config::Value::Table(table)) = cfg.get("war.siege").map(|entry| entry.value())
    else {
        return Ok(BTreeMap::new());
    };
    let mut schedules = BTreeMap::new();
    for (id, row) in table {
        let error = |problem: &str| format!("[war.siege.{id}]: {problem}");
        let id: u8 = id.parse().map_err(|_| error("expected a castle ID"))?;
        let raw: RawSchedule = row
            .clone()
            .try_into()
            .map_err(|_| error("expected register_from, register_until, and start with day and time"))?;
        let schedule = SiegeSchedule::new(
            (raw.register_from.day, &raw.register_from.time),
            (raw.register_until.day, &raw.register_until.time),
            (raw.start.day, &raw.start.time),
        )
        .map_err(error)?;
        if schedules.insert(id, schedule).is_some() {
            return Err("duplicate [war.siege] castle ID".into());
        }
    }
    Ok(schedules)
}

impl Moment {
    fn new((day, time): (u8, &str)) -> Result<Self, &'static str> {
        if day > 6 {
            return Err("day must be between 0 and 6");
        }
        let minute = super::schedule::time(time).ok_or("expected time in HH:MM")?;
        Ok(Self { day, minute })
    }

    fn weekly(self) -> i64 {
        i64::from(self.day) * DAY + i64::from(self.minute) * 60
    }

    fn latest(self, now: i64, offset: i16) -> i64 {
        let base =
            (i64::from(self.day) - UNIX_WEEKDAY) * DAY + i64::from(self.minute) * 60 - i64::from(offset) * 60;
        now - (now - base).rem_euclid(WEEK)
    }
}

impl SiegeSchedule {
    pub fn new(from: (u8, &str), until: (u8, &str), start: (u8, &str)) -> Result<Self, &'static str> {
        Ok(Self {
            from: Moment::new(from)?,
            until: Moment::new(until)?,
            start: Moment::new(start)?,
        })
    }

    fn cutoff(&self, now: i64, offset: i16) -> i64 {
        let start = self.from.latest(now, offset);
        let delta = (self.until.weekly() - self.from.weekly()).rem_euclid(WEEK);
        start + if delta == 0 { WEEK } else { delta }
    }

    fn cutoff_for_start(&self, start: i64) -> i64 {
        start - (self.start.weekly() - self.until.weekly()).rem_euclid(WEEK)
    }

    fn wire(&self) -> Vec<cs_proto::SiegeSchedule> {
        [
            (SiegeScheduleKind::RegisterFrom, self.from),
            (SiegeScheduleKind::RegisterUntil, self.until),
            (SiegeScheduleKind::Siege, self.start),
        ]
        .into_iter()
        .map(|(kind, moment)| cs_proto::SiegeSchedule {
            kind,
            weekday: moment.day,
            minute: moment.minute,
        })
        .collect()
    }
}

pub(crate) fn reply(request: &SiegeRequest, code: WkcCode) -> SiegeReply {
    SiegeReply {
        op: request.op,
        code,
        castle: request.castle,
        clans: Vec::new(),
        applicants: 0,
        chosen: 0,
        fee: None,
        schedule: Vec::new(),
        rates: Vec::new(),
        collected: None,
        own_listed: false,
    }
}

pub(crate) fn valid_fields(request: &SiegeRequest) -> bool {
    use SiegeOp::*;
    let supplied = (
        request.town.is_some(),
        request.rate.is_some(),
        request.fee.is_some(),
    );
    supplied
        == match request.op {
            SetRate => (true, true, false),
            SetFee => (false, false, true),
            _ => (false, false, false),
        }
}

pub(crate) fn administration(op: SiegeOp) -> bool {
    matches!(
        op,
        SiegeOp::Collect | SiegeOp::Tariff | SiegeOp::SetRate | SiegeOp::SetFee
    )
}

pub(super) fn storage_failed(error: impl std::fmt::Display) -> WkcCode {
    tracing::warn!(%error, "castle transaction failed");
    WkcCode::Failed
}

pub(super) fn defends(clans: &ClanService, clan: u32, owner: Option<u32>) -> bool {
    owner.is_some_and(|owner| clans.siege_allies(clan, owner))
}

pub(crate) struct Clerk<'a> {
    pub storage: &'a StorageHandle,
    pub clans: Option<&'a ClanService>,
    pub character: &'a Character,
    pub money_max: u64,
    /// The inventory profile's companion area, left out of the pending state (engine#216).
    pub familiar_area: Option<u8>,
}

impl Wars {
    pub(crate) async fn siege_request(
        &self,
        clerk: &Clerk<'_>,
        request: &SiegeRequest,
    ) -> Result<(SiegeReply, Option<u64>), WkcCode> {
        let definition = self
            .data
            .castles
            .definitions
            .get(&request.castle)
            .ok_or(WkcCode::NotAllowed)?;
        let world = self
            .worlds
            .get(&clerk.character.world)
            .ok_or(WkcCode::Unavailable)?;
        let _guard = world.castle_writer.lock().await;
        let now = self.wall_time();
        let mut castle = definition.state(&world.state());
        let clan = clerk.clans.and_then(|clans| clans.clan_for(clerk.character.id));
        let schedule = self.settings.siege.get(&castle.id);
        let mut response = reply(request, WkcCode::Ok);
        let mut new_balance = None;
        let mut dirty = false;
        use SiegeOp::*;
        match request.op {
            Schedule => response.schedule = schedule.map_or_else(Vec::new, SiegeSchedule::wire),
            Defenders => {
                if let Some((owner, clans)) = castle.owner.zip(clerk.clans) {
                    response.clans = clans.siege_defenders(owner);
                }
            }
            Challengers => {
                if schedule.is_some_and(|schedule| {
                    let cutoff = schedule.cutoff(now, self.settings.utc_offset_minutes);
                    now < cutoff && castle.cutoff != Some(cutoff)
                }) {
                    castle.applicants.clear();
                }
                fill_applicants(&mut response, &castle, clan.as_ref());
                response.fee = Some(definition.fee);
                response.schedule = schedule.map_or_else(Vec::new, SiegeSchedule::wire);
                if let Some(clans) = clerk.clans {
                    response.clans = castle
                        .applicants
                        .iter()
                        .filter_map(|row| clans.siege_clan(row.clan))
                        .collect();
                }
            }
            Apply | Cancel => {
                let clan = chief(clan.as_ref(), clerk.character)?;
                if castle.owner == Some(clan.id) {
                    return Err(WkcCode::NotAllowed);
                }
                let schedule = schedule.ok_or(WkcCode::NotOpen)?;
                let offset = self.settings.utc_offset_minutes;
                let cutoff = schedule.cutoff(now, offset);
                if now >= cutoff || (castle.cutoff == Some(cutoff) && castle.selected) {
                    return Err(WkcCode::NotOpen);
                }
                if castle.cutoff != Some(cutoff) {
                    if castle.cutoff.is_some() && !castle.selected {
                        Self::select(
                            clerk.storage,
                            clerk.character.world,
                            world,
                            definition,
                            &mut castle,
                            clerk.clans,
                            now,
                        )
                        .await
                        .map_err(storage_failed)?;
                    }
                    castle.cutoff = Some(cutoff);
                    castle.selected = false;
                    castle.applicants.clear();
                }
                let existing = castle.applicants.iter().position(|row| row.clan == clan.id);
                if request.op == Apply {
                    if existing.is_some() {
                        return Err(WkcCode::Already);
                    }
                    // WAR-106: Registration stops at 64 applicants.
                    if castle.applicants.len() >= MAX_APPLICANTS {
                        return Err(WkcCode::Full);
                    }
                    new_balance = Some(
                        clerk
                            .character
                            .state
                            .money
                            .checked_sub(definition.fee)
                            .ok_or(WkcCode::NotEnoughMoney)?,
                    );
                    castle.applicants.push(SiegeApplicant {
                        clan: clan.id,
                        payer: clerk.character.id,
                        fee: definition.fee,
                        chosen: false,
                    });
                } else {
                    castle.applicants.remove(existing.ok_or(WkcCode::Nothing)?);
                }
                dirty = true;
                response.fee = Some(definition.fee);
                fill_applicants(&mut response, &castle, Some(clan));
            }
            Tariff | SetRate | SetFee | Collect => {
                let clan = chief(clan.as_ref(), clerk.character)?;
                if castle.owner != Some(clan.id) {
                    return Err(WkcCode::NotAllowed);
                }
                match request.op {
                    SetRate => {
                        let rate = request
                            .rate
                            .filter(|rate| *rate <= definition.rate_max)
                            .ok_or(WkcCode::Invalid)?;
                        let index = usize::from(request.town.ok_or(WkcCode::Invalid)?);
                        *castle.rates.get_mut(index).ok_or(WkcCode::Invalid)? = rate;
                        dirty = true;
                    }
                    SetFee => {
                        castle.fee = entry_fee(request.fee.ok_or(WkcCode::Invalid)?, definition.fee_step)?;
                        dirty = true;
                    }
                    Collect => {
                        if castle.collected == 0 {
                            return Err(WkcCode::Nothing);
                        }
                        new_balance = Some(
                            clerk
                                .character
                                .state
                                .money
                                .checked_add(castle.collected)
                                .filter(|money| *money <= clerk.money_max)
                                .ok_or(WkcCode::MoneyLimit)?,
                        );
                        response.collected = Some(castle.collected);
                        castle.collected = 0;
                        dirty = true;
                    }
                    _ => {}
                }
                if matches!(request.op, Tariff | SetFee) {
                    response.fee = Some(castle.fee);
                }
                if matches!(request.op, Tariff | SetRate) {
                    response.rates = castle
                        .rates
                        .iter()
                        .enumerate()
                        .map(|(town, &rate)| SiegeRate {
                            town: town as u8,
                            rate,
                        })
                        .collect();
                }
                if request.op == Tariff {
                    response.collected = Some(castle.collected);
                }
            }
            Assault => return Err(WkcCode::NotAllowed),
        }
        if dirty {
            let money = new_balance
                .filter(|money| *money != clerk.character.state.money)
                .map(|money| MoneyChange {
                    character: clerk.character.id,
                    revision: clerk.character.state.item_revision,
                    money,
                    arrival: None,
                    pending: crate::zone::pending_state(clerk.character, clerk.familiar_area),
                });
            Self::write_castle(
                clerk.storage,
                clerk.character.world,
                world,
                castle,
                money,
                Vec::new(),
            )
            .await
            .map_err(storage_failed)?;
        }
        Ok((
            response,
            new_balance.filter(|money| *money != clerk.character.state.money),
        ))
    }

    async fn write_castle(
        storage: &StorageHandle,
        id: WorldId,
        world: &World,
        castle: Castle,
        money: Option<MoneyChange>,
        refunds: Vec<Letter>,
    ) -> Result<(), Error> {
        storage
            .commit_castle(CastleCommit {
                world: id,
                castles: vec![castle.clone()],
                money,
                refunds,
                ..CastleCommit::default()
            })?
            .await?;
        world.state().castles.insert(castle.id, castle);
        Ok(())
    }

    async fn select(
        storage: &StorageHandle,
        id: WorldId,
        world: &World,
        definition: &Definition,
        castle: &mut Castle,
        clans: Option<&ClanService>,
        now: i64,
    ) -> Result<(), Error> {
        if castle.selected {
            return Ok(());
        }
        let mut ranks: Vec<_> = castle
            .applicants
            .iter()
            .enumerate()
            .filter_map(|(order, row)| {
                let clans = clans?;
                (castle.owner != Some(row.clan) && clans.siege_clan(row.clan).is_some())
                    .then(|| (clans.siege_rank(row.clan).map_or(u32::MAX, u32::from), order))
            })
            .collect();
        ranks.sort_unstable();
        for (_, order) in ranks.into_iter().take(usize::from(definition.challengers)) {
            if let Some(row) = castle.applicants.get_mut(order) {
                row.chosen = true;
            }
        }
        let refunds = castle
            .applicants
            .iter()
            .filter(|row| !row.chosen && row.fee != 0)
            .map(|row| refund(row, now))
            .collect();
        castle.selected = true;
        if let Some(cutoff) = castle.cutoff {
            castle.roster = Some((
                cutoff,
                castle
                    .applicants
                    .iter()
                    .filter(|row| row.chosen)
                    .map(|row| row.clan)
                    .collect(),
            ));
        }
        Self::write_castle(storage, id, world, castle.clone(), None, refunds).await
    }

    pub(super) async fn siege_challengers(
        &self,
        ctx: &Context<'_>,
        world: &World,
        definition: &Definition,
        opening: super::state::OpenSiege,
    ) -> Result<Vec<u32>, Error> {
        let _guard = world.castle_writer.lock().await;
        let mut castle = definition.state(&world.state());
        let now = self.wall_time();
        match opening {
            // WAR-106: Only the clan authorized by the assault rule attacks.
            super::state::OpenSiege::Assault(clan) => return Ok(vec![clan]),
            super::state::OpenSiege::Scheduled(cutoff) => {
                return Ok(castle
                    .roster
                    .filter(|(selected, _)| *selected == cutoff)
                    .map_or_else(Vec::new, |(_, roster)| roster));
            }
            super::state::OpenSiege::Registered => {
                if let Some(schedule) = self.settings.siege.get(&castle.id) {
                    let cutoff = schedule.cutoff(now, self.settings.utc_offset_minutes);
                    if castle.cutoff != Some(cutoff) {
                        if castle.cutoff.is_some() && !castle.selected {
                            Self::select(
                                ctx.storage,
                                ctx.world,
                                world,
                                definition,
                                &mut castle,
                                ctx.simulation.clans(ctx.world),
                                now,
                            )
                            .await?;
                        }
                        castle.cutoff = Some(cutoff);
                        castle.applicants.clear();
                        castle.selected = false;
                    }
                }
            }
        }
        Self::select(
            ctx.storage,
            ctx.world,
            world,
            definition,
            &mut castle,
            ctx.simulation.clans(ctx.world),
            self.wall_time(),
        )
        .await?;
        Ok(castle
            .applicants
            .iter()
            .filter(|row| row.chosen)
            .map(|row| row.clan)
            .collect())
    }

    pub(super) async fn tick_sieges(
        &self,
        ctx: &Context<'_>,
        world: &World,
        clock: &mut Clock,
        now: i64,
    ) -> Result<(), Error> {
        let offset = self.settings.utc_offset_minutes;
        for (&id, schedule) in &self.settings.siege {
            let Some(castle) = self.data.castles.definitions.get(&id) else {
                continue;
            };
            let Some(war) = self.data.definitions.get(&castle.war) else {
                continue;
            };
            let start = schedule.start.latest(now, offset);
            let end = start + i64::from(war.max_minutes) * 60;
            let should_open = {
                let _guard = world.castle_writer.lock().await;
                let mut row = castle.state(&world.state());
                if row.cutoff.is_some_and(|cutoff| now >= cutoff) && !row.selected {
                    Self::select(
                        ctx.storage,
                        ctx.world,
                        world,
                        castle,
                        &mut row,
                        ctx.simulation.clans(ctx.world),
                        now,
                    )
                    .await?;
                }
                now < end
                    && row.scheduled_start != Some(start)
                    && world
                        .state()
                        .instance(war.id)
                        .is_none_or(|instance| instance.opened < start)
            };
            if should_open {
                let cutoff = schedule.cutoff_for_start(start);
                let code = self
                    .open(
                        ctx,
                        world,
                        war,
                        clock,
                        now,
                        Some(end),
                        war.max_minutes,
                        super::state::OpenSiege::Scheduled(cutoff),
                    )
                    .await?;
                let _guard = world.castle_writer.lock().await;
                let mut row = castle.state(&world.state());
                row.scheduled_start = Some(start);
                Self::write_castle(ctx.storage, ctx.world, world, row, None, Vec::new()).await?;
                if code != WkcCode::Ok {
                    tracing::info!(castle = id, ?code, "scheduled siege skipped");
                }
            }
        }
        Ok(())
    }

    pub(crate) async fn assault(&self, ctx: &Context<'_>, id: u8, clan: u32) -> Result<WkcCode, Error> {
        if !self.data.castles.assault {
            return Ok(WkcCode::NotAllowed);
        }
        let Some((castle, world, view)) = self
            .data
            .castles
            .definitions
            .get(&id)
            .zip(self.worlds.get(&ctx.world))
            .and_then(|(castle, world)| {
                Some((
                    castle,
                    world,
                    ctx.simulation.clans(ctx.world)?.siege_clan_view(clan)?,
                ))
            })
        else {
            return Ok(WkcCode::NotAllowed);
        };
        let input = cs_script::Value::View(cs_script::View::new([
            ("id", cs_script::Value::Int(id.into())),
            ("war", cs_script::Value::Int(castle.war.into())),
            ("name", cs_script::Value::str(&castle.name)),
        ]));
        if self
            .call_rule("siege_assault", &[input, view])
            .await
            .and_then(|value| value.as_bool().or_else(|| value.field("allowed")?.as_bool()))
            != Some(true)
        {
            return Ok(WkcCode::NotAllowed);
        }
        let Some(war) = self.data.definitions.get(&castle.war) else {
            return Ok(WkcCode::NotAllowed);
        };
        let mut clock = world.actor.lock().await;
        self.open(
            ctx,
            world,
            war,
            &mut clock,
            self.wall_time(),
            None,
            war.max_minutes,
            super::state::OpenSiege::Assault(clan),
        )
        .await
    }
}

pub(crate) fn chief<'a>(clan: Option<&'a Clan>, character: &Character) -> Result<&'a Clan, WkcCode> {
    let clan = clan.ok_or(WkcCode::NotMember)?;
    (clan.chief == character.id)
        .then_some(clan)
        .ok_or(WkcCode::NotLeader)
}

fn fill_applicants(response: &mut SiegeReply, castle: &Castle, clan: Option<&Clan>) {
    response.applicants = castle.applicants.len() as u16;
    response.chosen = castle.applicants.iter().filter(|row| row.chosen).count() as u8;
    response.own_listed = clan.is_some_and(|clan| castle.applicants.iter().any(|row| row.clan == clan.id));
}

fn refund(row: &SiegeApplicant, now: i64) -> Letter {
    // WAR-106: Refund the exact fee by system mail to the original payer.
    Letter {
        id: 0,
        receiver: row.payer,
        sender: None,
        sender_name: String::new(),
        kind: LetterKind::System,
        subject: "Siege registration refund".into(),
        text: String::new(),
        money: row.fee,
        item: None,
        sent: now,
        read: false,
        expires: i64::MAX,
    }
}

fn entry_fee(fee: u64, step: u64) -> Result<u64, WkcCode> {
    // WAR-106: Dungeon fees must fit the signed money range.
    (i64::try_from(fee).is_ok() && fee.is_multiple_of(step))
        .then_some(fee)
        .ok_or(WkcCode::Invalid)
}
