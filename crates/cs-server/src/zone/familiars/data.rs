use std::collections::BTreeMap;

use cs_formats::table::{RowRef, Value};
use cs_profile::{Profile, ProfileValue, engine::companion_tables::COMPANION_KINDS};
use cs_proto::{CompanionRole, Stance};

use crate::{content::ContentBundle, data::NpcDefinition};

#[derive(Debug)]
pub(super) struct Kind {
    pub(super) id: u16,
    pub(super) key: String,
    pub(super) role: CompanionRole,
    pub(super) template: u32,
    pub(super) item: Option<u32>,
    pub(super) stances: Vec<Stance>,
    pub(super) stance: Stance,
    pub(super) level_max: u16,
    pub(super) base: [u32; 4],
    pub(super) growth: [u64; 4],
    pub(super) resists: Vec<u16>,
    pub(super) resists_growth: u64,
    pub(super) attack_range: f32,
    pub(super) attack_interval: f32,
    pub(super) search_range: f32,
    pub(super) speed: f32,
    pub(super) follow_distance: f32,
    pub(super) regen: f32,
}

#[derive(Clone, Debug)]
pub(in crate::zone) struct Stats {
    pub(in crate::zone) hp: u32,
    pub(in crate::zone) mp: u32,
    pub(in crate::zone) attack: u32,
    pub(in crate::zone) defence: u32,
    pub(in crate::zone) resists: Vec<u16>,
    pub(in crate::zone) attack_range: f32,
    pub(in crate::zone) attack_interval: f32,
    pub(in crate::zone) search_range: f32,
    pub(in crate::zone) speed: f32,
}

impl Kind {
    fn from_row(row: RowRef<'_>) -> Option<Self> {
        let role = match row.get("role")? {
            Value::Enum { name: "familiar", .. } => CompanionRole::Familiar,
            Value::Enum { name: "guard", .. } => CompanionRole::Guard,
            _ => return None,
        };
        let stances: Vec<_> = match row.get("stances") {
            Some(Value::List(list)) => list.into_iter().filter_map(stance_cell).collect(),
            _ if role == CompanionRole::Familiar => vec![Stance::Assist, Stance::Protect, Stance::Loot],
            _ => vec![
                Stance::Hide,
                Stance::Guard,
                Stance::Hold,
                Stance::Watch,
                Stance::Formation,
                Stance::Rest,
            ],
        };
        let stance = row
            .get("stance")
            .and_then(stance_cell)
            .or_else(|| {
                (role == CompanionRole::Guard && stances.contains(&Stance::Guard)).then_some(Stance::Guard)
            })
            .or_else(|| stances.first().copied())?;
        let uint = |name| row.get(name).and_then(uint_cell);
        let float = |name| match row.get(name) {
            Some(Value::F32(value)) => value,
            _ => 0.0,
        };
        let scaled = |name| (f64::from(float(name)) * 10_000.0).round() as u64;
        let resists = match row.get("resists") {
            Some(Value::List(values)) => values
                .into_iter()
                .filter_map(uint_cell)
                .map(|n| n as u16)
                .collect(),
            _ => Vec::new(),
        };
        Some(Self {
            id: u16::try_from(uint("id")?).ok()?,
            key: match row.get("key")? {
                Value::Str(key) => key.to_owned(),
                _ => return None,
            },
            role,
            template: uint("template")?,
            item: uint("item"),
            stances,
            stance,
            level_max: uint("level_max")? as u16,
            base: ["hp", "mp", "attack", "defence"].map(|name| uint(name).unwrap_or_default()),
            growth: ["hp_level", "mp_level", "attack_level", "defence_level"].map(scaled),
            resists,
            resists_growth: scaled("resists_level"),
            attack_range: float("attack_range"),
            attack_interval: float("attack_interval"),
            search_range: float("search_range"),
            speed: float("speed"),
            follow_distance: float("follow_distance"),
            regen: float("regen"),
        })
    }

    pub(super) fn stats(&self, npc: NpcDefinition<'_>, level: u16, equipment: [i64; 2]) -> Stats {
        let levels = u64::from(level.saturating_sub(1));
        let fallbacks = [
            npc.combat.hp_max,
            npc.combat.mp_max,
            npc.combat.attack.max(0) as u32,
            npc.combat.defence.max(0) as u32,
        ];
        let [hp, mp, attack, defence] = std::array::from_fn(|index| {
            let base = self.base.get(index).copied().unwrap_or_default();
            let base = if base == 0 {
                fallbacks.get(index).copied().unwrap_or_default()
            } else {
                base
            };
            let growth = self.growth.get(index).copied().unwrap_or_default();
            base.saturating_add((growth * levels / 10_000) as u32)
        });
        let [attack_bonus, defence_bonus] = equipment;
        let fallback = |value, default| if value == 0.0 { default } else { value };
        let with_bonus = |base: u32, bonus: i64| {
            i64::from(base)
                .saturating_add(bonus)
                .clamp(0, i64::from(u32::MAX)) as u32
        };
        Stats {
            hp,
            mp,
            attack: with_bonus(attack, attack_bonus),
            defence: with_bonus(defence, defence_bonus),
            resists: self
                .resists
                .iter()
                .map(|base| {
                    base.saturating_add(
                        u16::try_from(self.resists_growth * levels / 10_000).unwrap_or(u16::MAX),
                    )
                })
                .collect(),
            attack_range: fallback(self.attack_range, npc.combat.attack_range),
            attack_interval: fallback(self.attack_interval, npc.combat.attack_interval),
            search_range: fallback(self.search_range, npc.combat.search_range),
            speed: fallback(self.speed, npc.template.run_speed),
        }
    }
}

fn uint_cell(value: Value<'_>) -> Option<u32> {
    match value {
        Value::UInt(n) => u32::try_from(n).ok(),
        _ => None,
    }
}

fn stance_cell(value: Value<'_>) -> Option<Stance> {
    match value {
        Value::Enum { name, .. } => stance(name),
        _ => None,
    }
}

pub(super) fn stance(name: &str) -> Option<Stance> {
    Some(match name {
        "assist" => Stance::Assist,
        "protect" => Stance::Protect,
        "loot" => Stance::Loot,
        "hide" => Stance::Hide,
        "guard" => Stance::Guard,
        "hold" => Stance::Hold,
        "watch" => Stance::Watch,
        "formation" => Stance::Formation,
        "rest" => Stance::Rest,
        _ => return None,
    })
}

pub(super) fn stance_name(stance: Stance) -> &'static str {
    match stance {
        Stance::Assist => "assist",
        Stance::Protect => "protect",
        Stance::Loot => "loot",
        Stance::Hide => "hide",
        Stance::Guard => "guard",
        Stance::Hold => "hold",
        Stance::Watch => "watch",
        Stance::Formation => "formation",
        Stance::Rest => "rest",
    }
}

#[derive(Debug)]
pub(in crate::zone) struct Settings {
    pub(super) kinds: BTreeMap<u16, Kind>,
    pub(super) slot: Option<u8>,
    pub(super) zones: Vec<u16>,
    pub(super) guards_max: usize,
    pub(super) loot_supply: Option<cs_profile::items::condition::Condition>,
    pub(super) loot_fallback: Stance,
    pub(super) loot_range: f64,
    pub(super) owner_range: f64,
    pub(super) loot_interval: f64,
    pub(super) loot_consumes: u16,
    pub(super) guard_dismiss_on_death: bool,
    pub(super) familiar_dismiss_on_death: bool,
    pub(super) follow_zone: bool,
    pub(super) summon_at_login: bool,
    pub(super) revive_hp: u8,
    pub(super) revive_delay: f64,
    pub(super) flush: f64,
    pub(super) experience_percent: u16,
    pub(super) death_loss: u8,
    pub(super) satiety_start: u16,
    pub(super) satiety_decay: u16,
    pub(super) hungry_refuses: bool,
    pub(super) max_per_character: usize,
    pub(super) name_filter: cs_formats::strings::player::NameFilter,
    pub(super) name_max: usize,
    pub(super) name_ascii: bool,
    pub(super) unique_names: bool,
    pub(super) spawn_offset: f32,
    pub(super) formation_offset: [f32; 2],
    pub(in crate::zone) leash: f64,
    pub(super) command_range: f64,
    pub(in crate::zone) monsters_search: bool,
    pub(super) rest_factor: f64,
    pub(super) corpse_time: f64,
    pub(super) speech_interval: f64,
}

impl Settings {
    pub(in crate::zone) fn load(content: &ContentBundle) -> Self {
        let profile: &Profile = &content.profile;
        let int = |key| profile.int(key).unwrap_or_default();
        let float = |key| profile.float(key).unwrap_or_default();
        let flag = |key| profile.bool(key).unwrap_or_default();
        let formation_offset = match profile.list("companions.formation_offset") {
            Some([ProfileValue::Float(right), ProfileValue::Float(forward)]) => {
                [*right as f32, *forward as f32]
            }
            _ => [-2.0, -2.0],
        };
        Self {
            kinds: content
                .tables
                .get(COMPANION_KINDS)
                .into_iter()
                .flat_map(|table| table.rows())
                .filter_map(Kind::from_row)
                .map(|kind| (kind.id, kind))
                .collect(),
            slot: profile
                .int("familiars.slot")
                .and_then(|slot| u8::try_from(slot).ok()),
            zones: profile
                .list("familiars.zones")
                .into_iter()
                .flatten()
                .filter_map(|value| match value {
                    ProfileValue::Int(zone) => u16::try_from(*zone).ok(),
                    _ => None,
                })
                .collect(),
            guards_max: int("guards.max") as usize,
            loot_supply: profile
                .str("familiars.loot_supply")
                .filter(|text| !text.is_empty())
                .and_then(|text| {
                    crate::inventory::profile::parse_condition(
                        text,
                        profile,
                        &content.inventory.props,
                        content.tables.get("stats").map(std::sync::Arc::as_ref),
                    )
                    .ok()
                }),
            loot_fallback: profile
                .str("familiars.loot_fallback")
                .and_then(stance)
                .unwrap_or(Stance::Protect),
            loot_range: float("familiars.loot_range"),
            owner_range: float("familiars.owner_range"),
            loot_interval: float("familiars.loot_interval"),
            loot_consumes: int("familiars.loot_consumes") as u16,
            guard_dismiss_on_death: flag("guards.dismiss_on_owner_death"),
            familiar_dismiss_on_death: flag("familiars.dismiss_on_owner_death"),
            follow_zone: flag("familiars.follow_zone"),
            summon_at_login: flag("familiars.summon_at_login"),
            revive_hp: int("familiars.revive_hp") as u8,
            revive_delay: float("familiars.revive_delay"),
            flush: float("familiars.flush"),
            experience_percent: int("familiars.experience_percent") as u16,
            death_loss: int("familiars.death_loss") as u8,
            satiety_start: int("familiars.satiety_start") as u16,
            satiety_decay: int("familiars.satiety_decay") as u16,
            hungry_refuses: flag("familiars.hungry_refuses"),
            max_per_character: int("familiars.max_per_character") as usize,
            name_filter: content.name_filter(),
            name_max: int("familiars.name_max") as usize,
            name_ascii: profile.str("familiars.name_chars") == Some("ascii"),
            unique_names: flag("familiars.unique_names"),
            spawn_offset: float("companions.spawn_offset") as f32,
            formation_offset,
            leash: float("companions.leash"),
            command_range: float("companions.command_range"),
            monsters_search: flag("companions.monsters_search"),
            rest_factor: float("companions.rest_factor"),
            corpse_time: float("companions.corpse_time"),
            speech_interval: float("companions.speech_interval"),
        }
    }
}
