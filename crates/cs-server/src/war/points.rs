//! National standing, kill rule awards and per-instance kill history.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use cs_proto::{EntityId, EntityStanding, ServerMessage, Standing, StatValue};
use cs_script::Value;
use cs_storage::{CharId, WarStanding, WarTally};

use crate::content::ContentError;

#[derive(Debug)]
pub(crate) struct Points {
    pub min: i64,
    pub max: i64,
    pub month_reset: bool,
}

impl Default for Points {
    fn default() -> Self {
        Self {
            min: 0,
            max: i64::from(i32::MAX),
            month_reset: true,
        }
    }
}

impl Points {
    pub fn load(profile: &cs_profile::Profile) -> Result<Self, ContentError> {
        let min = profile.int("points.min").unwrap_or_default();
        let max = profile.int("points.max").unwrap_or(i64::from(i32::MAX));
        if min > max {
            return Err(ContentError::Profile("points.min exceeds points.max".into()));
        }
        Ok(Self {
            min,
            max,
            month_reset: profile.bool("points.month_reset").unwrap_or(true),
        })
    }

    pub fn apply(&self, standing: &mut WarStanding, delta: i32) {
        let add = |value: i64| value.saturating_add(i64::from(delta)).clamp(self.min, self.max);
        standing.points = add(standing.points);
        standing.points_month = add(standing.points_month);
    }
}

/// CHA-002 (Q-2084): the national points a new character starts with, `characters.start_points`.
pub(crate) fn start_points(profile: &cs_profile::Profile) -> i64 {
    profile.int(cs_profile::engine::server::START_POINTS).unwrap_or(0)
}

/// CHA-002 (Q-2084, Q-2094): refuses at start-up a `characters.start_points` above `points.max`, as a
/// content problem. A start below a positive `points.min` is stored as given and clamped at its first change
/// (WAR-042).
pub(crate) fn validate_start_points(profile: &cs_profile::Profile) -> Result<(), ContentError> {
    let start = start_points(profile);
    let max = profile.int("points.max").unwrap_or(i64::from(i32::MAX));
    if start > max {
        return Err(ContentError::Profile(format!(
            "characters.start_points ({start}) exceeds points.max ({max})"
        )));
    }
    Ok(())
}

pub(crate) fn counter_name(profile: &cs_profile::Profile) -> &str {
    profile.str("points.stat").unwrap_or("national_points")
}

pub(crate) fn with_standing(view: &Value, standing: WarStanding) -> Value {
    match view {
        Value::View(view) => Value::View(super::standing_view(view.clone(), standing)),
        _ => view.clone(),
    }
}

pub(crate) fn standing(standing: WarStanding) -> Standing {
    Standing {
        title: standing.title,
        flags: standing.standing_flags & 1,
    }
}

pub(crate) fn standing_message(id: EntityId, standing: Standing) -> ServerMessage {
    ServerMessage::EntityStanding(EntityStanding { id, standing })
}

pub(crate) fn insert_stats(stats: &mut Vec<StatValue>, ids: [Option<u16>; 2], standing: WarStanding) {
    for (id, value) in ids.into_iter().zip([standing.points, standing.points_month]) {
        let Some(id) = id else { continue };
        let value = value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        if let Some(stat) = stats.iter_mut().find(|stat| stat.id == id) {
            stat.value = value;
        } else {
            stats.push(StatValue { id, value });
        }
    }
}

pub(super) fn tally_view(tally: WarTally) -> Value {
    Value::record([
        ("kills", Value::Int(tally.kills.into())),
        ("deaths", Value::Int(tally.deaths.into())),
        (
            "points",
            Value::Int(tally.points.min(cs_script::MAX_SAFE_INTEGER)),
        ),
        ("seconds", Value::Int(tally.seconds.into())),
    ])
}

pub(crate) fn awards(value: Option<Value>) -> impl Iterator<Item = (CharId, i64)> {
    let Some(Value::List(entries)) = value else {
        return Vec::new().into_iter();
    };
    entries
        .into_iter()
        .filter_map(|entry| {
            Some((
                character_id(&entry.field("player")?)?,
                entry.field("amount")?.as_int()?,
            ))
        })
        .collect::<Vec<_>>()
        .into_iter()
}

pub(crate) fn character_id(value: &Value) -> Option<CharId> {
    let id = value.as_str()?;
    let parsed = id.parse::<u64>().ok()?;
    (parsed.to_string() == id).then_some(CharId(parsed))
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Adjustment {
    Points(i32),
    Money(i64),
    Title(u16),
    #[cfg(feature = "test-hooks")]
    ReplayStanding {
        title: u16,
        flags: u8,
    },
    ResetMonth(i32),
}

pub(crate) fn money_after(current: u64, delta: i64, max: u64) -> u64 {
    current.saturating_add_signed(delta).min(max)
}

type Pair = (CharId, CharId);

#[derive(Default)]
struct PairHistory {
    sequence: u64,
    forward: Option<tokio::time::Instant>,
    reverse: Option<tokio::time::Instant>,
}

#[derive(Default)]
pub(super) struct Pairs {
    last: BTreeMap<Pair, PairHistory>,
    order: BTreeSet<(u64, Pair)>,
    next: u64,
}

impl Pairs {
    pub fn record(&mut self, killer: CharId, victim: CharId, now: tokio::time::Instant) -> Value {
        let forward = killer <= victim;
        let pair = if forward {
            (killer, victim)
        } else {
            (victim, killer)
        };
        let history = self.last.entry(pair).or_default();
        self.order.remove(&(history.sequence, pair));
        let (this, other) = if forward {
            (&mut history.forward, &mut history.reverse)
        } else {
            (&mut history.reverse, &mut history.forward)
        };
        let seconds = |time: Option<tokio::time::Instant>| {
            time.map_or(Value::Nil, |time| {
                Value::Int(
                    now.saturating_duration_since(time)
                        .as_secs()
                        .min(u64::from(u32::MAX)) as i64,
                )
            })
        };
        let context = Value::record([
            ("killer_to_victim", seconds(*this)),
            ("victim_to_killer", seconds(*other)),
        ]);
        *this = Some(now);
        history.sequence = self.next;
        self.order.insert((self.next, pair));
        self.next += 1;
        if self.last.len() > 65_536
            && let Some((_, oldest)) = self.order.pop_first()
        {
            self.last.remove(&oldest);
        }
        context
    }
}

pub(crate) fn top_damager(damage: &[(CharId, u64)]) -> Option<CharId> {
    damage
        .iter()
        .enumerate()
        .filter(|(_, (_, amount))| *amount != 0)
        .max_by_key(|(order, (_, amount))| (*amount, Reverse(*order)))
        .map(|(_, (id, _))| *id)
}

pub(super) type WarShare = (crate::clans::api::ClanService, crate::clans::Planned);

/// The clan change a planned share writes (`WarPayout::clan_change`, `EventCommit::clan_change`).
pub(crate) type ShareChange = Option<Box<cs_storage::clans::Change>>;

pub(super) async fn finish_award<T: Send + 'static>(
    pending: Result<cs_storage::StorageReply<T>, cs_storage::EnqueueError>,
    share: Option<WarShare>,
) -> Result<T, super::Error> {
    let Some((clans, plan)) = share else {
        return Ok(pending?.await?);
    };
    // Release the clan reservation after the storage result even if the awarding zone exits.
    tokio::spawn(async move {
        let result = async { Ok(pending?.await?) }.await;
        clans.finish_reserved(plan, result.is_ok());
        result
    })
    .await
    .map_err(|_| super::Error::RewardBusy)?
}

impl super::Wars {
    pub(crate) fn normalise_month(&self, world: cs_storage::WorldId, standing: &mut WarStanding) {
        if let Some(world) = self.worlds.get(&world) {
            let period = world.state().points_month;
            normalise_month(standing, period);
        }
    }

    pub(super) async fn reset_month(
        &self,
        ctx: &super::Context<'_>,
        world: &super::World,
        clock: &mut super::Clock,
        timestamp: i64,
    ) -> Result<(), super::Error> {
        if !self.data.points.month_reset {
            return Ok(());
        }
        let Ok(realm) = time::OffsetDateTime::from_unix_timestamp(
            timestamp.saturating_add(i64::from(self.settings.utc_offset_minutes) * 60),
        ) else {
            return Ok(());
        };
        let period = realm.year() * 12 + i32::from(u8::from(realm.month()));
        if clock.last_month.is_some_and(|month| month >= period) {
            return Ok(());
        }
        let pending = {
            let mut state = world.state();
            let pending = ctx.storage.reset_war_month(ctx.world, period)?;
            state.points_month = period;
            pending
        };
        if pending.await? {
            for session in ctx.simulation.world_sessions(ctx.world) {
                if let Some(zone) = session
                    .resident_key()
                    .and_then(|zone| ctx.simulation.zone_at(ctx.world, zone))
                    && let Err(error) = zone
                        .war_adjust(session.char_id, None, vec![Adjustment::ResetMonth(period)])
                        .await
                {
                    tracing::debug!(character = %session.char_id, %error, "monthly reset will project on next entry or award");
                }
            }
        }
        clock.last_month = Some(period);
        Ok(())
    }

    pub(crate) async fn adjust_character(
        &self,
        simulation: &crate::zone::Simulation,
        character: &cs_storage::Character,
        view: &Value,
        award: Adjustment,
    ) -> Result<Option<cs_storage::WarPayout>, super::Error> {
        let world = character.world;
        let old = &character.state;
        let mut standing = old.standing;
        let mut money = old.money;
        self.normalise_month(world, &mut standing);
        match award {
            Adjustment::Points(delta) => self.apply_points(&mut standing, delta),
            Adjustment::Money(delta) => money = money_after(money, delta, simulation.inventory.money_max),
            Adjustment::Title(title) => standing.title = title,
            #[cfg(feature = "test-hooks")]
            Adjustment::ReplayStanding { title, flags } => {
                standing.title = title;
                standing.standing_flags = flags;
            }
            Adjustment::ResetMonth(period) => normalise_month(&mut standing, period),
        }
        if standing == old.standing && money == old.money {
            return Ok(None);
        }
        let mut payout = cs_storage::WarPayout {
            character: character.id,
            previous_revision: old.item_revision,
            previous_points: old.standing.points,
            standing,
            title_changed: (standing.title, standing.standing_flags)
                != (old.standing.title, old.standing.standing_flags),
            money,
            inventory: None,
            requires_absent: Vec::new(),
            clan_change: None,
            pending: crate::zone::pending_state(character, simulation.inventory.companion_area()),
        };
        let share = self.prepare_share(simulation, world, view, award, &mut payout)?;
        let request = cs_storage::clans::Request::WarPoints(world, Box::new(payout.clone()));
        let pending = simulation
            .storage
            .world_request(cs_storage::world::WorldRequest::Clan(Box::new(request)));
        finish_award(pending, share).await?;
        Ok(Some(payout))
    }

    pub(super) fn prepare_share(
        &self,
        simulation: &crate::zone::Simulation,
        world: cs_storage::WorldId,
        view: &Value,
        award: Adjustment,
        payout: &mut cs_storage::WarPayout,
    ) -> Result<Option<WarShare>, super::Error> {
        if matches!(award, Adjustment::Points(delta) if delta > 0)
            && let Some((share, change)) = Self::reserve_share(
                simulation,
                world,
                payout.character,
                view,
                payout.previous_points,
                &mut payout.standing,
            )?
        {
            payout.clan_change = change;
            return Ok(Some(share));
        }
        Ok(None)
    }

    /// WAR-074's automatic clan share (CSS-062) of the NP gained above `before`: subtracts it from
    /// `standing.points` and reserves the clan until the write carrying the change has finished.
    fn reserve_share(
        simulation: &crate::zone::Simulation,
        world: cs_storage::WorldId,
        character: CharId,
        view: &Value,
        before: i64,
        standing: &mut WarStanding,
    ) -> Result<Option<(WarShare, ShareChange)>, super::Error> {
        let Some(clans) = simulation.clans(world) else {
            return Ok(None);
        };
        let Some(plan) = clans
            .plan_war_share(character, view, before, standing)
            .map_err(super::Error::ClanPoints)?
        else {
            return Ok(None);
        };
        let change = plan.change().cloned().map(Box::new);
        Ok(Some(((clans.clone(), plan), change)))
    }

    /// NQS-047: applies a quest completion's `national_points` deltas to the run's standing as WAR-042
    /// does (month normalisation, then `points.min`/`points.max` per delta).
    pub(crate) fn apply_quest_points(
        &self,
        world: cs_storage::WorldId,
        standing: &mut WarStanding,
        deltas: &[i32],
    ) {
        self.normalise_month(world, standing);
        for &delta in deltas {
            self.apply_points(standing, delta);
        }
    }

    /// NQS-047: plans WAR-074's share of the NP a run gained above `before` (the run's first standing).
    /// The caller stores the standing and the returned clan change in the completion's own transaction,
    /// then finishes the share with that transaction's result.
    pub(crate) fn plan_quest_share(
        simulation: &crate::zone::Simulation,
        world: cs_storage::WorldId,
        character: CharId,
        view: &Value,
        before: i64,
        standing: &mut WarStanding,
    ) -> Result<Option<(QuestShare, ShareChange)>, super::Error> {
        Ok(
            Self::reserve_share(simulation, world, character, view, before, standing)?
                .map(|(share, change)| (QuestShare(Some(share)), change)),
        )
    }
}

/// A clan share reserved for an event commit (NQS-047). It is released with the commit's result; a
/// share dropped unfinished (the zone stopped before reading the result) is released as not written.
pub(crate) struct QuestShare(Option<WarShare>);

impl QuestShare {
    pub(crate) fn finish(mut self, committed: bool) {
        if let Some((clans, plan)) = self.0.take() {
            clans.finish_reserved(plan, committed);
        }
    }

    /// Releases the reservation with `write`'s result even if the zone awaiting it exits, as
    /// `finish_award` does for WAR-042's own request, and forwards that result.
    pub(crate) fn finish_with(
        self,
        write: cs_storage::StorageReply<()>,
    ) -> tokio::sync::oneshot::Receiver<Result<(), cs_storage::ReplyError>> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let result = write.await;
            self.finish(result.is_ok());
            let _ = sender.send(result);
        });
        receiver
    }
}

impl Drop for QuestShare {
    fn drop(&mut self) {
        if let Some((clans, plan)) = self.0.take() {
            clans.finish_reserved(plan, false);
        }
    }
}

/// What [`super::Wars::adjust_absent`] did with a character that is not in the world.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Absent {
    /// The stored character was changed.
    Applied,
    /// No such character in the world.
    Missing,
    /// The character is being selected or is in the world: nothing was written.
    Present,
}

impl super::Wars {
    /// [`Self::adjust_absent`], with a character selected or present refused as busy; `false`
    /// when there is no such character.
    pub(crate) async fn adjust_offline(
        &self,
        simulation: &crate::zone::Simulation,
        world: cs_storage::WorldId,
        id: CharId,
        war: Option<u16>,
        awards: &[Adjustment],
    ) -> Result<bool, super::Error> {
        match self.adjust_absent(simulation, world, id, war, awards).await? {
            Absent::Applied => Ok(true),
            Absent::Missing => Ok(false),
            Absent::Present => Err(super::Error::RewardBusy),
        }
    }

    /// Applies `awards` to the stored character `id` while it is neither being selected nor in
    /// the world, under its character entry, which a selection takes before it loads.
    pub(crate) async fn adjust_absent(
        &self,
        simulation: &crate::zone::Simulation,
        world: cs_storage::WorldId,
        id: CharId,
        war: Option<u16>,
        awards: &[Adjustment],
    ) -> Result<Absent, super::Error> {
        let entry = self.character_entry(id);
        let _guard = entry.lock().await;
        if simulation.selecting_or_present(world, id) {
            return Ok(Absent::Present);
        }
        let Some(mut character) = simulation
            .storage
            .load_character(id)?
            .await?
            .filter(|character| character.world == world && character.deleted_at.is_none())
        else {
            return Ok(Absent::Missing);
        };
        let view = if awards
            .iter()
            .any(|award| matches!(award, Adjustment::Points(delta) if *delta > 0))
        {
            self.character_view(simulation, &character, false).await?
        } else {
            Value::Nil
        };
        for &award in awards {
            if let Some(payout) = self
                .adjust_character(simulation, &character, &view, award)
                .await?
            {
                character.state.item_revision += 1;
                character.state.standing = payout.standing;
                character.state.money = payout.money;
            }
            if let (Some(war), Adjustment::Points(delta)) = (war, award) {
                self.tally_points(world, war, id, character.nation, delta);
            }
        }
        Ok(Absent::Applied)
    }

    pub(crate) async fn gm_standing(
        &self,
        ctx: &super::Context<'_>,
        op: &str,
        name: &str,
        award: Adjustment,
    ) -> (bool, String) {
        let result = async {
            if let Some(session) = ctx.simulation.session_by_name(ctx.world, name) {
                let zone = session
                    .resident_key()
                    .and_then(|zone| ctx.simulation.zone_at(ctx.world, zone))
                    .ok_or(super::Error::RewardBusy)?;
                zone.war_adjust(session.char_id, None, vec![award])
                    .await
                    .map_err(|_| super::Error::RewardBusy)?;
                return Ok(true);
            }
            let Some(character) = ctx.storage.get_character_by_name(ctx.world, name)?.await? else {
                return Ok(false);
            };
            self.adjust_offline(ctx.simulation, ctx.world, character.id, None, &[award])
                .await
        }
        .await;
        match result {
            Ok(true) => (true, op.into()),
            Ok(false) => (false, "not_found".into()),
            Err(error) => {
                tracing::warn!(%error, "war standing command did not complete");
                (false, "failed".into())
            }
        }
    }
}

pub(crate) fn normalise_month(standing: &mut WarStanding, period: i32) {
    if standing.month_period < period {
        standing.month_period = period;
        standing.points_month = 0;
    }
}
