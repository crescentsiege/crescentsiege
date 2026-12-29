//! GST-197 transport coverage for the specs/32 war catalogue and the WKC-001 skeleton.

use std::fmt::Write;

use cs_client::session::{
    m10::ClientMessage as M10,
    messages::{ClientMessage as World, NpcWindow, Pos, ServerMessage as S, StatValue},
    stub::{RecordedRequest, WorldRequest},
    war::{ClientMessage as C, *},
};

use super::{OWN, SessionEvent, SessionPort, WORLD, WorldScript, select, stub, world_event};

type Message = (&'static str, S);
type Send = (&'static str, WorldRequest, Vec<Message>);

// Exercise exactly the same requests and expected messages through the typed builder
// and through TOML. Each area uses independent world runs with fresh recording.
fn exchange(timeline: Vec<Message>, sends: Vec<Send>) {
    let mut builder = WorldScript::new(OWN);
    let mut fixture = format!("entity = {OWN}\n");
    for (fields, message) in &timeline {
        writeln!(&mut fixture, "[[timeline]]\ntick = 1\nmessage = {{{fields}}}").unwrap();
        builder = builder.at(1, message.clone());
    }
    for (request_fields, request, replies) in &sends {
        writeln!(&mut fixture, "[[replies]]\nrequest = {{{request_fields}}}").unwrap();
        builder = builder.on_send(
            request.clone(),
            replies.iter().map(|(_, message)| (1, message.clone())),
        );
        if replies.is_empty() {
            fixture.push_str("messages = []\n");
        }
        for (fields, _) in replies {
            writeln!(
                &mut fixture,
                "[[replies.messages]]\ntick = 1\nmessage = {{{fields}}}"
            )
            .unwrap();
        }
    }
    for script in [builder, WorldScript::parse(&fixture).unwrap()] {
        let mut port = stub(script, "");
        assert!(port.send_m12(C::DuelAnswer { accept: false }).is_err());
        port.connect(WORLD, "fixture", 1).unwrap();
        assert_eq!(port.poll(), Some(SessionEvent::Connected(WORLD)));
        select(&mut port);
        assert!(matches!(
            port.poll(),
            Some(SessionEvent::WorldMessage(S::EnterWorld { .. }))
        ));
        assert_eq!(port.poll(), None);

        port.advance(1.0 / 30.0);
        for (_, expected) in &timeline {
            assert_eq!(port.poll(), world_event(expected.clone()));
        }
        let mut recorded = Vec::new();
        for (index, (_, request, replies)) in sends.iter().enumerate() {
            let tick = u32::try_from(index).unwrap() * 3 + 2;
            port.advance(f64::from(tick) / 30.0);
            match request {
                WorldRequest::World(message) => port.send_world(message.clone()).unwrap(),
                WorldRequest::M10(message) => port.send_m10(message.clone()).unwrap(),
                WorldRequest::M12(message) => port.send_m12(message.clone()).unwrap(),
                WorldRequest::M11(_) | WorldRequest::M13(_) => {
                    unreachable!("M12 fixture uses world, event or war requests")
                }
            }
            assert_eq!(port.poll(), None);
            recorded.push(RecordedRequest {
                tick,
                request: request.clone(),
            });
            port.advance(f64::from(tick + 1) / 30.0);
            for (_, expected) in replies {
                assert_eq!(port.poll(), world_event(expected.clone()));
            }
            assert_eq!(port.poll(), None);
        }
        assert_eq!(port.poll(), None);
        assert_eq!(port.world_recording().requests(), recorded);
    }
}

fn clan() -> ClanTag {
    ClanTag {
        clan: 9,
        name: "Harbor Veterans of the Northern Frontier Brigade".into(),
        symbol: 3,
    }
}

#[test]
fn t_wkc_03_war_status_and_objectives_exchange() {
    exchange(
        vec![
            (
                "type='war_state',war=2,state='open',zones=[14,15],seconds=600,last_winner=1",
                S::WarState {
                    war: 2,
                    state: WarPhase::Open,
                    zones: vec![14, 15],
                    seconds: Some(600),
                    winner: None,
                    last_winner: Some(1),
                },
            ),
            (
                "type='war_objective_change',war=2,index=255,owner=2",
                S::WarObjectiveChange {
                    war: 2,
                    index: 255,
                    owner: 2,
                },
            ),
            (
                "type='war_counts',war=2,zone=14,counts=[{nation=1,players=6}]",
                S::WarCounts {
                    war: 2,
                    zone: 14,
                    counts: vec![NationCount {
                        nation: 1,
                        players: 6,
                    }],
                },
            ),
            (
                "type='timer',slot=7,kind=4,seconds=30,value=-1",
                S::Timer {
                    slot: 7,
                    kind: 4,
                    seconds: Some(30),
                    value: Some(-1),
                },
            ),
            (
                "type='zone_rules',zone=14,hostility=4,trade_other_nations=true,talk_other_nations=false,tax_percent=10,flags=3",
                S::ZoneRules {
                    zone: 14,
                    hostility: Some(4),
                    trade_other_nations: true,
                    talk_other_nations: false,
                    tax_percent: 10,
                    flags: 3,
                },
            ),
        ],
        vec![(
            "type='war_info_request',war=2",
            M10::WarInfoRequest { war: 2 }.into(),
            vec![
                (
                    "type='war_objectives',war=2,owners=[{index=255,owner=2}]",
                    S::WarObjectives {
                        war: 2,
                        owners: vec![ObjectiveOwner { index: 255, owner: 2 }],
                    },
                ),
                (
                    "type='war_score',war=2,scores=[{nation=1,score=-9}]",
                    S::WarScore {
                        war: 2,
                        scores: vec![NationScore { nation: 1, score: -9 }],
                    },
                ),
            ],
        )],
    );
}

#[test]
fn t_wkc_04_points_standing_and_board_exchanges() {
    // Points and standing are pushes and have no corresponding client request.
    exchange(
        vec![
            (
                "type='self_stats',hp=17,hp_max=20,mp=10,mp_max=12,stats=[{id=31,value=9},{id=32,value=1}],experience='18446744073709551615',hp_source=11",
                S::SelfStats {
                    hp: 17,
                    hp_max: 20,
                    mp: 10,
                    mp_max: 12,
                    stats: vec![StatValue { id: 31, value: 9 }, StatValue { id: 32, value: 1 }],
                    experience: u64::MAX,
                    hp_source: Some(11),
                    attack_interval: None,
                    attack_reach: None,
                    attack_centre_limit: None,
                },
            ),
            (
                "type='entity_standing',id=10,standing={title=5,flags=1}",
                S::EntityStanding {
                    id: OWN,
                    standing: Standing { title: 5, flags: 1 },
                },
            ),
        ],
        vec![],
    );
    exchange(
        vec![],
        vec![
            (
                "type='npc_menu_choice',npc=11,menu=3,choice=2",
                World::NpcMenuChoice {
                    npc: 11,
                    menu: 3,
                    choice: 2,
                }
                .into(),
                vec![(
                    "type='board',npc=11,sections=[{section=4,rows=[{row=3,name='Scout',clan={clan=9,name='Harbor Veterans of the Northern Frontier Brigade',symbol=3},value=-7},{row=0,name=''}]}]",
                    S::Board {
                        npc: 11,
                        sections: vec![BoardSection {
                            section: 4,
                            rows: vec![
                                BoardRow {
                                    row: 3,
                                    name: "Scout".into(),
                                    clan: Some(clan()),
                                    value: Some(-7),
                                },
                                BoardRow {
                                    row: 0,
                                    name: String::new(),
                                    clan: None,
                                    value: None,
                                },
                            ],
                        }],
                    },
                )],
            ),
            (
                "type='npc_window_close',npc=11,window='war'",
                World::NpcWindowClose {
                    npc: 11,
                    window: NpcWindow::War,
                    code: None,
                    detail: None,
                }
                .into(),
                vec![],
            ),
        ],
    );
}

#[test]
fn t_wkc_07_event_marks_and_loading_exchange() {
    exchange(
        vec![(
            "type='event_marks',war=2,npcs=[11,12],player=10",
            S::EventMarks {
                war: 2,
                npcs: vec![11, 12],
                player: Some(OWN),
            },
        )],
        vec![(
            "type='event_join',war=2,join=true",
            M10::EventJoin { war: 2, join: true }.into(),
            vec![
                (
                    "type='event_join_result',war=2,joined=true,code='ok'",
                    S::EventJoinResult {
                        war: 2,
                        joined: true,
                        code: WkcCode::Ok,
                    },
                ),
                (
                    "type='zone_change',zone=15,position=[0.0,1.0,2.0],heading=0.0",
                    S::ZoneChange {
                        zone: 15,
                        position: [0.0, 1.0, 2.0],
                        heading: 0.0,
                    },
                ),
                (
                    "type='event_marks',war=2,npcs=[]",
                    S::EventMarks {
                        war: 2,
                        npcs: vec![],
                        player: None,
                    },
                ),
            ],
        )],
    );
}

#[test]
fn t_wkc_08_duel_exchange() {
    exchange(
        vec![],
        vec![
            (
                "type='duel_challenge',target='Scout'",
                C::DuelChallenge {
                    target: "Scout".into(),
                }
                .into(),
                vec![(
                    "type='duel_state',state='waiting',other='Scout',code='ok'",
                    S::DuelState {
                        state: DuelPhase::Waiting,
                        other: Some("Scout".into()),
                        code: WkcCode::Ok,
                        result: None,
                    },
                )],
            ),
            (
                "type='duel_answer',accept=false",
                C::DuelAnswer { accept: false }.into(),
                vec![(
                    "type='duel_state',state='none',code={unknown=240}",
                    S::DuelState {
                        state: DuelPhase::None,
                        other: None,
                        code: WkcCode::Unknown(240),
                        result: None,
                    },
                )],
            ),
        ],
    );
}

#[test]
fn t_wkc_08_arena_exchange() {
    exchange(
        vec![],
        vec![
            (
                "type='arena_list_request',npc=11,page=0",
                C::ArenaListRequest { npc: 11, page: 0 }.into(),
                vec![(
                    "type='arena_list',npc=11,page=0,pages=1,rooms=[{room=7,kind='single',state='waiting',locked=true,name='Practice',manager='Scout'}]",
                    S::ArenaList {
                        npc: 11,
                        page: 0,
                        pages: 1,
                        rooms: vec![ArenaRoom {
                            room: 7,
                            kind: ArenaKind::Single,
                            state: ArenaState::Waiting,
                            locked: true,
                            name: "Practice".into(),
                            manager: "Scout".into(),
                        }],
                    },
                )],
            ),
            (
                "type='arena_join',npc=11,room=7,spectate=false,password='practice'",
                C::ArenaJoin {
                    npc: 11,
                    room: 7,
                    spectate: false,
                    password: Some("practice".into()),
                }
                .into(),
                vec![(
                    "type='arena_result',op='join',code='password'",
                    S::ArenaResult {
                        op: ArenaOp::Join,
                        code: WkcCode::Password,
                    },
                )],
            ),
            (
                "type='arena_create',npc=11,kind='clan',name='Final'",
                C::ArenaCreate {
                    npc: 11,
                    kind: ArenaKind::Clan,
                    name: "Final".into(),
                    password: None,
                }
                .into(),
                vec![
                    (
                        "type='arena_result',op='create',code='ok'",
                        S::ArenaResult {
                            op: ArenaOp::Create,
                            code: WkcCode::Ok,
                        },
                    ),
                    (
                        "type='lobby',room=8,name='Final',manager='Test Player',kind='clan',stadium=2,rule=1,stake='18446744073709551615',manager_is_you=true",
                        S::Lobby {
                            room: 8,
                            name: "Final".into(),
                            manager: "Test Player".into(),
                            kind: ArenaKind::Clan,
                            stadium: 2,
                            rule: 1,
                            stake: u64::MAX,
                            manager_is_you: true,
                        },
                    ),
                ],
            ),
            (
                "type='lobby_action',action='enter'",
                C::LobbyAction {
                    action: LobbyAction::Enter,
                }
                .into(),
                vec![
                    (
                        "type='lobby_result',action='enter',code='ok'",
                        S::LobbyResult {
                            action: LobbyAction::Enter,
                            code: WkcCode::Ok,
                        },
                    ),
                    (
                        "type='lobby_members',groups=[{group=0,ready=false,members=[{name='Scout',first=true,ready=true}]}]",
                        S::LobbyMembers {
                            groups: vec![LobbyGroup {
                                group: 0,
                                ready: false,
                                members: vec![LobbyMember {
                                    name: "Scout".into(),
                                    first: true,
                                    ready: true,
                                }],
                            }],
                        },
                    ),
                ],
            ),
            (
                "type='lobby_chat',text='Ready?'",
                C::LobbyChat {
                    from: None,
                    text: "Ready?".into(),
                }
                .into(),
                vec![(
                    "type='lobby_chat',from='Test Player',text='Ready?'",
                    S::LobbyChat {
                        from: Some("Test Player".into()),
                        text: "Ready?".into(),
                    },
                )],
            ),
            (
                "type='lobby_bet',slot=3,op='place',at={area=1,index=2},serial='18446744073709551615',count=5",
                C::LobbyBet {
                    slot: 3,
                    op: LobbyBetOp::Place,
                    at: Some(Pos { area: 1, index: 2 }),
                    serial: Some(u64::MAX),
                    count: 5,
                }
                .into(),
                vec![(
                    "type='lobby_bets',slots=[{slot=3,item=14,count=5}],code='ok'",
                    S::LobbyBets {
                        slots: vec![BetSlot {
                            slot: 3,
                            item: 14,
                            count: 5,
                        }],
                        code: WkcCode::Ok,
                    },
                )],
            ),
        ],
    );
}

#[test]
fn t_wkc_08_reports_and_questions_exchange() {
    exchange(
        vec![(
            "type='reported',reporter='Scout',charge='Late to practice',date='18446744073709551615'",
            S::Reported {
                reporter: "Scout".into(),
                charge: "Late to practice".into(),
                date: u64::MAX,
            },
        )],
        vec![
            (
                "type='report',name='Scout',charge='Missed objective'",
                C::Report {
                    name: "Scout".into(),
                    charge: "Missed objective".into(),
                }
                .into(),
                vec![(
                    "type='report_result',code='ok'",
                    S::ReportResult { code: WkcCode::Ok },
                )],
            ),
            (
                "type='report_list_request',page=1",
                C::ReportListRequest { page: 1 }.into(),
                vec![(
                    "type='report_list',page=1,pages=1,code='ok',rows=[{report=5,name='Scout',reporter='Test Player',consents=2,objections=1,date=42,charge='Missed objective',mine=true}]",
                    S::ReportList {
                        page: 1,
                        pages: 1,
                        code: WkcCode::Ok,
                        rows: vec![ReportRow {
                            report: 5,
                            name: "Scout".into(),
                            reporter: "Test Player".into(),
                            consents: 2,
                            objections: 1,
                            date: 42,
                            charge: "Missed objective".into(),
                            mine: true,
                        }],
                    },
                )],
            ),
            (
                "type='report_vote',report=5,vote='object'",
                C::ReportVote {
                    report: 5,
                    vote: ReportVote::Object,
                }
                .into(),
                vec![(
                    "type='report_vote_result',report=5,code='not_allowed'",
                    S::ReportVoteResult {
                        report: 5,
                        code: WkcCode::NotAllowed,
                    },
                )],
            ),
            (
                "type='question',op='status'",
                C::Question {
                    op: QuestionOp::Status,
                    name: None,
                    text: None,
                    count: None,
                    code: None,
                }
                .into(),
                vec![(
                    "type='question',op='status',count=0,code='ok'",
                    S::Question {
                        op: QuestionOp::Status,
                        name: None,
                        text: None,
                        count: Some(0),
                        code: Some(WkcCode::Ok),
                    },
                )],
            ),
        ],
    );
}

#[test]
fn t_wkc_08_map_vote_exchange() {
    exchange(
        vec![(
            "type='map_vote_reply',npc=11,op='open',code='ok',zones=[]",
            S::MapVoteReply {
                npc: 11,
                op: MapVoteReplyOp::Open,
                code: WkcCode::Ok,
                closes_in: None,
                zones: vec![],
                voted: None,
            },
        )],
        vec![
            (
                "type='map_vote_request',npc=11,op='maps'",
                C::MapVoteRequest {
                    npc: 11,
                    op: MapVoteRequestOp::Maps,
                    zone: None,
                }
                .into(),
                vec![(
                    "type='map_vote_reply',npc=11,op='maps',code='ok',closes_in=2678400,zones=[{zone=14,votes=0},{zone=15,votes=7}]",
                    S::MapVoteReply {
                        npc: 11,
                        op: MapVoteReplyOp::Maps,
                        code: WkcCode::Ok,
                        closes_in: Some(2_678_400),
                        zones: vec![MapVotes { zone: 14, votes: 0 }, MapVotes { zone: 15, votes: 7 }],
                        voted: None,
                    },
                )],
            ),
            (
                "type='map_vote_request',npc=11,op='vote',zone=14",
                C::MapVoteRequest {
                    npc: 11,
                    op: MapVoteRequestOp::Vote,
                    zone: Some(14),
                }
                .into(),
                vec![(
                    "type='map_vote_reply',npc=11,op='vote',code='ok',zones=[],voted=14",
                    S::MapVoteReply {
                        npc: 11,
                        op: MapVoteReplyOp::Vote,
                        code: WkcCode::Ok,
                        closes_in: None,
                        zones: vec![],
                        voted: Some(14),
                    },
                )],
            ),
        ],
    );
}

#[test]
fn t_wkc_08_ruler_and_election_exchange() {
    exchange(
        vec![(
            "type='ruler_open',npc=11,window='treasury',ruler='Test Player',treasury=400,fund='18446744073709551615',is_ruler=true",
            S::RulerOpen {
                npc: 11,
                window: RulerWindow::Treasury,
                ruler: Some("Test Player".into()),
                treasury: Some(400),
                fund: Some(u64::MAX),
                is_ruler: true,
            },
        )],
        vec![
            (
                "type='election_request',npc=11,op='vote',name='Scout'",
                C::ElectionRequest {
                    npc: 11,
                    op: ElectionOp::Vote,
                    name: Some("Scout".into()),
                    text: None,
                }
                .into(),
                vec![(
                    "type='election_reply',op='vote',code='ok',phase='election',starts=5,ends=60,nominees=[]",
                    S::ElectionReply {
                        op: ElectionOp::Vote,
                        code: WkcCode::Ok,
                        phase: Some(ElectionPhase::Election),
                        starts: Some(5),
                        ends: Some(60),
                        nominees: vec![],
                        text: None,
                    },
                )],
            ),
            (
                "type='election_request',npc=11,op='post_plan',text='Practice'",
                C::ElectionRequest {
                    npc: 11,
                    op: ElectionOp::PostPlan,
                    name: None,
                    text: Some("Practice".into()),
                }
                .into(),
                vec![(
                    "type='election_reply',op='post_plan',code='ok',nominees=[{name='Scout',clan={clan=9,name='Harbor Veterans of the Northern Frontier Brigade',symbol=3}}],text='Practice'",
                    S::ElectionReply {
                        op: ElectionOp::PostPlan,
                        code: WkcCode::Ok,
                        phase: None,
                        starts: None,
                        ends: None,
                        nominees: vec![ElectionNominee {
                            name: "Scout".into(),
                            clan: Some(clan()),
                        }],
                        text: Some("Practice".into()),
                    },
                )],
            ),
            (
                "type='impeach_request',op='senate_vote',in_favour=false",
                C::ImpeachRequest {
                    npc: None,
                    op: ImpeachRequestOp::SenateVote,
                    in_favour: Some(false),
                }
                .into(),
                vec![(
                    "type='impeach_reply',op='senate_vote',code='ok',phase='senate',ends=60,names=['Scout']",
                    S::ImpeachReply {
                        op: ImpeachReplyOp::SenateVote,
                        code: WkcCode::Ok,
                        phase: Some(ImpeachPhase::Senate),
                        ends: Some(60),
                        names: vec!["Scout".into()],
                    },
                )],
            ),
            (
                "type='ruler_command',command='prize',name='Scout',amount=2000000000",
                C::RulerCommand {
                    command: RulerCommand::Prize,
                    rate: None,
                    name: Some("Scout".into()),
                    amount: Some(2_000_000_000),
                    weather: None,
                    text: None,
                }
                .into(),
                vec![(
                    "type='ruler_command_result',command='prize',code='ok'",
                    S::RulerCommandResult {
                        command: RulerCommand::Prize,
                        code: WkcCode::Ok,
                    },
                )],
            ),
            (
                "type='treasury_request',npc=11,op='set_rate',rate=9",
                C::TreasuryRequest {
                    npc: 11,
                    op: TreasuryOp::SetRate,
                    rate: Some(9),
                    text: None,
                }
                .into(),
                vec![(
                    "type='treasury_reply',op='set_rate',code='ok',rate=9",
                    S::TreasuryReply {
                        op: TreasuryOp::SetRate,
                        code: WkcCode::Ok,
                        amount: None,
                        rate: Some(9),
                        text: None,
                    },
                )],
            ),
        ],
    );
}

#[test]
fn t_wkc_08_siege_and_cloak_exchange() {
    exchange(
        vec![
            (
                "type='castle_owner',castle=4,owner={clan=9,name='Harbor Veterans of the Northern Frontier Brigade',symbol=3}",
                S::CastleOwner {
                    castle: 4,
                    owner: Some(clan()),
                },
            ),
            (
                "type='siege_open',npc=11,window='administration',castle=4,tax='18446744073709551615'",
                S::SiegeOpen {
                    npc: 11,
                    window: SiegeWindow::Administration,
                    castle: 4,
                    tax: Some(u64::MAX),
                },
            ),
            (
                "type='cloak_list',npc=11,cloaks=[{cloak=3,price=9,clan_points='18446744073709551615'}],tint_points=3",
                S::CloakList {
                    npc: 11,
                    cloaks: vec![CloakOffer {
                        cloak: 3,
                        price: 9,
                        clan_points: u64::MAX,
                    }],
                    tint_points: Some(3),
                },
            ),
        ],
        vec![
            (
                "type='siege_request',npc=11,castle=4,op='set_fee',fee='18446744073709551615'",
                C::SiegeRequest {
                    npc: 11,
                    castle: 4,
                    op: SiegeOp::SetFee,
                    town: None,
                    rate: None,
                    fee: Some(u64::MAX),
                }
                .into(),
                vec![(
                    "type='siege_reply',op='set_fee',code='ok',castle=4,clans=[],applicants=0,chosen=0,fee='18446744073709551615',schedule=[],rates=[],own_listed=false",
                    S::SiegeReply {
                        op: SiegeOp::SetFee,
                        code: WkcCode::Ok,
                        castle: 4,
                        clans: vec![],
                        applicants: 0,
                        chosen: 0,
                        fee: Some(u64::MAX),
                        schedule: vec![],
                        rates: vec![],
                        collected: None,
                        own_listed: false,
                    },
                )],
            ),
            (
                "type='siege_request',npc=11,castle=4,op='challengers'",
                C::SiegeRequest {
                    npc: 11,
                    castle: 4,
                    op: SiegeOp::Challengers,
                    town: None,
                    rate: None,
                    fee: None,
                }
                .into(),
                vec![(
                    "type='siege_reply',op='challengers',code='ok',castle=4,clans=[{clan={clan=9,name='Harbor Veterans of the Northern Frontier Brigade',symbol=3},nation=2,members=12}],applicants=1,chosen=1,fee=50,schedule=[{kind='register_from',weekday=6,minute=1439}],rates=[{town=1,rate=6}],own_listed=true",
                    S::SiegeReply {
                        op: SiegeOp::Challengers,
                        code: WkcCode::Ok,
                        castle: 4,
                        clans: vec![SiegeClan {
                            clan: clan(),
                            nation: 2,
                            members: 12,
                        }],
                        applicants: 1,
                        chosen: 1,
                        fee: Some(50),
                        schedule: vec![SiegeSchedule {
                            kind: SiegeScheduleKind::RegisterFrom,
                            weekday: 6,
                            minute: 1439,
                        }],
                        rates: vec![SiegeRate { town: 1, rate: 6 }],
                        collected: None,
                        own_listed: true,
                    },
                )],
            ),
            (
                "type='cloak_buy',npc=11,cloak=3,colour=0x0012ABCD",
                C::CloakBuy {
                    npc: 11,
                    cloak: 3,
                    colour: 0x0012_ABCD,
                }
                .into(),
                vec![(
                    "type='cloak_result',cloak=3,code='not_enough_points'",
                    S::CloakResult {
                        cloak: 3,
                        code: WkcCode::NotEnoughPoints,
                    },
                )],
            ),
        ],
    );
}

#[test]
fn t_wkc_fixture_rejects_overflow_and_bad_payloads() {
    for (server, expected) in [
        ("type='event_marks',war=1,npcs=[1,2,3,4,5]", "EventMarks.npcs"),
        ("type='timer',slot=8,kind=1", "Timer.slot"),
        (
            "type='map_vote_reply',npc=1,op='time',code='ok',closes_in=2678401,zones=[]",
            "MapVoteReply.closes_in",
        ),
        (
            "type='board',npc=1,sections=[{section=1,rows=[{row=1,name='Scout',extra=1}]}]",
            "unknown field",
        ),
    ] {
        let fixture = format!("entity=10\n[[timeline]]\ntick=0\nmessage={{{server}}}");
        assert!(
            WorldScript::parse(&fixture)
                .unwrap_err()
                .to_string()
                .contains(expected)
        );
    }
    for (request, expected) in [
        (
            "type='lobby_chat',from='Scout',text='Hi'",
            "client LobbyChat.from",
        ),
        ("type='question',op='status',code='ok'", "client Question.code"),
        ("type='election_request',npc=1,op='open'", "unknown variant"),
    ] {
        let fixture = format!("entity=10\n[[replies]]\nrequest={{{request}}}\nmessages=[]");
        assert!(
            WorldScript::parse(&fixture)
                .unwrap_err()
                .to_string()
                .contains(expected)
        );
    }
}

/// WAR-106, WKC-108 (Q-2524): a `CloakList` fixture carries up to 1,024 rows, the specs/32 bound, and every row
/// reaches the session; 1,025 rows are refused.
#[test]
fn wkc_108_q2524_cloak_list_fixture_takes_1024_rows() {
    let offers = |rows: u16| {
        (1..=rows)
            .map(|cloak| CloakOffer {
                cloak,
                price: u64::from(cloak),
                clan_points: 0,
            })
            .collect::<Vec<_>>()
    };
    let fixture = |rows: u16| {
        let mut cloaks = String::new();
        for offer in offers(rows) {
            write!(
                &mut cloaks,
                "{{cloak={},price={},clan_points=0}},",
                offer.cloak, offer.price
            )
            .unwrap();
        }
        format!(
            "entity = {OWN}\n[[timeline]]\ntick = 1\nmessage = {{type='cloak_list',npc=11,cloaks=[{cloaks}]}}"
        )
    };
    for rows in [498, 1024] {
        let script = WorldScript::parse(&fixture(rows)).unwrap();
        let mut port = stub(script, "");
        port.connect(WORLD, "fixture", 1).unwrap();
        assert_eq!(port.poll(), Some(SessionEvent::Connected(WORLD)));
        select(&mut port);
        assert!(matches!(
            port.poll(),
            Some(SessionEvent::WorldMessage(S::EnterWorld { .. }))
        ));
        port.advance(1.0 / 30.0);
        assert_eq!(
            port.poll(),
            world_event(S::CloakList {
                npc: 11,
                cloaks: offers(rows),
                tint_points: None,
            }),
            "{rows} rows"
        );
    }
    let refusal = WorldScript::parse(&fixture(1025)).unwrap_err().to_string();
    assert!(
        refusal.contains("CloakList.cloaks length 1025 exceeds 1024"),
        "{refusal}"
    );
}

#[test]
fn t_wkc_01_m12_hud_registers_synthetic_windows_and_lists_missing_controls() {
    use cs_formats::{
        layout::{self, LayoutNode, NodeKind, registry},
        table::{NoResolver, compile_with_schema},
    };
    use cs_profile::ProfileSource;

    fn node(id: &str, kind: NodeKind, children: Vec<LayoutNode>) -> LayoutNode {
        LayoutNode {
            kind,
            id: id.into(),
            rect: [0, 0, 80, 60],
            drag: None,
            role: 0,
            tooltip: None,
            sounds: Default::default(),
            resident: Default::default(),
            hidden: false,
            children,
        }
    }

    fn group(id: &str, children: Vec<LayoutNode>) -> LayoutNode {
        node(id, NodeKind::Window { styles: vec![] }, children)
    }

    fn button(id: &str, children: Vec<LayoutNode>) -> LayoutNode {
        node(
            id,
            NodeKind::Button {
                mode: Default::default(),
                hit: None,
            },
            children,
        )
    }

    fn image(id: &str) -> LayoutNode {
        node(
            id,
            NodeKind::Image {
                texture: None,
                uv: [0.0; 4],
                animated: false,
                fps: 0.0,
            },
            vec![],
        )
    }

    fn label(id: &str) -> LayoutNode {
        node(
            id,
            NodeKind::Text(layout::Text {
                font: layout::Font {
                    role: "ui".into(),
                    size: 12.0,
                    bold: false,
                    italic: false,
                },
                colour: u32::MAX,
                text: None,
                line_spacing: 0,
                single_line: true,
                align: Default::default(),
                valign: Default::default(),
                shadow: false,
            }),
            vec![],
        )
    }

    let mut source = cs_testdata::hud::source(cs_testdata::hud::HUD, false)
        .unwrap()
        .with(
            cs_profile::MANIFEST_ID,
            "name='war-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','wkc']",
        )
        .with(
            "profile/wkc.toml",
            r#"
[wkc.windows.arena_list]
search = ["panel", "root"]
number = "02"

[wkc.windows.arena_list.ids]
btn_game01 = "row1"

[wkc.windows.map_vote.ids]
"group_menu/Main_talk" = "group_menu/heading"

[wkc.windows.vote_board.ids]
nation_image_1 = "own_nation"
nation_image_2 = "other_nation"

[wkc.cloak]
mode = "grid"
"#,
        );
    let registry_bytes = source
        .read(registry::ASSET_ID, cs_profile::MAX_FILE_BYTES)
        .unwrap();
    let mut windows: toml::Table = toml::from_str(std::str::from_utf8(&registry_bytes).unwrap()).unwrap();
    let m12 = [
        "war_timer",
        "vote_board",
        "arena_list",
        "arena_create",
        "arena_message",
        "arena_password",
        "arena_count",
        "arena_lobby",
        "report_check",
        "map_vote",
        "ruler_box",
        "ruler_choice",
        "election",
        "election_nominate",
        "election_list",
        "election_board",
        "election_plan",
        "treasury",
        "tax_rate",
        "introduction",
        "castle_guard",
        "siege_applicants",
        "siege_defenders",
        "siege_schedule",
        "castle_admin",
        "castle_tariff",
        "castle_collect",
        "castle_rate_message",
        "castle_rate",
        "confirm_box",
        "cloak_list",
        "cloak_shop",
        "cloak_palette",
        "catapult",
    ];
    for name in m12 {
        let asset = format!("ui/m12/{name}.cslayout");
        windows.insert(
            name.into(),
            toml::Value::Table(toml::Table::from_iter([
                ("layout".into(), toml::Value::String(asset.clone())),
                ("template".into(), toml::Value::Boolean(name == "war_timer")),
            ])),
        );
        let children = match name {
            "war_timer" => vec![label("STR_TIME"), button("str_note", vec![])],
            // WKC-001 (Q-2427): a vote board's nation picture may be a text standing for it.
            "vote_board" => vec![
                group("ranked", vec![label("row_id_0")]),
                image("own_nation"),
                label("other_nation"),
            ],
            "arena_list" => vec![
                group("PANEL", vec![button("ROW1", vec![]), label("text_Manager01")]),
                button("ROW1", vec![]),
                group("unsearched", vec![button("btn_game02", vec![])]),
            ],
            "report_check" => vec![
                button("btn_doing0", vec![label("text_forward"), label("text_back")]),
                button("btn_doing1", vec![label("text_forward")]),
                label("text_back"),
            ],
            "map_vote" => vec![group("GROUP_MENU", vec![label("HEADING")])],
            "election_list" => vec![label("strid00"), button("btn00", vec![])],
            "cloak_shop" => vec![button("btn_base_prev", vec![])],
            _ => vec![],
        };
        source.insert(
            asset,
            layout::write(&layout::Layout {
                format: layout::FORMAT_VERSION,
                design_size: [800, 600],
                root: group("root", children),
            })
            .unwrap(),
        );
    }
    source.insert(
        registry::ASSET_ID,
        toml::to_string(&windows).unwrap().into_bytes(),
    );

    let tables = cs_profile::engine::engine_tables().unwrap();
    let board = compile_with_schema(
        tables.get("board_sections").unwrap(),
        "tables/board_sections.toml",
        b"[[row]]\nsection=3\ngroup='ranked'\nprefix='row_'\nrows=1",
        &NoResolver,
        &Default::default(),
    )
    .unwrap();
    source.insert("tables/board_sections.cstbl", board.bytes);

    let (mut front, _, recording) = super::movement_session_from(WorldScript::new(OWN), &source, |_| {});
    let hud = front.hud().unwrap();
    for (window, path) in [
        ("war_timer", "str_time"),
        ("vote_board", "ranked/row_id_0"),
        ("arena_list", "text_Manager01"),
        ("report_check", "btn_doing0/text_forward"),
        ("report_check", "btn_doing0/text_back"),
        ("report_check", "btn_doing1/text_forward"),
        ("map_vote", "group_menu/Main_talk"),
        ("election_list", "strid00"),
        ("election_list", "btn00"),
        ("cloak_shop", "btn_base_prev"),
    ] {
        assert!(hud.m12_control(window, path).is_some(), "{window}/{path}");
    }
    let board = front
        .ui
        .windows
        .window(front.ui.windows.named_window("vote_board").unwrap())
        .unwrap();
    let hidden = |path| board.tree.node(board.tree.find([path]).unwrap()).unwrap().hidden;
    assert!(!hidden("own_nation"));
    assert!(hidden("other_nation"));
    let arena = front
        .ui
        .windows
        .window(front.ui.windows.named_window("arena_list").unwrap())
        .unwrap();
    assert_eq!(
        hud.m12_control("arena_list", "btn_game01"),
        arena.tree.find(["PANEL", "ROW1"])
    );
    assert!(hud.m12_control("arena_list", "btn_game02").is_none());
    assert!(hud.m12_control("war_timer", "str_note").is_none());
    let missing: Vec<_> = hud.missing_bindings().collect();
    assert!(missing.contains(&("ui/m12/war_timer.cslayout", "str_note")));
    assert!(missing.contains(&("ui/m12/vote_board.cslayout", "ranked/row_mark_0")));
    assert!(!missing.contains(&("ui/m12/arena_list.cslayout", "btn_game02")));
    assert!(missing.contains(&("ui/m12/report_check.cslayout", "btn_doing1/text_back")));
    assert!(!missing.contains(&("ui/m12/arena_password.cslayout", "btn_cancel")));
    assert!(!missing.contains(&("ui/m12/cloak_shop.cslayout", "btn_prev")));
    for name in m12 {
        let window = front.ui.windows.named_window(name);
        if name == "war_timer" {
            assert!(window.is_none()); // The bound timer is the hidden template instance.
        } else {
            let id = window.unwrap();
            let instance = front.ui.windows.window(id).unwrap();
            assert!(!instance.visible(), "{name}");
            assert!(instance.tree.root().is_some(), "{name}");
            assert_eq!(front.ui.windows.create(name, 1), Some(id));
        }
    }
    assert!(
        !recording
            .requests()
            .iter()
            .any(|row| matches!(row.request, WorldRequest::M12(_)))
    );
}

#[path = "m12_wave_a.rs"]
mod wave_a;

#[path = "m12_wave_b.rs"]
mod wave_b;

#[path = "m12_wave_c.rs"]
mod wave_c;
