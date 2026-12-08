//! WAR-060's ordered victory criteria.

use cs_storage::WarInstance;
use serde::Deserialize;

use super::{
    Wars,
    data::{Definition, ObjectiveKind},
};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Victory {
    Keepers,
    Captures,
    Hold,
    FewerDead,
    MoreKills,
    Score,
    Cleared,
    FewerLost,
    NotLastWinner,
}

impl Victory {
    pub fn key(self) -> &'static str {
        match self {
            Self::Keepers => "keepers",
            Self::Captures => "captures",
            Self::Hold => "hold",
            Self::FewerDead => "fewer_dead",
            Self::MoreKills => "more_kills",
            Self::Score => "score",
            Self::Cleared => "cleared",
            Self::FewerLost => "fewer_lost",
            Self::NotLastWinner => "not_last_winner",
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Trigger {
    Keeper(u8),
    Capture(u8),
    Objective,
    Decide(Option<u8>),
}

impl Wars {
    pub(super) fn nations(&self, war: &Definition) -> Vec<u8> {
        if war.nations.is_empty() {
            self.data
                .nations
                .keys()
                .copied()
                .filter(|&nation| nation != 0)
                .collect()
        } else {
            war.nations
                .iter()
                .copied()
                .filter(|&nation| nation != 0)
                .collect()
        }
    }

    pub(super) fn decide(
        &self,
        war: &Definition,
        row: &WarInstance,
        trigger: Trigger,
    ) -> Option<(u8, Victory)> {
        if row.winner.is_some() || row.progress.cleared {
            return None;
        }
        if war.kind == super::data::Kind::Siege {
            return None;
        }
        let nations = self.nations(war);
        use Victory as V;
        war.victory.iter().copied().find_map(|kind| {
            let winner = match (kind, trigger) {
                (V::Keepers, Trigger::Keeper(nation)) if nations.contains(&nation) => {
                    let enemy_keepers = self
                        .data
                        .objectives
                        .get(&war.id)?
                        .iter()
                        .filter(|(_, objective)| {
                            objective.kind == ObjectiveKind::Keeper
                                && war.zones.contains(&objective.zone)
                                && objective.owner != nation
                                && nations.contains(&objective.owner)
                        });
                    let mut enemy_keepers = enemy_keepers.peekable();
                    (enemy_keepers.peek().is_some()
                        && enemy_keepers.all(|(index, _)| row.owners.get(index) == Some(&0)))
                    .then_some(nation)
                }
                (V::Captures, Trigger::Capture(nation)) if nations.contains(&nation) => {
                    (row.captures.get(&nation).copied().unwrap_or_default() >= u32::from(war.captures_needed))
                        .then_some(nation)
                }
                (V::Hold, Trigger::Keeper(_) | Trigger::Capture(_) | Trigger::Objective) => {
                    let scores = self.base_scores(row);
                    unique_best(&nations, |n| {
                        i64::from(scores.get(&n).copied().unwrap_or_default())
                    })
                    .filter(|n| {
                        i64::from(scores.get(n).copied().unwrap_or_default()) >= i64::from(war.hold_points)
                    })
                }
                (V::FewerDead, Trigger::Decide(_)) => unique_best(&nations, |n| {
                    -i64::from(row.counts.get(&n).map_or(0, |count| count.dead))
                }),
                (V::MoreKills, Trigger::Decide(_)) => unique_best(&nations, |n| {
                    i64::from(row.counts.get(&n).map_or(0, |count| count.kills))
                }),
                (V::FewerLost, Trigger::Decide(_)) => unique_best(&nations, |n| {
                    -i64::from(row.progress.losses.get(&n).copied().unwrap_or_default())
                }),
                (V::Score, Trigger::Decide(_)) => unique_best(&nations, |n| {
                    i64::from(row.progress.scores.get(&n).copied().unwrap_or_default())
                }),
                (V::NotLastWinner, Trigger::Decide(Some(last))) => match nations.as_slice() {
                    [a, b] if *a == last => Some(*b),
                    [a, b] if *b == last => Some(*a),
                    _ => None,
                },
                // WAR-060 cleared is driven by BLS-033's wave lifecycle.
                _ => None,
            }?;
            Some((winner, kind))
        })
    }
}

fn unique_best(nations: &[u8], value: impl Fn(u8) -> i64) -> Option<u8> {
    let best = nations.iter().copied().max_by_key(|&nation| value(nation))?;
    let score = value(best);
    (nations.iter().filter(|&&nation| value(nation) == score).count() == 1).then_some(best)
}
