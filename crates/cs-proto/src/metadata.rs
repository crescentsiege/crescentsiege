// Share runtime metadata enums with the build-time schema model.
macro_rules! metadata_enums {
    ($(#[$attribute:meta])*) => {
        /// A connection state from SES-030.
        $(#[$attribute])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
        pub enum SessionState {
            Hello,
            Login,
            ServerSelect,
            Ticket,
            CharacterSelect,
            Entering,
            InWorld,
            ZoneLoading,
        }

        /// The message's per-connection rate-limit bucket (LIM-011).
        $(#[$attribute])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum MessageClass {
            Movement,
            Chat,
            Combat,
            Gm,
            Items,
            Social,
            War,
            Other,
        }
    };
}

pub(crate) use metadata_enums;

#[cfg(test)]
mod tests {
    use std::ops::RangeInclusive;

    use crate::SessionState::{
        CharacterSelect, Entering, Hello, InWorld, Login, ServerSelect, Ticket, ZoneLoading,
    };
    use crate::{
        ClientMessage, ServerMessage, StateCheck, check_client_state, client_message_info, entity_state_bits,
        server_message_info,
    };

    /// The rule the ranges from 0x0900 share (MSG-003): a client message of the range is admitted
    /// only in `in_world`; in `entering` (SES-030, Q-1559), in `zone_loading`, and in
    /// `character_select` after the world was left, it is dropped and counted; anywhere else it is
    /// a protocol error. The range's server
    /// messages may also be sent while entering and while a zone loads. Returns the number of
    /// client and server messages checked.
    fn in_world_only(range: RangeInclusive<u16>) -> (usize, usize) {
        let mut client = 0;
        for &id in ClientMessage::IDS.iter().filter(|id| range.contains(id)) {
            let info = client_message_info(id).unwrap();
            client += 1;
            assert_eq!(info.states, [InWorld], "{}", info.name);
            for left_world in [false, true] {
                assert_eq!(
                    check_client_state(id, InWorld, left_world),
                    StateCheck::Accept,
                    "{}",
                    info.name
                );
                for state in [Entering, ZoneLoading] {
                    assert_eq!(
                        check_client_state(id, state, left_world),
                        StateCheck::DropAndCount,
                        "{} in {state:?}",
                        info.name
                    );
                }
                for state in [Hello, Login, ServerSelect, Ticket] {
                    assert_eq!(
                        check_client_state(id, state, left_world),
                        StateCheck::ProtocolError,
                        "{} in {state:?}",
                        info.name
                    );
                }
            }
            assert_eq!(
                check_client_state(id, CharacterSelect, false),
                StateCheck::ProtocolError,
                "{}",
                info.name
            );
            assert_eq!(
                check_client_state(id, CharacterSelect, true),
                StateCheck::DropAndCount,
                "{}",
                info.name
            );
        }
        let mut server = 0;
        for &id in ServerMessage::IDS.iter().filter(|id| range.contains(id)) {
            let info = server_message_info(id).unwrap();
            server += 1;
            assert_eq!(info.states, [InWorld, Entering, ZoneLoading], "{}", info.name);
        }
        (client, server)
    }

    fn id_of(name: &str) -> u16 {
        ClientMessage::IDS
            .iter()
            .filter_map(|&id| client_message_info(id))
            .chain(
                ServerMessage::IDS
                    .iter()
                    .filter_map(|&id| server_message_info(id)),
            )
            .find(|info| info.name == name)
            .unwrap_or_else(|| panic!("no message named {name}"))
            .id
    }

    /// SES-030 (Q-1559), MSG-003: in `entering`, every client request valid only in `in_world` is
    /// dropped and counted exactly where `zone_loading` drops it, whatever `left_world` says.
    /// `ReturnToCharacterSelect`, valid in `entering` and `zone_loading` too (Q-1684, Q-1686), is
    /// accepted there; `Logout` is still dropped in `entering`.
    #[test]
    fn ses_030_entering_drops_in_world_only_requests_like_zone_loading() {
        let mut dropped = 0;
        for &id in ClientMessage::IDS {
            let info = client_message_info(id).unwrap();
            let in_world_only = info.states == [InWorld];
            if in_world_only {
                dropped += 1;
            }
            for left_world in [false, true] {
                assert_eq!(
                    check_client_state(id, Entering, left_world) == StateCheck::DropAndCount,
                    check_client_state(id, ZoneLoading, false) == StateCheck::DropAndCount,
                    "{} with left_world {left_world}",
                    info.name
                );
                assert_eq!(
                    check_client_state(id, Entering, left_world) == StateCheck::DropAndCount,
                    in_world_only,
                    "{}",
                    info.name
                );
            }
        }
        // Requests from every in-world range, Logout included.
        assert!(dropped >= 150, "{dropped}");
        for name in [
            "Logout",
            "NpcAnswer",
            "ClanCreate",
            "MailSend",
            "StallOpen",
            "SaleBoardQuery",
        ] {
            assert_eq!(
                check_client_state(id_of(name), Entering, false),
                StateCheck::DropAndCount,
                "{name}"
            );
        }
        assert_eq!(
            check_client_state(id_of("ReturnToCharacterSelect"), Entering, false),
            StateCheck::Accept
        );
    }

    /// SES-030, MSG-003: the `entering` drop covers only in-world requests. A request of another
    /// phase, or an unknown ID, is still a protocol error there; one valid in `entering` is
    /// admitted.
    #[test]
    fn ses_030_other_phases_requests_in_entering_stay_protocol_errors() {
        let mut other_phases = 0;
        for &id in ClientMessage::IDS {
            let info = client_message_info(id).unwrap();
            if info.states.contains(&Entering) || info.states.contains(&InWorld) {
                continue;
            }
            other_phases += 1;
            for left_world in [false, true] {
                assert_eq!(
                    check_client_state(id, Entering, left_world),
                    StateCheck::ProtocolError,
                    "{} with left_world {left_world}",
                    info.name
                );
            }
        }
        // Login, CreateAccount, ServerListRequest, SelectServer, Ticket, CreateCharacter,
        // DeleteCharacter and SelectCharacter.
        assert!(other_phases >= 8, "{other_phases}");
        for name in [
            "Login",
            "CreateAccount",
            "ServerListRequest",
            "SelectServer",
            "Ticket",
            "CreateCharacter",
            "DeleteCharacter",
            "SelectCharacter",
        ] {
            for left_world in [false, true] {
                assert_eq!(
                    check_client_state(id_of(name), Entering, left_world),
                    StateCheck::ProtocolError,
                    "{name}"
                );
            }
        }
        for name in [
            "Hello",
            "Ping",
            "Pong",
            "Disconnect",
            "ZoneReady",
            "ReturnToCharacterSelect",
        ] {
            assert_eq!(
                check_client_state(id_of(name), Entering, false),
                StateCheck::Accept,
                "{name}"
            );
        }
        let unknown = (0..=u16::MAX)
            .find(|&id| client_message_info(id).is_none())
            .unwrap();
        assert_eq!(
            check_client_state(unknown, Entering, false),
            StateCheck::ProtocolError
        );
    }

    /// MSG-003, ZON-091 (Q-1684, Q-1686): `ReturnToCharacterSelect` is accepted in `in_world`, in
    /// `entering` (a first zone that failed to load) and in `zone_loading` (a zone change that
    /// failed to load); in `character_select` after the world was left it is dropped and counted as
    /// an in-world request is, and elsewhere it is a protocol error. `Logout` is still valid only in
    /// `in_world`, and dropped and counted in `entering` and `zone_loading`.
    #[test]
    fn msg_003_zon_091_return_to_character_select_is_valid_while_a_zone_loads() {
        let id = id_of("ReturnToCharacterSelect");
        assert_eq!(
            client_message_info(id).unwrap().states,
            [InWorld, Entering, ZoneLoading]
        );
        for left_world in [false, true] {
            for (state, expected) in [
                (InWorld, StateCheck::Accept),
                (Entering, StateCheck::Accept),
                (ZoneLoading, StateCheck::Accept),
                (Hello, StateCheck::ProtocolError),
                (Login, StateCheck::ProtocolError),
                (ServerSelect, StateCheck::ProtocolError),
                (Ticket, StateCheck::ProtocolError),
            ] {
                assert_eq!(
                    check_client_state(id, state, left_world),
                    expected,
                    "{state:?}, left_world {left_world}"
                );
            }
        }
        assert_eq!(
            check_client_state(id, CharacterSelect, true),
            StateCheck::DropAndCount
        );
        assert_eq!(
            check_client_state(id, CharacterSelect, false),
            StateCheck::ProtocolError
        );
        let logout = id_of("Logout");
        assert_eq!(client_message_info(logout).unwrap().states, [InWorld]);
        for (state, left_world) in [
            (Entering, false),
            (Entering, true),
            (ZoneLoading, false),
            (CharacterSelect, true),
        ] {
            assert_eq!(
                check_client_state(logout, state, left_world),
                StateCheck::DropAndCount,
                "{state:?}, left_world {left_world}"
            );
        }
    }

    #[test]
    fn msg_090_companion_range_is_valid_only_in_world() {
        let (client, server) = in_world_only(0x0900..=0x09ff);
        assert!(client >= 4 && server >= 8, "{client} {server}");
        assert!((0x0900..=0x09ff).contains(&id_of("CompanionCommand")));
        assert!((0x0900..=0x09ff).contains(&id_of("CompanionInfo")));
    }

    #[test]
    fn msg_060_npc_quest_and_party_range_is_valid_only_in_world() {
        let (client, server) = in_world_only(0x0a00..=0x0aff);
        assert!(client >= 10 && server >= 10, "{client} {server}");
        for name in [
            "NpcAnswer",
            "QuestRequest",
            "ObjectUse",
            "PartyInvite",
            "BoardQuery",
        ] {
            assert!((0x0a00..=0x0aff).contains(&id_of(name)), "{name}");
        }
    }

    #[test]
    fn msg_050_clan_and_social_ranges_are_valid_only_in_world() {
        let (clan_client, clan_server) = in_world_only(0x0b00..=0x0bff);
        let (social_client, social_server) = in_world_only(0x0c00..=0x0cff);
        assert!(
            clan_client >= 10 && clan_server >= 5,
            "{clan_client} {clan_server}"
        );
        assert!(
            social_client >= 10 && social_server >= 5,
            "{social_client} {social_server}"
        );
        assert!((0x0b00..=0x0bff).contains(&id_of("ClanCreate")));
        assert!((0x0c00..=0x0cff).contains(&id_of("MailSend")));
    }

    #[test]
    fn msg_140_helper_range_is_in_world_and_town_result_is_valid_while_a_zone_loads() {
        let (client, server) = in_world_only(0x0e00..=0x0eff);
        assert!(client >= 2 && server >= 1, "{client} {server}");
        assert!((0x0e00..=0x0eff).contains(&id_of("TownReturn")));
        assert!((0x0e00..=0x0eff).contains(&id_of("Recommend")));
        // The result of a cross-zone return arrives after `ZoneChange`.
        let result = server_message_info(id_of("TownResult")).unwrap();
        assert!(result.states.contains(&ZoneLoading));
    }

    #[test]
    fn msg_080_stall_and_mall_range_is_valid_only_in_world() {
        let (client, server) = in_world_only(0x0f00..=0x0fff);
        assert!(client >= 8 && server >= 6, "{client} {server}");
        for name in [
            "StallOpen",
            "StallBuy",
            "MallRequest",
            "MallBuy",
            "StallSign",
            "MallOpen",
        ] {
            assert!((0x0f00..=0x0fff).contains(&id_of(name)), "{name}");
        }
    }

    #[test]
    fn msg_150_item_extras_range_is_valid_only_in_world() {
        let (client, server) = in_world_only(0x1000..=0x10ff);
        assert!(client >= 6 && server >= 6, "{client} {server}");
        for name in [
            "FormChoose",
            "FortuneDraw",
            "SealCharacter",
            "ItemShowcase",
            "FortuneCard",
        ] {
            assert!((0x1000..=0x10ff).contains(&id_of(name)), "{name}");
        }
    }

    #[test]
    fn msg_160_board_and_scene_range_is_valid_only_in_world() {
        let (client, server) = in_world_only(0x1100..=0x11ff);
        assert!(client >= 4 && server >= 2, "{client} {server}");
        for name in [
            "SaleBoardQuery",
            "SaleBoardRegister",
            "SaleBoardTrade",
            "SaleBoardList",
            "StoryScene",
        ] {
            assert!((0x1100..=0x11ff).contains(&id_of(name)), "{name}");
        }
    }

    /// MSG-033: bit 8 of the entity state bits is `open`, beside the bits MSG-010 already has.
    #[test]
    fn msg_033_open_is_state_bit_8() {
        assert_eq!(entity_state_bits::OPEN, 1 << 8);
        for other in [
            entity_state_bits::DEAD,
            entity_state_bits::GM,
            entity_state_bits::HIDDEN,
            entity_state_bits::PROTECTED,
            entity_state_bits::PARTY_LEADER,
            entity_state_bits::RECRUIT_MASK,
        ] {
            assert_eq!(other & entity_state_bits::OPEN, 0);
        }
    }
}
