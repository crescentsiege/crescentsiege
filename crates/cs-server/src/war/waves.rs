//! Instance-owned wave clocks, spawn budgets, and acknowledged removals (BLS-030 to BLS-040).

use cs_proto::{EntityId, WkcCode};
use cs_storage::{WarInstance, WarPhase, WarProgress, WorldId, ZoneId};

use super::{Context, Definition, Error, Wars, Wave, World, victory::Victory};

pub(super) struct Budget {
    alive_max: u16,
    per_tick: u16,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            alive_max: 1_024,
            per_tick: 64,
        }
    }
}

impl Budget {
    fn available(&self, live: u16) -> u16 {
        self.alive_max.saturating_sub(live).min(self.per_tick)
    }

    pub fn load(profile: &cs_profile::Profile) -> Self {
        let defaults = Self::default();
        let read = |key| profile.int(key).and_then(|value| u16::try_from(value).ok());
        Self {
            alive_max: read("war.waves_alive_max").unwrap_or(defaults.alive_max),
            per_tick: read("war.waves_per_tick").unwrap_or(defaults.per_tick),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Removal {
    zone: ZoneId,
    entity: EntityId,
    at: i64,
}

pub(super) fn lose_copies(progress: &mut WarProgress, count: u16) {
    progress.waves_live -= count;
    progress.waves_clear_eligible = false;
    progress.waves_eligibility_lost = true;
}

impl Wars {
    pub(crate) fn wave_help(&self, level: u8) -> Option<&'static str> {
        (level >= 2 && !self.data.definitions.is_empty()).then_some("war waves")
    }

    fn waves(&self, war: u16) -> &[Wave] {
        self.data.waves.get(&war).map_or(&[], Vec::as_slice)
    }

    pub(super) async fn start_waves(
        &self,
        ctx: &Context<'_>,
        world: &World,
        war: &Definition,
        at: i64,
    ) -> Result<WkcCode, Error> {
        let Some(mut row) = world.state().active(war.id).cloned() else {
            return Ok(WkcCode::NotOpen);
        };
        if row.scheduled_end.is_some_and(|end| at >= end) {
            return Ok(WkcCode::NotOpen);
        }
        if row.progress.waves_started.is_some() {
            return Ok(WkcCode::Already);
        }
        self.begin_waves(ctx, world, war, &mut row, at).await?;
        Ok(WkcCode::Ok)
    }

    async fn begin_waves(
        &self,
        ctx: &Context<'_>,
        world: &World,
        war: &Definition,
        row: &mut WarInstance,
        at: i64,
    ) -> Result<(), Error> {
        row.progress.waves_started = Some(at);
        row.progress.waves_clear_eligible = !row.progress.waves_eligibility_lost;
        row.progress.wave_remaining = self.waves(war.id).first().map_or(0, |wave| wave.count);
        self.checkpoint_waves(ctx, world, row).await?;
        self.wave_notice(ctx, war, "waves", &[]);
        Ok(())
    }

    pub(super) async fn spawn_due_waves(
        &self,
        ctx: &Context<'_>,
        world: &World,
        war: &Definition,
        time: i64,
    ) -> Result<(), Error> {
        let snapshot = world.state().active(war.id).and_then(|row| {
            let started = row.progress.waves_started.or_else(|| war.waves_due(row.opened))?;
            (started <= time).then(|| (row.clone(), started))
        });
        let Some((mut row, started)) = snapshot else {
            return Ok(());
        };
        let war = self.active_definition(war, &row);
        if row.progress.waves_started.is_none() {
            self.begin_waves(ctx, world, war, &mut row, started).await?;
        }
        let elapsed = time.saturating_sub(started);
        let waves = self.waves(war.id);
        let budget = &self.data.wave_budget;
        let mut left = budget.available(row.progress.waves_live);
        while let Some(wave) = waves
            .get(row.progress.wave_next_row)
            .filter(|wave| i64::from(wave.at) <= elapsed)
        {
            let count = left.min(row.progress.wave_remaining);
            if count == 0 {
                break;
            }
            let Some(zone_id) = wave.zone.or_else(|| war.zones.first().copied()) else {
                break;
            };
            let Some(zone) = ctx
                .simulation
                .zone(ctx.world, zone_id)
                .filter(|zone| zone.available())
            else {
                break;
            };
            let ids = match zone.prepare_wave_spawn(wave.template, count).await {
                Ok(ids) => ids,
                Err(error) => {
                    tracing::warn!(world = ctx.world, war = war.id, row = wave.id, %error, "wave spawn preparation failed");
                    break;
                }
            };
            let stage_changed = record_spawn(wave, waves, &mut row.progress, count);
            self.checkpoint_waves(ctx, world, &row).await?;
            *world
                .state()
                .wave_zones
                .entry(war.id)
                .or_default()
                .entry(zone_id)
                .or_default() += count;
            if let Err(error) = zone.spawn_wave(war.id, *wave, ids).await {
                // The zone may have exited after the checkpoint. Its owned copies are
                // reconciled before the next tick can spawn or clear.
                tracing::warn!(world = ctx.world, war = war.id, row = wave.id, %error, "wave spawn publication failed");
                break;
            }
            if stage_changed {
                self.wave_notice(ctx, war, "stage", &[wave.stage.to_string()]);
            }
            left -= count;
        }

        let deferred = deferred_copies(waves, &row.progress, elapsed);
        if deferred != 0 {
            tracing::debug!(
                world = ctx.world,
                war = war.id,
                copies = deferred,
                "wave spawn copies deferred"
            );
        }
        Ok(())
    }

    // Zone actors enqueue removals without taking the world actor lock. The world
    // actor can be waiting for another command on the same zone.
    pub(crate) fn queue_wave_removal(&self, world: WorldId, war: u16, zone: ZoneId, entity: EntityId) {
        if let Some(world) = self.worlds.get(&world) {
            let mut state = world.state();
            if state
                .wave_zones
                .get(&war)
                .is_some_and(|zones| zones.contains_key(&zone))
            {
                state.wave_removals.entry(war).or_default().push_back(Removal {
                    zone,
                    entity,
                    at: self.wall_time(),
                });
            }
        }
    }

    pub(super) async fn apply_wave_removals(
        &self,
        ctx: &Context<'_>,
        world: &World,
        war: &Definition,
    ) -> Result<(), Error> {
        let lost: Vec<_> = world
            .state()
            .wave_zones
            .get(&war.id)
            .into_iter()
            .flatten()
            .filter(|&(&zone, _)| {
                !ctx.simulation
                    .zone(ctx.world, zone)
                    .is_some_and(|zone| zone.available())
            })
            .map(|(&zone, &count)| (zone, count))
            .collect();
        if !lost.is_empty() {
            let mut row = world
                .state()
                .instance(war.id)
                .cloned()
                .ok_or(Error::WaveInstance(war.id))?;
            lose_copies(&mut row.progress, lost.iter().map(|(_, count)| count).sum());
            self.checkpoint_waves(ctx, world, &row).await?;
            let mut state = world.state();
            for (zone, _) in lost {
                if let Some(zones) = state.wave_zones.get_mut(&war.id) {
                    zones.remove(&zone);
                }
                if let Some(removals) = state.wave_removals.get_mut(&war.id) {
                    removals.retain(|removal| removal.zone != zone);
                }
            }
        }
        loop {
            let snapshot = {
                let state = world.state();
                state
                    .wave_removals
                    .get(&war.id)
                    .and_then(|removals| Some((*removals.front()?, state.instance(war.id)?.clone())))
            };
            let Some((removal, mut row)) = snapshot else {
                return Ok(());
            };
            let war = self.active_definition(war, &row);
            row.progress.waves_live -= 1;
            let cleared = can_clear(war, self.waves(war.id), &row, removal.at);
            row.progress.cleared |= cleared;
            self.checkpoint_waves(ctx, world, &row).await?;
            {
                let mut state = world.state();
                state.wave_removals.entry(war.id).or_default().pop_front();
                if let Some(zones) = state.wave_zones.get_mut(&war.id)
                    && let Some(count) = zones.get_mut(&removal.zone)
                {
                    *count -= 1;
                    if *count == 0 {
                        zones.remove(&removal.zone);
                    }
                }
            }
            if let Some(zone) = ctx.simulation.zone(ctx.world, removal.zone)
                && let Err(error) = zone.finish_wave_removal(removal.entity).await
            {
                tracing::warn!(world = ctx.world, war = war.id, entity = removal.entity, %error, "wave removal publication failed");
            }
            if cleared {
                self.wave_notice(ctx, war, "cleared", &[]);
            }
        }
    }

    pub(super) async fn despawn_waves(
        &self,
        ctx: &Context<'_>,
        world: &World,
        row: &mut WarInstance,
    ) -> Result<(), Error> {
        if row.progress.waves_live == 0 {
            return Ok(());
        }
        row.progress.waves_live = 0;
        self.checkpoint_waves(ctx, world, row).await?;
        let zones = {
            let mut state = world.state();
            state.wave_removals.remove(&row.war);
            state.wave_zones.remove(&row.war).unwrap_or_default()
        };
        for zone_id in zones.into_keys() {
            if let Some(zone) = ctx.simulation.zone(ctx.world, zone_id)
                && let Err(error) = zone.despawn_waves(row.war).await
            {
                tracing::warn!(world = ctx.world, war = row.war, zone = zone_id, %error, "wave despawn publication failed");
            }
        }
        Ok(())
    }

    async fn checkpoint_waves(
        &self,
        ctx: &Context<'_>,
        world: &World,
        row: &WarInstance,
    ) -> Result<(), Error> {
        // Use the latest instance, keeping the closing cursor at its last acknowledged
        // step while wave cleanup is still in progress.
        let mut snapshot = world
            .state()
            .instance(row.war)
            .cloned()
            .ok_or(Error::WaveInstance(row.war))?;
        copy_progress(&row.progress, &mut snapshot.progress);
        self.write_instance(ctx, &snapshot, None).await?;
        // Kills, objectives and presence may change during storage awaits.
        let mut state = world.state();
        let current = state
            .wars
            .instances
            .iter_mut()
            .find(|current| current.war == row.war)
            .ok_or(Error::WaveInstance(row.war))?;
        copy_progress(&snapshot.progress, &mut current.progress);
        Ok(())
    }

    fn wave_notice(&self, ctx: &Context<'_>, war: &Definition, name: &str, args: &[String]) {
        self.notice(ctx, war, name, false, args, |player| {
            player
                .resident_zone()
                .is_some_and(|zone| war.zones.contains(&zone))
        });
    }
}

fn copy_progress(from: &WarProgress, to: &mut WarProgress) {
    to.waves_started = from.waves_started;
    to.wave_next_row = from.wave_next_row;
    to.wave_remaining = from.wave_remaining;
    to.waves_live = from.waves_live;
    to.waves_clear_eligible = from.waves_clear_eligible;
    to.waves_eligibility_lost = from.waves_eligibility_lost;
    to.cleared = from.cleared;
}

fn record_spawn(wave: &Wave, waves: &[Wave], progress: &mut WarProgress, count: u16) -> bool {
    let index = progress.wave_next_row;
    let preceding = index.checked_sub(1).and_then(|previous| waves.get(previous));
    let stage_changed = progress.wave_remaining == wave.count
        && preceding.is_none_or(|previous| previous.stage != wave.stage);
    progress.waves_live += count;
    progress.wave_remaining -= count;
    if progress.wave_remaining == 0 {
        progress.wave_next_row += 1;
        progress.wave_remaining = waves.get(index + 1).map_or(0, |next| next.count);
    }
    stage_changed
}

fn deferred_copies(waves: &[Wave], progress: &WarProgress, elapsed: i64) -> u32 {
    waves
        .iter()
        .enumerate()
        .skip(progress.wave_next_row)
        .take_while(|(_, wave)| i64::from(wave.at) <= elapsed)
        .map(|(index, wave)| {
            u32::from(if index == progress.wave_next_row {
                progress.wave_remaining
            } else {
                wave.count
            })
        })
        .sum()
}

fn can_clear(war: &Definition, waves: &[Wave], row: &WarInstance, at: i64) -> bool {
    let progress = &row.progress;
    row.state == WarPhase::Open
        && row.scheduled_end.is_none_or(|end| at < end)
        && row.winner.is_none()
        && war.victory.contains(&Victory::Cleared)
        && progress.waves_started.is_some()
        && progress.waves_clear_eligible
        && !progress.waves_eligibility_lost
        && !progress.cleared
        && !waves.is_empty()
        && progress.wave_next_row == waves.len()
        && progress.waves_live == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// BLS-050: the server-only wave keys `war.waves_alive_max` (1 – 4,096, 1,024) and `war.waves_per_tick`
    /// (1 – 255, 64) are read from `profile/world/war.toml` (Q-1532) into the spawn budget, values outside their
    /// ranges are refused at load, and the keys are not accepted from the shared war file or the boards file.
    #[test]
    fn bls_050_server_wave_keys_placement_defaults_and_bounds() {
        use crate::world::board::tests::profile;
        const WORLD_WAR: &str = "profile/world/war.toml";
        let budget = |text: &str| Budget::load(&profile(&[(WORLD_WAR, text)]).unwrap());
        let defaults = budget("");
        assert_eq!((defaults.alive_max, defaults.per_tick), (1_024, 64));
        let high = budget("waves_alive_max=4096\nwaves_per_tick=255");
        assert_eq!((high.alive_max, high.per_tick), (4_096, 255));
        let low = budget("waves_alive_max=1\nwaves_per_tick=1");
        assert_eq!((low.alive_max, low.per_tick), (1, 1));
        assert_eq!(low.available(0), 1);
        for bad in [
            "waves_alive_max=0",
            "waves_alive_max=4097",
            "waves_per_tick=0",
            "waves_per_tick=256",
        ] {
            assert!(profile(&[(WORLD_WAR, bad)]).is_err(), "accepted {bad}");
        }
        assert!(profile(&[("profile/boards.toml", "[war]\nwaves_per_tick=12")]).is_err());
        assert!(profile(&[("profile/war.toml", "waves_per_tick=12")]).is_err());
    }

    const WAVES: [Wave; 3] = [
        Wave {
            id: 1,
            at: 0,
            zone: Some(2),
            template: 1,
            count: 5,
            centre: [0.0; 2],
            range: 0.0,
            stage: 1,
        },
        Wave {
            id: 2,
            at: 0,
            zone: Some(2),
            template: 2,
            count: 1,
            centre: [0.0; 2],
            range: 0.0,
            stage: 1,
        },
        Wave {
            id: 3,
            at: 10,
            zone: Some(2),
            template: 3,
            count: 1,
            centre: [0.0; 2],
            range: 0.0,
            stage: 2,
        },
    ];

    #[test]
    fn batches_count_only_due_copies_and_report_a_stage_on_its_first_spawn() {
        let mut progress = WarProgress {
            wave_remaining: 5,
            ..WarProgress::default()
        };
        let budget = Budget {
            alive_max: 3,
            per_tick: 2,
        };
        assert_eq!(budget.available(progress.waves_live), 2);
        assert!(record_spawn(&WAVES[0], &WAVES, &mut progress, 2));
        assert_eq!(deferred_copies(&WAVES, &progress, 0), 4);
        assert_eq!(budget.available(progress.waves_live), 1);
        assert!(!record_spawn(&WAVES[0], &WAVES, &mut progress, 1));
        assert_eq!(budget.available(progress.waves_live), 0);
        assert_eq!((progress.wave_next_row, progress.wave_remaining), (0, 2));
        progress.waves_live = 0;
        assert!(!record_spawn(&WAVES[0], &WAVES, &mut progress, 2));
        assert_eq!((progress.wave_next_row, progress.wave_remaining), (1, 1));
        assert!(!record_spawn(&WAVES[1], &WAVES, &mut progress, 1));
        assert_eq!(deferred_copies(&WAVES, &progress, 9), 0);
        assert_eq!(deferred_copies(&WAVES, &progress, 10), 1);
        assert!(record_spawn(&WAVES[2], &WAVES, &mut progress, 1));
    }

    #[test]
    fn clear_requires_finished_eligible_waves_and_an_open_instance_without_a_winner() {
        let mut war = crate::war::tests::definition();
        war.victory = vec![Victory::Cleared];
        let mut row = crate::war::tests::instance(WarPhase::Open);
        let at = row.opened;
        row.progress.waves_started = Some(at);
        row.progress.waves_clear_eligible = true;
        assert!(!can_clear(&war, &[], &row, at));
        assert!(!can_clear(&war, &WAVES, &row, at));
        row.progress.wave_next_row = WAVES.len();
        row.progress.waves_live = 1;
        assert!(!can_clear(&war, &WAVES, &row, at));
        row.progress.waves_live = 0;
        assert!(can_clear(&war, &WAVES, &row, at));
        assert!(!can_clear(&war, &WAVES, &row, row.scheduled_end.unwrap()));
        row.winner = Some(1);
        assert!(!can_clear(&war, &WAVES, &row, at));
        row.winner = None;
        row.state = WarPhase::Closing;
        assert!(!can_clear(&war, &WAVES, &row, at));
        row.state = WarPhase::Open;
        row.progress.waves_live = 1;
        lose_copies(&mut row.progress, 1);
        assert!(!can_clear(&war, &WAVES, &row, at));
    }
}
