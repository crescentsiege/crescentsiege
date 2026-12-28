//! Clan pages, membership and duties, notice, points, transfer and alliance layouts.
pub(crate) use cs_profile::engine::ui_bindings::social::{
    ALLIANCE, PAGE, as_str, list_field, number, records, string_field, tab_ids, transfer_rows, uint_field,
};

use std::collections::BTreeMap;

use cs_formats::table::{RowRef, Table, Value as Column};
use cs_profile::{Profile, ProfileValue};

pub(crate) fn row<'a>(
    tables: &'a BTreeMap<String, Table>,
    table: &str,
    id: impl Into<u32>,
) -> Option<RowRef<'a>> {
    tables.get(table)?.get(id.into())
}

pub(crate) fn label<'a>(row: Option<RowRef<'a>>, column: &str) -> Option<&'a str> {
    match row?.get(column)? {
        Column::Text(value) => Some(value),
        _ => None,
    }
}

pub(crate) fn feature(row: Option<RowRef<'_>>, column: &str, name: &str) -> bool {
    matches!(row.and_then(|row| row.get(column)), Some(Column::Flags(flags)) if flags.contains(name))
}

pub(crate) fn picture<'a>(row: Option<RowRef<'a>>, column: &str) -> Option<&'a str> {
    match row?.get(column)? {
        Column::Asset(value) => Some(value),
        _ => None,
    }
}

use crate::session::social::{ClanEventKind, SocialAction, SocialCode};

pub(crate) fn action_key(action: SocialAction) -> Option<&'static str> {
    Some(match action {
        SocialAction::ClanCreate => "clan_create",
        SocialAction::ClanInvite => "clan_invite",
        SocialAction::ClanJoin => "clan_join",
        SocialAction::ClanLeave => "clan_leave",
        SocialAction::ClanRemove => "clan_remove",
        SocialAction::ClanDuty => "clan_duty",
        SocialAction::ClanDisband => "clan_disband",
        SocialAction::ClanNotice => "clan_notice",
        SocialAction::ClanTransfer => "clan_transfer",
        SocialAction::ClanDonate => "clan_donate",
        SocialAction::ClanMethod => "clan_method",
        SocialAction::AllianceInvite => "alliance_invite",
        SocialAction::AllianceJoin => "alliance_join",
        SocialAction::AllianceRemove => "alliance_remove",
        SocialAction::AllianceLeave => "alliance_leave",
        SocialAction::ClanWar => "clan_war",
        SocialAction::ClanBattle => "clan_battle",
        SocialAction::SymbolCheck => "symbol_check",
        SocialAction::SymbolUpload => "symbol_upload",
        SocialAction::Ranking => "ranking",
        SocialAction::AllianceNotice => "alliance_notice",
        _ => return None,
    })
}

pub(crate) fn code_key(value: SocialCode) -> &'static str {
    match value {
        SocialCode::Ok => "ok",
        SocialCode::NotFound => "not_found",
        SocialCode::Offline => "offline",
        SocialCode::Dead => "dead",
        SocialCode::OtherNation => "other_nation",
        SocialCode::AlreadyInClan => "already_in_clan",
        SocialCode::AlreadyAllied => "already_allied",
        SocialCode::NotInClan => "not_in_clan",
        SocialCode::NotMember => "not_member",
        SocialCode::NoPermission => "no_permission",
        SocialCode::ClanFull => "clan_full",
        SocialCode::SelfTarget => "self",
        SocialCode::Declined => "declined",
        SocialCode::WrongZone => "wrong_zone",
        SocialCode::WrongPlace => "wrong_place",
        SocialCode::LevelTooLow => "level_too_low",
        SocialCode::NotEnoughMoney => "not_enough_money",
        SocialCode::MoneyLimit => "money_limit",
        SocialCode::NameTaken => "name_taken",
        SocialCode::NameInvalid => "name_invalid",
        SocialCode::TooLong => "too_long",
        SocialCode::NameTooLong => "name_too_long",
        SocialCode::TooSoon => "too_soon",
        SocialCode::Limit => "limit",
        SocialCode::Duplicate => "duplicate",
        SocialCode::TooFar => "too_far",
        SocialCode::Busy => "busy",
        SocialCode::NotAllowed => "not_allowed",
        SocialCode::TierTooLow => "tier_too_low",
        SocialCode::PointsTooLow => "points_too_low",
        SocialCode::AmountTooHigh => "amount_too_high",
        SocialCode::AmountTooLow => "amount_too_low",
        SocialCode::NoTarget => "no_target",
        SocialCode::InProgress => "in_progress",
        SocialCode::NotInProgress => "not_in_progress",
        SocialCode::Password => "password",
        SocialCode::Full => "full",
        SocialCode::MailboxFull => "mailbox_full",
        SocialCode::ItemNotAllowed => "item_not_allowed",
        SocialCode::NoSpace => "no_space",
        SocialCode::TooHeavy => "too_heavy",
        SocialCode::Stale => "stale",
        SocialCode::PriceChanged => "price_changed",
        SocialCode::Expired => "expired",
        SocialCode::Unavailable => "unavailable",
        SocialCode::Other => "other",
        SocialCode::Unknown(_) => "unknown",
    }
}

pub(crate) fn event_key(value: ClanEventKind) -> &'static str {
    match value {
        ClanEventKind::Online => "online",
        ClanEventKind::Offline => "offline",
        ClanEventKind::Joined => "joined",
        ClanEventKind::Left => "left",
        ClanEventKind::Removed => "removed",
        ClanEventKind::Duty => "duty",
        ClanEventKind::Chief => "chief",
        ClanEventKind::Disbanded => "disbanded",
        ClanEventKind::Notice => "notice",
        ClanEventKind::Tier => "tier",
        ClanEventKind::PointsUsed => "points_used",
        ClanEventKind::Symbol => "symbol",
    }
}

pub(crate) fn same_name(a: &str, b: &str) -> bool {
    use cs_formats::strings::player::fold_case;
    fold_case(a) == fold_case(b)
}

pub(crate) fn condition(expression: &str, mut test: impl FnMut(bool, &str) -> bool) -> bool {
    expression.split('|').any(|group| {
        group.split('&').all(|term| {
            let term = term.trim();
            let (negated, term) = term
                .strip_prefix('!')
                .map_or((false, term), |term| (true, term.trim()));
            let (local, mark) = term
                .strip_prefix("me:")
                .map_or((false, term), |mark| (true, mark));
            !mark.is_empty() && test(local, mark) != negated
        })
    })
}

pub(crate) fn in_range(value: u8, range: &str) -> bool {
    range
        .split_once('-')
        .and_then(|(first, last)| Some((first.parse::<u8>().ok()?, last.parse::<u8>().ok()?)))
        .is_some_and(|(first, last)| (first..=last).contains(&value))
}

/// Clan and social conditions used by the HUD's per-entity plate rules.
#[derive(Debug, Default)]
pub(crate) struct Marks {
    relations: Vec<crate::session::social::ClanRelation>,
    friends: std::collections::BTreeSet<String>,
    blocked: std::collections::BTreeSet<String>,
}

impl Marks {
    pub(crate) fn observe(&mut self, message: &crate::session::messages::ServerMessage) {
        use crate::session::messages::ServerMessage;
        use cs_formats::strings::player::fold_case;
        match message {
            ServerMessage::ClanRelations { relations } => self.relations.clone_from(relations),
            ServerMessage::FriendList { friends } => {
                self.friends = friends
                    .iter()
                    .map(|friend| fold_case(&friend.name).into_owned())
                    .collect();
            }
            ServerMessage::FriendStatus {
                name,
                old_name,
                removed,
                ..
            } => {
                if let Some(old) = old_name {
                    self.friends.remove(fold_case(old).as_ref());
                }
                if *removed {
                    self.friends.remove(fold_case(name).as_ref());
                } else {
                    self.friends.insert(fold_case(name).into_owned());
                }
            }
            ServerMessage::BlockList { names } => {
                self.blocked = names.iter().map(|name| fold_case(name).into_owned()).collect();
            }
            ServerMessage::ClanInfo { clan: None, .. } => self.relations.clear(),
            _ => {}
        }
    }

    pub(crate) fn test(&self, entity: &cs_world::entities::Entity, name: &str) -> bool {
        use crate::session::social::ClanRelationKind;
        use cs_formats::strings::player::fold_case;
        use cs_world::entities::Kind;
        if entity.kind != Kind::Player {
            return false;
        }
        let kind = match name {
            "friend" => return self.friends.contains(fold_case(&entity.name).as_ref()),
            "blocked" => return self.blocked.contains(fold_case(&entity.name).as_ref()),
            "clan_battle_opponent" => ClanRelationKind::Battle,
            "clan_war" => ClanRelationKind::War,
            _ => return false,
        };
        entity
            .social
            .as_ref()
            .and_then(|tag| tag.clan.as_ref())
            .is_some_and(|clan| {
                clan.id != 0
                    && self
                        .relations
                        .iter()
                        .any(|relation| relation.clan == clan.id && relation.kind == kind)
            })
    }
}

pub(crate) fn plate_symbols(
    profile: &Profile,
    tables: &BTreeMap<String, Table>,
    entity: &cs_world::entities::Entity,
    line: usize,
    offset: f32,
    party_leader: bool,
    symbol: impl Fn(u32, u16) -> Option<String>,
) -> Vec<cs_render::hud::world_text::NameSymbol> {
    use cs_render::hud::world_text::NameSymbol;

    let tag = entity.social.as_ref();
    let clan = tag.and_then(|tag| tag.clan.as_ref()).filter(|clan| clan.id != 0);
    let qualifies = clan.is_some_and(|clan| {
        clan.symbol > 0 && feature(row(tables, "clan_tiers", clan.tier), "features", "symbol")
    });
    let size = match profile.list("clans.symbol.draw_size") {
        Some([ProfileValue::Int(w), ProfileValue::Int(h)]) => [*w as f32, *h as f32],
        _ => [16.0, 16.0],
    };
    let chief = clan
        .and_then(|clan| {
            records(profile, "clans.duty_symbols")
                .find(|record| {
                    uint_field(Some(record), "duty") == Some(u32::from(clan.duty))
                        && uint_field(Some(record), "nation") == Some(u32::from(entity.nation))
                })
                .and_then(|record| string_field(Some(record), "texture"))
        })
        .filter(|asset| !asset.is_empty());
    let party = party_leader
        .then(|| profile.str("nqp.party.leader_symbol"))
        .flatten()
        .filter(|asset| !asset.is_empty());
    let icon = party.or(chief).map(str::to_owned).or_else(|| {
        clan.filter(|_| qualifies)
            .and_then(|clan| symbol(clan.id, clan.symbol))
    });
    let rank = tag.map_or(0, |tag| tag.mark);
    let mark = if party.is_none() && chief.is_none() {
        let rank_texture = (rank != 0)
            .then(|| plate_texture(profile, "rankings.mark_textures", "mark", rank))
            .flatten();
        rank_texture.or_else(|| title_texture(profile, entity))
    } else {
        None
    };
    let wide = records(profile, "rankings.mark_wide")
        .any(|value| matches!(value, ProfileValue::Int(value) if *value == i64::from(rank)));
    let mut symbols = Vec::new();
    if let Some(asset) = icon {
        symbols.push(NameSymbol {
            line,
            asset,
            offset,
            size: party.is_none().then_some(size),
        });
    }
    if let Some(asset) = mark {
        symbols.push(NameSymbol {
            line,
            asset: asset.into(),
            offset: if qualifies {
                if wide { 27.0 } else { 26.0 }
            } else {
                offset
            },
            size: Some(size),
        });
    }
    symbols
}

fn plate_texture<'a>(profile: &'a Profile, key: &str, field: &str, value: u16) -> Option<&'a str> {
    records(profile, key)
        .find(|record| uint_field(Some(record), field) == Some(u32::from(value)))
        .and_then(|record| string_field(Some(record), "texture"))
        .filter(|asset| !asset.is_empty())
}

/// CSC-012 (Q-1667): the first `clans.title_symbols` row naming the character's title, or an MSG-010 bit its
/// entity state has, in list order.
fn title_texture<'a>(profile: &'a Profile, entity: &cs_world::entities::Entity) -> Option<&'a str> {
    let title = entity.standing.map(|standing| u32::from(standing.title));
    records(profile, "clans.title_symbols")
        .find(|record| match uint_field(Some(record), "state_bit") {
            Some(bit) => bit < u32::BITS && entity.state & (1 << bit) != 0,
            None => title.is_some() && uint_field(Some(record), "title") == title,
        })
        .and_then(|record| string_field(Some(record), "texture"))
        .filter(|asset| !asset.is_empty())
}

#[path = "clan_cloak.rs"]
pub(crate) mod cloak;

#[cfg(test)]
mod tests {
    use super::{condition, in_range};

    #[test]
    fn t_csc_01_condition_groups_negation_and_local_marks() {
        let check = |local: bool, mark: &str| match mark {
            "in_clan" | "clan_perm:notice" => local,
            "player_ally" => !local,
            "clan_tier:2-4" => local && in_range(4, "2-4"),
            _ => false,
        };
        for (when, expected) in [
            ("me:in_clan & me:clan_perm:notice", true),
            ("in_clan | player_ally & !me:player_ally", true),
            ("unknown | me:clan_tier:2-4 & !unknown", true),
            ("!player_ally & me:in_clan | me:unknown", false),
            ("me:player_ally | !me:in_clan", false),
            ("", false),
        ] {
            assert_eq!(condition(when, check), expected, "{when}");
        }
        assert!(!in_range(1, "2-4"));
        assert!(!in_range(3, "bad-4"));
    }
}
