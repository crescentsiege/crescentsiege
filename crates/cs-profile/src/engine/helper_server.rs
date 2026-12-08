//! Server profile declarations for return to town and recommendations (HLS-040).

use crate::{Entry, ProfileSchema, ProfileValue, RegisterError, ValueType};

use super::profile_fields::{optional, record};

/// Server-role value file for the HLS keys (PKG-034).
pub const FILE: &str = "profile/world/helper.toml";
pub(crate) const GROUP: &str = "helper_world";
pub(crate) const FILES: &[(&str, &str)] = &[(GROUP, FILE)];

pub(crate) fn group(name: &str) -> Option<&'static str> {
    matches!(name.split('.').next(), Some("town" | "recommend")).then_some(GROUP)
}

/// Declare the server keys for return to town and recommendations.
pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    let zone = ValueType::int(1, u16::MAX.into());
    let coord = ValueType::float(f64::from(f32::MIN), f64::from(f32::MAX));
    let point = record(
        &[
            ("zone", zone.clone()),
            ("nation", ValueType::int(0, u8::MAX.into())),
            ("area", ValueType::list(coord.clone(), 4, 4)),
            ("whole_metres", ValueType::Bool),
        ],
        &[("to_zone", optional(zone.clone())), ("heading", optional(coord))],
    );
    let empty = || ProfileValue::List(Vec::new());
    let sources = ValueType::enumeration(&["table", "saved_bind", "bind", "start"]);
    for entry in [
        Entry::switch("town.enabled", ValueType::Bool, true, "Allow returns to town."),
        Entry::constant(
            "town.cooldown",
            ValueType::float(0.0, 3600.0),
            0.0,
            "Seconds between accepted returns.",
        ),
        Entry::switch(
            "town.server_checks",
            ValueType::Bool,
            true,
            "Apply town status, zone and HP checks.",
        ),
        Entry::constant(
            "town.refuse_zones",
            ValueType::list(zone.clone(), 0, 16),
            empty(),
            "Zones where returns are refused.",
        ),
        Entry::constant(
            "town.hp_exempt_zones",
            ValueType::list(zone, 0, 16),
            empty(),
            "Zones exempt from the town HP check.",
        ),
        Entry::constant(
            "town.min_hp_percent",
            ValueType::int(0, 100),
            0,
            "Minimum HP percentage for returns.",
        ),
        Entry::constant(
            "town.points",
            ValueType::list(point, 0, 256),
            empty(),
            "Preferred town locations by zone and nation.",
        ),
        Entry::constant(
            "town.sources",
            ValueType::list(sources, 0, 4),
            ProfileValue::List(vec!["table".into(), "start".into()]),
            "Fallback town point sources in priority order.",
        ),
        Entry::constant(
            "recommend.cooldown",
            ValueType::float(0.0, 86_400.0),
            10.0,
            "Seconds between accepted recommendations.",
        ),
    ] {
        schema.register(entry)?;
    }
    Ok(())
}
