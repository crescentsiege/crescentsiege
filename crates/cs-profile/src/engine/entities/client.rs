use cs_formats::character::descriptor::{LOD_LEVELS, LodThresholds, MAX_CROWDING_LEVELS};
use serde::Deserialize;

use super::super::profile_fields::{array, optional, read, record, scalar_settings, symbol};
use crate::{Entry, Profile, ProfileSchema, ProfileValue, RegisterError, ValueType as V};

scalar_settings!(EntitySettings, register_scalars, {
    max: u32 = 2048u32, "entities.max", constant(V::int(64, 65_536)), "Maximum entities in the client store.";
    fade_in: f32 = 0.25, "entities.fade_in", constant(V::float(0.0, 10.0)), "Fade-in after spawn, in seconds.";
    fade_out: f32 = 0.25, "entities.fade_out", constant(V::float(0.0, 10.0)), "Fade-out when removed, in seconds.";
    load_fade: f32 = 0.2, "entities.load_fade", constant(V::float(0.0, 10.0)), "Fade when the model becomes ready, in seconds.";
    placeholder: Placeholder = Placeholder::None, "entities.placeholder", switch(V::enumeration(&["none", "character"])), "Model while a character loads.";
    load_concurrency: u8 = 4u8, "entities.load_concurrency", constant(V::int(1, 64)), "Concurrent model loads.";
    keep_assets: f32 = 30.0, "entities.keep_assets", constant(V::float(0.0, 600.0)), "Time to keep unused assets, in seconds.";
    snap_min: f32 = 4.0, "entities.snap_min", constant(V::float(0.0, 1000.0)), "Minimum motion snap distance, in metres.";
    snap_time: f32 = 3.0, "entities.snap_time", constant(V::float(0.0, 60.0)), "Motion snap distance in seconds of travel.";
    catch_up: f32 = 1.5, "entities.catch_up", constant(V::float(1.0, 10.0)), "Catch-up speed multiplier.";
    lag_time: f32 = 0.5, "entities.lag_time", constant(V::float(0.0, 10.0)), "Motion lag threshold, in seconds.";
    hold_time: f32 = 0.3, "entities.hold_time", constant(V::float(0.0, 5.0)), "Time to hold the movement animation, in seconds.";
    move_action: MoveAction = MoveAction::Mode, "entities.move_action", switch(V::enumeration(&["mode", "speed"])), "Source of the remote movement action.";
    run_threshold: f32 = 3.0, "entities.run_threshold", constant(V::float(0.0, 100.0)), "Remote running speed threshold in metres per second.";
    npc_pace: NpcPace = NpcPace::Reported, "entities.npc_pace", switch(V::enumeration(&["reported", "distance"])), "Source of NPC and monster movement speed.";
    pace_factor: f32 = 0.85, "entities.pace_factor", constant(V::float(0.0, 1.0)), "Multiplier on NPC distance pacing.";
    pace_interval: f32 = 1.5, "entities.pace_interval", constant(V::float(0.1, 10.0)), "Interval used to derive NPC speed from distance, in seconds.";
    face: Facing = Facing::Reported, "entities.face", switch(V::enumeration(&["reported", "travel"])), "Source of the displayed heading.";
    turn_rate: f32 = 4.7124, "entities.turn_rate", constant(V::float(0.1, 100.0)), "Heading change rate, in radians per second.";
    ground: Ground = Ground::Query, "entities.ground", switch(V::enumeration(&["query", "server"])), "Source of the displayed ground height.";
    ground_tolerance: f32 = 2.0, "entities.ground_tolerance", constant(V::float(0.0, 100.0)), "Ground query tolerance, in metres.";
    combat_stance_time: f32 = 0.0, "entities.combat_stance_time", constant(V::float(0.0, 600.0)), "Time in combat stance after a strike, in seconds.";
    stance_when: StanceWhen = StanceWhen::AfterStrike, "entities.stance_when", switch(V::enumeration(&["after_strike", "hostile_target"])), "When a stopped character uses the combat stance.";
    idle_judge: IdleJudge = IdleJudge::EachFrame, "entities.idle_judge", switch(V::enumeration(&["each_frame", "ended"])), "When a stopped base action is reconsidered.";
    own_swing: OwnSwing = OwnSwing::OnResult, "entities.own_swing", switch(V::enumeration(&["on_result", "predicted"])), "Start own swings on the attack result or predict them using the server interval.";
    attack_speed: AttackSpeed = AttackSpeed::Clip, "entities.attack_speed", switch(V::enumeration(&["clip", "fit"])), "Attack animation speed policy.";
    strike_wait: f32 = 1.0, "entities.strike_wait", constant(V::float(0.0, 10.0)), "Maximum wait for a strike event, in seconds.";
    pending_max: u8 = 16u8, "entities.pending_max", constant(V::int(1, 64)), "Maximum pending strikes per attacker.";
    npc_attack_while_moving: NpcAttackWhileMoving = NpcAttackWhileMoving::None, "entities.npc_attack_while_moving", switch(V::enumeration(&["none", "whole"])), "Whole-body swings for moving NPCs and monsters.";
    struck_while_moving: MovingReaction = MovingReaction::None, "entities.struck_while_moving", switch(V::enumeration(&["none", "upper", "upper_always"])), "Hit reaction while moving.";
    miss_presentation: MissPresentation = MissPresentation::None, "entities.miss_presentation", switch(V::enumeration(&["none", "hit"])), "Presentation for missed strikes.";
    death_wait: f32 = 0.0, "entities.death_wait", constant(V::float(0.0, 10.0)), "Maximum pending-strike wait after Death, in seconds.";
    death_wait_kinds: Vec<EntityKind> = all_entity_kinds(), "entities.death_wait_kinds", constant(entity_kind_list()), "Victim kinds that wait for pending strikes.";
    death_push_speed: f32 = 0.0, "entities.death_push.speed", constant(V::float(0.0, 100.0)), "Initial death push speed in metres per second.";
    death_push_hold: f32 = 0.0, "entities.death_push.hold", constant(V::float(0.0, 10.0)), "Time the death push holds its initial speed.";
    death_push_end: f32 = 0.0, "entities.death_push.end", constant(V::float(0.0, 10.0)), "Time the death push ends.";
    death_push_base: f32 = 1.0, "entities.death_push.base", constant(V::float(0.0, 10.0)), "Base multiplier for the death push.";
    death_push_radius_factor: f32 = 0.0, "entities.death_push.radius_factor", constant(V::float(0.0, 10.0)), "Death push multiplier divided by the collision radius.";
    death_effect_source: DeathEffectSource = DeathEffectSource::SelfEntity, "entities.death_effect_source", switch(V::enumeration(&["self", "viewer"])), "Entity whose joint or heading orients a death effect.";
    die_max: f32 = 5.0, "entities.die_max", constant(V::float(0.1, 60.0)), "Maximum time for the death animation, in seconds.";
    corpse_remain: f32 = 0.0, "entities.corpse.remain", constant(V::float(0.0, 3600.0)), "Default corpse lifetime, in seconds.";
    corpse_fade: f32 = 1.0, "entities.corpse.fade", constant(V::float(0.0, 60.0)), "Fade at the end of the corpse lifetime, in seconds.";
    corpse_from_death: bool = false, "entities.corpse.from_death", switch(V::Bool), "Start the corpse lifetime when death is reported.";
    corpse_players: bool = false, "entities.corpse.players", switch(V::Bool), "Apply the corpse fade to player bodies.";
    respawn_clears_corpses: bool = false, "entities.respawn_clears_corpses", switch(V::Bool), "Clear other bodies when the local player respawns.";
    arrival_effect: bool = false, "entities.arrival_effect", switch(V::Bool), "Play the respawn effect on an arriving player.";
    protected_flicker: f32 = 0.0, "entities.protected_flicker", constant(V::float(0.0, 1.0)), "Opacity contributed by spawn protection (zero disables it).";
    flicker_on: f32 = 0.0, "entities.flicker_on", constant(V::float(0.0, 10.0)), "Duration of the high flicker phase, in seconds.";
    flicker_off: f32 = 0.0, "entities.flicker_off", constant(V::float(0.0, 10.0)), "Duration of the low flicker phase, in seconds.";
    flicker_low: f32 = 1.0, "entities.flicker_low", constant(V::float(0.0, 1.0)), "Opacity multiplier for the low flicker phase.";
    hidden_opacity: f32 = 0.5, "entities.hidden_opacity", constant(V::float(0.0, 1.0)), "Opacity of hidden entities that are still drawn.";
    hidden_gm_level: u8 = 2u8, "entities.hidden_gm_level", constant(V::int(0, 255)), "Lowest viewer GM level that sees hidden enemies (zero = never).";
    plug_looks_opacity: bool = true, "entities.plug_looks_opacity", switch(V::Bool), "Apply the looks row's opacity to plugs as well as parts.";
    hidden_fade: f32 = 0.3, "entities.hidden_fade", constant(V::float(0.0, 10.0)), "Hidden opacity transition, in seconds.";
    swap_timeout: f32 = 5.0, "entities.swap_timeout", constant(V::float(0.0, 60.0)), "Outfit swap timeout, in seconds.";
    draw_max: u16 = 0u16, "entities.draw_max", constant(V::int(0, 4096)), "Maximum drawn entities (zero disables the limit).";
});

macro_rules! profile_enum {
    ($name:ident { $($variant:ident => $value:literal),+ }) => {
        #[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
        pub enum $name { $(#[serde(rename = $value)] $variant),+ }

        impl From<$name> for ProfileValue {
            fn from(value: $name) -> Self {
                match value { $($name::$variant => $value.into()),+ }
            }
        }
    }
}

profile_enum!(Placeholder { None => "none", Character => "character" });
profile_enum!(NpcPace { Reported => "reported", Distance => "distance" });
profile_enum!(NpcAttackWhileMoving { None => "none", Whole => "whole" });
profile_enum!(Facing { Reported => "reported", Travel => "travel" });
profile_enum!(Ground { Query => "query", Server => "server" });
profile_enum!(AttackSpeed { Clip => "clip", Fit => "fit" });
profile_enum!(MovingReaction { None => "none", Upper => "upper", UpperAlways => "upper_always" });
profile_enum!(MoveAction { Mode => "mode", Speed => "speed" });
profile_enum!(StanceWhen { AfterStrike => "after_strike", HostileTarget => "hostile_target" });
profile_enum!(IdleJudge { EachFrame => "each_frame", Ended => "ended" });
profile_enum!(OwnSwing { OnResult => "on_result", Predicted => "predicted" });
profile_enum!(MissPresentation { None => "none", Hit => "hit" });
profile_enum!(DeathEffectSource { SelfEntity => "self", Viewer => "viewer" });
profile_enum!(CrowdingWeight { Count => "count", Detail => "detail" });

const DEATH_STYLES: &str = "entities.death_styles";
const FORM_SIT_EFFECT: &str = "entities.form_sit_effect";

pub(super) const PLACEHOLDER_CHARACTER: &str = "entities.placeholder_character";
pub(super) const WEAPON_KINDS: &str = "entities.weapon_kinds";
const SKILL_WEAPON_KINDS: &str = "skills.weapon_kinds";
pub(super) const ACTIONS: &str = "entities.actions";
pub(super) const ENTITY_KINDS: &[&str] = &["player", "npc", "monster"];

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    Player,
    Npc,
    Monster,
}

impl From<EntityKind> for ProfileValue {
    fn from(kind: EntityKind) -> Self {
        match kind {
            EntityKind::Player => "player",
            EntityKind::Npc => "npc",
            EntityKind::Monster => "monster",
        }
        .into()
    }
}

fn all_entity_kinds() -> Vec<EntityKind> {
    vec![EntityKind::Player, EntityKind::Npc, EntityKind::Monster]
}

fn entity_kind_list() -> V {
    array(V::enumeration(ENTITY_KINDS), crate::value::MAX_LIST_ITEMS)
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct WeaponKind {
    pub name: String,
    /// None matches any hand. An empty list matches an empty hand.
    pub right: Option<Vec<u16>>,
    pub left: Option<Vec<u16>>,
    pub min_weight: Option<u32>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct MappedAction {
    pub id: u16,
    pub kinds: Option<Vec<EntityKind>>,
    pub action: String,
    pub variant: Option<u16>,
    #[serde(default)]
    pub strike: bool,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct DeathStyle {
    pub weapons: Vec<String>,
    pub variant: u8,
    pub push: bool,
    #[serde(default = "all_entity_kinds")]
    pub victims: Vec<EntityKind>,
}

pub fn death_styles(profile: &Profile) -> Vec<DeathStyle> {
    read(profile, DEATH_STYLES).unwrap_or_default()
}

pub fn form_sit_effect(profile: &Profile) -> Option<u32> {
    profile.int(FORM_SIT_EFFECT).and_then(|id| id.try_into().ok())
}

pub fn placeholder_character(profile: &Profile) -> Option<&str> {
    profile.str(PLACEHOLDER_CHARACTER)
}

pub fn weapon_kinds(profile: &Profile) -> Vec<WeaponKind> {
    read(profile, WEAPON_KINDS).unwrap_or_default()
}

pub fn skill_weapon_kinds(profile: &Profile) -> Vec<WeaponKind> {
    read(profile, SKILL_WEAPON_KINDS).unwrap_or_default()
}

pub fn actions(profile: &Profile) -> Vec<MappedAction> {
    read(profile, ACTIONS).unwrap_or_default()
}

pub(super) fn register(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    register_scalars(schema)?;
    register_shared(schema)?;
    schema.register(Entry::binding(
        PLACEHOLDER_CHARACTER,
        optional(V::asset_id()),
        ProfileValue::Unset,
        "Character asset to draw during asynchronous loads.",
    ))?;
    register_weapon_kinds(schema, WEAPON_KINDS)?;
    register_weapon_kinds(schema, SKILL_WEAPON_KINDS)?;
    schema.register(Entry::binding(
        DEATH_STYLES,
        array(
            record(
                &[
                    ("weapons", array(symbol(32), 64)),
                    ("variant", V::int(0, i64::from(u8::MAX))),
                    ("push", V::Bool),
                ],
                &[("victims", entity_kind_list())],
            ),
            16,
        ),
        ProfileValue::List(Vec::new()),
        "Ordered death animation and push rules by killing weapon kind.",
    ))?;
    schema.register(Entry::binding(
        FORM_SIT_EFFECT,
        optional(V::int(0, i64::from(u32::MAX))),
        ProfileValue::Unset,
        "Effect attached to a sitting player using form animations.",
    ))?;
    schema.register(Entry::binding(
        ACTIONS,
        array(
            record(
                &[("id", V::int(0, i64::from(u16::MAX))), ("action", symbol(32))],
                &[
                    ("kinds", entity_kind_list()),
                    ("variant", V::int(0, i64::from(u16::MAX))),
                    ("strike", V::Bool),
                ],
            ),
            256,
        ),
        ProfileValue::List(Vec::new()),
        "Ordered mappings from EntityAction numbers to animation overlays.",
    ))
}

fn register_weapon_kinds(schema: &mut ProfileSchema, key: &str) -> Result<(), RegisterError> {
    let classes = array(V::int(0, i64::from(u16::MAX)), crate::value::MAX_LIST_ITEMS);
    schema.register(Entry::binding(
        key,
        array(
            record(
                &[("name", symbol(32))],
                &[
                    ("left", classes.clone()),
                    ("right", classes),
                    ("min_weight", V::int(0, i64::from(u32::MAX))),
                ],
            ),
            64,
        ),
        ProfileValue::List(Vec::new()),
        "Ordered rules classifying the items held in each hand.",
    ))
}

const LOD_THRESHOLDS: &str = "lod.thresholds";
const LOD_CROWDING: &str = "lod.crowding";
const LOD_CROWDING_WEIGHT: &str = "lod.crowding_weight";
const LOD_OWN_FINER: &str = "lod.own_finer";
const NPC_TALK_ACTION: &str = "npc.talk_action";
const NPC_CAST_ACTION: &str = "npc.cast_action";
const NPC_HEAL_ACTION: &str = "npc.heal_action";
const EMOTE_ALLOWED: &str = "emote.allowed";

/// The global CHR-051 LOD table. Character assets can provide their own thresholds.
pub fn lod_thresholds(
    profile: &Profile,
) -> Result<LodThresholds, cs_formats::character::descriptor::DescError> {
    LodThresholds::new(read(profile, LOD_THRESHOLDS).unwrap_or_else(|| vec![vec![f32::MAX]]))
}

pub fn lod_crowding(profile: &Profile) -> Vec<usize> {
    read(profile, LOD_CROWDING).unwrap_or_default()
}

/// How ENT-110 weights each character in the crowding sum (Q-1586).
pub fn lod_crowding_weight(profile: &Profile) -> CrowdingWeight {
    read(profile, LOD_CROWDING_WEIGHT).unwrap_or(CrowdingWeight::Count)
}

/// How many LODs finer than chosen the own entity is drawn (CHR-051, Q-1587).
pub fn lod_own_finer(profile: &Profile) -> usize {
    read(profile, LOD_OWN_FINER).unwrap_or_default()
}

pub fn npc_talk_action(profile: &Profile) -> u16 {
    read(profile, NPC_TALK_ACTION).unwrap_or_default()
}

pub fn npc_cast_action(profile: &Profile) -> u16 {
    read(profile, NPC_CAST_ACTION).unwrap_or_default()
}

pub fn npc_heal_action(profile: &Profile) -> u16 {
    read(profile, NPC_HEAL_ACTION).unwrap_or_default()
}

pub fn emote_allowed(profile: &Profile) -> Vec<u16> {
    read(profile, EMOTE_ALLOWED).unwrap_or_default()
}

fn register_shared(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    schema.register(Entry::constant(
        LOD_THRESHOLDS,
        V::list(
            V::list(V::float(0.0, f64::from(f32::MAX)), 1, LOD_LEVELS as u32),
            1,
            MAX_CROWDING_LEVELS as u32,
        ),
        vec![vec![f32::MAX]],
        "Character LOD thresholds by crowding level.",
    ))?;
    schema.register(Entry::constant(
        LOD_CROWDING,
        array(V::int(1, i64::from(u32::MAX)), MAX_CROWDING_LEVELS as u32 - 1),
        ProfileValue::List(Vec::new()),
        "Minimum nearby character count for advancing each LOD threshold row.",
    ))?;
    schema.register(Entry::constant(
        LOD_CROWDING_WEIGHT,
        V::enumeration(&["count", "detail"]),
        CrowdingWeight::Count,
        "Count each nearby character once, or weight it by its update-step LOD.",
    ))?;
    schema.register(Entry::constant(
        LOD_OWN_FINER,
        V::int(0, LOD_LEVELS as i64 - 1),
        0u8,
        "LODs finer than chosen for the own entity, which also ignores crowding.",
    ))?;
    for (key, description) in [
        (
            NPC_TALK_ACTION,
            "EntityAction number sent when an NPC starts to talk.",
        ),
        (
            NPC_CAST_ACTION,
            "EntityAction number for an NPC cast without a skill.",
        ),
        (
            NPC_HEAL_ACTION,
            "EntityAction number for an NPC heal without a skill.",
        ),
    ] {
        schema.register(Entry::binding(
            key,
            V::int(0, i64::from(u16::MAX)),
            0u16,
            description,
        ))?;
    }
    schema.register(Entry::binding(
        EMOTE_ALLOWED,
        array(V::int(0, i64::from(u16::MAX)), 64),
        ProfileValue::List(Vec::new()),
        "EntityAction numbers permitted for Emote. Empty permits every number.",
    ))
}
