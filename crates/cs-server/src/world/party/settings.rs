use std::time::Duration;

use cs_formats::strings::player::TextLimits;
use cs_profile::{Profile, ProfileValue};
use cs_proto::PartyLootMode;

#[derive(Debug)]
pub(super) struct Settings {
    pub max_size: u8,
    pub members_invite: bool,
    pub anyone_disbands: bool,
    pub cross_nation: bool,
    pub same_zone: bool,
    /// NQS-061 step 3 and NQS-062 (Q-1441): pending invitations reserve places.
    pub reserve_invites: bool,
    pub invite_timeout: Duration,
    pub invite_interval: Duration,
    pub promote_on_leave: bool,
    pub keep_on_transfer: bool,
    pub disconnect_grace: Duration,
    pub vitals_interval: Duration,
    pub positions_interval: Duration,
    pub world_chat: bool,
    pub loot_modes: Vec<PartyLootMode>,
    pub default_loot: PartyLootMode,
    pub blocks_max: usize,
    pub board: BoardSettings,
}

#[derive(Debug)]
pub(super) struct BoardSettings {
    pub world_scope: bool,
    pub text: TextLimits,
    pub wanted_mask: u32,
    pub max_entries: usize,
    pub entry_lifetime: Duration,
    pub level_bands: Vec<(u16, u16)>,
    pub page_size: usize,
    pub query_interval: Duration,
    pub join_any_leader: bool,
    pub join_timeout: Duration,
    pub advert_interval: Duration,
    pub advert_notice: String,
}

impl Settings {
    pub(super) fn load(profile: &Profile) -> Self {
        let seconds = |key, default| Duration::from_secs_f64(profile.float(key).unwrap_or(default));
        let whole_seconds = |key, default| Duration::from_secs(profile.int(key).unwrap_or(default) as u64);
        let groups = profile.list("board.class_lines").map_or(0, |groups| groups.len());
        let loot_mode = |mode| match mode {
            "random" => PartyLootMode::Random,
            "round_robin" => PartyLootMode::RoundRobin,
            _ => PartyLootMode::Taker,
        };
        Self {
            max_size: profile.int("party.max_size").unwrap_or(8) as u8,
            members_invite: profile.bool("party.members_invite").unwrap_or(false),
            anyone_disbands: profile.bool("party.anyone_disbands").unwrap_or(false),
            cross_nation: profile.bool("party.cross_nation").unwrap_or(true),
            same_zone: profile.bool("party.same_zone").unwrap_or(false),
            reserve_invites: profile.bool("party.reserve_invites").unwrap_or(true),
            invite_timeout: seconds("party.invite_timeout", 60.0),
            invite_interval: seconds("party.invite_interval", 1.0),
            promote_on_leave: profile.str("party.leader_leaves") != Some("disband"),
            keep_on_transfer: profile.str("party.zone_change") != Some("leave"),
            disconnect_grace: seconds("party.disconnect_grace", 120.0),
            vitals_interval: seconds("party.vitals_interval", 0.2),
            positions_interval: seconds("party.positions_interval", 2.0),
            world_chat: profile.str("party.chat_scope") != Some("zone"),
            loot_modes: profile
                .list("party.loot_modes")
                .into_iter()
                .flatten()
                .filter_map(|mode| match mode {
                    ProfileValue::Str(mode) => Some(loot_mode(mode.as_str())),
                    _ => None,
                })
                .collect(),
            default_loot: loot_mode(profile.str("ground.party_mode").unwrap_or("taker")),
            blocks_max: profile.int("blocks.max").unwrap_or(50) as usize,
            board: BoardSettings {
                world_scope: profile.str("board.scope") == Some("world"),
                text: TextLimits {
                    max_bytes: profile.int("board.message_max").unwrap_or(64) as usize,
                    max_graphemes: usize::MAX,
                    allow_line_breaks: false,
                },
                wanted_mask: u32::MAX.checked_shr(32 - groups.min(32) as u32).unwrap_or(0),
                max_entries: profile.int("board.max_entries").unwrap_or(4_096) as usize,
                entry_lifetime: whole_seconds("board.entry_lifetime", 3_600),
                level_bands: profile
                    .list("board.level_bands")
                    .into_iter()
                    .flatten()
                    .filter_map(|band| match band {
                        ProfileValue::List(values) => match values.as_slice() {
                            [ProfileValue::Int(low), ProfileValue::Int(high)] => {
                                Some((*low as u16, *high as u16))
                            }
                            _ => None,
                        },
                        _ => None,
                    })
                    .collect(),
                page_size: profile.int("board.page_size").unwrap_or(12) as usize,
                query_interval: seconds("board.query_interval", 1.0),
                join_any_leader: profile.bool("board.join_any_leader").unwrap_or(false),
                join_timeout: seconds("board.join_timeout", 60.0),
                advert_interval: whole_seconds("board.advert_interval", 0),
                advert_notice: profile
                    .str("board.advert_notice")
                    .unwrap_or("party_advert")
                    .into(),
            },
        }
    }
}
