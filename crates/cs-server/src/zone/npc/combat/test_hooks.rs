//! Actor commands used by the headless combat acceptance tests.

use std::{collections::BTreeMap, time::Duration};

use tokio::time::Instant;

use cs_proto::{EntityDespawnReason, EntityId, EntityMove, MoveMode, entity_state_bits::PROTECTED};
use cs_storage::CharId;

use super::super::{State, behaviour, search};
use super::{Action, Zone, death, resolve_strike};
use crate::data::NpcKind;
use crate::zone::{kills::KillCause, rules::StrikeKind};

#[derive(Debug)]
pub enum CombatTestCommand {
    Inspect(EntityId),
    InspectBrain(EntityId),
    SpawnedNpc(u32),
    RuleEntity(EntityId),
    WatchRuleInputs(Vec<String>),
    TakeRuleInputs,
    /// Answers `ItemLog` with the item-log rows of the zone's shop purchases since the last take.
    TakeShopLog,
    /// Answers `ItemLog` with the item-log rows the zone's ground bundles wrote since the last
    /// take (NPC and GM drops, expiries).
    TakeGroundLog,
    GroundPoint([f32; 3]),
    MallTime(i64),
    /// While true the zone leaves its pending event writes pending (their storage replies are
    /// not read), so the characters' event or item writes stay busy; false lets them complete.
    HoldEventWrites(bool),
    /// While true the zone leaves its pending clan writes pending (their storage replies are
    /// not read), so their clans stay busy; false lets them complete (Q-2215).
    HoldClanWrites(bool),
    /// While true the zone leaves its queued moves into event rooms waiting, as though their return-place writes were
    /// slow (Q-2669); false lets them complete.
    HoldRoomEntries(bool),
    /// T-ROM-05: room rewards stop after their commit, before the character in memory changes.
    DropRoomRewardReplies(bool),
    /// Counts placeholder owners as open stalls until the zone holds this many (at most its cap,
    /// MCS-111); answers `Count` with the zone's open stalls.
    FillStalls(usize),
    AdvanceTicks(u64),
    /// Runs this many ticks (at most 10 000) and answers `Phases` with each one's duration and
    /// phases (SRV-010A); the `commands` phase is zero, since a test's requests are not load.
    AdvanceTicksTimed(u64),
    /// Sets the id the zone's next cast starts its search at (cast ids are per zone and wrap,
    /// SKS-030), so a test can reach a wrapped id without four billion casts.
    NextCastId(u32),
    /// The requests the zone handles from now until its next tick arrive this long after the
    /// current tick's boundary on the test clock (Q-2367); each tick sets it back to zero.
    RequestOffset(Duration),
    /// Runs the zone's fire between ticks as its timer would this long after the current tick's
    /// boundary on the test clock (SKS-034, Q-2534): each player main cast due by then fires at
    /// that moment, and each automatic cast due by then starts at it (SKS-039, Q-2553), its
    /// caster's waiting move reports applied first. Manual ticks only (they
    /// have no timer of their own, so their casts otherwise fire on the boundary); `Applied`.
    FireDue(Duration),
    /// Answers `ZoneClock` with the zone's tick and the moment its boundary was due on the zone
    /// clock: with background zone ticks on a paused clock, where a test's moments fall in the
    /// zone's tick periods (SKS-034, Q-2553).
    ZoneClock,
    /// Marks the player's inventory as waiting on an item transfer's write (or clears it), as a
    /// pending clan, rename or trade write does; item edits meanwhile answer `busy`.
    ItemTransferPending {
        entity: EntityId,
        pending: bool,
    },
    /// Runs one tick whose zone clock moved on by this much since the last tick: a stalled tick
    /// (WLD-010, Q-1668). Answers `TickTimes`.
    StallTick(Duration),
    /// Runs one tick that covers this many tick periods, as the run after a lag does (ARCH-082,
    /// Q-2456): the tick counter moves on by that many. Answers `Applied`.
    TickCovering(u64),
    /// Holds the zone's actor for this long on the tokio clock, as a zone that has fallen behind
    /// holds it: nothing it is sent meanwhile is handled (SRV-010A). Answers `Applied` after.
    Block(Duration),
    AdvanceClock {
        elapsed: Duration,
        game: Duration,
    },
    TownReturnDuringTransfer {
        player: EntityId,
        to_zone: cs_storage::ZoneId,
        seq: u16,
    },
    FaintNpc(EntityId),
    SleepNpc(EntityId),
    OrderNpc {
        npc: EntityId,
        target: EntityId,
        leash: f64,
    },
    RecordNpcDamage {
        npc: EntityId,
        striker: EntityId,
    },
    SeedSearchTarget {
        npc: EntityId,
        target: EntityId,
    },
    Strike {
        attacker: EntityId,
        target: EntityId,
    },
    Protect(EntityId, bool),
    SetNpcNation(EntityId, u8),
    DespawnNpc(EntityId),
    /// Sets or clears an NPC's `open` bit (MSG-010), as a stage's `opens` does (ROM-024, ZON-105).
    OpenNpc(EntityId, bool),
    Kill(EntityId),
    /// A basic strike that lands as a hit of exactly `hp` when the strike is allowed at all (ROM-032).
    FixedStrike {
        attacker: EntityId,
        target: EntityId,
        hp: u32,
    },
    /// A kill whose last strike is the player `striker`'s (ROM-025).
    KillBy {
        victim: EntityId,
        striker: EntityId,
    },
    MoveNpc(EntityId, [f32; 3]),
    /// Holds the NPC's AI and starts a `run` step to `to` through the zone's own step path
    /// (`EntityMove`, the drawn point of WLD-080), with this sent speed.
    StepNpc {
        npc: EntityId,
        to: [f32; 3],
        speed: Option<f32>,
    },
    SpawnCopy {
        template: u32,
        at: [f32; 3],
    },
    SpawnCopies {
        template: u32,
        count: u16,
        at: [f32; 3],
    },
    PlayerVitals(EntityId),
    /// Every running cooldown of the player, as of the zone's last tick (SKS-037); answers
    /// `Cooldowns`.
    PlayerCooldowns(EntityId),
    /// Why the player's last due auto-attack swing did not happen (WLD-080: `attack_centre_limit`,
    /// `out_of_reach`, ...), until one does; answers `SwingPause`.
    SwingPause(EntityId),
    StatusLayers(EntityId),
    ItemRestrictions {
        entity: EntityId,
        locked: Option<cs_storage::ItemPlace>,
    },
    NpcStrike {
        attacker: EntityId,
        target: EntityId,
        skill: Option<u32>,
    },
    /// Summons a guard of the companion kind for the player through the zone's own guard path
    /// (FMS-110, no duration) and places it at `at`; answers `Spawned` with the guard.
    SummonGuard {
        owner: EntityId,
        kind: u16,
        at: [f32; 3],
    },
}

#[derive(Debug)]
pub enum CombatTestReply {
    Applied,
    ZoneClock {
        tick: u64,
        boundary: Instant,
    },
    Count(usize),
    ClockAdvanced(i64),
    RuleEntity(cs_script::Value),
    RuleInputs(BTreeMap<String, Vec<Vec<cs_script::Value>>>),
    ItemLog(Vec<cs_storage::ItemLogEntry>),
    Spawned(EntityId),
    SpawnedMany(Vec<EntityId>),
    NpcSpawn {
        id: EntityId,
        kind: NpcKind,
        nation: u8,
        position: [f32; 3],
    },
    GroundPoint([f32; 3]),
    StatusLayers(Vec<u8>),
    SwingPause(Option<&'static str>),
    Cooldowns(cs_proto::Cooldowns),
    PlayerVitals {
        hp: u32,
        mp: u32,
        state: u32,
    },
    TickTimes {
        worst: Duration,
        mean: Duration,
    },
    Phases(Vec<(Duration, crate::zone::simulation::TickPhases)>),
    Brain {
        position: [f32; 3],
        state: &'static str,
        target: Option<EntityId>,
        returning: bool,
        last_action: u64,
        delay: u64,
    },
    Player {
        selected: Option<EntityId>,
        attacking: bool,
        last_swing: Option<u64>,
    },
    Npc {
        hp: u32,
        mp: u32,
        total_damage: u64,
        damage: BTreeMap<CharId, u64>,
    },
}

/// One stepped tick whose zone clock moves on by `clock`; returns the tick's own run time.
async fn manual_tick(ctx: &mut Zone, clock: Duration) -> Duration {
    manual_tick_timed(ctx, clock, false).await.0
}

/// One manual tick; with `timed`, its phases too (SRV-010A).
async fn manual_tick_timed(
    ctx: &mut Zone,
    clock: Duration,
    timed: bool,
) -> (Duration, crate::zone::simulation::TickPhases) {
    ctx.tick += 1;
    ctx.tick_at += clock;
    ctx.tick_due = if ctx.simulation.clocked_manual_ticks() {
        Instant::now()
    } else {
        ctx.tick_at
    };
    ctx.test_request_offset = Duration::ZERO;
    let began = Instant::now();
    let phases = ctx.simulate_tick(timed).await;
    (began.elapsed(), phases)
}

pub(in crate::zone) async fn run(ctx: &mut Zone, command: CombatTestCommand) -> Option<CombatTestReply> {
    match command {
        CombatTestCommand::Inspect(id) => {
            if let Some(player) = ctx.residents.get(&id) {
                let targeting = &player.targeting;
                return Some(CombatTestReply::Player {
                    selected: targeting.selected,
                    attacking: targeting.attacking,
                    last_swing: targeting.last_swing,
                });
            }
            let npc = ctx.npcs.entities.get(&id)?;
            return Some(CombatTestReply::Npc {
                hp: npc.vitals.hp,
                mp: npc.vitals.mp,
                total_damage: npc.total_damage,
                damage: npc.damage.clone(),
            });
        }
        CombatTestCommand::SpawnedNpc(template) => {
            let id = ctx.live_zone_spawn(template)?;
            return ctx.npcs.entities.get(&id).map(|npc| CombatTestReply::NpcSpawn {
                id: npc.id,
                kind: npc.kind,
                nation: npc.nation,
                position: npc.position,
            });
        }
        CombatTestCommand::RuleEntity(id) => {
            return ctx
                .entity_view(id)
                .ok()
                .flatten()
                .map(|view| CombatTestReply::RuleEntity(view.value()));
        }
        CombatTestCommand::WatchRuleInputs(names) => ctx.rules.watch_test_inputs(names),
        CombatTestCommand::TakeRuleInputs => {
            return Some(CombatTestReply::RuleInputs(ctx.rules.take_test_inputs()));
        }
        CombatTestCommand::TakeShopLog => {
            return Some(CombatTestReply::ItemLog(std::mem::take(&mut ctx.shop_log)));
        }
        CombatTestCommand::TakeGroundLog => {
            let rows = ctx
                .ground_log
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            return Some(CombatTestReply::ItemLog(std::mem::take(rows)));
        }
        CombatTestCommand::GroundPoint(position) => {
            return ctx.map.ground_point(position).map(CombatTestReply::GroundPoint);
        }
        CombatTestCommand::TownReturnDuringTransfer { player, to_zone, seq } => {
            let resident = ctx.residents.get(&player)?;
            let session = resident.session.clone();
            ctx.place(
                player,
                super::super::super::Placement {
                    room: None,
                    zone: to_zone,
                    position: resident.spawn.position,
                    heading: resident.spawn.heading,
                },
                super::super::super::ZoneEntry::Free,
            )
            .await
            .ok()?;
            // Process a request admitted before the session observes the transfer.
            ctx.town_return(&session, seq).await;
        }
        CombatTestCommand::InspectBrain(id) => {
            let npc = ctx.npcs.entities.get(&id)?;
            return Some(CombatTestReply::Brain {
                position: npc.position,
                state: npc.state.name(),
                target: npc.target.map(|target| target.id),
                returning: npc.returning(),
                last_action: npc.last_action,
                delay: npc.delay,
            });
        }
        CombatTestCommand::AdvanceClock { elapsed, game } => {
            return ctx
                .time
                .advance_for_test(elapsed, game)
                .map(CombatTestReply::ClockAdvanced);
        }
        CombatTestCommand::NextCastId(id) => {
            ctx.next_cast = id;
        }
        CombatTestCommand::RequestOffset(offset) => {
            ctx.test_request_offset = offset;
        }
        CombatTestCommand::FireDue(offset) => {
            if !ctx.simulation.manual_ticks() {
                return None;
            }
            let now = ctx.tick_due.checked_add(offset)?;
            ctx.run_due(crate::zone::skills::DueRun::Test(now)).await;
        }
        CombatTestCommand::ZoneClock => {
            return Some(CombatTestReply::ZoneClock {
                tick: ctx.tick,
                boundary: ctx.tick_due,
            });
        }
        CombatTestCommand::ItemTransferPending { entity, pending } => {
            ctx.residents.get_mut(&entity)?.inventory.transfer_pending = pending;
        }
        CombatTestCommand::MallTime(time) => {
            ctx.mall_test_time = Some(time);
        }
        CombatTestCommand::HoldEventWrites(hold) => {
            ctx.hold_event_writes = hold;
        }
        CombatTestCommand::HoldRoomEntries(hold) => {
            ctx.hold_room_entries = hold;
        }
        CombatTestCommand::DropRoomRewardReplies(drop) => {
            ctx.drop_room_reward_replies = drop;
        }
        CombatTestCommand::HoldClanWrites(hold) => {
            ctx.hold_clan_writes = hold;
        }
        CombatTestCommand::FillStalls(total) => {
            return Some(CombatTestReply::Count(ctx.fill_stalls_for_test(total)));
        }
        CombatTestCommand::AdvanceTicks(count) => {
            if !ctx.simulation.manual_ticks() || count == 0 || count > 10_000 {
                return None;
            }
            let period = Duration::from_secs_f64(1.0 / f64::from(ctx.hz));
            let mut worst = Duration::ZERO;
            let mut total = Duration::ZERO;
            for _ in 0..count {
                let elapsed = manual_tick(ctx, period).await;
                worst = worst.max(elapsed);
                total += elapsed;
            }
            return Some(CombatTestReply::TickTimes {
                worst,
                mean: total / count as u32,
            });
        }
        CombatTestCommand::AdvanceTicksTimed(count) => {
            if !ctx.simulation.manual_ticks() || count == 0 || count > 10_000 {
                return None;
            }
            let period = Duration::from_secs_f64(1.0 / f64::from(ctx.hz));
            let mut ticks = Vec::new();
            for _ in 0..count {
                ticks.push(manual_tick_timed(ctx, period, true).await);
            }
            return Some(CombatTestReply::Phases(ticks));
        }
        CombatTestCommand::StallTick(clock) => {
            if !ctx.simulation.manual_ticks() {
                return None;
            }
            let elapsed = manual_tick(ctx, clock).await;
            return Some(CombatTestReply::TickTimes {
                worst: elapsed,
                mean: elapsed,
            });
        }
        CombatTestCommand::TickCovering(periods) => {
            if !ctx.simulation.manual_ticks() {
                return None;
            }
            ctx.tick = ctx.tick.saturating_add(periods.saturating_sub(1));
            manual_tick(ctx, Duration::from_secs_f64(1.0 / f64::from(ctx.hz.max(1)))).await;
        }
        CombatTestCommand::Block(held) => {
            tokio::time::sleep(held).await;
        }
        CombatTestCommand::FaintNpc(id) => {
            ctx.npcs.entities.get(&id)?;
            super::behaviour::faint(id, 1.0, ctx);
        }
        CombatTestCommand::SleepNpc(id) => {
            ctx.npcs
                .entities
                .get_mut(&id)?
                .transition(State::Sleeping, 0, ctx.tick);
        }
        CombatTestCommand::OrderNpc { npc, target, leash } => {
            let tick = ctx.tick;
            let npc = search::acquire(ctx, npc, target, search::Cause::Order(leash), 0.0)?;
            npc.transition(State::Attacking, 0, tick);
        }
        CombatTestCommand::RecordNpcDamage { npc, striker } => {
            let striker = ctx.residents.get(&striker)?.character.id;
            ctx.npcs.entities.get_mut(&npc)?.record_damage(
                Some(striker),
                1,
                ctx.simulation.combat.damage_list_size,
            );
        }
        CombatTestCommand::SeedSearchTarget { npc, target } => {
            search::acquire(ctx, npc, target, search::Cause::Search, 0.0)?;
        }
        CombatTestCommand::Strike { attacker, target } => {
            resolve_strike(
                attacker,
                target,
                Action {
                    kind: StrikeKind::Strike,
                    number: 0,
                },
                ctx,
            )
            .await;
        }
        CombatTestCommand::Protect(id, protected) => {
            let player = ctx.residents.get_mut(&id)?;
            if protected {
                player.spawn.state |= PROTECTED;
            } else {
                player.spawn.state &= !PROTECTED;
            }
            let position = player.spawn.position;
            ctx.publish_state_at(id, position);
        }
        CombatTestCommand::SetNpcNation(id, nation) => {
            ctx.npcs.entities.get_mut(&id)?.nation = nation;
        }
        CombatTestCommand::Kill(id) => death::kill(id, None, KillCause::Other, ctx).await,
        CombatTestCommand::FixedStrike { attacker, target, hp } => {
            super::resolve_fixed_strike(attacker, target, hp, ctx).await;
        }
        CombatTestCommand::KillBy { victim, striker } => {
            let character = ctx.residents.get(&striker)?.character.id;
            ctx.record_last_striker(victim, Some(character), 1);
            death::kill(victim, Some(striker), KillCause::Strike, ctx).await;
        }
        CombatTestCommand::MoveNpc(id, position) => {
            let npc = ctx.npcs.entities.get_mut(&id).filter(|npc| npc.alive())?;
            let before = std::mem::replace(&mut npc.position, position);
            npc.motion.drawn.clear_step();
            ctx.move_interest(id, before);
        }
        CombatTestCommand::StepNpc { npc: id, to, speed } => {
            let npc = ctx.npcs.entities.get_mut(&id).filter(|npc| npc.alive())?;
            npc.replay_held = Some(true);
            let heading = behaviour::move_heading(npc.position, to);
            behaviour::apply_motion(
                ctx,
                EntityMove {
                    id,
                    tick: ctx.tick as u32,
                    position: to,
                    heading,
                    mode: MoveMode::Run,
                    speed,
                },
            );
        }
        CombatTestCommand::SpawnCopy { template, at } => {
            let ids = ctx.spawn_copies(template, 1, at).ok()?;
            return ids.first().copied().map(CombatTestReply::Spawned);
        }
        CombatTestCommand::ItemRestrictions { entity, locked } => {
            let player = ctx.residents.get_mut(&entity)?;
            player.inventory.locked_places = locked.into_iter().collect();
        }
        CombatTestCommand::SpawnCopies { template, count, at } => {
            return ctx
                .spawn_copies(template, count, at)
                .ok()
                .map(CombatTestReply::SpawnedMany);
        }
        CombatTestCommand::StatusLayers(id) => {
            return Some(CombatTestReply::StatusLayers(
                ctx.status_layers(id).into_iter().collect(),
            ));
        }
        CombatTestCommand::PlayerVitals(id) => {
            let player = ctx.residents.get(&id)?;
            return Some(CombatTestReply::PlayerVitals {
                hp: player.character.state.hp,
                mp: player.character.state.mp,
                state: player.spawn.state,
            });
        }
        CombatTestCommand::PlayerCooldowns(id) => {
            let player = ctx.residents.get(&id)?;
            return Some(CombatTestReply::Cooldowns(
                player.skill_timers.full_cooldowns(ctx.hz),
            ));
        }
        CombatTestCommand::SwingPause(id) => {
            let player = ctx.residents.get(&id)?;
            return Some(CombatTestReply::SwingPause(player.targeting.paused));
        }
        CombatTestCommand::OpenNpc(id, open) => {
            let npc = ctx.npcs.entities.get_mut(&id)?;
            npc.open = open;
            let position = npc.position;
            ctx.publish_state_at(id, position);
        }
        CombatTestCommand::DespawnNpc(id) => {
            if !ctx.queue_wave_despawn(id) {
                let npc = ctx.npcs.entities.remove(&id)?;
                ctx.remove_interest(id, npc.position, false, EntityDespawnReason::Left);
            }
        }
        CombatTestCommand::NpcStrike {
            attacker,
            target,
            skill,
        } => {
            ctx.npcs.entities.get(&attacker)?;
            let (kind, number) = skill.map_or((StrikeKind::Strike, 0), |id| (StrikeKind::Skill, id));
            resolve_strike(attacker, target, Action { kind, number }, ctx).await;
        }
        CombatTestCommand::SummonGuard { owner, kind, at } => {
            let companions = |ctx: &Zone| -> Vec<EntityId> {
                ctx.npcs
                    .entities
                    .values()
                    .filter(|npc| npc.owner == Some(owner))
                    .map(|npc| npc.id)
                    .collect()
            };
            let before = companions(ctx);
            ctx.summon_guard(owner, kind, -1.0);
            let id = companions(ctx).into_iter().find(|id| !before.contains(id))?;
            let npc = ctx.npcs.entities.get_mut(&id)?;
            let from = std::mem::replace(&mut npc.position, at);
            npc.motion.drawn.clear_step();
            ctx.move_interest(id, from);
            return Some(CombatTestReply::Spawned(id));
        }
    }
    Some(CombatTestReply::Applied)
}
