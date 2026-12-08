use std::collections::{BTreeMap, BTreeSet};

use cs_bot::proto::{QuestRewardEntry, QuestRewardKind};
use cs_formats::table::{RowRef, Value as Cell};
use cs_script::Value;
use cs_server::content::ContentBundle;

use super::{super::m8_exit::rules::Rules, Exit, Scenario};

pub(super) struct Oracle {
    rules: Rules,
    share_range: f64,
    monster_xp: u64,
    check_default_split: bool,
    thresholds: BTreeMap<u16, u64>,
    per_level: bool,
}

impl Oracle {
    pub fn new(content: &ContentBundle, scenario: &Scenario, exit: Exit, require_all: bool) -> Self {
        let profile = &content.profile;
        assert_eq!(profile.str("quests.kill_credit"), Some("party"));
        let share_range = profile.float("party.share_range").unwrap();
        if let Some(expected) = scenario.share_range {
            assert_eq!(share_range, expected);
        }
        let rules = Rules::load(content);
        let overridden = rules.is_scripted("experience");
        if !exit.milestone() && overridden {
            assert!(
                !require_all,
                "T-NQS-17 requires the default experience rule on this release"
            );
            eprintln!("T-NQS-17 skipped the default XP split assertion: this release overrides experience");
        }
        let monster = content.server_data.npc(scenario.monster).unwrap();
        let monster_xp = monster.combat.experience;
        assert!(overridden || monster_xp > 0);
        let thresholds: BTreeMap<u16, u64> = content
            .tables
            .get("levels")
            .into_iter()
            .flat_map(|table| table.rows())
            .map(|row| {
                (
                    uint(row.get("level")).try_into().unwrap(),
                    uint(row.get("experience")),
                )
            })
            .collect();
        Self {
            rules,
            share_range,
            monster_xp,
            check_default_split: !exit.milestone() && !overridden,
            thresholds,
            per_level: profile.str("level.experience_mode") == Some("per_level"),
        }
    }

    pub fn xp_gain(&self, (old_level, old_xp): (u16, u64), (level, xp): (u16, u64)) -> u64 {
        assert!(level >= old_level, "level fell from {old_level} to {level}");
        let mut total = xp;
        if self.per_level {
            // Each crossed threshold was spent on a level-up and is absent from SelfStats.
            for crossed in old_level..level {
                total = total.checked_add(self.thresholds[&crossed]).unwrap();
            }
        }
        total
            .checked_sub(old_xp)
            .expect("experience fell during an award")
    }

    pub fn awards(
        &self,
        exit: Exit,
        ids: [u64; 2],
        levels: [u16; 2],
        party: u32,
        args: &[Value],
    ) -> [u64; 2] {
        let [
            victim,
            Value::Int(total),
            Value::List(damagers),
            Value::List(parties),
        ] = args
        else {
            panic!("unexpected experience inputs {args:?}");
        };
        assert!(*total > 0);
        assert_eq!(
            victim
                .field("template")
                .unwrap()
                .field("experience")
                .unwrap()
                .as_int(),
            Some(self.monster_xp.try_into().unwrap())
        );
        let attackers = if exit.milestone() { &ids[..1] } else { &ids[..] };
        assert_eq!(damagers.len(), attackers.len());
        assert_eq!(
            damagers.iter().map(character).collect::<BTreeSet<_>>(),
            attackers.iter().copied().collect()
        );
        for entry in damagers {
            assert_eq!(entry.field("party").unwrap().as_int(), Some(party.into()));
            assert!(entry.field("damage").unwrap().as_int().unwrap() > 0);
        }
        let [group] = parties.as_slice() else {
            panic!("expected one party in {parties:?}")
        };
        assert_eq!(group.field("id").unwrap().as_int(), Some(party.into()));
        let Some(Value::List(members)) = group.field("members") else {
            panic!("no members in {group:?}")
        };
        assert_eq!(members.len(), ids.len());
        for (member, (id, level)) in members.iter().zip(ids.into_iter().zip(levels)) {
            assert_eq!(character(member), id);
            for key in ["online", "alive", "same_zone"] {
                assert_eq!(
                    member.field(key).unwrap().as_bool(),
                    Some(true),
                    "{key}: {member:?}"
                );
            }
            assert!(member.field("distance").unwrap().as_real().unwrap() <= self.share_range);
            assert_eq!(member.field("level").unwrap().as_int(), Some(level.into()));
        }

        // Use the captured inputs and a fresh copy of the zone's rule host.
        let Value::List(awards) = self.rules.evaluate("experience", args) else {
            panic!("release experience rule must return awards");
        };
        assert_eq!(awards.len(), ids.len());
        let shares = ids.map(|id| {
            let award = awards
                .iter()
                .find(|award| numeric_id(award, "player") == id)
                .unwrap_or_else(|| panic!("experience rule did not award character {id}"));
            u64::try_from(award.field("amount").unwrap().as_int().unwrap()).unwrap()
        });
        if self.check_default_split {
            let total_levels = levels.into_iter().map(u128::from).sum::<u128>();
            let expected = levels.map(|level| {
                u64::try_from((u128::from(self.monster_xp) * u128::from(level)).div_ceil(total_levels))
                    .unwrap()
            });
            assert_eq!(shares, expected, "T-NQS-17 default party XP split");
        }
        shares
    }
}

fn numeric_id(value: &Value, key: &str) -> u64 {
    value.field(key).unwrap().as_str().unwrap().parse().unwrap()
}

fn character(value: &Value) -> u64 {
    numeric_id(value, "id")
}

pub(super) fn list(cell: Option<Cell<'_>>) -> Vec<Cell<'_>> {
    match cell {
        Some(Cell::List(list)) => list.into_iter().collect(),
        other => panic!("expected a table list, got {other:?}"),
    }
}

pub(super) fn field<'a>(record: &Cell<'a>, key: &str) -> Option<Cell<'a>> {
    record
        .record_fields()?
        .find_map(|(name, value)| (name == key).then_some(value))
        .cloned()
}

pub(super) fn label(cell: Option<Cell<'_>>) -> &str {
    match cell {
        Some(Cell::Enum { name, .. } | Cell::Str(name) | Cell::Text(name)) => name,
        other => panic!("expected a table label, got {other:?}"),
    }
}

pub(super) fn uint(cell: Option<Cell<'_>>) -> u64 {
    match cell {
        Some(Cell::UInt(value)) => value,
        other => panic!("expected an unsigned table field, got {other:?}"),
    }
}

pub(super) struct Step {
    pub quest: u32,
    pub money: u64,
    pub xp: u64,
    pub rewards: Vec<QuestRewardEntry>,
}

impl Step {
    pub fn load(content: &ContentBundle, scenario: &Scenario, kill: bool) -> Self {
        let (quest, handin) = if kill {
            (scenario.kill_quest, scenario.kill_handin)
        } else {
            (scenario.item_quest, scenario.item_handin)
        };
        let row = content.tables["quests"].get(quest).unwrap();
        assert!(list(row.get("giver")).iter().any(|giver| {
            let template = Cell::UInt(scenario.giver.template.into());
            *giver == template || field(giver, "template") == Some(template)
        }));
        let steps: Vec<RowRef<'_>> = content.tables["quest_steps"]
            .rows()
            .filter(|row| uint(row.get("quest")) == u64::from(quest))
            .collect();
        let [step] = steps.as_slice() else {
            panic!("expected one step for {quest}")
        };
        assert_eq!(uint(step.get("step")), 1);
        assert_eq!(uint(step.get("variant")), 0);
        assert_eq!(uint(step.get("npc")), u64::from(handin.template));
        assert_eq!(step.get("auto_ready"), Some(Cell::Bool(true)));
        let kills = list(step.get("kills"));
        let needs = list(step.get("needs"));
        if kill {
            assert!(needs.is_empty() && kills.len() == 1 && scenario.kills > 0);
            assert_eq!(uint(field(&kills[0], "count")), u64::from(scenario.kills));
            assert_eq!(
                list(field(&kills[0], "templates")),
                [Cell::UInt(scenario.monster.into())]
            );
        } else {
            assert!(kills.is_empty() && needs.len() == 1 && scenario.item_count > 0);
            assert_eq!(label(field(&needs[0], "kind")), "item");
            assert_eq!(uint(field(&needs[0], "item")), u64::from(scenario.item));
            assert_eq!(uint(field(&needs[0], "count")), u64::from(scenario.item_count));
            assert_eq!(field(&needs[0], "consume"), Some(Cell::Bool(true)));
        }
        let mut xp = 0;
        let mut money = 0;
        let rewards = list(step.get("rewards"))
            .iter()
            .map(|reward| {
                assert_eq!(uint(field(reward, "pick")), 0);
                let Some(Cell::Int(count)) = field(reward, "count") else {
                    panic!("missing reward count")
                };
                let count = u64::try_from(count).expect("exit fixture requires literal rewards");
                let kind = match label(field(reward, "kind")) {
                    "experience" => {
                        xp += count;
                        QuestRewardKind::Experience
                    }
                    "money" => {
                        money += count;
                        QuestRewardKind::Money
                    }
                    other => panic!("unexpected exit quest reward {other}"),
                };
                QuestRewardEntry { kind, count, item: 0 }
            })
            .collect();
        assert!(
            xp > 0 && money > 0,
            "exit quest {quest} needs XP and money rewards"
        );
        Self {
            quest,
            money,
            xp,
            rewards,
        }
    }
}
