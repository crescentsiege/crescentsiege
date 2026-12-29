//! Translating between zone tick timers and saved character state (SKS-090 to SKS-093).

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cs_proto::{
    CooldownEntry, CooldownKey as WireKey, Cooldowns, ServerMessage, SkillPointsReason, StatusUpdate,
};
use cs_storage::{Cooldown, CooldownKey, SkillTimers, StatusTime};

use crate::data::skills::{SkillTables, StatusPersist, StatusState};
use crate::world::Stats;

use super::statuses::{LiveStatus, StatusPayload};

#[derive(Clone, Copy)]
pub(in crate::zone) struct Clock {
    pub tick: u64,
    pub hz: u16,
    pub utc_millis: i64,
}

impl Clock {
    pub(in crate::zone) fn sample(tick: u64, hz: u16) -> Self {
        let utc_millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|time| i64::try_from(time.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or_default();
        Self { tick, hz, utc_millis }
    }

    fn remaining(self, end: i64) -> u32 {
        let millis = end.saturating_sub(self.utc_millis).max(0) as u64;
        self.ticks_for(millis)
    }

    fn ticks_for(self, millis: u64) -> u32 {
        let ticks = millis.saturating_mul(self.hz()).div_ceil(1_000);
        u32::try_from(ticks).unwrap_or(u32::MAX)
    }

    fn hz(self) -> u64 {
        u64::from(self.hz.max(1))
    }

    fn end(self, ticks: u64) -> i64 {
        let millis = ticks.saturating_mul(1_000).div_ceil(self.hz());
        self.utc_millis
            .saturating_add(i64::try_from(millis).unwrap_or(i64::MAX))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct StatusDuration {
    pub(super) ticks: u64,
    // Keep the fraction added on restore so saving again preserves the original duration.
    rounding_thousandths: u16,
}

impl StatusDuration {
    pub(super) fn from_ticks(ticks: u64) -> Self {
        Self {
            ticks,
            rounding_thousandths: 0,
        }
    }

    fn from_millis(millis: u64, clock: Clock) -> Self {
        let scaled = millis.saturating_mul(clock.hz());
        let remainder = scaled % 1_000;
        Self {
            ticks: scaled.div_ceil(1_000),
            rounding_thousandths: ((1_000 - remainder) % 1_000) as u16,
        }
    }

    fn millis(self, clock: Clock) -> u64 {
        self.ticks
            .saturating_mul(1_000)
            .saturating_sub(u64::from(self.rounding_thousandths))
            .div_ceil(clock.hz())
    }
}

#[derive(Clone, Copy)]
struct LiveCooldown {
    remaining: u32,
    total: f32,
    owner: Option<u32>,
}

impl LiveCooldown {
    fn entry(self, key: CooldownKey, hz: u16) -> CooldownEntry {
        let (key, id) = match key {
            CooldownKey::Skill(id) => (WireKey::Skill, id),
            CooldownKey::Group(id) => (WireKey::Group, id.into()),
        };
        CooldownEntry {
            key,
            id,
            remaining: super::seconds(self.remaining.into(), hz).min(86_400.0),
            total: self.total,
        }
    }
}

/// A zone owns these timers. Durations are measured from `tick`; during transfer
/// the remaining durations travel in memory while SQLite gets the logout snapshot.
pub(in crate::zone) struct LiveTimers {
    tick: u64,
    pub(super) statuses: Vec<LiveStatus>,
    cooldowns: BTreeMap<CooldownKey, LiveCooldown>,
    global: Option<(u32, u32)>,
}

impl std::fmt::Debug for LiveTimers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveTimers")
            .field("tick", &self.tick)
            .field("statuses", &self.statuses.len())
            .field("cooldowns", &self.cooldowns.len())
            .finish_non_exhaustive()
    }
}

impl LiveTimers {
    pub(in crate::zone) fn new(tick: u64) -> Self {
        Self {
            tick,
            statuses: Vec::new(),
            cooldowns: BTreeMap::new(),
            global: None,
        }
    }

    pub(in crate::zone) fn restore(
        saved: &SkillTimers,
        tables: &SkillTables,
        clock: Clock,
        cooldowns_persist: bool,
    ) -> Self {
        let statuses = saved
            .statuses
            .iter()
            .filter_map(|status| {
                let policy = tables.status(status.status)?.persist;
                if policy == StatusPersist::None {
                    return None;
                }
                let payload = StatusPayload::read(&status.mods);
                let time = match status.time {
                    StatusTime::Untimed => None,
                    StatusTime::RemainingMillis(millis) => Some(StatusDuration::from_millis(
                        payload
                            .as_ref()
                            .and_then(|payload| payload.online_remaining_ms)
                            .unwrap_or(millis),
                        clock,
                    )),
                    StatusTime::EndUtc(end) => {
                        let millis = end.saturating_sub(clock.utc_millis).max(0) as u64;
                        Some(StatusDuration::from_ticks(
                            millis.saturating_mul(clock.hz()).div_ceil(1_000),
                        ))
                    }
                };
                time.is_none_or(|duration| duration.ticks != 0).then(|| {
                    LiveStatus::restore(
                        status.with_time(time),
                        clock.hz,
                        matches!(status.time, StatusTime::EndUtc(_)),
                        payload,
                    )
                })
            })
            .collect();
        let cooldowns = if cooldowns_persist {
            let mut remaining: BTreeMap<_, _> = saved
                .cooldowns
                .iter()
                .filter_map(|cooldown| {
                    let remaining = clock.remaining(cooldown.end_utc);
                    let remaining = remaining.min(86_400 * u32::from(clock.hz));
                    (remaining != 0).then_some((
                        cooldown.key,
                        LiveCooldown {
                            remaining,
                            total: super::seconds(remaining.into(), clock.hz).min(86_400.0),
                            owner: None,
                        },
                    ))
                })
                .collect();
            if remaining.len() > 256 {
                let mut by_duration: Vec<_> = remaining.into_iter().collect();
                by_duration
                    .sort_unstable_by_key(|&(key, cooldown)| (std::cmp::Reverse(cooldown.remaining), key));
                remaining = by_duration.into_iter().take(256).collect();
            }
            remaining
        } else {
            BTreeMap::new()
        };
        Self {
            tick: clock.tick,
            statuses,
            cooldowns,
            global: None,
        }
    }

    pub(in crate::zone) fn saved(
        &self,
        tables: &SkillTables,
        clock: Clock,
        cooldowns_persist: bool,
    ) -> SkillTimers {
        let statuses = self
            .statuses
            .iter()
            .filter_map(|status| {
                let mut long_remaining_ms = None;
                let time = match (tables.status(status.saved.status)?.persist, status.saved.time) {
                    (StatusPersist::None, _) => return None,
                    (StatusPersist::Real, Some(duration)) => StatusTime::EndUtc(clock.end(duration.ticks)),
                    (StatusPersist::Online, Some(duration)) => {
                        let millis = duration.millis(clock);
                        if millis > StatusTime::MAX_REMAINING_MS {
                            long_remaining_ms = Some(millis);
                        }
                        StatusTime::RemainingMillis(millis.min(StatusTime::MAX_REMAINING_MS))
                    }
                    (_, None) => StatusTime::Untimed,
                };
                let mut saved = status.saved.with_time(time);
                saved.mods = status.encode_payload(long_remaining_ms);
                Some(saved)
            })
            .collect();
        let cooldowns = if cooldowns_persist {
            self.cooldowns
                .iter()
                .map(|(&key, cooldown)| Cooldown {
                    key,
                    end_utc: clock.end(cooldown.remaining.into()),
                })
                .collect()
        } else {
            Vec::new()
        };
        SkillTimers { statuses, cooldowns }
    }

    pub(in crate::zone) fn detach_cooldowns(&mut self, tick: u64) -> Option<Self> {
        self.advance(tick);
        let cooldowns = std::mem::take(&mut self.cooldowns);
        let global = self.global.take();
        (!cooldowns.is_empty() || global.is_some()).then_some(Self {
            tick: 0,
            statuses: Vec::new(),
            cooldowns,
            global,
        })
    }

    pub(in crate::zone) fn has_cooldowns(&self) -> bool {
        !self.cooldowns.is_empty()
    }

    pub(in crate::zone) fn advance(&mut self, tick: u64) -> bool {
        let elapsed = tick.saturating_sub(self.tick);
        self.tick = tick;
        if elapsed == 0 {
            return false;
        }
        let cooldown_elapsed = u32::try_from(elapsed).unwrap_or(u32::MAX);
        self.global = self.global.and_then(|(skill, ticks)| {
            let remaining = ticks.saturating_sub(cooldown_elapsed);
            (remaining > 0).then_some((skill, remaining))
        });
        if self.statuses.is_empty() && self.cooldowns.is_empty() {
            return false;
        }
        for status in &mut self.statuses {
            if let Some(duration) = &mut status.saved.time {
                duration.ticks = duration.ticks.saturating_sub(elapsed);
            }
        }
        self.cooldowns.retain(|_, cooldown| {
            cooldown.remaining = cooldown.remaining.saturating_sub(cooldown_elapsed);
            cooldown.remaining != 0
        });
        true
    }

    pub(in crate::zone) fn is_empty(&self) -> bool {
        self.statuses.is_empty()
    }

    /// Drops every status, whatever its `ends_on`; cooldowns stay. An NPC's statuses end at its
    /// respawn (SKS-084), before it is shown again, so nothing is sent for them.
    pub(in crate::zone) fn clear_statuses(&mut self) {
        self.statuses.clear();
    }

    pub(in crate::zone) fn limit_statuses(&mut self, settings: &super::Settings) {
        let mut statuses = 0;
        let mut ongoing = 0;
        self.statuses.retain(|status| {
            if statuses == settings.statuses_max
                || (status.schedule.is_some() && ongoing == settings.over_time_max)
            {
                return false;
            }
            statuses += 1;
            ongoing += usize::from(status.schedule.is_some());
            true
        });
    }

    pub(in crate::zone) fn identify(&mut self, population: &super::super::Population) {
        self.statuses.retain_mut(|status| {
            if status.id != 0 {
                return true;
            }
            let Some(id) = population.allocate_status() else {
                return false;
            };
            status.id = id;
            true
        });
    }

    pub(in crate::zone) fn rebase(&mut self, tick: u64) {
        self.tick = tick;
        for cooldown in self.cooldowns.values_mut() {
            cooldown.owner = None;
        }
    }

    pub(super) fn has_state(
        &self,
        tables: &SkillTables,
        state: StatusState,
        requires_npc_effect: bool,
    ) -> bool {
        self.statuses.iter().any(|status| {
            tables
                .status(status.saved.status)
                .is_some_and(|row| (!requires_npc_effect || row.npc_effect) && row.states.contains(state))
        })
    }

    pub(super) fn start_global(&mut self, skill: u32, ticks: u32) {
        self.global = (ticks > 0).then_some((skill, ticks));
    }

    pub(super) fn global_remaining(&self, skill: u32) -> u32 {
        self.global
            .filter(|&(last, _)| last != skill)
            .map_or(0, |(_, ticks)| ticks)
    }

    pub(super) fn cooldown_remaining(&self, key: CooldownKey) -> u32 {
        self.cooldowns.get(&key).map_or(0, |cooldown| cooldown.remaining)
    }

    /// Starts the cooldown `key` of `total` seconds for `cast`, fired `offset` into the current
    /// tick: it ends on the first boundary at or after the fire's own moment + `total` (SKS-037,
    /// SKS-034, Q-2534).
    pub(super) fn start_cooldown(
        &mut self,
        key: CooldownKey,
        total: f32,
        cast: u32,
        offset: Duration,
        clock: Clock,
    ) -> bool {
        let remaining =
            u32::try_from(super::ticks_from(offset, f64::from(total), clock.hz)).unwrap_or(u32::MAX);
        if remaining == 0 {
            self.cooldowns.remove(&key);
            return true;
        }
        self.cooldowns.insert(
            key,
            LiveCooldown {
                remaining,
                total,
                owner: Some(cast),
            },
        );
        if self.cooldowns.len() > 256
            && let Some((&shortest, _)) = self.cooldowns.iter().min_by_key(|(_, value)| value.remaining)
        {
            self.cooldowns.remove(&shortest);
            return shortest != key;
        }
        true
    }

    pub(super) fn reset_cooldown(&mut self, key: CooldownKey, cast: u32) -> Option<CooldownEntry> {
        if self.cooldowns.get(&key)?.owner != Some(cast) {
            return None;
        }
        let cooldown = self.cooldowns.remove(&key)?;
        let mut entry = cooldown.entry(key, 1);
        entry.remaining = 0.0;
        Some(entry)
    }

    fn clear_cooldowns(&mut self) {
        self.cooldowns.clear();
        self.global = None;
    }

    pub(in crate::zone) fn full_cooldowns(&self, hz: u16) -> Cooldowns {
        Cooldowns {
            full: true,
            entries: self
                .cooldowns
                .iter()
                .map(|(&key, &value)| value.entry(key, hz))
                .collect(),
        }
    }
}

impl super::super::Zone {
    pub(in crate::zone) fn gm_clear_cooldowns(&mut self, target: cs_proto::EntityId) {
        if let Some(player) = self.residents.get_mut(&target) {
            player.skill_timers.clear_cooldowns();
            player.publish_skill_timers(
                &self.simulation.data.skills,
                Clock::sample(self.tick, self.hz),
                self.simulation.skill_cooldowns_persist,
            );
            player.output.send(
                cs_proto::Role::World,
                ServerMessage::Cooldowns(player.skill_timers.full_cooldowns(self.hz)),
            );
        }
    }
}

impl super::super::Resident {
    pub(in crate::zone) fn update_saved_skill_timers(
        &mut self,
        tables: &SkillTables,
        clock: Clock,
        cooldowns_persist: bool,
    ) {
        self.character.state.skill_timers = self.skill_timers.saved(tables, clock, cooldowns_persist);
    }

    pub(in crate::zone) fn publish_skill_timers(
        &mut self,
        tables: &SkillTables,
        clock: Clock,
        cooldowns_persist: bool,
    ) {
        self.update_saved_skill_timers(tables, clock, cooldowns_persist);
        self.snapshot.send_if_modified(|state| {
            let timers = &self.character.state.skill_timers;
            if state.skill_timers == *timers {
                return false;
            }
            state.skill_timers.clone_from(timers);
            true
        });
    }
}

pub(in crate::zone) fn send_skill_state_on_entry(
    character: &cs_storage::Character,
    stats: &Stats,
    tables: &SkillTables,
    timers: &LiveTimers,
    hz: u16,
    mut send: impl FnMut(ServerMessage) -> bool,
) -> bool {
    let statuses = timers.full_statuses(tables, hz);
    let sent_statuses = if statuses.set.len() <= 64 {
        send(ServerMessage::StatusUpdate(statuses))
    } else {
        statuses.set.chunks(64).enumerate().all(|(index, set)| {
            send(ServerMessage::StatusUpdate(StatusUpdate {
                full: index == 0,
                set: set.to_vec(),
                removed: Vec::new(),
            }))
        })
    };
    sent_statuses
        && send(ServerMessage::Cooldowns(timers.full_cooldowns(hz)))
        && send(super::requests::skill_points_message(
            character,
            stats,
            tables,
            SkillPointsReason::Enter,
        ))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]

    use super::*;
    use crate::data::skills::{StatusEnd, test_table};
    use cs_storage::StatusInstance;

    fn tables() -> SkillTables {
        let statuses = test_table(
            "statuses",
            "
[[row]]
id=1
key='transient'
ends_on=[]

[[row]]
id=2
key='paused'
persist='online'
ends_on=['death']

[[row]]
id=3
key='wall_clock'
persist='real'
ends_on=['zone_change']

[[row]]
id=4
key='untimed'
persist='real'
ends_on=[]
",
        );
        let mut problems = Vec::new();
        let tables = SkillTables::load(&BTreeMap::from([("statuses".into(), statuses)]), &mut problems);
        assert!(problems.is_empty(), "{problems:?}");
        tables
    }

    fn instance<T>(status: u16, time: T) -> StatusInstance<T> {
        StatusInstance {
            status,
            skill: Some(9),
            item: None,
            beneficial: true,
            time,
            mods: vec![1, 2],
            form: None,
            source_name: None,
            extended: false,
        }
    }

    fn live(status: u16, time: Option<StatusDuration>) -> LiveStatus {
        LiveStatus::restore(instance(status, time), 20, false, None)
    }

    fn expire(timers: &mut LiveTimers, tick: u64) -> bool {
        let changed = timers.advance(tick);
        timers
            .statuses
            .retain(|status| status.saved.time.is_none_or(|time| time.ticks != 0));
        changed
    }

    fn end_on(timers: &mut LiveTimers, tables: &SkillTables, event: StatusEnd) {
        timers.statuses.retain(|status| {
            !tables
                .status(status.saved.status)
                .unwrap()
                .ends_on
                .contains(event)
        });
    }

    fn clock(tick: u64, utc_millis: i64) -> Clock {
        Clock {
            tick,
            hz: 20,
            utc_millis,
        }
    }

    #[test]
    fn sks_130_cooldowns_evict_the_shortest_remaining() {
        let mut timers = LiveTimers::new(0);
        for id in 1..=256 {
            assert!(timers.start_cooldown(
                CooldownKey::Skill(id),
                id as f32,
                id,
                Duration::ZERO,
                clock(0, 0)
            ));
        }
        assert!(timers.start_cooldown(CooldownKey::Group(1), 300.0, 257, Duration::ZERO, clock(0, 0)));
        assert!(!timers.start_cooldown(CooldownKey::Skill(258), 0.5, 258, Duration::ZERO, clock(0, 0)));
        assert_eq!(timers.full_cooldowns(20).entries.len(), 256);
        assert_eq!(timers.cooldown_remaining(CooldownKey::Skill(1)), 0);
        assert!(timers.cooldown_remaining(CooldownKey::Group(1)) > 0);
    }

    #[test]
    fn t_sks_11_zone_change_and_death_preserve_the_remaining_timers() {
        let tables = tables();
        let mut active = LiveTimers {
            tick: 10,
            global: None,
            statuses: vec![
                live(1, Some(StatusDuration::from_ticks(20))),
                live(2, Some(StatusDuration::from_ticks(10))),
                live(3, Some(StatusDuration::from_ticks(10))),
                live(4, None),
            ],
            cooldowns: [(
                CooldownKey::Skill(9),
                LiveCooldown {
                    remaining: 12,
                    total: 0.6,
                    owner: None,
                },
            )]
            .into(),
        };
        assert!(expire(&mut active, 13));
        end_on(&mut active, &tables, StatusEnd::ZoneChange);
        active.rebase(17_000);
        assert_eq!(
            active
                .statuses
                .iter()
                .map(|status| status.saved.status)
                .collect::<Vec<_>>(),
            [1, 2, 4]
        );
        assert_eq!(
            active.statuses[0].saved.time,
            Some(StatusDuration::from_ticks(17))
        );
        assert_eq!(active.cooldown_remaining(CooldownKey::Skill(9)), 9);
        end_on(&mut active, &tables, StatusEnd::Death);
        assert_eq!(
            active
                .statuses
                .iter()
                .map(|status| status.saved.status)
                .collect::<Vec<_>>(),
            [1, 4]
        );
        assert_eq!(active.cooldown_remaining(CooldownKey::Skill(9)), 9);
        expire(&mut active, 17_017);
        assert_eq!(
            active
                .statuses
                .iter()
                .map(|status| &status.saved)
                .collect::<Vec<_>>(),
            [&instance(4, None)]
        );
        assert!(active.cooldowns.is_empty());
    }

    #[test]
    fn t_sks_11_logout_and_login_with_online_and_real_statuses() {
        let tables = tables();
        let cooldown_key = CooldownKey::Group(2);
        let active = LiveTimers {
            tick: 7,
            global: None,
            statuses: vec![
                live(1, None),
                live(2, Some(StatusDuration::from_ticks(8))),
                live(3, Some(StatusDuration::from_ticks(5))),
                live(4, None),
            ],
            cooldowns: [(
                cooldown_key,
                LiveCooldown {
                    remaining: 6,
                    total: 0.3,
                    owner: None,
                },
            )]
            .into(),
        };
        let saved = active.saved(&tables, clock(7, 1_000), true);
        assert_eq!(
            saved.statuses,
            [
                instance(2, StatusTime::RemainingMillis(400)),
                instance(3, StatusTime::EndUtc(1_250)),
                instance(4, StatusTime::Untimed),
            ]
        );
        assert_eq!(
            saved.cooldowns,
            [Cooldown {
                key: cooldown_key,
                end_utc: 1_300
            }]
        );
        assert!(active.saved(&tables, clock(7, 1_000), false).cooldowns.is_empty());
        let partial = LiveTimers::restore(&saved, &tables, clock(12, 1_149), true);
        assert_eq!(
            partial.statuses[1].saved.time,
            Some(StatusDuration::from_ticks(3))
        );
        assert_eq!(partial.cooldown_remaining(cooldown_key), 4);
        let exact_end = LiveTimers::restore(&saved, &tables, clock(15, 1_250), true);
        assert_eq!(exact_end.statuses.len(), 2);
        assert_eq!(exact_end.cooldown_remaining(cooldown_key), 1);
        let late = LiveTimers::restore(&saved, &tables, clock(33, 2_000), true);
        assert_eq!(
            late.statuses
                .iter()
                .map(|status| &status.saved)
                .collect::<Vec<_>>(),
            [
                &instance(2, Some(StatusDuration::from_ticks(8))),
                &instance(4, None)
            ]
        );
        assert!(late.cooldowns.is_empty());
        assert!(
            LiveTimers::restore(&saved, &tables, clock(12, 1_149), false)
                .cooldowns
                .is_empty()
        );
    }

    #[test]
    fn t_sks_11_online_status_keeps_its_duration_when_tick_rate_changes() {
        let tables = tables();
        let save_clock = clock(7, 1_000);
        let active = LiveTimers {
            tick: save_clock.tick,
            global: None,
            statuses: vec![
                live(2, Some(StatusDuration::from_ticks(8))),
                live(2, Some(StatusDuration::from_ticks(7))),
            ],
            cooldowns: BTreeMap::new(),
        };
        let saved = active.saved(&tables, save_clock, true);
        assert_eq!(
            saved.statuses,
            [
                instance(2, StatusTime::RemainingMillis(400)),
                instance(2, StatusTime::RemainingMillis(350)),
            ]
        );

        let load_clock = Clock {
            hz: 30,
            ..clock(100, 50_000)
        };
        let mut restored = LiveTimers::restore(&saved, &tables, load_clock, true);
        assert_eq!(restored.saved(&tables, load_clock, true), saved);

        // 350 ms spans 10.5 ticks at 30 Hz and expires on the eleventh tick.
        expire(&mut restored, 110);
        assert_eq!(restored.statuses.len(), 2);
        expire(&mut restored, 111);
        assert_eq!(restored.statuses.len(), 1);
        // 400 ms spans exactly twelve ticks at 30 Hz.
        expire(&mut restored, 112);
        assert!(restored.statuses.is_empty());
    }
}
