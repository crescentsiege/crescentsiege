use cs_profile::engine::entities::{npc_cast_action, npc_heal_action};
use cs_profile::{Profile, ProfileValue};

use crate::content::ContentError;

use super::navigation::{distance, horizontal, xz};

#[derive(Debug)]
pub(in crate::zone) struct Settings {
    pub(super) think_interval: f64,
    pub(super) corpse_time: f64,
    pub(super) respawn_min: f64,
    pub(super) respawn_substitute: f64,
    pub(super) activity_region: f64,
    pub(super) activity_refresh: f64,
    pub(super) assist_search_regions: bool,
    pub(in crate::zone) min_span: f64,
    pub(super) whole_metres: bool,
    pub(super) placement_tries: u16,
    pub(super) step_time: f64,
    /// WLD-080 (Q-1560): how clients draw NPC steps (`entities.npc_pace` and ENT-031/ENT-032's keys).
    pub(in crate::zone) pace: super::Pace,
    pub(super) chase_slots: u16,
    pub(super) move_on_failed_chase: bool,
    pub(super) reserve_chase_slots: bool,
    pub(super) chase_gap: f64,
    pub(super) route_max_cells: usize,
    pub(super) reach_truncate: bool,
    pub(super) reach_less_radius: bool,
    pub(super) ranged_reach: f64,
    pub(super) melee_reach: f64,
    pub(super) search_extra: f64,
    pub(super) react_extra: f64,
    pub(super) react_max: f64,
    pub(super) react_fight_factor: f64,
    pub(super) ranged_vs_npc: bool,
    pub(in crate::zone) skill_mp: bool,
    pub(in crate::zone) cast_min: f64,
    pub(in crate::zone) cast_interruptible: bool,
    pub(super) cast_action: u16,
    pub(super) heal_action: u16,
    pub(super) heal_threshold: f64,
    pub(super) leash_from: LeashFrom,
    /// WLD-060 (Q-1455): `npc.distance = horizontal`.
    pub(super) horizontal_distance: bool,
    pub(super) return_home: bool,
    pub(super) return_heal: bool,
    pub(super) ignore_gm: bool,
    pub(super) ignore_protected: bool,
    pub(super) guard_players_first: bool,
    pub(super) region_block: bool,
    pub(super) farthest: bool,
    pub(super) filter_late: bool,
    pub(super) forget_on_empty: bool,
    pub(super) day_start: f64,
    pub(super) day_end: f64,
    pub(super) wander: Wander,
}

#[derive(Debug)]
pub(super) struct Wander {
    pub(super) cycle_origin: bool,
    pub(super) needs_search_range: bool,
    pub(super) player_radius: f64,
    pub(super) return_every: u64,
    pub(super) quadrant: Option<[f64; 2]>,
    pub(super) offset_min: f64,
    pub(super) offset_max: f64,
    pub(super) max_from_home: f64,
    pub(super) cut_to: f64,
    pub(super) max_goal: f64,
    /// WLD-054 step 4 (Q-1458): `wander.route = outside_area`.
    pub(super) route_outside_area: bool,
}

/// WLD-061: what the NPC's leash is measured from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LeashFrom {
    Home,
    Target,
    /// Q-1456: walk-grid cells around the NPC and the distance to its chase point.
    ChasePoint,
}

impl Settings {
    /// WLD-060 (Q-1455): the NPC distance between two positions, 3D or horizontal by `npc.distance`.
    pub(in crate::zone) fn distance(&self, a: [f32; 3], b: [f32; 3]) -> f64 {
        if self.horizontal_distance {
            horizontal(xz(a), xz(b))
        } else {
            distance(a, b)
        }
    }
}

impl Settings {
    pub(in crate::zone) fn load(profile: &Profile) -> Result<Self, ContentError> {
        let missing = |name| ContentError::Profile(format!("missing or invalid NPC setting {name}"));
        let number = |key| profile.float(key).ok_or_else(|| missing(key));
        let integer = |key| profile.int(key).ok_or_else(|| missing(key));
        let boolean = |key| profile.bool(key).ok_or_else(|| missing(key));
        let choice = |key, name| profile.str(key).map(|s| s == name).ok_or_else(|| missing(key));
        let as_u16 = |key| u16::try_from(integer(key)?).map_err(|_| missing(key));
        let quadrant = if choice("wander.direction", "quadrant")? {
            let Some([ProfileValue::Int(x), ProfileValue::Int(z)]) = profile.list("wander.quadrant") else {
                return Err(missing("wander.quadrant"));
            };
            Some([*x as f64, *z as f64])
        } else {
            None
        };
        Ok(Self {
            corpse_time: number("npc.corpse_time")?,
            respawn_min: number("spawn.respawn_min")?,
            respawn_substitute: number("spawn.respawn_substitute")?,
            think_interval: number("npc.think_interval")?,
            activity_region: number("npc.activity_region")?,
            activity_refresh: number("npc.activity_refresh")?,
            assist_search_regions: boolean("npc.assist_search_regions")?,
            min_span: number("spawn.min_span")?,
            whole_metres: boolean("spawn.whole_metres")?,
            placement_tries: as_u16("spawn.placement_tries")?,
            step_time: number("npc.step_time")?,
            pace: super::Pace::load(profile),
            chase_slots: as_u16("npc.chase_slots")?,
            move_on_failed_chase: boolean("npc.move_on_failed_chase")?,
            reserve_chase_slots: boolean("npc.reserve_chase_slots")?,
            chase_gap: number("npc.chase_gap")?,
            route_max_cells: usize::try_from(integer("npc.route_max_cells")?)
                .map_err(|_| missing("npc.route_max_cells"))?,
            reach_truncate: boolean("npc.reach_truncate")?,
            reach_less_radius: boolean("npc.reach_less_radius")?,
            ranged_reach: number("npc.ranged_reach")?,
            melee_reach: number("npc.melee_reach")?,
            search_extra: number("leash.search_extra")?,
            react_extra: number("leash.react_extra")?,
            react_max: number("leash.react_max")?,
            react_fight_factor: number("npc.react_fight_factor")?,
            ranged_vs_npc: boolean("npc.ranged_vs_npc")?,
            skill_mp: boolean("npc.skill_mp")?,
            cast_min: number("npc.cast_min")?,
            cast_interruptible: boolean("npc.cast_interruptible")?,
            cast_action: npc_cast_action(profile),
            heal_action: npc_heal_action(profile),
            heal_threshold: number("npc.heal_threshold")?,
            leash_from: match profile.str("npc.leash_from") {
                Some("home") => LeashFrom::Home,
                Some("target") => LeashFrom::Target,
                Some("chase_point") => LeashFrom::ChasePoint,
                _ => return Err(missing("npc.leash_from")),
            },
            horizontal_distance: choice("npc.distance", "horizontal")?,
            return_home: choice("npc.give_up", "return")?,
            return_heal: boolean("npc.return_heal")?,
            ignore_gm: boolean("npc.ignore_gm")?,
            ignore_protected: boolean("npc.ignore_protected")?,
            guard_players_first: boolean("npc.guard_players_first")?,
            region_block: choice("npc.search_scope", "region_block")?,
            farthest: choice("npc.search_pick", "farthest")?,
            filter_late: boolean("npc.search_filter_late")?,
            forget_on_empty: boolean("npc.forget_on_empty_search")?,
            day_start: number("npc.day_start")?,
            day_end: number("npc.day_end")?,
            wander: Wander {
                cycle_origin: choice("wander.origin", "cycle")?,
                needs_search_range: boolean("wander.needs_search_range")?,
                player_radius: number("wander.player_radius")?,
                return_every: u64::from(as_u16("wander.return_every")?),
                quadrant,
                offset_min: number("wander.offset_min")?,
                offset_max: number("wander.offset_max")?,
                max_from_home: number("wander.max_from_home")?,
                cut_to: number("wander.cut_to")?,
                max_goal: number("wander.max_goal")?,
                route_outside_area: choice("wander.route", "outside_area")?,
            },
        })
    }
}
