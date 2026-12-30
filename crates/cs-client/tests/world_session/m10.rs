//! GST-197 client-local exchanges for T-MSG-50, T-MSG-60 and the M10 0x0D20/0x1120 messages.

use std::fmt::Write;

use cs_client::session::{
    helper::TownCode,
    m10::ClientMessage as M10,
    messages::{ClientMessage, ItemDetail, ServerMessage, StrId},
    npc::*,
    scenes::{StripItem, StripOp, Text, WkcCode},
    stub::{MapNote, RecordedRequest, WorldRequest},
};

use super::{OWN, SessionEvent, SessionPort, WORLD, WorldScript, select, stub, world_event};

fn id(value: &str) -> StrId {
    value.parse().unwrap()
}

fn open(script: WorldScript) -> cs_client::front::stub::StubPort {
    let mut port = stub(script, "");
    port.connect(WORLD, "fixture", 1).unwrap();
    assert_eq!(port.poll(), Some(SessionEvent::Connected(WORLD)));
    select(&mut port);
    assert!(matches!(
        port.poll(),
        Some(SessionEvent::WorldMessage(ServerMessage::EnterWorld {
            entity: OWN,
            ..
        }))
    ));
    port
}

fn send(port: &mut impl SessionPort, request: WorldRequest) {
    match request {
        WorldRequest::World(message) => port.send_world(message).unwrap(),
        WorldRequest::M10(message) => port.send_m10(message).unwrap(),
        WorldRequest::M11(message) => port.send_m11(message).unwrap(),
        WorldRequest::M12(message) => port.send_m12(message).unwrap(),
        WorldRequest::M13(message) => port.send_m13(message).unwrap(),
    }
}

#[test]
fn t_msg_50_t_msg_60_m10_catalogue_round_trips_through_both_stub_entry_points() {
    let requests: [(&str, WorldRequest); 24] = [
        (
            "type='npc_answer',token=21,choice=11,pick=3",
            M10::NpcAnswer {
                token: 21,
                choice: 11,
                pick: Some(3),
            }
            .into(),
        ),
        (
            "type='npc_prompt_answer',token=22,number=-10",
            M10::NpcPromptAnswer {
                token: 22,
                number: Some(-10),
                text: None,
            }
            .into(),
        ),
        (
            "type='npc_dialog_close',token=21,reason='closed'",
            M10::NpcDialogClose {
                token: 21,
                reason: DialogCloseReason::Closed,
            }
            .into(),
        ),
        (
            "type='npc_quest_choose',npc=12,quest=0",
            M10::NpcQuestChoose { npc: 12, quest: 0 }.into(),
        ),
        (
            "type='warp_choose',token=23,id=1",
            M10::WarpChoose { token: 23, id: 1 }.into(),
        ),
        (
            "type='quest_request',seq=32,action='check',quest=7,npc=12",
            M10::QuestRequest {
                seq: 32,
                action: QuestAction::Check,
                quest: 7,
                npc: Some(12),
                pick: None,
            }
            .into(),
        ),
        (
            "type='party_invite',name='Fixture Leader'",
            M10::PartyInvite {
                name: "Fixture Leader".into(),
            }
            .into(),
        ),
        (
            "type='party_answer',from='18446744073709551615',accept=false,blocked=true",
            M10::PartyAnswer {
                from: u64::MAX,
                accept: false,
                blocked: true,
            }
            .into(),
        ),
        ("type='party_leave'", M10::PartyLeave {}.into()),
        (
            "type='party_kick',member=71",
            M10::PartyKick { member: 71 }.into(),
        ),
        ("type='party_disband'", M10::PartyDisband {}.into()),
        (
            "type='party_promote',member=71",
            M10::PartyPromote { member: 71 }.into(),
        ),
        (
            "type='party_loot',mode='random'",
            M10::PartyLoot {
                mode: PartyLootMode::Random,
            }
            .into(),
        ),
        (
            "type='board_query',page=0,kind='all',zone=14,level_band=0",
            M10::BoardQuery {
                page: 0,
                kind: BoardQueryKind::All,
                zone: Some(14),
                level_band: 0,
            }
            .into(),
        ),
        (
            "type='board_register',kind='party',wanted=4,message='Practice party'",
            M10::BoardRegister {
                kind: BoardKind::Party,
                wanted: 4,
                message: "Practice party".into(),
            }
            .into(),
        ),
        ("type='board_remove'", M10::BoardRemove {}.into()),
        (
            "type='board_join_ask',leader='Fixture Leader'",
            M10::BoardJoinAsk {
                leader: "Fixture Leader".into(),
            }
            .into(),
        ),
        (
            "type='board_join_answer',seeker=72,accept=true",
            M10::BoardJoinAnswer {
                seeker: 72,
                accept: true,
            }
            .into(),
        ),
        ("type='town_return',seq=101", M10::TownReturn { seq: 101 }.into()),
        ("type='recommend',target=11", M10::Recommend { target: 11 }.into()),
        (
            "type='event_join',war=2,join=true",
            M10::EventJoin { war: 2, join: true }.into(),
        ),
        (
            "type='object_use',event_id=9",
            ClientMessage::ObjectUse { event_id: 9 }.into(),
        ),
        (
            "type='stat_reset',npc=12,query=false,price='18446744073709551615'",
            ClientMessage::StatReset {
                npc: 12,
                query: false,
                price: u64::MAX,
            }
            .into(),
        ),
        (
            "type='interact',target=12",
            ClientMessage::Interact { target: 12 }.into(),
        ),
    ];
    let timeline = [
        (
            "type='npc_dialog',npc=12,token=21,style='talk',window='npc_dialogue',title='fixture.title',fallback_title='fixture.goal',text='fixture.greeting',args=['friend'],portrait=2,choices=[{label='fixture.yes',args=[]}],quest={quest=7,step=32,variant=15},close_after=3",
            ServerMessage::NpcDialog {
                npc: Some(12),
                token: 21,
                style: DialogStyle::Talk,
                window: Some("npc_dialogue".into()),
                title: Some(id("fixture.title")),
                text: id("fixture.greeting"),
                args: vec!["friend".into()],
                portrait: 2,
                choices: vec![DialogChoice {
                    label: id("fixture.yes"),
                    args: vec![],
                }],
                quest: Some(DialogQuest {
                    quest: 7,
                    step: 32,
                    variant: 15,
                }),
                close_after: Some(3),
                sound: None,
                fallback_title: Some(id("fixture.goal")),
                pages: vec![],
            },
        ),
        (
            "type='npc_prompt',token=22,text='fixture.number',args=[],kind='number',min=-10,max=10,max_len=64",
            ServerMessage::NpcPrompt {
                npc: None,
                token: 22,
                text: id("fixture.number"),
                args: vec![],
                kind: PromptKind::Number,
                min: -10,
                max: 10,
                max_len: 64,
            },
        ),
        (
            "type='npc_dialog_close',token=21,reason='too_far'",
            ServerMessage::NpcDialogClose {
                token: 21,
                reason: DialogCloseReason::TooFar,
            },
        ),
        (
            "type='npc_quest_list',npc=12,text='fixture.list',args=[],quests=[{quest=7,status='available'},{quest=8}],more=true",
            ServerMessage::NpcQuestList {
                npc: 12,
                title: None,
                text: id("fixture.list"),
                args: vec![],
                quests: vec![
                    NpcQuest {
                        quest: 7,
                        status: Some(QuestStatus::Available),
                    },
                    NpcQuest {
                        quest: 8,
                        status: None,
                    },
                ],
                more: true,
                extra: vec![],
                portrait: 0,
            },
        ),
        (
            "type='stat_reset_result',query=true,code='ok',price='18446744073709551615',free_points=100,detail={text='fixture.details',args=['100']}",
            ServerMessage::StatResetResult {
                query: true,
                code: StatResetCode::Ok,
                price: u64::MAX,
                free_points: 100,
                detail: Some(ItemDetail {
                    text: id("fixture.details"),
                    args: vec!["100".into()],
                }),
            },
        ),
        (
            "type='warp_list',token=23,source='object',source_id=9,entries=[{id=1,name='fixture.destination',notice='fixture.notice',price=300,zone=8,min_level=2}]",
            ServerMessage::WarpList {
                token: 23,
                source: WarpSource::Object,
                source_id: 9,
                entries: vec![WarpEntry {
                    id: 1,
                    name: id("fixture.destination"),
                    notice: Some(id("fixture.notice")),
                    price: 300,
                    zone: 8,
                    min_level: 2,
                }],
            },
        ),
        (
            "type='warp_result',id=1,name='fixture.destination',code='level_range',args=['2','8']",
            ServerMessage::WarpResult {
                id: 1,
                name: Some(id("fixture.destination")),
                code: WarpCode::LevelRange,
                args: vec!["2".into(), "8".into()],
                detail: None,
            },
        ),
        (
            "type='object_result',event_id=9,service='bind',code='ok'",
            ServerMessage::ObjectResult {
                event_id: 9,
                service: ObjectService::Bind,
                code: ObjectCode::Ok,
            },
        ),
        (
            "type='quest_list',part=0,parts=1,records=[]",
            ServerMessage::QuestList {
                part: 0,
                parts: 1,
                records: vec![],
            },
        ),
        (
            "type='quest_update',record={quest=7,status='done',step=1,variant=0,counters=[2],completions=1,completed_at='18446744073709551615'},deleted=true,reason='complete'",
            ServerMessage::QuestUpdate {
                record: QuestRecord {
                    quest: 7,
                    status: QuestStatus::Done,
                    step: 1,
                    variant: 0,
                    counters: vec![2],
                    completions: 1,
                    completed_at: Some(u64::MAX),
                },
                deleted: true,
                reason: QuestUpdateReason::Complete,
            },
        ),
        (
            "type='quest_counter',quest=7,index=3,value=5",
            ServerMessage::QuestCounter {
                quest: 7,
                index: 3,
                value: 5,
            },
        ),
        (
            "type='quest_result',quest=7,code='choose'",
            ServerMessage::QuestResult {
                seq: None,
                quest: 7,
                code: QuestCode::Choose,
                detail: None,
            },
        ),
        (
            "type='quest_reward',quest=7,rewards=[{kind='experience',item=0,count=123}]",
            ServerMessage::QuestReward {
                quest: 7,
                rewards: vec![QuestRewardEntry {
                    kind: QuestRewardKind::Experience,
                    item: 0,
                    count: 123,
                }],
            },
        ),
        (
            "type='quest_map_open',location=25",
            ServerMessage::QuestMapOpen { location: 25 },
        ),
        (
            "type='party_invited',from=71,name='Fixture Leader',level=3,class=9,expires=30",
            ServerMessage::PartyInvited {
                from: 71,
                name: "Fixture Leader".into(),
                level: 3,
                class: 9,
                expires: 30,
            },
        ),
        (
            "type='party_refused',name='Fixture Leader',code='self'",
            ServerMessage::PartyRefused {
                name: "Fixture Leader".into(),
                code: PartyCode::Self_,
                detail: None,
            },
        ),
        (
            "type='party_member',member={id=71,entity=11,name='Fixture Leader',leader=true,level=3,class=9,race=300,nation=1,hp=4,hp_max=8,mp=2,mp_max=6,zone=14,online=true}",
            ServerMessage::PartyMember {
                member: Member {
                    id: 71,
                    entity: Some(11),
                    name: "Fixture Leader".into(),
                    leader: true,
                    level: 3,
                    class: 9,
                    race: 300,
                    nation: 1,
                    hp: 4,
                    hp_max: 8,
                    mp: 2,
                    mp_max: 6,
                    zone: 14,
                    online: true,
                },
            },
        ),
        (
            "type='party_removed',member=71,reason='zone'",
            ServerMessage::PartyRemoved {
                member: 71,
                reason: PartyRemovedReason::Zone,
            },
        ),
        (
            "type='party_disbanded',reason='too_few'",
            ServerMessage::PartyDisbanded {
                reason: PartyDisbandedReason::TooFew,
            },
        ),
        (
            "type='party_leader',member=71",
            ServerMessage::PartyLeader { member: 71 },
        ),
        (
            "type='party_vitals',vitals=[{member=71,hp=4,hp_max=8,mp=2,mp_max=6}]",
            ServerMessage::PartyVitals {
                vitals: vec![PartyVital {
                    member: 71,
                    hp: 4,
                    hp_max: 8,
                    mp: 2,
                    mp_max: 6,
                }],
            },
        ),
        (
            "type='party_member_info',member=71,level=3,class=9,zone=14,online=false",
            ServerMessage::PartyMemberInfo {
                member: 71,
                level: 3,
                class: 9,
                zone: 14,
                online: false,
                entity: None,
            },
        ),
        (
            "type='party_status',member=71,kind=255,on=true",
            ServerMessage::PartyStatus {
                member: 71,
                kind: 255,
                on: true,
            },
        ),
        (
            "type='party_positions',positions=[{member=71,zone=14,x=2.5,z=-4.25}]",
            ServerMessage::PartyPositions {
                positions: vec![PartyPosition {
                    member: 71,
                    zone: 14,
                    x: 2.5,
                    z: -4.25,
                }],
            },
        ),
        (
            "type='party_info',party=30,leader=71,loot='round_robin',max_size=8",
            ServerMessage::PartyInfo {
                party: 30,
                leader: 71,
                loot: PartyLootMode::RoundRobin,
                max_size: 8,
            },
        ),
        (
            "type='party_result',code='ok'",
            ServerMessage::PartyResult {
                code: PartyCode::Ok,
                detail: None,
            },
        ),
        (
            "type='board_list',page=1,pages=2,entries=[{owner=71,name='Fixture Leader',kind='party',level=3,class=9,wanted=4,zone=14,members=2,nation=1,message='Practice party'}]",
            ServerMessage::BoardList {
                page: 1,
                pages: 2,
                entries: vec![BoardEntry {
                    owner: 71,
                    name: "Fixture Leader".into(),
                    kind: BoardKind::Party,
                    level: 3,
                    class: 9,
                    wanted: 4,
                    zone: 14,
                    members: 2,
                    nation: 1,
                    message: "Practice party".into(),
                }],
            },
        ),
        (
            "type='board_result',action='removed',kind='party',code='ok'",
            ServerMessage::BoardResult {
                action: BoardAction::Removed,
                kind: BoardKind::Party,
                code: PartyCode::Ok,
            },
        ),
        (
            "type='board_join_asked',from=72,name='Fixture Seeker',level=4,class=5",
            ServerMessage::BoardJoinAsked {
                from: 72,
                name: "Fixture Seeker".into(),
                level: 4,
                class: 5,
            },
        ),
        (
            "type='board_join_declined',leader='Fixture Leader',code='declined'",
            ServerMessage::BoardJoinDeclined {
                leader: "Fixture Leader".into(),
                code: PartyCode::Declined,
            },
        ),
        (
            "type='town_result',seq=101,code='no_point'",
            ServerMessage::TownResult {
                seq: 101,
                code: TownCode::NoPoint,
            },
        ),
        (
            "type='money_bonus',id=11,times=10000",
            ServerMessage::MoneyBonus { id: 11, times: 10000 },
        ),
        (
            "type='strip_items',op='set',items=[{key='fixture.event',style=7,order=3,label={kind='str',id='fixture.label',args=['one']},text={kind='literal',text='Practice event'},minutes=10}]",
            ServerMessage::StripItems {
                op: StripOp::Set,
                items: vec![StripItem {
                    key: "fixture.event".into(),
                    style: 7,
                    order: 3,
                    label: Text::Str {
                        id: id("fixture.label"),
                        args: vec!["one".into()],
                    },
                    text: Text::Literal {
                        text: "Practice event".into(),
                    },
                    minutes: Some(10),
                }],
                keys: vec![],
            },
        ),
        (
            "type='strip_items',op='remove',keys=['fixture.event']",
            ServerMessage::StripItems {
                op: StripOp::Remove,
                items: vec![],
                keys: vec!["fixture.event".into()],
            },
        ),
        (
            "type='strip_items',op='clear'",
            ServerMessage::StripItems {
                op: StripOp::Clear,
                items: vec![],
                keys: vec![],
            },
        ),
        (
            "type='server_clock',utc='18446744073709551615',offset_minutes=-720",
            ServerMessage::ServerClock {
                utc: u64::MAX,
                offset_minutes: -720,
            },
        ),
        (
            "type='notice_lines',lines=['Welcome','#','Event today']",
            ServerMessage::NoticeLines {
                lines: vec!["Welcome".into(), "#".into(), "Event today".into()],
            },
        ),
        (
            "type='event_join_result',war=2,joined=false,code='not_open'",
            ServerMessage::EventJoinResult {
                war: 2,
                joined: false,
                code: WkcCode::NotOpen,
            },
        ),
        (
            "type='story_scene',scene=18",
            ServerMessage::StoryScene { scene: 18 },
        ),
        (
            "type='time_of_day',time=123,year=7,month=3,day=2,weather=1,intensity=100",
            ServerMessage::TimeOfDay {
                time: 123,
                year: 7,
                month: 3,
                day: 2,
                weather: 1,
                intensity: 100,
            },
        ),
    ];

    let ack = ServerMessage::QuestMapOpen { location: 25 };
    let mut builder = WorldScript::new(OWN);
    let mut toml = format!("entity={OWN}\n");
    for (body, message) in &timeline {
        builder = builder.at(1, message.clone());
        writeln!(toml, "[[timeline]]\ntick=1\nmessage={{{body}}}").unwrap();
    }
    for (body, request) in &requests {
        builder = builder.on_send(request.clone(), [(1, ack.clone())]);
        writeln!(
            toml,
            "[[replies]]\nrequest={{{body}}}\nmessages=[{{tick=1,message={{type='quest_map_open',location=25}}}}]"
        )
        .unwrap();
    }

    for script in [builder, WorldScript::parse(&toml).unwrap()] {
        let mut port = open(script);
        port.advance(1.0 / 30.0);
        for (_, message) in &timeline {
            assert_eq!(port.poll(), world_event(message.clone()));
        }
        assert_eq!(port.poll(), None);
        for (_, request) in &requests {
            send(&mut port, request.clone());
        }
        assert_eq!(port.poll(), None);
        let expected: Vec<_> = requests
            .iter()
            .map(|(_, request)| RecordedRequest {
                tick: 1,
                request: request.clone(),
            })
            .collect();
        assert_eq!(port.world_recording().requests(), expected);
        port.advance(2.0 / 30.0);
        for _ in &requests {
            assert_eq!(port.poll(), world_event(ack.clone()));
        }
        assert_eq!(port.poll(), None);
    }
}

// T-NQP-03, T-NQP-05 and T-NQP-07 exercise the script exchange layer.
#[test]
fn t_nqp_03_05_07_dialogue_choice_quest_accept_and_party_join() {
    let script = WorldScript::parse(
        r#"
entity = 10

[[timeline]]
tick = 0
message = { type = "quest_list", part = 0, parts = 1, records = [] }

[[replies]]
request = { type = "interact", target = 12 }
messages = [{ tick = 0, message = { type = "npc_dialog", npc = 12, token = 21, style = "talk", text = "fixture.greeting", args = [], portrait = 0, choices = [{ label = "fixture.yes", args = [] }] } }]

[[replies]]
request = { type = "npc_answer", token = 21, choice = 0 }
messages = [{ tick = 0, message = { type = "npc_dialog_close", token = 21, reason = "closed" } }]

[[replies]]
request = { type = "quest_request", seq = 1, action = "start", quest = 7, npc = 12 }
messages = [
    { tick = 0, message = { type = "quest_update", record = { quest = 7, status = "active", step = 1, variant = 0, counters = [0], completions = 0 }, deleted = false, reason = "start" } },
    { tick = 0, message = { type = "quest_result", seq = 1, quest = 7, code = "ok" } },
]

[[timeline]]
tick = 2
message = { type = "party_invited", from = 71, name = "Fixture Leader", level = 3, class = 9, expires = 30 }

[[replies]]
request = { type = "party_answer", from = 71, accept = true, blocked = false }
messages = [
    { tick = 0, message = { type = "party_info", party = 30, leader = 71, loot = "taker", max_size = 8 } },
    { tick = 0, message = { type = "party_member", member = { id = 71, entity = 11, name = "Fixture Leader", leader = true, level = 3, class = 9, race = 300, nation = 1, hp = 4, hp_max = 8, mp = 2, mp_max = 6, zone = 14, online = true } } },
    { tick = 0, message = { type = "party_member", member = { id = 42, entity = 10, name = "Test Player", leader = false, level = 7, class = 1, race = 1, nation = 1, hp = 1, hp_max = 1, mp = 0, mp_max = 0, zone = 14, online = true } } },
]
"#,
    )
    .unwrap();
    let mut port = open(script);
    assert!(matches!(
        port.poll(),
        Some(SessionEvent::WorldMessage(ServerMessage::QuestList {
            part: 0,
            ..
        }))
    ));
    let interact = ClientMessage::Interact { target: 12 };
    port.send_world(interact.clone()).unwrap();
    let Some(SessionEvent::WorldMessage(ServerMessage::NpcDialog { token, choices, .. })) = port.poll()
    else {
        panic!("expected an NPC dialogue");
    };
    assert_eq!(choices[0].label, id("fixture.yes"));
    let choice = M10::NpcAnswer {
        token,
        choice: 0,
        pick: None,
    };
    port.send_m10(choice.clone()).unwrap();
    assert_eq!(
        port.poll(),
        world_event(ServerMessage::NpcDialogClose {
            token,
            reason: DialogCloseReason::Closed
        })
    );

    let start = M10::QuestRequest {
        seq: 1,
        action: QuestAction::Start,
        quest: 7,
        npc: Some(12),
        pick: None,
    };
    port.send_m10(start.clone()).unwrap();
    assert!(matches!(
        port.poll(),
        Some(SessionEvent::WorldMessage(ServerMessage::QuestUpdate {
            record: QuestRecord {
                quest: 7,
                status: QuestStatus::Active,
                ..
            },
            reason: QuestUpdateReason::Start,
            deleted: false,
        }))
    ));
    assert_eq!(
        port.poll(),
        world_event(ServerMessage::QuestResult {
            seq: Some(1),
            quest: 7,
            code: QuestCode::Ok,
            detail: None
        })
    );
    assert_eq!(port.poll(), None);

    port.advance(2.0 / 30.0);
    let Some(SessionEvent::WorldMessage(ServerMessage::PartyInvited { from, .. })) = port.poll() else {
        panic!("expected a party invitation");
    };
    let join = M10::PartyAnswer {
        from,
        accept: true,
        blocked: false,
    };
    port.send_m10(join.clone()).unwrap();
    assert_eq!(
        port.poll(),
        world_event(ServerMessage::PartyInfo {
            party: 30,
            leader: from,
            loot: PartyLootMode::Taker,
            max_size: 8
        })
    );
    for id in [from, 42] {
        assert!(matches!(
            port.poll(),
            Some(SessionEvent::WorldMessage(ServerMessage::PartyMember { member })) if member.id == id
        ));
    }
    assert_eq!(port.poll(), None);
    let recorded = [
        RecordedRequest {
            tick: 0,
            request: interact.into(),
        },
        RecordedRequest {
            tick: 0,
            request: choice.into(),
        },
        RecordedRequest {
            tick: 0,
            request: start.into(),
        },
        RecordedRequest {
            tick: 2,
            request: join.into(),
        },
    ];
    assert_eq!(port.world_recording().requests(), recorded);
}

#[test]
fn t_hlp_08_world_map_note_fixture_accepts_builder_and_toml() {
    let note = MapNote {
        page: 2,
        kind: 1,
        u: 0.25,
        v: 0.75,
        text: "Water".into(),
    };
    let builder = WorldScript::new(OWN).with_map_note(note.clone());
    let parsed =
        WorldScript::parse("entity=10\n[[map_notes]]\npage=2\nkind=1\nu=0.25\nv=0.75\ntext='Water'").unwrap();
    assert_eq!(builder.map_notes(), parsed.map_notes());
    assert_eq!(parsed.map_notes(), &[note]);
}

#[test]
fn t_msg_50_t_msg_60_m10_fixture_rejects_invalid_bounds_and_fields() {
    for request in [
        "type='npc_answer',token=1,choice=12",
        "type='npc_prompt_answer',token=1",
        "type='npc_prompt_answer',token=1,number=2,text='two'",
        "type='board_register',kind='party',wanted=1,message=''",
        "type='party_leave',member=71",
        "type='stat_reset',npc=1,query=true,price=1",
    ] {
        let fixture = format!("entity=10\n[[replies]]\nrequest={{{request}}}\nmessages=[]");
        assert!(WorldScript::parse(&fixture).is_err(), "{request}");
    }
    for message in [
        "type='quest_counter',quest=7,index=4,value=1",
        "type='quest_list',part=1,parts=1,records=[]",
        "type='quest_list',part=0,parts=17,records=[]",
        "type='party_status',member=71,kind=0,on=true",
        "type='money_bonus',id=10,times=1",
        "type='money_bonus',id=10,times=10001",
        "type='town_result',seq=1,code='undefined'",
        "type='strip_items',op='clear',keys=['fixture']",
        "type='server_clock',utc=1,offset_minutes=841",
        "type='time_of_day',time=123,year=7,month=3,day=2,weather=1,intensity=101",
    ] {
        let fixture = format!("entity=10\n[[timeline]]\ntick=1\nmessage={{{message}}}");
        assert!(WorldScript::parse(&fixture).is_err(), "{message}");
    }
}

fn group(id: &str, children: Vec<cs_formats::layout::LayoutNode>) -> cs_formats::layout::LayoutNode {
    use cs_formats::layout::{LayoutNode, NodeKind};

    LayoutNode {
        kind: NodeKind::Window { styles: vec![] },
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

fn button(id: &str) -> cs_formats::layout::LayoutNode {
    cs_formats::layout::LayoutNode {
        kind: cs_formats::layout::NodeKind::Button {
            mode: Default::default(),
            hit: None,
        },
        ..group(id, vec![])
    }
}

fn entry(id: &str) -> cs_formats::layout::LayoutNode {
    cs_formats::layout::read(format!(
        "format=1\ndesign_size=[800,600]\n[root]\nkind='entry'\nid={id:?}\nrect=[0,0,80,60]\nfont={{role='ui',size=12}}"
    ).as_bytes()).unwrap().root
}

#[test]
fn t_nqp_01_t_hlp_01_t_wkc_01_m10_layouts_register_and_bind_using_defaults() {
    use cs_formats::layout::{self, registry};
    use cs_profile::ProfileSource;

    let mut source = cs_testdata::hud::source(cs_testdata::hud::HUD, false).unwrap();
    let mut registry = String::from_utf8(
        source
            .read(registry::ASSET_ID, cs_profile::MAX_FILE_BYTES)
            .unwrap(),
    )
    .unwrap();
    let layouts = [
        (
            "npc_dialogue",
            vec![group(
                "frame",
                vec![
                    group("TXT_TITLE", vec![]),
                    group("group_0", vec![group("btn_normal_0", vec![])]),
                ],
            )],
        ),
        (
            "quest_tracker",
            vec![group("bar_title", vec![group("str_title", vec![])])],
        ),
        (
            "party",
            vec![
                cs_formats::layout::LayoutNode {
                    kind: cs_formats::layout::NodeKind::Static,
                    ..group("static_name_0", vec![])
                },
                cs_formats::layout::LayoutNode {
                    kind: cs_formats::layout::NodeKind::Static,
                    ..group("static_name_2", vec![])
                },
            ],
        ),
        ("party_board", vec![button("btn_00")]),
        ("warp_list", vec![group("list_warps", vec![])]),
        ("reset_bill", vec![group("string_gold", vec![])]),
        ("story_top", vec![group("str_story", vec![])]),
        ("story_middle", vec![group("str_intro", vec![])]),
        ("story_bottom", vec![group("txt_skip", vec![])]),
        ("end_screen", vec![]),
        ("event_content", vec![group("text_content", vec![])]),
        (
            "event_strip_fixture",
            vec![group("btn_item", vec![group("text_normal", vec![])])],
        ),
    ];
    for (name, children) in layouts {
        let asset = format!("ui/m10/{name}.cslayout");
        writeln!(registry, "[{name}]\nlayout = {asset:?}").unwrap();
        if name == "event_strip_fixture" {
            writeln!(registry, "template = true\nstyles = ['never_focus']").unwrap();
        }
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
    for (name, children) in [
        ("task_bar", vec![group("base_menu", vec![button("BTN_MENU")])]),
        (
            "world_map",
            vec![group("grp_note_edit", vec![entry("EDIT_NOTE")])],
        ),
        (
            "help",
            vec![
                group("grp_page", vec![button("btn_close")]),
                group("grp_list", vec![button("btn_close")]),
            ],
        ),
    ] {
        source.insert(
            format!("ui/hud/{name}.cslayout"),
            layout::write(&layout::Layout {
                format: layout::FORMAT_VERSION,
                design_size: [800, 600],
                root: group("root", children),
            })
            .unwrap(),
        );
    }
    source.insert(registry::ASSET_ID, registry.into_bytes());

    let (mut front, _, recording) = super::movement_session_from(WorldScript::new(OWN), &source, |_| {});
    let hud = front.hud().unwrap();
    let mut named_windows = Vec::new();
    for (window, id) in [
        ("npc_dialogue", "txt_title"),
        ("npc_dialogue", "btn_normal_0"),
        ("quest_tracker", "str_title"),
        ("party", "static_name_0"),
        ("party_board", "btn_00"),
        ("warp_list", "list_warps"),
        ("reset_bill", "string_gold"),
        ("story_top", "str_story"),
        ("story_middle", "str_intro"),
        ("story_bottom", "txt_skip"),
        ("event_content", "text_content"),
        ("world_map", "grp_note_edit/edit_note"),
        ("help", "grp_page/btn_close"),
        ("help", "grp_list/btn_close"),
    ] {
        let node = hud.m10_control(window, id).unwrap();
        let id = front.ui.windows.named_window(window).unwrap();
        let instance = front.ui.windows.window(id).unwrap();
        assert!(instance.tree.node(node).is_some(), "{window}");
        assert!(!instance.visible(), "{window}");
        named_windows.push((window, id));
    }
    assert!(
        hud.m10_control("event_strip_fixture", "btn_item/text_normal")
            .is_some()
    );
    assert!(hud.m10_control("task_bar", "btn_menu").is_some());
    assert_ne!(
        hud.m10_control("help", "grp_page/btn_close"),
        hud.m10_control("help", "grp_list/btn_close"),
    );
    let end_screen = front.ui.windows.named_window("end_screen").unwrap();
    assert!(!front.ui.windows.window(end_screen).unwrap().visible());
    assert!(hud.m10_control("party", "static_name_2").is_none());
    assert!(hud.m10_control("npc_dialogue", "btn_close").is_none());
    let missing: Vec<_> = hud.missing_bindings().collect();
    assert!(missing.contains(&("ui/m10/npc_dialogue.cslayout", "btn_close")));
    assert!(missing.contains(&("ui/m10/party.cslayout", "progress_hp_0")));
    assert!(missing.contains(&("quest_viewer", "")));
    for (window, id) in named_windows {
        assert_eq!(front.ui.windows.create(window, 1), Some(id));
    }
    assert!(
        recording
            .requests()
            .iter()
            .all(|entry| !matches!(entry.request, WorldRequest::M10(_)))
    );
}

fn npc_source(windows: &[(&str, &str)]) -> cs_profile::MemorySource {
    use cs_profile::ProfileSource;
    let mut source = cs_testdata::hud::source(cs_testdata::hud::HUD, false).unwrap();
    let registry = cs_formats::layout::registry::ASSET_ID;
    let mut entries = String::from_utf8(source.read(registry, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    for (name, controls) in windows {
        let asset = format!("ui/m10/{name}.cslayout");
        writeln!(entries, "[{name}]\nlayout = {asset:?}").unwrap();
        source.insert(asset, format!(
            "format=1\ndesign_size=[800,600]\n[root]\nid='root'\nkind='window'\nrect=[100,100,500,400]\n{controls}"
        ));
    }
    source.insert(registry, entries);
    let strings = cs_formats::strings::parse_source(
        "en",
        "fixture",
        br#"
"fixture.title" = "Field work"
"fixture.greeting" = "Hello, {arg0}"
"fixture.answer" = "{arg0}"
"fixture.goal" = "Bring supplies"
"fixture.item" = "Supplies"
"fixture.kill" = "Practice target"
"fixture.bill" = "Reset points"
"fixture.warp" = "Practice field"
"#,
    )
    .unwrap();
    source.with(
        "strings/en/fixture.csstr",
        cs_formats::strings::write(&strings).unwrap(),
    )
}

fn text_control(front: &cs_client::front::FrontRuntime, window: &str, control: &str) -> String {
    let id = front.ui.windows.named_window(window).unwrap();
    let node = front.hud().unwrap().m10_control(window, control).unwrap();
    front
        .ui
        .windows
        .window(id)
        .unwrap()
        .tree
        .node(node)
        .unwrap()
        .text
        .clone()
        .unwrap_or_default()
}

fn visible(front: &cs_client::front::FrontRuntime, window: &str) -> bool {
    front
        .ui
        .windows
        .named_window(window)
        .and_then(|id| front.ui.windows.window(id))
        .is_some_and(|window| window.visible())
}

// UIS-035A (Q-2408), NQP-032: with `hud.windows.warp_list.rows` the destinations fill ready rows; a press on a row's
// button selects it (its notice shown), rows past the last destination are hidden, and a double-click travels.
#[test]
fn uis_035a_q2408_warp_rows_select_show_the_notice_and_travel_on_a_double_click() {
    use cs_profile::ProfileSource;
    let mut controls = String::new();
    for row in 0..3 {
        let [top, bottom] = [5 + 20 * row, 25 + 20 * row];
        write!(
            controls,
            "[[root.children]]\nkind='button'\nid='btn_warp{row}'\nrect=[10,{top},200,{bottom}]\n\
             [[root.children]]\nkind='text'\nid='str_warp{row}'\nrect=[20,{top},190,{bottom}]\nfont={{role='ui',size=12}}\n"
        )
        .unwrap();
    }
    controls.push_str(
        "[[root.children]]\nkind='text'\nid='txt_notice'\nrect=[10,70,310,95]\nfont={role='ui',size=12}\n\
         [[root.children]]\nkind='button'\nid='btn_ok'\nrect=[10,100,80,125]\n\
         [[root.children]]\nkind='button'\nid='btn_cancel'\nrect=[90,100,160,125]\n",
    );
    let mut source = audit::audit_source(&[("warp_list", &controls)], "");
    let hud = String::from_utf8(
        source
            .read("profile/hud.toml", cs_profile::MAX_FILE_BYTES)
            .unwrap(),
    )
    .unwrap();
    let rows = (0..3)
        .map(|row| format!("{{label='str_warp{row}',button='btn_warp{row}'}}"))
        .collect::<Vec<_>>()
        .join(",");
    source.insert(
        "profile/hud.toml",
        format!("{hud}\n[windows.warp_list.rows]\nlist_warps={{rows=[{rows}]}}\n"),
    );
    let use_object = ClientMessage::ObjectUse { event_id: 19 };
    let warp = |id: u32, notice: Option<&str>| WarpEntry {
        id,
        name: self::id("fixture.warp"),
        notice: notice.map(self::id),
        price: 8,
        zone: 14,
        min_level: 1,
    };
    let script = WorldScript::new(OWN).on_send(
        use_object.clone(),
        [
            (
                0,
                ServerMessage::Inventory {
                    money: 100,
                    weight: 0,
                    capacity: 100,
                    areas: vec![],
                    slots: vec![],
                },
            ),
            (
                0,
                ServerMessage::WarpList {
                    token: 33,
                    source: WarpSource::Object,
                    source_id: 19,
                    entries: vec![warp(3, Some("fixture.goal")), warp(4, None)],
                },
            ),
        ],
    );
    let (mut front, mut clock, recording) = super::movement_session_from(script, &source, |_| {});
    front.send_world(use_object).unwrap();
    clock.run(&mut front);
    assert!(visible(&front, "warp_list"));
    let shown = |front: &cs_client::front::FrontRuntime, control: &str| {
        let id = front.ui.windows.named_window("warp_list").unwrap();
        let node = front.hud().unwrap().m10_control("warp_list", control).unwrap();
        !front
            .ui
            .windows
            .window(id)
            .unwrap()
            .tree
            .node(node)
            .unwrap()
            .hidden
    };
    assert_eq!(text_control(&front, "warp_list", "str_warp0"), "Practice field");
    assert_eq!(text_control(&front, "warp_list", "str_warp1"), "Practice field");
    assert!(shown(&front, "btn_warp1") && !shown(&front, "btn_warp2") && !shown(&front, "str_warp2"));
    assert_eq!(text_control(&front, "warp_list", "txt_notice"), "Bring supplies");
    ui_click(&mut front, &mut clock, "warp_list", "btn_warp1");
    assert_eq!(text_control(&front, "warp_list", "txt_notice"), "");
    let chosen = |id: u32| {
        recording
            .requests()
            .iter()
            .any(|entry| entry.request == M10::WarpChoose { token: 33, id }.into())
    };
    assert!(!chosen(3) && !chosen(4), "a single press only selects");
    ui_click(&mut front, &mut clock, "warp_list", "btn_warp0");
    ui_click(&mut front, &mut clock, "warp_list", "btn_warp0");
    assert!(
        chosen(3) && !chosen(4),
        "the double-click travels to row 0's destination"
    );
    assert!(!visible(&front, "warp_list"));
}

// UIS-035A (Q-2408), NQP-032: with four destinations in three rows, the wheel over the rows scrolls them by one while
// the warp list has the focus.
#[test]
fn uis_035a_q2408_warp_rows_follow_the_wheel_while_the_window_has_the_focus() {
    use cs_platform::input::{CursorPosition, InputEvent, WheelSource, WheelSteps};
    use cs_profile::ProfileSource;
    let mut controls = String::new();
    for row in 0..3 {
        let [top, bottom] = [5 + 20 * row, 25 + 20 * row];
        write!(
            controls,
            "[[root.children]]\nkind='button'\nid='btn_warp{row}'\nrect=[10,{top},200,{bottom}]\n\
             [[root.children]]\nkind='text'\nid='str_warp{row}'\nrect=[20,{top},190,{bottom}]\nfont={{role='ui',size=12}}\n"
        )
        .unwrap();
    }
    controls.push_str(
        "[[root.children]]\nkind='text'\nid='txt_notice'\nrect=[10,70,310,95]\nfont={role='ui',size=12}\n\
         [[root.children]]\nkind='button'\nid='btn_ok'\nrect=[10,100,80,125]\n\
         [[root.children]]\nkind='button'\nid='btn_cancel'\nrect=[90,100,160,125]\n",
    );
    let mut source = audit::audit_source(&[("warp_list", &controls)], "");
    let hud = String::from_utf8(
        source
            .read("profile/hud.toml", cs_profile::MAX_FILE_BYTES)
            .unwrap(),
    )
    .unwrap();
    let rows = (0..3)
        .map(|row| format!("{{label='str_warp{row}',button='btn_warp{row}'}}"))
        .collect::<Vec<_>>()
        .join(",");
    source.insert(
        "profile/hud.toml",
        format!("{hud}\n[windows.warp_list.rows]\nlist_warps={{rows=[{rows}]}}\n"),
    );
    let use_object = ClientMessage::ObjectUse { event_id: 19 };
    let warp = |id: u32, name: &str| WarpEntry {
        id,
        name: self::id(name),
        notice: None,
        price: 8,
        zone: 14,
        min_level: 1,
    };
    let script = WorldScript::new(OWN).on_send(
        use_object.clone(),
        [
            (
                0,
                ServerMessage::Inventory {
                    money: 100,
                    weight: 0,
                    capacity: 100,
                    areas: vec![],
                    slots: vec![],
                },
            ),
            (
                0,
                ServerMessage::WarpList {
                    token: 33,
                    source: WarpSource::Object,
                    source_id: 19,
                    entries: vec![
                        warp(3, "fixture.warp"),
                        warp(4, "fixture.item"),
                        warp(5, "fixture.kill"),
                        warp(6, "fixture.title"),
                    ],
                },
            ),
        ],
    );
    let (mut front, mut clock, _recording) = super::movement_session_from(script, &source, |_| {});
    front.send_world(use_object).unwrap();
    clock.run(&mut front);
    assert!(visible(&front, "warp_list"));
    let id = front.ui.windows.named_window("warp_list").unwrap();
    front.ui.windows.focus(id);
    clock.run(&mut front);
    assert_eq!(front.ui.windows.focused(), Some(id));
    let rows = |front: &cs_client::front::FrontRuntime| {
        (0..3)
            .map(|row| text_control(front, "warp_list", &format!("str_warp{row}")))
            .collect::<Vec<_>>()
    };
    let before = rows(&front);
    assert!(before.iter().all(|name| !name.is_empty()), "{before:?}");
    let node = front
        .hud()
        .unwrap()
        .m10_control("warp_list", "str_warp1")
        .unwrap();
    let [l, t, r, b] = front.ui.windows.window(id).unwrap().tree.node(node).unwrap().rect;
    front.queue_input(InputEvent::CursorMoved(CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    }));
    front.queue_input(InputEvent::Wheel(WheelSteps {
        x: 0.0,
        y: -1.0,
        source: WheelSource::Lines,
    }));
    clock.run(&mut front);
    assert_eq!(front.ui.windows.focused(), Some(id));
    let after = rows(&front);
    assert_eq!(
        after[..2],
        before[1..],
        "the rows moved up by one: {before:?} {after:?}"
    );
    assert!(
        !after[2].is_empty() && !before.contains(&after[2]),
        "{before:?} {after:?}"
    );
}

fn ui_click(
    front: &mut cs_client::front::FrontRuntime,
    clock: &mut cs_engine::frame::FrameLoop,
    window: &str,
    role: &str,
) {
    use cs_platform::input::{ButtonState, CursorPosition, InputEvent, MouseButton};
    let node = front.hud().unwrap().m10_control(window, role).unwrap();
    let id = front.ui.windows.named_window(window).unwrap();
    let [l, t, r, b] = front.ui.windows.window(id).unwrap().tree.node(node).unwrap().rect;
    let position = CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    };
    front.queue_input(InputEvent::CursorMoved(position));
    clock.run(front);
    for state in [ButtonState::Pressed, ButtonState::Released] {
        front.queue_input(InputEvent::MouseButton {
            button: MouseButton::Left,
            state,
            position,
            synthetic: false,
        });
        clock.run(front);
    }
}

#[test]
fn t_nqp_01_t_nqp_03_mapped_dialogue_answers_and_server_close() {
    let source = npc_source(&[("npc_dialogue", r#"
[[root.children]]
kind='text'
id='authored_title'
rect=[10,5,200,25]
font={role='ui',size=12}
[[root.children]]
kind='text'
id='txt_talk'
rect=[10,28,200,48]
font={role='ui',size=12}
[[root.children]]
kind='window'
id='group_0'
rect=[10,55,200,80]
[[root.children.children]]
kind='button'
id='btn_normal_0'
rect=[0,0,160,25]
[[root.children]]
kind='button'
id='btn_close'
rect=[250,5,280,25]
"#)]).with(cs_profile::MANIFEST_ID, "name='npc-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','quests_party_ui']").with("profile/ui/quests_party.toml", "[nqp.windows.npc_dialogue.ids]\ntxt_title='authored_title'\n[nqp.dialogue]\nfit=false");
    let interact = ClientMessage::Interact { target: 12 };
    let dialog = |token| ServerMessage::NpcDialog {
        npc: Some(12),
        token,
        style: DialogStyle::Talk,
        window: None,
        title: Some(id("fixture.title")),
        text: id("fixture.greeting"),
        args: vec!["traveler".into()],
        portrait: 0,
        choices: vec![DialogChoice {
            label: id("fixture.answer"),
            args: vec!["Continue".into()],
        }],
        quest: None,
        close_after: None,
        sound: None,
        fallback_title: None,
        pages: vec![],
    };
    let script = WorldScript::new(OWN)
        .on_send(interact.clone(), [(0, dialog(21))])
        .on_send(
            interact.clone(),
            [
                (0, dialog(22)),
                (
                    9,
                    ServerMessage::NpcDialogClose {
                        token: 22,
                        reason: DialogCloseReason::Closed,
                    },
                ),
            ],
        );
    let (mut front, mut clock, recording) = super::movement_session_from(script, &source, |_| {});
    front.send_world(interact.clone()).unwrap();
    clock.run(&mut front);
    assert!(visible(&front, "npc_dialogue"));
    assert_eq!(text_control(&front, "npc_dialogue", "txt_title"), "Field work");
    assert_eq!(
        text_control(&front, "npc_dialogue", "txt_talk"),
        "Hello, traveler"
    );
    assert_eq!(text_control(&front, "npc_dialogue", "btn_normal_0"), "Continue");
    ui_click(&mut front, &mut clock, "npc_dialogue", "btn_normal_0");
    assert!(!visible(&front, "npc_dialogue"));
    front.send_world(interact).unwrap();
    clock.run(&mut front);
    assert!(visible(&front, "npc_dialogue"));
    for _ in 0..9 {
        clock.run(&mut front);
    }
    assert!(!visible(&front, "npc_dialogue"));
    let requests: Vec<_> = recording
        .requests()
        .into_iter()
        .filter_map(|entry| {
            if let WorldRequest::M10(request) = entry.request {
                Some(request)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        requests,
        [M10::NpcAnswer {
            token: 21,
            choice: 0,
            pick: None
        }]
    );
}

/// NQP-026: `NpcPrompt` opens `npc_prompt` with the personalised text, an empty title and a cleared value; OK
/// sends a number within [min, max] and closes, other input does nothing, and Cancel closes with `NpcDialogClose`.
#[test]
fn nqp_026_number_prompt_answers_in_range_and_cancel_gives_up_the_token() {
    let source = npc_source(&[(
        "npc_prompt",
        r#"
[[root.children]]
kind='text'
id='txt_title'
rect=[10,5,200,25]
font={role='ui',size=12}
[[root.children]]
kind='text'
id='txt_message'
rect=[10,28,200,48]
font={role='ui',size=12}
[[root.children]]
kind='entry'
id='edit_value'
rect=[10,55,200,75]
font={role='ui',size=12}
[[root.children]]
kind='button'
id='btn_ok'
rect=[10,80,60,100]
[[root.children]]
kind='button'
id='btn_cancel'
rect=[70,80,120,100]
"#,
    )])
    .with(
        cs_profile::MANIFEST_ID,
        "name='npc-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','quests_party_ui']",
    )
    .with("profile/ui/quests_party.toml", "[nqp.dialogue]\nfit=false");
    let interact = ClientMessage::Interact { target: 12 };
    let prompt = |token| ServerMessage::NpcPrompt {
        npc: Some(12),
        token,
        text: id("fixture.greeting"),
        args: vec!["traveler".into()],
        kind: PromptKind::Number,
        min: -10,
        max: 10,
        max_len: 8,
    };
    let script = WorldScript::new(OWN)
        .on_send(interact.clone(), [(0, prompt(41))])
        .on_send(interact.clone(), [(0, prompt(42))]);
    let (mut front, mut clock, recording) = super::movement_session_from(script, &source, |_| {});
    let answers = || -> Vec<M10> {
        recording
            .requests()
            .into_iter()
            .filter_map(|entry| match entry.request {
                WorldRequest::M10(request) => Some(request),
                _ => None,
            })
            .collect()
    };
    let enter = |front: &mut cs_client::front::FrontRuntime, value: &str| {
        let window = front.ui.windows.named_window("npc_prompt").unwrap();
        let node = front
            .hud()
            .unwrap()
            .m10_control("npc_prompt", "edit_value")
            .unwrap();
        let tree = &mut front.ui.windows.window_mut(window).unwrap().tree;
        tree.node_mut(node).unwrap().text = Some(value.into());
    };

    front.send_world(interact.clone()).unwrap();
    clock.run(&mut front);
    assert!(visible(&front, "npc_prompt"));
    assert_eq!(
        text_control(&front, "npc_prompt", "txt_message"),
        "Hello, traveler"
    );
    assert_eq!(text_control(&front, "npc_prompt", "txt_title"), "");
    assert_eq!(text_control(&front, "npc_prompt", "edit_value"), "");
    // Out of range, then not a number: nothing is sent and the prompt stays.
    for value in ["11", "four"] {
        enter(&mut front, value);
        ui_click(&mut front, &mut clock, "npc_prompt", "btn_ok");
        assert!(visible(&front, "npc_prompt"), "{value}");
        assert_eq!(answers(), [], "{value}");
    }
    enter(&mut front, "-10");
    ui_click(&mut front, &mut clock, "npc_prompt", "btn_ok");
    assert!(!visible(&front, "npc_prompt"));
    let answered = || M10::NpcPromptAnswer {
        token: 41,
        number: Some(-10),
        text: None,
    };
    assert_eq!(answers(), [answered()]);

    front.send_world(interact).unwrap();
    clock.run(&mut front);
    assert!(visible(&front, "npc_prompt"));
    assert_eq!(
        text_control(&front, "npc_prompt", "edit_value"),
        "",
        "the value was not cleared"
    );
    ui_click(&mut front, &mut clock, "npc_prompt", "btn_cancel");
    assert!(!visible(&front, "npc_prompt"));
    assert_eq!(
        answers(),
        [
            answered(),
            M10::NpcDialogClose {
                token: 42,
                reason: DialogCloseReason::Closed,
            },
        ]
    );
}

#[test]
fn nqp_002_escape_and_close_send_the_live_token() {
    let source = npc_source(&[(
        "npc_dialogue",
        r#"
[[root.children]]
kind='text'
id='txt_talk'
rect=[10,28,200,48]
font={role='ui',size=12}
[[root.children]]
kind='button'
id='btn_close'
rect=[250,5,280,25]
"#,
    )])
    .with(
        cs_profile::MANIFEST_ID,
        "name='npc-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','quests_party_ui']",
    )
    .with("profile/ui/quests_party.toml", "[nqp.dialogue]\nfit=false");
    let interact = ClientMessage::Interact { target: 12 };
    let dialog = |token| ServerMessage::NpcDialog {
        npc: Some(12),
        token,
        style: DialogStyle::Talk,
        window: None,
        title: None,
        text: id("fixture.greeting"),
        args: vec!["traveler".into()],
        portrait: 0,
        choices: vec![],
        quest: None,
        close_after: None,
        sound: None,
        fallback_title: None,
        pages: vec![],
    };
    let script = WorldScript::new(OWN)
        .on_send(interact.clone(), [(0, dialog(31))])
        .on_send(interact.clone(), [(0, dialog(32))]);
    let (mut front, mut clock, recording) = super::movement_session_from(script, &source, |_| {});
    let closes = || -> Vec<M10> {
        recording
            .requests()
            .into_iter()
            .filter_map(|entry| match entry.request {
                WorldRequest::M10(request @ M10::NpcDialogClose { .. }) => Some(request),
                _ => None,
            })
            .collect()
    };
    let closed = |token| M10::NpcDialogClose {
        token,
        reason: DialogCloseReason::Closed,
    };
    // Escape on the focused dialogue closes it and gives up its token.
    front.send_world(interact.clone()).unwrap();
    clock.run(&mut front);
    assert!(visible(&front, "npc_dialogue"));
    helper::tap(&mut front, &mut clock, cs_platform::input::KeyCode::Escape);
    assert!(!visible(&front, "npc_dialogue"));
    assert_eq!(closes(), [closed(31)]);
    // So does `btn_close`.
    front.send_world(interact).unwrap();
    clock.run(&mut front);
    assert!(visible(&front, "npc_dialogue"));
    ui_click(&mut front, &mut clock, "npc_dialogue", "btn_close");
    assert!(!visible(&front, "npc_dialogue"));
    assert_eq!(closes(), [closed(31), closed(32)]);
}

#[test]
fn t_nqp_031_stat_reset_submits_quote_and_colours_result() {
    let source = audit::audit_source(
        &[(
            "reset_bill",
            r#"
[[root.children]]
kind='text'
id='string_gold'
rect=[10,5,200,25]
font={role='ui',size=12}
[[root.children]]
kind='text'
id='string_info'
rect=[10,28,200,48]
font={role='ui',size=12}
text='fixture.bill'
[[root.children]]
kind='button'
id='btn_ok'
rect=[10,55,100,80]
[[root.children]]
kind='button'
id='btn_cancel'
rect=[110,55,200,80]
"#,
        )],
        "[nqp.reset]\ncolour=0xff345679",
    );
    let quote = ClientMessage::StatReset {
        npc: 12,
        query: true,
        price: 0,
    };
    let pay = ClientMessage::StatReset {
        npc: 12,
        query: false,
        price: 1234,
    };
    let script = WorldScript::new(OWN)
        .on_send(
            quote.clone(),
            [(
                0,
                ServerMessage::StatResetResult {
                    query: true,
                    code: StatResetCode::Ok,
                    price: 1234,
                    free_points: 0,
                    detail: None,
                },
            )],
        )
        .on_send(
            pay.clone(),
            [(
                0,
                ServerMessage::StatResetResult {
                    query: false,
                    code: StatResetCode::PriceChanged,
                    price: 100,
                    free_points: 0,
                    detail: None,
                },
            )],
        );
    let (mut front, mut clock, recording) = super::movement_session_from(script, &source, |_| {});
    front.send_world(quote).unwrap();
    clock.run(&mut front);
    assert!(visible(&front, "reset_bill"));
    // `nqp.reset.money_text` (default `{money:int}`) draws the price ungrouped (Q-2199).
    assert_eq!(text_control(&front, "reset_bill", "string_gold"), "1234");
    ui_click(&mut front, &mut clock, "reset_bill", "btn_ok");
    assert!(!visible(&front, "reset_bill"));
    assert!(recording.messages().iter().any(|entry| entry.message == pay));
    clock.run(&mut front);
    assert!(
        front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|line| line.text.starts_with("The reset price has changed") && line.colour == 0xff345679)
    );
}

// NQP-031: every other answer code to a query, a perform answered `ok`, and the local `unequipped_first` refusal.
#[test]
fn t_nqp_04_stat_reset_answer_codes_perform_ok_and_unequipped_first() {
    use cs_client::session::messages::EquippedItem;
    const COLOUR: u32 = 0xff345679;
    let bill = r#"
[[root.children]]
kind='text'
id='string_gold'
rect=[10,5,200,25]
font={role='ui',size=12}
[[root.children]]
kind='button'
id='btn_ok'
rect=[10,55,100,80]
[[root.children]]
kind='button'
id='btn_cancel'
rect=[110,55,200,80]
"#;
    let quote = ClientMessage::StatReset {
        npc: 12,
        query: true,
        price: 0,
    };
    let pay = ClientMessage::StatReset {
        npc: 12,
        query: false,
        price: 500,
    };
    let result = |query, code| ServerMessage::StatResetResult {
        query,
        code,
        price: 500,
        free_points: 0,
        detail: None,
    };
    let looks = |equipment: Vec<EquippedItem>| ServerMessage::EntityLooks {
        id: OWN,
        appearance: vec![1, 2],
        equipment,
        form: 0,
        wear: None,
    };
    let worn = || vec![EquippedItem { slot: 5, item: 123 }];
    let codes = [
        (
            StatResetCode::NotEnoughMoney,
            "You need 500 to reset your stat points.",
        ),
        (
            StatResetCode::NothingToReset,
            "There are no assigned stat points to reset.",
        ),
        (
            StatResetCode::Equipped,
            "Remove your equipment before resetting stat points.",
        ),
        (StatResetCode::Level, "Your level does not permit a stat reset."),
        (StatResetCode::Class, "Your class does not permit a stat reset."),
        (
            StatResetCode::TooFar,
            "Move closer to the NPC to reset your stat points.",
        ),
        (StatResetCode::Other, "The stat reset failed."),
    ];
    let mut script = WorldScript::new(OWN).on_send(ClientMessage::Emote { action: 90 }, [(0, looks(worn()))]);
    for (code, _) in codes {
        script = script.on_send(quote.clone(), [(0, result(true, code))]);
    }
    let script = script
        .on_send(quote.clone(), [(0, result(true, StatResetCode::Ok))])
        .on_send(pay.clone(), [(0, result(false, StatResetCode::Ok))]);
    let source = audit::audit_source(&[("reset_bill", bill)], "[nqp.reset]\ncolour=0xff345679");
    let (mut front, mut clock, recording) = super::movement_session_from(script, &source, |_| {});
    let lines = |front: &cs_client::front::FrontRuntime, text: &str| {
        front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .filter(|line| line.text == text && line.colour == COLOUR)
            .count()
    };
    let sent = |message: &ClientMessage| {
        recording
            .messages()
            .iter()
            .filter(|entry| entry.message == *message)
            .count()
    };
    // Worn items do not hold a query back while `unequipped_first` is off (its default).
    front.send_world(ClientMessage::Emote { action: 90 }).unwrap();
    clock.run(&mut front);
    clock.run(&mut front);
    for (index, (_, expected)) in codes.into_iter().enumerate() {
        front.send_world(quote.clone()).unwrap();
        clock.run(&mut front);
        assert_eq!(sent(&quote), index + 1, "{expected}");
        assert!(!visible(&front, "reset_bill"), "{expected}");
        assert_eq!(lines(&front, expected), 1, "{expected}");
    }
    front.send_world(quote.clone()).unwrap();
    clock.run(&mut front);
    assert!(visible(&front, "reset_bill"));
    assert_eq!(text_control(&front, "reset_bill", "string_gold"), "500");
    ui_click(&mut front, &mut clock, "reset_bill", "btn_ok");
    assert_eq!(sent(&pay), 1);
    clock.run(&mut front);
    assert!(!visible(&front, "reset_bill"), "an `ok` perform opens no bill");
    assert_eq!(lines(&front, "Your stat points were reset."), 1);

    // With `unequipped_first`, a worn item refuses the query locally; nothing worn lets it through.
    let script = WorldScript::new(OWN)
        .on_send(ClientMessage::Emote { action: 90 }, [(0, looks(worn()))])
        .on_send(ClientMessage::Emote { action: 91 }, [(0, looks(Vec::new()))])
        .on_send(quote.clone(), [(0, result(true, StatResetCode::NothingToReset))]);
    let source = audit::audit_source(
        &[("reset_bill", bill)],
        "[nqp.reset]\ncolour=0xff345679\nunequipped_first=true",
    );
    let (mut front, mut clock, recording) = super::movement_session_from(script, &source, |_| {});
    let sent = || {
        recording
            .messages()
            .iter()
            .filter(|entry| matches!(entry.message, ClientMessage::StatReset { .. }))
            .count()
    };
    const REFUSED: &str = "Remove your equipment before resetting stat points.";
    front.send_world(ClientMessage::Emote { action: 90 }).unwrap();
    clock.run(&mut front);
    clock.run(&mut front);
    front.send_world(quote.clone()).unwrap();
    clock.run(&mut front);
    assert_eq!(sent(), 0, "the refusal is local");
    assert_eq!(lines(&front, REFUSED), 1);
    front.send_world(ClientMessage::Emote { action: 91 }).unwrap();
    clock.run(&mut front);
    clock.run(&mut front);
    front.send_world(quote).unwrap();
    clock.run(&mut front);
    assert_eq!(sent(), 1);
    assert_eq!(lines(&front, REFUSED), 1);
    assert_eq!(lines(&front, "There are no assigned stat points to reset."), 1);
}

fn add_quest_table(content: &mut cs_client::front::roles::FrontContent, name: &str, rows: &str) {
    use cs_formats::table::{KeyRef, Lookup, Table, source};
    let engine = cs_profile::engine::engine_tables().unwrap();
    let schema = engine.get(name).unwrap();
    let compiled = source::compile_with_schema(
        schema,
        &format!("tables/{name}.toml"),
        rows.as_bytes(),
        &|_: &str, _: KeyRef<'_>| Lookup::Found,
        &Default::default(),
    )
    .unwrap();
    content.tables.insert(
        name.to_owned(),
        Table::from_bytes_expecting(&compiled.bytes, schema).unwrap(),
    );
}

/// Compiles `rows` as the engine table `name` into `source` at its package path, as a release ships it, so the
/// content loader places it: a creation table (`classes`) stays with the profile, out of `content.tables`.
fn add_package_table(source: &mut cs_profile::MemorySource, name: &str, rows: &str) {
    use cs_formats::table::{KeyRef, Lookup, source as table_source};
    let engine = cs_profile::engine::engine_tables().unwrap();
    let schema = engine.get(name).unwrap();
    let compiled = table_source::compile_with_schema(
        schema,
        &format!("tables/{name}.toml"),
        rows.as_bytes(),
        &|_: &str, _: KeyRef<'_>| Lookup::Found,
        &Default::default(),
    )
    .unwrap();
    source.insert(cs_profile::compiled_table_id(name), compiled.bytes);
}

fn progress_layout() -> &'static str {
    r#"
[[root.children]]
kind='text'
id='txt_title'
rect=[10,5,310,25]
font={role='ui',size=12}
[[root.children]]
kind='window'
id='group_0'
rect=[10,27,310,54]
[[root.children.children]]
kind='text'
id='txt_msg_0'
rect=[0,0,300,25]
font={role='ui',size=12}
"#
}

#[test]
fn t_nqp_05_t_nqp_10_exit_kill_and_item_quests_show_server_progress_and_reward() {
    use cs_client::session::messages::{AreaSize, InventoryReason, ItemInst, Pos, SlotChange};
    let source = npc_source(&[
        ("quest_complete", progress_layout()),
        (
            "quest_reward",
            r#"
[[root.children]]
kind='window'
id='group_0'
rect=[10,27,310,75]
[[root.children.children]]
kind='text'
id='txt_first_0'
rect=[0,0,300,20]
font={role='ui',size=12}
[[root.children.children]]
kind='text'
id='txt_second_0'
rect=[0,25,300,45]
font={role='ui',size=12}
"#,
        ),
    ]);
    let npc = ClientMessage::Interact { target: 12 };
    let first = QuestRecord {
        quest: 1,
        status: QuestStatus::Active,
        step: 1,
        variant: 0,
        counters: vec![0],
        completions: 0,
        completed_at: None,
    };
    let second = QuestRecord {
        quest: 2,
        counters: vec![],
        ..first.clone()
    };
    let ready = |record: QuestRecord| ServerMessage::QuestUpdate {
        record: QuestRecord {
            status: QuestStatus::Ready,
            ..record
        },
        deleted: false,
        reason: QuestUpdateReason::Ready,
    };
    let script = WorldScript::new(OWN).on_send(
        npc.clone(),
        [
            (
                0,
                ServerMessage::Inventory {
                    money: 0,
                    weight: 0,
                    capacity: 100,
                    areas: vec![AreaSize { area: 1, size: 8 }],
                    slots: vec![],
                },
            ),
            (
                0,
                ServerMessage::QuestList {
                    part: 0,
                    parts: 1,
                    records: vec![first.clone(), second.clone()],
                },
            ),
            (
                4,
                ServerMessage::QuestCounter {
                    quest: 1,
                    index: 0,
                    value: 1,
                },
            ),
            (
                12,
                ready(QuestRecord {
                    counters: vec![2],
                    ..first
                }),
            ),
            (
                20,
                ServerMessage::InventoryUpdate {
                    reason: InventoryReason::PickUp,
                    money: None,
                    changes: vec![SlotChange {
                        pos: Pos { area: 1, index: 0 },
                        inst: Some(ItemInst {
                            serial: 1,
                            item: 6000,
                            count: 3,
                            durability: 0,
                            state: 0,
                            expires: None,
                            props: vec![],
                        }),
                    }],
                    weight: None,
                    areas: None,
                    notice: None,
                },
            ),
            (28, ready(second)),
            (
                36,
                ServerMessage::QuestReward {
                    quest: 2,
                    rewards: vec![QuestRewardEntry {
                        kind: QuestRewardKind::Experience,
                        item: 0,
                        count: 75,
                    }],
                },
            ),
        ],
    );
    let (mut front, mut clock, _) = super::movement_session_from(script, &source, |content| {
        add_quest_table(content, "items", "[[row]]\nid=6000\nname='fixture.item'");
        add_quest_table(
            content,
            "quests",
            "[[row]]\nid=1\ntitle='fixture.title'\n[[row]]\nid=2\ntitle='fixture.goal'",
        );
        add_quest_table(
            content,
            "quest_locations",
            "[[row]]\nid=1\nkind='monster'\nname='fixture.kill'\nshow_point=false",
        );
        add_quest_table(
            content,
            "quest_steps",
            "
[[row]]
quest=1
step=1
variant=0
kills=[{templates=[7],count=2,label=1}]
[[row]]
quest=2
step=1
variant=0
needs=[{kind='item',item=6000,count=5}]
",
        );
    });
    front.send_world(npc).unwrap();
    for (expected, title) in [
        ("Practice target : 1 / 2", "Field work"),
        ("All required targets defeated.", "Field work"),
        ("Supplies : 3 / 5", "Bring supplies"),
        ("All required items collected.", "Bring supplies"),
    ] {
        super::run_until(&mut front, &mut clock, |front| {
            visible(front, "quest_complete")
                && text_control(front, "quest_complete", "group_0/txt_msg_0") == expected
        });
        assert_eq!(text_control(&front, "quest_complete", "txt_title"), title);
    }
    super::run_until(&mut front, &mut clock, |front| visible(front, "quest_reward"));
    assert_eq!(
        text_control(&front, "quest_reward", "group_0/txt_first_0"),
        "Experience"
    );
    assert_eq!(text_control(&front, "quest_reward", "group_0/txt_second_0"), "75");
}

#[test]
fn t_nqp_032_warps_colour_results_and_hold_movement() {
    use cs_client::session::messages::InventoryReason;
    use cs_platform::input::KeyCode::KeyW;
    let source = audit::audit_source(
        &[(
            "warp_list",
            r#"
[[root.children]]
kind='list'
id='list_warps'
rect=[10,5,200,65]
font={role='ui',size=12}
[[root.children]]
kind='text'
id='txt_notice'
rect=[10,70,310,95]
font={role='ui',size=12}
[[root.children]]
kind='button'
id='btn_ok'
rect=[10,100,80,125]
[[root.children]]
kind='button'
id='btn_cancel'
rect=[90,100,160,125]
"#,
        )],
        "[nqp.warp]\ncolour=0xff123456\nno_money_colour=0xff234567",
    );
    let source = source.with(
        cs_profile::engine::controls::BINDINGS_FILE,
        "bind=[{action='move_forward',keys=['KeyW']}]",
    );
    let use_object = ClientMessage::ObjectUse { event_id: 19 };
    let choose = M10::WarpChoose { token: 33, id: 3 };
    let script = WorldScript::new(OWN)
        .on_send(
            use_object.clone(),
            [
                (
                    0,
                    ServerMessage::Inventory {
                        money: 5,
                        weight: 0,
                        capacity: 100,
                        areas: vec![],
                        slots: vec![],
                    },
                ),
                (
                    0,
                    ServerMessage::WarpList {
                        token: 33,
                        source: WarpSource::Object,
                        source_id: 19,
                        entries: vec![WarpEntry {
                            id: 3,
                            name: id("fixture.warp"),
                            notice: Some(id("fixture.goal")),
                            price: 8,
                            zone: 14,
                            min_level: 1,
                        }],
                    },
                ),
                (
                    12,
                    ServerMessage::InventoryUpdate {
                        reason: InventoryReason::Other,
                        money: Some(8),
                        changes: vec![],
                        weight: None,
                        areas: None,
                        notice: None,
                    },
                ),
            ],
        )
        .on_send(
            choose.clone(),
            [(
                12,
                ServerMessage::WarpResult {
                    id: 3,
                    name: None,
                    code: WarpCode::Closed,
                    args: vec![],
                    detail: None,
                },
            )],
        );
    let (mut front, mut clock, recording) = super::movement_session_from(script, &source, |_| {});
    front.send_world(use_object).unwrap();
    clock.run(&mut front);
    assert_eq!(text_control(&front, "warp_list", "txt_notice"), "Bring supplies");
    ui_click(&mut front, &mut clock, "warp_list", "btn_ok");
    assert!(visible(&front, "warp_list"));
    assert!(
        front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|line| line.colour == 0xff234567)
    );
    assert!(
        !recording
            .requests()
            .iter()
            .any(|entry| entry.request == choose.clone().into())
    );
    for _ in 0..10 {
        clock.run(&mut front);
    }
    ui_click(&mut front, &mut clock, "warp_list", "btn_ok");
    assert!(!visible(&front, "warp_list"));
    assert!(
        recording
            .requests()
            .iter()
            .any(|entry| entry.request == choose.clone().into())
    );
    let before = front.world_controls().unwrap().mover.position;
    super::key(&mut front, KeyW, true);
    super::step_player(&mut front, &mut clock);
    assert_eq!(front.world_controls().unwrap().mover.position, before);
    for _ in 0..12 {
        super::step_player(&mut front, &mut clock);
    }
    assert_ne!(front.world_controls().unwrap().mover.position, before);
    assert!(
        front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|line| line.text == "Travel to Practice field is closed." && line.colour == 0xff123456)
    );
}

/// T-NQP-04 (Q-1674): a warp list reopened with a missing notice after a populated one shows no stale text, rows or
/// actions: the notice is empty, only the new rows are listed and OK chooses from the new list with its own token.
#[test]
fn t_nqp_04_warp_list_reopened_without_a_notice_shows_nothing_stale() {
    let source = audit::audit_source(
        &[(
            "warp_list",
            r#"
[[root.children]]
kind='list'
id='list_warps'
rect=[10,5,200,65]
font={role='ui',size=12}
[[root.children]]
kind='text'
id='txt_notice'
rect=[10,70,310,95]
font={role='ui',size=12}
[[root.children]]
kind='button'
id='btn_ok'
rect=[10,100,80,125]
[[root.children]]
kind='button'
id='btn_cancel'
rect=[90,100,160,125]
"#,
        )],
        "",
    );
    let use_object = ClientMessage::ObjectUse { event_id: 19 };
    let warp = |id: u32, notice: Option<&str>| WarpEntry {
        id,
        name: self::id("fixture.warp"),
        notice: notice.map(self::id),
        price: 8,
        zone: 14,
        min_level: 1,
    };
    let list = |token: u32, entries: Vec<WarpEntry>| ServerMessage::WarpList {
        token,
        source: WarpSource::Object,
        source_id: 19,
        entries,
    };
    let script = WorldScript::new(OWN)
        .on_send(
            use_object.clone(),
            [
                (
                    0,
                    ServerMessage::Inventory {
                        money: 100,
                        weight: 0,
                        capacity: 100,
                        areas: vec![],
                        slots: vec![],
                    },
                ),
                (
                    0,
                    list(
                        33,
                        vec![warp(3, Some("fixture.goal")), warp(4, Some("fixture.goal"))],
                    ),
                ),
            ],
        )
        .on_send(use_object.clone(), [(0, list(34, vec![warp(5, None)]))])
        .on_send(use_object.clone(), [(0, list(35, vec![]))]);
    let (mut front, mut clock, recording) = super::movement_session_from(script, &source, |_| {});
    let rows = |front: &cs_client::front::FrontRuntime| {
        let id = front.ui.windows.named_window("warp_list").unwrap();
        let node = front
            .hud()
            .unwrap()
            .m10_control("warp_list", "list_warps")
            .unwrap();
        let node = front.ui.windows.window(id).unwrap().tree.node(node).unwrap();
        let cs_ui::controls::ControlState::List(list) = &node.control else {
            panic!("list_warps is a list");
        };
        (
            list.rows().iter().map(|row| row.text.clone()).collect::<Vec<_>>(),
            list.selected(),
        )
    };
    let chosen = |recording: &crate::Recording| {
        recording
            .requests()
            .iter()
            .filter_map(|entry| match &entry.request {
                WorldRequest::M10(M10::WarpChoose { token, id }) => Some((*token, *id)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    front.send_world(use_object.clone()).unwrap();
    clock.run(&mut front);
    assert_eq!(text_control(&front, "warp_list", "txt_notice"), "Bring supplies");
    assert_eq!(rows(&front).0.len(), 2);
    ui_click(&mut front, &mut clock, "warp_list", "btn_cancel");
    assert!(!visible(&front, "warp_list"));

    front.send_world(use_object.clone()).unwrap();
    clock.run(&mut front);
    assert!(visible(&front, "warp_list"));
    assert_eq!(text_control(&front, "warp_list", "txt_notice"), "");
    assert_eq!(rows(&front), (vec!["Practice field".to_owned()], Some(0)));
    ui_click(&mut front, &mut clock, "warp_list", "btn_ok");
    assert_eq!(chosen(&recording), [(34, 5)]);
    for _ in 0..12 {
        clock.run(&mut front);
    }

    // An empty list after that: no rows, no notice, and OK chooses nothing.
    front.send_world(use_object).unwrap();
    clock.run(&mut front);
    assert!(visible(&front, "warp_list"));
    assert_eq!(text_control(&front, "warp_list", "txt_notice"), "");
    assert_eq!(rows(&front), (vec![], None));
    ui_click(&mut front, &mut clock, "warp_list", "btn_ok");
    assert_eq!(chosen(&recording), [(34, 5)]);
}

#[test]
fn nqp_080_login_notice_is_handled_by_the_existing_hud_window() {
    let source = npc_source(&[]).with(
        "ui/hud/notice.cslayout",
        r#"
format=1
design_size=[800,600]
[root]
id='root'
kind='window'
rect=[100,100,500,400]
[[root.children]]
id='txt_notice'
kind='text'
rect=[10,5,200,65]
font={role='ui',size=12}
[[root.children]]
id='txt_event'
kind='text'
rect=[10,70,310,95]
font={role='ui',size=12}
"#,
    );
    let script = WorldScript::new(OWN).at(
        0,
        ServerMessage::NoticeLines {
            lines: vec!["Welcome to the test realm".into(), "#Test event".into()],
        },
    );
    let (mut front, mut clock, _) = super::movement_session_from(script, &source, |_| {});
    clock.run(&mut front);
    assert!(visible(&front, "notice"));
    assert_eq!(text_control(&front, "notice", "txt_event"), " Test event");
}

#[test]
fn t_nqp_02_ignored_npc_and_object_confirmation_use_the_existing_world_input_path() {
    use cs_client::front::ScreenAction;
    use cs_platform::input::MouseButton::{Left, Right};

    let source = npc_source(&[])
        .with(cs_profile::MANIFEST_ID, "name='object-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','quests_party_ui']")
        .with("profile/ui/quests_party.toml", r#"
[nqp.npc]
ignore_types=[0]
[nqp.object]
confirm=[{kind=1,text='fixture.answer'}]
texts=[{service='bind',code='ok',state=true,text='fixture.title'},{service='bind',code='ok',text='fixture.goal',colour=0xff433221}]
"#);
    let use_object = ClientMessage::ObjectUse { event_id: 19 };
    let script = WorldScript::new(OWN)
        .at(
            0,
            super::target_spawn(12, cs_client::session::messages::EntityKind::Npc, 0.0, 2.0, 1, 0),
        )
        .on_send(
            use_object.clone(),
            [(
                0,
                ServerMessage::ObjectResult {
                    event_id: 19,
                    service: ObjectService::Bind,
                    code: ObjectCode::Ok,
                },
            )],
        );
    let (mut front, mut clock, recording) =
        super::movement_session_from(script, &source, super::npc_templates);
    let mut picks = super::PickFixture::default();
    picks.body(12, true, true);
    for button in [Left, Right] {
        super::click_target(&mut front, &mut clock, &mut picks, button, 740.0);
    }
    assert!(
        !recording
            .messages()
            .iter()
            .any(|entry| entry.message == ClientMessage::Interact { target: 12 })
    );
    picks.bodies.clear();
    picks.object_at(19, 0.2);
    super::click_target(&mut front, &mut clock, &mut picks, Left, 786.0);
    assert_eq!(front.world_target(), Some(super::Selection::Object(19)));
    for answer in [cs_ui::BoxAnswer::No, cs_ui::BoxAnswer::Yes] {
        super::click_target(&mut front, &mut clock, &mut picks, Right, 750.0);
        assert!(
            front.ui.messages.focused().is_some(),
            "object confirmation did not open"
        );
        assert!(
            !recording
                .messages()
                .iter()
                .any(|entry| entry.message == use_object)
        );
        front.queue_action(ScreenAction::BoxAnswer {
            role: "nqp.object.confirm".into(),
            answer,
            text: None,
        });
        super::target_step(&mut front, &mut clock, &mut picks);
    }
    super::target_step(&mut front, &mut clock, &mut picks);
    assert_eq!(
        recording
            .messages()
            .iter()
            .filter(|entry| entry.message == use_object)
            .count(),
        1
    );
    assert!(
        front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|line| line.text == "Bring supplies" && line.colour == 0xff43_3221)
    );
}

#[test]
fn t_nqp_06_quest_snapshot_fills_journal_and_queues_the_greeting() {
    use cs_platform::input::{ButtonState, CursorPosition, InputEvent, KeyCode::F10, MouseButton};
    let source = npc_source(&[
        ("helper", r#"
[[root.children]]
kind='button'
id='btn_tab_quests'
rect=[10,5,100,25]
[[root.children]]
kind='window'
id='quests'
rect=[10,30,390,295]
[[root.children.children]]
kind='tree'
id='tree_list'
rect=[0,0,380,190]
[[root.children.children]]
kind='text'
id='txt_quest_count'
rect=[5,200,310,226]
font={role='ui',size=12}
"#),
        ("quest_popup", r#"
[[root.children]]
kind='text'
id='txt_talk'
rect=[10,5,310,55]
font={role='ui',size=12}
"#),
        ("check_button", r#"
[[root.children]]
kind='button'
mode='toggle'
id='btn_check'
rect=[0,0,17,17]
"#),
    ]).with(cs_profile::MANIFEST_ID, "name='journal-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','quests_party_ui']")
        .with(cs_profile::engine::controls::BINDINGS_FILE, "bind=[{action='window:helper',keys=['F10']}]")
        .with("profile/ui/quests_party.toml", "[nqp.helper]\ntabs=[{tab='quests',groups=['quests']}]\n[nqp.tracker]\nmax=1\nfull_colour=0xffa03412");
    let script = WorldScript::new(OWN).at(
        0,
        ServerMessage::QuestList {
            part: 0,
            parts: 1,
            records: (1..=2)
                .map(|quest| QuestRecord {
                    quest,
                    status: QuestStatus::Active,
                    step: 1,
                    variant: 0,
                    counters: vec![],
                    completions: 0,
                    completed_at: None,
                })
                .collect(),
        },
    );
    let (mut front, mut clock, _) = super::movement_session_from(script, &source, |content| {
        add_quest_table(
            content,
            "quests",
            "[[row]]\nid=1\ntitle='fixture.title'\nheading=1\n[[row]]\nid=2\ntitle='fixture.goal'\nheading=1",
        );
        add_quest_table(
            content,
            "quest_headings",
            "[[row]]\nid=1\ntitle='fixture.goal'\norder=3",
        );
        add_quest_table(
            content,
            "helper_messages",
            "[[row]]\nid=1\nevent='greeting'\nspeaker='popup'\ntext='fixture.goal'\ntime=3.0\npriority=1",
        );
    });
    clock.run(&mut front);
    assert!(visible(&front, "quest_popup"));
    assert_eq!(text_control(&front, "quest_popup", "txt_talk"), "Bring supplies");
    super::key(&mut front, F10, true);
    clock.run(&mut front);
    assert!(visible(&front, "helper"));
    assert_eq!(text_control(&front, "helper", "txt_quest_count"), "2");
    let id = front.ui.windows.named_window("helper").unwrap();
    let tree = &front.ui.windows.window(id).unwrap().tree;
    let row = tree.find(["quests", "tree_list", "quest_row"]).unwrap();
    assert_eq!(
        tree.node(tree.find_from(row, ["quest_title"]).unwrap())
            .unwrap()
            .text
            .as_deref(),
        Some("Bring supplies")
    );
    let mut labels = tree
        .node(row)
        .unwrap()
        .children()
        .iter()
        .filter_map(|&node| tree.node(tree.find_from(node, ["quest_title"])?)?.text.as_deref())
        .collect::<Vec<_>>();
    labels.sort_unstable();
    assert_eq!(
        labels,
        ["Bring supplies    In progress", "Field work    In progress"]
    );
    // Each quest row's track box is a copy of `check_button`'s `btn_check` (NQP-048, Q-1807): click its centre.
    let click_track = |front: &mut crate::FrontRuntime, clock: &mut crate::FrameLoop, index: usize| {
        let window = front.ui.windows.window(id).unwrap();
        let list = window.tree.find(["quests", "tree_list"]).unwrap();
        let rows = front.controls.tree_rows(&window.tree, list);
        let [l, t, r, b] = rows.iter().filter_map(|row| row.trailing).nth(index).unwrap().1;
        let position = CursorPosition {
            x: f64::from(l + r) / 2.0,
            y: f64::from(t + b) / 2.0,
        };
        for state in [ButtonState::Pressed, ButtonState::Released] {
            front.queue_input(InputEvent::MouseButton {
                button: MouseButton::Left,
                state,
                position,
                synthetic: false,
            });
            clock.run(front);
        }
    };
    click_track(&mut front, &mut clock, 0);
    click_track(&mut front, &mut clock, 1);
    assert!(
        front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|line| line.text == "The quest tracker is full." && line.colour == 0xffa03412)
    );
}

#[test]
fn t_nqp_05_viewer_pick_uses_the_index_in_the_reward_table() {
    let source = npc_source(&[(
        "quest_viewer",
        r#"
[[root.children]]
kind='text'
id='txt_title'
rect=[10,5,310,25]
font={role='ui',size=12}
[[root.children]]
kind='text'
id='txt_note'
rect=[10,30,310,55]
font={role='ui',size=12}
[[root.children]]
kind='window'
id='group_0'
rect=[10,60,200,85]
[[root.children]]
kind='window'
id='group_1'
rect=[10,90,200,115]
[[root.children.children]]
kind='button'
id='btn_return_1'
rect=[0,0,150,25]
[[root.children]]
kind='window'
id='group_bottom'
rect=[10,120,200,155]
[[root.children.children]]
kind='button'
id='btn_menu_0'
rect=[0,0,150,25]
"#,
    )]);
    let interact = ClientMessage::Interact { target: 12 };
    let dialogue = ServerMessage::NpcDialog {
        npc: Some(12),
        token: 47,
        style: DialogStyle::ViewerPick,
        window: None,
        title: None,
        text: id("fixture.goal"),
        args: vec![],
        portrait: 0,
        choices: vec![DialogChoice {
            label: id("fixture.answer"),
            args: vec!["Take reward".into()],
        }],
        quest: Some(DialogQuest {
            quest: 1,
            step: 1,
            variant: 0,
        }),
        close_after: None,
        sound: None,
        fallback_title: None,
        pages: vec![],
    };
    let script = WorldScript::new(OWN).on_send(interact.clone(), [(0, dialogue)]);
    let (mut front, mut clock, recording) = super::movement_session_from(script, &source, |content| {
        add_quest_table(content, "quests", "[[row]]\nid=1\ntitle='fixture.title'");
        add_quest_table(
            content,
            "quest_steps",
            "[[row]]\nquest=1\nstep=1\nvariant=0\nrewards=[{kind='money',count=8},{kind='experience',count=30,pick=1}]",
        );
    });
    front.send_world(interact).unwrap();
    clock.run(&mut front);
    assert!(visible(&front, "quest_viewer"));
    ui_click(&mut front, &mut clock, "quest_viewer", "group_bottom/btn_menu_0");
    assert!(visible(&front, "quest_viewer"));
    assert!(
        !recording
            .requests()
            .iter()
            .any(|entry| matches!(entry.request, WorldRequest::M10(_)))
    );
    ui_click(&mut front, &mut clock, "quest_viewer", "group_1/btn_return_1");
    ui_click(&mut front, &mut clock, "quest_viewer", "group_bottom/btn_menu_0");
    assert!(!visible(&front, "quest_viewer"));
    assert!(recording.requests().iter().any(|entry| {
        entry.request
            == M10::NpcAnswer {
                token: 47,
                choice: 0,
                pick: Some(1),
            }
            .into()
    }));
}

/// NQP-044 (Q-1939): with `nqp.viewer.dialogue_close`, a viewer dialogue of one choice also shows
/// `group_bottom/btn_close`, which closes as `btn_hide` does: the viewer hides and `NpcDialogClose`
/// gives up the token. A dialogue of two choices keeps Close hidden.
#[test]
fn q1939_viewer_close_on_a_one_choice_dialogue_closes_as_hide() {
    let source = npc_source(&[(
        "quest_viewer",
        r#"
[[root.children]]
kind='text'
id='txt_note'
rect=[10,30,310,55]
font={role='ui',size=12}
[[root.children]]
kind='window'
id='group_bottom'
rect=[10,120,200,155]
[[root.children.children]]
kind='button'
id='btn_menu_0'
rect=[0,0,60,25]
[[root.children.children]]
kind='button'
id='btn_menu_1'
rect=[60,0,120,25]
[[root.children.children]]
kind='button'
id='btn_close'
rect=[120,0,180,25]
[[root.children]]
kind='button'
id='btn_hide'
rect=[300,5,320,25]
"#,
    )])
    .with(
        cs_profile::MANIFEST_ID,
        "name='npc-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','quests_party_ui']",
    )
    .with("profile/ui/quests_party.toml", "[nqp.viewer]\ndialogue_close=true");
    let interact = ClientMessage::Interact { target: 12 };
    let choice = DialogChoice {
        label: id("fixture.answer"),
        args: vec!["Accept".into()],
    };
    let dialogue = |token, choices: usize| ServerMessage::NpcDialog {
        npc: Some(12),
        token,
        style: DialogStyle::Viewer,
        window: None,
        title: None,
        text: id("fixture.goal"),
        args: vec![],
        portrait: 0,
        choices: vec![choice.clone(); choices],
        quest: None,
        close_after: None,
        sound: None,
        fallback_title: None,
        pages: vec![],
    };
    let script = WorldScript::new(OWN)
        .on_send(interact.clone(), [(0, dialogue(61, 1))])
        .on_send(interact.clone(), [(0, dialogue(62, 2))]);
    let (mut front, mut clock, recording) = super::movement_session_from(script, &source, |_| {});
    let close_shown = |front: &cs_client::front::FrontRuntime| {
        let id = front.ui.windows.named_window("quest_viewer").unwrap();
        let tree = &front.ui.windows.window(id).unwrap().tree;
        tree.is_visible(tree.find(["group_bottom", "btn_close"]).unwrap())
    };
    let closes = || -> Vec<M10> {
        recording
            .requests()
            .into_iter()
            .filter_map(|entry| match entry.request {
                WorldRequest::M10(request @ M10::NpcDialogClose { .. }) => Some(request),
                _ => None,
            })
            .collect()
    };
    front.send_world(interact.clone()).unwrap();
    clock.run(&mut front);
    assert!(visible(&front, "quest_viewer"));
    assert!(close_shown(&front));
    ui_click(&mut front, &mut clock, "quest_viewer", "group_bottom/btn_close");
    assert!(!visible(&front, "quest_viewer"));
    assert_eq!(
        closes(),
        [M10::NpcDialogClose {
            token: 61,
            reason: DialogCloseReason::Closed,
        }]
    );
    front.send_world(interact).unwrap();
    clock.run(&mut front);
    assert!(visible(&front, "quest_viewer"));
    assert!(!close_shown(&front));
}

fn intro_source() -> cs_profile::MemorySource {
    npc_source(&[
        ("story_top", r#"
[[root.children]]
kind='text'
id='str_story'
rect=[10,5,310,25]
font={role='ui',size=12}
"#),
        ("story_middle", r#"
[[root.children]]
kind='text'
id='str_intro'
rect=[10,5,310,25]
font={role='ui',size=12}
"#),
        ("story_bottom", r#"
[[root.children]]
kind='text'
id='txt_skip'
rect=[10,5,310,25]
font={role='ui',size=12}
"#),
        ("event_strip_premium", ""),
    ]).with(cs_profile::MANIFEST_ID, "name='intro-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','quests_party_ui','controls']")
        .with(cs_profile::engine::controls::CONTROLS_FILE, "")
        .with(cs_profile::engine::controls::BINDINGS_FILE, r#"
[[bind]]
action='move_forward'
keys=['KeyW']
[[bind]]
action='toggle_run'
keys=['KeyT']
[[bind]]
action='window:inventory'
keys=['KeyI']
"#)
        .with("profile/ui/quests_party.toml", r#"
[nqp.intro]
quest=1
text='fixture.item'
left='ui/m10/left.ktx2'
right='ui/m10/right.ktx2'
rate=0.12
hold=1.0
"#)
}

#[test]
fn t_nqp_06_intro_types_at_the_fixed_frame_rate() {
    let source = intro_source();
    for (step, frames_per_letter) in [("0.016666667", 8), ("0.033333333", 4)] {
        let interact = ClientMessage::Interact { target: 12 };
        let script = WorldScript::new(OWN).on_send(
            interact.clone(),
            [(
                0,
                ServerMessage::QuestList {
                    part: 0,
                    parts: 1,
                    records: vec![],
                },
            )],
        );
        let (mut front, mut clock, _) = super::movement_session_at_step(script, &source, step, |content| {
            add_quest_table(content, "quests", "[[row]]\nid=1\ntitle='fixture.title'");
        });
        front.send_world(interact).unwrap();
        clock.run(&mut front);
        assert!(visible(&front, "story_middle"));
        for frame in 0..=2 * frames_per_letter {
            let expected = match frame / frames_per_letter {
                0 => "",
                1 => "S",
                _ => "Su",
            };
            assert_eq!(
                text_control(&front, "story_middle", "str_intro"),
                expected,
                "{step} frame {frame}"
            );
            clock.run(&mut front);
        }
    }
}

fn entry_intro() -> (cs_client::front::FrontRuntime, cs_engine::frame::FrameLoop) {
    use cs_profile::ProfileSource;

    let mut source = intro_source();
    let registry = cs_formats::layout::registry::ASSET_ID;
    let windows = String::from_utf8(source.read(registry, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    // Give the first startup window a show policy and a high stacking priority.
    // Reopening it late would hide the other windows that were already restored.
    source.insert(
        registry,
        windows.replace(
            "[hp_bar]\nlayout = \"ui/hud/hp_bar.cslayout\"\nstyles = ['never_focus']",
            "[hp_bar]\nlayout = \"ui/hud/hp_bar.cslayout\"\nstyles = ['never_focus', 'always_on_top', 'hides_others']",
        ).replace(
            "[event_strip_premium]\nlayout = \"ui/m10/event_strip_premium.cslayout\"",
            "[event_strip_premium]\nlayout = \"ui/m10/event_strip_premium.cslayout\"\nstyles=['always_on_top']",
        ),
    );
    let story_bottom = "ui/m10/story_bottom.cslayout";
    let layout = String::from_utf8(source.read(story_bottom, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    source.insert(
        story_bottom,
        layout.replace("kind='window'\n", "kind='window'\nstyles=['hides_others']\n"),
    );
    let script = WorldScript::new(OWN).at(
        0,
        ServerMessage::QuestList {
            part: 0,
            parts: 1,
            records: vec![],
        },
    );
    let (mut front, mut clock, _) = super::movement_session_from(script, &source, |content| {
        add_quest_table(content, "quests", "[[row]]\nid=1\ntitle='fixture.title'");
    });
    super::run_until(&mut front, &mut clock, |front| visible(front, "story_middle"));
    let hp = front.ui.windows.named_window("hp_bar").unwrap();
    assert!(
        front
            .ui
            .windows
            .window(hp)
            .unwrap()
            .has_style(cs_formats::layout::WindowStyle::HidesOthers)
    );
    for name in ["task_bar", "hotkeys", "chat"] {
        assert!(
            !front.state().visible_windows.iter().any(|window| window == name),
            "{name}"
        );
    }
    (front, clock)
}

fn assert_intro_hud_restored(front: &cs_client::front::FrontRuntime) {
    assert!(!visible(front, "story_middle"));
    let shown = front.state().visible_windows;
    for name in ["hp_bar", "task_bar", "hotkeys", "chat", "info_box"] {
        assert!(shown.iter().any(|window| window == name), "{name}");
        let id = front.ui.windows.named_window(name).unwrap();
        let tree = &front.ui.windows.window(id).unwrap().tree;
        assert!(tree.is_visible(tree.root().unwrap()), "{name}");
    }
    assert!(!visible(front, "inventory"));
}

#[test]
fn t_nqp_06_entry_intro_restores_hud_after_hold() {
    let (mut front, mut clock) = entry_intro();
    super::run_until(&mut front, &mut clock, |front| !visible(front, "story_middle"));
    assert_intro_hud_restored(&front);
}

#[test]
fn t_nqp_06_entry_intro_restores_hud_after_click() {
    let (mut front, mut clock) = entry_intro();
    assert!(front.story_overlay_skippable());
    ui_click(&mut front, &mut clock, "story_bottom", "txt_skip");
    assert!(!front.story_overlay_skippable());
    assert!(visible(&front, "story_middle"));
    super::run_until(&mut front, &mut clock, |front| !visible(front, "story_middle"));
    assert_intro_hud_restored(&front);
}

#[test]
fn t_nqp_051_entry_story_keeps_keyboard_focus() {
    use cs_platform::input::KeyCode::{KeyI, KeyT, KeyW};

    let (mut front, mut clock) = entry_intro();
    let bottom = front.ui.windows.named_window("story_bottom").unwrap();
    assert_eq!(front.ui.windows.focused_target(), Some(bottom));

    let strip = front.ui.windows.named_window("event_strip_premium").unwrap();
    assert!(front.ui.windows.show_managed(strip));
    let mover = &front.world_controls().unwrap().mover;
    let (position, running) = (mover.position, mover.running);
    for code in [KeyW, KeyI, KeyT] {
        super::key(&mut front, code, true);
    }
    super::step_player(&mut front, &mut clock);
    assert_eq!(front.ui.windows.focused_target(), Some(bottom));
    assert!(
        !front
            .state()
            .visible_windows
            .iter()
            .any(|name| name == "event_strip_premium")
    );
    assert_eq!(front.world_controls().unwrap().mover.position, position);
    assert_eq!(front.world_controls().unwrap().mover.running, running);
    assert!(!visible(&front, "inventory"));
    assert!(front.story_overlay_skippable());
    for code in [KeyI, KeyT] {
        super::key(&mut front, code, false);
    }

    ui_click(&mut front, &mut clock, "story_bottom", "txt_skip");
    assert_eq!(front.ui.windows.focused_target(), Some(bottom));
    super::run_until(&mut front, &mut clock, |front| !visible(front, "story_middle"));
    assert_ne!(front.ui.windows.focused_target(), Some(bottom));
    super::key(&mut front, KeyI, true);
    super::step_player(&mut front, &mut clock);
    assert_eq!(front.world_controls().unwrap().mover.position, position);
    assert!(visible(&front, "inventory"));
    super::key(&mut front, KeyI, false);
    super::key(&mut front, KeyW, false);
    super::step_player(&mut front, &mut clock);
    super::key(&mut front, KeyW, true);
    super::step_player(&mut front, &mut clock);
    assert_ne!(front.world_controls().unwrap().mover.position, position);
}

#[path = "m10/helper.rs"]
mod helper;

#[path = "m10/party.rs"]
mod party;
#[path = "m10/scenes.rs"]
mod scenes;

#[path = "m10/audit.rs"]
mod audit;

#[path = "m10/quest_search.rs"]
mod quest_search;
// NQP-032A (Q-2488)
#[path = "m10/warp_looks.rs"]
mod warp_looks;

#[path = "m10/close_button.rs"]
mod close_button;
