//! Profile keys for the social result catalogue.

pub(crate) fn action_key(value: crate::session::social::SocialAction) -> &'static str {
    use crate::session::social::SocialAction::*;
    match value {
        ClanCreate => "clan_create",
        ClanInvite => "clan_invite",
        ClanJoin => "clan_join",
        ClanLeave => "clan_leave",
        ClanRemove => "clan_remove",
        ClanDuty => "clan_duty",
        ClanDisband => "clan_disband",
        ClanNotice => "clan_notice",
        ClanTransfer => "clan_transfer",
        ClanDonate => "clan_donate",
        ClanMethod => "clan_method",
        AllianceInvite => "alliance_invite",
        AllianceJoin => "alliance_join",
        AllianceRemove => "alliance_remove",
        AllianceLeave => "alliance_leave",
        SymbolCheck => "symbol_check",
        SymbolUpload => "symbol_upload",
        ClanWar => "clan_war",
        ClanBattle => "clan_battle",
        FriendAdd => "friend_add",
        FriendRemove => "friend_remove",
        BlockAdd => "block_add",
        BlockRemove => "block_remove",
        MailSend => "mail_send",
        MailTake => "mail_take",
        MailDelete => "mail_delete",
        MailRead => "mail_read",
        RoomCreate => "room_create",
        RoomEnter => "room_enter",
        RoomLeave => "room_leave",
        RoomPassword => "room_password",
        RoomKick => "room_kick",
        RoomSay => "room_say",
        NameChange => "name_change",
        Ranking => "ranking",
        AllianceNotice => "alliance_notice",
        Unknown(_) => "unknown",
    }
}

pub(crate) fn code_key(value: crate::session::social::SocialCode) -> &'static str {
    use crate::session::social::SocialCode::*;
    match value {
        Ok => "ok",
        NotFound => "not_found",
        Offline => "offline",
        Dead => "dead",
        OtherNation => "other_nation",
        AlreadyInClan => "already_in_clan",
        AlreadyAllied => "already_allied",
        NotInClan => "not_in_clan",
        NotMember => "not_member",
        NoPermission => "no_permission",
        ClanFull => "clan_full",
        SelfTarget => "self",
        Declined => "declined",
        WrongZone => "wrong_zone",
        WrongPlace => "wrong_place",
        LevelTooLow => "level_too_low",
        NotEnoughMoney => "not_enough_money",
        MoneyLimit => "money_limit",
        NameTaken => "name_taken",
        NameInvalid => "name_invalid",
        TooLong => "too_long",
        NameTooLong => "name_too_long",
        TooSoon => "too_soon",
        Limit => "limit",
        Duplicate => "duplicate",
        TooFar => "too_far",
        Busy => "busy",
        NotAllowed => "not_allowed",
        TierTooLow => "tier_too_low",
        PointsTooLow => "points_too_low",
        AmountTooHigh => "amount_too_high",
        AmountTooLow => "amount_too_low",
        NoTarget => "no_target",
        InProgress => "in_progress",
        NotInProgress => "not_in_progress",
        Password => "password",
        Full => "full",
        MailboxFull => "mailbox_full",
        ItemNotAllowed => "item_not_allowed",
        NoSpace => "no_space",
        TooHeavy => "too_heavy",
        Stale => "stale",
        PriceChanged => "price_changed",
        Expired => "expired",
        Unavailable => "unavailable",
        Other => "other",
        Unknown(_) => "unknown",
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use crate::session::social::{SocialAction, SocialCode};

    /// CSC-002: `social.results` rows name a result's action and code by the names the session messages use
    /// (`self` for the self-target code); the clan windows and the other social windows read the same key for
    /// every code, and the same action key wherever the clan windows show the action.
    #[test]
    fn csc_002_result_keys_are_the_schema_names_in_every_social_window() {
        let codes = "ok not_found offline dead other_nation already_in_clan already_allied not_in_clan not_member \
                     no_permission clan_full self declined wrong_zone wrong_place level_too_low \
                     not_enough_money money_limit name_taken name_invalid too_long name_too_long too_soon limit \
                     duplicate too_far busy not_allowed tier_too_low points_too_low amount_too_high amount_too_low \
                     no_target in_progress not_in_progress password full mailbox_full item_not_allowed no_space \
                     too_heavy stale price_changed expired unavailable other";
        let mut keys = std::collections::BTreeSet::new();
        for name in codes.split_whitespace() {
            let code: SocialCode = serde::Deserialize::deserialize(toml::Value::from(name)).unwrap();
            let key = super::code_key(code);
            assert_eq!(key, name);
            assert_eq!(super::super::clan::code_key(code), key, "{name}");
            keys.insert(key);
        }
        assert_eq!(keys.len(), 46, "every code has its own key");
        assert_eq!(super::code_key(SocialCode::Unknown(200)), "unknown");
        assert_eq!(super::super::clan::code_key(SocialCode::Unknown(200)), "unknown");

        let actions = "clan_create clan_invite clan_join clan_leave clan_remove clan_duty clan_disband clan_notice \
                       clan_transfer clan_donate clan_method alliance_invite alliance_join alliance_remove \
                       alliance_leave symbol_check symbol_upload clan_war clan_battle friend_add friend_remove \
                       block_add block_remove mail_send mail_take mail_delete mail_read room_create room_enter \
                       room_leave room_password room_kick room_say name_change ranking alliance_notice";
        let mut clan_actions = 0;
        for name in actions.split_whitespace() {
            let action: SocialAction = serde::Deserialize::deserialize(toml::Value::from(name)).unwrap();
            assert_eq!(super::action_key(action), name);
            if let Some(key) = super::super::clan::action_key(action) {
                assert_eq!(key, name);
                clan_actions += 1;
            }
        }
        assert_eq!(clan_actions, 21);
        assert_eq!(super::action_key(SocialAction::Unknown(200)), "unknown");
    }
}
