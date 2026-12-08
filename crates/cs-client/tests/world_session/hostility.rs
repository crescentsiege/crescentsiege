use super::*;
use cs_client::{
    session::messages::{Standing, state_bits},
    world::pick::ZoneRules,
};
use cs_formats::{
    table::{NoResolver, RowInput, Table, TableBuilder},
    zone::{Area, AreaAction, AreaShape},
};
use cs_profile::engine::zone::HOSTILITY;

const MERCHANT: u32 = 50;
const CREATURE: u32 = 51;

fn npc(id: u32, kind: EntityKind, template_id: u32, x: f32, nation: u8) -> ServerMessage {
    let mut spawn = target_spawn(id, kind, x, 0.0, nation, 0);
    if let ServerMessage::EntitySpawn { template, .. } = &mut spawn {
        *template = template_id;
    }
    spawn
}

fn rules(zone: u16, hostility: Option<u8>) -> ServerMessage {
    ServerMessage::ZoneRules {
        zone,
        hostility,
        trade_other_nations: false,
        talk_other_nations: false,
        tax_percent: 7,
        flags: 1 << 16,
    }
}

fn load_table(content: &mut FrontContent, name: &str, rows: impl IntoIterator<Item = RowInput<()>>) {
    let engine = engine_tables().unwrap();
    let schema = engine.get(name).unwrap();
    let mut builder = TableBuilder::new(schema);
    for row in rows {
        assert!(builder.push_row(row));
    }
    let compiled = builder.finish(&NoResolver).unwrap();
    content.tables.insert(
        name.into(),
        Table::from_bytes_expecting(compiled.bytes(), schema).unwrap(),
    );
}

#[test]
fn t_war_02_q_967_right_press_opens_the_shared_merchant() {
    let shop = ServerMessage::ShopOpen {
        npc: MERCHANT,
        shop: 1,
        currency: 0,
        tax_percent: 0,
        entries: vec![],
        grant: None,
        pages: 1,
        page_size: 1,
    };
    let script = WorldScript::new(OWN)
        .at(0, npc(MERCHANT, EntityKind::Npc, 10, 0.2, 0))
        .at(0, npc(CREATURE, EntityKind::Monster, 7, 0.4, 0))
        .on_send(ClientMessage::Interact { target: MERCHANT }, [(0, shop.clone())]);
    let (mut front, mut clock, recording) = movement_session_with(script, "", npc_templates);
    let mut picks = PickFixture::default();
    assert!(!front.world_hostile(MERCHANT));
    assert!(front.world_hostile(CREATURE));

    picks.body(MERCHANT, true, true);
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 700.0);
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Right, 700.0);
    assert!(target_messages(&recording).contains(&ClientMessage::Interact { target: MERCHANT }));
    assert!(drain_world(&mut front).contains(&shop));

    picks.bodies.clear();
    picks.body(CREATURE, true, true);
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyZ);
    assert_eq!(front.world_target(), Some(Selection::Entity(CREATURE)));
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Right, 700.0);
    assert!(!target_messages(&recording).contains(&ClientMessage::Interact { target: CREATURE }));
    press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyR);
    assert!(target_messages(&recording).contains(&ClientMessage::AttackStart { target: CREATURE }));
}

fn area(code: u16, x: f32, radius: f32) -> Area {
    Area {
        code,
        shape: AreaShape::Circle {
            center: [x, 0.0],
            radius,
        },
        action: AreaAction::None,
        colour: 0,
        timing: [0.0; 3],
        keep_effect: false,
        text: String::new(),
    }
}

#[test]
fn war_084_war_085_stadium_hostility_replaces_the_zone_fallback() {
    const GROUPMATE: u32 = 60;
    const OPPONENT: u32 = 61;
    const OPPONENT_IN_AREA: u32 = 62;
    const FOREIGN_NPC: u32 = 63;
    const SAME_NATION_NPC: u32 = 64;
    let standing = |id, flags| ServerMessage::EntityStanding {
        id,
        standing: Standing { title: 0, flags },
    };
    for (stadium, arena_row, expected_row, expected_players, expected_npcs) in [
        (14, None, None, [false, true, false], [true, false]),
        (14, Some(7), Some(7), [false, true, false], [false, false]),
        (15, Some(7), Some(0), [false, false, false], [true, true]),
    ] {
        let script = WorldScript::new(OWN)
            .at(0, target_spawn(GROUPMATE, EntityKind::Player, 3.0, 0.0, 1, 0))
            .at(0, target_spawn(OPPONENT, EntityKind::Player, 3.0, 0.0, 1, 0))
            .at(
                0,
                target_spawn(OPPONENT_IN_AREA, EntityKind::Player, 0.2, 0.0, 1, 0),
            )
            .at(0, standing(OWN, 0b010))
            .at(0, standing(GROUPMATE, 0b011))
            .at(0, standing(OPPONENT, 0b110))
            .at(0, standing(OPPONENT_IN_AREA, 0b110))
            .at(0, npc(FOREIGN_NPC, EntityKind::Monster, 7, 3.0, 2))
            .at(0, npc(SAME_NATION_NPC, EntityKind::Monster, 7, 3.0, 1))
            .on_send(ClientMessage::Emote { action: 1 }, [(0, rules(14, expected_row))])
            .on_send(
                ClientMessage::Emote { action: 2 },
                [(0, standing(OPPONENT, 0b100))],
            );
        let mut source = fixture::source(false, false).unwrap().with_deferred_references();
        source.insert(
            cs_profile::MANIFEST_ID,
            "name = 'test-front'\nversion = '1.0.0'\nprofile_api = '1.22'\n[parts]\nvalues = ['war']",
        );
        let hostility = arena_row.map_or_else(String::new, |id| format!("\nhostility = {id}"));
        source.insert(
            "profile/war.toml",
            format!("[arena]\nstadium_zones = [{stadium}]{hostility}"),
        );
        let (mut front, mut clock, _) = movement_session_from(script, &source, |content| {
            targeting_zones(content);
            load_table(
                content,
                HOSTILITY,
                [
                    RowInput::new(())
                        .with("id", 0u32)
                        .with("players", "other_nation")
                        .with("npcs", "all"),
                    RowInput::new(())
                        .with("id", 7u32)
                        .with("players", "not_team")
                        .with("npcs", "never"),
                ],
            );
            load_table(
                content,
                "hostility_areas",
                [RowInput::new(())
                    .with("code", 90u32)
                    .with("players", "never")
                    .with("outside", "zone")],
            );
        });
        let mut zone = linked_zone("shapes/fixture");
        zone.areas = vec![area(90, 0.0, 1.0)];
        assert_eq!(front.world_hostile(OPPONENT_IN_AREA), stadium == 14);
        front.update_hud_zone(14, &zone, [0.0; 3]);

        let assert_hostility = |front: &FrontRuntime| {
            assert_eq!(front.world_zone_rules().unwrap().hostility, expected_row);
            assert_eq!(
                [GROUPMATE, OPPONENT, OPPONENT_IN_AREA].map(|id| front.world_hostile(id)),
                expected_players
            );
            assert_eq!(
                [FOREIGN_NPC, SAME_NATION_NPC].map(|id| front.world_hostile(id)),
                expected_npcs
            );
        };
        assert_hostility(&front);
        let mut picks = PickFixture::default();
        front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
        target_step(&mut front, &mut clock, &mut picks);
        assert_hostility(&front);
        front.send_world(ClientMessage::Emote { action: 2 }).unwrap();
        target_step(&mut front, &mut clock, &mut picks);
        assert!(!front.world_hostile(OPPONENT));
    }
}

#[test]
fn war_106_standing_override_replaces_the_zone_and_area_rows() {
    const SAME_NATION: u32 = 70;
    const FOREIGN: u32 = 71;
    let standing = |id, flags| ServerMessage::EntityStanding {
        id,
        standing: Standing { title: 0, flags },
    };
    let script = WorldScript::new(OWN)
        .at(0, rules(14, Some(0)))
        .at(0, npc(SAME_NATION, EntityKind::Monster, 7, 3.0, 1))
        .at(0, npc(FOREIGN, EntityKind::Monster, 7, 3.0, 2))
        .on_send(
            ClientMessage::Emote { action: 1 },
            // Bit 3 set: an override; bit 4 its value.
            [
                (0, standing(SAME_NATION, 0b1_1000)),
                (0, standing(FOREIGN, 0b0_1000)),
            ],
        )
        .on_send(
            ClientMessage::Emote { action: 2 },
            // Bit 3 cleared (the siege closed): back to the rows, even with bit 4 left set.
            [(0, standing(SAME_NATION, 0b1_0000)), (0, standing(FOREIGN, 0))],
        );
    let source = fixture::source(false, false).unwrap();
    let (mut front, mut clock, _) = movement_session_from(script, &source, |content| {
        targeting_zones(content);
        load_table(
            content,
            HOSTILITY,
            [RowInput::new(())
                .with("id", 0u32)
                .with("players", "other_nation")
                .with("npcs", "other_nation")],
        );
        load_table(
            content,
            "hostility_areas",
            [RowInput::new(())
                .with("code", 90u32)
                .with("npcs", "other_nation")
                .with("outside", "zone")],
        );
    });
    let mut zone = linked_zone("shapes/fixture");
    zone.areas = vec![area(90, 0.0, 10.0)];
    front.update_hud_zone(14, &zone, [0.0; 3]);
    let mut picks = PickFixture::default();
    target_step(&mut front, &mut clock, &mut picks);
    let hostile = |front: &FrontRuntime| [SAME_NATION, FOREIGN].map(|id| front.world_hostile(id));
    assert_eq!(hostile(&front), [false, true]);
    front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
    target_step(&mut front, &mut clock, &mut picks);
    assert_eq!(hostile(&front), [true, false]);
    front.send_world(ClientMessage::Emote { action: 2 }).unwrap();
    target_step(&mut front, &mut clock, &mut picks);
    assert_eq!(hostile(&front), [false, true]);
}

#[test]
fn t_war_02_t_wkc_05_first_area_and_outside_rules() {
    const OUTSIDE: u32 = 52;
    const SEPARATE_AREA_SAME_CODE: u32 = 53;
    for outside in ["zone", "never"] {
        let script = WorldScript::new(OWN)
            .at(0, npc(MERCHANT, EntityKind::Npc, 11, 0.2, 0))
            .at(0, npc(CREATURE, EntityKind::Monster, 7, 0.4, 0))
            .at(0, npc(OUTSIDE, EntityKind::Npc, 7, 6.0, 0))
            .at(0, npc(SEPARATE_AREA_SAME_CODE, EntityKind::Monster, 7, 3.0, 1));
        let (mut front, mut clock, _) = movement_session_with(script, "", |content| {
            npc_templates(content);
            load_table(
                content,
                "hostility_areas",
                [
                    RowInput::new(())
                        .with("code", 90u32)
                        .with("npcs", "all")
                        .with("friendly_npc_types", vec![42u32])
                        .with("outside", outside),
                    RowInput::new(()).with("code", 2u32).with("npcs", "never"),
                ],
            );
        });
        assert!(front.world_hostile(MERCHANT), "attackable outside the area rules");
        let mut zone = linked_zone("shapes/fixture");
        zone.areas = vec![
            area(1, 0.0, 1.0),
            area(90, 0.0, 1.0),
            area(2, 0.0, 8.0),
            area(90, 3.0, 0.5),
        ];
        front.update_hud_zone(14, &zone, [0.0; 3]);
        assert!(
            !front.world_hostile(MERCHANT),
            "friendly template type inside the first matching area"
        );
        assert!(front.world_hostile(CREATURE), "file order beats code order");
        assert!(
            front.world_hostile(SEPARATE_AREA_SAME_CODE),
            "same code in another area"
        );
        assert_eq!(front.world_hostile(OUTSIDE), outside == "zone");

        press_target(&mut front, &mut clock, &mut PickFixture::default(), KeyCode::KeyZ);
        assert_eq!(front.world_target(), Some(Selection::Entity(CREATURE)));
    }
}

#[test]
fn t_wkc_05_zone_rules_replace_fallback_and_reset_on_zone_change() {
    let script = WorldScript::new(OWN)
        .at(0, target_spawn(OTHER, EntityKind::Player, 0.0, 0.2, 2, 0))
        .on_send(ClientMessage::Emote { action: 1 }, [(0, rules(14, None))])
        .on_send(ClientMessage::Emote { action: 2 }, [(0, rules(14, Some(0)))])
        .on_send(
            ClientMessage::Emote { action: 3 },
            [
                (
                    0,
                    ServerMessage::ZoneChange {
                        zone: 15,
                        position: [0.0; 3],
                        heading: 0.0,
                    },
                ),
                (0, rules(14, Some(0))),
                (4, target_spawn(OTHER, EntityKind::Player, 0.0, 0.2, 2, 0)),
                (4, ServerMessage::ZoneEntered { zone: 15 }),
            ],
        )
        .on_send(ClientMessage::Emote { action: 4 }, [(0, rules(15, Some(0)))]);
    let (mut front, mut clock, _) = movement_session_with(script, "", targeting_zones);
    let mut picks = PickFixture::default();
    assert!(front.world_hostile(OTHER));
    assert!(front.world_zone_rules().unwrap().trade_other_nations);

    for (action, hostility) in [(1, None), (2, Some(0))] {
        front.send_world(ClientMessage::Emote { action }).unwrap();
        target_step(&mut front, &mut clock, &mut picks);
        assert_eq!(front.world_hostile(OTHER), hostility.is_some());
        assert_eq!(
            front.world_zone_rules(),
            Some(ZoneRules {
                hostility,
                tax_percent: 7,
                flags: 1 << 16,
                ..ZoneRules::default()
            })
        );
    }

    front.send_world(ClientMessage::Emote { action: 3 }).unwrap();
    step_until(&mut front, &mut clock, &FlatWorld, |front| {
        front.screen() == Screen::World && front.world_player().unwrap().zone == 15
    });
    assert!(store(&front).get(OTHER).is_some());
    assert!(!front.world_hostile(OTHER));
    assert_eq!(
        front.world_zone_rules(),
        Some(ZoneRules {
            talk_other_nations: true,
            ..ZoneRules::default()
        })
    );
    front.send_world(ClientMessage::Emote { action: 4 }).unwrap();
    target_step(&mut front, &mut clock, &mut picks);
    assert!(front.world_hostile(OTHER));
    assert!(!front.world_zone_rules().unwrap().talk_other_nations);
}

#[test]
fn t_war_02_t_wkc_05_zone_policies_and_exemptions() {
    // Player columns test an ally, a foreign player and a neutral foreign party member.
    // NPC columns test nations 0, 1 (own) and 2 (foreign and neutral under other_nation).
    let cases = [
        ("never", "never", [false, false, false], [false, false, false]),
        (
            "other_nation",
            "other_nation",
            [false, true, false],
            [true, false, false],
        ),
        ("all", "all", [true, true, true], [true, true, true]),
        (
            "not_clan",
            "nation_zero",
            [true, true, true],
            [true, false, false],
        ),
        (
            "not_alliance",
            "not_nation_npc",
            [true, true, true],
            [true, false, false],
        ),
        (
            "not_party",
            "other_nation",
            [true, true, false],
            [true, false, false],
        ),
    ];
    let mut script = WorldScript::new(OWN)
        .at(0, target_spawn(60, EntityKind::Player, 0.0, 0.1, 1, 0))
        .at(0, target_spawn(61, EntityKind::Player, 0.0, 0.1, 3, 0))
        .at(0, target_spawn(62, EntityKind::Player, 0.0, 0.1, 2, 0))
        .at(
            0,
            target_spawn(63, EntityKind::Player, 0.0, 0.1, 2, state_bits::GM),
        )
        .at(
            0,
            target_spawn(64, EntityKind::Player, 0.0, 0.1, 2, state_bits::DEAD),
        )
        .at(0, npc(65, EntityKind::Npc, 7, 0.4, 0))
        .at(0, npc(66, EntityKind::Npc, 7, 0.4, 1))
        .at(0, npc(67, EntityKind::Npc, 7, 0.4, 2))
        .at(0, npc(MERCHANT, EntityKind::Npc, 10, 0.2, 2));
    for i in 0..cases.len() {
        script = script.on_send(
            ClientMessage::Emote { action: i as u16 },
            [(0, rules(14, Some(i as u8)))],
        );
    }
    script = script.on_send(
        ClientMessage::Emote { action: 8 },
        [(
            0,
            ServerMessage::EntityState {
                id: OWN,
                hp_pct: 100,
                state: state_bits::GM,
            },
        )],
    );
    let (mut front, mut clock, _) = movement_session_with(script, "", |content| {
        npc_templates(content);
        load_table(
            content,
            HOSTILITY,
            cases.iter().enumerate().map(|(i, (players, npcs, _, _))| {
                RowInput::new(())
                    .with("id", i as u32)
                    .with("players", *players)
                    .with("npcs", *npcs)
                    .with("neutral_nations", vec![2u32])
            }),
        );
    });
    front.set_world_party(vec![OWN, 62]);
    let mut picks = PickFixture::default();
    for (i, (players, npcs, expected_players, expected_npcs)) in cases.into_iter().enumerate() {
        front
            .send_world(ClientMessage::Emote { action: i as u16 })
            .unwrap();
        target_step(&mut front, &mut clock, &mut picks);
        assert_eq!(
            [60, 61, 62].map(|id| front.world_hostile(id)),
            expected_players,
            "{players}"
        );
        assert_eq!(
            [65, 66, 67].map(|id| front.world_hostile(id)),
            expected_npcs,
            "{npcs}"
        );
        assert_eq!(
            [OWN, 63, 64, MERCHANT].map(|id| front.world_hostile(id)),
            [false; 4]
        );
    }
    assert!(front.world_hostile(61));
    front.send_world(ClientMessage::Emote { action: 8 }).unwrap();
    target_step(&mut front, &mut clock, &mut picks);
    assert!(!front.world_hostile(61), "a GM viewer has no enemies");
}

#[test]
fn t_war_02_t_wkc_05_clan_relations_override_never_and_replace_live() {
    use cs_client::session::{
        messages::{SocialClan, SocialTag},
        social::{ClanRelation, ClanRelationKind},
    };
    let tag = |id| SocialTag {
        clan: Some(SocialClan {
            id,
            name: format!("Clan {id}"),
            duty: 1,
            tier: 1,
            grade: 1,
            alliance: 0,
            symbol: 0,
            cloak: 0,
            cloak_colour: 0,
            place: None,
        }),
        mark: 0,
        room: None,
    };
    let relations = |kind| ServerMessage::ClanRelations {
        relations: vec![ClanRelation { clan: 202, kind }],
    };
    let script = WorldScript::new(OWN)
        .at(0, target_spawn(OTHER, EntityKind::Player, 0.0, 0.1, 1, 0))
        .at(
            0,
            ServerMessage::EntitySocial {
                id: OWN,
                social: tag(201),
            },
        )
        .at(
            0,
            ServerMessage::EntitySocial {
                id: OTHER,
                social: tag(202),
            },
        )
        .on_send(
            ClientMessage::Emote { action: 1 },
            [(0, relations(ClanRelationKind::War))],
        )
        .on_send(ClientMessage::Emote { action: 2 }, [(0, rules(14, Some(6)))])
        .on_send(
            ClientMessage::Emote { action: 3 },
            [(0, rules(14, Some(7))), (0, relations(ClanRelationKind::Battle))],
        )
        .on_send(
            ClientMessage::Emote { action: 4 },
            [(0, ServerMessage::ClanRelations { relations: vec![] })],
        );
    let (mut front, mut clock, _) = movement_session_with(script, "", |content| {
        load_table(
            content,
            HOSTILITY,
            [
                RowInput::new(())
                    .with("id", 6u32)
                    .with("players", "never")
                    .with("opponent", false),
                RowInput::new(())
                    .with("id", 7u32)
                    .with("players", "never")
                    .with("opponent", true),
            ],
        );
    });
    assert!(!front.world_hostile(OTHER));
    let mut picks = PickFixture::default();
    picks.body(OTHER, true, true);
    for (action, hostile) in [(1, true), (2, false), (3, true), (4, false)] {
        front.send_world(ClientMessage::Emote { action }).unwrap();
        target_step(&mut front, &mut clock, &mut picks);
        assert_eq!(front.world_hostile(OTHER), hostile);
        if action == 1 {
            press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyZ);
            assert_eq!(front.world_target(), Some(Selection::Entity(OTHER)));
        }
    }
}

#[test]
fn t_inp_090_movement_blocks_war_hostiles_including_hud_neutral_npcs() {
    use cs_platform::input::KeyCode::KeyW;

    for (kind, nation, players, npcs, blocked) in [
        (EntityKind::Player, 2, "never", "never", false),
        (EntityKind::Player, 1, "all", "never", true),
        (EntityKind::Monster, 0, "never", "all", true),
    ] {
        let script = WorldScript::new(OWN)
            .at(0, rules(14, Some(7)))
            .at(0, target_spawn(OTHER, kind, 0.0, 0.5, nation, 0));
        let mut source = fixture::source(false, false).unwrap().with_deferred_references();
        source.insert(
            cs_profile::MANIFEST_ID,
            "name = 'test-front'\nversion = '1.0.0'\nprofile_api = '1.22'\n[parts]\nvalues = ['hud']",
        );
        source.insert("profile/hud.toml", "relation.neutral_nations = [0]");
        let (mut front, mut clock, _) = movement_session_from(script, &source, |content| {
            load_table(
                content,
                HOSTILITY,
                [RowInput::new(())
                    .with("id", 7u32)
                    .with("players", players)
                    .with("npcs", npcs)],
            );
        });
        step_player(&mut front, &mut clock);
        let start = front.world_controls().unwrap().mover.position;
        key(&mut front, KeyW, true);
        step_player(&mut front, &mut clock);
        let end = front.world_controls().unwrap().mover.position;
        assert_eq!(start == end, blocked, "{players}, {npcs}, nation {nation}");
    }
}
