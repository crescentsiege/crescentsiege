//! ROM-031: the rule `room_event_reward` asked for one player at an event room's result, and the payout it plans
//! committed with the run's guard row (the room's zone applies it, `zone::room_rewards`).

use cs_script::{Value, View};
use cs_storage::{CharId, WarPayout, WarReward, WarRewardItem, WorldId};

use super::{Adjustment, Error, Wars};
use crate::zone::{Simulation, ZoneKey};

/// What `room_event_reward` returns for one player (ROM-031): `war_reward`'s points, money and items, and experience.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RoomReward {
    pub(crate) points: i32,
    pub(crate) money: i64,
    pub(crate) items: Vec<WarRewardItem>,
    /// Experience, and a percent (0–100) of the level's requirement, added to it.
    pub(crate) experience: u64,
    pub(crate) experience_percent: u8,
    /// True: the experience skips `experience_gain`.
    pub(crate) plain: bool,
}

impl RoomReward {
    pub(crate) fn is_empty(&self) -> bool {
        self.points == 0
            && self.money == 0
            && self.items.is_empty()
            && self.experience == 0
            && self.experience_percent == 0
    }

    /// The war-reward part, planned and applied as WAR-062's.
    pub(crate) fn war_reward(&self, character: CharId, nation: u8) -> WarReward {
        WarReward {
            character,
            nation,
            points: self.points,
            money: self.money,
            items: self.items.clone(),
        }
    }
}

fn room_reward(value: &Value) -> Option<RoomReward> {
    let int = |name| value.field(name).and_then(|value| value.as_int());
    let items = match value.field("items") {
        Some(Value::List(items)) => items
            .into_iter()
            .filter_map(|item| {
                Some(WarRewardItem {
                    item: u32::try_from(item.field("item")?.as_int()?).ok()?,
                    count: u32::try_from(item.field("count")?.as_int()?).ok()?,
                    unless_held: item.field("unless_held")?.as_bool()?,
                })
            })
            .collect(),
        _ => Vec::new(),
    };
    Some(RoomReward {
        points: i32::try_from(int("points").unwrap_or(0)).ok()?,
        money: int("money").unwrap_or(0),
        items,
        experience: u64::try_from(int("experience").unwrap_or(0)).ok()?,
        experience_percent: u8::try_from(int("experience_percent").unwrap_or(0))
            .ok()
            .filter(|percent| *percent <= 100)?,
        plain: value
            .field("plain")
            .and_then(|plain| plain.as_bool())
            .unwrap_or(false),
    })
}

impl Wars {
    /// ROM-031: `room_event_reward(event, character, outcome, bracket, tally)` for `character`, seen live in the room
    /// `key` when it is there (else as stored, `online` false). `None` without the rule or when it fails.
    #[allow(
        clippy::too_many_arguments,
        reason = "the rule's five inputs and where the character is"
    )]
    pub(crate) async fn room_event_reward(
        &self,
        simulation: &Simulation,
        world: WorldId,
        key: ZoneKey,
        character: CharId,
        event: u16,
        outcome: &str,
        bracket: usize,
        tally: &crate::event_rooms::results::Tally,
    ) -> Option<RoomReward> {
        let scripted = match &self.rules {
            Some(rules) => rules.lock().await.is_scripted("room_event_reward"),
            None => false,
        };
        if !scripted {
            return None;
        }
        let online = simulation
            .session_by_character(world, character)
            .is_some_and(|session| session.resident_key() == Some(key));
        let live = match simulation.zone_at(world, key) {
            Some(zone) if online => zone.party_rule_view(character).await,
            _ => None,
        };
        let view = match live {
            Some(Value::View(view)) => Value::View(View::new(
                view.fields()
                    .map(|(key, value)| (key, value.clone()))
                    .chain([("online", Value::Bool(true))]),
            )),
            _ => {
                let stored = simulation.storage.load_character(character).ok()?.await.ok()??;
                self.character_view(simulation, &stored, false).await.ok()?
            }
        };
        let args = [
            Value::record([("id", Value::Int(event.into()))]),
            view,
            Value::enum_name(outcome),
            Value::Int(i64::try_from(bracket).unwrap_or(0)),
            tally.view(),
        ];
        let value = self.call_rule("room_event_reward", &args).await?;
        let reward = room_reward(&value);
        if reward.is_none() {
            tracing::warn!(world, %character, event, "room_event_reward returned an unusable reward");
        }
        reward
    }

    /// ROM-031: commits `commit`, a planned payout with its run's guard row, in one transaction; the clan share of
    /// positive points is WAR-074's, as for a war reward. The payout as planned, and whether it was paid now (false:
    /// the run paid that character before, nothing was written).
    pub(crate) async fn commit_room_payout(
        &self,
        simulation: &Simulation,
        mut commit: cs_storage::RoomRewardCommit,
        reward: &WarReward,
        view: &Value,
    ) -> Result<(WarPayout, bool), Error> {
        let share = self.prepare_share(
            simulation,
            commit.world,
            view,
            Adjustment::Points(reward.points),
            &mut commit.payout,
        )?;
        let payout = commit.payout.clone();
        if let (Some(area), Some(slots)) = (
            simulation.inventory.companion_area(),
            commit.payout.inventory.as_mut(),
        ) {
            slots.retain(|slot| slot.place.area != area);
        }
        let pending = simulation.storage.commit_room_reward(commit);
        let paid = match share {
            None => pending?.await?,
            // The clan's reserved share counts only when the reward was written now; a run that paid the character
            // before wrote nothing. Released after the storage result even if the awarding zone exits.
            Some((clans, plan)) => tokio::spawn(async move {
                let result: Result<bool, Error> = async { Ok(pending?.await?) }.await;
                clans.finish_reserved(plan, matches!(result, Ok(true)));
                result
            })
            .await
            .map_err(|_| Error::RewardBusy)??,
        };
        Ok((payout, paid))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ROM-031: the rule's output read with its defaults; an `experience_percent` above 100 is unusable.
    #[test]
    fn rom_031_a_room_reward_reads_the_rule_output() {
        let value = Value::record([
            ("points", Value::Int(3)),
            ("money", Value::Int(250)),
            (
                "items",
                Value::List(vec![Value::record([
                    ("item", Value::Int(900)),
                    ("count", Value::Int(2)),
                    ("unless_held", Value::Bool(true)),
                ])]),
            ),
            ("experience", Value::Int(40)),
            ("experience_percent", Value::Int(10)),
            ("plain", Value::Bool(true)),
        ]);
        let reward = room_reward(&value).unwrap();
        assert_eq!((reward.points, reward.money, reward.experience), (3, 250, 40));
        assert_eq!((reward.experience_percent, reward.plain), (10, true));
        assert_eq!(reward.items.len(), 1);
        assert!(
            room_reward(&Value::record([("plain", Value::Bool(false))]))
                .unwrap()
                .is_empty()
        );
        assert!(room_reward(&Value::record([("experience_percent", Value::Int(101))])).is_none());
    }
}
