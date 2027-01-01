use std::time::Duration;

use cs_formats::table::{KeyRef, Value};
use cs_proto::{ClanDonation, ClanDonations, ClanPoints};
use cs_script::Value as ScriptValue;
use cs_storage::{CharacterState, WarStanding};

use crate::content::{ContentBundle, ContentError};

use super::{
    api::ClanService,
    requests::{rule_clan, script_amount},
    *,
};

#[derive(Debug)]
pub(super) struct Settings {
    pub(super) counter: Option<Counter>,
    max: u64,
    min_counter: u64,
    donate_interval: Duration,
    method_interval: Duration,
    all_donations: bool,
}

impl Settings {
    pub(super) fn load(content: &ContentBundle) -> Result<Self, ContentError> {
        let p = &content.profile;
        let counter = p
            .str("clans.points_counter")
            .map(|name| -> Result<_, ContentError> {
                let id = content
                    .tables
                    .get(cs_profile::engine::server::STATS)
                    .into_iter()
                    .flat_map(|table| table.rows())
                    .find_map(|row| {
                        let KeyRef::U32(key) = row.key() else { return None };
                        (row.get("key") == Some(Value::Str(name)))
                            .then(|| u16::try_from(key).ok())
                            .flatten()
                    })
                    .ok_or_else(|| {
                        ContentError::Profile(format!("unregistered clan points counter {name}"))
                    })?;
                if crate::war::points::counter_name(p) == name {
                    let points = crate::war::points::Points::load(p)?;
                    Ok(Counter::NationalPoints {
                        min: points.min,
                        max: points.max,
                    })
                } else {
                    let floor = p
                        .int("points.min")
                        .unwrap_or(0)
                        .clamp(i32::MIN.into(), i32::MAX.into());
                    Ok(Counter::Stat { id, floor })
                }
            })
            .transpose()?;
        Ok(Self {
            counter,
            max: p.int("clans.donate_max").unwrap_or(1_000_000_000) as u64,
            min_counter: p.int("clans.donate_min_counter").unwrap_or(0) as u64,
            donate_interval: Duration::from_secs_f64(p.float("clans.donate_interval").unwrap_or(5.0)),
            method_interval: Duration::from_secs_f64(p.float("clans.method_interval").unwrap_or(5.0)),
            all_donations: p.bool("clans.donations_all").unwrap_or(false),
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Counter {
    Stat { id: u16, floor: i64 },
    NationalPoints { min: i64, max: i64 },
}

impl Counter {
    fn read(self, state: &CharacterState) -> i64 {
        match self {
            Self::NationalPoints { .. } => state.standing.points,
            Self::Stat { id, .. } => state
                .stats
                .iter()
                .find(|stat| stat.id == id)
                .map_or(0, |stat| i64::from(stat.value)),
        }
    }

    fn debit(self, before: i64, take: u64) -> Result<i64, SocialCode> {
        let after = before - i64::try_from(take).map_err(|_| SocialCode::PointsTooLow)?;
        match self {
            Self::Stat { floor, .. } if after >= floor => Ok(after),
            Self::NationalPoints { min, max } if after >= min => Ok(after.min(max)),
            _ => Err(SocialCode::PointsTooLow),
        }
    }

    /// The counter after `amount` is given back (CSS-061): national points stay within WAR-042's
    /// clamps; a stat keeps to what it can hold.
    fn credit(self, before: i64, amount: u64) -> i64 {
        let after = before.saturating_add(i64::try_from(amount).unwrap_or(i64::MAX));
        match self {
            Self::NationalPoints { min, max } => after.clamp(min, max),
            Self::Stat { .. } => after.min(i32::MAX.into()),
        }
    }

    /// `pending` gives the state in memory `state` is (engine#216), `None` for a state read from
    /// storage. Only a stat carries it: a stat can change in memory alone until the next save (a GM
    /// `skillpoints`, level rewards), so the write takes the live value. National points never do
    /// (WAR-042 awards, event runs and clan counters all write and advance `item_revision`), so the
    /// saved row is the live value and its before-value guard keeps refusing a row changed beside
    /// the revision (T-CSS-07).
    fn write(
        self,
        character: CharId,
        state: &CharacterState,
        after: i64,
        pending: impl FnOnce() -> Option<Box<CharacterState>>,
    ) -> store::CounterWrite {
        let before = self.read(state);
        let change = match self {
            Self::Stat { id, .. } => store::CounterChange::Stat {
                id,
                before: before as i32,
                after: after as i32,
            },
            Self::NationalPoints { .. } => store::CounterChange::NationalPoints { before, after },
        };
        store::CounterWrite {
            character,
            revision: state.item_revision,
            change,
            pending: matches!(self, Self::Stat { .. }).then(pending).flatten(),
        }
    }
}

impl ClanService {
    pub(super) fn points_request(&self, state: &mut State, actor: &Actor<'_>, now: Instant) {
        let id = actor.session.char_id;
        if state.admit_interval(id, RequestInterval::Points, now, Duration::from_secs(2)) {
            self.send_points(state, id, self.actor_points(actor), true);
        }
    }

    fn actor_points(&self, actor: &Actor<'_>) -> u64 {
        self.0
            .settings
            .points
            .counter
            .and_then(|counter| u64::try_from(counter.read(actor.state)).ok())
            .unwrap_or_default()
    }

    pub(super) fn send_points(&self, state: &State, id: CharId, counter: u64, require_donate: bool) {
        let points = state
            .group(id)
            .filter(|group| !require_donate || self.0.settings.feature(group.record.tier, "donate"))
            .map_or(
                ClanPoints {
                    ok: false,
                    counter: 0,
                    points: 0,
                    method: ClanMethod::Free,
                },
                |group| ClanPoints {
                    ok: true,
                    counter,
                    points: group.record.points,
                    method: if group.record.automatic {
                        ClanMethod::Auto
                    } else {
                        ClanMethod::Free
                    },
                },
            );
        state.send(id, ServerMessage::ClanPoints(points));
    }

    pub(super) fn donations_request(&self, state: &mut State, id: CharId, now: Instant) {
        if !state.admit_interval(id, RequestInterval::Donations, now, Duration::from_secs(2)) {
            return;
        }
        let mut entries: Vec<_> = state
            .group(id)
            .into_iter()
            .flat_map(|group| group.members.values())
            .filter(|member| member.donated != 0 || self.0.settings.points.all_donations)
            .map(|member| ClanDonation {
                name: member.name.clone(),
                donated: member.donated,
            })
            .collect();
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.donated));
        state.send(id, ServerMessage::ClanDonations(ClanDonations { entries }));
    }

    pub(super) fn set_method(
        &self,
        state: &mut State,
        actor: &Actor<'_>,
        method: ClanMethod,
        now: Instant,
    ) -> Result<Planned, SocialCode> {
        let id = actor.session.char_id;
        if !state.interval_open(
            id,
            RequestInterval::Method,
            now,
            self.0.settings.points.method_interval,
        ) {
            return Err(SocialCode::TooSoon);
        }
        let (group, _) = self.points_permission(state, id, "points_method")?;
        let mut change = group.change();
        change.clan.automatic = method == ClanMethod::Auto;
        state.start_interval(id, RequestInterval::Method, now);
        Ok(Planned::update(
            Some(id),
            change,
            ChangeReply::PlayerPoints {
                counter: self.actor_points(actor),
                donated: None,
            },
        ))
    }

    pub(super) fn player_donate(
        &self,
        state: &mut State,
        actor: &Actor<'_>,
        amount: u64,
        now: Instant,
    ) -> Result<Planned, SocialCode> {
        let id = actor.session.char_id;
        let settings = &self.0.settings.points;
        if !state.interval_open(id, RequestInterval::Donate, now, settings.donate_interval) {
            return Err(SocialCode::TooSoon);
        }
        let (group, member) = self.points_permission(state, id, "donate")?;
        if amount == 0 {
            return Err(SocialCode::AmountTooLow);
        }
        if amount > settings.max {
            return Err(SocialCode::AmountTooHigh);
        }
        let counter = settings.counter.ok_or(SocialCode::Unavailable)?;
        let available = self.actor_points(actor);
        if available < amount || available < settings.min_counter {
            return Err(SocialCode::PointsTooLow);
        }
        if actor.item_busy {
            return Err(SocialCode::Busy);
        }
        let mut change = group.change();
        let args = [
            self.counter_view(&actor.rule_view, counter.read(actor.state)),
            rule_clan(
                &change.clan,
                group.member_count(),
                self.0.settings.member_max(change.clan.tier),
            ),
            script_amount(amount),
        ];
        let (take, add) = if let Some(output) = self.0.rules.call_override("clan_donation", &args) {
            let number = |field| {
                output
                    .field(field)
                    .and_then(|n| n.as_int())
                    .and_then(|n| u64::try_from(n).ok())
            };
            let take = number("take")
                .filter(|take| *take <= amount)
                .ok_or(SocialCode::Other)?;
            (take, number("add").ok_or(SocialCode::Other)?)
        } else {
            (amount, amount)
        };
        let after = counter.debit(counter.read(actor.state), take)?;
        change.clan.points = change.clan.points.checked_add(add).ok_or(SocialCode::Limit)?;
        let mut member = member.clone();
        member.donated = member.donated.checked_add(take).ok_or(SocialCode::Limit)?;
        change.upsert.push(member);
        self.regrade(&mut change.clan, group.member_count(), &self.0.rules, true);
        state.start_interval(id, RequestInterval::Donate, now);
        let mut plan = Planned::update(
            Some(id),
            change.clone(),
            ChangeReply::PlayerPoints {
                counter: u64::try_from(after).unwrap_or_default(),
                donated: Some(add),
            },
        );
        plan.request = store::Request::Donate {
            counter: counter.write(id, actor.state, after, || actor.pending()),
            change,
        };
        Ok(plan)
    }

    fn counter_view(&self, view: &ScriptValue, counter: i64) -> ScriptValue {
        let ScriptValue::View(view) = view else {
            return view.clone();
        };
        let Some(name) = self.0.settings.points_counter.as_deref() else {
            return ScriptValue::View(view.clone());
        };
        let counter =
            ScriptValue::Int(counter.clamp(-cs_script::MAX_SAFE_INTEGER, cs_script::MAX_SAFE_INTEGER));
        let fields = view
            .fields()
            .map(|(name, value)| (name, value.clone()))
            .filter(|(name, _)| !matches!(*name, "counters" | "points"))
            .chain([
                ("counters", ScriptValue::map([(name, counter.clone())])),
                ("points", counter),
            ]);
        ScriptValue::View(cs_script::View::new(fields))
    }

    /// Whether a leave, removal or (under `clans.refund_on_disband`) disband can refund (CSS-061,
    /// CSS-042): a points counter is set, whichever counter it names, and `clan_leave_refund` is
    /// scripted (its default gives 0).
    pub(super) fn has_refunds(&self) -> bool {
        self.0.settings.points.counter.is_some() && self.0.rules.is_scripted("clan_leave_refund")
    }

    pub(super) fn refunds(&self, plan: &Planned) -> bool {
        plan.allows_refund(&self.0.settings) && self.has_refunds()
    }

    /// Refunds every departing member with `donated` (CSS-061, CSS-042) on `clans.points_counter`, a stat
    /// or national points, in the one transaction that writes the clan change, as donations do. An online
    /// member's counter is reserved in its zone and updated when the write commits; an offline member's is
    /// written to its saved character while its world entry is held, so it has the refund at its next entry.
    /// The clan loses the refund (not below 0) while the member's counter is clamped (national points at
    /// `points.max`, WAR-042; a stat at what it holds), so a refund past the cap loses the excess.
    pub(super) async fn finish_refunds(&self, simulation: Arc<crate::zone::Simulation>, mut plan: Planned) {
        let mut online = Vec::new();
        let mut offline = Vec::new();
        let mut entries = Vec::new();
        let mut reserved = Vec::new();
        let outcome = async {
            let Some(counter) = self.0.settings.points.counter else {
                return Err(SocialCode::Other);
            };
            let Some(mut change) = plan.change().cloned() else {
                return Err(SocialCode::Other);
            };
            let world = self.0.world;
            let (clan, donated, remaining) = {
                let state = self.0.lock();
                let group = state.clans.get(&change.clan.id).ok_or(SocialCode::Other)?;
                let clan = rule_clan(
                    &group.record,
                    group.member_count(),
                    self.0.settings.member_max(group.record.tier),
                );
                let donated = change
                    .remove
                    .iter()
                    .filter_map(|id| {
                        group
                            .members
                            .get(id)
                            .filter(|member| member.donated != 0)
                            .map(|member| (*id, member.donated))
                    })
                    .collect::<Vec<_>>();
                (
                    clan,
                    donated,
                    group.member_count().saturating_sub(change.remove.len() as u16),
                )
            };
            for (id, amount) in donated {
                if let Some(session) = simulation.session_by_character(world, id) {
                    let zone = session
                        .resident_key()
                        .and_then(|zone| simulation.zone_at(world, zone))
                        .ok_or(SocialCode::Busy)?;
                    online.push((id, amount, zone));
                } else {
                    entries.push(simulation.wars.character_entry(id));
                    offline.push((id, amount));
                }
            }
            // Keep offline members out of entry until storage acknowledges the refund.
            let mut offline_guards = Vec::new();
            for entry in &entries {
                offline_guards.push(entry.lock().await);
            }
            let mut counters = Vec::new();
            let mut refund = |id, donated, state: &CharacterState, view: &ScriptValue, live: bool| {
                let before = counter.read(state);
                let args = [
                    self.counter_view(view, before),
                    clan.clone(),
                    script_amount(donated),
                ];
                let amount = self
                    .0
                    .rules
                    .call_override("clan_leave_refund", &args)
                    .and_then(|output| output.field("refund").unwrap_or(output).as_int())
                    .filter(|&amount| amount > 0 && amount as u64 <= donated);
                let amount = amount?;
                let after = counter.credit(before, amount as u64);
                change.clan.points = change.clan.points.saturating_sub(amount as u64);
                // An online member's state is its zone's, in memory (engine#216).
                let write = counter.write(id, state, after, || live.then(|| Box::new(state.clone())));
                let change = write.change;
                counters.push(write);
                Some(change)
            };
            for (id, donated, zone) in online {
                let (state, view) = zone.reserve_counter(id).await?;
                reserved.push((id, zone, refund(id, donated, &state, &view, true)));
            }
            for (id, donated) in offline {
                if simulation.selecting_or_present(world, id) {
                    return Err(SocialCode::Busy);
                }
                let character = simulation
                    .storage
                    .load_character(id)
                    .map_err(|_| SocialCode::Other)?
                    .await
                    .map_err(|error| {
                        tracing::warn!(%error, character = %id, "could not load clan refund recipient");
                        SocialCode::Other
                    })?
                    .filter(|character| character.world == world && character.deleted_at.is_none())
                    .ok_or(SocialCode::Other)?;
                let view = simulation
                    .wars
                    .character_view(&simulation, &character, false)
                    .await
                    .map_err(|_| SocialCode::Other)?;
                refund(id, donated, &character.state, &view, false);
            }
            if change.disband.is_none() {
                self.regrade(&mut change.clan, remaining, &self.0.rules, true);
                if change.clan.alliance != 0
                    && !self.0.settings.feature(change.clan.tier, "alliance")
                    && change.alliances.is_empty()
                {
                    self.add_refund_alliances(&mut plan, &mut change)?;
                }
            }
            plan.set_refunds(counters, change);
            let reply = self
                .0
                .submit(plan.request.clone())
                .map_err(|_| SocialCode::Other)?;
            reply.await.map_err(|error| {
                tracing::warn!(%error, "clan refund write failed");
                SocialCode::Other
            })
        }
        .await;
        let committed = matches!(outcome, Ok(WorldResponse::Clan(store::Response::Changed(_))));
        for (id, zone, counter) in reserved {
            zone.finish_counter(id, counter.filter(|_| committed)).await;
        }
        let (complete, _) = self.finish_outcome(plan, outcome);
        complete.queue_after_tag();
    }

    pub(crate) fn plan_war_share(
        &self,
        id: CharId,
        view: &ScriptValue,
        before: i64,
        standing: &mut WarStanding,
    ) -> Result<Option<Planned>, SocialCode> {
        let Some(Counter::NationalPoints { min, .. }) = self.0.settings.points.counter else {
            return Ok(None);
        };
        // Share the realized increase above the floor, including any cap on the WAR-042 award.
        let gain = u64::try_from(standing.points.saturating_sub(before.max(min))).unwrap_or_default();
        if gain == 0 {
            return Ok(None);
        }
        let mut state = self.0.lock();
        let Some((change, share)) = self.plan_share(
            &state,
            id,
            gain,
            &self.counter_view(
                &crate::war::points::with_standing(view, *standing),
                standing.points,
            ),
        )?
        else {
            return Ok(None);
        };
        let mut plan = Planned::update(None, change, ChangeReply::Donation);
        self.reserve(&mut state, &mut plan)?;
        standing.points -= share as i64;
        Ok(Some(plan))
    }

    pub(super) fn plan_share(
        &self,
        state: &State,
        id: CharId,
        gain: u64,
        view: &ScriptValue,
    ) -> Result<Option<(store::Change, u64)>, SocialCode> {
        let Some(group) = state.group(id).filter(|group| group.record.automatic) else {
            return Ok(None);
        };
        let Some(mut member) = group.members.get(&id).cloned() else {
            return Ok(None);
        };
        let args = [
            view.clone(),
            rule_clan(
                &group.record,
                group.member_count(),
                self.0.settings.member_max(group.record.tier),
            ),
            script_amount(gain),
        ];
        let share = self
            .0
            .rules
            .call_override("clan_auto_share", &args)
            .map(|output| output.field("share").unwrap_or(output))
            .and_then(|result| result.as_int())
            .and_then(|share| u64::try_from(share).ok())
            .filter(|&share| share <= gain)
            .unwrap_or_default();
        if share == 0 {
            return Ok(None);
        }
        let mut change = group.change();
        change.clan.points = change.clan.points.checked_add(share).ok_or(SocialCode::Limit)?;
        member.donated = member.donated.checked_add(share).ok_or(SocialCode::Limit)?;
        change.upsert.push(member);
        self.regrade(&mut change.clan, group.member_count(), &self.0.rules, true);
        Ok(Some((change, share)))
    }

    fn points_permission<'a>(
        &self,
        state: &'a State,
        id: CharId,
        permission: &str,
    ) -> Result<(&'a Group, &'a Member), SocialCode> {
        let group = state.group(id).ok_or(SocialCode::NotInClan)?;
        let member = group.members.get(&id).ok_or(SocialCode::NotInClan)?;
        if !self.0.settings.permits(member.duty, permission) {
            return Err(SocialCode::NoPermission);
        }
        if !self.0.settings.feature(group.record.tier, permission) {
            return Err(SocialCode::TierTooLow);
        }
        if state.busy_clans.contains(&group.record.id) {
            return Err(SocialCode::Busy);
        }
        Ok((group, member))
    }
}
