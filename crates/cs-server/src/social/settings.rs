use std::{collections::BTreeSet, time::Duration};

use cs_formats::strings::player::NameFilter;
use cs_profile::ProfileValue;
use cs_profile::items::condition::Condition;
use cs_storage::ZoneId;

use crate::content::{ContentBundle, ContentError};
use crate::inventory::InventoryProfile;

#[derive(Debug)]
pub(crate) struct Settings {
    pub(crate) friends_max: u16,
    pub(crate) friends_cross_nation: bool,
    pub(crate) friends_interval: Duration,
    pub(crate) friends_list_interval: Duration,
    pub(crate) blocks_max: u16,
    pub(crate) whisper_persist: bool,
    pub(crate) mail: Mail,
    pub(crate) rooms: Rooms,
}

#[derive(Debug)]
pub(crate) struct Mail {
    pub(crate) subject: usize,
    pub(crate) text: usize,
    pub(crate) money_max: u64,
    pub(crate) capacity: u16,
    pub(crate) postage: [u64; 3],
    pub(crate) refuse_items: Condition,
    pub(crate) cross_nation: bool,
    pub(crate) dead_can_send: bool,
    pub(crate) daily_max: u16,
    pub(crate) interval: Duration,
    pub(crate) unread_age: i64,
    pub(crate) read_age: Option<i64>,
    pub(crate) returned_age: i64,
    pub(crate) system_age: i64,
    pub(crate) system_over_capacity: bool,
    pub(crate) delete_when_empty: bool,
    pub(crate) delete_with_contents: bool,
}

#[derive(Debug)]
pub(crate) struct Rooms {
    pub(crate) name_max: usize,
    pub(crate) max_members: u8,
    pub(crate) password_max: usize,
    pub(crate) forbidden_zones: BTreeSet<ZoneId>,
    pub(crate) max_per_zone: usize,
    pub(crate) sit: bool,
    pub(crate) enter_range: f64,
    pub(crate) text_max: usize,
    pub(crate) repeat: Duration,
    pub(crate) spam_mute: Duration,
    pub(crate) spam_lines: usize,
    pub(crate) spam_window: Duration,
    pub(crate) kick: bool,
    pub(crate) filter: NameFilter,
}

impl Settings {
    pub(crate) fn load(content: &ContentBundle, items: &InventoryProfile) -> Result<Self, ContentError> {
        let p = &content.profile;
        let int = |key, default| p.int(key).unwrap_or(default);
        let boolean = |key, default| p.bool(key).unwrap_or(default);
        let float = |key, default| p.float(key).unwrap_or(default);
        let duration = |key, default| Duration::from_secs_f64(float(key, default));
        let days = |key, default| int(key, default) * 86_400;
        let refuse_items = match p.get("mail.refuse_items") {
            Some(ProfileValue::Str(text)) => crate::inventory::profile::parse_condition(
                text,
                p,
                &items.props,
                content.tables.get("stats").map(AsRef::as_ref),
            )
            .map_err(|error| ContentError::Profile(format!("mail.refuse_items: {error}")))?,
            Some(ProfileValue::Bool(value)) => Condition::always(*value),
            _ => Condition::always(false),
        };
        let forbidden_zones = match p.get("rooms.forbidden_zones") {
            Some(ProfileValue::List(zones)) => zones
                .iter()
                .filter_map(|value| match value {
                    ProfileValue::Int(zone) => ZoneId::try_from(*zone).ok(),
                    _ => None,
                })
                .collect(),
            _ => BTreeSet::new(),
        };
        Ok(Self {
            friends_max: int("friends.max", 50) as u16,
            friends_cross_nation: boolean("friends.cross_nation", true),
            friends_interval: duration("friends.interval", 1.0),
            friends_list_interval: duration("friends.list_interval", 3.0),
            blocks_max: int("blocks.max", 50) as u16,
            whisper_persist: boolean("whisper.block_persist", false),
            mail: Mail {
                subject: int("mail.subject_max", 32) as usize,
                text: int("mail.text_max", 512) as usize,
                money_max: int("mail.money_max", 100_000_000) as u64,
                capacity: int("mail.capacity", 20) as u16,
                postage: [
                    int("mail.postage.letter", 0) as u64,
                    int("mail.postage.money", 0) as u64,
                    int("mail.postage.item", 0) as u64,
                ],
                refuse_items,
                cross_nation: boolean("mail.cross_nation", true),
                dead_can_send: boolean("mail.dead_can_send", false),
                daily_max: int("mail.daily_max", 50) as u16,
                interval: duration("mail.interval", 5.0),
                unread_age: days("mail.unread_days", 7),
                read_age: boolean("mail.read_extends", false).then(|| days("mail.read_days", 7)),
                returned_age: days("mail.returned_days", 7),
                system_age: days("mail.system_days", 30),
                system_over_capacity: boolean("mail.system_over_capacity", true),
                delete_when_empty: boolean("mail.delete_when_empty", true),
                delete_with_contents: boolean("mail.delete_with_contents", false),
            },
            rooms: Rooms {
                name_max: int("rooms.name_max", 20) as usize,
                max_members: int("rooms.max_members", 15) as u8,
                password_max: int("rooms.password_max", 4) as usize,
                forbidden_zones,
                max_per_zone: int("rooms.max_per_zone", 200) as usize,
                sit: boolean("rooms.sit", true),
                enter_range: float("rooms.enter_range", 5.0),
                text_max: int("rooms.text_max", 100) as usize,
                repeat: duration("rooms.repeat_interval", 1.0),
                spam_mute: duration("rooms.spam_mute", 10.0),
                spam_lines: int("rooms.spam_lines", 3) as usize,
                spam_window: duration("rooms.spam_window", 1.5),
                kick: boolean("rooms.kick", true),
                filter: content.name_filter(),
            },
        })
    }
}
