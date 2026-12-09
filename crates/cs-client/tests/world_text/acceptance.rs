use super::*;

use cs_formats::table::{NoResolver, RowInput, TableBuilder};
use cs_platform::window::PixelSize;
use cs_render::{
    hud::world_text::{Label, View},
    shading::{Camera, Vec3},
};
use cs_world::effects::request::{Destination, EntityJoint};

use cs_client::{
    front::messages::SocialClan,
    session::messages::{ChatChannel, ChatSender, state_bits},
};

const NPC: u32 = 22;
const ALWAYS: u32 = 23;
const RANKED: u32 = 24;
const NULL_NPC: u32 = 25;
const LITERAL_FAMILIAR: u32 = 26;
const SIZE: PixelSize = PixelSize::new(640, 480);
const NPC_NAME: &str = "npc.fixture.guide";
const WATCH_NAME: &str = "npc.fixture.watch";

fn source(settings: &str, ranked: bool) -> MemorySource {
    let source = fixture::source_with_strings(
        &format!("{settings}\nalias = [{{ zones = [14], names = ['hud.fixture.alias_a', 'hud.fixture.alias_b'] }}, {{ zones = [14], names = ['hud.fixture.alias_b', 'hud.fixture.alias_a', 'hud.fixture.alias_a'] }}]\n{}", fixture::HUD),
        false,
        r#""hud.target.damaged" = "{name}: {amount} damage""#,
    )
    .unwrap();
    let tables = engine::engine_tables().unwrap();
    let mut zones = TableBuilder::new(tables.get("zones").unwrap());
    zones.push_row(
        RowInput::new(())
            .with("id", 14u32)
            .with("name", "hud.fixture.zone")
            .with("label", "hud.fixture.zone")
            .with("zone", "zones/fixture.cszone")
            .with("environment", "environment/fixture.csenv")
            .with("minimap", "ui/hud/map.ktx2")
            .with("name_distance", 12.0)
            .with("name_ranked_unlimited", ranked),
    );
    let mut looks = TableBuilder::new(tables.get("looks").unwrap());
    looks.push_row(
        RowInput::new(())
            .with("id", 20u32)
            .with("character", "character/fixture.cschr")
            .with("name_always", true)
            .with("height", 2.0),
    );
    let mut npcs = TableBuilder::new(tables.get("npc_templates").unwrap());
    npcs.push_row(
        RowInput::new(())
            .with("id", 30u32)
            .with("name", NPC_NAME)
            .with("type", 5u8)
            .with("title", "hud.fixture.npc_title"),
    );
    npcs.push_row(
        RowInput::new(())
            .with("id", 31u32)
            .with("type", 4u8)
            .with("look", 20u32)
            .with("name", WATCH_NAME),
    );
    npcs.push_row(RowInput::new(()).with("id", 32u32).with("type", 4u8));
    let mut shouts = TableBuilder::new(tables.get("npc_shouts").unwrap());
    shouts.push_row(
        RowInput::new(())
            .with("type", 5u32)
            .with("text", "hud.fixture.shout"),
    );
    source
        .with(
            "strings/en/npc.toml",
            "'npc.fixture.guide' = 'Guide'\n'npc.fixture.watch' = 'Watch'",
        )
        .with("tables/zones.cstbl", zones.finish(&NoResolver).unwrap().bytes())
        .with("tables/looks.cstbl", looks.finish(&NoResolver).unwrap().bytes())
        .with(
            "tables/npc_templates.cstbl",
            npcs.finish(&NoResolver).unwrap().bytes(),
        )
        .with(
            "tables/npc_shouts.cstbl",
            shouts.finish(&NoResolver).unwrap().bytes(),
        )
}

fn actor(entity: u32, entity_kind: EntityKind, label: &str, z: f32) -> ServerMessage {
    let mut message = spawn();
    if let ServerMessage::EntitySpawn {
        id,
        kind,
        template,
        name,
        position,
        player,
        social,
        ..
    } = &mut message
    {
        *id = entity;
        *kind = entity_kind;
        *template = match entity {
            ALWAYS => 31,
            NULL_NPC => 32,
            _ => 30,
        };
        *name = label.into();
        *position = [0.0, 0.0, z];
        if entity_kind != EntityKind::Player {
            *player = None;
            *social = None;
        }
        if entity == RANKED {
            *social = Some(SocialTag {
                clan: Some(SocialClan {
                    id: 40,
                    name: "Fixture Clan".into(),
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
            });
        }
    }
    message
}

fn correction(seq: u16, z: f32) -> ServerMessage {
    ServerMessage::MoveCorrection {
        seq,
        heading: 0.0,
        position: [0.0, 0.0, z],
    }
}

fn state(id: u32, state: u32) -> ServerMessage {
    ServerMessage::EntityState {
        id,
        hp_pct: 100,
        state,
    }
}

fn view(z: f32, direction: f32) -> View {
    make_view(Vec3::new(0.0, 1.0, z), Vec3::Z * direction)
}

fn make_view(eye: Vec3, direction: Vec3) -> View {
    let camera = Camera::perspective(eye, eye + direction, Vec3::Y, 1.0, 4.0 / 3.0, 0.1, 100.0).unwrap();
    View::new(camera, SIZE)
}

fn labels(session: &mut Session, z: f32) -> Vec<Label> {
    session.front().world_labels(view(z, 1.0), |_| None)
}

#[test]
fn t_inp_114_free_camera_hides_only_npc_and_monster_overhead_labels() {
    let script = WorldScript::new(OWN)
        .at(0, actor(OTHER, EntityKind::Player, "Scout", 2.0))
        .at(0, actor(NPC, EntityKind::Npc, "", 3.0))
        .at(0, actor(ALWAYS, EntityKind::Monster, "", 4.0));
    let mut session = Session::new(&source("", false), script);
    session.front().input.world.gm_level = 1;
    for free in [false, true, false] {
        session.front().set_world_free_camera(free);
        let visible = labels(&mut session, 0.0);
        assert!(visible.iter().any(|label| label.entity == OTHER));
        for id in [NPC, ALWAYS] {
            assert_eq!(visible.iter().any(|label| label.entity == id), !free);
        }
    }
}

fn line(labels: &[Label], text: &str) -> Option<u32> {
    labels
        .iter()
        .flat_map(|label| &label.lines)
        .find(|line| line.text == text)
        .map(|line| line.colour)
}

#[test]
fn t_wkc_05_hostile_mark_updates_plates_and_minimap() {
    let mut source = source(
        r#"
plate.player_colours = { default = 0xff654321, rules = [{ when = "player_enemy & hostile", colour = 0xff123456 }] }
minimap.colours = { default = 0xff654321, rules = [{ when = "player_enemy & hostile", colour = 0xff123456 }] }
"#,
        false,
    );
    let tables = engine::engine_tables().unwrap();
    let mut hostility = TableBuilder::new(tables.get("hostility").unwrap());
    assert!(hostility.push_row(RowInput::new(()).with("id", 1u32).with("players", "other_nation")));
    source.insert(
        "tables/hostility.cstbl",
        hostility.finish(&NoResolver).unwrap().bytes(),
    );
    let script = reply(
        WorldScript::new(OWN).at(0, actor(OTHER, EntityKind::Player, "Opponent", 5.0)),
        1,
        vec![ServerMessage::ZoneRules {
            zone: 14,
            hostility: Some(1),
            trade_other_nations: false,
            talk_other_nations: false,
            tax_percent: 0,
            flags: 0,
        }],
    );
    let mut session = Session::new(&source, script);
    session.front().update_hud_zone(14, &test_zone(), [0.0; 3]);
    session.key(KeyCode::KeyM);
    for expected in [0xff654321, 0xff123456] {
        let plate = labels(&mut session, 0.0)
            .into_iter()
            .find(|label| label.entity == OTHER)
            .unwrap();
        assert_eq!(plate.lines.first().unwrap().colour, expected);
        assert!(
            draw(&mut session)
                .quads
                .iter()
                .any(|quad| quad.colour == expected)
        );
        if expected == 0xff654321 {
            session.trigger(1);
        }
    }
}

#[test] // MSG-009A, T-HUD-07, T-HUD-09.
fn t_hud_07_resolves_template_names_in_plates_and_messages() {
    let source = source("", false)
        .with("strings/en/npc.toml", "'npc.fixture.guide' = 'Town Guide'")
        .with("strings/fr/npc.toml", "'npc.fixture.guide' = 'Guide du village'");
    let script = || {
        let mut literal = actor(LITERAL_FAMILIAR, EntityKind::Npc, NPC_NAME, 10.0);
        if let ServerMessage::EntitySpawn { companion, .. } = &mut literal {
            *companion = Some(cs_client::session::messages::SpawnCompanion {
                owner: OWN,
                role: cs_client::session::messages::CompanionRole::Familiar,
                kind: 1,
            });
        }
        let script = WorldScript::new(OWN)
            .at(0, actor(NPC, EntityKind::Npc, "", 10.0))
            .at(0, actor(NULL_NPC, EntityKind::Npc, "", 10.0))
            .at(0, actor(OTHER, EntityKind::Player, NPC_NAME, 10.0))
            .at(0, literal);
        reply(script, 1, vec![attack(OWN, NPC, AttackOutcome::Miss, 0)])
    };

    for (language, expected) in [("fr", "Guide du village"), ("de", "Town Guide")] {
        let mut session = Session::localized(&source, script(), language);
        // GM view bypasses the enemy alias without enabling the GM plate suffix.
        session.front().input.world.gm_level = 1;
        let labels = labels(&mut session, 0.0);
        for (id, name) in [(NPC, expected), (OTHER, NPC_NAME), (LITERAL_FAMILIAR, NPC_NAME)] {
            let plate = labels.iter().find(|label| label.entity == id).unwrap();
            assert_eq!(plate.lines.first().unwrap().text, name);
        }
        assert!(labels.iter().all(|label| label.entity != NULL_NPC));
        assert!(
            session
                .front()
                .world_entities()
                .unwrap()
                .get(NPC)
                .unwrap()
                .name
                .is_empty()
        );
        session.trigger(1);
        assert!(
            session
                .lines()
                .iter()
                .any(|line| line.text == format!("Missed {expected}"))
        );
    }
}

#[test]
fn t_hud_07_plate_bands_camera_limits_rules_and_gm_information() {
    for capped in [false, true] {
        let band = if capped { "plate.npc.unload_to = 25\n" } else { "" };
        let source = source(&format!("plate.npc_distance = 15\n{band}"), capped);
        let script = WorldScript::new(OWN)
            .at(0, actor(OTHER, EntityKind::Player, "Opponent", 10.0))
            .at(0, actor(NPC, EntityKind::Npc, "", 10.0))
            .at(0, actor(ALWAYS, EntityKind::Monster, "", 60.0))
            .at(0, actor(RANKED, EntityKind::Player, "Ranked", 60.0))
            .on_send(ClientMessage::Emote { action: 1 }, [(0, correction(1, -10.0))])
            .on_send(ClientMessage::Emote { action: 2 }, [(0, correction(2, -16.0))])
            .on_send(ClientMessage::Emote { action: 3 }, [(0, correction(3, -15.0))])
            .on_send(ClientMessage::Emote { action: 4 }, [(0, correction(4, -1.0))])
            .on_send(
                ClientMessage::Emote { action: 5 },
                [(0, correction(5, 0.0)), (0, state(OTHER, state_bits::SITTING))],
            )
            .on_send(
                ClientMessage::Emote { action: 6 },
                [
                    (0, state(OTHER, state_bits::HIDDEN)),
                    (
                        0,
                        ServerMessage::Death {
                            id: NPC,
                            killer: None,
                        },
                    ),
                ],
            );
        let mut session = Session::new(&source, script);
        let initial = labels(&mut session, 0.0);
        assert_eq!(line(&initial, "Rival"), Some(0xffff6060));
        assert_eq!(line(&initial, "Guide"), Some(0xffc0c0ff));
        assert_eq!(line(&initial, "[Quartermaster]"), Some(0xffc0c0ff));
        assert_eq!(line(&initial, "Watch"), Some(0xffff8080));
        assert_eq!(line(&initial, "Test Player"), Some(0xff64d2ff));
        let distant = labels(&mut session, -3.0);
        assert_eq!(
            line(&distant, "Rival").is_some(),
            capped,
            "clan duty grants ranked range only in the configured zone"
        );
        // Both enemy players alias to the same localized name. With the ordinary player
        // outside the camera limit, the only possible remaining alias is the ranked one.
        assert_eq!(line(&distant, "Guide"), Some(0xffc0c0ff));
        assert!(line(&labels(&mut session, -6.0), "Guide").is_none());
        assert!(line(&labels(&mut session, -6.0), "Watch").is_some());

        session.trigger(1);
        let boundary = labels(&mut session, 0.0);
        assert!(line(&boundary, "Guide").is_some());
        assert!(line(&boundary, "Rival").is_some());
        session.trigger(2);
        let beyond = labels(&mut session, 0.0);
        assert_eq!(line(&beyond, "Guide").is_some(), capped);
        assert_eq!(
            beyond
                .iter()
                .filter(|label| label.anchor.z == 10.0 && label.lines.iter().any(|line| line.text == "Rival"))
                .count(),
            0
        );
        session.trigger(3);
        assert!(line(&labels(&mut session, 0.0), "Guide").is_none());
        session.trigger(4);
        assert!(line(&labels(&mut session, 0.0), "Guide").is_none());
        session.trigger(5);
        let sitting = session
            .front()
            .world_labels(view(0.0, 1.0), |id| (id == OTHER).then_some(0.1));
        let plate = sitting
            .iter()
            .find(|label| label.anchor.z == 10.0 && label.lines.iter().any(|line| line.text == "Rival"))
            .unwrap();
        let standing_fallback = labels(&mut session, 0.0)
            .into_iter()
            .find(|label| label.entity == OTHER)
            .unwrap();
        let height = session
            .front()
            .world_entities()
            .unwrap()
            .get(OTHER)
            .unwrap()
            .traits
            .height;
        near(f64::from(plate.anchor.y), f64::from(height * 0.6 + 0.1));
        near(f64::from(standing_fallback.anchor.y), f64::from(height * 1.1));
        session.key(KeyCode::KeyM);
        assert!(session.window("minimap").visible());
        assert!(
            !labels(&mut session, 0.0)
                .iter()
                .any(|label| label.anchor.z == 10.0 && label.lines.iter().any(|line| line.text == "Rival"))
        );
        session.key(KeyCode::KeyM);

        session.front().input.world.gm_level = 2;
        let gm = labels(&mut session, 0.0);
        assert_eq!(line(&gm, "Opponent (7)"), Some(0xffff6060));
        let guide = gm
            .iter()
            .find(|label| label.lines.iter().any(|line| line.text == "Guide (7)"))
            .unwrap();
        let guide: Vec<_> = guide
            .lines
            .iter()
            .map(|line| (line.text.as_str(), line.colour))
            .collect();
        assert_eq!(
            guide,
            [
                ("Guide (7)", 0xffc0c0ff),
                ("#22 type 5", 0xff00ff00),
                ("[Quartermaster]", 0xffc0c0ff)
            ]
        );
        session.key(KeyCode::KeyN);
        let toggled = labels(&mut session, 0.0);
        assert_eq!(toggled.len(), 1);
        assert!(line(&toggled, "Test Player (7)").is_some());
        session.key(KeyCode::KeyN);
        session.trigger(6);
        let dead = labels(&mut session, 0.0);
        assert!(line(&dead, "Guide (7)").is_none());
        assert!(line(&dead, "Opponent (7)").is_none());
    }
}

/// T-HUD-23 (HUD-070 line 7): an NPC whose template has a `title` shows the title line, in its name's colour, only
/// when the template's type is in `hud.plate.npc_title_types` (empty: every type).
#[test]
fn t_hud_23_npc_title_line_shows_only_for_listed_types_in_the_name_colour() {
    for (types, shown) in [
        ("", true),
        ("plate.npc_title_types = [5]\n", true),
        ("plate.npc_title_types = [4, 6]\n", false),
    ] {
        let script = WorldScript::new(OWN).at(0, actor(NPC, EntityKind::Npc, "", 3.0));
        let mut session = Session::new(&source(types, false), script);
        let visible = labels(&mut session, 0.0);
        let name = line(&visible, "Guide");
        assert!(name.is_some(), "{types:?}: no name line");
        assert_eq!(
            line(&visible, "[Quartermaster]"),
            if shown { name } else { None },
            "{types:?}"
        );
    }
}

fn chat(from_id: impl Into<Option<u32>>, from: &str, text: &str) -> ServerMessage {
    ServerMessage::ChatReceive {
        channel: ChatChannel::Say,
        from_id: from_id.into(),
        from: from.into(),
        text: text.into(),
        sender: Some(ChatSender { nation: 2, gm: false }),
        to: None,
    }
}

#[test]
fn names_key_keeps_npcs_and_speakers_whole_when_profile_requests_it() {
    let source = source(
        "names.exempt = ['npc']\nnames.keep = ['party']\nnames.balloon_plate = true",
        false,
    );
    let script = reply(
        WorldScript::new(OWN)
            .at(0, actor(OTHER, EntityKind::Player, "Opponent", 3.0))
            .at(0, actor(NPC, EntityKind::Npc, "", 2.0))
            .at(0, actor(ALWAYS, EntityKind::Monster, "", 3.0)),
        1,
        vec![chat(OTHER, "Opponent", "Greetings")],
    );
    let mut session = Session::new(&source, script);
    session.key(KeyCode::KeyN);
    let hidden = labels(&mut session, 0.0);
    assert!(
        hidden
            .iter()
            .all(|label| label.entity != OWN && label.entity != OTHER)
    );
    for id in [NPC, ALWAYS] {
        assert!(
            hidden
                .iter()
                .any(|label| label.entity == id && !label.lines.is_empty())
        );
    }
    session.trigger(1);
    let spoken = labels(&mut session, 0.0);
    let plate = spoken.iter().find(|label| label.entity == OTHER).unwrap();
    assert!(plate.lines.iter().any(|line| line.text.ends_with(": Greetings")));
    assert!(
        plate
            .lines
            .iter()
            .any(|line| line.text == "Rival" || line.text == "Opponent")
    );
}

#[test]
fn t_hud_07_alias_uses_first_zone_row_even_when_nation_is_missing() {
    let source = source("", false);
    let mut player = actor(OTHER, EntityKind::Player, "Opponent", 3.0);
    if let ServerMessage::EntitySpawn { nation, .. } = &mut player {
        *nation = 3;
    }
    let script = reply(
        WorldScript::new(OWN).at(0, player),
        1,
        vec![chat(OTHER, "Opponent", "Hello")],
    );
    let mut session = Session::new(&source, script);
    session.trigger(1);
    let shown = labels(&mut session, 0.0);
    assert!(line(&shown, "Opponent").is_some());
    assert!(line(&shown, "Opponent: Hello").is_some());
}

#[test]
fn t_hud_08_balloon_range_replacement_utf8_duration_and_periodic_shouts() {
    let source = source("", false);
    let script = reply(
        WorldScript::new(OWN)
            .at(0, actor(OTHER, EntityKind::Player, "Opponent", 4.0))
            .at(0, actor(NPC, EntityKind::Npc, "", 3.0))
            .at(0, actor(ALWAYS, EntityKind::Monster, "", 4.01)),
        1,
        vec![
            chat(ALWAYS, "Watch", "Out of range"),
            chat(OTHER, "Opponent", "First"),
            chat(None, "Opponent", "Missing ID"),
            chat(999, "Opponent", "Unknown ID"),
        ],
    );
    let script = reply(script, 2, vec![chat(OTHER, "", "é")]);
    let script = reply(script, 3, vec![actor(NPC, EntityKind::Npc, "", 3.0)]);
    let script = reply(
        script,
        4,
        vec![ServerMessage::Death {
            id: NPC,
            killer: None,
        }],
    );
    let mut session = Session::new(&source, script);
    let count_shouts = |session: &Session| {
        session
            .lines()
            .into_iter()
            .filter(|line| line.text == "Guide: Welcome")
            .count()
    };
    assert_eq!(count_shouts(&session), 1);
    assert_eq!(line(&labels(&mut session, 0.0), "Welcome"), Some(0xfff86605));
    assert_eq!(
        session
            .front()
            .hud()
            .unwrap()
            .chat_lines(false)
            .filter(|line| line.text == "Guide: Welcome")
            .count(),
        1
    );
    session.trigger(1);
    let active = labels(&mut session, 0.0);
    assert!(line(&active, "Rival: First").is_some());
    assert_eq!(
        session
            .front()
            .hud()
            .unwrap()
            .chat_lines(false)
            .filter(|line| line.text == "Rival: First")
            .count(),
        1
    );
    assert!(line(&active, "Watch: Out of range").is_none());
    assert!(line(&active, "Rival: Missing ID").is_none());
    assert!(line(&active, "Rival: Unknown ID").is_none());
    assert!(
        session
            .lines()
            .iter()
            .any(|line| line.text == "Rival: Missing ID")
    );
    assert!(
        session
            .lines()
            .iter()
            .any(|line| line.text == "Rival: Unknown ID")
    );
    session.trigger(2);
    let replaced = labels(&mut session, 0.0);
    assert!(line(&replaced, "Rival: First").is_none());
    let balloon = replaced
        .iter()
        .flat_map(|label| &label.lines)
        .find(|line| line.text == "é")
        .unwrap();
    assert_eq!(balloon.wrap, Some(280.0));
    session.key(KeyCode::KeyN);
    session.advance(5); // 0.35 seconds since replacement.
    let toggled = labels(&mut session, 0.0);
    assert!(line(&toggled, "é").is_some());
    assert!(line(&toggled, "Rival").is_none());
    session.advance(2);
    assert!(line(&labels(&mut session, 0.0), "é").is_none());

    // A replacement spawn restarts the clock, even with the camera facing away.
    session.front().world_labels(view(0.0, -1.0), |_| None);
    session.trigger(3);
    assert_eq!(count_shouts(&session), 2);
    assert_eq!(line(&labels(&mut session, 0.0), "Welcome"), Some(0xfff86605));
    session.front().world_labels(view(0.0, -1.0), |_| None);
    session.advance(1199);
    assert_eq!(count_shouts(&session), 2);
    assert!(line(&labels(&mut session, 0.0), "Welcome").is_none());
    session.advance(1);
    assert_eq!(line(&labels(&mut session, 0.0), "Welcome"), Some(0xfff86605));
    assert_eq!(count_shouts(&session), 3);
    session.advance(1200);
    assert_eq!(line(&labels(&mut session, 0.0), "Welcome"), Some(0xfff86605));
    assert_eq!(count_shouts(&session), 4);
    session.trigger(4);
    session.advance(1200);
    assert_eq!(count_shouts(&session), 4);
}

fn attack(attacker: u32, target: u32, result: AttackOutcome, damage: u32) -> ServerMessage {
    ServerMessage::AttackResult {
        attacker,
        target,
        result,
        damage,
        target_hp_pct: 50,
        kind: None,
    }
}

fn combat_script() -> WorldScript {
    let script = WorldScript::new(OWN).at(0, actor(OTHER, EntityKind::Player, "Opponent", 3.0));
    let script = reply(
        script,
        1,
        vec![
            state(OWN, state_bits::SITTING),
            attack(OWN, OTHER, AttackOutcome::Miss, 7),
            attack(OWN, OTHER, AttackOutcome::Block, 0),
            attack(OWN, OTHER, AttackOutcome::Critical, 21),
            attack(OTHER, OWN, AttackOutcome::Hit, 12),
            stats(16, 30, 1, 1, 0, None),
        ],
    );
    let script = reply(
        script,
        2,
        vec![state(OWN, 0), stats(13, 30, 1, 1, 0, Some(OTHER))],
    );
    reply(
        script,
        3,
        vec![
            attack(OWN, OTHER, AttackOutcome::Hit, 40_000),
            attack(OTHER, OWN, AttackOutcome::Hit, 0),
        ],
    )
}

#[test]
fn t_hud_09_combat_lines_and_text_numbers_rise_fade_expire() {
    for enabled in [false, true] {
        let source = source("floating.mode = 'text'\n", false);
        let source = if enabled {
            source.with("profile/effects.toml", "damage_numbers = true\n")
        } else {
            source
        };
        let mut session = Session::new(&source, combat_script());
        session.trigger(1);
        assert!(
            session
                .front()
                .world_entities()
                .unwrap()
                .own_entity()
                .unwrap()
                .sitting()
        );
        let lines = session.lines();
        for expected in [
            Line {
                text: "Missed Opponent".into(),
                colour: 0xffffffff,
            },
            Line {
                text: "Opponent: 21 damage".into(),
                colour: 0xffffffff,
            },
            Line {
                text: "+15 HP".into(),
                colour: 0xff6565ff,
            },
        ] {
            assert!(lines.contains(&&expected), "{expected:?} absent from {lines:?}");
        }
        assert!(!lines.iter().any(|line| line.text == "Opponent: 0 damage"));
        assert!(session.front().take_hud_events().is_empty());

        let start = labels(&mut session, -2.0);
        assert_eq!(line(&start, "21"), enabled.then_some(0xffffff00));
        assert_eq!(line(&start, "12"), enabled.then_some(0xffff4040));
        assert_eq!(line(&start, "15"), enabled.then_some(0xff4080ff));
        assert!(line(&start, "7").is_none());
        session.trigger(2);
        assert!(
            !session
                .front()
                .world_entities()
                .unwrap()
                .own_entity()
                .unwrap()
                .sitting()
        );
        assert!(session.lines().iter().any(|line| line.text == "Opponent: -3 HP"));
        session.trigger(3);
        assert!(line(&labels(&mut session, -2.0), "40000").is_none());
        session.advance(15); // Age 0.85 seconds.
        if enabled {
            let later = labels(&mut session, -2.0);
            assert_eq!(line(&later, "21"), Some(0x7fffff00));
            let anchor = |labels: &[Label]| {
                labels
                    .iter()
                    .find(|label| label.lines.iter().any(|line| line.text == "21"))
                    .unwrap()
                    .anchor
            };
            near(f64::from(anchor(&later).y - anchor(&start).y), 0.85);
        }
        session.advance(4);
        assert!(line(&labels(&mut session, -2.0), "21").is_none());
    }
}

#[test]
fn t_hud_09_effect_mode_emits_centred_digits_with_the_correct_kind() {
    let source = source("combat.damage_lines = 'target_hp'\n", false).with(
        "profile/effects.toml",
        "damage_numbers = true\ndigit_base = 200\ndigit_stride = 20\n",
    );
    let mut session = Session::new(&source, combat_script());
    session.trigger(1);
    let events = session.front().take_hud_events();
    let actual: Vec<_> = events
        .iter()
        .map(|event| {
            let Event::Effect(request) = event else {
                panic!("unexpected event {event:?}")
            };
            (request.effect_id, request.motion, request.destination)
        })
        .collect();
    let expected = [
        (242, OTHER),
        (241, OTHER),
        (221, OWN),
        (222, OWN),
        (201, OWN),
        (205, OWN),
    ]
    .into_iter()
    .zip([-0.5, 0.5].into_iter().cycle())
    .map(|((id, entity), column)| {
        (
            id,
            Motion::Float { column },
            Destination::Entity(EntityJoint { entity, joint: -1 }),
        )
    })
    .collect::<Vec<_>>();
    assert_eq!(actual, expected);
    assert!(session.lines().iter().any(|line| line.text == "Missed Opponent"));
    assert!(
        !session
            .lines()
            .iter()
            .any(|line| line.text == "Opponent: 21 damage")
    );
    assert!(line(&labels(&mut session, -2.0), "21").is_none());
    session.trigger(3);
    assert!(session.front().take_hud_events().is_empty());
}

#[test]
fn t_hud_09_blocks_self_hits_and_numbers_follow_until_hidden_or_despawned() {
    let source =
        source("floating.mode = 'text'\n", false).with("profile/effects.toml", "damage_numbers = true\n");
    let script = WorldScript::new(OWN)
        .at(0, actor(OTHER, EntityKind::Player, "Opponent", 3.0))
        .at(0, actor(NPC, EntityKind::Npc, "", 5.0));
    let script = reply(
        script,
        1,
        vec![
            attack(OWN, OWN, AttackOutcome::Hit, 9),
            attack(OWN, OTHER, AttackOutcome::Block, 6),
            attack(OWN, NPC, AttackOutcome::Hit, 8),
        ],
    );
    let script = reply(
        script,
        2,
        vec![
            correction(1, 2.0),
            state(OTHER, state_bits::HIDDEN),
            state(OTHER, 0),
            ServerMessage::EntityDespawn {
                id: NPC,
                reason: cs_client::session::messages::DespawnReason::Died,
            },
        ],
    );
    let mut session = Session::new(&source, script);
    session.trigger(1);
    let initial = labels(&mut session, -2.0);
    let self_hit = |labels: &[Label]| {
        let mut numbers = labels
            .iter()
            .filter(|label| label.lines.iter().any(|line| line.text == "9"));
        let number = numbers.next().unwrap();
        assert!(numbers.next().is_none());
        assert_eq!(number.entity, OWN);
        number.anchor
    };
    let before = self_hit(&initial);
    assert_eq!(line(&initial, "9"), Some(0xffff4040));
    assert_eq!(line(&initial, "6"), Some(0xffffff00));
    assert_eq!(line(&initial, "8"), Some(0xffffff00));
    assert!(
        session
            .lines()
            .iter()
            .any(|line| line.text == "Opponent: 6 damage")
    );
    session.trigger(2);
    let updated = labels(&mut session, -2.0);
    let after = self_hit(&updated);
    near(f64::from(after.z - before.z), 2.0);
    near(f64::from(after.y - before.y), 0.05);
    assert!(line(&updated, "6").is_none());
    assert!(line(&updated, "8").is_none());
}

#[test]
fn t_hud_07_dead_player_plates_are_configurable_and_npc_plates_disappear() {
    for keep in [false, true] {
        let mut player = actor(OTHER, EntityKind::Player, "Fixture player", 4.0);
        if let ServerMessage::EntitySpawn { nation, .. } = &mut player {
            *nation = 1;
        }
        let script = WorldScript::new(OWN)
            .at(0, player)
            .at(0, actor(NPC, EntityKind::Monster, "Fixture monster", 5.0))
            .at(
                30,
                ServerMessage::Death {
                    id: OTHER,
                    killer: None,
                },
            )
            .at(
                30,
                ServerMessage::Death {
                    id: NPC,
                    killer: None,
                },
            );
        let mut session = Session::new(&source(&format!("plate.dead_players = {keep}"), false), script);
        session.until(|front| front.world_entities().unwrap().get(OTHER).is_some());
        let before = labels(&mut session, 0.0);
        assert!(line(&before, "Fixture player").is_some());
        assert!(line(&before, "Fixture monster").is_some());
        session.until(|front| {
            front
                .world_entities()
                .unwrap()
                .get(OTHER)
                .unwrap()
                .death_playing()
        });
        let after = labels(&mut session, 0.0);
        assert_eq!(line(&after, "Fixture player").is_some(), keep);
        assert!(line(&after, "Fixture monster").is_none());
    }
}
