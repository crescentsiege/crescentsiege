//! Appointment and restoration of a clan chief's external duty (WAR-030 to WAR-034).

use std::collections::BTreeSet;

use cs_proto::{ChatReceive, SocialCode, WkcCode};
use cs_storage::{CharId, GmLevel, WarCommander, WarInstance, WarPhase, WorldId};
use tokio::sync::watch;

use crate::{
    clans::api::{ClanError, ClanService},
    content::ContentBundle,
    zone::{Simulation, ZoneSession},
};

use super::{Context, Error, Wars, World, data::Definition};

#[derive(Default)]
pub(super) struct Settings {
    pub(super) duty: Option<u8>,
    nation_zone: bool,
    entry: Option<String>,
    separator: String,
}

impl Settings {
    pub(super) fn load(content: &ContentBundle) -> Self {
        let profile = &content.profile;
        let entry = profile.str("war.commander_entry").and_then(|id| {
            use cs_formats::strings::{DEFAULT_LANGUAGE, asset_path, read};
            let (namespace, _) = id.split_once('.')?;
            let language = profile
                .str("strings.default_language")
                .unwrap_or(DEFAULT_LANGUAGE);
            let path = asset_path(language, namespace).ok()?;
            let bytes = content.resolver.read(&path.parse().ok()?).ok()?;
            read(bytes, &path).ok()?.get(id).map(str::to_owned)
        });
        Self {
            duty: profile
                .int("war.commander_duty")
                .and_then(|duty| u8::try_from(duty).ok()),
            nation_zone: matches!(
                profile.str("war.command_audience"),
                Some("nation_zone" | "nation")
            ),
            entry,
            separator: profile.str("war.list_separator").unwrap_or(", ").to_owned(),
        }
    }
}

impl Wars {
    pub(super) async fn restore_commanders(&self, ctx: &Context<'_>, world: &World) -> Result<(), Error> {
        let Some(clans) = ctx.simulation.clans(ctx.world) else {
            return Ok(());
        };
        let open: Vec<_> = world
            .state()
            .wars
            .instances
            .iter()
            .filter(|instance| {
                instance.state == WarPhase::Open
                    && instance.progress.commanders.values().any(|row| !row.appointed)
            })
            .cloned()
            .collect();
        for mut instance in open {
            instance.progress.commanders.retain(|&id, row| {
                if row.appointed {
                    true
                } else {
                    row.appointed = clans.is_war_commander(id, row);
                    row.appointed
                }
            });
            self.save_commanders(ctx, world, &instance).await?;
        }
        Ok(())
    }
    pub(super) async fn appoint_commanders(
        &self,
        ctx: &Context<'_>,
        world: &World,
        war: &Definition,
        scheduled: bool,
    ) -> Result<WkcCode, Error> {
        let Some(mut instance) = world.state().active(war.id).cloned() else {
            return Ok(WkcCode::NotOpen);
        };
        let mut appointed = false;
        if let (Some(clans), Some(duty)) = (ctx.simulation.clans(ctx.world), self.data.command.duty) {
            for nation in self.nations(war) {
                // Reconcile an appointment interrupted after its intent was persisted.
                let pending: Vec<_> = instance
                    .progress
                    .commanders
                    .iter()
                    .filter(|(_, row)| row.nation == nation && !row.appointed)
                    .map(|(&id, row)| (id, row.clone()))
                    .collect();
                for (id, row) in pending {
                    if clans.is_war_commander(id, &row) || eligible(ctx, war, id) {
                        self.appoint(ctx, world, clans, &mut instance, id, row).await?;
                    } else {
                        instance.progress.commanders.remove(&id);
                        self.save_commanders(ctx, world, &instance).await?;
                    }
                }
                let previous_count = instance.progress.commanders.len();
                instance.progress.commanders.retain(|id, row| {
                    row.nation != nation || !row.appointed || clans.is_war_commander(*id, row)
                });
                if instance.progress.commanders.len() != previous_count {
                    self.save_commanders(ctx, world, &instance).await?;
                }
                let mut ids: BTreeSet<_> = instance
                    .progress
                    .commanders
                    .iter()
                    .filter_map(|(&id, row)| (row.nation == nation && row.appointed).then_some(id))
                    .collect();
                for (id, row) in clans.ranked_war_chiefs(nation, duty) {
                    if ids.len() >= usize::from(war.commanders) {
                        break;
                    }
                    let already_commanding = world
                        .state()
                        .wars
                        .instances
                        .iter()
                        .any(|instance| instance.progress.commanders.contains_key(&id));
                    if !already_commanding
                        && row.previous != row.duty
                        && eligible(ctx, war, id)
                        && self.appoint(ctx, world, clans, &mut instance, id, row).await?
                    {
                        ids.insert(id);
                    }
                }
                if !ids.is_empty() {
                    appointed = true;
                    // Preserve clan ranking order in the announcement.
                    let entries: Vec<_> = clans
                        .ranked_war_chiefs(nation, duty)
                        .iter()
                        .filter_map(|(id, _)| instance.progress.commanders.get(id))
                        .filter(|row| row.appointed)
                        .map(|row| {
                            self.data
                                .command
                                .entry
                                .as_deref()
                                .unwrap_or("{clan} {name}")
                                .replace("{clan}", &row.clan_name)
                                .replace("{name}", &row.name)
                        })
                        .collect();
                    self.notice(
                        ctx,
                        war,
                        "commanders",
                        false,
                        &[
                            self.nation_arg(nation),
                            crate::notice_args::plain_arg(&entries.join(&self.data.command.separator)),
                        ],
                        |player| player.nation == nation,
                    );
                }
            }
        }
        if scheduled {
            instance.progress.commanded_at_deadline = true;
            self.save_commanders(ctx, world, &instance).await?;
        }
        if !appointed {
            self.notice(ctx, war, "no_commanders", false, &[], |player| {
                player.gm_level() >= GmLevel::GameMaster
            });
        }
        Ok(WkcCode::Ok)
    }

    pub(super) async fn appoint(
        &self,
        ctx: &Context<'_>,
        world: &World,
        clans: &ClanService,
        instance: &mut WarInstance,
        id: CharId,
        mut commander: WarCommander,
    ) -> Result<bool, Error> {
        // Persist the former duty before changing it. A restart can restore it even
        // if the process stops before recording the acknowledged appointment.
        if let std::collections::btree_map::Entry::Vacant(entry) = instance.progress.commanders.entry(id) {
            entry.insert(commander.clone());
            self.save_commanders(ctx, world, instance).await?;
        }
        let applied = if clans.is_war_commander(id, &commander) {
            true
        } else {
            match clans.war_commander_duty(id, &commander, true).await {
                Ok(()) => true,
                Err(ClanError::Refused(
                    SocialCode::Stale | SocialCode::NoPermission | SocialCode::ClanFull,
                )) => false,
                Err(error) => return Err(error.into()),
            }
        };
        if applied {
            commander.appointed = true;
            instance.progress.commanders.insert(id, commander);
        } else {
            instance.progress.commanders.remove(&id);
        }
        self.save_commanders(ctx, world, instance).await?;
        Ok(applied)
    }

    async fn save_commanders(
        &self,
        ctx: &Context<'_>,
        world: &World,
        instance: &WarInstance,
    ) -> Result<(), Error> {
        let Some(mut snapshot) = world.state().instance(instance.war).cloned() else {
            return Ok(());
        };
        snapshot
            .progress
            .commanders
            .clone_from(&instance.progress.commanders);
        snapshot.progress.commanded_at_deadline = instance.progress.commanded_at_deadline;
        self.write_instance(ctx, &snapshot, None).await?;
        if let Some(current) = world.state().active(instance.war) {
            current.progress.commanders = snapshot.progress.commanders;
            current.progress.commanded_at_deadline = snapshot.progress.commanded_at_deadline;
        }
        Ok(())
    }

    pub(super) async fn demote_commanders(
        &self,
        ctx: &Context<'_>,
        instance: &mut WarInstance,
    ) -> Result<(), Error> {
        if let Some(clans) = ctx.simulation.clans(ctx.world) {
            for (&id, row) in &instance.progress.commanders {
                demote(clans, id, row).await?;
            }
        }
        instance.progress.commanders.clear();
        Ok(())
    }

    pub(crate) fn queue_commander_death(&self, world: WorldId, id: CharId) -> Option<watch::Sender<bool>> {
        let world = self.worlds.get(&world)?;
        let mut state = world.state();
        if state.wars.instances.iter().any(|instance| {
            instance.state == WarPhase::Open && instance.progress.commanders.contains_key(&id)
        }) && let std::collections::btree_map::Entry::Vacant(entry) = state.commander_deaths.entry(id)
        {
            let (awards_done, ready) = watch::channel(false);
            entry.insert(ready);
            return Some(awards_done);
        }
        None
    }

    pub(super) async fn commander_deaths(&self, ctx: &Context<'_>, world: &World) -> Result<(), Error> {
        let Some(clans) = ctx.simulation.clans(ctx.world) else {
            return Ok(());
        };
        let deaths = world.state().commander_deaths.clone();
        for (id, mut awards_done) in deaths {
            // The zone publishes local kill awards before the world announces the death.
            // If the zone stops, demotion can still finish without its pending awards.
            let _ = awards_done.wait_for(|&done| done).await;
            let instances: Vec<_> = world
                .state()
                .wars
                .instances
                .iter()
                .filter(|row| row.state == WarPhase::Open && row.progress.commanders.contains_key(&id))
                .cloned()
                .collect();
            for mut instance in instances {
                if let Some(commander) = instance.progress.commanders.remove(&id) {
                    demote(clans, id, &commander).await?;
                    self.save_commanders(ctx, world, &instance).await?;
                    if let Some(war) = self.data.definitions.get(&instance.war) {
                        let war = self.active_definition(war, &instance);
                        self.notice(
                            ctx,
                            war,
                            "commander_killed",
                            false,
                            &[
                                self.nation_arg(commander.nation),
                                crate::notice_args::plain_arg(&commander.clan_name),
                                crate::notice_args::plain_arg(&commander.name),
                            ],
                            |player| player.nation == commander.nation,
                        );
                    }
                }
            }
            world.state().commander_deaths.remove(&id);
        }
        Ok(())
    }

    pub(super) fn commander_in(&self, world: WorldId, id: CharId, phase: impl Fn(WarPhase) -> bool) -> bool {
        self.worlds.get(&world).is_some_and(|world| {
            let state = world.state();
            !state.commander_deaths.contains_key(&id)
                && state.wars.instances.iter().any(|row| {
                    phase(row.state) && row.progress.commanders.get(&id).is_some_and(|row| row.appointed)
                })
        })
    }

    pub(crate) fn command_chat(
        &self,
        simulation: &Simulation,
        world: WorldId,
        caller: &ZoneSession,
        line: &ChatReceive,
        visible: impl Fn(CharId) -> bool,
    ) -> bool {
        let Some(clans) = simulation.clans(world) else {
            return false;
        };
        let Some(world_state) = self.worlds.get(&world) else {
            return false;
        };
        let (war, commanders) = {
            let state = world_state.state();
            if state.commander_deaths.contains_key(&caller.char_id) {
                return false;
            }
            let Some(instance) = state.wars.instances.iter().find(|row| {
                row.state == WarPhase::Open
                    && row
                        .progress
                        .commanders
                        .get(&caller.char_id)
                        .is_some_and(|row| row.appointed && row.nation == caller.nation)
            }) else {
                return false;
            };
            let Some(war) = self.data.definitions.get(&instance.war) else {
                return false;
            };
            (
                self.active_definition(war, instance),
                instance.progress.commanders.clone(),
            )
        };
        let Some(commander) = commanders.get(&caller.char_id) else {
            return false;
        };
        if !clans.is_war_commander(caller.char_id, commander) {
            return false;
        }
        for peer in simulation
            .world_sessions(world)
            .into_iter()
            .filter(|peer| peer.nation == caller.nation)
        {
            let receives = if self.data.command.nation_zone {
                peer.resident_zone().is_some_and(|zone| war.zones.contains(&zone))
            } else {
                commanders.get(&peer.char_id).is_some_and(|commander| {
                    commander.appointed
                        && self.commander_in(world, peer.char_id, |phase| phase == WarPhase::Open)
                        && clans.is_war_commander(peer.char_id, commander)
                })
            };
            if receives {
                let mut copy = line.clone();
                let local = peer.resident_zone() == caller.resident_zone();
                copy.from_id = (local && (peer.char_id == caller.char_id || visible(peer.char_id)))
                    .then_some(caller.entity);
                peer.queue_chat(copy);
            }
        }
        true
    }
}

fn eligible(ctx: &Context<'_>, war: &Definition, id: CharId) -> bool {
    ctx.simulation
        .session_by_character(ctx.world, id)
        .is_some_and(|peer| {
            peer.resident_zone().is_some_and(|zone| war.zones.contains(&zone)) && peer.state.borrow().hp > 0
        })
}

async fn demote(clans: &ClanService, id: CharId, row: &WarCommander) -> Result<(), Error> {
    match clans.war_commander_duty(id, row, false).await {
        Ok(()) | Err(ClanError::Refused(SocialCode::Stale)) => Ok(()),
        Err(error) => Err(error.into()),
    }
}
