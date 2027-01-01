//! T-MSG-15, client-local transport and script fixture coverage.

use cs_client::session::messages::*;

use super::{OWN, RecordedMessage, SessionEvent, SessionPort, WORLD, WorldScript, select, stub, world_event};

fn verify(script: WorldScript, requests: &[ClientMessage], timeline: &[ServerMessage]) {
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

    port.advance(2.0 / 30.0);
    for expected in timeline {
        assert_eq!(port.poll(), world_event(expected.clone()));
    }
    for request in requests {
        port.send_world(request.clone()).unwrap();
    }
    assert_eq!(port.poll(), None);
    let recorded: Vec<_> = requests
        .iter()
        .map(|message| RecordedMessage {
            tick: 2,
            message: message.clone(),
        })
        .collect();
    assert_eq!(port.world_recording().messages(), recorded);
    port.advance(3.0 / 30.0);
    for _ in requests {
        assert_eq!(
            port.poll(),
            world_event(ServerMessage::ClassChanged { id: 10, class: 9 })
        );
    }
    assert_eq!(port.poll(), None);
}

#[test]
fn t_msg_15_skill_catalogue_round_trips_through_both_stub_entry_points() {
    let requests = [
        (
            "type='skill_cast',seq=1,skill=30,target=11,point=[1,2,3],power=100,status=77,familiar=true",
            ClientMessage::SkillCast {
                seq: 1,
                skill: 30,
                target: Some(11),
                point: Some([1.0, 2.0, 3.0]),
                power: Some(100),
                status: Some(77),
                familiar: Some(true),
            },
        ),
        (
            "type='skill_cast',seq=2,skill=30",
            ClientMessage::SkillCast {
                seq: 2,
                skill: 30,
                target: None,
                point: None,
                power: None,
                status: None,
                familiar: None,
            },
        ),
        ("type='skill_cancel'", ClientMessage::SkillCancel),
        (
            "type='projectile_hit',cast=40,target=11,point=[1,2,3]",
            ClientMessage::ProjectileHit {
                cast: 40,
                target: Some(11),
                point: [1.0, 2.0, 3.0],
                projectile: 0,
            },
        ),
        (
            "type='projectile_hit',cast=40,target=11,point=[1,2,3],projectile=2",
            ClientMessage::ProjectileHit {
                cast: 40,
                target: Some(11),
                point: [1.0, 2.0, 3.0],
                projectile: 2,
            },
        ),
        (
            "type='projectile_hit',cast=40,point=[-1000000,0,1000000]",
            ClientMessage::ProjectileHit {
                cast: 40,
                target: None,
                point: [-1_000_000.0, 0.0, 1_000_000.0],
                projectile: 0,
            },
        ),
        (
            "type='status_cancel',instance=77",
            ClientMessage::StatusCancel { instance: 77 },
        ),
        (
            "type='skill_point_spend',page=15,points=100",
            ClientMessage::SkillPointSpend {
                page: 15,
                points: 100,
            },
        ),
        (
            "type='skill_reset',npc=60,query=true,price=0",
            ClientMessage::SkillReset {
                npc: 60,
                query: true,
                price: 0,
            },
        ),
        (
            "type='skill_reset',npc=60,query=false,price='18446744073709551615'",
            ClientMessage::SkillReset {
                npc: 60,
                query: false,
                price: u64::MAX,
            },
        ),
        (
            "type='class_change_query',npc=60",
            ClientMessage::ClassChangeQuery { npc: 60 },
        ),
        (
            "type='class_change',npc=60,class=9",
            ClientMessage::ClassChange { npc: 60, class: 9 },
        ),
        (
            "type='item_use',seq=3,at={area=1,index=2},serial=5,status=77",
            ClientMessage::ItemUse {
                seq: 3,
                at: Pos { area: 1, index: 2 },
                serial: 5,
                target: None,
                point: None,
                status: Some(77),
            },
        ),
    ];

    let status = "instance=77,status=2,beneficial=true,cancellable=true";
    let mut messages = vec![
        ("type='skill_cast_start',caster=10,cast=40,skill=30,target=11,point=[1,2,3],cast_time=0.05,seq=1".into(),
         ServerMessage::SkillCastStart { caster: 10, cast: 40, skill: 30, target: Some(11), point: Some([1.0, 2.0, 3.0]), cast_time: 0.05, seq: Some(1) }),
        ("type='skill_cast_start',caster=11,cast=41,skill=30,cast_time=60".into(),
         ServerMessage::SkillCastStart { caster: 11, cast: 41, skill: 30, target: None, point: None, cast_time: 60.0, seq: None }),
        ("type='skill_fire',caster=10,cast=40,skill=30,target=11,point=[1,2,3],item=20,landing=42,seq=1,cooldown=86400".into(),
         ServerMessage::SkillFire { caster: 10, cast: 40, skill: 30, target: Some(11), point: Some([1.0, 2.0, 3.0]), item: Some(20), landing: 42.0, seq: Some(1), cooldown: Some(86_400.0) }),
        ("type='skill_fire',caster=11,cast=41,skill=30,landing=0".into(),
         ServerMessage::SkillFire { caster: 11, cast: 41, skill: 30, target: None, point: None, item: None, landing: 0.0, seq: None, cooldown: None }),
        ("type='skill_effect',cast=40,skill=30,caster=10,point=[1,2,3],blocked=false,entries=[{target=11,result='critical',hp=-51,mp=-2,hp_pct=45}]".into(),
         ServerMessage::SkillEffect { cast: 40, skill: 30, caster: Some(10), point: Some([1.0, 2.0, 3.0]), blocked: false, projectile: None, entries: vec![SkillHit { target: 11, result: SkillHitResult::Critical, hp: -51, mp: -2, hp_pct: 45 }] }),
        ("type='skill_effect',cast=42,skill=30,blocked=true,entries=[]".into(),
         ServerMessage::SkillEffect { cast: 42, skill: 30, caster: None, point: None, blocked: true, projectile: None, entries: vec![] }),
        ("type='skill_effect',cast=43,skill=30,blocked=true,projectile=2,entries=[]".into(),
         ServerMessage::SkillEffect { cast: 43, skill: 30, caster: None, point: None, blocked: true, projectile: Some(2), entries: vec![] }),
        ("type='skill_failed',seq=2,cast=41,skill=30,code='too_far',detail={text='skills.messages.too_far',args=['a']}".into(),
         ServerMessage::SkillFailed { seq: Some(2), cast: Some(41), skill: 30, code: SkillCode::TooFar,
             detail: Some(ItemDetail { text: "skills.messages.too_far".parse().unwrap(), args: vec!["a".into()] }), caster: None }),
        ("type='skill_failed',skill=30,code='no_item'".into(),
         ServerMessage::SkillFailed { seq: None, cast: None, skill: 30, code: SkillCode::NoItem, detail: None, caster: None }),
        ("type='skill_interrupted',caster=11,cast=41,reason='target_lost'".into(),
         ServerMessage::SkillInterrupted { caster: 11, cast: 41, reason: SkillInterruptedReason::TargetLost }),
        ("type='cooldowns',full=true,entries=[{key='group',id=8,remaining=3.5,total=5}]".into(),
         ServerMessage::Cooldowns { full: true, entries: vec![CooldownEntry { key: CooldownKey::Group, id: 8, remaining: 3.5, total: 5.0 }] }),
        (format!("type='status_update',full=true,set=[{{{status},skill=30,item=20,form=99,remaining=40,total=45,extended=true}}],removed=[78]"),
         ServerMessage::StatusUpdate { full: true, set: vec![StatusEntry { instance: 77, status: 2, skill: Some(30), item: Some(20), beneficial: true, remaining: Some(40.0), total: Some(45.0), cancellable: true, form: Some(99), extended: true }], removed: vec![78] }),
        (format!("type='status_update',full=false,set=[{{{status},extended=false}}],removed=[]"),
         ServerMessage::StatusUpdate { full: false, set: vec![StatusEntry { instance: 77, status: 2, skill: None, item: None, beneficial: true, remaining: None, total: None, cancellable: true, form: None, extended: false }], removed: vec![] }),
        ("type='entity_statuses',id=11,statuses=[{status=2,skill=30},{status=4}]".into(),
         ServerMessage::EntityStatuses { id: 11, statuses: vec![EntityStatus { status: 2, skill: Some(30) }, EntityStatus { status: 4, skill: None }] }),
        ("type='skill_points',reason='spend',free=24,pages=[{page=15,points=28}]".into(),
         ServerMessage::SkillPoints { reason: SkillPointsReason::Spend, free: 24, pages: vec![SkillPagePoints { page: 15, points: 28 }] }),
        ("type='skill_reset_result',query=false,code='price_changed',price='18446744073709551615',free=24".into(),
         ServerMessage::SkillResetResult { query: false, code: SkillResetCode::PriceChanged, price: u64::MAX, free: 24 }),
        ("type='class_change_offer',npc=60,code='offer',classes=[9,10]".into(),
         ServerMessage::ClassChangeOffer { npc: 60, code: ClassChangeOfferCode::Offer, classes: vec![9, 10] }),
        ("type='class_change_result',code='ok',class=9".into(),
         ServerMessage::ClassChangeResult { code: ClassChangeResultCode::Ok, class: 9 }),
        ("type='class_changed',id=10,class=9".into(), ServerMessage::ClassChanged { id: 10, class: 9 }),
    ];
    list_edges(&mut messages);

    let mut toml = String::from("entity=10\n");
    let mut builder = WorldScript::new(OWN);
    for (fields, message) in &messages {
        toml += &format!("[[timeline]]\ntick=2\nmessage={{{fields}}}\n");
        builder = builder.at(2, message.clone());
    }
    for (fields, request) in &requests {
        toml += &format!(
            "[[replies]]\nrequest={{{fields}}}\nmessages=[{{tick=1,message={{type='class_changed',id=10,class=9}}}}]\n"
        );
        builder = builder.on_send(
            request.clone(),
            [(1, ServerMessage::ClassChanged { id: 10, class: 9 })],
        );
    }
    let requests: Vec<_> = requests.into_iter().map(|(_, request)| request).collect();
    let server: Vec<_> = messages.into_iter().map(|(_, message)| message).collect();
    verify(builder, &requests, &server);
    verify(WorldScript::parse(&toml).unwrap(), &requests, &server);
}

fn repeated(row: &str, count: usize) -> String {
    std::iter::repeat_n(row, count).collect::<Vec<_>>().join(",")
}

fn list_edges(messages: &mut Vec<(String, ServerMessage)>) {
    for full in [false, true] {
        let large = if full { 256 } else { 0 };
        let small = if full { 64 } else { 0 };
        let pages = if full { 15 } else { 0 };
        let classes = if full { 8 } else { 0 };
        let hit = SkillHit {
            target: 11,
            result: SkillHitResult::Hit,
            hp: 0,
            mp: 0,
            hp_pct: 100,
        };
        messages.push((
            format!(
                "type='skill_effect',cast=40,skill=30,blocked=false,entries=[{}]",
                repeated("{target=11,result='hit',hp=0,mp=0,hp_pct=100}", large)
            ),
            ServerMessage::SkillEffect {
                cast: 40,
                skill: 30,
                caster: None,
                point: None,
                blocked: false,
                projectile: None,
                entries: vec![hit; large],
            },
        ));
        let timer = CooldownEntry {
            key: CooldownKey::Skill,
            id: 30,
            remaining: 0.0,
            total: 0.0,
        };
        messages.push((
            format!(
                "type='cooldowns',full={full},entries=[{}]",
                repeated("{key='skill',id=30,remaining=0,total=0}", large)
            ),
            ServerMessage::Cooldowns {
                full,
                entries: vec![timer; large],
            },
        ));
        let status = StatusEntry {
            instance: 77,
            status: 2,
            skill: None,
            item: None,
            beneficial: true,
            remaining: None,
            total: None,
            cancellable: true,
            form: None,
            extended: false,
        };
        messages.push((
            format!(
                "type='status_update',full={full},set=[{}],removed=[{}]",
                repeated(
                    "{instance=77,status=2,beneficial=true,cancellable=true,extended=false}",
                    small
                ),
                repeated("78", small)
            ),
            ServerMessage::StatusUpdate {
                full,
                set: vec![status; small],
                removed: vec![78; small],
            },
        ));
        messages.push((
            format!(
                "type='entity_statuses',id=11,statuses=[{}]",
                repeated("{status=2}", small)
            ),
            ServerMessage::EntityStatuses {
                id: 11,
                statuses: vec![
                    EntityStatus {
                        status: 2,
                        skill: None
                    };
                    small
                ],
            },
        ));
        messages.push((
            format!(
                "type='skill_points',reason='enter',free=0,pages=[{}]",
                repeated("{page=1,points=0}", pages)
            ),
            ServerMessage::SkillPoints {
                reason: SkillPointsReason::Enter,
                free: 0,
                pages: vec![SkillPagePoints { page: 1, points: 0 }; pages],
            },
        ));
        messages.push((
            format!(
                "type='class_change_offer',npc=60,code='offer',classes=[{}]",
                repeated("9", classes)
            ),
            ServerMessage::ClassChangeOffer {
                npc: 60,
                code: ClassChangeOfferCode::Offer,
                classes: vec![9; classes],
            },
        ));
    }
}

#[test]
fn t_msg_15_skill_toml_rejects_invalid_direction_fields_and_wire_bounds() {
    for (request, expected) in [
        ("type='skill_fire'", "unknown variant"),
        ("type='skill_cancel',cast=2", "unknown field"),
        ("type='skill_point_spend',page=0,points=1", "page"),
        ("type='skill_point_spend',page=16,points=1", "page"),
        ("type='skill_point_spend',page=1,points=0", "points"),
        ("type='skill_point_spend',page=1,points=101", "points"),
        ("type='skill_cast',seq=1,skill=2,point=[1,0,nan]", "point"),
        ("type='skill_cast',seq=1,skill=2,power=101", "power"),
        ("type='projectile_hit',cast=2,point=[1000001,0,0]", "point"),
        ("type='skill_reset',npc=1,query=true,price=1", "price"),
    ] {
        let fixture = format!("entity=10\nreplies=[{{request={{{request}}},messages=[]}}]");
        assert!(
            WorldScript::parse(&fixture)
                .unwrap_err()
                .to_string()
                .contains(expected),
            "{request}"
        );
    }
    for (message, expected) in [
        ("type='skill_cast',seq=1,skill=2".into(), "unknown variant"),
        ("type='skill_cast_start',caster=1,cast=2,skill=3,cast_time=0.01".into(), "cast_time"),
        ("type='skill_fire',caster=1,cast=2,skill=3,landing=inf".into(), "landing"),
        ("type='skill_fire',caster=1,cast=2,skill=3,landing=0,cooldown=86401".into(), "cooldown"),
        ("type='skill_effect',cast=2,skill=3,blocked=false,entries=[{target=11,result='hit',hp=1,mp=2,hp_pct=101}]".into(), "hp_pct"),
        (format!("type='status_update',full=true,set=[],removed=[{}]", repeated("1", 65)), "removed length"),
        (format!("type='class_change_offer',npc=1,code='offer',classes=[{}]", repeated("1", 9)), "classes length"),
    ] {
        let fixture = format!("entity=10\ntimeline=[{{tick=2,message={{{message}}}}}]");
        assert!(WorldScript::parse(&fixture).unwrap_err().to_string().contains(expected), "{message}");
    }
}
