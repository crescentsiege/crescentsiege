//! Event rooms (specs/4H §1): private copies of zone 1, opened and entered through the server's test hooks as an
//! event would (part 2 adds the events). Zone 1's server file has a monster in every room and in room 0, and a
//! second monster only in room 2, so it offers rooms 1 and 2.

use cs_bot::proto::{ChatChannel, ChatSend, ServerMessage as S};

use super::*;

/// A monster in every room and in room 0, one only in room 2, a bind point for nation 1, and a warp to zone 2.
const ZONE: &str = "
[[spawn]]
template = 1
position = [10.0, 0.0, 10.0]
heading = 0.0

[[spawn]]
template = 2
position = [12.0, 0.0, 10.0]
heading = 0.0
room = 2

[[warp]]
id = 1
trigger = { circle = [20.0, 20.0, 0.5] }
to_zone = 2
to_position = [24.0, 0.0, 24.0]

[[bind]]
id = 3
nation = 1
position = [6.0, 0.0, 6.0]
heading = 0.0
radius = 0.0
";

/// A dead player in zone 1 respawns in zone 2 (ROM-004).
const RULES: &str = r#"
return {
    respawn_redirect = function(character)
        if character.zone == 1 then return 2 end
        return character.zone
    end,
}
"#;

fn content() -> Content {
    Content::new()
        .rules(RULES)
        .templates("[[row]]\nid = 1\nnation = 2\n\n[[row]]\nid = 2\nnation = 2\n")
        .combat("[[row]]\nid = 1\naggression = 'peaceful'\n\n[[row]]\nid = 2\naggression = 'peaceful'\n")
        .zone(ZONE)
}

fn templates(entry: &ZoneEntry) -> Vec<u32> {
    let mut templates: Vec<_> = entry.npcs().map(|npc| npc.template).collect();
    templates.sort_unstable();
    templates
}

fn npc_of(entry: &ZoneEntry, template: u32) -> EntityId {
    entry
        .npcs()
        .find(|npc| npc.template == template)
        .map(|npc| npc.id)
        .expect("no such monster")
}

/// The `ZoneChange` `bot` is sent next, and the zone it enters after loading.
async fn moved(bot: &mut Bot) -> (cs_bot::proto::ZoneChange, ZoneEntry) {
    let change = message(bot, |message| match message {
        S::ZoneChange(change) => Some(change),
        _ => None,
    })
    .await;
    let entry = bot.zone_ready(change.zone).await.unwrap();
    (change, entry)
}

fn heard(seen: &[S]) -> bool {
    seen.iter().any(|message| matches!(message, S::ChatReceive(_)))
}

fn say(channel: ChatChannel, text: &str) -> ChatSend {
    ChatSend {
        channel,
        to: None,
        text: text.to_owned(),
    }
}

/// T-ROM-01 (ROM-001, ROM-002, ROM-004A): two rooms of zone 1 with a player each and a third player in room 0, all on
/// one spot. Moving in is a `ZoneChange` that names zone 1 itself. No one sees, hears (`say`, `shout`), strikes or
/// affects another; a kill in room 1 leaves room 2's and room 0's copies of that monster alive; the room-2 monster is
/// in room 2 only. A third room is refused: the file offers two.
#[tokio::test]
async fn t_rom_01_two_rooms_and_room_0_share_nothing() {
    let _timed = Timed::start("t_rom_01");
    let world = World::start(content()).await;
    let amber = world.player(Seed::new("Amber").at(8.0, 8.0)).await;
    let birch = world.player(Seed::new("Birch").at(8.0, 8.0)).await;
    let cedar = world.player(Seed::new("Cedar").at(8.0, 8.0)).await;
    let (mut a_bot, a_id, _) = world.join("Amber", amber).await;
    let (mut b_bot, b_id, _) = world.join("Birch", birch).await;
    let (mut c_bot, c_id, c_entry) = world.join("Cedar", cedar).await;
    assert_eq!(templates(&c_entry), [1], "SVD-010: no room-2 spawn in room 0");
    let server = world.server();

    assert_eq!(server.open_room_for_test(WORLD, 1, None).await, Ok(1));
    assert_eq!(server.open_room_for_test(WORLD, 1, None).await, Ok(2));
    assert!(server.open_room_for_test(WORLD, 1, None).await.is_err());
    server.enter_room_for_test(WORLD, "Amber", 1, 1, 1).await.unwrap();
    let (change, a_room) = moved(&mut a_bot).await;
    assert_eq!(change.zone, 1, "ROM-001: the zone's own ID");
    server.enter_room_for_test(WORLD, "Birch", 1, 2, 1).await.unwrap();
    let (change, b_room) = moved(&mut b_bot).await;
    assert_eq!(change.zone, 1);
    assert_eq!(server.resident_room_for_test(WORLD, "Amber"), Some((1, 1)));
    assert_eq!(server.resident_room_for_test(WORLD, "Birch"), Some((1, 2)));
    assert_eq!(server.resident_room_for_test(WORLD, "Cedar"), Some((1, 0)));

    // Seeing, and the spawns of each room.
    assert!(
        !a_room
            .entities
            .iter()
            .any(|spawn| spawn.id == b_id || spawn.id == c_id)
    );
    assert!(
        !b_room
            .entities
            .iter()
            .any(|spawn| spawn.id == a_id || spawn.id == c_id)
    );
    assert_eq!(templates(&a_room), [1]);
    assert_eq!(templates(&b_room), [1, 2]);
    let (a_monster, b_monster, c_monster) = (npc_of(&a_room, 1), npc_of(&b_room, 1), npc_of(&c_entry, 1));
    assert!(a_monster != b_monster && b_monster != c_monster && a_monster != c_monster);
    assert!(
        a_monster >= 10_000 && b_monster >= 10_000,
        "SVD-012: room copies are NPC ids"
    );
    let c_seen = zone_barrier(&mut c_bot, c_id).await;
    assert!(
        !c_seen
            .iter()
            .any(|message| matches!(message, S::EntitySpawn(spawn) if spawn.id == a_id || spawn.id == b_id))
    );

    // Hearing: `say` (distance) and `shout` (zone) stay in the room.
    for channel in [ChatChannel::Say, ChatChannel::Shout] {
        a_bot.send_chat(say(channel, "only here")).unwrap();
        message(&mut a_bot, |message| {
            matches!(message, S::ChatReceive(_)).then_some(())
        })
        .await;
        assert!(!heard(&zone_barrier(&mut b_bot, b_id).await), "{channel:?}");
        assert!(!heard(&zone_barrier(&mut c_bot, c_id).await), "{channel:?}");
    }

    // Striking and affecting: the other room's player is not in this zone task at all.
    for target in [b_id, c_id] {
        server
            .test_combat_in_room(
                WORLD,
                1,
                1,
                CombatTestCommand::Strike {
                    attacker: a_id,
                    target,
                },
            )
            .await;
    }
    for (room, player) in [(2, b_id), (0, c_id)] {
        match server
            .test_combat_in_room(WORLD, 1, room, CombatTestCommand::PlayerVitals(player))
            .await
        {
            Some(CombatTestReply::PlayerVitals { hp, .. }) => assert_eq!(hp, 100, "room {room}"),
            other => panic!("room {room}: {other:?}"),
        }
    }
    a_bot.attack_start(b_id).unwrap();
    a_bot.attack_start(c_id).unwrap();
    world.tick(5).await.unwrap();
    for seen in [
        zone_barrier(&mut b_bot, b_id).await,
        zone_barrier(&mut c_bot, c_id).await,
    ] {
        assert!(
            !seen
                .iter()
                .any(|message| matches!(message, S::AttackResult(_) | S::Death(_))),
            "{seen:?}"
        );
    }

    // A kill in room 1 leaves room 2's and room 0's copies alive.
    let killed = server
        .test_combat_in_room(WORLD, 1, 1, CombatTestCommand::Kill(a_monster))
        .await;
    assert!(matches!(killed, Some(CombatTestReply::Applied)), "{killed:?}");
    for (room, monster) in [(2, b_monster), (0, c_monster)] {
        match server
            .test_combat_in_room(WORLD, 1, room, CombatTestCommand::Inspect(monster))
            .await
        {
            Some(CombatTestReply::Npc { hp, .. }) => assert!(hp > 0, "room {room}"),
            other => panic!("room {room}: {other:?}"),
        }
    }
    let seen = zone_barrier(&mut b_bot, b_id).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, S::EntityDespawn(gone) if gone.id == b_monster))
    );
    world.end().await;
}

/// T-ROM-03 (ROM-005): the return place is stored as the player moves in and stays its saved location while it plays
/// in the room; a disconnect and return lands it in the same room; after the room's end it is at the return place and
/// the return is gone (its saves move it again); and a server restart during play brings it back to the return place
/// with nothing gained or lost.
#[tokio::test]
async fn t_rom_03_a_room_player_returns_to_where_it_stood() {
    let _timed = Timed::start("t_rom_03");
    let world = World::start_restartable(content(), |_| ()).await;
    let amber = world.player(Seed::new("Amber").at(8.0, 9.0).money(55)).await;
    let (mut bot, _, _) = world.join("Amber", amber).await;
    let server = world.server();
    let room = server.open_room_for_test(WORLD, 1, None).await.unwrap();
    server
        .enter_room_for_test(WORLD, "Amber", 1, room, 1)
        .await
        .unwrap();
    let (change, _) = moved(&mut bot).await;
    assert_eq!(change.position, [6.0, 0.0, 6.0], "ROM-014: the team's bind point");
    let at_home = |state: &CharacterState| (state.zone, state.position);
    assert_eq!(at_home(&world.saved(amber).await), (1, [8.0, 0.0, 9.0]));

    // A disconnect during play, and a return into the same room; the saved location stays the return place.
    drop(bot);
    world.released("Amber").await;
    assert_eq!(at_home(&world.saved(amber).await), (1, [8.0, 0.0, 9.0]));
    let (mut bot, _, _) = world.rejoin("Amber", amber).await;
    assert_eq!(server.resident_room_for_test(WORLD, "Amber"), Some((1, room)));

    // The room ends: back at the return place, in room 0.
    assert_eq!(server.end_room_for_test(WORLD, 1, room).await, Ok(1));
    let (change, _) = moved(&mut bot).await;
    assert_eq!((change.zone, change.position), (1, [8.0, 0.0, 9.0]));
    assert_eq!(server.resident_room_for_test(WORLD, "Amber"), Some((1, 0)));
    assert!(!server.room_open_for_test(WORLD, 1, room));
    // The return is gone: a move is saved again.
    server
        .place_character_for_test(amber, 1, [14.0, 0.0, 14.0], 0.0)
        .await
        .unwrap();
    drop(bot);
    world.released("Amber").await;
    assert_eq!(at_home(&world.saved(amber).await), (1, [14.0, 0.0, 14.0]));

    // A restart during play: back at the return place, nothing gained or lost.
    let (mut bot, _, _) = world.rejoin("Amber", amber).await;
    let before = world.saved(amber).await;
    let server = world.server();
    let room = server.open_room_for_test(WORLD, 1, None).await.unwrap();
    server
        .enter_room_for_test(WORLD, "Amber", 1, room, 1)
        .await
        .unwrap();
    moved(&mut bot).await;
    drop(bot);
    let world = world.restart().await;
    let after = world.saved(amber).await;
    assert_eq!(at_home(&after), (1, [14.0, 0.0, 14.0]));
    assert_eq!(
        (after.experience, after.money, after.level),
        (before.experience, before.money, before.level)
    );
    let (_bot, _, entry) = world.rejoin("Amber", amber).await;
    assert_eq!(entry.entered.zone, 1);
    assert_eq!(
        world.server().resident_room_for_test(WORLD, "Amber"),
        Some((1, 0))
    );
    assert_eq!(at_home(&world.saved(amber).await), (1, [14.0, 0.0, 14.0]));
    world.end().await;
}

/// ROM-004 (Q-2651): room 0 of a zone an event with `only_rooms` names refuses a respawn and a walked-in warp from
/// elsewhere, and lets a GM's `zone` in; binding in a room is refused (`not_allowed`), in room 0 it is not.
#[tokio::test]
async fn rom_004_room_0_of_an_event_zone_refuses_ordinary_entry_and_rooms_refuse_binding() {
    let _timed = Timed::start("rom_004");
    let world = World::start(content()).await;
    let server = world.server();
    assert!(server.set_only_rooms_for_test(WORLD, &[2]));

    // A respawn into zone 2 is refused; the character stays dead where it is.
    let fallen = world.player(Seed::new("Fallen").at(8.0, 8.0)).await;
    let (mut bot, entity, _) = world.join("Fallen", fallen).await;
    world.zone(CombatTestCommand::Kill(entity)).await;
    bot.respawn_request().unwrap();
    let refusal = message_ticked(&world, &mut bot, |message| match message {
        S::SystemMessage(line) => Some(line.text),
        _ => None,
    })
    .await;
    assert_eq!(refusal, "war.room.not_open");
    assert_eq!(server.resident_room_for_test(WORLD, "Fallen"), Some((1, 0)));

    // A walked-in warp to zone 2 is refused.
    let walker = world.player(Seed::new("Walker").at(18.8, 20.0)).await;
    let (mut walker_bot, walker_id, _) = world.join("Walker", walker).await;
    world.tick(20).await.unwrap();
    walker_bot
        .move_input(cs_bot::proto::MoveInput {
            seq: 1,
            tick: u32::MAX,
            position: [19.6, 0.0, 20.0],
            heading: 0.0,
            mode: cs_bot::proto::MoveMode::Walk,
            speed: None,
        })
        .unwrap();
    world.tick(20).await.unwrap();
    let seen = zone_barrier(&mut walker_bot, walker_id).await;
    assert!(
        !seen.iter().any(|message| matches!(message, S::ZoneChange(_))),
        "{seen:?}"
    );

    // A GM's move is exempt.
    let gm = world
        .player(Seed::new("Keeper").at(8.0, 8.0).gm(GmLevel::GameMaster))
        .await;
    let (mut gm_bot, gm_id, _) = world.join("Keeper", gm).await;
    gm_bot.gm_command("zone 2").unwrap();
    let (change, _) = moved(&mut gm_bot).await;
    assert_eq!(change.zone, 2);

    // Without the event, the same respawn goes through.
    assert!(server.set_only_rooms_for_test(WORLD, &[]));
    bot.respawn_request().unwrap();
    let (change, _) = moved(&mut bot).await;
    assert_eq!(change.zone, 2);
    // And the warp: out of its area and back in.
    for (seq, x) in [(2, 18.8), (3, 19.6)] {
        walker_bot
            .move_input(cs_bot::proto::MoveInput {
                seq,
                tick: u32::MAX,
                position: [x, 0.0, 20.0],
                heading: 0.0,
                mode: cs_bot::proto::MoveMode::Walk,
                speed: None,
            })
            .unwrap();
        world.tick(20).await.unwrap();
    }
    let change = message_ticked(&world, &mut walker_bot, |message| match message {
        S::ZoneChange(change) => Some(change),
        _ => None,
    })
    .await;
    assert_eq!(change.zone, 2);

    // Binding: refused in a room, allowed in room 0.
    gm_bot.gm_command("zone 1").unwrap();
    moved(&mut gm_bot).await;
    let room = server.open_room_for_test(WORLD, 1, None).await.unwrap();
    server
        .enter_room_for_test(WORLD, "Keeper", 1, room, 0)
        .await
        .unwrap();
    moved(&mut gm_bot).await;
    gm_bot.gm_command("bind 3").unwrap();
    let result = message(&mut gm_bot, |message| match message {
        S::GmResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert!(!result.ok, "{result:?}");
    assert_eq!(server.end_room_for_test(WORLD, 1, room).await, Ok(1));
    moved(&mut gm_bot).await;
    gm_bot.gm_command("bind 3").unwrap();
    let result = message(&mut gm_bot, |message| match message {
        S::GmResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert!(result.ok, "{result:?}");
    let _ = gm_id;
    world.end().await;
}

/// ROM-003: a room nobody enters closes once it has been empty for `room_events.empty_seconds` of the world's clock,
/// and its number is free again; a zone that is not hosted opens no room (ROM-006).
#[tokio::test]
async fn rom_003_an_empty_room_closes_and_rom_006_an_unknown_zone_opens_none() {
    let _timed = Timed::start("rom_003_empty");
    let world = World::start(content().part("room_events", "empty_seconds = 5\n")).await;
    let server = world.server();
    assert!(server.open_room_for_test(WORLD, 99, None).await.is_err());
    let room = server.open_room_for_test(WORLD, 1, None).await.unwrap();
    assert!(server.pump_rooms_for_test().await);
    world.advance(Duration::from_secs(4)).await.unwrap();
    assert!(server.pump_rooms_for_test().await);
    assert!(server.room_open_for_test(WORLD, 1, room));
    world.advance(Duration::from_secs(2)).await.unwrap();
    assert!(server.pump_rooms_for_test().await);
    assert!(!server.room_open_for_test(WORLD, 1, room));
    world.end().await;
}

/// ROM-006: a room whose zone stops frees its number; its player hears `RoomEventState { none, failed }` and is
/// disconnected (the interim) at its return place, which it loads at next, in room 0.
#[tokio::test]
async fn rom_006_a_room_whose_zone_stops_sends_its_player_back() {
    let _timed = Timed::start("rom_006");
    let world = World::start(content()).await;
    let amber = world.player(Seed::new("Amber").at(8.0, 9.0)).await;
    let (mut bot, _, _) = world.join("Amber", amber).await;
    let server = world.server();
    let room = server.open_room_for_test(WORLD, 1, None).await.unwrap();
    server
        .enter_room_for_test(WORLD, "Amber", 1, room, 1)
        .await
        .unwrap();
    moved(&mut bot).await;
    assert!(server.fail_room_for_test(WORLD, 1, room).await);
    assert!(!server.room_open_for_test(WORLD, 1, room));
    let failed = message(&mut bot, |message| match message {
        S::RoomEventState(state) => Some(state),
        _ => None,
    })
    .await;
    assert_eq!(
        (failed.phase, failed.code),
        (
            cs_bot::proto::RoomEventPhase::None,
            cs_bot::proto::WkcCode::Failed
        )
    );
    // The session ends (part 1's interim): the client hears its disconnect.
    timeout(WATCHDOG, async { while bot.recv().await.is_ok() {} })
        .await
        .expect("the session stayed open");
    drop(bot);
    world.released("Amber").await;
    let (_bot, _, entry) = world.rejoin("Amber", amber).await;
    assert_eq!(entry.entered.zone, 1);
    assert_eq!(server.resident_room_for_test(WORLD, "Amber"), Some((1, 0)));
    let saved = world.saved(amber).await;
    assert_eq!((saved.zone, saved.position), (1, [8.0, 0.0, 9.0]));
    world.end().await;
}

/// The next `GmResult` `bot` is sent.
async fn gm(bot: &mut Bot, line: &str) -> cs_bot::proto::GmResult {
    bot.gm_command(line).unwrap();
    message(bot, |message| match message {
        S::GmResult(result) => Some(result),
        _ => None,
    })
    .await
}

/// ROM-041, ROM-004A, ROM-043: a GM's `room enter` opens a free number and goes in as an onlooker; `room list` and the
/// status line name the open rooms as `<zone>/<room>`; `room end` moves everyone out and closes the room; a GM's
/// `goto` to a player in a room follows into it; a GM's `summon` of a player out of a room takes it out for good (its
/// stored return goes, as giving up does).
#[tokio::test]
async fn rom_041_gm_room_commands_goto_summon_and_rom_043_status() {
    let _timed = Timed::start("rom_041");
    let world = World::start(content()).await;
    let keeper = world
        .player(Seed::new("Keeper").at(8.0, 8.0).gm(GmLevel::Administrator))
        .await;
    let amber = world.player(Seed::new("Amber").at(9.0, 9.0)).await;
    let (mut gm_bot, _, _) = world.join("Keeper", keeper).await;
    let (mut a_bot, _, _) = world.join("Amber", amber).await;
    let server = world.server();

    assert!(gm(&mut gm_bot, "room list").await.ok);
    let entered = gm(&mut gm_bot, "room enter 1 2").await;
    assert!(entered.ok, "{entered:?}");
    moved(&mut gm_bot).await;
    assert_eq!(server.resident_room_for_test(WORLD, "Keeper"), Some((1, 2)));
    let listed = gm(&mut gm_bot, "room list").await;
    assert!(listed.text.contains("1/2 ready players"), "{listed:?}");
    assert!(listed.text.contains("seats 1"), "{listed:?}");
    let status = server.status().expect("the status report").to_string();
    assert!(status.contains("zone 1/2 characters"), "{status}");
    assert!(!gm(&mut gm_bot, "room end 1 1").await.ok, "room 1 is not open");
    let ended = gm(&mut gm_bot, "room end 1 2").await;
    assert!(ended.ok, "{ended:?}");
    let (change, _) = moved(&mut gm_bot).await;
    assert_eq!((change.zone, change.position), (1, [8.0, 0.0, 8.0]));
    assert_eq!(server.resident_room_for_test(WORLD, "Keeper"), Some((1, 0)));

    // `goto` into a room, and `summon` out of it.
    let room = server.open_room_for_test(WORLD, 1, None).await.unwrap();
    server
        .enter_room_for_test(WORLD, "Amber", 1, room, 1)
        .await
        .unwrap();
    moved(&mut a_bot).await;
    assert!(gm(&mut gm_bot, "goto Amber").await.ok);
    moved(&mut gm_bot).await;
    assert_eq!(server.resident_room_for_test(WORLD, "Keeper"), Some((1, room)));
    assert!(gm(&mut gm_bot, "zone 2").await.ok);
    moved(&mut gm_bot).await;
    assert!(gm(&mut gm_bot, "summon Amber").await.ok);
    let (change, _) = moved(&mut a_bot).await;
    assert_eq!(change.zone, 2);
    assert_eq!(server.resident_room_for_test(WORLD, "Amber"), Some((2, 0)));
    drop(a_bot);
    world.released("Amber").await;
    assert_eq!(
        world.saved(amber).await.zone,
        2,
        "the return place no longer holds the location"
    );
    world.end().await;
}

/// ROM-012, ROM-042: a `RoomEventJoin` always gets one `RoomEventState`: with no sign-up open, a join is `not_open`
/// and a leave `nothing`.
#[tokio::test]
async fn rom_012_a_join_without_a_sign_up_is_not_open_and_a_leave_nothing() {
    let _timed = Timed::start("rom_012_not_open");
    let world = World::start(content()).await;
    let amber = world.player(Seed::new("Amber").at(8.0, 9.0)).await;
    let (mut bot, _, _) = world.join("Amber", amber).await;
    for (join, code) in [
        (true, cs_bot::proto::WkcCode::NotOpen),
        (false, cs_bot::proto::WkcCode::Nothing),
    ] {
        bot.send(cs_bot::proto::ClientMessage::RoomEventJoin(
            cs_bot::proto::RoomEventJoin { event: 4, join },
        ))
        .unwrap();
        let state = message(&mut bot, |message| match message {
            S::RoomEventState(state) => Some(state),
            _ => None,
        })
        .await;
        assert_eq!(
            (state.event, state.phase, state.code),
            (4, cs_bot::proto::RoomEventPhase::None, code)
        );
    }
    world.end().await;
}

/// Event 4 (`teams`, nations 1 and 2, brackets 1–10 and 11–20, teams of 1 to 2) and event 5 (`squad`, nation 1) in
/// zone 1; at most `max` rooms in the world.
fn event_content(max: u16) -> Content {
    content().part(
        "room_events",
        &format!(
            "max = {max}\n\n[[room_event]]\nid = 4\nname = 'event.border'\nzone = 1\nstyle = 'teams'\n\
             nations = [1, 2]\nbrackets = [[1, 10], [11, 20]]\ndecide = ['score']\nteam_min = 1\nteam_max = 2\n\
             min_points = 0\n\n[[room_event]]\nid = 5\nname = 'event.squad'\nzone = 1\nstyle = 'squad'\nnations = [1]\n\
             brackets = [[1, 83]]\ndecide = ['cleared']\nteam_min = 1\nteam_max = 4\n"
        ),
    )
}

/// The `RoomEventState` a join or leave of `event` answers.
async fn joined(bot: &mut Bot, event: u16, join: bool) -> cs_bot::proto::RoomEventState {
    bot.send(cs_bot::proto::ClientMessage::RoomEventJoin(
        cs_bot::proto::RoomEventJoin { event, join },
    ))
    .unwrap();
    message(bot, |message| match message {
        S::RoomEventState(state) => Some(state),
        _ => None,
    })
    .await
}

/// ROM-011, ROM-012, ROM-041: a join before a sign-up is `not_open`; GM `room start` opens one and a second is
/// `in_progress`; the refusals come in ROM-012's order (`dead`, `other_nation`, `level`, `busy` when signed up for
/// another event, `already`, `full` when the nation's list holds `team_max` × free rooms); a leave takes the player off
/// and a second leave is `nothing`; a join answers the count and the seconds left.
#[tokio::test]
async fn rom_012_joining_refuses_in_order_and_counts() {
    let _timed = Timed::start("rom_012_joining");
    let world = World::start(event_content(1)).await;
    let gm_id = world.player(Seed::new("Keeper").gm(GmLevel::Administrator)).await;
    let (mut keeper, _, _) = world.join("Keeper", gm_id).await;
    let mut bots = Vec::new();
    for (name, nation, level, hp) in [
        ("Amber", 1u8, 1u16, 100u32),
        ("Birch", 1, 2, 100),
        ("Cedar", 1, 3, 100),
        ("Fallen", 1, 1, 0),
        ("Other", 3, 1, 100),
        ("Elder", 1, 30, 100),
    ] {
        let id = world
            .player(Seed {
                nation,
                level,
                hp,
                ..Seed::new(name)
            })
            .await;
        bots.push(world.join(name, id).await.0);
    }
    let [amber, birch, cedar, fallen, other, elder] = &mut bots[..] else {
        unreachable!()
    };
    use cs_bot::proto::{RoomEventPhase as P, WkcCode as W};
    assert_eq!(joined(amber, 4, true).await.code, W::NotOpen);
    let opened = gm(&mut keeper, "room start 4 60").await;
    assert!(opened.ok, "{opened:?}");
    assert!(!gm(&mut keeper, "room start 4").await.ok, "in_progress");
    assert!(gm(&mut keeper, "room start 5").await.ok);

    assert_eq!(joined(fallen, 4, true).await.code, W::Dead);
    assert_eq!(joined(other, 4, true).await.code, W::OtherNation);
    assert_eq!(joined(elder, 4, true).await.code, W::Level);
    let first = joined(amber, 4, true).await;
    assert_eq!((first.phase, first.code, first.joined), (P::SignUp, W::Ok, 1));
    assert!(
        first.seconds.is_some_and(|seconds| (1..=60).contains(&seconds)),
        "{first:?}"
    );
    assert_eq!(
        joined(amber, 5, true).await.code,
        W::Busy,
        "signed up for another event"
    );
    assert_eq!(joined(amber, 4, true).await.code, W::Already);
    assert_eq!(joined(birch, 4, true).await.joined, 2);
    assert_eq!(
        joined(cedar, 4, true).await.code,
        W::Full,
        "team_max 2 × 1 free room"
    );
    let left = joined(birch, 4, false).await;
    assert_eq!((left.phase, left.code), (P::None, W::Ok));
    assert_eq!(joined(birch, 4, false).await.code, W::Nothing);
    assert_eq!(joined(cedar, 4, true).await.code, W::Ok);
    world.end().await;
}

/// ROM-013, ROM-014, ROM-015, ROM-041: GM `room form` ends the sign-up: a nation alone is `too_few`, two nations form
/// a room, opened and then filled: each player moves in by a `ZoneChange` naming zone 1 to its team's arrival, into
/// a party of its team; a room party cannot be left (`not_allowed`).
#[tokio::test]
async fn rom_013_forming_moves_the_teams_in() {
    let _timed = Timed::start("rom_013_forming");
    let world = World::start(event_content(4)).await;
    let gm_id = world.player(Seed::new("Keeper").gm(GmLevel::Administrator)).await;
    let (mut keeper, _, _) = world.join("Keeper", gm_id).await;
    let mut bots = Vec::new();
    for (name, nation) in [("Amber", 1u8), ("Birch", 1), ("Ruby", 2)] {
        let id = world
            .player(Seed {
                nation,
                ..Seed::new(name).at(8.0, 9.0)
            })
            .await;
        bots.push(world.join(name, id).await.0);
    }
    use cs_bot::proto::{RoomEventPhase as P, WkcCode as W};
    // One nation only: cancelled, `too_few`.
    assert!(gm(&mut keeper, "room start 4").await.ok);
    assert_eq!(joined(&mut bots[0], 4, true).await.code, W::Ok);
    assert!(gm(&mut keeper, "room form 4").await.ok);
    let cancelled = message(&mut bots[0], |message| match message {
        S::RoomEventState(state) => Some(state),
        _ => None,
    })
    .await;
    assert_eq!((cancelled.phase, cancelled.code), (P::None, W::TooFew));

    // Two nations: one room (team_max 2: Amber and Birch against Ruby).
    assert!(gm(&mut keeper, "room start 4").await.ok);
    for bot in &mut bots {
        assert_eq!(joined(bot, 4, true).await.code, W::Ok);
    }
    let formed = gm(&mut keeper, "room form 4").await;
    assert!(formed.ok && formed.text.contains("1 rooms"), "{formed:?}");
    let server = world.server();
    for _ in 0..4 {
        assert!(server.pump_rooms_for_test().await);
        world.tick(1).await.unwrap();
    }
    for (index, name) in ["Amber", "Birch", "Ruby"].into_iter().enumerate() {
        let (change, _) = moved(&mut bots[index]).await;
        assert_eq!(change.zone, 1, "{name}");
        let (zone, room) = server.resident_room_for_test(WORLD, name).expect(name);
        assert_eq!((zone, room), (1, 1), "{name}");
    }
    // ROM-015: Amber and Birch are a party, which cannot be left in the room.
    bots[1].party_leave().unwrap();
    let result = message(&mut bots[1], |message| match message {
        S::PartyResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert_eq!(result.code, cs_bot::proto::PartyCode::NotAllowed);

    // The room ends: the party made for it is dissolved on the way out with `event_over` (Q-2675).
    assert!(gm(&mut keeper, "room end 1 1").await.ok);
    for (index, name) in ["Amber", "Birch"].into_iter().enumerate() {
        assert_eq!(
            moved_disbanded(&mut bots[index]).await,
            cs_bot::proto::PartyDisbandedReason::EventOver,
            "{name}"
        );
    }
    world.end().await;
}

/// The reason of the `PartyDisbanded` `bot` hears around its next move: before the `ZoneChange`, while loading the
/// zone or after it.
async fn moved_disbanded(bot: &mut Bot) -> cs_bot::proto::PartyDisbandedReason {
    let disband = |message: &S| match message {
        S::PartyDisbanded(disbanded) => Some(disbanded.reason),
        _ => None,
    };
    let seen = until(bot, |message| matches!(message, S::ZoneChange(_))).await;
    let Some(S::ZoneChange(change)) = seen.last() else {
        unreachable!("until ends on a ZoneChange")
    };
    let early = seen.iter().find_map(disband);
    let entry = bot.zone_ready(change.zone).await.unwrap();
    match early.or_else(|| entry.party_events.iter().find_map(disband)) {
        Some(reason) => reason,
        None => message(bot, |message| disband(&message)).await,
    }
}

/// ROM-005 (Q-2669): a move into a room waits for its return-place write without holding the zone it leaves: while
/// the write is held the zone ticks and the player is still in room 0; once it completes the player moves in.
#[tokio::test]
async fn rom_005_q_2669_a_queued_return_write_never_holds_the_zone() {
    let _timed = Timed::start("rom_005_queued");
    let world = World::start(content()).await;
    let amber = world.player(Seed::new("Amber").at(8.0, 9.0)).await;
    let (mut bot, _, _) = world.join("Amber", amber).await;
    let server = world.server();
    let room = server.open_room_for_test(WORLD, 1, None).await.unwrap();
    world.zone(CombatTestCommand::HoldRoomEntries(true)).await;
    let enter = server.enter_room_for_test(WORLD, "Amber", 1, room, 1);
    let meanwhile = async {
        for _ in 0..3 {
            tokio::task::yield_now().await;
            timeout(Duration::from_secs(5), world.tick(1))
                .await
                .expect("the zone held its tick")
                .unwrap();
        }
        assert_eq!(server.resident_room_for_test(WORLD, "Amber"), Some((1, 0)));
        world.zone(CombatTestCommand::HoldRoomEntries(false)).await;
    };
    let (entered, ()) = tokio::join!(enter, meanwhile);
    entered.unwrap();
    moved(&mut bot).await;
    assert_eq!(server.resident_room_for_test(WORLD, "Amber"), Some((1, room)));
    world.end().await;
}

/// ROM-011: a server started inside a scheduled sign-up's time opens it with the time left: a join is accepted with at
/// most the rest of `sign_up_seconds` to go.
#[tokio::test]
async fn rom_011_a_server_started_inside_a_scheduled_sign_up_opens_it() {
    let _timed = Timed::start("rom_011_schedule");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    // The sign-up began two minutes ago, realm time being UTC here.
    let began = now - 120;
    let weekday = ((began / 86_400 + 4) % 7) as u8;
    let minute = began % 86_400 / 60;
    let schedule = format!(
        "schedule = [{{ event = 4, weekdays = [{weekday}], start = '{:02}:{:02}' }}]\n",
        minute / 60,
        minute % 60
    );
    let content = event_content(4).part(
        "room_events",
        &format!(
            "{schedule}\n[[room_event]]\nid = 4\nname = 'event.border'\nzone = 1\nstyle = 'teams'\nnations = [1, 2]\n\
             brackets = [[1, 10]]\ndecide = ['score']\nsign_up_seconds = 600\n"
        ),
    );
    let world = World::start(content).await;
    let amber = world.player(Seed::new("Amber")).await;
    let (mut bot, _, _) = world.join("Amber", amber).await;
    assert!(world.server().pump_rooms_for_test().await);
    let state = joined(&mut bot, 4, true).await;
    assert_eq!(state.code, cs_bot::proto::WkcCode::Ok, "{state:?}");
    let left = state.seconds.unwrap();
    assert!(
        (420..=480).contains(&left),
        "{left} s left of 600, begun 120 s ago"
    );
    world.end().await;
}

/// Makes `leader` and each of `members` a party, through invitations and answers as clients do.
async fn party(leader: &mut Bot, leader_id: CharId, members: &mut [(&mut Bot, &str)]) {
    for (bot, name) in members.iter_mut() {
        leader
            .party_invite(cs_bot::proto::PartyInvite { name: (*name).into() })
            .unwrap();
        message(bot, |message| match message {
            S::PartyInvited(invite) => Some(invite),
            _ => None,
        })
        .await;
        bot.party_answer(cs_bot::proto::PartyAnswer {
            from: leader_id.0,
            accept: true,
            blocked: false,
        })
        .unwrap();
        message(bot, |message| match message {
            S::PartyInfo(info) => Some(info),
            _ => None,
        })
        .await;
    }
}

/// Events for the joining tests: 6 (`squad`, levels 1–10, teams of 1 to 4), 7 (`squad`, `party_only`, `team_min` 2)
/// and 8 (`teams`, `min_points` 50), all in zone 1; an NPC whose menu choice joins event 8 and an NPC whose talk runs
/// `room_event_join(8)`.
fn joining_content() -> Content {
    content()
        .part("quests_party", "")
        .file("profile/world/quests_party.toml", "[party]\ninvite_interval = 0.0\n")
        .part(
            "room_events",
            "max = 4\n\n[[room_event]]\nid = 6\nname = 'event.squad'\nzone = 1\nstyle = 'squad'\nnations = [1]\n\
             brackets = [[1, 10]]\ndecide = ['cleared']\nteam_min = 1\nteam_max = 4\n\n\
             [[room_event]]\nid = 7\nname = 'event.parties'\nzone = 1\nstyle = 'squad'\nnations = [1]\n\
             brackets = [[1, 10]]\ndecide = ['cleared']\nteam_min = 2\nteam_max = 4\nparty_only = true\n\n\
             [[room_event]]\nid = 8\nname = 'event.points'\nzone = 1\nstyle = 'teams'\nnations = [1, 2]\n\
             brackets = [[1, 10]]\ndecide = ['score']\nmin_points = 50\n",
        )
        .templates(
            "[[row]]\nid = 1\nnation = 2\n\n[[row]]\nid = 2\nnation = 2\n\n\
             [[row]]\nid = 3\nkind = 'npc'\nnation = 1\nrun_speed = 0.0\n\n\
             [[row]]\nid = 4\nkind = 'npc'\nnation = 1\nrun_speed = 0.0\n",
        )
        .combat(
            "[[row]]\nid = 1\naggression = 'peaceful'\n\n[[row]]\nid = 2\naggression = 'peaceful'\n\n\
             [[row]]\nid = 3\naggression = 'peaceful'\nmenu = 1\n\n\
             [[row]]\nid = 4\naggression = 'peaceful'\ntalk = 'event'\ntalk_arg = 1\n",
        )
        .file(
            "tables/npc_menus.toml",
            "[[row]]\nid = 1\nchoices = [{control = 'join', action = 'room_event', arg = 8}]\n",
        )
        .file(
            "events/global.csevt",
            "format = 1\n[[event]]\nid = 1\ndo = [{op = 'room_event_join', room_event = 8}]\n",
        )
        .zone(
            "[[spawn]]\ntemplate = 3\nposition = [6.0, 0.0, 5.0]\nheading = 0.0\n\
             [[spawn]]\ntemplate = 4\nposition = [5.0, 0.0, 6.0]\nheading = 0.0\n",
        )
}

/// ROM-012 (Q-2653): a squad leader's join signs up its whole party, all or none: the first member refused gives the
/// code and nobody is listed; `party_only` refuses a player without a party (`too_few`), a member who is not the leader
/// (`not_leader`) and a party below `team_min` (`too_few`); `min_points` refuses `not_enough_points`. Q-2675:
/// `party_only`'s codes come after `level` and before `busy`.
#[tokio::test]
async fn rom_012_q_2653_squad_parties_party_only_and_min_points() {
    let _timed = Timed::start("rom_012_parties");
    let world = World::start(joining_content()).await;
    let gm_id = world.player(Seed::new("Keeper").gm(GmLevel::Administrator)).await;
    let (mut keeper, _, _) = world.join("Keeper", gm_id).await;
    let amber = world.player(Seed::new("Amber")).await;
    let birch = world
        .player(Seed {
            level: 11,
            ..Seed::new("Birch")
        })
        .await;
    let cedar = world.player(Seed::new("Cedar")).await;
    let (mut a, _, _) = world.join("Amber", amber).await;
    let (mut b, _, _) = world.join("Birch", birch).await;
    let (mut c, _, _) = world.join("Cedar", cedar).await;
    use cs_bot::proto::WkcCode as W;
    for event in [6, 7, 8] {
        assert!(gm(&mut keeper, &format!("room start {event}")).await.ok);
    }
    assert_eq!(
        joined(&mut a, 7, true).await.code,
        W::TooFew,
        "party_only without a party"
    );
    assert_eq!(joined(&mut a, 8, true).await.code, W::NotEnoughPoints);

    party(&mut a, amber, &mut [(&mut b, "Birch")]).await;
    // Birch (level 11) is in no bracket: the leader's join is refused with Birch's code, and nobody is listed.
    assert_eq!(joined(&mut a, 6, true).await.code, W::Level);
    assert_eq!(joined(&mut a, 6, false).await.code, W::Nothing);
    // Q-2675: `level` comes before `party_only`'s `not_leader`.
    assert_eq!(joined(&mut b, 7, true).await.code, W::Level);

    // Without Birch, a party of Amber and Cedar: the leader signs up both.
    b.party_leave().unwrap();
    message(&mut b, |message| {
        matches!(message, S::PartyRemoved(_)).then_some(())
    })
    .await;
    message(&mut a, |message| {
        matches!(message, S::PartyDisbanded(_)).then_some(())
    })
    .await;
    party(&mut a, amber, &mut [(&mut c, "Cedar")]).await;
    let state = joined(&mut a, 6, true).await;
    assert_eq!((state.code, state.joined), (W::Ok, 2));
    assert_eq!(joined(&mut c, 6, true).await.code, W::Already);
    // Q-2675: `not_leader` comes before `busy` (Cedar is signed up for event 6).
    assert_eq!(joined(&mut c, 7, true).await.code, W::NotLeader);
    world.end().await;
}

/// ROM-012: the NPC menu action `room_event` (`arg` = the event) and the script verb `room_event_join(event)` join as
/// `RoomEventJoin` does, each answered with a `RoomEventState`.
#[tokio::test]
async fn rom_012_the_menu_action_and_the_script_verb_join() {
    let _timed = Timed::start("rom_012_menu_verb");
    let world = World::start(joining_content()).await;
    let gm_id = world.player(Seed::new("Keeper").gm(GmLevel::Administrator)).await;
    let (mut keeper, _, _) = world.join("Keeper", gm_id).await;
    let rich = |name| Seed {
        nation: 1,
        ..Seed::new(name).at(5.5, 5.5)
    };
    let amber = world.player(rich("Amber")).await;
    let birch = world.player(rich("Birch")).await;
    for id in [amber, birch] {
        let mut state = world.saved(id).await;
        state.standing.points = 60;
        world
            .storage()
            .save_character_state(id, state)
            .unwrap()
            .await
            .unwrap();
    }
    let (mut a, _, entry) = world.join("Amber", amber).await;
    let (mut b, _, _) = world.join("Birch", birch).await;
    let menu_npc = npc_of(&entry, 3);
    let talk_npc = npc_of(&entry, 4);
    use cs_bot::proto::{RoomEventPhase as P, WkcCode as W};
    assert!(gm(&mut keeper, "room start 8").await.ok);
    let state_of = |message| match message {
        S::RoomEventState(state) => Some(state),
        _ => None,
    };

    a.interact(menu_npc).unwrap();
    message(&mut a, |message| matches!(message, S::NpcMenu(_)).then_some(())).await;
    a.npc_menu_choice(menu_npc, 1, 0).unwrap();
    let state = message(&mut a, state_of).await;
    assert_eq!(
        (state.event, state.phase, state.code, state.joined),
        (8, P::SignUp, W::Ok, 1)
    );

    b.interact(talk_npc).unwrap();
    let state = message(&mut b, state_of).await;
    assert_eq!(
        (state.event, state.phase, state.code, state.joined),
        (8, P::SignUp, W::Ok, 2)
    );
    world.end().await;
}

/// ROM-021: those signed up hear their bracket's count when it changes, at most once a second of the world's clock.
#[tokio::test]
async fn rom_021_the_signed_up_hear_the_count_at_most_once_a_second() {
    let _timed = Timed::start("rom_021_counts");
    let world = World::start(event_content(4)).await;
    let gm_id = world.player(Seed::new("Keeper").gm(GmLevel::Administrator)).await;
    let (mut keeper, _, _) = world.join("Keeper", gm_id).await;
    let amber = world.player(Seed::new("Amber")).await;
    let birch = world.player(Seed::new("Birch")).await;
    let cedar = world.player(Seed::new("Cedar")).await;
    let (mut a, a_entity, _) = world.join("Amber", amber).await;
    let (mut b, _, _) = world.join("Birch", birch).await;
    let (mut c, _, _) = world.join("Cedar", cedar).await;
    let server = world.server();
    let counts = |seen: &[S]| -> Vec<u16> {
        seen.iter()
            .filter_map(|message| match message {
                S::RoomEventState(state) if state.phase == cs_bot::proto::RoomEventPhase::SignUp => {
                    Some(state.joined)
                }
                _ => None,
            })
            .collect()
    };
    assert!(gm(&mut keeper, "room start 4 120").await.ok);
    assert_eq!(joined(&mut a, 4, true).await.joined, 1);
    assert!(server.pump_rooms_for_test().await);
    assert_eq!(counts(&zone_barrier(&mut a, a_entity).await), [1]);
    // Two joins within the same second: one update, when the second has passed.
    assert_eq!(joined(&mut b, 4, true).await.joined, 2);
    assert_eq!(joined(&mut c, 4, true).await.joined, 3);
    assert!(server.pump_rooms_for_test().await);
    assert!(counts(&zone_barrier(&mut a, a_entity).await).is_empty());
    world.advance_storage_clock(Duration::from_secs(1));
    assert!(server.pump_rooms_for_test().await);
    assert_eq!(counts(&zone_barrier(&mut a, a_entity).await), [3]);
    // No change, no update.
    world.advance_storage_clock(Duration::from_secs(1));
    assert!(server.pump_rooms_for_test().await);
    assert!(counts(&zone_barrier(&mut a, a_entity).await).is_empty());
    world.end().await;
}

/// ROM-015: in a room, an invitation within the team is accepted at once: no question is shown.
#[tokio::test]
async fn rom_015_an_invitation_within_a_room_team_is_accepted_at_once() {
    let _timed = Timed::start("rom_015_invite");
    let world = World::start(content()).await;
    let amber = world.player(Seed::new("Amber").at(8.0, 9.0)).await;
    let birch = world.player(Seed::new("Birch").at(8.0, 9.0)).await;
    let (mut a, _, _) = world.join("Amber", amber).await;
    let (mut b, b_entity, _) = world.join("Birch", birch).await;
    let server = world.server();
    let room = server.open_room_for_test(WORLD, 1, None).await.unwrap();
    for (name, bot) in [("Amber", &mut a), ("Birch", &mut b)] {
        server.enter_room_for_test(WORLD, name, 1, room, 1).await.unwrap();
        moved(bot).await;
    }
    a.party_invite(cs_bot::proto::PartyInvite { name: "Birch".into() })
        .unwrap();
    let seen = until(&mut b, |message| matches!(message, S::PartyInfo(_))).await;
    assert!(
        !seen.iter().any(|message| matches!(message, S::PartyInvited(_))),
        "{seen:?}"
    );
    let _ = zone_barrier(&mut b, b_entity).await;
    world.end().await;
}

/// Event 9 (`teams`, nations 1 and 2, teams of 1, 10 minutes of play, respawn after 10 s) in zone 1.
fn play_content() -> Content {
    content().part(
        "room_events",
        "max = 4\n\n[[room_event]]\nid = 9\nname = 'event.play'\nzone = 1\nstyle = 'teams'\nnations = [1, 2]\n\
         brackets = [[1, 10]]\ndecide = ['score']\nteam_min = 1\nteam_max = 1\nminutes = 10\nrespawn_seconds = 10\n",
    )
}

/// The next `RoomEventState` `bot` is sent.
async fn room_state(bot: &mut Bot) -> cs_bot::proto::RoomEventState {
    message(bot, |message| match message {
        S::RoomEventState(state) => Some(state),
        _ => None,
    })
    .await
}

/// Amber (nation 1) and Ruby (nation 2) signed up for event 9 and formed into a room; each has been sent its
/// `ZoneChange`, and the room's number is given. The zones are not loaded yet.
async fn formed_pair(world: &World) -> (Bot, Bot, EntityId, Bot, u16) {
    let (keeper, a, amber, r, _, room) = formed_pair_with_ruby(world, [0, 0]).await;
    (keeper, a, amber, r, room)
}

/// [`formed_pair`], with Ruby's entity too, Amber and Ruby stored with `experience` first.
async fn formed_pair_with_ruby(
    world: &World,
    experience: [u64; 2],
) -> (Bot, Bot, EntityId, Bot, EntityId, u16) {
    let gm_id = world.player(Seed::new("Keeper").gm(GmLevel::Administrator)).await;
    let (mut keeper, _, _) = world.join("Keeper", gm_id).await;
    let amber = world.player(Seed::new("Amber").at(8.0, 9.0)).await;
    let ruby = world
        .player(Seed {
            nation: 2,
            ..Seed::new("Ruby").at(8.0, 9.0)
        })
        .await;
    for (id, experience) in [(amber, experience[0]), (ruby, experience[1])] {
        let mut state = world.saved(id).await;
        state.experience = experience;
        world
            .storage()
            .save_character_state(id, state)
            .unwrap()
            .await
            .unwrap();
    }
    let (mut a, a_entity, _) = world.join("Amber", amber).await;
    let (mut r, r_entity, _) = world.join("Ruby", ruby).await;
    assert!(gm(&mut keeper, "room start 9").await.ok);
    for bot in [&mut a, &mut r] {
        assert_eq!(joined(bot, 9, true).await.code, cs_bot::proto::WkcCode::Ok);
    }
    assert!(gm(&mut keeper, "room form 9").await.ok);
    let server = world.server();
    for _ in 0..4 {
        assert!(server.pump_rooms_for_test().await);
        world.tick(1).await.unwrap();
    }
    for bot in [&mut a, &mut r] {
        message(bot, |message| matches!(message, S::ZoneChange(_)).then_some(())).await;
    }
    (keeper, a, a_entity, r, r_entity, 1)
}

/// ROM-020, ROM-021: play starts once every room player has sent `ZoneReady`, and its players hear `RoomEventState
/// { playing }` with the play time left; with a player still loading, it starts 30 s of the world's clock after the
/// move.
#[tokio::test]
async fn rom_020_play_starts_when_all_are_in_or_30_s_after_the_move() {
    let _timed = Timed::start("rom_020_clock");
    use cs_bot::proto::RoomEventPhase as P;
    // Everyone in: play starts at the next turn.
    let world = World::start(play_content()).await;
    let (_keeper, mut a, _, mut r, _) = formed_pair(&world).await;
    a.zone_ready(1).await.unwrap();
    r.zone_ready(1).await.unwrap();
    assert!(world.server().pump_rooms_for_test().await);
    for bot in [&mut a, &mut r] {
        let state = room_state(bot).await;
        assert_eq!(state.phase, P::Playing);
        assert_eq!(state.seconds, Some(600));
        assert_eq!(state.scores.len(), 2);
    }
    world.end().await;

    // Ruby still loading: nothing until 30 s after the move.
    let world = World::start(play_content()).await;
    let (_keeper, mut a, a_entity, _r, _) = formed_pair(&world).await;
    a.zone_ready(1).await.unwrap();
    let server = world.server();
    assert!(server.pump_rooms_for_test().await);
    world.advance_storage_clock(Duration::from_secs(29));
    assert!(server.pump_rooms_for_test().await);
    let seen = zone_barrier(&mut a, a_entity).await;
    assert!(
        !seen.iter().any(|message| matches!(message, S::RoomEventState(_))),
        "{seen:?}"
    );
    world.advance_storage_clock(Duration::from_secs(1));
    assert!(server.pump_rooms_for_test().await);
    assert_eq!(room_state(&mut a).await.phase, P::Playing);
    world.end().await;
}

/// ROM-022: a player killed in a playing room respawns on request only once `respawn_seconds` (10) have passed on the
/// world's clock, and then at its team's arrival in the same room; an earlier request is kept and carried out then,
/// without a reply (Q-2677).
#[tokio::test]
async fn rom_022_a_room_respawn_waits_respawn_seconds_and_stays_in_the_room() {
    let _timed = Timed::start("rom_022_respawn");
    let world = World::start(play_content()).await;
    let (_keeper, mut a, amber, mut r, room) = formed_pair(&world).await;
    a.zone_ready(1).await.unwrap();
    r.zone_ready(1).await.unwrap();
    let server = world.server();
    assert!(server.pump_rooms_for_test().await);
    let kill = server
        .test_combat_in_room(WORLD, 1, room, CombatTestCommand::Kill(amber))
        .await;
    assert!(matches!(kill, Some(CombatTestReply::Applied)), "{kill:?}");
    let hp = || async {
        match server
            .test_combat_in_room(WORLD, 1, room, CombatTestCommand::PlayerVitals(amber))
            .await
        {
            Some(CombatTestReply::PlayerVitals { hp, .. }) => hp,
            other => panic!("{other:?}"),
        }
    };
    // Q-2677: a request at 5 s is kept, with no reply, and carried out at 10 s without a second one.
    world.advance_storage_clock(Duration::from_secs(5));
    a.respawn_request().unwrap();
    world.tick(1).await.unwrap();
    assert_eq!(server.resident_room_for_test(WORLD, "Amber"), Some((1, room)));
    assert_eq!(hp().await, 0, "too early");
    world.advance_storage_clock(Duration::from_secs(4));
    world.tick(1).await.unwrap();
    assert_eq!(hp().await, 0, "still too early at 9 s");
    world.advance_storage_clock(Duration::from_secs(1));
    world.tick(1).await.unwrap();
    let respawn = message(&mut a, |message| match message {
        S::Respawn(respawn) => Some(respawn),
        _ => None,
    })
    .await;
    assert_eq!(respawn.zone, 1);
    assert_eq!(respawn.position, [6.0, 0.0, 6.0], "the nation's bind point");
    assert_eq!(server.resident_room_for_test(WORLD, "Amber"), Some((1, room)));
    assert!(hp().await > 0);
    world.end().await;
}

/// T-ROM-06 (ROM-015, ROM-023): in a playing room the town command is refused (`not_allowed`) and a walked-in warp out
/// of the room does not move the player; `RoomEventJoin { join: false }` gives up: the player is sent back to its
/// return place, in room 0, and does not go back into the room when it logs in again. (Room parties, and that they
/// cannot be left, are `rom_013_forming_moves_the_teams_in`; invitations within a team, `rom_015`.)
#[tokio::test]
async fn t_rom_06_leaving_is_refused_and_giving_up_returns_the_player() {
    let _timed = Timed::start("t_rom_06");
    let world = World::start(play_content()).await;
    let (_keeper, mut a, amber_entity, mut r, room) = formed_pair(&world).await;
    a.zone_ready(1).await.unwrap();
    r.zone_ready(1).await.unwrap();
    let server = world.server();
    assert!(server.pump_rooms_for_test().await);
    assert_eq!(
        room_state(&mut a).await.phase,
        cs_bot::proto::RoomEventPhase::Playing
    );

    a.town_return(cs_bot::proto::TownReturn { seq: 3 }).unwrap();
    let town = message(&mut a, |message| match message {
        S::TownResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert_eq!((town.seq, town.code), (3, cs_bot::proto::TownCode::NotAllowed));

    // A walk into the warp area to zone 2 (at 20, 20) leaves Amber in the room.
    for (seq, x) in [(1u16, 14.0f32), (2, 19.6)] {
        world.advance_storage_clock(Duration::from_secs(0));
        a.move_input(cs_bot::proto::MoveInput {
            seq,
            tick: u32::MAX,
            position: [x, 0.0, if seq == 1 { 14.0 } else { 20.0 }],
            heading: 0.0,
            mode: cs_bot::proto::MoveMode::Run,
            speed: None,
        })
        .unwrap();
        world.tick(60).await.unwrap();
    }
    let seen = zone_barrier(&mut a, amber_entity).await;
    assert!(
        !seen.iter().any(|message| matches!(message, S::ZoneChange(_))),
        "{seen:?}"
    );
    assert_eq!(server.resident_room_for_test(WORLD, "Amber"), Some((1, room)));

    // Giving up: back to the return place, in room 0.
    let gave_up = joined(&mut a, 9, false).await;
    assert_eq!(
        (gave_up.phase, gave_up.code),
        (cs_bot::proto::RoomEventPhase::None, cs_bot::proto::WkcCode::Ok)
    );
    let (change, _) = moved(&mut a).await;
    assert_eq!((change.zone, change.position), (1, [8.0, 0.0, 9.0]));
    assert_eq!(server.resident_room_for_test(WORLD, "Amber"), Some((1, 0)));
    // No way back in.
    let amber = world
        .storage()
        .get_character_by_name(WORLD, "Amber")
        .unwrap()
        .await
        .unwrap()
        .unwrap()
        .id;
    drop(a);
    world.released("Amber").await;
    let (_a, _, _) = world.rejoin("Amber", amber).await;
    assert_eq!(server.resident_room_for_test(WORLD, "Amber"), Some((1, 0)));
    world.end().await;
}

/// Event 9 for results (ROM-025, ROM-030 to ROM-032): a one-minute play decided by `decide`, `kill_score` 2, the
/// monster (template 1) worth 3, a 5 s result, the room notices, and `room_event_reward`: a winner gets 100 money plus
/// its score and 50 plain experience, anyone else 10 money plus its kills (and 60 plain experience when offline). An
/// empty team loses after 5 s. Each level reached gives 3 stat points and 1 skill point.
const RESULT_RULES: &str = r#"
return {
    respawn_redirect = function(character)
        if character.zone == 1 then return 2 end
        return character.zone
    end,
    room_event_reward = function(event, character, outcome, bracket, tally)
        assert(event.id == 9 and bracket == 0)
        if outcome == "won" then
            return { points = 0, money = 100 + tally.score, items = {}, experience = 50, experience_percent = 0, plain = true }
        end
        local experience = 0
        if not character.online then experience = 60 end
        return { points = 0, money = 10 + tally.kills, items = {}, experience = experience, experience_percent = 0,
                 plain = true }
    end,
    level_rewards = function() return { stat_points = 3, skill_points = 1 } end,
}
"#;

fn result_content(decide: &str, extra: &str) -> Content {
    content().rules(RESULT_RULES).part(
        "room_events",
        &format!(
            "max = 4\nempty_seconds = 5\n\n[[room_event]]\nid = 9\nname = 'event.play'\nzone = 1\nstyle = 'teams'\n\
             nations = [1, 2]\nbrackets = [[1, 10]]\ndecide = [{decide}]\nteam_min = 1\nteam_max = 1\nminutes = 1\n\
             respawn_seconds = 10\nresult_seconds = 5\nkill_score = 2\nnpc_score = [{{ template = 1, score = 3 }}]\n\
             notices = {{ start = 'room.start', won = 'room.won', lost = 'room.lost', draw = 'room.draw' }}\n{extra}"
        ),
    )
}

/// The next `RoomEventState { decided }` `bot` is sent, past any `playing` ones.
async fn decided_state(bot: &mut Bot) -> cs_bot::proto::RoomEventState {
    message(bot, |message| match message {
        S::RoomEventState(state) if state.phase == cs_bot::proto::RoomEventPhase::Decided => Some(state),
        _ => None,
    })
    .await
}

/// The text of the next `Notice` `bot` is sent.
async fn notice_text(bot: &mut Bot) -> String {
    message(bot, |message| match message {
        S::Notice(notice) => notice.text,
        _ => None,
    })
    .await
}

async fn char_id(world: &World, name: &str) -> CharId {
    world
        .storage()
        .get_character_by_name(WORLD, name)
        .unwrap()
        .await
        .unwrap()
        .unwrap()
        .id
}

/// Both players of a formed pair in and play started; the monster of their room (template 1).
async fn playing_pair(world: &World) -> (Bot, Bot, EntityId, Bot, EntityId, u16, EntityId) {
    playing_pair_with(world, [0, 0]).await
}

/// [`playing_pair`], Amber and Ruby stored with `experience` first.
async fn playing_pair_with(
    world: &World,
    experience: [u64; 2],
) -> (Bot, Bot, EntityId, Bot, EntityId, u16, EntityId) {
    let (keeper, mut a, amber, mut r, ruby, room) = formed_pair_with_ruby(world, experience).await;
    let entry = a.zone_ready(1).await.unwrap();
    r.zone_ready(1).await.unwrap();
    assert!(world.server().pump_rooms_for_test().await);
    for bot in [&mut a, &mut r] {
        assert_eq!(
            room_state(bot).await.phase,
            cs_bot::proto::RoomEventPhase::Playing
        );
        assert_eq!(notice_text(bot).await, "room.start", "ROM-040");
    }
    (keeper, a, amber, r, ruby, room, npc_of(&entry, 1))
}

async fn kill_by(world: &World, room: u16, victim: EntityId, striker: EntityId) {
    let reply = world
        .server()
        .test_combat_in_room(WORLD, 1, room, CombatTestCommand::KillBy { victim, striker })
        .await;
    assert!(matches!(reply, Some(CombatTestReply::Applied)), "{reply:?}");
}

fn score_of(state: &cs_bot::proto::RoomEventState) -> Vec<(u8, i32)> {
    state
        .scores
        .iter()
        .map(|score| (score.nation, score.score))
        .collect()
}

/// Pumps the rooms, a turn of the world's clock at a time, until `bot` hears its `ZoneChange` out of the room; it then
/// arrives there and hears that the event is over for it (ROM-032, Q-2685).
async fn moved_out(world: &World, bot: &mut Bot) -> cs_bot::proto::ZoneChange {
    let change = move_out_change(world, bot).await;
    bot.zone_ready(change.zone).await.unwrap();
    let over = room_state(bot).await;
    assert_eq!(
        (over.phase, over.code),
        (cs_bot::proto::RoomEventPhase::None, cs_bot::proto::WkcCode::Ok),
        "Q-2685"
    );
    change
}

async fn move_out_change(world: &World, bot: &mut Bot) -> cs_bot::proto::ZoneChange {
    let server = world.server();
    for _ in 0..50 {
        world.advance_storage_clock(Duration::from_millis(250));
        assert!(server.pump_rooms_for_test().await);
        world.tick(1).await.unwrap();
        if let Ok(change) = tokio::time::timeout(Duration::from_millis(100), async {
            message(bot, |message| match message {
                S::ZoneChange(change) => Some(change),
                _ => None,
            })
            .await
        })
        .await
        {
            return change;
        }
    }
    panic!("never moved out of the room");
}

/// T-ROM-04 (ROM-025, ROM-030, ROM-021, ROM-040, ROM-031, ROM-032): Ruby's kill of the monster scores 3 for nation 2,
/// Amber's kill of Ruby `kill_score` 2 for nation 1; each change reaches the room. At the end of the time the strictly
/// higher score wins: the room hears `RoomEventState { decided }` with the winner and 5 s to go, and `won` or `lost`;
/// the rule's rewards are stored. After `result_seconds` both are back at their return places, Ruby (killed) alive.
#[tokio::test]
async fn t_rom_04_the_higher_score_wins_at_the_end_of_the_time() {
    let _timed = Timed::start("t_rom_04_score");
    use cs_bot::proto::RoomEventPhase as P;
    let world = World::start(result_content("'score'", "")).await;
    let (_keeper, mut a, amber, mut r, ruby, room, monster) = playing_pair(&world).await;
    let server = world.server();
    kill_by(&world, room, monster, ruby).await;
    assert!(server.pump_rooms_for_test().await);
    assert_eq!(score_of(&room_state(&mut a).await), [(1, 0), (2, 3)]);
    world.advance_storage_clock(Duration::from_secs(1));
    kill_by(&world, room, ruby, amber).await;
    assert!(server.pump_rooms_for_test().await);
    let state = room_state(&mut r).await;
    assert_eq!(
        (state.phase, score_of(&state)),
        (P::Playing, vec![(1, 0), (2, 3)])
    );
    let state = room_state(&mut r).await;
    assert_eq!(score_of(&state), [(1, 2), (2, 3)]);

    world.advance_storage_clock(Duration::from_secs(59));
    assert!(server.pump_rooms_for_test().await);
    for (bot, notice) in [(&mut a, "room.lost"), (&mut r, "room.won")] {
        let state = decided_state(bot).await;
        assert_eq!((state.winner, state.seconds), (Some(2), Some(5)));
        assert_eq!(score_of(&state), [(1, 2), (2, 3)]);
        assert_eq!(notice_text(bot).await, notice);
    }
    let change = moved_out(&world, &mut a).await;
    assert_eq!((change.zone, change.position), (1, [8.0, 0.0, 9.0]));
    moved_out(&world, &mut r).await;
    let (amber_id, ruby_id) = (char_id(&world, "Amber").await, char_id(&world, "Ruby").await);
    let (amber_saved, ruby_saved) = (world.saved(amber_id).await, world.saved(ruby_id).await);
    assert_eq!(
        (amber_saved.money, amber_saved.experience),
        (11, 0),
        "lost: 10 and 1 kill"
    );
    assert_eq!(
        (ruby_saved.money, ruby_saved.experience),
        (103, 50),
        "won: 100, score 3, 50 plain"
    );
    assert_eq!(server.resident_room_for_test(WORLD, "Ruby"), Some((1, 0)));
    match world.zone(CombatTestCommand::PlayerVitals(ruby)).await {
        CombatTestReply::PlayerVitals { hp, .. } => assert!(hp > 0, "ROM-032: the dead come back alive"),
        other => panic!("{other:?}"),
    }
    assert!(!server.room_open_for_test(WORLD, 1, room));
    world.end().await;
}

/// T-ROM-04 (ROM-030), ROM-032: 2 against 2 (each kills the other once, Ruby after her respawn) is a draw at the end of
/// the time: `draw` to both, each paid as not having won. Before the result the monster's blow lands; after it,
/// striking has stopped.
#[tokio::test]
async fn t_rom_04_a_tie_is_a_draw_and_striking_stops_at_the_result() {
    let _timed = Timed::start("t_rom_04_draw");
    let world = World::start(result_content("'score', 'more_kills'", "")).await;
    let (_keeper, mut a, amber, mut r, ruby, room, monster) = playing_pair(&world).await;
    let server = world.server();
    kill_by(&world, room, ruby, amber).await;
    world.advance_storage_clock(Duration::from_secs(10));
    r.respawn_request().unwrap();
    world.tick(1).await.unwrap();
    message(&mut r, |message| matches!(message, S::Respawn(_)).then_some(())).await;
    kill_by(&world, room, amber, ruby).await;
    let hp = || async {
        match server
            .test_combat_in_room(WORLD, 1, room, CombatTestCommand::PlayerVitals(ruby))
            .await
        {
            Some(CombatTestReply::PlayerVitals { hp, .. }) => hp,
            other => panic!("{other:?}"),
        }
    };
    let strike = || async {
        server
            .test_combat_in_room(
                WORLD,
                1,
                room,
                CombatTestCommand::FixedStrike {
                    attacker: monster,
                    target: ruby,
                    hp: 5,
                },
            )
            .await;
    };
    let before = hp().await;
    strike().await;
    assert_eq!(hp().await, before - 5, "the blow lands during play");

    world.advance_storage_clock(Duration::from_secs(50));
    assert!(server.pump_rooms_for_test().await);
    for bot in [&mut a, &mut r] {
        let state = decided_state(bot).await;
        assert_eq!((state.winner, score_of(&state)), (None, vec![(1, 2), (2, 2)]));
        assert_eq!(notice_text(bot).await, "room.draw");
    }
    world.tick(1).await.unwrap();
    let before = hp().await;
    strike().await;
    assert_eq!(hp().await, before, "ROM-032: striking stops at the result");
    moved_out(&world, &mut a).await;
    for name in ["Amber", "Ruby"] {
        assert_eq!(
            world.saved(char_id(&world, name).await).await.money,
            11,
            "{name}: a draw, 1 kill"
        );
    }
    world.end().await;
}

/// ROM-030, ROM-031: Ruby disconnects; with no player of nation 2 in the room for `empty_seconds` (5), nation 1 wins.
/// Ruby keeps her seat while away and is paid from storage as not having won.
#[tokio::test]
async fn rom_030_a_team_gone_for_empty_seconds_loses_and_the_absent_are_paid() {
    let _timed = Timed::start("rom_030_empty");
    let world = World::start(result_content("'score'", "")).await;
    let (_keeper, mut a, _, r, _, _, _) = playing_pair(&world).await;
    let server = world.server();
    drop(r);
    world.released("Ruby").await;
    assert!(server.pump_rooms_for_test().await);
    world.advance_storage_clock(Duration::from_secs(4));
    assert!(server.pump_rooms_for_test().await);
    world.advance_storage_clock(Duration::from_secs(1));
    assert!(server.pump_rooms_for_test().await);
    let state = decided_state(&mut a).await;
    assert_eq!(state.winner, Some(1));
    assert_eq!(notice_text(&mut a).await, "room.won");
    moved_out(&world, &mut a).await;
    let amber = world.saved(char_id(&world, "Amber").await).await;
    assert_eq!((amber.money, amber.experience), (100, 50));
    assert_eq!(world.saved(char_id(&world, "Ruby").await).await.money, 10);
    world.end().await;
}

/// ROM-030 `boss`: the last strike on the last living NPC of `boss` wins at once for the striker's team.
#[tokio::test]
async fn rom_030_the_boss_striker_wins_at_once() {
    let _timed = Timed::start("rom_030_boss");
    let world = World::start(result_content("'boss', 'score'", "boss = [1]\n")).await;
    let (_keeper, mut a, amber, _r, _, room, monster) = playing_pair(&world).await;
    kill_by(&world, room, monster, amber).await;
    assert!(world.server().pump_rooms_for_test().await);
    let state = room_state(&mut a).await;
    assert_eq!(
        (state.phase, state.winner),
        (cs_bot::proto::RoomEventPhase::Decided, Some(1))
    );
    assert_eq!(score_of(&state), [(1, 3), (2, 0)]);
    world.end().await;
}

/// T-ROM-05 (ROM-031), ROM-041 `room end <zone> <room> <nation>`: a GM decides the room for nation 1; Amber's reward
/// is committed and the zone stops before her character in memory or any message changes, as a server stopped between
/// the commit and the message would. Paying the room again finds both guard rows and writes nothing; after a restart
/// the reward is stored once: the stale save of the stop does not undo it.
#[tokio::test]
async fn t_rom_05_a_reward_is_paid_once_across_a_stop_after_its_commit() {
    let _timed = Timed::start("t_rom_05");
    let world = World::start_restartable(result_content("'score'", ""), |_| ()).await;
    let (mut keeper, mut a, _, r, _, room, _) = playing_pair(&world).await;
    let server = world.server();
    let reply = server
        .test_combat_in_room(WORLD, 1, room, CombatTestCommand::DropRoomRewardReplies(true))
        .await;
    assert!(matches!(reply, Some(CombatTestReply::Applied)), "{reply:?}");
    let ended = gm(&mut keeper, &format!("room end 1 {room} 1")).await;
    assert!(ended.ok, "{ended:?}");
    assert!(server.pump_rooms_for_test().await);
    assert_eq!(room_state(&mut a).await.winner, Some(1));
    let amber = char_id(&world, "Amber").await;
    let mut paid = world.saved(amber).await;
    for _ in 0..100 {
        if paid.money == 100 {
            break;
        }
        world.tick(1).await.unwrap();
        paid = world.saved(amber).await;
    }
    assert_eq!((paid.money, paid.experience), (100, 50), "committed");
    assert_eq!(world.saved(char_id(&world, "Ruby").await).await.money, 10);
    assert_eq!(
        server.pay_room_again_for_test(WORLD, 1, room).await,
        Some((0, 2)),
        "paid before"
    );
    let again = world.saved(amber).await;
    assert_eq!(
        (again.money, again.experience),
        (100, 50),
        "nothing written twice"
    );
    assert_eq!(world.saved(char_id(&world, "Ruby").await).await.money, 10);
    drop((a, r, keeper));
    let world = world.restart().await;
    let after = world.saved(amber).await;
    assert_eq!((after.money, after.experience), (100, 50), "paid once");
    let (_a, _, entry) = world.rejoin("Amber", amber).await;
    assert_eq!(entry.entered.zone, 1);
    assert_eq!(world.saved(amber).await.money, 100);
    world.end().await;
}

/// ROM-031 `cost_percent` (Q-2684), ROM-041 `room end <zone> <room> <nation>`: a GM's `room end` for a nation that plays
/// no team there is refused; for nation 1 it is a normal result. The cost is taken first, as a percent of the level's
/// requirement (1,000): Amber (won, 10 %) goes from 500 to 400 and then gains her 50; Ruby (lost, 30 %) would fall below
/// the level's start and stops there, at 0, keeping her level.
#[tokio::test]
async fn rom_031_the_cost_is_taken_first_and_never_below_the_level() {
    let _timed = Timed::start("rom_031_cost");
    let content = result_content("'score'", "cost_percent = { won = 10, lost = 30 }\n").file(
        "tables/levels.toml",
        "[[row]]\nlevel=1\nexperience=1000\n[[row]]\nlevel=2\nexperience=3000",
    );
    let world = World::start(content).await;
    let (mut keeper, mut a, _, mut r, _, room, _) = playing_pair_with(&world, [500, 200]).await;
    let refused = gm(&mut keeper, &format!("room end 1 {room} 3")).await;
    assert!(!refused.ok, "{refused:?}");
    let ended = gm(&mut keeper, &format!("room end 1 {room} 1")).await;
    assert!(ended.ok, "{ended:?}");
    assert!(world.server().pump_rooms_for_test().await);
    for (bot, notice) in [(&mut a, "room.won"), (&mut r, "room.lost")] {
        assert_eq!(decided_state(bot).await.winner, Some(1));
        assert_eq!(notice_text(bot).await, notice);
    }
    moved_out(&world, &mut a).await;
    moved_out(&world, &mut r).await;
    let amber = world.saved(char_id(&world, "Amber").await).await;
    assert_eq!((amber.level, amber.experience, amber.money), (1, 450, 100));
    let ruby = world.saved(char_id(&world, "Ruby").await).await;
    assert_eq!((ruby.level, ruby.experience, ruby.money), (1, 0, 10));
    world.end().await;
}

/// ROM-040 (Q-2675): `sign_up` reaches everyone of a nation of the event whose level is in a bracket, not a player of
/// another level; a bracket cancelled at forming hears `cancelled`. The room's own notices are T-ROM-04's.
#[tokio::test]
async fn rom_040_sign_up_and_cancelled_reach_their_audience() {
    let _timed = Timed::start("rom_040_notices");
    let world = World::start(content().part(
        "room_events",
        "[[room_event]]\nid = 9\nname = 'event.play'\nzone = 1\nstyle = 'teams'\nnations = [1, 2]\n\
         brackets = [[1, 10]]\ndecide = ['score']\n\
         notices = { sign_up = 'room.sign_up', cancelled = 'room.cancelled' }\n",
    ))
    .await;
    let gm_id = world.player(Seed::new("Keeper").gm(GmLevel::Administrator)).await;
    let (mut keeper, _, _) = world.join("Keeper", gm_id).await;
    let amber = world.player(Seed::new("Amber")).await;
    let (mut a, _, _) = world.join("Amber", amber).await;
    let onyx = world
        .player(Seed {
            level: 11,
            ..Seed::new("Onyx")
        })
        .await;
    let (mut o, _, _) = world.join("Onyx", onyx).await;
    assert!(gm(&mut keeper, "room start 9").await.ok);
    assert_eq!(notice_text(&mut a).await, "room.sign_up");
    assert_eq!(joined(&mut a, 9, true).await.code, cs_bot::proto::WkcCode::Ok);
    assert!(gm(&mut keeper, "room form 9").await.ok);
    assert_eq!(notice_text(&mut a).await, "room.cancelled");
    let seen = session_barrier(&mut o).await;
    assert!(
        !seen.iter().any(|message| matches!(message, S::Notice(_))),
        "level 11 is in no bracket: {seen:?}"
    );
    world.end().await;
}

/// [`result_content`] with levels (level 1 needs 1,000, level 2 3,000) and the free point pools (stats 30 and 31).
fn level_content() -> Content {
    result_content("'score'", "")
        .file(
            "tables/levels.toml",
            "[[row]]\nlevel=1\nexperience=1000\n[[row]]\nlevel=2\nexperience=3000",
        )
        .file(
            "tables/stats.toml",
            "[[row]]\nid = 30\nkey = 'free_stat_points'\n[[row]]\nid = 31\nkey = 'free_skill_points'\n",
        )
}

/// A stored character's level and its free stat and skill points (stats 30 and 31).
fn level_and_points(state: &cs_storage::CharacterState) -> (u16, i32, i32) {
    let stat = |id| {
        state
            .stats
            .iter()
            .find(|stat| stat.id == id)
            .map_or(0, |stat| stat.value)
    };
    (state.level, stat(30), stat(31))
}

/// ROM-031, WLD-094: a reward that crosses a level stores the level's rewards in its own transaction, for a player in
/// the room and for one disconnected (paid from storage). The zone stops right after the commits, before anything in
/// memory changes; after a restart both are at level 2 with that level's stat and skill points.
#[tokio::test]
async fn rom_031_level_rewards_are_stored_with_the_reward() {
    let _timed = Timed::start("rom_031_levels");
    let world = World::start_restartable(level_content(), |_| ()).await;
    let (_keeper, mut a, _, r, _, room, _) = playing_pair_with(&world, [980, 980]).await;
    let server = world.server();
    let reply = server
        .test_combat_in_room(WORLD, 1, room, CombatTestCommand::DropRoomRewardReplies(true))
        .await;
    assert!(matches!(reply, Some(CombatTestReply::Applied)), "{reply:?}");
    drop(r);
    world.released("Ruby").await;
    for _ in 0..3 {
        assert!(server.pump_rooms_for_test().await);
        world.advance_storage_clock(Duration::from_secs(3));
    }
    assert!(server.pump_rooms_for_test().await);
    assert_eq!(decided_state(&mut a).await.winner, Some(1));
    let (amber, ruby) = (char_id(&world, "Amber").await, char_id(&world, "Ruby").await);
    for _ in 0..100 {
        if world.saved(amber).await.money == 100 && world.saved(ruby).await.money == 10 {
            break;
        }
        world.tick(1).await.unwrap();
    }
    let (amber_saved, ruby_saved) = (world.saved(amber).await, world.saved(ruby).await);
    assert_eq!(
        (amber_saved.money, amber_saved.experience),
        (100, 1_030),
        "won: 980 and 50"
    );
    assert_eq!(
        (ruby_saved.money, ruby_saved.experience),
        (10, 1_040),
        "lost offline: 980 and 60"
    );
    assert_eq!(level_and_points(&amber_saved), (2, 3, 1));
    assert_eq!(level_and_points(&ruby_saved), (2, 3, 1));
    drop(a);
    let world = world.restart().await;
    assert_eq!(
        level_and_points(&world.saved(amber).await),
        (2, 3, 1),
        "online, after the restart"
    );
    assert_eq!(
        level_and_points(&world.saved(ruby).await),
        (2, 3, 1),
        "offline, after the restart"
    );
    world.end().await;
}

/// ROM-031, ROM-041 (Q-2693): `room end` without a nation is refused while the decided room is still working out its
/// rewards; once they are queued it ends the room, and a player whose commit is still on its way moves once it is back. Amber's level from the reward is what memory keeps: her save on leaving holds the
/// stored level rewards once, not rolled again.
#[tokio::test]
async fn rom_041_a_room_paying_its_rewards_is_not_ended_under_them() {
    let _timed = Timed::start("rom_041_paying");
    let world = World::start(level_content()).await;
    let (mut keeper, mut a, _, mut r, _, room, _) = playing_pair_with(&world, [980, 0]).await;
    let server = world.server();
    assert!(server.hold_room_pay_for_test(WORLD, 1, room, true));
    assert!(gm(&mut keeper, &format!("room end 1 {room} 1")).await.ok);
    assert!(server.pump_rooms_for_test().await);
    for bot in [&mut a, &mut r] {
        assert_eq!(decided_state(bot).await.winner, Some(1));
    }
    let refused = gm(&mut keeper, &format!("room end 1 {room}")).await;
    assert!(!refused.ok && refused.text.contains("paying"), "{refused:?}");
    assert!(server.hold_room_pay_for_test(WORLD, 1, room, false));
    let (amber, ruby) = (char_id(&world, "Amber").await, char_id(&world, "Ruby").await);
    for _ in 0..100 {
        if world.saved(amber).await.money == 100 && world.saved(ruby).await.money == 10 {
            break;
        }
        world.tick(1).await.unwrap();
    }
    assert!(server.pump_rooms_for_test().await);
    let ended = gm(&mut keeper, &format!("room end 1 {room}")).await;
    assert!(ended.ok, "{ended:?}");
    moved_out(&world, &mut a).await;
    moved_out(&world, &mut r).await;
    drop(a);
    world.released("Amber").await;
    let saved = world.saved(amber).await;
    assert_eq!((saved.money, saved.experience), (100, 1_030));
    assert_eq!(level_and_points(&saved), (2, 3, 1), "the stored rewards, once");
    world.end().await;
}

/// [`ZONE`] with two rows of room 1 marked for stages: a monster (template 3) with `marks.stage` 5 and a bridge
/// (template 4) with `marks.stage` 7.
fn stage_zone() -> String {
    format!(
        "{ZONE}\n[[spawn]]\ntemplate = 3\nposition = [14.0, 0.0, 10.0]\nheading = 0.0\nroom = 1\nmarks = {{ stage = 5 }}\n\n\
         [[spawn]]\ntemplate = 4\nposition = [10.0, 0.0, 12.0]\nheading = 0.0\nroom = 1\nmarks = {{ stage = 7 }}\n"
    )
}

/// Event 9 in [`stage_zone`] with two stages: 20 s into play the rows of mark 5 appear; once nation 1's players have
/// killed one NPC, the NPCs of mark 7 open and nation 1 respawns at (16, 16).
fn stage_content() -> Content {
    Content::new()
        .rules(RESULT_RULES)
        .templates("[[row]]\nid = 1\nnation = 2\n\n[[row]]\nid = 2\nnation = 2\n\n[[row]]\nid = 3\nnation = 2\n\n[[row]]\nid = 4\nnation = 2\n")
        .combat(
            "[[row]]\nid = 1\naggression = 'peaceful'\n\n[[row]]\nid = 2\naggression = 'peaceful'\n\n\
             [[row]]\nid = 3\naggression = 'peaceful'\n\n[[row]]\nid = 4\naggression = 'peaceful'\n",
        )
        .zone(&stage_zone())
        .part(
            "room_events",
            "max = 4\nempty_seconds = 60\n\n[[room_event]]\nid = 9\nname = 'event.play'\nzone = 1\nstyle = 'teams'\n\
             nations = [1, 2]\nbrackets = [[1, 10]]\ndecide = ['score']\nteam_min = 1\nteam_max = 1\nminutes = 1\n\
             respawn_seconds = 10\nresult_seconds = 5\n\
             stages = [{ after = 20, spawn = 5 }, { team_kills = { nation = 1, count = 1 }, opens = 7, \
             respawn = { nation = 1, position = [16.0, 0.0, 16.0] } }]\n",
        )
}

/// T-ROM-08's stage half (ROM-024, ROM-022, Q-2672): the row a stage's `spawn` names waits, the others are there from
/// the start. Amber's kill of the monster fulfils `team_kills`: the bridge (mark 7) opens and nation 1's respawn point
/// moves, so Amber, killed, comes back at (16, 16). At 20 s of play the monster of mark 5 appears.
#[tokio::test]
async fn rom_024_stages_fire_by_kills_and_time() {
    let _timed = Timed::start("rom_024_stages");
    use cs_bot::proto::entity_state_bits::OPEN;
    let world = World::start(stage_content()).await;
    let (_keeper, mut a, amber, mut r, ruby, room) = formed_pair_with_ruby(&world, [0, 0]).await;
    let entry = a.zone_ready(1).await.unwrap();
    r.zone_ready(1).await.unwrap();
    assert_eq!(templates(&entry), [1, 4], "the row of mark 5 waits for its stage");
    let (monster, bridge) = (npc_of(&entry, 1), npc_of(&entry, 4));
    let server = world.server();
    assert!(server.pump_rooms_for_test().await);
    assert_eq!(
        room_state(&mut a).await.phase,
        cs_bot::proto::RoomEventPhase::Playing
    );

    kill_by(&world, room, monster, amber).await;
    world.tick(1).await.unwrap();
    let opened = message(&mut a, |message| match message {
        S::EntityState(state) if state.id == bridge => Some(state.state),
        _ => None,
    })
    .await;
    assert_ne!(opened & OPEN, 0, "the bridge opens");

    kill_by(&world, room, amber, ruby).await;
    world.advance_storage_clock(Duration::from_secs(10));
    a.respawn_request().unwrap();
    world.tick(1).await.unwrap();
    let respawn = message(&mut a, |message| match message {
        S::Respawn(respawn) => Some(respawn),
        _ => None,
    })
    .await;
    assert_eq!(
        (respawn.zone, respawn.position),
        (1, [16.0, 0.0, 16.0]),
        "ROM-022: the stage's respawn point"
    );

    world.advance_storage_clock(Duration::from_secs(10));
    world.tick(1).await.unwrap();
    let appeared = message(&mut r, |message| match message {
        S::EntitySpawn(spawn) if spawn.template == 3 => Some(spawn.id),
        _ => None,
    })
    .await;
    assert_ne!(appeared, monster);
    world.end().await;
}

/// ROM-024 `cleared`, ROM-030 `cleared`: a squad's stage fires once no monster of template 1 lives, and brings the row
/// of mark 5. The room is not cleared while that stage is still to fire, though nothing else lives then; once the new
/// monster dies too, nothing lives and no stage is left: the squad wins.
#[tokio::test]
async fn rom_024_a_cleared_stage_holds_the_squads_win_until_it_has_fired() {
    let _timed = Timed::start("rom_024_cleared");
    let content = stage_content().part(
        "room_events",
        "max = 4\n\n[[room_event]]\nid = 9\nname = 'event.squad'\nzone = 1\nstyle = 'squad'\nnations = [1]\n\
         brackets = [[1, 10]]\ndecide = ['cleared']\nteam_min = 1\nteam_max = 1\nminutes = 1\n\
         stages = [{ cleared = [1], spawn = 5 }]\n",
    );
    let world = World::start(content).await;
    let gm_id = world.player(Seed::new("Keeper").gm(GmLevel::Administrator)).await;
    let (mut keeper, _, _) = world.join("Keeper", gm_id).await;
    let amber = world.player(Seed::new("Amber").at(8.0, 9.0)).await;
    let (mut a, a_entity, _) = world.join("Amber", amber).await;
    assert!(gm(&mut keeper, "room start 9").await.ok);
    assert_eq!(joined(&mut a, 9, true).await.code, cs_bot::proto::WkcCode::Ok);
    assert!(gm(&mut keeper, "room form 9").await.ok);
    let server = world.server();
    for _ in 0..4 {
        assert!(server.pump_rooms_for_test().await);
        world.tick(1).await.unwrap();
    }
    let (_, entry) = moved(&mut a).await;
    assert_eq!(templates(&entry), [1, 4]);
    assert!(server.pump_rooms_for_test().await);
    assert_eq!(
        room_state(&mut a).await.phase,
        cs_bot::proto::RoomEventPhase::Playing
    );
    let room = 1;
    kill_by(&world, room, npc_of(&entry, 4), a_entity).await;
    kill_by(&world, room, npc_of(&entry, 1), a_entity).await;
    assert!(server.pump_rooms_for_test().await);
    let seen = session_barrier(&mut a).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, S::RoomEventState(state)
            if state.phase == cs_bot::proto::RoomEventPhase::Decided)),
        "a stage is still to fire: {seen:?}"
    );
    world.tick(1).await.unwrap();
    let appeared = message(&mut a, |message| match message {
        S::EntitySpawn(spawn) if spawn.template == 3 => Some(spawn.id),
        _ => None,
    })
    .await;
    assert!(server.pump_rooms_for_test().await);
    kill_by(&world, room, appeared, a_entity).await;
    assert!(server.pump_rooms_for_test().await);
    let state = decided_state(&mut a).await;
    assert_eq!(state.winner, Some(255), "cleared, with no stage left");
    world.end().await;
}

/// ROM-024 `cleared` (Q-2696): a stage whose templates have not yet been in the room is not cleared: the wave of mark
/// 5 (template 3), held for the timed stage, is not counted before it comes. Once it has come and died, the bridge
/// (mark 7) opens.
#[tokio::test]
async fn rom_024_a_wave_held_for_a_stage_is_not_cleared_before_it_comes() {
    let _timed = Timed::start("rom_024_held_wave");
    use cs_bot::proto::entity_state_bits::OPEN;
    let content = stage_content().part(
        "room_events",
        "max = 4\nempty_seconds = 60\n\n[[room_event]]\nid = 9\nname = 'event.play'\nzone = 1\nstyle = 'teams'\n\
         nations = [1, 2]\nbrackets = [[1, 10]]\ndecide = ['score']\nteam_min = 1\nteam_max = 1\nminutes = 1\n\
         stages = [{ after = 20, spawn = 5 }, { cleared = [3], opens = 7 }]\n",
    );
    let world = World::start(content).await;
    let (_keeper, mut a, amber, mut r, _, room) = formed_pair_with_ruby(&world, [0, 0]).await;
    let entry = a.zone_ready(1).await.unwrap();
    r.zone_ready(1).await.unwrap();
    let bridge = npc_of(&entry, 4);
    let server = world.server();
    assert!(server.pump_rooms_for_test().await);
    assert_eq!(
        room_state(&mut a).await.phase,
        cs_bot::proto::RoomEventPhase::Playing
    );
    world.tick(2).await.unwrap();
    let seen = session_barrier(&mut a).await;
    assert!(
        !seen.iter().any(|message| matches!(message, S::EntityState(state)
            if state.id == bridge && state.state & OPEN != 0)),
        "the wave has not been in the room: {seen:?}"
    );

    world.advance_storage_clock(Duration::from_secs(20));
    world.tick(1).await.unwrap();
    let wave = message(&mut a, |message| match message {
        S::EntitySpawn(spawn) if spawn.template == 3 => Some(spawn.id),
        _ => None,
    })
    .await;
    kill_by(&world, room, wave, amber).await;
    world.tick(1).await.unwrap();
    let opened = message(&mut a, |message| match message {
        S::EntityState(state) if state.id == bridge => Some(state.state),
        _ => None,
    })
    .await;
    assert_ne!(opened & OPEN, 0, "cleared once the wave has come and died");
    world.end().await;
}

/// ROM-010 `hostility`: the event's row replaces the zone's own in its rooms. Zone 1's row (1) is `never`, event 9's
/// (2) `other_nation`: in the room Amber (nation 1) strikes Ruby (nation 2) and its `ZoneRules` names row 2; in room 0
/// two players of those nations cannot strike each other and hear row 1.
#[tokio::test]
async fn rom_010_an_events_hostility_row_replaces_the_zones_in_its_rooms() {
    let _timed = Timed::start("rom_010_hostility");
    let zones = String::from_utf8(
        cs_testdata::build_files()
            .unwrap()
            .remove("tables/zones.toml")
            .unwrap(),
    )
    .unwrap()
    .replacen("id = 1\n", "id = 1\nhostility = 1\n", 1);
    // Both teams arrive at (6, 6), within reach of each other.
    let content = result_content("'score'", "hostility = 2\n")
        .zone(&format!(
            "{ZONE}\n[[bind]]\nid = 4\nnation = 2\nposition = [6.0, 0.0, 6.0]\nheading = 0.0\nradius = 0.0\n"
        ))
        .file("tables/zones.toml", &zones)
        .file(
            "tables/hostility.toml",
            "[[row]]\nid = 1\nplayers = 'never'\n\n[[row]]\nid = 2\nplayers = 'other_nation'\nopponent = true\n",
        );
    let world = World::start(content).await;

    // Room 0: the zone's own row.
    let cedar = world.player(Seed::new("Cedar").at(4.0, 4.0)).await;
    let dusk = world
        .player(Seed {
            nation: 2,
            ..Seed::new("Dusk").at(4.0, 4.0)
        })
        .await;
    let (mut c, c_id, c_entry) = world.join("Cedar", cedar).await;
    let (mut d, d_id, _) = world.join("Dusk", dusk).await;
    assert_eq!(c_entry.rules.as_ref().and_then(|rules| rules.hostility), Some(1));
    c.attack_start(d_id).unwrap();
    world.tick(5).await.unwrap();
    for seen in [zone_barrier(&mut c, c_id).await, zone_barrier(&mut d, d_id).await] {
        assert!(
            !seen
                .iter()
                .any(|message| matches!(message, S::AttackResult(_) | S::Death(_))),
            "room 0 keeps row 1: {seen:?}"
        );
    }

    // The room: the event's row.
    let (_keeper, mut a, _amber, mut r, ruby, _room) = formed_pair_with_ruby(&world, [0, 0]).await;
    let entry = a.zone_ready(1).await.unwrap();
    assert_eq!(entry.rules.as_ref().and_then(|rules| rules.hostility), Some(2));
    r.zone_ready(1).await.unwrap();
    assert!(world.server().pump_rooms_for_test().await);
    for bot in [&mut a, &mut r] {
        assert_eq!(
            room_state(bot).await.phase,
            cs_bot::proto::RoomEventPhase::Playing
        );
    }
    a.attack_start(ruby).unwrap();
    world.tick(5).await.unwrap();
    message(&mut r, |message| {
        matches!(message, S::AttackResult(hit) if hit.target == ruby).then_some(())
    })
    .await;
    world.end().await;
}

/// Event 20 (`squad`, `always_open`, teams of 2 to 3, `sign_up_seconds` 10) and 21 (`squad`, `sign_up_ends_when_full`,
/// teams of 1 to 2), in zone 1 (rooms 1 and 2).
fn open_squad_content() -> Content {
    content().part(
        "room_events",
        "max = 4\n\n[[room_event]]\nid = 20\nname = 'event.always'\nzone = 1\nstyle = 'squad'\nnations = [1]\n\
         brackets = [[1, 10]]\ndecide = ['cleared']\nteam_min = 2\nteam_max = 3\nsign_up_seconds = 10\n\
         always_open = true\n\n[[room_event]]\nid = 21\nname = 'event.full'\nzone = 1\nstyle = 'squad'\n\
         nations = [1]\nbrackets = [[1, 10]]\ndecide = ['cleared']\nteam_min = 1\nteam_max = 2\n\
         sign_up_ends_when_full = true\n",
    )
}

/// Pumps the rooms and ticks until each of `bots` has been sent its `ZoneChange` into a room.
async fn moved_in(world: &World, bots: &mut [&mut Bot]) {
    for _ in 0..4 {
        assert!(world.server().pump_rooms_for_test().await);
        world.tick(1).await.unwrap();
    }
    for bot in bots.iter_mut() {
        message(bot, |message| matches!(message, S::ZoneChange(_)).then_some(())).await;
        bot.zone_ready(1).await.unwrap();
    }
}

/// Q-2653 `always_open` (ROM-011, ROM-013): the squad event's sign-up is open with no schedule, rule or GM; a group
/// that reaches `team_max` moves in at once; the sign-up is open again for the next group, which with `team_min` but
/// below `team_max` moves in `sign_up_seconds` after its first player joined, not before.
#[tokio::test]
async fn rom_011_q_2653_an_always_open_squad_event_takes_groups_all_the_time() {
    let _timed = Timed::start("rom_011_always_open");
    use cs_bot::proto::WkcCode as W;
    let world = World::start(open_squad_content()).await;
    let mut bots = Vec::new();
    for name in ["Amber", "Birch", "Cedar", "Dusk", "Ember"] {
        let id = world.player(Seed::new(name)).await;
        bots.push(world.join(name, id).await.0);
    }
    assert!(world.server().pump_rooms_for_test().await);
    let [a, b, c, d, e] = &mut bots[..] else {
        unreachable!()
    };
    assert_eq!(joined(a, 20, true).await.code, W::Ok, "open without a schedule");
    assert_eq!(joined(b, 20, true).await.code, W::Ok);
    assert_eq!(joined(c, 20, true).await.code, W::Ok);
    moved_in(&world, &mut [a, b, c]).await;
    assert_eq!(
        world.server().resident_room_for_test(WORLD, "Amber"),
        Some((1, 1))
    );

    let state = joined(d, 20, true).await;
    assert_eq!((state.code, state.seconds), (W::Ok, Some(10)), "open again");
    world.advance_storage_clock(Duration::from_secs(4));
    assert_eq!(joined(e, 20, true).await.code, W::Ok);
    world.advance_storage_clock(Duration::from_secs(5));
    for _ in 0..3 {
        assert!(world.server().pump_rooms_for_test().await);
        world.tick(1).await.unwrap();
    }
    assert_eq!(
        world.server().resident_room_for_test(WORLD, "Dusk"),
        Some((1, 0)),
        "9 s after the first join: still waiting"
    );
    world.advance_storage_clock(Duration::from_secs(1));
    moved_in(&world, &mut [d, e]).await;
    assert_eq!(
        world.server().resident_room_for_test(WORLD, "Ember"),
        Some((1, 2))
    );
    world.end().await;
}

/// Q-2653 `sign_up_ends_when_full` (`squad`): a group that reaches `team_max` moves in at once and the sign-up goes on
/// for others while rooms are free; once none is left it ends.
#[tokio::test]
async fn rom_013_q_2653_a_full_squad_moves_in_at_once_while_rooms_are_free() {
    let _timed = Timed::start("rom_013_ends_when_full");
    use cs_bot::proto::WkcCode as W;
    let world = World::start(open_squad_content()).await;
    let gm_id = world.player(Seed::new("Keeper").gm(GmLevel::Administrator)).await;
    let (mut keeper, _, _) = world.join("Keeper", gm_id).await;
    let mut bots = Vec::new();
    for name in ["Amber", "Birch", "Cedar", "Dusk", "Ember"] {
        let id = world.player(Seed::new(name)).await;
        bots.push(world.join(name, id).await.0);
    }
    assert!(gm(&mut keeper, "room start 21").await.ok);
    let [a, b, c, d, e] = &mut bots[..] else {
        unreachable!()
    };
    assert_eq!(joined(a, 21, true).await.code, W::Ok);
    assert_eq!(joined(b, 21, true).await.code, W::Ok);
    moved_in(&world, &mut [a, b]).await;
    assert_eq!(joined(c, 21, true).await.code, W::Ok, "a room is still free");
    assert_eq!(joined(d, 21, true).await.code, W::Ok);
    moved_in(&world, &mut [c, d]).await;
    assert_eq!(world.server().resident_room_for_test(WORLD, "Dusk"), Some((1, 2)));
    assert_eq!(
        joined(e, 21, true).await.code,
        W::NotOpen,
        "no room left: the sign-up ended"
    );
    world.end().await;
}

/// One load bot of the event run (engine #261): its connection, walker and event flow, on the test's clock.
struct EventBot {
    bot: Bot,
    walker: cs_bot::walk::Walker,
    flow: cs_bot::event::EventFlow,
    goals: cs_bot::event::Goals,
}

impl EventBot {
    async fn enter(
        world: &World,
        name: &str,
        id: CharId,
        index: usize,
        args: &cs_bot::load::LoadArgs,
    ) -> Self {
        let (mut bot, _) = world.world_session(name).await;
        let entered = bot.select_character(id.0).await.unwrap();
        let entry = bot.zone_ready(entered.zone).await.unwrap();
        let mut walker = cs_bot::walk::Walker::new(
            index,
            args,
            (cs_bot::walk::Entered::of(&entered), &entry.entities),
            index as u64 + 1,
            Duration::ZERO,
            None,
        );
        walker.set_event_run();
        if let Some(stats) = &entry.stats {
            walker.self_stats(stats);
        }
        let plan = args.event.clone().unwrap();
        let nation = entered.self_state.nation;
        Self {
            bot,
            flow: cs_bot::event::EventFlow::new(
                &plan,
                cs_bot::event::Style::Teams,
                name,
                nation,
                Duration::ZERO,
            ),
            goals: cs_bot::event::Goals::new(index, nation, &plan, None),
            walker,
        }
    }

    /// Sends what the walker and the flow queued, and adds the walker's room counts to the flow's record.
    fn flush(&mut self) {
        let tally = self.walker.take_tally();
        self.flow.count(
            tally.kills,
            tally.deaths,
            tally.corrections,
            tally.surface_corrections,
        );
        for message in self
            .walker
            .take_messages()
            .into_iter()
            .chain(self.flow.take_messages())
        {
            self.bot.send(message).unwrap();
        }
    }

    /// Reads and takes messages, as the load tool does, until one that `last` accepts; follows a zone change into or
    /// out of the room on the way.
    async fn follow(&mut self, args: &cs_bot::load::LoadArgs, now: Duration, last: impl Fn(&S) -> bool) {
        use cs_bot::event::Cue;
        loop {
            let message = timeout(WATCHDOG, self.bot.recv())
                .await
                .expect("the server sent no matching message")
                .unwrap();
            let done = last(&message);
            let cue = match &message {
                S::ZoneChange(change) => self.flow.zone_change(
                    (self.walker.zone, self.walker.position),
                    (change.zone, change.position),
                ),
                other => self.flow.apply(other, now),
            };
            match cue {
                Some(Cue::EnterRoom | Cue::LeaveRoom) => self.walker.expect_event_move(),
                Some(Cue::Hold) => self.walker.hold(now),
                _ => {}
            }
            if let Some(change) = self.walker.apply(args, now, message) {
                self.flush();
                let entry = self.bot.zone_ready(change.0).await.unwrap();
                self.walker.arrive(args, now, change, &entry.entities);
                match cue {
                    Some(Cue::EnterRoom) => self.walker.enter_room(args, now, self.goals.clone(), 40.0),
                    Some(Cue::LeaveRoom) => self.walker.leave_room(args),
                    _ => {}
                }
                for spawn in &entry.entities {
                    self.flow.apply(&S::EntitySpawn(spawn.clone()), now);
                }
                let mut over = last(&S::ZoneEntered(entry.entered.clone()));
                for message in entry.war_events.iter().chain(&entry.others) {
                    over |= last(message);
                    if self.flow.apply(message, now) == Some(Cue::Hold) {
                        self.walker.hold(now);
                    }
                }
                for message in &entry.others {
                    self.walker.apply(args, now, message.clone());
                }
                if over {
                    break;
                }
            }
            self.flush();
            if done {
                break;
            }
        }
        self.flush();
    }
}

/// Engine #261 (ROM-012 to ROM-032): two load bots, one of each nation, play a `teams` event from sign-up to the return
/// place through the load tool's walker and event flow: each joins (a first join before the sign-up opens is
/// `not_open` and tried again), is formed into the room, follows the move in, goes for the other (the fighter) and
/// plays; Amber's kill of Ruby scores, the result names nation 1, both stop and come back to where they stood, hear
/// that the event is over, and the summary has one room won by nation 1, its kill and death, and passes.
#[tokio::test]
async fn engine_261_load_bots_play_a_teams_event_from_sign_up_to_the_return_place() {
    let _timed = Timed::start("engine_261_event_bots");
    use cs_bot::event::{EventSummary, Stage};
    use cs_bot::walk::{Mode, REPORT};
    let world = World::start(result_content("'score'", "")).await;
    let gm_id = world.player(Seed::new("Keeper").gm(GmLevel::Administrator)).await;
    let (mut keeper, _, _) = world.join("Keeper", gm_id).await;
    let amber = world.player(Seed::new("Amber").at(8.0, 9.0)).await;
    let ruby = world
        .player(Seed {
            nation: 2,
            ..Seed::new("Ruby").at(8.0, 9.0)
        })
        .await;
    let line = format!(
        "--addr 127.0.0.1:1 --realm {REALM} --pin A --radius 3 --event 9 --event-objective 0 --event-retry 1s"
    );
    let args = match cs_bot::load::parse_args(line.split_whitespace().map(str::to_owned)).unwrap() {
        cs_bot::load::Command::Run(args) => *args,
        other => panic!("{other:?}"),
    };
    let mut bots = vec![
        EventBot::enter(&world, "Amber", amber, 0, &args).await,
        EventBot::enter(&world, "Ruby", ruby, 1, &args).await,
    ];
    let mut now = Duration::ZERO;
    let is_state = |message: &S| matches!(message, S::RoomEventState(_));

    // A join before the sign-up opens is `not_open`: the bot joins again a retry later.
    bots[0].flow.act(now);
    bots[0].flush();
    bots[0].follow(&args, now, is_state).await;
    assert_eq!(bots[0].flow.stage(), Stage::Joining);
    assert!(gm(&mut keeper, "room start 9").await.ok);
    now += Duration::from_secs(1);
    for bot in &mut bots {
        bot.flow.act(now);
        bot.flush();
        bot.follow(&args, now, is_state).await;
        assert_eq!(bot.flow.stage(), Stage::SignedUp, "{}", bot.flow.record.name);
    }
    assert_eq!(bots[0].flow.record.joins, 2);

    // Forming and the move in; play starts once both are in.
    assert!(gm(&mut keeper, "room form 9").await.ok);
    let server = world.server();
    for _ in 0..4 {
        assert!(server.pump_rooms_for_test().await);
        world.tick(1).await.unwrap();
    }
    for bot in &mut bots {
        bot.follow(&args, now, |message| matches!(message, S::ZoneEntered(_)))
            .await;
        assert_eq!(bot.flow.stage(), Stage::MovingIn);
        assert!(bot.walker.in_room());
    }
    assert!(server.pump_rooms_for_test().await);
    for bot in &mut bots {
        bot.follow(&args, now, |message| {
            matches!(message, S::RoomEventState(state) if state.phase == cs_bot::proto::RoomEventPhase::Playing)
        })
        .await;
        assert_eq!(bot.flow.stage(), Stage::Playing);
    }
    // Each goes for the other: the nearest enemy.
    let (amber_entity, ruby_entity) = (bots[0].walker.me, bots[1].walker.me);
    for _ in 0..5 {
        now += REPORT;
        for bot in &mut bots {
            bot.walker.act(&args, now);
            bot.flow.act(now);
            bot.flush();
        }
        world.tick(2).await.unwrap();
    }
    assert!(
        matches!(bots[0].walker.mode, Mode::Hunt { target, .. } if target == ruby_entity),
        "{:?}",
        bots[0].walker.mode
    );
    assert!(matches!(bots[1].walker.mode, Mode::Hunt { target, .. } if target == amber_entity));

    // Amber kills Ruby: 2 for nation 1. At the end of the time nation 1 wins.
    kill_by(&world, 1, ruby_entity, amber_entity).await;
    assert!(server.pump_rooms_for_test().await);
    world.advance_storage_clock(Duration::from_secs(60));
    assert!(server.pump_rooms_for_test().await);
    now += Duration::from_secs(60);
    for bot in &mut bots {
        bot.follow(&args, now, |message| {
            matches!(message, S::RoomEventState(state) if state.phase == cs_bot::proto::RoomEventPhase::Decided)
        })
        .await;
        assert_eq!(bot.flow.stage(), Stage::Decided);
    }

    // The move back after result_seconds, and the event over for each once it has arrived (Q-2685).
    for bot in &mut bots {
        for _ in 0..50 {
            world.advance_storage_clock(Duration::from_millis(250));
            assert!(server.pump_rooms_for_test().await);
            world.tick(1).await.unwrap();
            now += Duration::from_millis(250);
            if bot.flow.stage() != Stage::Decided {
                break;
            }
            if let Ok(next) = timeout(Duration::from_millis(100), bot.bot.recv()).await {
                let message = next.unwrap();
                let change = match &message {
                    S::ZoneChange(change) => Some((change.zone, change.position)),
                    _ => None,
                };
                if let Some(to) = change {
                    let cue = bot.flow.zone_change((bot.walker.zone, bot.walker.position), to);
                    assert_eq!(cue, Some(cs_bot::event::Cue::LeaveRoom));
                    bot.walker.expect_event_move();
                    let change = bot.walker.apply(&args, now, message).unwrap();
                    let entry = bot.bot.zone_ready(change.0).await.unwrap();
                    bot.walker.arrive(&args, now, change, &entry.entities);
                    bot.walker.leave_room(&args);
                    for message in entry.war_events.iter().chain(&entry.others) {
                        bot.flow.apply(message, now);
                    }
                } else {
                    bot.flow.apply(&message, now);
                    bot.walker.apply(&args, now, message);
                }
            }
        }
        if bot.flow.stage() == Stage::MovingOut {
            bot.follow(&args, now, is_state).await;
        }
        assert_eq!(bot.flow.stage(), Stage::Returned, "{}", bot.flow.record.name);
        assert!(bot.flow.record.at_return_place, "{}", bot.flow.record.name);
        assert!(!bot.walker.in_room());
    }
    let records: Vec<_> = bots.iter().map(|bot| bot.flow.record.clone()).collect();
    assert_eq!(records[0].outcome, cs_bot::event::Outcome::Won);
    assert_eq!(records[1].outcome, cs_bot::event::Outcome::Lost);
    let summary = EventSummary::new(9, 2, &records);
    assert_eq!(summary.rooms.len(), 1, "{:#?}", summary.lines());
    assert_eq!(summary.rooms[0].winner, Some(1));
    assert_eq!(summary.rooms[0].scores, [(1, 2), (2, 0)]);
    assert_eq!(
        (summary.returned, summary.stuck, summary.surface_corrections),
        (2, 0, 0)
    );
    assert!(summary.passed(0, 0), "{:#?}", summary.lines());
    world.end().await;
}
