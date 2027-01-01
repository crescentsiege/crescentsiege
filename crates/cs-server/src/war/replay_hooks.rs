//! Test-only setup for the specs/61 king and command_rank fields, and the war state a setup's
//! `warmap_*` events give the replay server (Q-1926).

use std::collections::BTreeMap;

use cs_storage::{CharId, WarInstance, WorldId};

use crate::zone::{Simulation, ZoneError};

use super::{Adjustment, Context, State, Wars};

/// REF-020A (Q-1926): the war state a capture setup's `warmap_flags`, `warmap_score` and
/// `warmap_flag_change` give one war of the replay server. While it is set, the answer to a
/// `WarInfoRequest` for that war comes from it, and the war's score recalculation keeps its scores.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ReplayWar {
    /// The replayed objective owners by index; `None` until an event sets them.
    owners: Option<BTreeMap<u8, u8>>,
    /// The replayed scores by nation; a nation not listed keeps the war's own score.
    scores: BTreeMap<u8, i32>,
}

impl ReplayWar {
    /// The owners and scores a `WarInfoRequest` is answered with: the replayed owners, else the
    /// instance's; the war's own `scores` with the replayed nations laid over them.
    pub(super) fn answer(
        &self,
        instance: Option<&WarInstance>,
        mut scores: BTreeMap<u8, i32>,
    ) -> (BTreeMap<u8, u8>, BTreeMap<u8, i32>) {
        let owners = self
            .owners
            .clone()
            .unwrap_or_else(|| instance.map(|row| row.owners.clone()).unwrap_or_default());
        scores.extend(&self.scores);
        (owners, scores)
    }
}

impl State {
    /// Q-1926: lays the replayed scores of `war`, if any, over a recalculated `scores`, so the
    /// recalculation leaves them alone. Without a replay override this changes nothing.
    pub(super) fn keep_replay_scores(&self, war: u16, scores: &mut BTreeMap<u8, i32>) {
        if let Some(replay) = self.replay_wars.get(&war) {
            scores.extend(&replay.scores);
        }
    }

    pub(super) fn replay_war(&self, war: u16) -> Option<&ReplayWar> {
        self.replay_wars.get(&war)
    }
}

impl Wars {
    /// Q-1926: `Some(owners)` replaces the replayed owners of `war` (`warmap_flags`); `Some(scores)`
    /// sets the replayed score of each listed nation and keeps the others (`warmap_score`).
    /// Nothing is sent and the war instance, if any, is left as it is.
    pub(crate) fn set_replay_war_state(
        &self,
        world: WorldId,
        war: u16,
        owners: Option<Vec<(u8, u8)>>,
        scores: Option<BTreeMap<u8, i32>>,
    ) -> Result<(), ZoneError> {
        let runtime = self.worlds.get(&world).ok_or(ZoneError::Closed)?;
        let mut state = runtime.state();
        let replay = state.replay_wars.entry(war).or_default();
        if let Some(owners) = owners {
            replay.owners = Some(owners.into_iter().collect());
        }
        if let Some(scores) = scores {
            replay.scores.extend(scores);
        }
        Ok(())
    }

    /// Q-1926: objective `index` of `war` now belongs to `owner` (`warmap_flag_change`). The other
    /// owners stay: the replayed owners, or, before any were set, the war instance's.
    pub(crate) fn set_replay_war_owner(
        &self,
        world: WorldId,
        war: u16,
        index: u8,
        owner: u8,
    ) -> Result<(), ZoneError> {
        let runtime = self.worlds.get(&world).ok_or(ZoneError::Closed)?;
        let mut state = runtime.state();
        let base = state.instance(war).map(|row| row.owners.clone());
        state
            .replay_wars
            .entry(war)
            .or_default()
            .owners
            .get_or_insert_with(|| base.unwrap_or_default())
            .insert(index, owner);
        Ok(())
    }

    pub(super) fn replay_ruler(&self, world: WorldId, nation: u8) -> Option<CharId> {
        self.worlds
            .get(&world)?
            .state()
            .replay_rulers
            .get(&nation)
            .copied()
    }

    pub(crate) async fn set_replay_king(
        &self,
        simulation: &Simulation,
        world: WorldId,
        id: CharId,
        reported: bool,
    ) -> Result<(), ZoneError> {
        let runtime = self.worlds.get(&world).ok_or(ZoneError::Closed)?;
        let _actor = runtime.actor.lock().await;
        let session = simulation
            .session_by_character(world, id)
            .ok_or(ZoneError::Missing)?;
        let host = session
            .resident_key()
            .and_then(|zone| simulation.zone_at(world, zone))
            .ok_or(ZoneError::Missing)?;
        if let Some(previous) = self
            .replay_ruler(world, session.nation)
            .filter(|&previous| previous != id)
        {
            if let Some(host) = simulation
                .session_by_character(world, previous)
                .and_then(|peer| peer.resident_key())
                .and_then(|zone| simulation.zone_at(world, zone))
            {
                host.war_adjust(previous, None, vec![Adjustment::Title(0)])
                    .await?;
            } else {
                self.adjust_offline(simulation, world, previous, None, &[Adjustment::Title(0)])
                    .await
                    .map_err(|_| ZoneError::InventoryBusy)?;
            }
        }
        host.war_adjust(
            id,
            None,
            vec![Adjustment::ReplayStanding {
                title: self.data.ruler_title,
                flags: u8::from(reported),
            }],
        )
        .await?;
        runtime.state().replay_rulers.insert(session.nation, id);
        Ok(())
    }

    pub(crate) async fn set_replay_commander(
        &self,
        simulation: &Simulation,
        world: WorldId,
        id: CharId,
    ) -> Result<(), ZoneError> {
        let runtime = self.worlds.get(&world).ok_or(ZoneError::Closed)?;
        let _actor = runtime.actor.lock().await;
        let clans = simulation.clans(world).ok_or(ZoneError::WarEntry)?;
        let duty = self.data.command.duty.ok_or(ZoneError::WarEntry)?;
        let session = simulation
            .session_by_character(world, id)
            .filter(|session| session.resident_zone().is_some())
            .ok_or(ZoneError::Missing)?;
        let commander = clans.replay_war_chief(id, duty).ok_or(ZoneError::WarEntry)?;
        let mut instance = {
            let state = runtime.state();
            if state
                .wars
                .instances
                .iter()
                .any(|row| row.progress.commanders.contains_key(&id))
            {
                return Ok(());
            }
            state
                .wars
                .instances
                .iter()
                .filter(|row| row.state == cs_storage::WarPhase::Open)
                .filter(|row| {
                    self.data
                        .definitions
                        .get(&row.war)
                        .is_some_and(|war| self.nations(war).contains(&session.nation))
                })
                .min_by_key(|row| row.war)
                .cloned()
                .ok_or(ZoneError::WarEntry)?
        };
        let ctx = Context {
            world,
            storage: &simulation.storage,
            simulation,
            maps: &Default::default(),
        };
        if self
            .appoint(&ctx, runtime, clans, &mut instance, id, commander)
            .await
            .map_err(|_| ZoneError::InventoryBusy)?
        {
            Ok(())
        } else {
            Err(ZoneError::WarEntry)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use cs_proto::{ServerMessage, WarObjectives, WarScore};
    use cs_storage::{CharId, WarPhase};

    use super::super::{
        Settings, Wars,
        data::Data,
        tests::{definition, instance},
    };

    /// World 1 with war 7 (nations 1 and 2) of [`definition`].
    fn wars() -> Wars {
        Wars::with_worlds(
            Data {
                definitions: BTreeMap::from([(7, definition())]),
                ..Data::default()
            },
            Settings::default(),
            [1],
        )
    }

    /// The `(index, owner)` and `(nation, score)` pairs of a `WarInfoRequest` answer.
    type Answer = (Vec<(u8, u8)>, Vec<(u8, i32)>);

    /// The `(index, owner)` and `(nation, score)` pairs of the answer to `WarInfoRequest { war: 7 }`.
    fn info(wars: &Wars) -> Answer {
        let [
            ServerMessage::WarObjectives(WarObjectives { war: 7, owners }),
            ServerMessage::WarScore(WarScore { war: 7, scores }),
        ] = wars.info(1, CharId(5), 7)
        else {
            panic!("not the war's objectives and score")
        };
        (
            owners.iter().map(|row| (row.index, row.owner)).collect(),
            scores.iter().map(|row| (row.nation, row.score)).collect(),
        )
    }

    /// A setup's `warmap_flags` owners [1, 2, 1] and `warmap_score` 40 to 15.
    fn replay_setup(wars: &Wars) {
        wars.set_replay_war_state(1, 7, Some(vec![(0, 1), (1, 2), (2, 1)]), None)
            .unwrap();
        wars.set_replay_war_state(1, 7, None, Some(BTreeMap::from([(1, 40), (2, 15)])))
            .unwrap();
    }

    /// Q-1926 (REF-020A): with no war instance, the answer to `WarInfoRequest` carries the setup's
    /// `warmap_flags` owners and `warmap_score` score; a `warmap_flag_change` changes one owner.
    #[test]
    fn q1926_war_info_answers_the_replayed_state_with_no_war_open() {
        let wars = wars();
        assert_eq!(info(&wars), (vec![], vec![]));
        replay_setup(&wars);
        assert_eq!(
            info(&wars),
            (vec![(0, 1), (1, 2), (2, 1)], vec![(1, 40), (2, 15)])
        );
        wars.set_replay_war_owner(1, 7, 1, 1).unwrap();
        assert_eq!(
            info(&wars),
            (vec![(0, 1), (1, 1), (2, 1)], vec![(1, 40), (2, 15)])
        );
        // A later `warmap_flags` replaces every owner.
        wars.set_replay_war_state(1, 7, Some(vec![(0, 2)]), None).unwrap();
        assert_eq!(info(&wars), (vec![(0, 2)], vec![(1, 40), (2, 15)]));
        assert!(wars.set_replay_war_owner(9, 7, 0, 1).is_err(), "unknown world");
    }

    /// Q-1926 (REF-020A): with the war open, the answer carries the setup's owners and score in
    /// place of the instance's; a flag change before any `warmap_flags` starts from the instance's
    /// owners.
    #[test]
    fn q1926_war_info_answers_the_replayed_state_with_the_war_open() {
        let wars = wars();
        let mut row = instance(WarPhase::Open);
        row.progress.scores = BTreeMap::from([(1, 5), (2, 6), (3, 9)]);
        wars.worlds[&1].state().set_instance(row);
        assert_eq!(info(&wars), (vec![(3, 2)], vec![(1, 5), (2, 6), (3, 9)]));
        wars.set_replay_war_owner(1, 7, 0, 1).unwrap();
        assert_eq!(info(&wars), (vec![(0, 1), (3, 2)], vec![(1, 5), (2, 6), (3, 9)]));
        replay_setup(&wars);
        // Nations 1 and 2 are replayed; nation 3 keeps the war's own score.
        assert_eq!(
            info(&wars),
            (vec![(0, 1), (1, 2), (2, 1)], vec![(1, 40), (2, 15), (3, 9)])
        );
        wars.set_replay_war_owner(1, 7, 2, 2).unwrap();
        assert_eq!(
            info(&wars),
            (vec![(0, 1), (1, 2), (2, 2)], vec![(1, 40), (2, 15), (3, 9)])
        );
        // The instance itself is unchanged.
        let state = wars.worlds[&1].state();
        let row = state.instance(7).unwrap();
        assert_eq!(row.owners, BTreeMap::from([(3, 2)]));
        assert_eq!(row.progress.scores, BTreeMap::from([(1, 5), (2, 6), (3, 9)]));
    }

    /// Q-1926 (REF-020A): the war's score recalculation keeps the replayed scores of nations 1 and 2,
    /// and without a replay state it is the war's own.
    #[tokio::test]
    async fn q1926_score_recalculation_keeps_the_replayed_scores() {
        let wars = wars();
        let war = definition();
        let row = instance(WarPhase::Open);
        let world = &wars.worlds[&1];
        assert_eq!(
            wars.calculate_scores(world, &war, &row, 200).await,
            BTreeMap::from([(1, 0), (2, 0)])
        );
        wars.set_replay_war_state(1, 7, None, Some(BTreeMap::from([(2, 15)])))
            .unwrap();
        assert_eq!(
            wars.calculate_scores(world, &war, &row, 200).await,
            BTreeMap::from([(1, 0), (2, 15)])
        );
        replay_setup(&wars);
        assert_eq!(
            wars.calculate_scores(world, &war, &row, 200).await,
            BTreeMap::from([(1, 40), (2, 15)])
        );
    }
}
