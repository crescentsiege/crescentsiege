//! NQS-071, NQS-140 `party_level_award` (Q-1667) on the running server: after a party member
//! gains a level the rule gets the subject and the other online members, and each returned row
//! raises a member's stat and sends it the row's message with the amount.

use cs_bot::proto::{
    ClientMessage, PartyMemberInfo, ReturnToCharacterSelect, SystemMessage, SystemMessageStyle, ZoneReady,
    entity_state_bits::{DEAD, IN_PARTY, PARTY_LEADER},
};
use cs_script::Value;

use super::*;

const MANNER: u16 = 40;

/// Levels 1–19, cumulative (row L is the total at which L + 1 is reached: 100 × L), the stat-point
/// pool (30) and the awarded stat `manner` (40), and a `level_rewards` that gives stat points on
/// even levels only.
fn award_content(rules: &str) -> Content {
    let levels: String = (1..=19)
        .map(|level| format!("[[row]]\nlevel = {level}\nexperience = {}\n", 100 * level))
        .collect();
    party_content("", "[party]\ninvite_interval=0.0")
        .file("tables/levels.toml", &levels)
        .file(
            "tables/stats.toml",
            "[[row]]\nid = 30\nkey = 'free_stat_points'\n[[row]]\nid = 40\nkey = 'manner'\n",
        )
        .file(
            "events/global.csevt",
            "format=1\n[[event]]\nid=74\ndo=[{op='give_experience',amount=200}]\n",
        )
        .rules(&format!(
            "local rules = {{
                level_rewards = function(_, new_level)
                    return {{ stat_points = if new_level % 2 == 0 then 2 else 0, skill_points = 0 }}
                end,
            }}
            {rules}
            return rules"
        ))
}

/// The `SystemMessage`s in `messages`.
fn system_messages(messages: &[ServerMessage]) -> Vec<SystemMessage> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::SystemMessage(message) => Some(message.clone()),
            _ => None,
        })
        .collect()
}

/// The stat `id` in the last `SelfStats` of `messages`, if one was sent.
fn last_stat(messages: &[ServerMessage], id: u16) -> Option<Option<i32>> {
    messages.iter().rev().find_map(|message| match message {
        ServerMessage::SelfStats(stats) => Some(
            stats
                .stats
                .iter()
                .find(|stat| stat.id == id)
                .map(|stat| stat.value),
        ),
        _ => None,
    })
}

fn chat_message(text: &str, amount: u32) -> SystemMessage {
    SystemMessage {
        text: text.into(),
        args: vec![amount.to_string()],
        style: SystemMessageStyle::Chat,
    }
}

/// The calls of `party_level_award` the zone recorded since the last take.
async fn award_calls(world: &World) -> Vec<Vec<Value>> {
    let CombatTestReply::RuleInputs(mut calls) = world.zone(CombatTestCommand::TakeRuleInputs).await else {
        unreachable!()
    };
    calls.remove("party_level_award").unwrap_or_default()
}

fn stored_stat(state: &CharacterState, id: u16) -> Option<i32> {
    state
        .stats
        .iter()
        .find(|stat| stat.id == id)
        .map(|stat| stat.value)
}

/// NQS-071, NQS-140 (Q-1667): without a script the rule's default is the empty list, so a party
/// member's level-up awards nothing to the others.
#[tokio::test]
async fn nqs_071_default_rule_awards_nothing() {
    let _timed = Timed::start("nqs_071_default");
    let world = party_world(award_content("")).await;
    let players = [
        Player {
            gm: true,
            ..Player::at("Chief", 1)
        },
        Player::at("Buddy", 1),
    ];
    let ids = seed(&world, &players).await;
    let (mut chief, a, _) = world.join("Chief", ids[0]).await;
    let (mut buddy, b, _) = world.join("Buddy", ids[1]).await;
    form(&mut chief, &mut buddy, [ids[0], ids[1]], "Buddy").await;
    zone_barrier(&mut buddy, b).await;
    gm(&mut chief, "exp 500").await;
    let seen = zone_barrier(&mut buddy, b).await;
    assert!(seen.iter().any(|message| matches!(message,
        ServerMessage::LevelChange(change) if change.id == a && change.level == 6)));
    assert_eq!(system_messages(&seen), []);
    assert_eq!(last_stat(&seen, MANNER), None);
    world.end().await;
}

const IN_RANGE_RULE: &str = r#"
rules.party_level_award = function(subject, members)
    local awards = {}
    local amount = subject.level * 10 + (if subject.awards_stat_points then 1 else 0)
    for _, member in ipairs(members) do
        if member.distance == nil then
            table.insert(awards, { member = member.id, stat = "manner", amount = 5, message = "test.party_far" })
        elseif member.alive and member.distance <= 10 then
            table.insert(awards, { member = member.id, stat = "manner", amount = amount, message = "test.party_award" })
        end
    end
    return awards
end
"#;

/// NQS-071 (Q-1667): the rule gets the subject (level gained, whether that level's rewards gave
/// stat points, its state bits) and every other online member: alive, level, state bits, and the
/// horizontal distance when in the subject's zone, else none. An offline member in its grace is
/// left out; a dead member is listed as not alive; a member in another zone has its state bits
/// read there and its award delivered there. An award raises the member's stat through the stat
/// path (`SelfStats`, and stored) and sends its message with the amount as argument.
#[tokio::test]
async fn nqs_071_award_raises_and_stores_the_stat_with_the_amount_message() {
    let _timed = Timed::start("nqs_071_award");
    let world = party_world(award_content(IN_RANGE_RULE)).await;
    let players = [
        Player {
            gm: true,
            ..Player::at("Chief", 1)
        },
        Player {
            level: 2,
            position: [8.0, 0.0, 4.0],
            ..Player::at("Near", 1)
        },
        Player {
            position: [40.0, 30.0, 4.0],
            ..Player::at("Far", 1)
        },
        Player::at("Fallen", 1),
        Player::at("Away", 2),
        Player::at("Gone", 1),
    ];
    let ids = seed(&world, &players).await;
    let (mut chief, _, _) = world.join("Chief", ids[0]).await;
    let (mut near, _, _) = world.join("Near", ids[1]).await;
    let (mut far, c, _) = world.join("Far", ids[2]).await;
    let (mut fallen, d, _) = world.join("Fallen", ids[3]).await;
    let (mut away, e, _) = world.join("Away", ids[4]).await;
    let (mut gone, _, _) = world.join("Gone", ids[5]).await;
    form(&mut chief, &mut near, [ids[0], ids[1]], "Near").await;
    join(&mut chief, &mut far, ids[0], &ids[..3], "Far").await;
    join(&mut chief, &mut fallen, ids[0], &ids[..4], "Fallen").await;
    join(&mut chief, &mut away, ids[0], &ids[..5], "Away").await;
    join(&mut chief, &mut gone, ids[0], &ids[..6], "Gone").await;
    gone.send(ClientMessage::ReturnToCharacterSelect(ReturnToCharacterSelect {}))
        .unwrap();
    message(&mut chief, |message| match message {
        ServerMessage::PartyMemberInfo(info) if info.member == ids[5].0 && !info.online => Some(()),
        _ => None,
    })
    .await;
    world.zone(CombatTestCommand::Kill(d)).await;
    world
        .server()
        .test_combat(WORLD, 2, CombatTestCommand::Kill(e))
        .await
        .unwrap();
    for (bot, id) in [(&mut fallen, d), (&mut away, e)] {
        message(bot, |message| match message {
            ServerMessage::Death(death) if death.id == id => Some(()),
            _ => None,
        })
        .await;
    }
    // The zones' party flags follow the party on a tick.
    world.tick(1).await.unwrap();
    world
        .zone(CombatTestCommand::WatchRuleInputs(vec![
            "party_level_award".into(),
        ]))
        .await;

    // 300 reaches row 3: Chief is level 4, an even level, so its rewards gave stat points.
    gm(&mut chief, "exp 300").await;
    let awarded = until(&mut near, |message| {
        matches!(message, ServerMessage::SystemMessage(_))
    })
    .await;
    assert_eq!(last_stat(&awarded, MANNER), Some(Some(41)));
    assert_eq!(system_messages(&awarded), [chat_message("test.party_award", 41)]);
    let elsewhere = until(&mut away, |message| {
        matches!(message, ServerMessage::SystemMessage(_))
    })
    .await;
    assert_eq!(last_stat(&elsewhere, MANNER), Some(Some(5)));
    assert_eq!(system_messages(&elsewhere), [chat_message("test.party_far", 5)]);
    // Far is out of range and Fallen is dead: nothing for them (a dead player's barrier is a
    // session round trip, behind the zone's earlier writes to it).
    let seen = zone_barrier(&mut far, c).await;
    assert_eq!(system_messages(&seen), [], "{seen:?}");
    let seen = session_barrier(&mut fallen).await;
    assert_eq!(system_messages(&seen), [], "{seen:?}");

    let calls = award_calls(&world).await;
    assert_eq!(calls.len(), 1);
    let [subject, Value::List(members)] = calls[0].as_slice() else {
        panic!("{calls:?}")
    };
    assert_eq!(subject.field("level"), Some(Value::Int(4)));
    assert_eq!(subject.field("awards_stat_points"), Some(Value::Bool(true)));
    let bits = subject.field("state_bits").unwrap().as_int().unwrap();
    assert_eq!(
        bits & i64::from(IN_PARTY | PARTY_LEADER),
        i64::from(IN_PARTY | PARTY_LEADER)
    );
    let listed: Vec<_> = members
        .iter()
        .map(|member| {
            (
                member.field("id").unwrap().as_str().unwrap().to_owned(),
                member.field("alive").unwrap().as_bool().unwrap(),
                member.field("level").unwrap().as_int().unwrap(),
                member.field("distance").unwrap().as_real(),
            )
        })
        .collect();
    let id = |index: usize| ids[index].0.to_string();
    assert_eq!(
        listed,
        [
            (id(1), true, 2, Some(2.0)),
            (id(2), true, 3, Some(34.0)),
            (id(3), false, 3, Some(0.0)),
            (id(4), false, 3, None),
        ]
    );
    let member_bits = |index: usize| members[index].field("state_bits").unwrap().as_int().unwrap();
    assert_eq!(member_bits(0) & i64::from(IN_PARTY | DEAD), i64::from(IN_PARTY));
    assert_eq!(member_bits(2) & i64::from(DEAD), i64::from(DEAD));
    // Read on Away's own zone: its death is known only there.
    assert_eq!(
        member_bits(3) & i64::from(IN_PARTY | DEAD),
        i64::from(IN_PARTY | DEAD)
    );

    // Stored: Near's saved stats after it leaves the world.
    near.send(ClientMessage::Logout(cs_bot::proto::Logout {}))
        .unwrap();
    // World updates already under way (an entity leaving view) may come before the answer.
    let answer = loop {
        match near.leave_answer().await {
            Err(cs_bot::BotError::UnexpectedMessage(_)) => {}
            answer => break answer.unwrap(),
        }
    };
    assert!(matches!(answer, cs_bot::LeaveAnswer::Disconnected(_)));
    assert_eq!(stored_stat(&world.saved(ids[1]).await, MANNER), Some(41));
    world.end().await;
}

const LIMIT_RULE: &str = r#"
rules.party_level_award = function(subject, members)
    local near = members[1].id
    local awards = {}
    if subject.level == 4 then
        for _ = 1, 7 do
            table.insert(awards, { member = near, stat = "manner", amount = 1, message = "test.party_award" })
        end
        -- A character that is not another online member of the party.
        table.insert(awards, { member = "999999", stat = "manner", amount = 50, message = "test.party_award" })
    elseif subject.level == 5 then
        for _ = 1, 9 do
            table.insert(awards, { member = near, stat = "manner", amount = 100, message = "test.party_award" })
        end
    elseif subject.level == 6 then
        error("party_level_award failed")
    else
        table.insert(awards, { member = near, stat = "manner", amount = 3, message = "test.party_award" })
    end
    return awards
end
"#;

/// NQS-071, NQS-140: at most 8 rows. Eight rows apply, a row naming a character that is not one
/// of the listed members is dropped, a ninth row fails the whole result (no award, as the other
/// list rules' oversized results), a rule error gives no award, and the next call applies again.
/// Each level of one gain is a call of its own, whether the levels come from experience, an
/// event's experience or GM `level`.
#[tokio::test]
async fn nqs_071_eight_rows_non_members_and_rule_errors() {
    let _timed = Timed::start("nqs_071_limits");
    let world = party_world(award_content(LIMIT_RULE)).await;
    let players = [
        Player {
            gm: true,
            ..Player::at("Chief", 1)
        },
        Player::at("Near", 1),
    ];
    let ids = seed(&world, &players).await;
    let (mut chief, _, _) = world.join("Chief", ids[0]).await;
    let (mut near, b, _) = world.join("Near", ids[1]).await;
    form(&mut chief, &mut near, [ids[0], ids[1]], "Near").await;
    zone_barrier(&mut near, b).await;
    world
        .zone(CombatTestCommand::WatchRuleInputs(vec![
            "party_level_award".into(),
        ]))
        .await;

    gm(&mut chief, "exp 300").await;
    let seen = zone_barrier(&mut near, b).await;
    assert_eq!(last_stat(&seen, MANNER), Some(Some(7)));
    assert_eq!(
        system_messages(&seen),
        vec![chat_message("test.party_award", 1); 7]
    );

    // Levels 5 (nine rows) and 6 (an error) award nothing; level 7 awards again.
    for level in [5, 6] {
        gm(&mut chief, "exp 100").await;
        let seen = zone_barrier(&mut near, b).await;
        assert_eq!(system_messages(&seen), [], "level {level}: {seen:?}");
        assert_eq!(last_stat(&seen, MANNER), None, "level {level}");
    }
    gm(&mut chief, "exp 100").await;
    let seen = zone_barrier(&mut near, b).await;
    assert_eq!(last_stat(&seen, MANNER), Some(Some(10)));
    assert_eq!(system_messages(&seen), [chat_message("test.party_award", 3)]);

    // One gain over two levels (8 and 9) calls once for each, in order.
    gm(&mut chief, "exp 200").await;
    let seen = zone_barrier(&mut near, b).await;
    assert_eq!(last_stat(&seen, MANNER), Some(Some(16)));

    // An event's experience (levels 10 and 11, once its write is installed) and GM `level`
    // (12 and 13) call the rule for each level passed as well.
    gm(&mut chief, "event 74").await;
    let seen = zone_barrier(&mut near, b).await;
    assert_eq!(last_stat(&seen, MANNER), Some(Some(22)));
    gm(&mut chief, "level 13").await;
    let seen = zone_barrier(&mut near, b).await;
    assert_eq!(last_stat(&seen, MANNER), Some(Some(28)));

    let calls = award_calls(&world).await;
    let levels: Vec<_> = calls
        .iter()
        .map(|call| {
            (
                call[0].field("level").unwrap().as_int().unwrap(),
                call[0].field("awards_stat_points").unwrap().as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        levels,
        [
            (4, true),
            (5, false),
            (6, true),
            (7, false),
            (8, true),
            (9, false),
            (10, true),
            (11, false),
            (12, true),
            (13, false)
        ]
    );
    world.end().await;
}

const EVERY_MEMBER_RULE: &str = r#"
rules.party_level_award = function(subject, members)
    local awards = {}
    for _, member in ipairs(members) do
        table.insert(awards, { member = member.id, stat = "manner", amount = subject.level, message = "test.party_award" })
    end
    return awards
end
"#;

/// Chief (a game master) and Mover, a game master too, in one party on zone 1.
async fn chief_and_mover(world: &World) -> (Vec<CharId>, Bot, EntityId, Bot) {
    let players = [
        Player {
            gm: true,
            ..Player::at("Chief", 1)
        },
        Player {
            gm: true,
            ..Player::at("Mover", 1)
        },
    ];
    let ids = seed(world, &players).await;
    let (mut chief, a, _) = world.join("Chief", ids[0]).await;
    let (mut mover, _, _) = world.join("Mover", ids[1]).await;
    form(&mut chief, &mut mover, [ids[0], ids[1]], "Mover").await;
    world
        .zone(CombatTestCommand::WatchRuleInputs(vec![
            "party_level_award".into(),
        ]))
        .await;
    (ids, chief, a, mover)
}

/// Sends Mover to zone 2 and reads to its `ZoneChange` without loading the zone: the character
/// has left zone 1 and is not yet in zone 2.
async fn between_zones(mover: &mut Bot) {
    mover.gm_command("zone 2").unwrap();
    message(mover, |message| match message {
        ServerMessage::ZoneChange(change) if change.zone == 2 => Some(()),
        _ => None,
    })
    .await;
}

/// Chief reaches level 4 and the rule's call on zone 1 is done (its mailbox has answered since),
/// with Mover, between zones, listed.
async fn level_4_award(world: &World, chief: &mut Bot, a: EntityId, mover: CharId) {
    gm(chief, "exp 300").await;
    zone_barrier(chief, a).await;
    let calls = award_calls(world).await;
    assert_eq!(calls.len(), 1, "{calls:?}");
    let [_, Value::List(members)] = calls[0].as_slice() else {
        panic!("{calls:?}")
    };
    let listed: Vec<_> = members
        .iter()
        .map(|member| member.field("id").unwrap().as_str().unwrap().to_owned())
        .collect();
    assert_eq!(listed, [mover.0.to_string()]);
}

/// NQS-071 (Q-1667): a member that is changing zone when the rule awards it gets the award once it
/// arrives on its new zone: after `ZoneEntered` the stat is raised (`SelfStats`), then the row's
/// message is sent; the stat is stored. The row is applied once: the member's next award adds to
/// it, and nothing else follows.
#[tokio::test]
async fn nqs_071_member_changing_zone_gets_its_award_on_arrival_once() {
    let _timed = Timed::start("nqs_071_arrival");
    let world = party_world(award_content(EVERY_MEMBER_RULE)).await;
    let (ids, mut chief, a, mut mover) = chief_and_mover(&world).await;

    between_zones(&mut mover).await;
    level_4_award(&world, &mut chief, a, ids[1]).await;
    mover
        .send(ClientMessage::ZoneReady(ZoneReady { zone: 2 }))
        .unwrap();
    let seen = until(&mut mover, |message| {
        matches!(message, ServerMessage::SystemMessage(_))
    })
    .await;
    let entered = seen
        .iter()
        .position(|message| matches!(message, ServerMessage::ZoneEntered(entered) if entered.zone == 2))
        .unwrap_or_else(|| panic!("no ZoneEntered before the award: {seen:?}"));
    let (arrival, award) = seen.split_at(entered);
    assert_eq!(last_stat(arrival, MANNER), Some(None), "{seen:?}");
    assert_eq!(last_stat(award, MANNER), Some(Some(4)), "{seen:?}");
    assert_eq!(system_messages(&seen), [chat_message("test.party_award", 4)]);

    // Level 5, with Mover resident on zone 2: 4 + 5, so the first row was not applied again.
    gm(&mut chief, "exp 100").await;
    let seen = until(&mut mover, |message| {
        matches!(message, ServerMessage::SystemMessage(_))
    })
    .await;
    assert_eq!(last_stat(&seen, MANNER), Some(Some(9)), "{seen:?}");
    assert_eq!(system_messages(&seen), [chat_message("test.party_award", 5)]);
    let seen = session_barrier(&mut mover).await;
    assert_eq!(system_messages(&seen), [], "{seen:?}");

    mover
        .send(ClientMessage::Logout(cs_bot::proto::Logout {}))
        .unwrap();
    assert!(matches!(
        mover.leave_answer().await.unwrap(),
        cs_bot::LeaveAnswer::Disconnected(_)
    ));
    assert_eq!(stored_stat(&world.saved(ids[1]).await, MANNER), Some(9));
    world.end().await;
}

/// NQS-071 (Q-1667): a member that leaves the world while changing zone, before it arrives, does
/// not get the rows held for it: they are dropped with a warning naming the character, the rule
/// and the stat (the stored character is not changed), and nothing of them is applied when the
/// character comes back.
#[tokio::test]
async fn nqs_071_member_leaving_between_zones_loses_its_held_award() {
    let _timed = Timed::start("nqs_071_left");
    let world = party_world(award_content(EVERY_MEMBER_RULE)).await;
    let (ids, mut chief, a, mut mover) = chief_and_mover(&world).await;

    between_zones(&mut mover).await;
    level_4_award(&world, &mut chief, a, ids[1]).await;
    drop(mover);
    message(&mut chief, |message| match message {
        ServerMessage::PartyMemberInfo(PartyMemberInfo { member, online, .. })
            if member == ids[1].0 && !online =>
        {
            Some(())
        }
        _ => None,
    })
    .await;

    let (mut mover, _, entry) = world.rejoin("Mover", ids[1]).await;
    let arrival = entry.stats.as_ref().expect("SelfStats on entry");
    assert_eq!(
        arrival
            .stats
            .iter()
            .find(|stat| stat.id == MANNER)
            .map(|stat| stat.value),
        None
    );
    let seen = session_barrier(&mut mover).await;
    assert_eq!(system_messages(&seen), [], "{seen:?}");
    assert_eq!(last_stat(&seen, MANNER), None, "{seen:?}");
    assert_eq!(stored_stat(&world.saved(ids[1]).await, MANNER), None);
    world.end().await;
}
