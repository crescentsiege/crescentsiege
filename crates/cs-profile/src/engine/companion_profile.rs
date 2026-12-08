//! FMS-150 companion profile declarations.

use crate::{Entry, Profile, ProfileSchema, ProfileValue, RegisterError, ValueType};

pub const SHARED_FILE: &str = "profile/companions.toml";
pub const WORLD_FILE: &str = "profile/world/companions.toml";
pub(crate) const WORLD_GROUP: &str = "companions_world";

/// Registers the familiar, companion and guard profile entries (FMS-150).
pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    use ValueType::Bool;
    let int = ValueType::int;
    let float = ValueType::float;
    for (key, min, max, default, description) in [
        ("familiars.revive_hp", 1, 100, 10, "Health percent on revival."),
        (
            "familiars.experience_percent",
            0,
            1000,
            10,
            "Share of owner experience in percent.",
        ),
        (
            "familiars.death_loss",
            0,
            100,
            5,
            "Experience loss on death in percent.",
        ),
        ("familiars.satiety_start", 0, 10000, 10000, "Starting satiety."),
        (
            "familiars.satiety_decay",
            0,
            10000,
            50,
            "Satiety lost per minute.",
        ),
        (
            "familiars.loot_consumes",
            0,
            65535,
            0,
            "Supply units consumed per bundle.",
        ),
        (
            "familiars.max_per_character",
            0,
            1000,
            0,
            "Familiar item limit, or zero for no limit.",
        ),
        ("familiars.name_max", 1, 32, 16, "Maximum familiar name length."),
        ("guards.max", 0, 16, 1, "Maximum live guards per owner."),
    ] {
        schema.register(Entry::constant(key, int(min, max), default, description))?;
    }
    for (key, min, max, default, description) in [
        (
            "familiars.revive_delay",
            0.0,
            3600.0,
            30.0,
            "Revival delay in seconds.",
        ),
        (
            "familiars.flush",
            5.0,
            600.0,
            60.0,
            "Record flush interval in seconds.",
        ),
        (
            "familiars.loot_interval",
            0.2,
            10.0,
            1.0,
            "Loot scan interval in seconds.",
        ),
        (
            "familiars.loot_range",
            0.0,
            f32::MAX.into(),
            50.0,
            "Loot range in metres.",
        ),
        (
            "familiars.owner_range",
            0.0,
            f32::MAX.into(),
            100.0,
            "Maximum distance from owner while looting.",
        ),
        (
            "companions.spawn_offset",
            f32::MIN.into(),
            f32::MAX.into(),
            2.0,
            "Spawn offset in metres.",
        ),
        ("companions.leash", 5.0, 1000.0, 40.0, "Leash distance in metres."),
        (
            "companions.command_range",
            5.0,
            1000.0,
            100.0,
            "Command range in metres.",
        ),
        (
            "companions.rest_factor",
            0.0,
            10.0,
            2.0,
            "Rest regeneration multiplier.",
        ),
        (
            "companions.corpse_time",
            0.0,
            60.0,
            3.0,
            "Corpse lifetime in seconds.",
        ),
        (
            "companions.speech_interval",
            1.0,
            60.0,
            5.0,
            "Speech interval in seconds.",
        ),
    ] {
        schema.register(Entry::constant(key, float(min, max), default, description))?;
    }
    for (key, default, description) in [
        (
            "familiars.dismiss_on_owner_death",
            true,
            "Dismiss familiars when their owner dies.",
        ),
        ("familiars.follow_zone", true, "Follow the owner between zones."),
        (
            "familiars.summon_at_login",
            false,
            "Summon the familiar at login.",
        ),
        (
            "familiars.hungry_refuses",
            true,
            "Hungry familiars refuse commands.",
        ),
        ("familiars.unique_names", true, "Require unique familiar names."),
        (
            "guards.dismiss_on_owner_death",
            false,
            "Dismiss guards when their owner dies.",
        ),
        (
            "companions.monsters_search",
            false,
            "Monsters may search for companions.",
        ),
    ] {
        schema.register(Entry::switch(key, Bool, default, description))?;
    }
    for entry in [
        Entry::binding(
            "familiars.slot",
            super::profile_fields::optional(int(0, 255)),
            ProfileValue::Unset,
            "Equipment slot for familiars.",
        ),
        Entry::binding(
            "familiars.zones",
            ValueType::list(int(0, 65535), 0, u16::MAX.into()),
            ProfileValue::List(Vec::new()),
            "Zones permitting familiar summons.",
        ),
        Entry::binding(
            "familiars.loot_supply",
            ValueType::string(4096),
            "",
            "Item condition for familiar loot supplies.",
        ),
        Entry::switch(
            "familiars.name_chars",
            ValueType::enumeration(&["ascii", "letters"]),
            "ascii",
            "Characters allowed in familiar names.",
        ),
        Entry::switch(
            "familiars.loot_fallback",
            ValueType::enumeration(&[
                "assist",
                "protect",
                "loot",
                "hide",
                "guard",
                "hold",
                "watch",
                "formation",
                "rest",
            ]),
            "protect",
            "Stance after the loot supply runs out.",
        ),
        Entry::binding(
            "companions.formation_offset",
            ValueType::list(float(f32::MIN.into(), f32::MAX.into()), 2, 2),
            ProfileValue::List(vec![(-2.0).into(), (-2.0).into()]),
            "Right and forward offsets in metres.",
        ),
    ] {
        schema.register(entry)?;
    }
    Ok(())
}

pub(crate) fn validate(profile: &Profile, problems: &mut Vec<crate::Problem>) {
    let key = "familiars.loot_supply";
    if let Some(ProfileValue::Str(condition)) = profile.get(key)
        && !condition.is_empty()
        && let Err(error) = super::items_ui::conditions::item_parser(profile.tables())(condition)
    {
        problems.push(crate::Problem::key(
            SHARED_FILE,
            key,
            crate::ProblemKind::Invalid(error.to_string()),
        ));
    }
}
