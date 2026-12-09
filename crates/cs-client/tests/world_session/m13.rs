//! GST-197 round trips for the M13 catalogues through the builder and TOML.

use std::fmt::Write;

use cs_client::{
    front::messages::{CharacterSummary, EquippedItem},
    session::{
        m13::{ClientMessage as C, *},
        messages::{
            ChatChannel, ClientMessage as W, CompanionRole, ItemCode, ItemDetail, ItemInst, ItemProp, Pos,
            ServerMessage as S, ShopEntry, ShopGrant, StatValue,
        },
        stub::{RecordedRequest, WorldRequest},
    },
};

use super::{OWN, SessionEvent, SessionPort, WORLD, WorldScript, select, stub, world_event};

const BAG: Pos = Pos { area: 2, index: 3 };
const SERIAL: u64 = u64::MAX;

type Push<'a> = (&'a str, S);
type Exchange<'a> = (&'a str, WorldRequest, Vec<Push<'a>>);

fn exchange(timeline: &[Push<'_>], exchanges: &[Exchange<'_>]) {
    let mut builder = WorldScript::new(OWN);
    let mut fixture = format!("entity={OWN}\n");
    for (fields, message) in timeline {
        builder = builder.at(1, message.clone());
        writeln!(fixture, "[[timeline]]\ntick=1\nmessage={{{fields}}}").unwrap();
    }
    for (fields, request, replies) in exchanges {
        builder = builder.on_send(
            request.clone(),
            replies.iter().map(|(_, message)| (1, message.clone())),
        );
        writeln!(fixture, "[[replies]]\nrequest={{{fields}}}").unwrap();
        if replies.is_empty() {
            fixture.push_str("messages=[]\n");
        }
        for (fields, _) in replies {
            writeln!(fixture, "[[replies.messages]]\ntick=1\nmessage={{{fields}}}").unwrap();
        }
    }

    for script in [builder, WorldScript::parse(&fixture).unwrap()] {
        let mut port = stub(script, "");
        assert!(port.send_m13(C::MallClose).is_err());
        port.connect(WORLD, "fixture", 1).unwrap();
        assert_eq!(port.poll(), Some(SessionEvent::Connected(WORLD)));
        select(&mut port);
        assert!(matches!(
            port.poll(),
            Some(SessionEvent::WorldMessage(S::EnterWorld { .. }))
        ));
        port.advance(1.0 / 30.0);
        for (_, message) in timeline {
            assert_eq!(port.poll(), world_event(message.clone()));
        }
        assert_eq!(port.poll(), None);

        let mut expected = Vec::new();
        for (index, (_, request, replies)) in exchanges.iter().enumerate() {
            let tick = 2 + u32::try_from(index).unwrap() * 2;
            port.advance(f64::from(tick) / 30.0);
            match request {
                WorldRequest::World(message) => port.send_world(message.clone()).unwrap(),
                WorldRequest::M13(message) => port.send_m13(message.clone()).unwrap(),
                _ => unreachable!("only world and M13 requests are used in this fixture"),
            }
            assert_eq!(port.poll(), None);
            port.advance(f64::from(tick + 1) / 30.0);
            for (_, message) in replies {
                assert_eq!(port.poll(), world_event(message.clone()));
            }
            assert_eq!(port.poll(), None);
            expected.push(RecordedRequest {
                tick,
                request: request.clone(),
            });
        }
        assert_eq!(port.world_recording().requests(), expected);
    }
}

fn ok(seq: u16) -> (String, S) {
    (
        format!("type='item_result',seq={seq},code='ok'"),
        S::ItemResult {
            seq,
            code: ItemCode::Ok,
            detail: None,
        },
    )
}

// Transport coverage for T-FAM-02 through T-FAM-10.
#[test]
fn m13_familiars_exchange() {
    exchange(
        &[
            (
                "type='familiar_records',full=true,records=[{serial='18446744073709551615',kind=4,name='Pip',level=2,progress=750,satiety=8000}],removed=['18446744073709551614']",
                S::FamiliarRecords {
                    full: true,
                    records: vec![FamiliarRecord {
                        serial: SERIAL,
                        kind: 4,
                        name: "Pip".into(),
                        level: 2,
                        progress: 750,
                        satiety: 8000,
                    }],
                    removed: vec![SERIAL - 1],
                },
            ),
            (
                "type='companion_info',id=31,role='familiar',kind=4,serial='18446744073709551615',name='Pip',level=2,stance='assist',stances=['assist','hide'],hp=20,hp_max=22,mp=4,mp_max=7,satiety=8000,progress=750,attack=5,defence=6,resists=[7,8],expires=60,replaced=true",
                S::CompanionInfo {
                    id: 31,
                    role: CompanionRole::Familiar,
                    kind: 4,
                    serial: Some(SERIAL),
                    name: "Pip".into(),
                    level: 2,
                    stance: Stance::Assist,
                    stances: vec![Stance::Assist, Stance::Hide],
                    hp: 20,
                    hp_max: 22,
                    mp: 4,
                    mp_max: 7,
                    satiety: Some(8000),
                    progress: Some(750),
                    attack: 5,
                    defence: 6,
                    resists: vec![7, 8],
                    expires: Some(60),
                    replaced: true,
                },
            ),
            (
                "type='familiar_progress',id=31,level=2,progress=745,change=-5,levelled=false,attack=5,defence=6,resists=[7,8]",
                S::FamiliarProgress {
                    id: 31,
                    level: 2,
                    progress: 745,
                    change: -5,
                    levelled: false,
                    attack: 5,
                    defence: 6,
                    resists: vec![7, 8],
                },
            ),
        ],
        &[
            (
                "type='companion_command',seq=1,companion=31,command='stance',stance='hide'",
                C::CompanionCommand {
                    seq: 1,
                    companion: 31,
                    command: CompanionCommand::Stance,
                    stance: Some(Stance::Hide),
                    target: None,
                    status: None,
                }
                .into(),
                vec![
                    (
                        "type='companion_stance_changed',id=31,stance='hide',reason='owner'",
                        S::CompanionStanceChanged {
                            id: 31,
                            stance: Stance::Hide,
                            reason: CompanionStanceReason::Owner,
                        },
                    ),
                    (
                        "type='companion_target',id=31",
                        S::CompanionTarget { id: 31, target: None },
                    ),
                    (
                        "type='companion_command_result',seq=1,companion=31,command='stance',code='ok',stance='hide'",
                        S::CompanionCommandResult {
                            seq: 1,
                            companion: Some(31),
                            command: CompanionCommand::Stance,
                            code: CompanionCode::Ok,
                            stance: Some(Stance::Hide),
                            detail: None,
                        },
                    ),
                ],
            ),
            (
                "type='familiar_feed',seq=2,at={area=2,index=3},serial='18446744073709551615'",
                C::FamiliarFeed {
                    seq: 2,
                    at: BAG,
                    serial: SERIAL,
                }
                .into(),
                vec![
                    (
                        "type='companion_vitals',id=31,hp=20,hp_max=22,mp=4,mp_max=7,satiety=8250",
                        S::CompanionVitals {
                            id: 31,
                            hp: 20,
                            hp_max: 22,
                            mp: 4,
                            mp_max: 7,
                            satiety: Some(8250),
                        },
                    ),
                    (
                        "type='familiar_feed_result',seq=2,code='ok',gain=250,satiety=8250",
                        S::FamiliarFeedResult {
                            seq: 2,
                            code: ItemCode::Ok,
                            gain: 250,
                            satiety: 8250,
                            detail: None,
                        },
                    ),
                ],
            ),
            (
                "type='familiar_speak',message=19",
                C::FamiliarSpeak { message: 19 }.into(),
                vec![(
                    "type='companion_speech',id=31,message=19,owner='Finch'",
                    S::CompanionSpeech {
                        id: 31,
                        message: 19,
                        owner: "Finch".into(),
                    },
                )],
            ),
            (
                "type='familiar_loot_filter',stackable=true,min_value='18446744073709551615',enabled=false",
                C::FamiliarLootFilter {
                    stackable: true,
                    min_value: SERIAL,
                    enabled: false,
                }
                .into(),
                vec![],
            ),
            (
                "type='companion_command',seq=3,companion=31,command='dismiss'",
                C::CompanionCommand {
                    seq: 3,
                    companion: 31,
                    command: CompanionCommand::Dismiss,
                    stance: None,
                    target: None,
                    status: None,
                }
                .into(),
                vec![
                    (
                        "type='companion_gone',id=31,serial='18446744073709551615',reason='dismissed'",
                        S::CompanionGone {
                            id: 31,
                            serial: Some(SERIAL),
                            reason: CompanionGoneReason::Dismissed,
                        },
                    ),
                    (
                        "type='companion_command_result',seq=3,command='dismiss',code='ok'",
                        S::CompanionCommandResult {
                            seq: 3,
                            companion: None,
                            command: CompanionCommand::Dismiss,
                            code: CompanionCode::Ok,
                            stance: None,
                            detail: None,
                        },
                    ),
                ],
            ),
        ],
    );
}

// Transport coverage for T-MCH-03, T-MCH-05 and T-MCH-06.
#[test]
fn m13_stall_exchange() {
    let (open_fields, open_ok) = ok(1);
    let (add_fields, add_ok) = ok(2);
    let (remove_fields, remove_ok) = ok(3);
    let (start_fields, start_ok) = ok(4);
    let (browse_fields, browse_ok) = ok(5);
    let (buy_fields, buy_ok) = ok(6);
    exchange(
        &[],
        &[
            (
                "type='stall_open',seq=1",
                C::StallOpen { seq: 1 }.into(),
                vec![
                    (
                        "type='stall_places',state='setting_up',places=[]",
                        S::StallPlaces {
                            state: StallState::SettingUp,
                            places: vec![],
                        },
                    ),
                    (&open_fields, open_ok),
                ],
            ),
            (
                "type='stall_add',seq=2,place=31,at={area=2,index=3},serial='18446744073709551615',count=4,price=50",
                C::StallAdd {
                    seq: 2,
                    place: 31,
                    at: BAG,
                    serial: SERIAL,
                    count: 4,
                    price: 50,
                }
                .into(),
                vec![
                    (
                        "type='stall_places',state='setting_up',places=[{place=31,at={area=2,index=3},serial='18446744073709551615',count=4,price=50}]",
                        S::StallPlaces {
                            state: StallState::SettingUp,
                            places: vec![StallOwnPlace {
                                place: 31,
                                at: BAG,
                                serial: SERIAL,
                                count: 4,
                                price: 50,
                            }],
                        },
                    ),
                    (&add_fields, add_ok),
                ],
            ),
            (
                "type='stall_remove',seq=3,place=0",
                C::StallRemove { seq: 3, place: 0 }.into(),
                vec![(&remove_fields, remove_ok)],
            ),
            (
                "type='stall_start',seq=4,title='Harbor wares'",
                C::StallStart {
                    seq: 4,
                    title: "Harbor wares".into(),
                }
                .into(),
                vec![
                    (
                        "type='stall_sign',owner=10,open=true,style=2,title='Harbor wares',board=[9,0]",
                        S::StallSign {
                            owner: OWN,
                            open: true,
                            style: 2,
                            title: "Harbor wares".into(),
                            board: vec![9, 0],
                        },
                    ),
                    (&start_fields, start_ok),
                ],
            ),
            (
                "type='chat_send',channel='stall',text='Fresh wares'",
                W::ChatSend {
                    channel: ChatChannel::Stall,
                    to: None,
                    text: "Fresh wares".into(),
                }
                .into(),
                vec![],
            ),
            ("type='stall_close'", C::StallClose.into(), vec![]),
            (
                "type='stall_browse',seq=5,owner=11",
                C::StallBrowse { seq: 5, owner: 11 }.into(),
                vec![
                    (
                        "type='stall_contents',owner=11,open=true,code='ok',title='Market',places=[{place=2,inst={serial=93,item=9,count=4,durability=12,state=3,expires=88,props=[{id=1,value=-2}]},price=50}]",
                        S::StallContents {
                            owner: 11,
                            open: true,
                            code: ItemCode::Ok,
                            title: "Market".into(),
                            places: vec![StallPlace {
                                place: 2,
                                inst: ItemInst {
                                    serial: 93,
                                    item: 9,
                                    count: 4,
                                    durability: 12,
                                    state: 3,
                                    expires: Some(88),
                                    props: vec![ItemProp { id: 1, value: -2 }],
                                },
                                price: 50,
                            }],
                        },
                    ),
                    (&browse_fields, browse_ok),
                ],
            ),
            (
                "type='stall_buy',seq=6,owner=11,place=2,serial=93,count=2,price=50,to={area=2,index=3}",
                C::StallBuy {
                    seq: 6,
                    owner: 11,
                    place: 2,
                    serial: 93,
                    count: 2,
                    price: 50,
                    to: Some(BAG),
                }
                .into(),
                vec![(&buy_fields, buy_ok)],
            ),
            ("type='stall_leave'", C::StallLeave.into(), vec![]),
        ],
    );
    exchange(
        &[(
            "type='stall_sold',buyer='Finch',item=9,count=2,price=50,received=95",
            S::StallSold {
                buyer: "Finch".into(),
                item: 9,
                count: 2,
                price: 50,
                received: 95,
            },
        )],
        &[],
    );
}

// Transport coverage for T-MCH-07.
#[test]
fn m13_mall_exchange() {
    let (open_fields, open_ok) = ok(1);
    let (buy_fields, buy_ok) = ok(2);
    exchange(
        &[(
            "type='mall_closed',code='too_far',detail={text='test.mall.closed',args=['a']}",
            S::MallClosed {
                code: ItemCode::TooFar,
                detail: Some(ItemDetail {
                    text: "test.mall.closed".parse().unwrap(),
                    args: vec!["a".into()],
                }),
            },
        )],
        &[
            (
                "type='mall_request',seq=1",
                W::MallRequest { seq: 1 }.into(),
                vec![
                    (
                        "type='mall_open',balance='18446744073709551615',offers=[{offer=7,item=8,count=2,price=10,page=1,place=3,state=4,lifetime=30,left=1}]",
                        S::MallOpen {
                            balance: SERIAL,
                            offers: vec![MallOffer {
                                offer: 7,
                                item: 8,
                                count: 2,
                                price: 10,
                                page: 1,
                                place: 3,
                                state: 4,
                                lifetime: 30,
                                left: Some(1),
                            }],
                        },
                    ),
                    (&open_fields, open_ok),
                ],
            ),
            (
                "type='mall_buy',seq=2,offer=7,price=10",
                C::MallBuy {
                    seq: 2,
                    offer: 7,
                    price: 10,
                }
                .into(),
                vec![
                    (
                        "type='mall_balance',balance='18446744073709551605'",
                        S::MallBalance { balance: SERIAL - 10 },
                    ),
                    (&buy_fields, buy_ok),
                ],
            ),
            ("type='mall_close'", C::MallClose.into(), vec![]),
        ],
    );
}

// MCS-081, MAP-792.
#[test]
fn m13_npc_menu_respects_mall_visibility() {
    for mall_shown in [false, true] {
        let trigger = W::Emote { action: 15 };
        let script = WorldScript::new(OWN).on_send(
            trigger.clone(),
            [(
                1,
                S::NpcMenu {
                    npc: 11,
                    menu: 4,
                    mall_shown: Some(mall_shown),
                },
            )],
        );
        let (mut front, mut clock, _) = super::item_windows::merchants::start(script);
        front.send_world(trigger).unwrap();
        for _ in 0..3 {
            clock.run(&mut front);
        }
        let windows = &front.ui.windows;
        let menu = windows.window(windows.named_window("npc_menu").unwrap()).unwrap();
        assert!(menu.visible());
        for control in ["choose", "choice_label"] {
            let node = menu.tree.find([control]).unwrap();
            assert_eq!(menu.tree.is_visible(node), mall_shown, "{control}");
        }
    }
}

// GST-197 transport coverage for the shared messages used by rentals (T-MCH-08).
#[test]
fn m13_rental_menu_and_shop_exchange() {
    let (fields, result) = ok(1);
    exchange(
        &[(
            "type='npc_menu',npc=11,menu=3",
            S::NpcMenu {
                npc: 11,
                menu: 3,
                mall_shown: None,
            },
        )],
        &[
            (
                "type='npc_menu_choice',npc=11,menu=3,choice=0",
                W::NpcMenuChoice {
                    npc: 11,
                    menu: 3,
                    choice: 0,
                }
                .into(),
                vec![(
                    "type='npc_menu',npc=11,menu=4",
                    S::NpcMenu {
                        npc: 11,
                        menu: 4,
                        mall_shown: None,
                    },
                )],
            ),
            (
                "type='npc_menu_choice',npc=11,menu=4,choice=1",
                W::NpcMenuChoice {
                    npc: 11,
                    menu: 4,
                    choice: 1,
                }
                .into(),
                vec![(
                    "type='shop_open',npc=11,shop=5,currency=0,tax_percent=0,entries=[{item=8,page=0,place=0,price=9}],grant={state=2,lifetime=300},pages=1,page_size=1",
                    S::ShopOpen {
                        npc: 11,
                        shop: 5,
                        currency: 0,
                        tax_percent: 0,
                        entries: vec![ShopEntry {
                            item: 8,
                            page: 0,
                            place: 0,
                            price: 9,
                            stock: None,
                        }],
                        grant: Some(ShopGrant {
                            state: 2,
                            lifetime: 300,
                        }),
                        pages: 1,
                        page_size: 1,
                    },
                )],
            ),
            (
                "type='shop_buy',seq=1,npc=11,shop=5,item=8,count=1,price=9,page=0,place=0",
                W::ShopBuy {
                    seq: 1,
                    npc: 11,
                    shop: 5,
                    item: 8,
                    count: 1,
                    to: None,
                    price: 9,
                    page: 0,
                    place: 0,
                }
                .into(),
                vec![(&fields, result)],
            ),
        ],
    );
}

// Transport coverage for T-IXC-02 and T-IXC-03.
#[test]
fn m13_form_choice_exchange() {
    let (fields, result) = ok(1);
    exchange(
        &[
            (
                "type='form_choice_open',token=6,list=3,skill=7,rows=[1,2]",
                S::FormChoiceOpen {
                    token: 6,
                    list: 3,
                    skill: 7,
                    rows: vec![1, 2],
                },
            ),
            (
                "type='form_choice_close',token=5,reason='replaced'",
                S::FormChoiceClose {
                    token: 5,
                    reason: FormChoiceCloseReason::Replaced,
                },
            ),
        ],
        &[
            (
                "type='form_choose',seq=1,token=6,row=2",
                C::FormChoose {
                    seq: 1,
                    token: 6,
                    row: 2,
                }
                .into(),
                vec![(&fields, result)],
            ),
            (
                "type='form_choice_close',token=6,reason='closed'",
                C::FormChoiceClose {
                    token: 6,
                    reason: FormChoiceCloseReason::Closed,
                }
                .into(),
                vec![],
            ),
        ],
    );
}

// Transport coverage for T-IXC-08.
#[test]
fn m13_fortune_exchange() {
    let (draw_fields, draw_ok) = ok(1);
    let (accept_fields, accept_ok) = ok(2);
    exchange(
        &[
            (
                "type='fortune_close',token=3,reason='too_far'",
                S::FortuneClose {
                    token: 3,
                    reason: FortuneCloseReason::TooFar,
                },
            ),
            (
                "type='fortune_open',npc=11,token=4,cards=32",
                S::FortuneOpen {
                    npc: Some(11),
                    token: 4,
                    cards: 32,
                },
            ),
        ],
        &[
            (
                "type='fortune_draw',seq=1,token=4,pick=31",
                C::FortuneDraw {
                    seq: 1,
                    token: 4,
                    pick: 31,
                }
                .into(),
                vec![
                    (
                        "type='fortune_card',token=4,fortune=9",
                        S::FortuneCard { token: 4, fortune: 9 },
                    ),
                    (&draw_fields, draw_ok),
                ],
            ),
            (
                "type='fortune_accept',seq=2,token=4",
                C::FortuneAccept { seq: 2, token: 4 }.into(),
                vec![(&accept_fields, accept_ok)],
            ),
            (
                "type='fortune_close',token=4,reason='closed'",
                C::FortuneClose {
                    token: 4,
                    reason: FortuneCloseReason::Closed,
                }
                .into(),
                vec![],
            ),
        ],
    );
}

// Transport coverage for T-IXC-04 and T-IXC-05. A showcase arrives unprompted.
#[test]
fn m13_showcase_and_feature_exchange() {
    exchange(
        &[(
            "type='item_showcase',item=18,durability=9,delay=0.75,text={text='test.reveal',args=['a','b']}",
            S::ItemShowcase {
                item: 18,
                durability: Some(9),
                delay: 0.75,
                text: Some(ItemDetail {
                    text: "test.reveal".parse().unwrap(),
                    args: vec!["a".into(), "b".into()],
                }),
            },
        )],
        &[(
            "type='npc_menu_choice',npc=11,menu=3,choice=1",
            W::NpcMenuChoice {
                npc: 11,
                menu: 3,
                choice: 1,
            }
            .into(),
            vec![(
                "type='feature_open',window='preview',npc=11,arg=2",
                S::FeatureOpen {
                    window: FeatureWindow::Preview,
                    npc: Some(11),
                    arg: 2,
                },
            )],
        )],
    );
}

// Transport coverage for T-IXC-06 and T-IXC-07.
#[test]
fn m13_seal_exchange() {
    let summary_fields = "id='18446744073709551615',name='Finch',nation=1,race=2,class=3,level=4,zone=5,appearance=[6],equipment=[{slot=7,item=8}]";
    let summary = CharacterSummary {
        id: SERIAL,
        name: "Finch".into(),
        nation: 1,
        race: 2,
        class: 3,
        level: 4,
        zone: 5,
        appearance: vec![6],
        equipment: vec![EquippedItem { slot: 7, item: 8 }],
    };
    let candidates = format!(
        "type='seal_candidates',mode='seal',serial=12,slots=[{{slot=0,character={{{summary_fields}}},selectable=true}},{{slot=1,selectable=false}}]"
    );
    let info = format!(
        "type='seal_info',serial=13,character={{{summary_fields}}},stats=[{{id=1,value=-2}}],free_stat_points=51,free_skill_points=61,pages=[{{page=2,points=3}}],money='18446744073709551615',places=[{{pos={{area=2,index=3}},item=8,count=9,durability=10,state=11}}]"
    );
    let (list_fields, list_ok) = ok(1);
    let (seal_fields, seal_ok) = ok(2);
    let (info_fields, info_ok) = ok(3);
    let (release_fields, release_ok) = ok(4);
    exchange(
        &[(
            "type='feature_open',window='char_seal',arg=0",
            S::FeatureOpen {
                window: FeatureWindow::CharSeal,
                npc: None,
                arg: 0,
            },
        )],
        &[
            (
                "type='seal_list',seq=1,mode='seal',at={area=2,index=3},serial=12",
                C::SealList {
                    seq: 1,
                    mode: SealMode::Seal,
                    at: BAG,
                    serial: 12,
                }
                .into(),
                vec![
                    (
                        &candidates,
                        S::SealCandidates {
                            mode: SealMode::Seal,
                            serial: 12,
                            slots: vec![
                                SealCandidate {
                                    slot: 0,
                                    character: Some(summary.clone()),
                                    selectable: true,
                                },
                                SealCandidate {
                                    slot: 1,
                                    character: None,
                                    selectable: false,
                                },
                            ],
                        },
                    ),
                    (&list_fields, list_ok),
                ],
            ),
            (
                "type='seal_character',seq=2,at={area=2,index=3},serial=12,character='18446744073709551615',name='Finch',code='fixture'",
                C::SealCharacter {
                    seq: 2,
                    at: BAG,
                    serial: 12,
                    character: SERIAL,
                    name: "Finch".into(),
                    code: "fixture".into(),
                }
                .into(),
                vec![
                    (
                        "type='seal_records',full=false,records=[{serial=13,name='Finch',nation=1,race=2,class=3,level=4,progress=9876}],removed=[]",
                        S::SealRecords {
                            full: false,
                            records: vec![SealRecord {
                                serial: 13,
                                name: "Finch".into(),
                                nation: 1,
                                race: 2,
                                class: 3,
                                level: 4,
                                progress: 9876,
                            }],
                            removed: vec![],
                        },
                    ),
                    (&seal_fields, seal_ok),
                ],
            ),
            (
                "type='seal_info_request',seq=3,serial=13",
                W::SealInfoRequest { seq: 3, serial: 13 }.into(),
                vec![
                    (
                        &info,
                        S::SealInfo {
                            serial: 13,
                            character: summary,
                            stats: vec![StatValue { id: 1, value: -2 }],
                            free_stat_points: 51,
                            free_skill_points: 61,
                            pages: vec![SealSkillPage { page: 2, points: 3 }],
                            money: SERIAL,
                            places: vec![SealPlace {
                                pos: BAG,
                                item: 8,
                                count: 9,
                                durability: 10,
                                state: 11,
                            }],
                        },
                    ),
                    (&info_fields, info_ok),
                ],
            ),
            (
                "type='unseal_character',seq=4,at={area=2,index=3},serial=13,slot=15",
                C::UnsealCharacter {
                    seq: 4,
                    at: BAG,
                    serial: 13,
                    slot: 15,
                }
                .into(),
                vec![
                    (
                        "type='seal_records',full=false,records=[],removed=[13]",
                        S::SealRecords {
                            full: false,
                            records: vec![],
                            removed: vec![13],
                        },
                    ),
                    (&release_fields, release_ok),
                ],
            ),
        ],
    );
}

// Transport coverage for T-BLC-01 through T-BLC-03.
#[test]
fn m13_sale_board_exchange() {
    let (query_fields, query_ok) = ok(1);
    let (register_fields, register_ok) = ok(2);
    let (trade_fields, trade_ok) = ok(3);
    let (remove_fields, remove_ok) = ok(4);
    exchange(
        &[],
        &[
            (
                "type='sale_board_query',seq=1,kind='sell',page=0,open=true",
                C::SaleBoardQuery {
                    seq: 1,
                    kind: SaleKind::Sell,
                    page: 0,
                    open: true,
                }
                .into(),
                vec![
                    (
                        "type='sale_board_list',kind='sell',page=0,pages=1,total=1,posts=[{post=7,owner='18446744073709551615',name='Finch',title='Gear',memo='Good condition',price=60}],open=true,npc=11",
                        S::SaleBoardList {
                            kind: SaleKind::Sell,
                            page: 0,
                            pages: 1,
                            total: 1,
                            posts: vec![SalePost {
                                post: 7,
                                owner: SERIAL,
                                name: "Finch".into(),
                                title: "Gear".into(),
                                memo: "Good condition".into(),
                                price: 60,
                            }],
                            open: true,
                            npc: Some(11),
                        },
                    ),
                    (&query_fields, query_ok),
                ],
            ),
            (
                "type='sale_board_register',seq=2,kind='buy',title='Supplies',memo='A box',price=20",
                C::SaleBoardRegister {
                    seq: 2,
                    kind: SaleKind::Buy,
                    title: "Supplies".into(),
                    memo: "A box".into(),
                    price: 20,
                }
                .into(),
                vec![(&register_fields, register_ok)],
            ),
            (
                "type='sale_board_trade',seq=3,kind='sell',post=7,fee=3",
                C::SaleBoardTrade {
                    seq: 3,
                    kind: SaleKind::Sell,
                    post: 7,
                    fee: 3,
                }
                .into(),
                vec![(&trade_fields, trade_ok)],
            ),
            (
                "type='sale_board_remove',seq=4,kind='buy',post=8",
                C::SaleBoardRemove {
                    seq: 4,
                    kind: SaleKind::Buy,
                    post: 8,
                }
                .into(),
                vec![(&remove_fields, remove_ok)],
            ),
        ],
    );
}

// MSG-083, MSG-153 and MSG-163 fixture bounds.
#[test]
fn m13_toml_reports_invalid_catalogue_fields() {
    for (request, expected) in [
        ("type='stall_remove',seq=1,place=32", "stall place"),
        (
            "type='stall_buy',seq=1,owner=11,place=0,serial=1,count=0,price=1",
            "count and price",
        ),
        (
            "type='form_choice_close',token=1,reason='timeout'",
            "must be closed",
        ),
        ("type='fortune_close',token=1,reason='too_far'", "must be closed"),
        ("type='fortune_draw',seq=1,token=1,pick=32", "FortuneDraw.pick"),
        (
            "type='unseal_character',seq=1,at={area=2,index=3},serial=1,slot=16",
            "UnsealCharacter.slot",
        ),
        (
            "type='sale_board_query',seq=1,kind='buy',page=1,open=true",
            "page 0",
        ),
    ] {
        let fixture = format!("entity=10\n[[replies]]\nrequest={{{request}}}\nmessages=[]");
        assert!(
            WorldScript::parse(&fixture)
                .unwrap_err()
                .to_string()
                .contains(expected)
        );
    }
    for (message, expected) in [
        ("type='item_showcase',item=1,delay=nan", "ItemShowcase.delay"),
        (
            "type='sale_board_list',kind='sell',page=1,pages=1,total=0,posts=[],open=false",
            "below pages",
        ),
        ("type='fortune_open',token=1,cards=0", "FortuneOpen.cards"),
    ] {
        let fixture = format!("entity=10\n[[timeline]]\ntick=1\nmessage={{{message}}}");
        assert!(
            WorldScript::parse(&fixture)
                .unwrap_err()
                .to_string()
                .contains(expected)
        );
    }
}

// Registration coverage for T-FAM-01, T-MCH-01, T-IXC-01 and T-BLC-01.
#[test]
fn t_ixc_01_m13_hud_registers_hidden_windows_and_diagnoses_controls() {
    use cs_formats::layout::{self, LayoutNode, NodeKind, registry};
    use cs_profile::ProfileSource;

    fn node(id: &str, kind: NodeKind, children: Vec<LayoutNode>) -> LayoutNode {
        LayoutNode {
            id: id.into(),
            kind,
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

    fn button(id: &str) -> LayoutNode {
        node(
            id,
            NodeKind::Button {
                mode: Default::default(),
                hit: None,
            },
            vec![],
        )
    }

    fn area(id: &str) -> LayoutNode {
        node(
            id,
            NodeKind::Area {
                area_kind: layout::AreaKind::Name("fixture".into()),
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
            "name='m13-fixture'\nversion='1.0.0'\nprofile_api='1.18'\n[parts]\nvalues=['hud','effects','boards','boards_ui','stalls_ui','item_extras_ui']",
        )
        .with("profile/boards.toml", "[sale_board]\npage_rows=2")
        .with(
            "profile/ui/boards.toml",
            "[blc.board]\nrows=2\ncolumns=[{content='name',first=0},{content='title',first=100},{content='price',first=104}]",
        )
        .with(
            "profile/ui/stalls.toml",
            r#"
[mch.stall]
styles = [{style=0, board=''}, {style=1}, {style=2, board='fixture_stall_board', board_cells=2}]

[mch.cells.fixture_stall_board]
board = ['cell_0', 'cell_1']
"#,
        )
        .with(
            "profile/ui/item_extras.toml",
            r#"
[ixc.cells.preview]
entries = ['preview_entry', 'preview_missing']
entry_names = ['preview_name']

[ixc.cells.char_seal_items]
copy = ['seal_copy']
copy_counts = ['seal_count']

[ixc.cells.char_seal_info]
places = [{control='seal_place', pos={area=2, index=3}}]
place_counts = [{control='seal_place_count', pos={area=2, index=3}}]
"#,
        );
    let mut windows: toml::Table =
        toml::from_str(std::str::from_utf8(&source.read(registry::ASSET_ID, 1024 * 1024).unwrap()).unwrap())
            .unwrap();
    let names = [
        "familiar",
        "familiar_state",
        "familiar_items",
        "familiar_skills",
        "familiar_bar",
        "familiar_vitals",
        "familiar_balloon",
        "familiar_service",
        "companion_commands",
        "stall_setup",
        "stall_buy",
        "stall_price",
        "stall_count",
        "stall_confirm",
        "fixture_stall_board",
        "mall",
        "form_choice",
        "preview",
        "preview_tabs",
        "showcase",
        "char_seal",
        "char_seal_items",
        "char_seal_info",
        "fortune",
        "sale_board",
        "sale_board_select",
        "sale_board_edit",
        "sale_board_memo",
    ];
    for name in names {
        let asset = format!("ui/m13/{name}.cslayout");
        windows.insert(
            name.into(),
            toml::Value::Table(toml::Table::from_iter([
                ("layout".into(), toml::Value::String(asset.clone())),
                (
                    "template".into(),
                    toml::Value::Boolean(name == "familiar_balloon"),
                ),
            ])),
        );
        let children = match name {
            "familiar" => vec![
                button("BTN_STATE"),
                label("btn_items"),
                group("other", vec![button("btn_close")]),
            ],
            "familiar_items" => vec![
                group("GROUP_FEED_CONFIRM", vec![button("BTN_OK")]),
                area("AREA_BAG_0"),
                area("area_bag_2"),
            ],
            "familiar_balloon" => vec![label("TXT_TEXT")],
            "stall_setup" => vec![button("BTN_OK")],
            "fixture_stall_board" => vec![area("CELL_0")],
            "mall" => vec![label("TEXT_BALANCE")],
            "form_choice" => vec![button("BTN_CLOSE")],
            "preview" => vec![area("PREVIEW_ENTRY"), label("PREVIEW_NAME")],
            "showcase" => vec![label("STR_TEXT"), area("area_icon")],
            "char_seal" => vec![group("BASE_PICK", vec![button("BTN_SLOT_0")]), button("btn_ok")],
            "char_seal_items" => vec![area("SEAL_COPY"), label("SEAL_COUNT")],
            "char_seal_info" => vec![area("SEAL_PLACE"), label("SEAL_PLACE_COUNT")],
            "fortune" => vec![group("BASE_PICK", vec![button("BTN_CARD_31")])],
            "sale_board" => vec![label("TEXT_00"), label("text_101"), button("text_105")],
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

    let trigger = W::Emote { action: 15 };
    let script = WorldScript::new(OWN).on_send(
        trigger.clone(),
        [(
            1,
            S::FortuneOpen {
                npc: None,
                token: 1,
                cards: 32,
            },
        )],
    );
    let (mut front, mut clock, recording) = super::movement_session_from(script, &source, |_| {});

    front.send_world(trigger).unwrap();
    for _ in 0..3 {
        super::step_player(&mut front, &mut clock);
    }
    assert!(
        std::iter::from_fn(|| front.poll_world())
            .any(|message| { matches!(message, S::FortuneOpen { token: 1, .. }) })
    );
    let hud = front.hud().unwrap();
    for (window, path) in [
        ("familiar", "btn_state"),
        ("familiar", "btn_close"),
        ("familiar_items", "group_feed_confirm/btn_ok"),
        ("familiar_balloon", "txt_text"),
        ("stall_setup", "btn_ok"),
        ("fixture_stall_board", "cell_0"),
        ("mall", "text_balance"),
        ("form_choice", "btn_close"),
        ("preview", "preview_entry"),
        ("preview", "preview_name"),
        ("showcase", "str_text"),
        ("char_seal", "base_pick/btn_slot_0"),
        ("char_seal_items", "seal_copy"),
        ("char_seal_items", "seal_count"),
        ("char_seal_info", "seal_place"),
        ("char_seal_info", "seal_place_count"),
        ("fortune", "base_pick/btn_card_31"),
        ("sale_board", "text_00"),
        ("sale_board", "text_101"),
    ] {
        assert!(hud.m13_control(window, path).is_some(), "{window}/{path}");
    }
    let missing: Vec<_> = hud.missing_bindings().collect();
    for (asset, path) in [
        ("ui/m13/familiar.cslayout", "btn_items"),
        ("ui/m13/familiar_items.cslayout", "txt_count_0"),
        ("ui/m13/fixture_stall_board.cslayout", "cell_1"),
        ("ui/m13/preview.cslayout", "preview_missing"),
        ("ui/m13/char_seal.cslayout", "base_pick/btn_ok"),
        ("ui/m13/sale_board.cslayout", "text_105"),
        ("stall_advert", ""),
    ] {
        assert!(missing.contains(&(asset, path)), "{asset}/{path}");
    }
    assert!(!missing.contains(&("", "")));
    assert!(hud.m13_control("familiar_items", "area_bag_2").is_none());

    let board = front.ui.windows.named_window("sale_board").unwrap();
    front.resize_ui([1024, 768], front.ui.windows.scale());
    assert_eq!(front.ui.windows.named_window("sale_board"), Some(board));
    assert!(
        front
            .hud()
            .unwrap()
            .m13_control("sale_board", "text_101")
            .is_some()
    );
    for name in names {
        if matches!(name, "familiar_balloon" | "preview_tabs") {
            assert!(front.ui.windows.named_window(name).is_none());
        } else {
            let id = front.ui.windows.named_window(name).unwrap();
            assert!(!front.ui.windows.window(id).unwrap().visible(), "{name}");
        }
    }
    assert!(recording.requests().iter().any(|row| matches!(
        row.request,
        WorldRequest::M13(C::FortuneClose {
            token: 1,
            reason: FortuneCloseReason::Closed
        })
    )));
}
