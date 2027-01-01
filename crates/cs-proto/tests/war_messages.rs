use cs_proto::*;

// T-MSG-30, T-MSG-33. Exercise both ends of every size and range in the war catalogue.
#[test]
fn t_msg_30_war_messages_round_trip_at_their_bounds() {
    use ClientMessage as C;
    use ServerMessage as S;

    macro_rules! bound {
        ($full:expr, $min:expr, $max:expr) => {
            if $full { $max } else { $min }
        };
    }

    for full in [false, true] {
        for message in [
            C::WarInfoRequest(WarInfoRequest {
                war: bound!(full, 0, u16::MAX),
            }),
            C::EventJoin(EventJoin {
                war: bound!(full, 0, u16::MAX),
                join: bound!(full, false, true),
            }),
            C::RoomEventJoin(RoomEventJoin {
                event: bound!(full, 0, u16::MAX),
                join: bound!(full, false, true),
            }),
            C::DuelChallenge(DuelChallenge {
                target: bound!(full, String::new(), "x".repeat(32)),
            }),
            C::DuelAnswer(DuelAnswer {
                accept: bound!(full, false, true),
            }),
            C::ArenaListRequest(ArenaListRequest {
                npc: bound!(full, 0, u32::MAX),
                page: bound!(full, 0, 15),
            }),
            C::ArenaCreate(ArenaCreate {
                npc: bound!(full, 0, u32::MAX),
                kind: bound!(full, ArenaKind::Clan, ArenaKind::Single),
                name: bound!(full, "x".into(), "x".repeat(32)),
                password: bound!(full, None, Some("x".repeat(16))),
            }),
            C::ArenaJoin(ArenaJoin {
                npc: bound!(full, 0, u32::MAX),
                room: bound!(full, 0, u16::MAX),
                spectate: bound!(full, false, true),
                password: bound!(full, None, Some("x".repeat(16))),
            }),
            C::LobbyAction(LobbyAction {
                action: bound!(full, LobbyActionKind::Enter, LobbyActionKind::Start),
            }),
            C::LobbyChat(LobbyChat {
                from: None,
                text: bound!(full, String::new(), "x".repeat(256)),
            }),
            C::LobbyBet(LobbyBet {
                slot: bound!(full, 0, 3),
                op: bound!(full, LobbyBetOp::Place, LobbyBetOp::Remove),
                at: bound!(
                    full,
                    None,
                    Some(Pos {
                        area: u8::MAX,
                        index: u16::MAX
                    })
                ),
                serial: bound!(full, None, Some(u64::MAX)),
                count: bound!(full, 0, u32::MAX),
            }),
            C::Report(Report {
                name: bound!(full, String::new(), "x".repeat(32)),
                charge: bound!(full, String::new(), "x".repeat(64)),
            }),
            C::ReportListRequest(ReportListRequest {
                page: bound!(full, 1, 1000),
            }),
            C::ReportVote(ReportVote {
                report: bound!(full, 0, u32::MAX),
                vote: bound!(full, ReportVoteKind::Consent, ReportVoteKind::Cancel),
            }),
            C::Question(Question {
                op: bound!(full, QuestionOp::Ask, QuestionOp::Status),
                name: bound!(full, None, Some("x".repeat(32))),
                text: bound!(full, None, Some("x".repeat(128))),
                count: bound!(full, None, Some(u16::MAX)),
                code: None,
            }),
            C::ElectionRequest(ElectionRequest {
                npc: bound!(full, 0, u32::MAX),
                op: bound!(full, ElectionOp::Schedule, ElectionOp::PostPlan),
                name: bound!(full, None, Some("x".repeat(32))),
                text: bound!(full, None, Some("x".repeat(1024))),
            }),
            C::ImpeachRequest(ImpeachRequest {
                npc: bound!(full, None, Some(u32::MAX)),
                op: bound!(full, ImpeachRequestOp::Propose, ImpeachRequestOp::Supporters),
                in_favour: bound!(full, None, Some(true)),
            }),
            C::RulerCommand(RulerCommand {
                command: bound!(full, RulerCommandKind::CoinEvent, RulerCommandKind::RoyalOrder),
                rate: bound!(full, None, Some(u8::MAX)),
                name: bound!(full, None, Some("x".repeat(32))),
                amount: bound!(full, None, Some(u64::MAX)),
                weather: bound!(full, None, Some(u16::MAX)),
                text: bound!(full, None, Some("x".repeat(256))),
            }),
            C::TreasuryRequest(TreasuryRequest {
                npc: bound!(full, 0, u32::MAX),
                op: bound!(full, TreasuryOp::Check, TreasuryOp::WriteIntroduction),
                rate: bound!(full, None, Some(100)),
                text: bound!(full, None, Some("x".repeat(256))),
            }),
            C::MapVoteRequest(MapVoteRequest {
                npc: bound!(full, 0, u32::MAX),
                op: bound!(full, MapVoteRequestOp::Time, MapVoteRequestOp::Vote),
                zone: bound!(full, None, Some(u16::MAX)),
            }),
            C::SiegeRequest(SiegeRequest {
                npc: bound!(full, 0, u32::MAX),
                castle: bound!(full, 0, u8::MAX),
                op: bound!(full, SiegeOp::Apply, SiegeOp::SetFee),
                town: bound!(full, None, Some(7)),
                rate: bound!(full, None, Some(100)),
                fee: bound!(full, None, Some(u64::MAX)),
            }),
            C::CloakBuy(CloakBuy {
                npc: bound!(full, 0, u32::MAX),
                cloak: bound!(full, 0, u16::MAX),
                colour: bound!(full, 0, 0x00ff_ffff),
            }),
        ] {
            let body = message.encode(0).unwrap();
            assert!(body.len() <= message.max_body_len(), "{:#06x}", message.id());
            assert!(
                message.max_body_len() <= CLIENT_BODY_LIMIT,
                "{:#06x}",
                message.id()
            );
            assert_eq!(C::decode(message.id(), &body, 0).unwrap(), message);
        }
        for message in [
            S::WarState(WarState {
                war: bound!(full, 0, u16::MAX),
                state: bound!(full, WarPhase::Closed, WarPhase::Closing),
                zones: bound!(full, vec![], vec![u16::MAX; 16]),
                seconds: bound!(full, None, Some(604800)),
                winner: bound!(full, None, Some(u8::MAX)),
                last_winner: bound!(full, None, Some(u8::MAX)),
            }),
            S::WarObjectives(WarObjectives {
                war: bound!(full, 0, u16::MAX),
                owners: bound!(
                    full,
                    vec![],
                    vec![
                        ObjectiveOwner {
                            index: u8::MAX,
                            owner: u8::MAX
                        };
                        256
                    ]
                ),
            }),
            S::WarObjectiveChange(WarObjectiveChange {
                war: bound!(full, 0, u16::MAX),
                index: bound!(full, 0, u8::MAX),
                owner: bound!(full, 0, u8::MAX),
            }),
            S::WarScore(WarScore {
                war: bound!(full, 0, u16::MAX),
                scores: bound!(
                    full,
                    vec![],
                    vec![
                        NationScore {
                            nation: u8::MAX,
                            score: i32::MAX
                        };
                        8
                    ]
                ),
            }),
            S::WarCounts(WarCounts {
                war: bound!(full, 0, u16::MAX),
                zone: bound!(full, 0, u16::MAX),
                counts: bound!(
                    full,
                    vec![],
                    vec![
                        NationCount {
                            nation: u8::MAX,
                            players: u16::MAX
                        };
                        8
                    ]
                ),
            }),
            S::Timer(Timer {
                slot: bound!(full, 0, 7),
                kind: bound!(full, 0, u16::MAX),
                seconds: bound!(full, None, Some(604800)),
                value: bound!(full, None, Some(i32::MAX)),
            }),
            S::EntityStanding(EntityStanding {
                id: bound!(full, 0, u32::MAX),
                standing: bound!(
                    full,
                    Standing { title: 0, flags: 0 },
                    Standing {
                        title: u16::MAX,
                        flags: u8::MAX
                    }
                ),
            }),
            S::ZoneRules(ZoneRules {
                zone: bound!(full, 0, u16::MAX),
                hostility: bound!(full, None, Some(u8::MAX)),
                trade_other_nations: bound!(full, false, true),
                talk_other_nations: bound!(full, false, true),
                tax_percent: bound!(full, 0, 100),
                flags: bound!(full, 0, u32::MAX),
            }),
            S::EventMarks(EventMarks {
                war: bound!(full, 0, u16::MAX),
                npcs: bound!(full, vec![], vec![u32::MAX; 4]),
                player: bound!(full, None, Some(u32::MAX)),
            }),
            S::Board(Board {
                npc: bound!(full, 0, u32::MAX),
                sections: bound!(
                    full,
                    vec![],
                    vec![
                        BoardSection {
                            section: u8::MAX,
                            rows: vec![
                                BoardRow {
                                    row: u8::MAX,
                                    name: "x".repeat(32),
                                    clan: Some(ClanTag {
                                        clan: u32::MAX,
                                        name: "x".repeat(48),
                                        symbol: u16::MAX
                                    }),
                                    value: Some(i64::MAX)
                                };
                                16
                            ]
                        };
                        8
                    ]
                ),
            }),
            S::StripItems(StripItems {
                op: bound!(full, StripOp::Set, StripOp::Clear),
                items: bound!(
                    full,
                    vec![],
                    vec![
                        StripItem {
                            key: "x".repeat(32),
                            style: 7,
                            order: u8::MAX,
                            label: Text::Literal("x".repeat(2048)),
                            text: Text::Literal("x".repeat(2048)),
                            minutes: Some(u32::MAX)
                        };
                        20
                    ]
                ),
                keys: bound!(full, vec![], vec!["x".repeat(32); 32]),
            }),
            S::ServerClock(ServerClock {
                utc: bound!(full, 0, u64::MAX),
                offset_minutes: bound!(full, -720, 840),
            }),
            S::NoticeLines(NoticeLines {
                lines: bound!(full, vec![], vec!["x".repeat(256); 40]),
            }),
            S::EventJoinResult(EventJoinResult {
                war: bound!(full, 0, u16::MAX),
                joined: bound!(full, false, true),
                code: bound!(full, WkcCode::Ok, WkcCode::Failed),
            }),
            S::RoomEventState(RoomEventState {
                event: bound!(full, 0, u16::MAX),
                phase: bound!(full, RoomEventPhase::None, RoomEventPhase::Decided),
                code: bound!(full, WkcCode::Ok, WkcCode::TooFew),
                joined: bound!(full, 0, u16::MAX),
                scores: bound!(
                    full,
                    vec![],
                    vec![
                        NationScore {
                            nation: u8::MAX,
                            score: i32::MIN,
                        },
                        NationScore {
                            nation: 0,
                            score: i32::MAX,
                        },
                    ]
                ),
                winner: bound!(full, None, Some(u8::MAX)),
                seconds: bound!(full, None, Some(u32::MAX)),
            }),
            S::DuelState(DuelState {
                state: bound!(full, DuelPhase::None, DuelPhase::Fighting),
                other: bound!(full, None, Some("x".repeat(32))),
                code: bound!(full, WkcCode::Ok, WkcCode::Failed),
                result: bound!(full, None, Some(DuelResult::Draw)),
            }),
            S::ArenaList(ArenaList {
                npc: bound!(full, 0, u32::MAX),
                page: bound!(full, 0, u8::MAX),
                pages: bound!(full, 1, 16),
                rooms: bound!(
                    full,
                    vec![],
                    vec![
                        ArenaRoom {
                            room: u16::MAX,
                            kind: ArenaKind::Single,
                            state: ArenaState::Playing,
                            locked: true,
                            name: "x".repeat(32),
                            manager: "x".repeat(32)
                        };
                        5
                    ]
                ),
            }),
            S::ArenaResult(ArenaResult {
                op: bound!(full, ArenaOp::Create, ArenaOp::List),
                code: bound!(full, WkcCode::Ok, WkcCode::Failed),
            }),
            S::Lobby(Lobby {
                room: bound!(full, 0, u16::MAX),
                name: bound!(full, String::new(), "x".repeat(32)),
                manager: bound!(full, String::new(), "x".repeat(32)),
                kind: bound!(full, ArenaKind::Clan, ArenaKind::Single),
                stadium: bound!(full, 0, u8::MAX),
                rule: bound!(full, 0, u8::MAX),
                stake: bound!(full, 0, u64::MAX),
                manager_is_you: bound!(full, false, true),
            }),
            S::LobbyMembers(LobbyMembers {
                groups: bound!(
                    full,
                    vec![],
                    vec![
                        LobbyGroup {
                            group: 1,
                            ready: true,
                            members: vec![
                                LobbyMember {
                                    name: "x".repeat(32),
                                    first: true,
                                    ready: true
                                };
                                16
                            ]
                        };
                        2
                    ]
                ),
            }),
            S::LobbyResult(LobbyResult {
                action: bound!(full, LobbyActionKind::Enter, LobbyActionKind::Start),
                code: bound!(full, WkcCode::Ok, WkcCode::Failed),
            }),
            S::LobbyChat(LobbyChat {
                from: bound!(full, None, Some("x".repeat(32))),
                text: bound!(full, String::new(), "x".repeat(256)),
            }),
            S::LobbyBets(LobbyBets {
                slots: bound!(
                    full,
                    vec![],
                    vec![
                        BetSlot {
                            slot: u8::MAX,
                            item: u32::MAX,
                            count: u32::MAX
                        };
                        4
                    ]
                ),
                code: bound!(full, WkcCode::Ok, WkcCode::Failed),
            }),
            S::ReportResult(ReportResult {
                code: bound!(full, WkcCode::Ok, WkcCode::Failed),
            }),
            S::Reported(Reported {
                reporter: bound!(full, String::new(), "x".repeat(32)),
                charge: bound!(full, String::new(), "x".repeat(64)),
                date: bound!(full, 0, u64::MAX),
            }),
            S::ReportList(ReportList {
                page: bound!(full, 0, u16::MAX),
                pages: bound!(full, 0, u16::MAX),
                rows: bound!(
                    full,
                    vec![],
                    vec![
                        ReportRow {
                            report: u32::MAX,
                            name: "x".repeat(32),
                            reporter: "x".repeat(32),
                            consents: u16::MAX,
                            objections: u16::MAX,
                            date: u64::MAX,
                            charge: "x".repeat(64),
                            mine: true
                        };
                        8
                    ]
                ),
                code: bound!(full, WkcCode::Ok, WkcCode::Failed),
            }),
            S::ReportVoteResult(ReportVoteResult {
                report: bound!(full, 0, u32::MAX),
                code: bound!(full, WkcCode::Ok, WkcCode::Failed),
            }),
            S::Question(Question {
                op: bound!(full, QuestionOp::Ask, QuestionOp::Status),
                name: bound!(full, None, Some("x".repeat(32))),
                text: bound!(full, None, Some("x".repeat(128))),
                count: bound!(full, None, Some(u16::MAX)),
                code: bound!(full, None, Some(WkcCode::Failed)),
            }),
            S::RulerOpen(RulerOpen {
                npc: bound!(full, 0, u32::MAX),
                window: bound!(full, RulerWindow::Election, RulerWindow::Treasury),
                ruler: bound!(full, None, Some("x".repeat(32))),
                treasury: bound!(full, None, Some(u64::MAX)),
                fund: bound!(full, None, Some(u64::MAX)),
                is_ruler: bound!(full, false, true),
            }),
            S::ElectionReply(ElectionReply {
                op: bound!(full, ElectionOp::Schedule, ElectionOp::PostPlan),
                code: bound!(full, WkcCode::Ok, WkcCode::Failed),
                phase: bound!(full, None, Some(ElectionPhase::ImpeachmentElection)),
                starts: bound!(full, None, Some(u64::MAX)),
                ends: bound!(full, None, Some(u64::MAX)),
                nominees: bound!(
                    full,
                    vec![],
                    vec![
                        ElectionNominee {
                            name: "x".repeat(32),
                            clan: Some(ClanTag {
                                clan: u32::MAX,
                                name: "x".repeat(48),
                                symbol: u16::MAX
                            })
                        };
                        10
                    ]
                ),
                text: bound!(full, None, Some("x".repeat(1024))),
            }),
            S::ImpeachReply(ImpeachReply {
                op: bound!(full, ImpeachReplyOp::Propose, ImpeachReplyOp::Prompt),
                code: bound!(full, WkcCode::Ok, WkcCode::Failed),
                phase: bound!(full, None, Some(ImpeachPhase::Public)),
                ends: bound!(full, None, Some(u64::MAX)),
                names: bound!(full, vec![], vec!["x".repeat(32); 64]),
            }),
            S::RulerCommandResult(RulerCommandResult {
                command: bound!(full, RulerCommandKind::CoinEvent, RulerCommandKind::RoyalOrder),
                code: bound!(full, WkcCode::Ok, WkcCode::Failed),
            }),
            S::TreasuryReply(TreasuryReply {
                op: bound!(full, TreasuryOp::Check, TreasuryOp::WriteIntroduction),
                code: bound!(full, WkcCode::Ok, WkcCode::Failed),
                amount: bound!(full, None, Some(u64::MAX)),
                rate: bound!(full, None, Some(u8::MAX)),
                text: bound!(full, None, Some("x".repeat(256))),
            }),
            S::MapVoteReply(MapVoteReply {
                npc: bound!(full, 0, u32::MAX),
                op: bound!(full, MapVoteReplyOp::Open, MapVoteReplyOp::Vote),
                code: bound!(full, WkcCode::Ok, WkcCode::Failed),
                closes_in: bound!(full, None, Some(2678400)),
                zones: bound!(
                    full,
                    vec![],
                    vec![
                        MapVotes {
                            zone: u16::MAX,
                            votes: u32::MAX
                        };
                        8
                    ]
                ),
                voted: bound!(full, None, Some(u16::MAX)),
            }),
            S::SiegeOpen(SiegeOpen {
                npc: bound!(full, 0, u32::MAX),
                window: bound!(full, SiegeWindow::Guard, SiegeWindow::Administration),
                castle: bound!(full, 0, u8::MAX),
                tax: bound!(full, None, Some(u64::MAX)),
            }),
            S::SiegeReply(SiegeReply {
                op: bound!(full, SiegeOp::Apply, SiegeOp::SetFee),
                code: bound!(full, WkcCode::Ok, WkcCode::Failed),
                castle: bound!(full, 0, u8::MAX),
                clans: bound!(
                    full,
                    vec![],
                    vec![
                        SiegeClan {
                            clan: ClanTag {
                                clan: u32::MAX,
                                name: "x".repeat(48),
                                symbol: u16::MAX
                            },
                            nation: u8::MAX,
                            members: u16::MAX
                        };
                        64
                    ]
                ),
                applicants: bound!(full, 0, u16::MAX),
                chosen: bound!(full, 0, u8::MAX),
                fee: bound!(full, None, Some(u64::MAX)),
                schedule: bound!(
                    full,
                    vec![],
                    vec![
                        SiegeSchedule {
                            kind: SiegeScheduleKind::Siege,
                            weekday: 6,
                            minute: 1439
                        };
                        8
                    ]
                ),
                rates: bound!(
                    full,
                    vec![],
                    vec![
                        SiegeRate {
                            town: u8::MAX,
                            rate: u8::MAX
                        };
                        8
                    ]
                ),
                collected: bound!(full, None, Some(u64::MAX)),
                own_listed: bound!(full, false, true),
            }),
            S::CastleOwner(CastleOwner {
                castle: bound!(full, 0, u8::MAX),
                owner: bound!(
                    full,
                    None,
                    Some(ClanTag {
                        clan: u32::MAX,
                        name: "x".repeat(48),
                        symbol: u16::MAX
                    })
                ),
            }),
            S::CloakList(CloakList {
                npc: bound!(full, 0, u32::MAX),
                cloaks: bound!(
                    full,
                    vec![],
                    vec![
                        CloakOffer {
                            cloak: u16::MAX,
                            price: u64::MAX,
                            clan_points: u64::MAX
                        };
                        1024
                    ]
                ),
                tint_points: bound!(full, None, Some(u64::MAX)),
            }),
            S::CloakResult(CloakResult {
                cloak: bound!(full, 0, u16::MAX),
                code: bound!(full, WkcCode::Ok, WkcCode::Failed),
            }),
        ] {
            let body = message.encode(0).unwrap();
            assert!(body.len() <= message.max_body_len(), "{:#06x}", message.id());
            assert!(
                message.max_body_len() <= SERVER_BODY_LIMIT,
                "{:#06x}",
                message.id()
            );
            assert_eq!(S::decode(message.id(), &body, 0).unwrap(), message);
        }
    }
}

// MSG-034 limits war requests to 2 KiB. NET-011 bounds the full server payload.
const CLIENT_BODY_LIMIT: usize = 2 * 1024;
const SERVER_BODY_LIMIT: usize = DEFAULT_SERVER_FRAME_LIMIT as usize - (FRAME_HEADER_LEN - size_of::<u32>());

#[test]
fn t_msg_30_war_fuzz_seeds_cover_each_direction_and_id() {
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/corpus/message_decode");
    let mut ids = Vec::new();
    for file in std::fs::read_dir(corpus).unwrap() {
        let file = file.unwrap();
        if !file.file_name().to_string_lossy().starts_with("war_") {
            continue;
        }
        let data = std::fs::read(file.path()).unwrap();
        let [lo, hi, 0, 0, body @ ..] = data.as_slice() else {
            panic!("invalid seed header: {:?}", file.file_name());
        };
        let id = u16::from_le_bytes([*lo, *hi]);
        if client_message_info(id).is_some() {
            assert_eq!(
                ClientMessage::decode(id, body, 0).unwrap().encode(0).unwrap(),
                body
            );
        }
        if server_message_info(id).is_some() {
            assert_eq!(
                ServerMessage::decode(id, body, 0).unwrap().encode(0).unwrap(),
                body
            );
        }
        ids.push(id);
    }
    ids.sort_unstable();
    let mut expected: Vec<_> = ClientMessage::IDS
        .iter()
        .chain(ServerMessage::IDS)
        .copied()
        .filter(|id| (0x0d00..=0x0dff).contains(id))
        .collect();
    expected.sort_unstable();
    expected.dedup();
    assert_eq!(ids, expected);
}

#[test]
fn t_msg_30_rejects_bad_counts_lengths_and_tags() {
    // Empty enclosing data would otherwise parse successfully.
    for (id, body, actual, max) in [
        (0x0d02, &[1, 0, 1, 1][..], 257, 256),               // Owners
        (0x0d10, &[1, 0, 0, 0, 1, 0, 0, 17, 0][..], 17, 16), // Board section rows
        (0x0d20, &[0, 21, 0][..], 21, 20),                   // Strip items
        (0x0d22, &[1, 0, 1, 1][..], 257, 256),               // Notice line
    ] {
        assert_eq!(
            ServerMessage::decode(id, body, 0).unwrap_err().reason,
            WireError::Bound { actual, max },
            "{id:#06x}",
        );
    }
    for (id, body, actual, max) in [
        (0x0d30, &[33, 0][..], 33, 32),                               // Duel target
        (0x0d35, &[1, 0, 0, 0, 0, 1, 0, b'x', 1, 17, 0][..], 17, 16), // Room password
    ] {
        assert_eq!(
            ClientMessage::decode(id, body, 0).unwrap_err().reason,
            WireError::Bound { actual, max },
            "{id:#06x}",
        );
    }

    let strip_prefix = [0, 1, 0, 0, 0, 0, 0];
    let strip = |tail: &[u8]| [strip_prefix.as_slice(), tail].concat();
    assert_eq!(
        ServerMessage::decode(0x0d20, &strip(&[1, 1, 8]), 0)
            .unwrap_err()
            .reason,
        WireError::Bound {
            actual: 2049,
            max: 2048
        },
    );
    assert_eq!(
        ServerMessage::decode(0x0d20, &strip(&[2, 0, 0, 0, 0, 0]), 0)
            .unwrap_err()
            .reason,
        WireError::UnknownEnum {
            name: "Text",
            value: 2
        },
    );
    // Extensible enums can append values in a later minor version (NET-020, VER-003).
    assert_eq!(
        ServerMessage::decode(0x0d41, &[255], 0).unwrap_err().reason,
        WireError::UnknownEnum {
            name: "WkcCode",
            value: 255
        },
    );
}

#[test]
fn t_msg_30_rejects_out_of_range_server_fields() {
    for (id, body, expected) in [
        (0x0d07, &[8, 0, 0, 0, 0][..], "slot"),
        (0x0d0a, &[1, 0, 0, 0, 0, 101, 0, 0, 0, 0][..], "tax_percent"),
        (0x0d21, &[0, 0, 0, 0, 0, 0, 0, 0, 73, 3][..], "offset_minutes"),
        (0x0d34, &[1, 0, 0, 0, 0, 0, 0, 0][..], "pages"),
        (
            0x0d20,
            &[0, 1, 0, 0, 0, 8, 0, 1, 0, 0, 1, 0, 0, 0, 0, 0][..],
            "style",
        ),
    ] {
        assert!(
            matches!(
                ServerMessage::decode(id, body, 0).unwrap_err().reason,
                WireError::InvalidField { field, .. } if field == expected
            ),
            "{id:#06x}"
        );
    }
    let timer = |seconds| {
        ServerMessage::Timer(Timer {
            slot: 7,
            kind: 2,
            seconds: Some(seconds),
            value: Some(-1),
        })
    };
    for seconds in [0, 604_800] {
        let message = timer(seconds);
        assert_eq!(
            ServerMessage::decode(message.id(), &message.encode(0).unwrap(), 0).unwrap(),
            message
        );
    }
    assert!(matches!(
        timer(604_801).encode(0).unwrap_err().reason,
        WireError::InvalidField { field: "seconds", .. }
    ));
}

#[test]
fn msg_030_application_bounds_are_decodable_for_typed_refusal() {
    for request in [
        ClientMessage::ArenaListRequest(ArenaListRequest { npc: 1, page: 16 }),
        ClientMessage::ReportListRequest(ReportListRequest { page: 0 }),
        ClientMessage::LobbyBet(LobbyBet {
            slot: 4,
            op: LobbyBetOp::Remove,
            at: None,
            serial: None,
            count: 0,
        }),
        ClientMessage::TreasuryRequest(TreasuryRequest {
            npc: 1,
            op: TreasuryOp::SetRate,
            rate: Some(101),
            text: None,
        }),
        ClientMessage::SiegeRequest(SiegeRequest {
            npc: 1,
            castle: 2,
            op: SiegeOp::SetRate,
            town: Some(8),
            rate: Some(101),
            fee: None,
        }),
    ] {
        assert_eq!(
            ClientMessage::decode(request.id(), &request.encode(0).unwrap(), 0).unwrap(),
            request
        );
    }
}

/// WAR-086 (Q-2533): `Reported` carries the reporter's name, the charge and the report's date, in
/// that order on the wire; the name keeps the 32-byte bound of character names and the charge 64.
#[test]
fn war_086_reported_carries_reporter_charge_and_date_at_their_bounds() {
    let message = ServerMessage::Reported(Reported {
        reporter: "Ann".into(),
        charge: "spam".into(),
        date: 0x0102_0304_0506_0708,
    });
    let body = message.encode(0).unwrap();
    assert_eq!(
        body,
        [&[3, 0][..], b"Ann", &[4, 0], b"spam", &[8, 7, 6, 5, 4, 3, 2, 1]].concat()
    );
    assert_eq!(ServerMessage::decode(0x0d42, &body, 0).unwrap(), message);
    for (reporter, charge, date) in [
        (String::new(), String::new(), 0),
        ("x".repeat(32), "x".repeat(64), u64::MAX),
    ] {
        let message = ServerMessage::Reported(Reported {
            reporter,
            charge,
            date,
        });
        let body = message.encode(0).unwrap();
        assert!(body.len() <= message.max_body_len());
        assert_eq!(ServerMessage::decode(0x0d42, &body, 0).unwrap(), message);
    }
    for (body, actual, max) in [
        ([&[33, 0][..], &[b'x'; 33]].concat(), 33, 32),
        ([&[0, 0][..], &[65, 0], &[b'x'; 65]].concat(), 65, 64),
    ] {
        assert_eq!(
            ServerMessage::decode(0x0d42, &body, 0).unwrap_err().reason,
            WireError::Bound { actual, max },
        );
    }
    let too_long = ServerMessage::Reported(Reported {
        reporter: "x".repeat(33),
        charge: String::new(),
        date: 0,
    });
    assert!(too_long.encode(0).is_err());
}
