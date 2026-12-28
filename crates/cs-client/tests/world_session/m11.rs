//! GST-197 client-local coverage for the clans and social catalogue and CSC-001.

use std::fmt::Write;

use cs_client::{
    front::stub::StubPort,
    session::{
        m11::ClientMessage as M11,
        messages::{
            InventoryReason, ItemDetail, ItemInst, ItemProp, Pos, ServerMessage as Reply, SocialClan,
            SocialRoom, SocialTag,
        },
        social::*,
        stub::{RecordedRequest, WorldRequest},
    },
};

use super::{OWN, SessionEvent, SessionPort, WORLD, WorldScript, select, stub, world_event};

const MAX_U64: &str = "'18446744073709551615'";
const FIXTURE_ITEM: &str =
    "{serial='18446744073709551615',item=8,count=2,durability=6,state=0,props=[{id=3,value=-1}]}";

fn item() -> ItemInst {
    ItemInst {
        serial: u64::MAX,
        item: 8,
        count: 2,
        durability: 6,
        state: 0,
        expires: None,
        props: vec![ItemProp { id: 3, value: -1 }],
    }
}

fn attachment() -> MailAttachment {
    MailAttachment {
        pos: Pos { area: 1, index: 3 },
        count: 2,
    }
}

fn open(script: WorldScript) -> StubPort {
    let mut port = stub(script, "");
    port.connect(WORLD, "fixture", 1).unwrap();
    assert_eq!(port.poll(), Some(SessionEvent::Connected(WORLD)));
    select(&mut port);
    assert!(matches!(
        port.poll(),
        Some(SessionEvent::WorldMessage(Reply::EnterWorld { entity: OWN, .. }))
    ));
    port
}

fn requests(pixels: &str) -> Vec<(String, M11)> {
    let entries = [
        (
            "type='clan_create',name='Harbor'",
            M11::ClanCreate {
                name: "Harbor".into(),
            },
        ),
        ("type='clan_invite',target=11", M11::ClanInvite { target: 11 }),
        (
            "type='clan_invite_answer',invite=4,accept=true",
            M11::ClanInviteAnswer {
                invite: 4,
                accept: true,
            },
        ),
        ("type='clan_leave'", M11::ClanLeave {}),
        (
            "type='clan_remove',name='Scout'",
            M11::ClanRemove { name: "Scout".into() },
        ),
        (
            "type='clan_set_duty',name='Scout',duty=254",
            M11::ClanSetDuty {
                name: "Scout".into(),
                duty: 254,
            },
        ),
        ("type='clan_disband'", M11::ClanDisband {}),
        (
            "type='clan_notice_set',text=''",
            M11::ClanNoticeSet { text: String::new() },
        ),
        ("type='clan_members_request'", M11::ClanMembersRequest {}),
        (
            "type='clan_transfer_candidates_request'",
            M11::ClanTransferCandidatesRequest {},
        ),
        (
            "type='clan_transfer',name='Scout'",
            M11::ClanTransfer { name: "Scout".into() },
        ),
        ("type='clan_points_request'", M11::ClanPointsRequest {}),
        (
            "type='clan_donate',amount='18446744073709551615'",
            M11::ClanDonate { amount: u64::MAX },
        ),
        (
            "type='clan_method_set',method='auto'",
            M11::ClanMethodSet {
                method: ClanMethod::Auto,
            },
        ),
        ("type='clan_donations_request'", M11::ClanDonationsRequest {}),
        (
            "type='alliance_invite',target=12",
            M11::AllianceInvite { target: 12 },
        ),
        (
            "type='alliance_answer',invite=6,accept=false",
            M11::AllianceAnswer {
                invite: 6,
                accept: false,
            },
        ),
        ("type='alliance_remove',clan=4", M11::AllianceRemove { clan: 4 }),
        ("type='alliance_leave'", M11::AllianceLeave {}),
        ("type='alliance_list_request'", M11::AllianceListRequest {}),
        ("type='symbol_check'", M11::SymbolCheck {}),
        (
            "type='symbol_request',clans=[2,3]",
            M11::SymbolRequest { clans: vec![2, 3] },
        ),
        (
            "type='clan_war_declare',kind='battle',name='Scout'",
            M11::ClanWarDeclare {
                kind: ClanWarKind::Battle,
                name: Some("Scout".into()),
                target: None,
            },
        ),
        (
            "type='clan_war_answer',challenge=7,accept=true",
            M11::ClanWarAnswer {
                challenge: 7,
                accept: true,
            },
        ),
        ("type='clan_war_withdraw'", M11::ClanWarWithdraw {}),
        ("type='clan_war_surrender'", M11::ClanWarSurrender {}),
        ("type='friend_list_request'", M11::FriendListRequest {}),
        (
            "type='friend_add',name='Scout'",
            M11::FriendAdd { name: "Scout".into() },
        ),
        (
            "type='friend_remove',name='Scout'",
            M11::FriendRemove { name: "Scout".into() },
        ),
        (
            "type='block_add',name='Scout'",
            M11::BlockAdd { name: "Scout".into() },
        ),
        (
            "type='block_remove',name='Scout'",
            M11::BlockRemove { name: "Scout".into() },
        ),
        ("type='mail_list_request'", M11::MailListRequest {}),
        (
            "type='mail_read',id='18446744073709551615'",
            M11::MailRead { id: u64::MAX },
        ),
        (
            "type='mail_take',id='18446744073709551615'",
            M11::MailTake { id: u64::MAX },
        ),
        (
            "type='mail_delete',ids=[1,'18446744073709551615']",
            M11::MailDelete {
                ids: vec![1, u64::MAX],
            },
        ),
        (
            "type='mail_send',to='Scout',subject='Supplies',text='For practice',money=0,item={pos={area=1,index=3},count=2},postage=12",
            M11::MailSend {
                to: "Scout".into(),
                subject: "Supplies".into(),
                text: "For practice".into(),
                money: 0,
                item: Some(attachment()),
                postage: 12,
            },
        ),
        (
            "type='room_create',name='Practice',limit=32,password=''",
            M11::RoomCreate {
                name: "Practice".into(),
                limit: 32,
                password: String::new(),
            },
        ),
        (
            "type='room_enter',owner=11,password='1234'",
            M11::RoomEnter {
                owner: 11,
                password: "1234".into(),
            },
        ),
        ("type='room_leave'", M11::RoomLeave {}),
        (
            "type='room_say',text='Ready?'",
            M11::RoomSay {
                text: "Ready?".into(),
            },
        ),
        (
            "type='room_set_password',password=''",
            M11::RoomSetPassword {
                password: String::new(),
            },
        ),
        (
            "type='room_kick',name='Scout'",
            M11::RoomKick { name: "Scout".into() },
        ),
        (
            "type='name_change',ticket=8,name='Harbor'",
            M11::NameChange {
                ticket: 8,
                name: "Harbor".into(),
            },
        ),
        (
            "type='ranking_request',ranking=2,nation=0,page=0",
            M11::RankingRequest {
                ranking: 2,
                nation: 0,
                page: 0,
            },
        ),
    ];
    let mut entries: Vec<_> = entries
        .into_iter()
        .map(|(toml, message)| (toml.to_owned(), message))
        .collect();
    entries.push((
        format!("type='symbol_upload',width=8,height=8,pixels={pixels}"),
        M11::SymbolUpload {
            width: 8,
            height: 8,
            pixels: vec![23; 256],
        },
    ));
    entries
}

fn replies(pixels: &str) -> Vec<(String, Reply)> {
    let entries = [
        ("type='clan_create_open'", Reply::ClanCreateOpen {}),
        (
            "type='clan_invited',invite=4,clan='Harbor',inviter='Scout'",
            Reply::ClanInvited {
                invite: 4,
                clan: "Harbor".into(),
                inviter: "Scout".into(),
            },
        ),
        (
            "type='clan_members',max=10,members=[{name='Scout',duty=2,level=7,class=3,online=true}]",
            Reply::ClanMembers {
                max: 10,
                members: vec![ClanMember {
                    name: "Scout".into(),
                    duty: 2,
                    level: 7,
                    class: 3,
                    online: true,
                    last_online: None,
                    note: String::new(),
                }],
            },
        ),
        (
            "type='clan_info',duty=2,clan={id=3,name='Harbor',nation=1,tier=2,grade=1,ranking=2,points='18446744073709551615',members=8,member_max=10,alliance=7,alliance_leader=true,symbol=9,notice='Practice',method='free',cloak=15,cloak_colour=65280,wins=4,losses=3}",
            Reply::ClanInfo {
                duty: 2,
                clan: Some(ClanRecord {
                    id: 3,
                    name: "Harbor".into(),
                    nation: 1,
                    tier: 2,
                    grade: 1,
                    ranking: 2,
                    points: u64::MAX,
                    members: 8,
                    member_max: 10,
                    alliance: 7,
                    alliance_leader: true,
                    symbol: 9,
                    notice: "Practice".into(),
                    method: ClanMethod::Free,
                    cloak: 15,
                    cloak_colour: 65_280,
                    wins: 4,
                    losses: 3,
                }),
            },
        ),
        (
            "type='clan_event',kind='points_used',name='Scout',other='Harbor',value=-2",
            Reply::ClanEvent {
                kind: ClanEventKind::PointsUsed,
                name: Some("Scout".into()),
                other: Some("Harbor".into()),
                value: Some(-2),
            },
        ),
        (
            "type='clan_relations',relations=[{clan=4,kind='war'}]",
            Reply::ClanRelations {
                relations: vec![ClanRelation {
                    clan: 4,
                    kind: ClanRelationKind::War,
                }],
            },
        ),
        (
            "type='clan_transfer_candidates',names=['Scout']",
            Reply::ClanTransferCandidates {
                names: vec!["Scout".into()],
            },
        ),
        (
            "type='clan_points',ok=true,counter=5,points=3,method='auto'",
            Reply::ClanPoints {
                ok: true,
                counter: 5,
                points: 3,
                method: ClanMethod::Auto,
            },
        ),
        (
            "type='clan_donations',entries=[{name='Scout',donated='18446744073709551615'}]",
            Reply::ClanDonations {
                entries: vec![ClanDonation {
                    name: "Scout".into(),
                    donated: u64::MAX,
                }],
            },
        ),
        (
            "type='alliance_invited',invite=6,clan='Harbor',chief='Scout'",
            Reply::AllianceInvited {
                invite: 6,
                clan: "Harbor".into(),
                chief: "Scout".into(),
            },
        ),
        (
            "type='alliance_list',leader=2,clans=[{clan=3,name='Harbor',members=4,symbol=8}]",
            Reply::AllianceList {
                leader: 2,
                clans: vec![AllianceClan {
                    clan: 3,
                    name: "Harbor".into(),
                    members: 4,
                    symbol: 8,
                    officers: vec![],
                }],
                notice: String::new(),
            },
        ),
        (
            "type='symbol_allowed',code='ok',version=8,cost='18446744073709551615'",
            Reply::SymbolAllowed {
                code: SocialCode::Ok,
                version: 8,
                cost: u64::MAX,
            },
        ),
        (
            "type='clan_symbol',clan=3,version=0,width=0,height=0,pixels=[]",
            Reply::ClanSymbol {
                clan: 3,
                version: 0,
                width: 0,
                height: 0,
                pixels: Vec::new(),
            },
        ),
        (
            "type='clan_war_challenged',challenge=7,kind='battle',clan='Harbor',chief='Scout'",
            Reply::ClanWarChallenged {
                challenge: 7,
                kind: ClanWarKind::Battle,
                clan: "Harbor".into(),
                chief: "Scout".into(),
            },
        ),
        (
            "type='clan_war_state',kind='war',state='ended',opponent=3,opponent_name='Harbor',result='won',by_surrender=true,wins=4,losses=1",
            Reply::ClanWarState {
                kind: ClanWarKind::War,
                state: ClanWarPhase::Ended,
                opponent: 3,
                opponent_name: "Harbor".into(),
                result: Some(ClanWarResult::Won),
                by_surrender: true,
                wins: 4,
                losses: 1,
            },
        ),
        (
            "type='entity_social',id=11,social={clan={id=3,name='Harbor',duty=2,tier=1,grade=3,alliance=4,symbol=8,cloak=2,cloak_colour=65280},mark=1,room={room=7,title='Practice',locked=true}}",
            Reply::EntitySocial {
                id: 11,
                social: SocialTag {
                    clan: Some(SocialClan {
                        id: 3,
                        name: "Harbor".into(),
                        duty: 2,
                        tier: 1,
                        grade: 3,
                        alliance: 4,
                        symbol: 8,
                        cloak: 2,
                        cloak_colour: 65_280,
                        place: None,
                    }),
                    mark: 1,
                    room: Some(SocialRoom {
                        room: 7,
                        title: "Practice".into(),
                        locked: true,
                    }),
                },
            },
        ),
        (
            "type='social_result',action='mail_take',code='ok',name='Scout',amount=0,ids=['18446744073709551615'],detail={text='fixture.taken',args=['Scout']}",
            Reply::SocialResult {
                action: SocialAction::MailTake,
                code: SocialCode::Ok,
                name: Some("Scout".into()),
                amount: Some(0),
                ids: vec![u64::MAX],
                detail: Some(ItemDetail {
                    text: "fixture.taken".parse().unwrap(),
                    args: vec!["Scout".into()],
                }),
            },
        ),
        (
            "type='entity_name',id=11,name='Scout'",
            Reply::EntityName {
                id: 11,
                name: "Scout".into(),
            },
        ),
        (
            "type='friend_list',friends=[{name='Scout',online=true,party=true}]",
            Reply::FriendList {
                friends: vec![FriendEntry {
                    name: "Scout".into(),
                    online: true,
                    party: true,
                }],
            },
        ),
        (
            "type='friend_status',name='Scout',old_name='Ranger',online=false,party=false,removed=true",
            Reply::FriendStatus {
                name: "Scout".into(),
                old_name: Some("Ranger".into()),
                online: false,
                party: false,
                removed: true,
            },
        ),
        (
            "type='block_list',names=['Scout']",
            Reply::BlockList {
                names: vec!["Scout".into()],
            },
        ),
        (
            "type='mail_notify',unread=1,letters=8,capacity=20,arrived=true",
            Reply::MailNotify {
                unread: 1,
                letters: 8,
                capacity: 20,
                arrived: true,
            },
        ),
        (
            "type='mail_list',capacity=20,letters=[{id='18446744073709551615',kind='system',from='',subject='Supplies',sent=51,expires=90,read=false,money=2,item={item=8,count=2}}]",
            Reply::MailList {
                capacity: 20,
                letters: vec![LetterHead {
                    id: u64::MAX,
                    kind: LetterKind::System,
                    from: String::new(),
                    subject: "Supplies".into(),
                    sent: 51,
                    expires: 90,
                    read: false,
                    money: 2,
                    item: Some(LetterItem { item: 8, count: 2 }),
                }],
            },
        ),
        (
            "type='room_state',room=7,name='Practice',owner='Scout',owner_id=11,limit=32,locked=true,members=['Scout']",
            Reply::RoomState {
                room: 7,
                name: "Practice".into(),
                owner: "Scout".into(),
                owner_id: 11,
                limit: 32,
                locked: true,
                members: vec!["Scout".into()],
            },
        ),
        (
            "type='room_event',kind='password_cleared'",
            Reply::RoomEvent {
                kind: RoomEventKind::PasswordCleared,
                name: None,
            },
        ),
        (
            "type='room_line',from='Scout',text='Ready?'",
            Reply::RoomLine {
                from: "Scout".into(),
                text: "Ready?".into(),
            },
        ),
        (
            "type='name_change_open',ticket=8,kind='clan',reason='taken'",
            Reply::NameChangeOpen {
                ticket: 8,
                kind: NameChangeKind::Clan,
                reason: NameChangeReason::Taken,
            },
        ),
        (
            "type='ranking_page',ranking=2,page=0,pages=1,computed='18446744073709551615',entries=[{place=1,nation=1,name='Scout',clan={id=3,name='Harbor',symbol=8},score=-3,change=-1}],own={place=7,score=-7}",
            Reply::RankingPage {
                ranking: 2,
                page: 0,
                pages: 1,
                computed: u64::MAX,
                entries: vec![RankEntry {
                    place: 1,
                    nation: 1,
                    name: "Scout".into(),
                    clan: Some(RankClan {
                        id: 3,
                        name: "Harbor".into(),
                        symbol: 8,
                    }),
                    score: -3,
                    change: -1,
                }],
                own: Some(OwnRank {
                    place: 7,
                    score: -7,
                    change: 0,
                }),
            },
        ),
    ];
    let mut entries: Vec<_> = entries
        .into_iter()
        .map(|(toml, message)| (toml.to_owned(), message))
        .collect();
    entries.extend([
        (
            format!("type='mail_body',id={MAX_U64},text='For practice',item={FIXTURE_ITEM}"),
            Reply::MailBody {
                id: u64::MAX,
                text: "For practice".into(),
                item: Some(item()),
            },
        ),
        (
            format!("type='clan_symbol',clan=3,version=8,width=8,height=8,pixels={pixels}"),
            Reply::ClanSymbol {
                clan: 3,
                version: 8,
                width: 8,
                height: 8,
                pixels: vec![23; 256],
            },
        ),
    ]);
    entries
}

#[test]
fn t_msg_40_m11_rust_and_toml_round_trip_every_message() {
    let pixels = format!("{:?}", vec![23; 256]);
    let requests = requests(&pixels);
    let replies = replies(&pixels);
    let mut text = format!("entity={OWN}\n");
    let mut script = WorldScript::new(OWN);
    for (row, (toml, reply)) in replies.iter().enumerate() {
        let tick = u32::try_from(row + 1).unwrap();
        script = script.at(tick, reply.clone());
        writeln!(text, "[[timeline]]\ntick={tick}\nmessage={{{toml}}}").unwrap();
    }
    // Distinct replies prove the complete typed requests matched the fixture.
    for (row, (toml, request)) in requests.iter().enumerate() {
        let id = u32::try_from(row + 1).unwrap();
        script = script.on_send(
            request.clone(),
            [(
                0,
                Reply::EntityName {
                    id,
                    name: "Echo".into(),
                },
            )],
        );
        writeln!(text, "[[replies]]\nrequest={{{toml}}}\nmessages=[{{tick=0,message={{type='entity_name',id={id},name='Echo'}}}}]").unwrap();
    }

    for script in [script, WorldScript::parse(&text).unwrap()] {
        let mut port = open(script);
        let recording = port.world_recording();
        let tick = u32::try_from(replies.len()).unwrap();
        port.advance(f64::from(tick) / 30.0);
        for (_, reply) in &replies {
            assert_eq!(port.poll(), world_event(reply.clone()));
        }
        let mut recorded = Vec::new();
        for (row, (_, request)) in requests.iter().enumerate() {
            port.send_m11(request.clone()).unwrap();
            assert_eq!(
                port.poll(),
                world_event(Reply::EntityName {
                    id: u32::try_from(row + 1).unwrap(),
                    name: "Echo".into(),
                })
            );
            recorded.push(RecordedRequest {
                tick,
                request: WorldRequest::M11(request.clone()),
            });
        }
        assert_eq!(port.poll(), None);
        assert_eq!(recording.requests(), recorded);
        assert!(recording.messages().is_empty());
    }
}

#[test]
fn t_msg_41_m11_fixture_rejects_catalogue_errors() {
    for request in [
        "type='clan_set_duty',name='Scout',duty=0",
        "type='clan_set_duty',name='Scout',duty=255",
        "type='clan_donate',amount=0",
        "type='alliance_remove',clan=0",
        "type='symbol_upload',width=8,height=8,pixels=[0]",
        "type='symbol_request',clans=[0]",
        "type='symbol_request',clans=[1,1]",
        "type='clan_war_declare',kind='war'",
        "type='clan_war_declare',kind='war',target=11,name='Scout'",
        "type='mail_delete',ids=[]",
        "type='mail_delete',ids=[1,'1']",
        "type='mail_send',to='Scout',subject='Supplies',text='',money=0,item={pos={area=1,index=3},count=0},postage=12",
        "type='room_create',name='Practice',limit=33,password=''",
        "type='room_create',name='Practice',limit=1,password=''",
        "type='room_say',text=''",
        "type='friend_add',name=''",
        "type='block_remove',name=''",
        "type='name_change',ticket=1,name=''",
        "type='name_change',ticket=1,name='Scout',extra=0",
        "type='clan_invited',invite=4,clan='Harbor',inviter='Scout'",
    ] {
        let text = format!("entity={OWN}\nreplies=[{{request={{{request}}},messages=[]}}]");
        assert!(WorldScript::parse(&text).is_err(), "{request}");
    }
    for message in [
        "type='clan_symbol',clan=3,version=0,width=0,height=0,pixels=[1]",
        "type='social_result',action='clan_invite',code='ok',ids=[1]",
        "type='entity_social',id=11,social={mark=1,room={room=7,title='Practice',locked=true,extra=0}}",
        "type='clan_create',name='Harbor'",
    ] {
        let text = format!("entity={OWN}\ntimeline=[{{tick=0,message={{{message}}}}}]");
        assert!(WorldScript::parse(&text).is_err(), "{message}");
    }
}

fn assert_exchange(script: WorldScript, steps: &[(M11, Vec<Reply>)]) {
    let mut port = open(script);
    let recording = port.world_recording();
    for (request, replies) in steps {
        port.send_m11(request.clone()).unwrap();
        for reply in replies {
            assert_eq!(port.poll(), world_event(reply.clone()));
        }
        assert_eq!(port.poll(), None);
    }
    let expected: Vec<_> = steps
        .iter()
        .map(|(request, _)| RecordedRequest {
            tick: 0,
            request: request.clone().into(),
        })
        .collect();
    assert_eq!(recording.requests(), expected);
}

fn result(action: SocialAction) -> Reply {
    Reply::SocialResult {
        action,
        code: SocialCode::Ok,
        name: None,
        amount: None,
        ids: vec![],
        detail: None,
    }
}

// T-CSC-04 and T-MSG-43, scripted create and invitation ordering.
#[test]
fn t_msg_43_m11_clan_create_and_invite() {
    let create = M11::ClanCreate {
        name: "Harbor".into(),
    };
    let invite = M11::ClanInvite { target: 11 };
    let creation = [
        Reply::InventoryUpdate {
            reason: InventoryReason::Clan,
            changes: vec![],
            money: Some(50),
            weight: None,
            areas: None,
            notice: None,
        },
        Reply::ClanInfo {
            duty: 1,
            clan: Some(ClanRecord {
                id: 3,
                name: "Harbor".into(),
                nation: 1,
                tier: 1,
                grade: 0,
                ranking: 0,
                points: 0,
                members: 1,
                member_max: 8,
                alliance: 0,
                alliance_leader: false,
                symbol: 0,
                notice: String::new(),
                method: ClanMethod::Free,
                cloak: 0,
                cloak_colour: 0,
                wins: 0,
                losses: 0,
            }),
        },
        Reply::ClanRelations { relations: vec![] },
        Reply::EntitySocial {
            id: OWN,
            social: SocialTag {
                clan: Some(SocialClan {
                    id: 3,
                    name: "Harbor".into(),
                    duty: 1,
                    tier: 1,
                    grade: 0,
                    alliance: 0,
                    symbol: 0,
                    cloak: 0,
                    cloak_colour: 0,
                    place: None,
                }),
                mark: 0,
                room: None,
            },
        },
        Reply::SocialResult {
            action: SocialAction::ClanCreate,
            code: SocialCode::Ok,
            name: None,
            amount: Some(12),
            ids: vec![],
            detail: None,
        },
    ];
    let declined = Reply::SocialResult {
        action: SocialAction::ClanInvite,
        code: SocialCode::Declined,
        name: Some("Scout".into()),
        amount: None,
        ids: vec![],
        detail: None,
    };
    let script = WorldScript::new(OWN)
        .on_send(create.clone(), creation.iter().cloned().map(|reply| (0, reply)))
        .on_send(invite.clone(), [(2, declined.clone())]);
    let mut port = open(script);
    let recording = port.world_recording();
    port.send_m11(create.clone()).unwrap();
    for reply in creation {
        assert_eq!(port.poll(), world_event(reply));
    }
    port.send_m11(invite.clone()).unwrap();
    assert_eq!(port.poll(), None);
    port.advance(2.0 / 30.0);
    assert_eq!(port.poll(), world_event(declined));
    assert_eq!(port.poll(), None);
    assert_eq!(
        recording.requests(),
        [
            RecordedRequest {
                tick: 0,
                request: create.into()
            },
            RecordedRequest {
                tick: 0,
                request: invite.into()
            },
        ]
    );
}

// T-CSC-12 and T-MSG-43, payment and attachment on the same script.
#[test]
fn t_msg_43_m11_letter_with_an_item() {
    let steps = [
        (
            M11::MailSend {
                to: "Scout".into(),
                subject: "Supplies".into(),
                text: "For practice".into(),
                money: 0,
                item: Some(attachment()),
                postage: 12,
            },
            vec![
                Reply::InventoryUpdate {
                    reason: InventoryReason::Mail,
                    changes: vec![cs_client::session::messages::SlotChange {
                        pos: attachment().pos,
                        inst: None,
                    }],
                    money: Some(38),
                    weight: None,
                    areas: None,
                    notice: None,
                },
                result(SocialAction::MailSend),
            ],
        ),
        (
            M11::MailRead { id: u64::MAX },
            vec![Reply::MailBody {
                id: u64::MAX,
                text: "Incoming supplies".into(),
                item: Some(item()),
            }],
        ),
    ];
    let script = WorldScript::parse(&format!(r#"
entity={OWN}
[[replies]]
request={{type='mail_send',to='Scout',subject='Supplies',text='For practice',money=0,item={{pos={{area=1,index=3}},count=2}},postage=12}}
messages=[
    {{tick=0,message={{type='inventory_update',reason='mail',changes=[{{pos={{area=1,index=3}}}}],money=38}}}},
    {{tick=0,message={{type='social_result',action='mail_send',code='ok',ids=[]}}}},
]
[[replies]]
request={{type='mail_read',id={MAX_U64}}}
messages=[{{tick=0,message={{type='mail_body',id={MAX_U64},text='Incoming supplies',item={FIXTURE_ITEM}}}}}]
"#)).unwrap();
    assert_exchange(script, &steps);
}

// T-CSC-13 and T-MSG-43, room state precedes the join result.
#[test]
fn t_msg_43_m11_chat_room_join_and_say() {
    let script = WorldScript::parse(r#"
entity=10
[[replies]]
request={type='room_enter',owner=11,password='1234'}
messages=[
    {tick=0,message={type='room_state',room=7,name='Practice',owner='Scout',owner_id=11,limit=4,locked=true,members=['Scout','Player']}},
    {tick=0,message={type='social_result',action='room_enter',code='ok',ids=[]}},
]
[[replies]]
request={type='room_say',text='Ready?'}
messages=[{tick=0,message={type='room_line',from='Player',text='Ready?'}}]
"#).unwrap();
    assert_exchange(
        script,
        &[
            (
                M11::RoomEnter {
                    owner: 11,
                    password: "1234".into(),
                },
                vec![
                    Reply::RoomState {
                        room: 7,
                        name: "Practice".into(),
                        owner: "Scout".into(),
                        owner_id: 11,
                        limit: 4,
                        locked: true,
                        members: vec!["Scout".into(), "Player".into()],
                    },
                    result(SocialAction::RoomEnter),
                ],
            ),
            (
                M11::RoomSay {
                    text: "Ready?".into(),
                },
                vec![Reply::RoomLine {
                    from: "Player".into(),
                    text: "Ready?".into(),
                }],
            ),
        ],
    );
}

fn layout_node(
    id: &str,
    kind: cs_formats::layout::NodeKind,
    children: Vec<cs_formats::layout::LayoutNode>,
) -> cs_formats::layout::LayoutNode {
    cs_formats::layout::LayoutNode {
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

#[test]
fn t_csc_01_m11_hud_registers_and_diagnoses_social_layouts() {
    use cs_formats::layout::{self, LayoutNode, NodeKind, registry};
    use cs_profile::ProfileSource;

    fn group(id: &str, children: Vec<LayoutNode>) -> LayoutNode {
        layout_node(id, NodeKind::Window { styles: vec![] }, children)
    }

    fn button(id: &str) -> LayoutNode {
        layout_node(
            id,
            NodeKind::Button {
                mode: Default::default(),
                hit: None,
            },
            vec![],
        )
    }

    let mut source = cs_testdata::hud::source(cs_testdata::hud::HUD, false).unwrap();
    let registry_text = source
        .read(registry::ASSET_ID, cs_profile::MAX_FILE_BYTES)
        .unwrap();
    let mut registry: toml::Table = toml::from_str(std::str::from_utf8(&registry_text).unwrap()).unwrap();
    let layouts = [
        ("clan", vec![button("BTN_CLAN_REFRESH"), button("text_notice")]),
        ("clan_alt", vec![button("btn_union")]),
        ("alliance_leader", vec![button("btn_knights_admit")]),
        ("alliance_member", vec![button("btn_knights_leave")]),
        ("clan_name", vec![button("btn_yes")]),
        ("clan_points", vec![button("btn_save")]),
        ("clan_points_menu", vec![button("btn_method")]),
        ("clan_donations", vec![button("btn_close")]),
        ("clan_points_method", vec![button("btn_autosave")]),
        ("clan_transfer", vec![button("btn_0"), button("btn_2")]),
        ("symbol_source", vec![button("btn_png")]),
        ("symbol_preview", vec![button("btn_ok")]),
        ("symbol_preview_char", vec![button("btn_cancel")]),
        (
            "player_menu",
            vec![group("base_dynamic", vec![button("BTN_DYNAMIC00")])],
        ),
        ("friends", vec![button("btn_block")]),
        ("whisper_open", vec![button("btn_chat")]),
        ("whisper_folded", vec![button("btn_open")]),
        (
            "mail",
            vec![
                group("group_receive_item", vec![button("btn_mailsend")]),
                group("group_mailsend", vec![button("btn_mailsend")]),
                group(
                    "group_remove_item",
                    vec![group("group_remove_mail00", vec![button("BTN_CHECK")])],
                ),
            ],
        ),
        ("mail_read", vec![button("btn_remail")]),
        ("mail_alarm", vec![button("btn_ok")]),
        ("mail_address", vec![]),
        ("room_create", vec![button("btn_ok")]),
        ("room", vec![button("btn_small")]),
        ("room_enter", vec![button("bt_ok")]),
        ("room_title", vec![]),
        ("room_menu", vec![button("btn_wisper")]),
        ("name_change", vec![button("btn_cancel")]),
        ("name_change_confirm", vec![button("btn_ok")]),
    ];
    for (name, children) in &layouts {
        let asset = format!("ui/m11/{name}.cslayout");
        let entry = toml::Table::from_iter([
            ("layout".to_owned(), toml::Value::String(asset.clone())),
            (
                "template".to_owned(),
                toml::Value::Boolean(matches!(*name, "whisper_open" | "room_title")),
            ),
        ]);
        registry.insert((*name).into(), toml::Value::Table(entry));
        source.insert(
            asset,
            layout::write(&layout::Layout {
                format: layout::FORMAT_VERSION,
                design_size: [800, 600],
                root: group("root", children.clone()),
            })
            .unwrap(),
        );
    }
    source.insert(
        registry::ASSET_ID,
        toml::to_string(&registry).unwrap().into_bytes(),
    );

    let (mut front, _, recording) = super::movement_session_from(WorldScript::new(OWN), &source, |_| {});
    let hud = front.hud().unwrap();
    for (window, control) in [
        ("clan", "btn_clan_refresh"),
        ("clan_transfer", "btn_2"),
        ("player_menu", "btn_dynamic00"),
        ("whisper_open", "btn_chat"),
        ("mail", "group_remove_item/group_remove_mail00/btn_check"),
        ("room_enter", "bt_ok"),
        ("name_change_confirm", "btn_ok"),
    ] {
        assert!(hud.m11_control(window, control).is_some(), "{window}/{control}");
    }
    assert_ne!(
        hud.m11_control("mail", "group_receive_item/btn_mailsend")
            .unwrap(),
        hud.m11_control("mail", "group_mailsend/btn_mailsend").unwrap(),
    );
    assert!(hud.m11_control("clan", "text_notice").is_none());
    let missing: Vec<_> = hud.missing_bindings().collect();
    assert!(missing.contains(&("name_change_ok", "")));
    assert!(missing.contains(&("ui/m11/clan.cslayout", "Text_ClansName")));
    assert!(!missing.contains(&("ui/m11/clan.cslayout", "text_notice")));
    assert!(missing.contains(&("ui/m11/clan_transfer.cslayout", "btn_1")));
    assert!(missing.contains(&(
        "ui/m11/mail.cslayout",
        "group_remove_item/group_remove_mail00/str_remove_subject"
    )));
    for (window, _) in &layouts {
        if matches!(*window, "whisper_open" | "room_title") {
            assert!(front.ui.windows.named_window(window).is_none());
        } else {
            let id = front.ui.windows.named_window(window).unwrap();
            assert!(!front.ui.windows.window(id).unwrap().visible(), "{window}");
            assert_eq!(front.ui.windows.create(window, 1), Some(id));
        }
    }
    assert_eq!(
        recording
            .requests()
            .iter()
            .filter_map(|entry| match &entry.request {
                WorldRequest::M11(request) => Some(request.clone()),
                _ => None,
            })
            .collect::<Vec<_>>(),
        [M11::FriendListRequest {}]
    );
}

#[test]
fn t_msg_40_m11_fixture_bounds_and_optional_fields() {
    fn values(value: &str, count: usize) -> String {
        vec![value; count].join(",")
    }

    for (fields, value, max) in [
        (
            "type='clan_members',max=256,members",
            "{name='',duty=1,level=1,class=1,online=false}",
            256,
        ),
        ("type='clan_relations',relations", "{clan=2,kind='alliance'}", 64),
        ("type='clan_transfer_candidates',names", "''", 8),
        ("type='clan_donations',entries", "{name='',donated=0}", 256),
        (
            "type='alliance_list',leader=0,clans",
            "{clan=1,name='',members=1,symbol=0}",
            16,
        ),
        (
            "type='friend_list',friends",
            "{name='',online=false,party=false}",
            200,
        ),
        ("type='block_list',names", "''", 200),
        (
            "type='mail_list',capacity=200,letters",
            "{id=1,kind='notice',from='',subject='',sent=0,expires=0,read=false,money=0}",
            200,
        ),
        (
            "type='room_state',room=1,name='',owner='',owner_id=1,limit=32,locked=false,members",
            "''",
            32,
        ),
        (
            "type='ranking_page',ranking=1,page=0,pages=0,computed=0,entries",
            "{place=1,nation=1,name='',score=0,change=0}",
            400,
        ),
    ] {
        for count in [0, max, max + 1] {
            let text = format!(
                "entity={OWN}\ntimeline=[{{tick=0,message={{{fields}=[{}]}}}}]",
                values(value, count)
            );
            assert_eq!(
                WorldScript::parse(&text).is_ok(),
                count <= max,
                "{fields}: {count}"
            );
        }
    }
    for size in [8, 64] {
        let pixels = values("255", size * size * 4);
        let text = format!(
            "entity={OWN}\n\
            timeline=[{{tick=0,message={{type='clan_symbol',clan=1,version=1,width={size},height={size},pixels=[{pixels}]}}}}]\n\
            replies=[{{request={{type='symbol_upload',width={size},height={size},pixels=[{pixels}]}},messages=[]}}]"
        );
        assert!(WorldScript::parse(&text).is_ok(), "{size}");
    }
    for bytes in [0, 48, 49] {
        let text = format!(
            "entity={OWN}\nreplies=[{{request={{type='clan_create',name='{}'}},messages=[]}}]",
            "a".repeat(bytes)
        );
        assert_eq!(WorldScript::parse(&text).is_ok(), bytes <= 48);
    }
    let fixture = WorldScript::parse(
        r#"
entity=10
[[timeline]]
tick=0
message={type='social_result',action='clan_create',code='name_invalid',ids=[]}
[[timeline]]
tick=0
message={type='social_result',action='clan_create',code='ok',amount=0,ids=[]}
[[timeline]]
tick=0
message={type='ranking_page',ranking=1,page=0,pages=0,computed=0,entries=[]}
"#,
    )
    .unwrap();
    let mut port = open(fixture);
    for amount in [None, Some(0)] {
        assert!(
            matches!(port.poll(), Some(SessionEvent::WorldMessage(Reply::SocialResult { amount: value, .. })) if value == amount)
        );
    }
    assert!(matches!(
        port.poll(),
        Some(SessionEvent::WorldMessage(Reply::RankingPage { own: None, .. }))
    ));
    port.close(WORLD);
    assert!(port.send_m11(M11::ClanLeave {}).is_err());
}

#[path = "m11/letters_ui.rs"]
mod letters_ui;
#[path = "m11/social_ui.rs"]
mod social_ui;
