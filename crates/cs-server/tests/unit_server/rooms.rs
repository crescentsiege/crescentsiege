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
