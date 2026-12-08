use cs_formats::table::Value;
use cs_profile::{Profile, ProfileValue};

#[derive(Debug, Default, Clone)]
pub struct Form {
    pub look: Option<u32>,
    pub speed: f32,
    pub camera_max: f32,
    pub turn_probe: f32,
    pub move_locked: bool,
    pub turn_locked: bool,
    pub ignore_characters: bool,
    pub platform: bool,
    pub disabled: Vec<String>,
}

impl Form {
    pub fn from_row(row: cs_formats::table::RowRef<'_>) -> Self {
        let float = |key| match row.get(key) {
            Some(Value::F32(value)) => value,
            _ => 0.0,
        };
        let flag = |key| matches!(row.get(key), Some(Value::Bool(true)));
        let disabled = match row.get("disabled") {
            Some(Value::List(values)) => values
                .iter()
                .filter_map(|value| match value {
                    Value::Str(name) => Some((*name).to_owned()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        Self {
            look: match row.get("look") {
                Some(Value::UInt(id)) => u32::try_from(id).ok(),
                _ => None,
            },
            speed: float("speed"),
            camera_max: float("camera_max"),
            turn_probe: float("turn_probe"),
            move_locked: flag("move_locked"),
            turn_locked: flag("turn_locked"),
            ignore_characters: flag("ignore_characters"),
            platform: flag("platform"),
            disabled,
        }
    }

    pub fn disables(&self, name: &str) -> bool {
        self.disabled.iter().any(|action| action == name)
    }
}

#[derive(Debug, Clone)]
pub struct MovementSettings {
    pub run_on_enter: bool,
    pub walk_speed: f32,
    pub run_speed: f32,
    pub back_speed: f32,
    pub gm_turbo: f32,
    pub key_turn_rate: f32,
    pub smooth_turn_rate: f32,
    pub click_min: f32,
    pub arrive: f32,
    pub click_hold_delay: f32,
    pub click_ground_direction: bool,
    pub view_change_auto_run: bool,
    pub auto_run_stays_after_block: bool,
    pub gravity: f32,
    pub stock_frame_scaling: bool,
    pub reference_fps: f32,
    pub report_interval: f64,
    pub turn_report_min: f32,
    pub turn_report_interval: f64,
    pub(super) probe_lead: f32,
    pub(super) max_slope: f32,
    pub(super) step_up: f32,
    pub(super) surface_search: f32,
    pub(super) indoor_step_up: f32,
    pub(super) indoor_step_down: f32,
    pub(super) slide: bool,
    pub(super) slide_min: f32,
    pub(super) block_range: f32,
    pub(super) block_factor: f32,
    pub(super) block_players: BlockPlayers,
    pub(super) npc_always: Vec<u32>,
    pub(super) npc_never: Vec<u32>,
    pub(super) platform_zones: Vec<u32>,
    pub(super) platform_steep: f32,
    pub(super) platform_range: f32,
    pub(super) indoor_zones: Vec<u32>,
    indoor_probe_height: f32,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum BlockPlayers {
    Hostile,
    All,
    None,
}

impl MovementSettings {
    #[allow(clippy::approx_constant, reason = "use the decimal profile defaults")]
    pub fn from_profile(profile: &Profile) -> Self {
        let number = |key, default| profile.float(key).unwrap_or(default) as f32;
        let flag = |key, default| profile.bool(key).unwrap_or(default);
        let ids = |key| {
            profile
                .list(key)
                .unwrap_or_default()
                .iter()
                .filter_map(|value| match value {
                    ProfileValue::Int(id) => u32::try_from(*id).ok(),
                    _ => None,
                })
                .collect()
        };
        Self {
            run_on_enter: flag("move.run_on_enter", true),
            walk_speed: number("move.walk_speed", 1.5),
            run_speed: number("move.run_speed", 4.5),
            back_speed: number("move.back_speed", 1.5),
            gm_turbo: number("move.gm_turbo", 10.0),
            key_turn_rate: number("move.key_turn_rate", 1.0472),
            smooth_turn_rate: number("move.smooth_turn_rate", 4.7124),
            click_min: number("move.click_min", 1.5),
            arrive: number("move.arrive", 0.5),
            click_hold_delay: number("move.click_hold_delay", 0.1),
            click_ground_direction: profile.str("move.click_direction") == Some("ground"),
            view_change_auto_run: flag("move.view_change_auto_run", true),
            auto_run_stays_after_block: flag("move.auto_run_stays_after_block", false),
            gravity: number("move.gravity", 588.0),
            stock_frame_scaling: flag("controls.stock_frame_scaling", false),
            reference_fps: number("controls.reference_fps", 60.0),
            report_interval: profile.float("move.report_interval").unwrap_or(0.1),
            turn_report_min: number("move.turn_report_min", 0.01),
            turn_report_interval: profile.float("move.turn_report_interval").unwrap_or(0.2),
            probe_lead: number("move.probe_lead", 0.0016667),
            max_slope: number("move.max_slope", 0.643),
            step_up: number("move.step_up", 0.25),
            surface_search: number("move.surface_search", 0.5),
            indoor_step_up: number("move.indoor.step_up", 0.6),
            indoor_step_down: number("move.indoor.step_down", 1.2),
            indoor_probe_height: number("move.indoor.probe_height", 0.6),
            indoor_zones: ids("move.indoor.zones"),
            slide: profile.str("move.slide") == Some("along"),
            slide_min: number("move.slide_min", 0.1),
            block_range: number("move.block_range", 32.0),
            block_factor: number("move.block_factor", 0.4),
            block_players: match profile.str("move.block_players") {
                Some("all") => BlockPlayers::All,
                Some("none") => BlockPlayers::None,
                _ => BlockPlayers::Hostile,
            },
            npc_always: ids("move.npc_always_collide"),
            npc_never: ids("move.npc_never_collide"),
            platform_zones: ids("move.platform_zones"),
            platform_steep: number("move.platform_steep", 0.4),
            platform_range: number("move.platform_range", 40.0),
        }
    }

    pub(super) fn frame_scale(&self, dt: f32) -> f32 {
        if self.stock_frame_scaling {
            dt * self.reference_fps
        } else {
            1.0
        }
    }

    pub(super) fn indoor(&self, zone: u16) -> bool {
        self.indoor_zones.contains(&u32::from(zone))
    }

    pub(super) fn probe_height(&self, zone: u16) -> Option<f32> {
        self.indoor(zone).then_some(self.indoor_probe_height)
    }
}
