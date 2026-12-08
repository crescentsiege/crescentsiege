//! Audio profile keys (AUD-001 to AUD-062).

use std::collections::BTreeMap;

use crate::{
    DeclareError, EngineTables, Entry, Profile, ProfileSchema, ProfileValue, RegisterError, ValueType,
};

pub const MAX_VOICES: &str = "audio.max_voices";
pub const MIN_DISTANCE: &str = "audio.min_distance";
pub const ROLLOFF: &str = "audio.rolloff";
pub const MAX_DISTANCE: &str = "audio.max_distance";
pub const PAN: &str = "audio.pan";
pub const REAR_GAIN: &str = "audio.rear_gain";
pub const UI_CHANNEL_GAIN: &str = "audio.ui_channel_gain";
pub const SLOT_FILL_RANGE: &str = "audio.slot_fill_range";
pub const SLOT_EMPTY_RANGE: &str = "audio.slot_empty_range";
pub const REVERB: &str = "audio.reverb";
pub const BLOW_SOUND: &str = "audio.blow_sound";
pub const BLOW_OFFSET: &str = "audio.blow_offset";
pub const RAIN_SOUND: &str = "audio.rain_sound";
pub const WIND_SOUND: &str = "audio.wind_sound";
pub const WEATHER_AT_ORIGIN: &str = "audio.weather_at_origin";
pub const BIRD_SOUND: &str = "audio.bird_sound";
pub const EVENT_NAMES: &str = "audio.events.names";
pub const EVENT_SOUNDS: &str = "audio.events.sounds";
pub const MUSIC_FIRST_USE_FULL_VOLUME: &str = "audio.music_first_use_full_volume";
pub const TOWN_VOLUME: &str = "audio.town_volume";
pub const BATTLE_ON_OTHERS_CASTS: &str = "audio.battle_on_others_casts";
pub const BATTLE_VOLUME: &str = "audio.battle_volume";
pub const BATTLE_RADIUS: &str = "audio.battle_radius";
pub const TOWN_SUPPRESSORS: &str = "audio.town_suppressors";
pub const STORY_TRACKS: &str = "audio.story_tracks";
pub const FRONT_MUSIC: &str = "front.music";

pub fn front_music(profile: &Profile) -> Option<&str> {
    match profile.list(FRONT_MUSIC)? {
        [ProfileValue::Str(id)] => Some(id),
        _ => None,
    }
}
pub const SPLASH_SOUND: &str = "front.splash.sound";

pub const MASTER_VOLUME: &str = "audio.defaults.master_volume";
pub const MUSIC: &str = "audio.defaults.music";
pub const MUSIC_VOLUME: &str = "audio.defaults.music_volume";
pub const EFFECTS: &str = "audio.defaults.effects";
pub const EFFECTS_VOLUME: &str = "audio.defaults.effects_volume";
pub const AMBIENCE_VOLUME: &str = "audio.defaults.ambience_volume";
pub const EFFECT_DISTANCE: &str = "audio.defaults.effect_distance";
pub const MUTE_IN_BACKGROUND: &str = "audio.defaults.mute_in_background";

const MAX_LIST: u32 = crate::value::MAX_LIST_ITEMS;

pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    let id = || ValueType::int(0, i64::from(u32::MAX));
    let positive_distance = || ValueType::float(f64::from(f32::MIN_POSITIVE), f64::from(f32::MAX));
    let nonnegative = || ValueType::float(0.0, f64::from(f32::MAX));
    let gain = || ValueType::float(0.0, 1.0);
    let list = || ProfileValue::List(Vec::new());
    for entry in [
        Entry::constant(
            MAX_VOICES,
            ValueType::int(1, i64::from(u16::MAX)),
            64,
            "Concurrent voice limit.",
        ),
        Entry::constant(
            MIN_DISTANCE,
            positive_distance(),
            1.0,
            "Full-gain radius in metres.",
        ),
        Entry::constant(
            ROLLOFF,
            nonnegative(),
            1.0,
            "Inverse-distance roll-off coefficient.",
        ),
        Entry::constant(
            MAX_DISTANCE,
            positive_distance(),
            64.0,
            "Maximum audible distance in metres.",
        ),
        Entry::switch(
            PAN,
            ValueType::enumeration(&["equal_power", "linear"]),
            "equal_power",
            "Positional stereo panning law.",
        ),
        Entry::constant(REAR_GAIN, gain(), 1.0, "Gain for sounds behind the listener."),
        Entry::constant(
            UI_CHANNEL_GAIN,
            gain(),
            1.0,
            "Gain sent to each channel by a UI voice.",
        ),
        Entry::switch(
            WEATHER_AT_ORIGIN,
            ValueType::Bool,
            false,
            "Place weather loops at the world origin with positional attenuation.",
        ),
        Entry::constant(
            SLOT_FILL_RANGE,
            nonnegative(),
            16.0,
            "Fill another character's sound slots inside this distance in metres.",
        ),
        Entry::constant(
            SLOT_EMPTY_RANGE,
            nonnegative(),
            32.0,
            "Empty another character's sound slots beyond this distance in metres.",
        ),
        Entry::switch(
            REVERB,
            ValueType::enumeration(&["off", "hall"]),
            "off",
            "Global reverb preset.",
        ),
        Entry::binding(
            BLOW_SOUND,
            id(),
            0,
            "Strike sound row ID. Zero disables this binding.",
        ),
        Entry::constant(
            BLOW_OFFSET,
            nonnegative(),
            6.0,
            "Distance short of the target for strike sounds.",
        ),
        Entry::binding(
            RAIN_SOUND,
            id(),
            0,
            "Rain sound row ID. Zero disables this binding.",
        ),
        Entry::binding(
            WIND_SOUND,
            id(),
            0,
            "Wind sound row ID. Zero disables this binding.",
        ),
        Entry::binding(
            BIRD_SOUND,
            id(),
            0,
            "Bird sound row ID. Zero disables this binding.",
        ),
        Entry::binding(
            EVENT_NAMES,
            ValueType::list(ValueType::string(128), 0, MAX_LIST),
            list(),
            "Unique sound event names, paired by index with audio.events.sounds.",
        ),
        Entry::binding(
            EVENT_SOUNDS,
            ValueType::list(id(), 0, MAX_LIST),
            list(),
            "Sound row IDs, paired by index with audio.events.names.",
        ),
        Entry::switch(
            MUSIC_FIRST_USE_FULL_VOLUME,
            ValueType::Bool,
            false,
            "New music voices start at full volume.",
        ),
        Entry::constant(TOWN_VOLUME, gain(), 0.6, "Town music gain."),
        Entry::switch(
            BATTLE_ON_OTHERS_CASTS,
            ValueType::Bool,
            false,
            "Start battle music when another player character starts a qualifying cast.",
        ),
        Entry::constant(BATTLE_VOLUME, gain(), 0.8, "Battle music gain."),
        Entry::constant(
            BATTLE_RADIUS,
            nonnegative(),
            12.0,
            "Hostile detection radius for battle music.",
        ),
        Entry::binding(
            TOWN_SUPPRESSORS,
            ValueType::list(id(), 0, MAX_LIST - 1),
            list(),
            "Alternating nation and sound IDs. A playing sound suppresses town music for its nation.",
        ),
        Entry::binding(
            STORY_TRACKS,
            ValueType::list(id(), 0, MAX_LIST),
            list(),
            "Story track sound row IDs.",
        ),
        Entry::binding(
            FRONT_MUSIC,
            ValueType::list(ValueType::AssetId, 0, 1),
            list(),
            "Optional front-end music asset.",
        ),
        Entry::binding(
            SPLASH_SOUND,
            ValueType::list(ValueType::AssetId, 0, 1),
            list(),
            "Optional splash sound asset.",
        ),
        Entry::constant(MASTER_VOLUME, gain(), 1.0, "Default player master gain."),
        Entry::switch(MUSIC, ValueType::Bool, true, "Enable music by default."),
        Entry::constant(MUSIC_VOLUME, gain(), 1.0, "Default player music gain."),
        Entry::switch(
            EFFECTS,
            ValueType::Bool,
            true,
            "Enable effects and ambience by default.",
        ),
        Entry::constant(EFFECTS_VOLUME, gain(), 1.0, "Default player effects gain."),
        Entry::constant(AMBIENCE_VOLUME, gain(), 1.0, "Default player ambience gain."),
        Entry::constant(
            EFFECT_DISTANCE,
            ValueType::int(20, 48),
            48,
            "Default camera distance limit for starting effect sounds, in metres.",
        ),
        Entry::switch(
            MUTE_IN_BACKGROUND,
            ValueType::Bool,
            false,
            "Fade audio to silence while the window is unfocused or minimised by default.",
        ),
    ] {
        schema.register(entry)?;
    }
    Ok(())
}

/// Read the event map and reject mismatched lists, empty names and duplicates.
pub fn events(profile: &Profile) -> Result<BTreeMap<&str, u32>, String> {
    let names = profile.list(EVENT_NAMES).unwrap_or_default();
    let sounds = profile.list(EVENT_SOUNDS).unwrap_or_default();
    if names.len() != sounds.len() {
        return Err(format!(
            "{EVENT_NAMES} and {EVENT_SOUNDS} must have the same length"
        ));
    }
    let mut events = BTreeMap::new();
    for (name, sound) in names.iter().zip(sounds) {
        let ProfileValue::Str(name) = name else {
            return Err(format!("{EVENT_NAMES} contains a non-string event name"));
        };
        let sound = sound_id(sound).ok_or_else(|| format!("{EVENT_SOUNDS} contains an invalid sound ID"))?;
        if name.trim().is_empty() || events.insert(name.as_str(), sound).is_some() {
            return Err(format!(
                "{EVENT_NAMES} contains an empty or duplicate name: {name:?}"
            ));
        }
    }
    Ok(events)
}

/// Read nation/sound pairs and group them by nation.
pub fn town_suppressors(profile: &Profile) -> Result<BTreeMap<u8, Vec<u32>>, String> {
    let values = profile.list(TOWN_SUPPRESSORS).unwrap_or_default();
    let (pairs, remainder) = values.as_chunks::<2>();
    if !remainder.is_empty() {
        return Err(format!(
            "{TOWN_SUPPRESSORS} must contain pairs of nation and sound IDs"
        ));
    }
    let mut nations: BTreeMap<u8, Vec<u32>> = BTreeMap::new();
    for [nation, sound] in pairs {
        let nation = sound_id(nation).and_then(|id| u8::try_from(id).ok());
        let (Some(nation), Some(sound)) = (nation, sound_id(sound)) else {
            return Err(format!(
                "{TOWN_SUPPRESSORS} contains an invalid nation or sound ID"
            ));
        };
        nations.entry(nation).or_default().push(sound);
    }
    Ok(nations)
}

fn sound_id(value: &ProfileValue) -> Option<u32> {
    match *value {
        ProfileValue::Int(value) => u32::try_from(value).ok(),
        _ => None,
    }
}

// AUF-010's sound table is already declared by looks::register_tables.
pub fn register_tables(_tables: &mut EngineTables) -> Result<(), DeclareError> {
    Ok(())
}

// Profile API 1.0 accepted these defaults at the top level of audio.toml.
pub(crate) fn legacy_player_default(key: &str) -> Option<&'static str> {
    Some(match key {
        "master_volume" => MASTER_VOLUME,
        "music" => MUSIC,
        "music_volume" => MUSIC_VOLUME,
        "effects" => EFFECTS,
        "effects_volume" => EFFECTS_VOLUME,
        "ambience_volume" => AMBIENCE_VOLUME,
        "effect_distance" => EFFECT_DISTANCE,
        "mute_in_background" => MUTE_IN_BACKGROUND,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemorySource;

    #[test]
    fn map_172_audio_bindings_and_neutral_defaults() {
        let schema = crate::engine::profile_schema().unwrap();
        let tables = crate::engine::engine_tables().unwrap();
        let source = MemorySource::new()
            .with(
                "profile/profile.toml",
                "name = \"test\"\nversion = \"1.0.0\"\nprofile_api = \"1.0\"\n[parts]\nvalues = [\"audio\", \"front\"]\n",
            )
            .with(
                "profile/audio.toml",
                "rain_sound = 17\ntown_suppressors = [1, 8, 2, 14, 1, 15]\n[events]\nnames = [\"ui.confirm\", \"arrow\"]\nsounds = [12, 16]\n",
            )
            .with("profile/front.toml", "music = [\"tracks/intro\"]\nsplash.sound = [\"sfx/splash\"]\n");
        let profile = Profile::load(&source, &schema, &tables).unwrap();
        assert_eq!(profile.int(MAX_VOICES), Some(64));
        assert_eq!(profile.int(BLOW_SOUND), Some(0));
        assert_eq!(profile.int(RAIN_SOUND), Some(17));
        assert_eq!(profile.int(EFFECT_DISTANCE), Some(48));
        assert_eq!(profile.str(PAN), Some("equal_power"));
        assert_eq!(profile.float(REAR_GAIN), Some(1.0));
        assert_eq!(profile.float(SLOT_FILL_RANGE), Some(16.0));
        assert_eq!(profile.float(SLOT_EMPTY_RANGE), Some(32.0));
        assert_eq!(
            events(&profile).unwrap(),
            BTreeMap::from([("arrow", 16), ("ui.confirm", 12)])
        );
        assert_eq!(
            town_suppressors(&profile).unwrap(),
            BTreeMap::from([(1, vec![8, 15]), (2, vec![14])])
        );
    }
}
