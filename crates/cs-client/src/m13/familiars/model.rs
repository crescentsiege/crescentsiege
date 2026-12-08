use std::collections::{BTreeMap, BTreeSet};

use crate::{
    items::core::Place,
    session::{
        m13::{
            CompanionCode, CompanionCommand, CompanionGoneReason, CompanionStanceReason, FamiliarRecord,
            Stance,
        },
        messages::{CompanionRole, EntityId, EntityStatus, ServerMessage},
    },
};

pub(crate) fn record_updates(
    held: &mut BTreeMap<u64, FamiliarRecord>,
    full: bool,
    records: &[FamiliarRecord],
    removed: &[u64],
) {
    if full {
        held.clear();
    }
    held.extend(records.iter().map(|record| (record.serial, record.clone())));
    for serial in removed {
        held.remove(serial);
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) enum Page {
    #[default]
    State,
    Items,
    Skills,
}

impl Page {
    pub(super) const ALL: [Self; 3] = [Self::State, Self::Items, Self::Skills];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::State => "state",
            Self::Items => "items",
            Self::Skills => "skills",
        }
    }

    pub(super) fn window(self) -> &'static str {
        match self {
            Self::State => "familiar_state",
            Self::Items => "familiar_items",
            Self::Skills => "familiar_skills",
        }
    }
}

#[derive(Debug)]
pub(crate) struct Companion {
    pub role: CompanionRole,
    pub kind: u16,
    pub serial: Option<u64>,
    pub name: String,
    pub level: u16,
    pub stance: Stance,
    pub stances: Vec<Stance>,
    pub hp: [u32; 2],
    pub mp: [u32; 2],
    pub satiety: Option<u16>,
    pub progress: Option<u16>,
    pub attack: u32,
    pub defence: u32,
    pub resists: Vec<u16>,
    pub target: Option<EntityId>,
    pub statuses: Vec<EntityStatus>,
    vitals_seen: bool,
    arrival: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Dock {
    Above,
    Below,
    Left,
    Right,
}

impl Dock {
    const TARGET: &str = "hotkey_bar";

    pub(super) fn from_setting(value: &toml::Value) -> Option<Self> {
        if value.get("to")?.as_str()? != Self::TARGET {
            return None;
        }
        match value.get("side")?.as_str()? {
            "above" => Some(Self::Above),
            "below" => Some(Self::Below),
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            _ => None,
        }
    }

    pub(super) fn setting(self) -> toml::Value {
        let side = match self {
            Self::Above => "above",
            Self::Below => "below",
            Self::Left => "left",
            Self::Right => "right",
        };
        toml::Value::Table(toml::Table::from_iter([
            ("to".into(), toml::Value::String(Self::TARGET.into())),
            ("side".into(), toml::Value::String(side.into())),
        ]))
    }
}

#[derive(Debug, Default)]
pub(crate) struct Familiars {
    companions: BTreeMap<EntityId, Companion>,
    arrival: u64,
    pub(crate) own: Option<EntityId>,
    pub(super) commands: Option<EntityId>,
    pub(super) page: Page,
    pub(super) skill_page: usize,
    pub(super) bar_layout: usize,
    pub(super) bar_restored: bool,
    pub(super) dock: Option<Dock>,
    pub(super) bar_drag_origin: Option<[i32; 2]>,
    pub(super) slots: [Option<u32>; 16],
    pub(super) automatic: BTreeSet<usize>,
    pub(super) cast_requests: Vec<(u32, Option<EntityId>, bool)>,
    pub(crate) pending_skill: Option<(u32, f64)>,
    pub(super) next_automatic: f64,
    pub(super) drag_skill: Option<(Option<usize>, u32)>,
    pub(crate) cooldowns: crate::skills::cooldown::Cooldowns,
    pub(super) last_bars: [Option<i32>; 4],
    pub(super) skill_hover: Option<u32>,
    pub(super) feed: Option<(Place, u64)>,
    pub(super) feeding: Option<(u16, EntityId)>,
    pub(super) loot_filter: Option<(bool, u64)>,
    pub(super) balloons: BTreeMap<EntityId, super::speech::Balloon>,
    pub(super) speaking: Option<(EntityId, u32, f64)>,
    pub(super) idle_since: Option<f64>,
}

pub(super) enum Change {
    None,
    Summoned(bool),
    Gone(CompanionGoneReason),
    Vitals { hp: i64, mp: i64, low: bool },
    Stance(Stance),
}

impl Familiars {
    pub(super) fn companion(&self, id: EntityId) -> Option<&Companion> {
        self.companions.get(&id)
    }

    pub(crate) fn own(&self) -> Option<&Companion> {
        self.companion(self.own?)
    }

    pub(super) fn command_target(
        &self,
        selected: Option<EntityId>,
        command: CompanionCommand,
        stance: Option<Stance>,
    ) -> Option<EntityId> {
        if let Some(selected) = selected.filter(|id| self.companions.contains_key(id)) {
            return Some(selected);
        }
        if let Some((&id, _)) = self
            .companions
            .iter()
            .filter(|(_, pet)| {
                pet.role == CompanionRole::Guard
                    && (command == CompanionCommand::Dismiss
                        || stance.is_some_and(|stance| pet.stances.contains(&stance)))
            })
            .max_by_key(|(_, pet)| pet.arrival)
        {
            return Some(id);
        }
        self.own
    }

    pub(super) fn observe(&mut self, message: &ServerMessage, threshold: u32, quiet: &[&str]) -> Change {
        match message {
            ServerMessage::CompanionInfo {
                id,
                role,
                kind,
                serial,
                name,
                level,
                stance,
                stances,
                hp,
                hp_max,
                mp,
                mp_max,
                satiety,
                progress,
                attack,
                defence,
                resists,
                replaced,
                ..
            } => {
                self.arrival += 1;
                self.companions.insert(
                    *id,
                    Companion {
                        role: *role,
                        kind: *kind,
                        serial: *serial,
                        name: name.to_string(),
                        level: *level,
                        stance: *stance,
                        stances: stances.clone(),
                        hp: [*hp, *hp_max],
                        mp: [*mp, *mp_max],
                        satiety: *satiety,
                        progress: *progress,
                        attack: *attack,
                        defence: *defence,
                        resists: resists.clone(),
                        target: None,
                        statuses: Vec::new(),
                        vitals_seen: false,
                        arrival: self.arrival,
                    },
                );
                if *role == CompanionRole::Familiar {
                    if let Some(old) = self.own.replace(*id).filter(|old| old != id) {
                        self.companions.remove(&old);
                        if self.commands == Some(old) {
                            self.commands = None;
                        }
                    }
                    self.skill_page = 0;
                    self.feed = None;
                    self.feeding = None;
                    self.loot_filter = None;
                    return Change::Summoned(*replaced);
                }
            }
            ServerMessage::CompanionGone { id, reason, .. } => {
                self.companions.remove(id);
                if self.commands == Some(*id) {
                    self.commands = None;
                }
                if self.own == Some(*id) {
                    self.own = None;
                    self.feed = None;
                    self.feeding = None;
                    self.idle_since = None;
                    return Change::Gone(*reason);
                }
            }
            ServerMessage::CompanionVitals {
                id,
                hp,
                hp_max,
                mp,
                mp_max,
                satiety,
            } => {
                if let Some(pet) = self.companions.get_mut(id) {
                    let low = below([*hp, *hp_max], threshold) && !below(pet.hp, threshold);
                    let delta = if pet.vitals_seen {
                        [
                            i64::from(*hp) - i64::from(pet.hp[0]),
                            i64::from(*mp) - i64::from(pet.mp[0]),
                        ]
                    } else {
                        [0; 2]
                    };
                    pet.vitals_seen = true;
                    pet.hp = [*hp, *hp_max];
                    pet.mp = [*mp, *mp_max];
                    if satiety.is_some() {
                        pet.satiety = *satiety;
                    }
                    if self.own == Some(*id) {
                        return Change::Vitals {
                            hp: delta[0],
                            mp: delta[1],
                            low,
                        };
                    }
                }
            }
            ServerMessage::FamiliarProgress {
                id,
                level,
                progress,
                attack,
                defence,
                resists,
                ..
            } => {
                if let Some(pet) = self.companions.get_mut(id) {
                    pet.level = *level;
                    pet.progress = Some(*progress);
                    pet.attack = *attack;
                    pet.defence = *defence;
                    pet.resists.clone_from(resists);
                }
            }
            ServerMessage::CompanionStanceChanged { id, stance, reason } => {
                let changed = self.set_stance(*id, *stance);
                if changed && !quiet.contains(&stance_reason(*reason)) {
                    return Change::Stance(*stance);
                }
            }
            ServerMessage::CompanionCommandResult {
                companion: Some(id),
                code: CompanionCode::Ok,
                stance,
                command,
                ..
            } => {
                if *command == CompanionCommand::Dismiss && self.commands == Some(*id) {
                    self.commands = None;
                }
                if let Some(stance) = stance
                    && self.set_stance(*id, *stance)
                {
                    return Change::Stance(*stance);
                }
            }
            ServerMessage::CompanionTarget { id, target } => {
                if let Some(pet) = self.companions.get_mut(id) {
                    pet.target = *target;
                }
            }
            ServerMessage::EntityStatuses { id, statuses } => {
                if let Some(pet) = self.companions.get_mut(id) {
                    pet.statuses.clone_from(statuses);
                }
            }
            _ => {}
        }
        Change::None
    }

    pub(super) fn feed_result(&mut self, seq: u16, satiety: Option<u16>) -> bool {
        let Some((_, id)) = self.feeding.take_if(|(pending, _)| *pending == seq) else {
            return false;
        };
        if let Some(pet) = self.companions.get_mut(&id)
            && satiety.is_some()
        {
            pet.satiety = satiety;
        }
        true
    }

    fn set_stance(&mut self, id: EntityId, stance: Stance) -> bool {
        self.companions
            .get_mut(&id)
            .is_some_and(|pet| std::mem::replace(&mut pet.stance, stance) != stance)
    }
}

fn below([current, max]: [u32; 2], threshold: u32) -> bool {
    u64::from(current) * 100 < u64::from(max) * u64::from(threshold)
}

pub(super) const STANCES: &[(Stance, &str)] = &[
    (Stance::Assist, "assist"),
    (Stance::Protect, "protect"),
    (Stance::Loot, "loot"),
    (Stance::Hide, "hide"),
    (Stance::Guard, "guard"),
    (Stance::Hold, "hold"),
    (Stance::Watch, "watch"),
    (Stance::Formation, "formation"),
    (Stance::Rest, "rest"),
];

pub(super) fn stance_name(value: Stance) -> &'static str {
    STANCES
        .iter()
        .find_map(|&(stance, name)| (stance == value).then_some(name))
        .unwrap_or("unknown")
}

pub(super) fn parse_stance(name: &str) -> Option<Stance> {
    STANCES
        .iter()
        .find_map(|&(stance, key)| (key == name).then_some(stance))
}

fn stance_reason(reason: CompanionStanceReason) -> &'static str {
    match reason {
        CompanionStanceReason::Rule => "rule",
        CompanionStanceReason::Supply => "supply",
        CompanionStanceReason::Owner => "owner",
        CompanionStanceReason::Unknown(_) => "other",
    }
}

pub(super) fn gone_reason(reason: CompanionGoneReason) -> &'static str {
    match reason {
        CompanionGoneReason::Dismissed => "dismissed",
        CompanionGoneReason::Died => "died",
        CompanionGoneReason::Expired => "expired",
        CompanionGoneReason::Unequipped => "unequipped",
        CompanionGoneReason::OwnerDied => "owner_died",
        CompanionGoneReason::Zone => "zone",
        CompanionGoneReason::Replaced => "replaced",
        CompanionGoneReason::Logout => "logout",
        CompanionGoneReason::Gm => "gm",
        CompanionGoneReason::Other | CompanionGoneReason::Unknown(_) => "other",
    }
}

pub(super) fn code_name(code: CompanionCode) -> &'static str {
    match code {
        CompanionCode::Ok => "ok",
        CompanionCode::None => "none",
        CompanionCode::Limit => "limit",
        CompanionCode::TooFar => "too_far",
        CompanionCode::NotAllowed => "not_allowed",
        CompanionCode::Stance => "stance",
        CompanionCode::NoSupply => "no_supply",
        CompanionCode::Dead => "dead",
        CompanionCode::Busy => "busy",
        CompanionCode::Hungry => "hungry",
        CompanionCode::NoTarget => "no_target",
        CompanionCode::Other | CompanionCode::Unknown(_) => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_snapshot_delta_and_removal() {
        let record = |serial, level| FamiliarRecord {
            serial,
            level,
            kind: 1,
            name: "Pip".into(),
            progress: 0,
            satiety: 10000,
        };
        let mut records = BTreeMap::new();
        record_updates(&mut records, true, &[record(1, 1), record(2, 3)], &[]);
        record_updates(&mut records, false, &[record(1, 2)], &[2]);
        assert_eq!(records.values().collect::<Vec<_>>(), [&record(1, 2)]);
        record_updates(&mut records, true, &[record(3, 4)], &[]);
        assert!(!records.contains_key(&1));
    }

    fn info(id: EntityId, satiety: Option<u16>) -> ServerMessage {
        ServerMessage::CompanionInfo {
            id,
            role: CompanionRole::Familiar,
            kind: 1,
            serial: Some(u64::from(id)),
            name: "Pip".into(),
            level: 2,
            stance: Stance::Assist,
            stances: vec![Stance::Assist, Stance::Protect],
            hp: 80,
            hp_max: 100,
            mp: 10,
            mp_max: 20,
            satiety,
            progress: Some(1250),
            attack: 4,
            defence: 3,
            resists: vec![2],
            expires: None,
            replaced: id != 1,
        }
    }

    #[test]
    fn companion_replacement_clears_staged_feed_and_ignores_stale_replies() {
        let mut model = Familiars::default();
        assert!(matches!(
            model.observe(&info(1, Some(5000)), 30, &[]),
            Change::Summoned(false)
        ));
        model.feed = Some(((1, 0), 88));
        model.feeding = Some((7, 1));
        assert!(matches!(
            model.observe(&info(2, None), 30, &[]),
            Change::Summoned(true)
        ));
        assert!(model.feed.is_none());
        assert!(!model.feed_result(7, Some(5250)));
        assert!(matches!(
            model.observe(
                &ServerMessage::CompanionGone {
                    id: 1,
                    serial: Some(1),
                    reason: CompanionGoneReason::Replaced
                },
                30,
                &[]
            ),
            Change::None
        ));
        assert_eq!(model.own, Some(2));
        assert_eq!(model.own().and_then(|pet| pet.satiety), None);
    }

    #[test]
    fn companion_updates_preserve_optional_vitals_and_suppress_duplicate_stance_line() {
        let mut model = Familiars::default();
        model.observe(&info(1, Some(5000)), 30, &[]);
        let vitals = |hp| ServerMessage::CompanionVitals {
            id: 1,
            hp,
            hp_max: 100,
            mp: 10,
            mp_max: 20,
            satiety: None,
        };
        assert!(matches!(
            model.observe(&vitals(30), 30, &[]),
            Change::Vitals {
                hp: 0,
                mp: 0,
                low: false
            }
        ));
        assert!(matches!(
            model.observe(&vitals(29), 30, &[]),
            Change::Vitals {
                hp: -1,
                mp: 0,
                low: true
            }
        ));
        assert!(matches!(
            model.observe(&vitals(28), 30, &[]),
            Change::Vitals {
                hp: -1,
                mp: 0,
                low: false
            }
        ));
        assert_eq!(model.own().and_then(|pet| pet.satiety), Some(5000));
        assert!(matches!(
            model.observe(
                &ServerMessage::CompanionStanceChanged {
                    id: 1,
                    stance: Stance::Protect,
                    reason: CompanionStanceReason::Rule
                },
                30,
                &["rule"]
            ),
            Change::None
        ));
        assert!(matches!(
            model.observe(
                &ServerMessage::CompanionCommandResult {
                    seq: 0,
                    companion: Some(1),
                    command: CompanionCommand::Stance,
                    code: CompanionCode::Ok,
                    stance: Some(Stance::Protect),
                    detail: None,
                },
                30,
                &[]
            ),
            Change::None
        ));
        assert_eq!(model.own().map(|pet| pet.stance), Some(Stance::Protect));
    }

    #[test]
    fn low_health_boundary_checks_large_vitals() {
        assert!(!below([30, 100], 30));
        assert!(below([29, 100], 30));
        assert!(!below([u32::MAX, u32::MAX], 100));
        assert!(!below([0, 0], 30));
    }
}
