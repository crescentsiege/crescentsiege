//! Parties and the party board (specs/48 §5, §6) on the running server: the ports of
//! `tests/zone/party.rs`'s socket tests. The party and board sweeps run on Tokio's clock, so the
//! tests that wait for an expiry pause it and step it. A paused section that waits on the server
//! holds the clock (`crate::paused`, TST-007), so that only its steps move it.

use cs_bot::proto::{
    BoardAction, BoardJoinAnswer, BoardJoinAsk, BoardKind, BoardList, BoardQuery, BoardQueryKind,
    BoardRegister, ChatChannel, ChatFailReason, ChatSend, ClientMessage, DisconnectReason, PartyAnswer,
    PartyCode, PartyDisbandedReason, PartyInfo, PartyInvite, PartyInvited, PartyKick, PartyLoot,
    PartyLootMode, PartyPromote, PartyRemovedReason, ReturnToCharacterSelect, SocialAction, SocialCode,
    entity_state_bits::{IN_PARTY, PARTY_LEADER, RECRUIT_MASK, RECRUIT_RECRUITING, RECRUIT_SEEKING},
};

use super::*;

#[path = "party_level_award.rs"]
mod party_level_award;

/// One player of a party test.
#[derive(Clone, Copy)]
struct Player {
    name: &'static str,
    zone: u16,
    nation: u8,
    level: u16,
    gm: bool,
    position: [f32; 3],
}

impl Player {
    const fn at(name: &'static str, zone: u16) -> Self {
        Self {
            name,
            zone,
            nation: 1,
            level: 3,
            gm: false,
            position: [6.0, 0.0, 4.0],
        }
    }
}

/// The synthetic package with the `quests_party` parts: `both` is `profile/quests_party.toml`,
/// `world` is `profile/world/quests_party.toml`.
fn party_content(both: &str, world: &str) -> Content {
    Content::new()
        .file(
            "profile/profile.toml",
            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n\
             [parts]\nvalues = ['looks', 'level', 'quests_party']\n",
        )
        .file("profile/level.toml", "max=20")
        .file("profile/quests_party.toml", both)
        .file("profile/world/quests_party.toml", world)
        // The names of the creation tables below (GST-110).
        .file(
            "strings/en/nation.toml",
            "'nation.one' = 'One'\n'nation.two' = 'Two'\n",
        )
        .file(
            "tables/nations.toml",
            "[[row]]\nid=1\nname='nation.one'\n[[row]]\nid=2\nname='nation.two'",
        )
}

/// The players' characters at (6, 0, 4) of their zones, in order.
async fn seed(world: &World, players: &[Player]) -> Vec<CharId> {
    let mut ids = Vec::new();
    for player in players {
        let gm = if player.gm {
            GmLevel::GameMaster
        } else {
            GmLevel::Player
        };
        let account = world.account(player.name, gm).await;
        let id = world
            .storage()
            .create_character(NewCharacter {
                account_id: account,
                world: WORLD,
                slot: 0,
                name: player.name.to_owned(),
                nation: player.nation,
                race: 1,
                class: 1,
                appearance: vec![],
                state: CharacterState {
                    level: player.level,
                    zone: player.zone,
                    position: player.position,
                    hp: 100,
                    mp: 50,
                    ..CharacterState::default()
                },
            })
            .unwrap()
            .await
            .unwrap()
            .id;
        ids.push(id);
    }
    ids
}

async fn party_world(content: Content) -> World {
    World::start_with(content, |config| {
        config.worlds[0].simulation_seed = Some(20);
    })
    .await
}

fn invite(bot: &Bot, name: &str) {
    bot.party_invite(PartyInvite { name: name.into() }).unwrap();
}

async fn invited(bot: &mut Bot, id: CharId) -> PartyInvited {
    let invite = message(bot, |message| match message {
        ServerMessage::PartyInvited(invite) => Some(invite),
        _ => None,
    })
    .await;
    assert_eq!(invite.from, id.0);
    invite
}

fn answer(bot: &Bot, from: CharId, accept: bool, blocked: bool) {
    bot.party_answer(PartyAnswer {
        from: from.0,
        accept,
        blocked,
    })
    .unwrap();
}

async fn refused(bot: &mut Bot, name: &str, expected: PartyCode) {
    let refusal = message(bot, |message| match message {
        ServerMessage::PartyRefused(refusal) => Some(refusal),
        _ => None,
    })
    .await;
    assert_eq!((refusal.name.as_str(), refusal.code), (name, expected));
}

async fn result(bot: &mut Bot, expected: PartyCode) {
    let reply = message(bot, |message| match message {
        ServerMessage::PartyResult(reply) => Some(reply),
        _ => None,
    })
    .await;
    assert_eq!(reply.code, expected);
}

/// `PartyInfo`, then one `PartyMember` per member, leader first.
async fn party_copy(bot: &mut Bot, members: &[CharId]) -> PartyInfo {
    party_copy_members(bot, members).await.0
}

/// [`party_copy`], with each `PartyMember`'s entity.
async fn party_copy_members(bot: &mut Bot, members: &[CharId]) -> (PartyInfo, Vec<Option<EntityId>>) {
    let info = message(bot, |message| match message {
        ServerMessage::PartyInfo(info) => Some(info),
        ServerMessage::PartyMember(member) => panic!("member before party info: {member:?}"),
        _ => None,
    })
    .await;
    assert_eq!(info.leader, members[0].0);
    let mut rows = Vec::new();
    for &id in members {
        let member = message(bot, |message| match message {
            ServerMessage::PartyMember(member) => Some(member.member),
            _ => None,
        })
        .await;
        assert_eq!(member.id, id.0);
        assert_eq!(member.leader, id.0 == info.leader);
        assert_eq!(member.class, 1);
        assert!(member.level >= 1 && member.hp_max >= member.hp);
        rows.push(member.entity);
    }
    (info, rows)
}

async fn form(a: &mut Bot, b: &mut Bot, ids: [CharId; 2], name: &str) -> PartyInfo {
    invite(a, name);
    let request = invited(b, ids[0]).await;
    assert!((5..=600).contains(&request.expires));
    answer(b, ids[0], true, false);
    let info = party_copy(a, &ids).await;
    assert_eq!(party_copy(b, &ids).await, info);
    info
}

async fn join(a: &mut Bot, b: &mut Bot, leader: CharId, members: &[CharId], name: &str) {
    invite(a, name);
    invited(b, leader).await;
    answer(b, leader, true, false);
    party_copy(b, members).await;
    let joined = message(a, |message| match message {
        ServerMessage::PartyMember(member) => Some(member.member.id),
        _ => None,
    })
    .await;
    assert_eq!(joined, members.last().unwrap().0);
}

async fn removed(bot: &mut Bot, id: CharId, reason: PartyRemovedReason) {
    let removal = message(bot, |message| match message {
        ServerMessage::PartyRemoved(removal) if removal.member == id.0 => Some(removal),
        _ => None,
    })
    .await;
    assert_eq!(removal.reason, reason);
}

async fn disbanded(bot: &mut Bot, reason: PartyDisbandedReason) {
    let end = message(bot, |message| match message {
        ServerMessage::PartyDisbanded(end) => Some(end),
        _ => None,
    })
    .await;
    assert_eq!(end.reason, reason);
}

async fn leader(bot: &mut Bot, expected: CharId) {
    let change = message(bot, |message| match message {
        ServerMessage::PartyLeader(change) => Some(change),
        _ => None,
    })
    .await;
    assert_eq!(change.member, expected.0);
}

async fn move_zone(bot: &mut Bot, zone: u16) {
    bot.gm_command(&format!("zone {zone}")).unwrap();
    let change = message(bot, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change),
        _ => None,
    })
    .await;
    assert_eq!(change.zone, zone);
    bot.zone_ready(zone).await.unwrap();
}

/// The entity state bits `id` shows to `bot`, from the next `EntityState` about it.
async fn state_of(bot: &mut Bot, id: EntityId) -> u32 {
    message(bot, |message| match message {
        ServerMessage::EntityState(state) if state.id == id => Some(state.state),
        _ => None,
    })
    .await
}

const CHECK_RULES: &str = r#"
return {
    party_allowed = function(_, invitee, clan_only)
        if clan_only and invitee.name == "Second" then
            return "clan"
        end
        return "ok"
    end,
    party_form_clan_only = function(_, invitee) return invitee.name == "First" end,
}
"#;

/// NQS-062, NQS-063: a promotion in one party leaves another inviter's pending invitation live:
/// it is accepted after the promotion and forms that inviter's party.
#[tokio::test]
async fn nqs_062_063_a_promotion_keeps_other_inviters_invitations() {
    let _timed = Timed::start("nqs_063_promote_invites");
    let world = party_world(party_content("", "[party]\ninvite_interval=0.0")).await;
    let players = ["Chief", "Buddy", "Other", "Stranger"].map(|name| Player::at(name, 1));
    let ids = seed(&world, &players).await;
    let (mut chief, _, _) = world.join("Chief", ids[0]).await;
    let (mut buddy, _, _) = world.join("Buddy", ids[1]).await;
    let (mut other, _, _) = world.join("Other", ids[2]).await;
    let (mut stranger, _, _) = world.join("Stranger", ids[3]).await;
    form(&mut chief, &mut buddy, [ids[0], ids[1]], "Buddy").await;
    invite(&other, "Stranger");
    invited(&mut stranger, ids[2]).await;
    chief.party_promote(PartyPromote { member: ids[1].0 }).unwrap();
    leader(&mut chief, ids[1]).await;
    answer(&stranger, ids[2], true, false);
    party_copy(&mut other, &[ids[2], ids[3]]).await;
    party_copy(&mut stranger, &[ids[2], ids[3]]).await;
    world.end().await;
}

/// NQS-063, NQS-084: a member leaving withdraws only its own requests: a seeker's pending join ask
/// to the leader survives another member leaving, and the leader's acceptance then adds it.
#[tokio::test]
async fn nqs_063_084_a_member_leaving_keeps_other_join_asks() {
    let _timed = Timed::start("nqs_084_leave_asks");
    let world = party_world(party_content(
        "",
        "[party]\ninvite_interval=0.0\n[board]\nquery_interval=0.0",
    ))
    .await;
    let players = ["Chief", "Buddy", "Leaver", "Seeker"].map(|name| Player::at(name, 1));
    let ids = seed(&world, &players).await;
    let (mut chief, _, _) = world.join("Chief", ids[0]).await;
    let (mut buddy, _, _) = world.join("Buddy", ids[1]).await;
    let (mut leaver, _, _) = world.join("Leaver", ids[2]).await;
    let (mut seeker, _, _) = world.join("Seeker", ids[3]).await;
    form(&mut chief, &mut buddy, [ids[0], ids[1]], "Buddy").await;
    join(&mut chief, &mut leaver, ids[0], &ids[..3], "Leaver").await;
    register(&chief, BoardKind::Party, "Recruiting");
    board_result(&mut chief, BoardAction::Register, BoardKind::Party, PartyCode::Ok).await;
    asked(&mut chief, &seeker, ids[3]).await;
    leaver.party_leave().unwrap();
    removed(&mut chief, ids[2], PartyRemovedReason::Left).await;
    chief
        .board_join_answer(BoardJoinAnswer {
            seeker: ids[3].0,
            accept: true,
        })
        .unwrap();
    party_copy(&mut seeker, &[ids[0], ids[1], ids[3]]).await;
    world.end().await;
}

const LIVE_VIEW_RULES: &str = r#"
return {
    party_allowed = function(_, invitee)
        if invitee.money == 7 then
            return "not_allowed"
        end
        return "ok"
    end,
}
"#;

/// NQS-062, NQS-084: `party_allowed` sees the characters as they are when a request is checked,
/// not as they entered the world: money the joiner gained after its invitation fails the
/// acceptance's re-check (`not_allowed` to both), a seeker that has it is declined `not_allowed`
/// when it asks to join a registered party, and one that gained it after asking is declined
/// `not_allowed` when the leader accepts.
#[tokio::test]
async fn nqs_062_084_party_rules_see_the_characters_as_they_are_now() {
    let _timed = Timed::start("nqs_062_084_live");
    let world = party_world(
        party_content("", "[party]\ninvite_interval=0.0\n[board]\nquery_interval=0.0").rules(LIVE_VIEW_RULES),
    )
    .await;
    let players = [
        Player::at("Chief", 1),
        Player::at("Buddy", 1),
        Player {
            gm: true,
            ..Player::at("Joiner", 1)
        },
        Player {
            gm: true,
            ..Player::at("Seeker", 1)
        },
    ];
    let ids = seed(&world, &players).await;
    let (mut chief, _, _) = world.join("Chief", ids[0]).await;
    let (mut buddy, _, _) = world.join("Buddy", ids[1]).await;
    let (mut joiner, _, _) = world.join("Joiner", ids[2]).await;
    let (mut seeker, _, _) = world.join("Seeker", ids[3]).await;
    form(&mut chief, &mut buddy, [ids[0], ids[1]], "Buddy").await;
    invite(&chief, "Joiner");
    invited(&mut joiner, ids[0]).await;
    assert!(gm_reply(&mut joiner, "money 7").await.ok);
    answer(&joiner, ids[0], true, false);
    refused(&mut chief, "Joiner", PartyCode::NotAllowed).await;
    refused(&mut joiner, "Chief", PartyCode::NotAllowed).await;

    register(&chief, BoardKind::Party, "Recruiting");
    board_result(&mut chief, BoardAction::Register, BoardKind::Party, PartyCode::Ok).await;
    assert!(gm_reply(&mut seeker, "money 7").await.ok);
    seeker
        .board_join_ask(BoardJoinAsk {
            leader: "Chief".into(),
        })
        .unwrap();
    board_declined(&mut seeker, PartyCode::NotAllowed).await;
    // Asked without it, then gained before the leader accepts: the acceptance declines it.
    assert!(gm_reply(&mut seeker, "money 0").await.ok);
    asked(&mut chief, &seeker, ids[3]).await;
    assert!(gm_reply(&mut seeker, "money 7").await.ok);
    chief
        .board_join_answer(BoardJoinAnswer {
            seeker: ids[3].0,
            accept: true,
        })
        .unwrap();
    board_declined(&mut seeker, PartyCode::NotAllowed).await;
    world.end().await;
}

/// NQS-060, NQS-062, NQS-063: a formation sends both players `PartyInfo` then the leader and the
/// joiner as `PartyMember`; a joiner of an existing party gets the whole party and the others its
/// `PartyMember`; an acceptance re-checks the rules with the clan-only result stored on
/// formation (`clan`, to both); a member may not invite (`not_leader`); the party plus its pending
/// invitations may not pass `max_size` (`full`); the leader-only requests and their refusals;
/// promotion (`PartyLeader` to all), kick and leave (`PartyRemoved`), the leader leaving
/// promotes the first member, and disband (`PartyDisbanded { leader }`); a party of two whose
/// leader leaves is disbanded `too_few` for both, with no `PartyRemoved`.
#[tokio::test]
async fn nqs_060_062_063_formation_acceptance_and_management() {
    let _timed = Timed::start("nqs_060_063");
    let world = party_world(
        party_content(
            "[party]\nmax_size=4",
            "[party]\ninvite_interval=0.0\ncross_nation=false\nsame_zone=true",
        )
        .rules(CHECK_RULES),
    )
    .await;
    let players = ["Chief", "First", "Second", "Third", "Last", "Other"].map(|name| Player::at(name, 1));
    let ids = seed(&world, &players).await;
    let mut bots = Vec::new();
    let mut entities = Vec::new();
    for (player, &id) in players.iter().zip(&ids) {
        let (bot, entity, _) = world.join(player.name, id).await;
        bots.push(bot);
        entities.push(entity);
    }
    let [chief, first, second, third, last, other] = bots.as_mut_slice() else {
        unreachable!()
    };
    invite(chief, "First");
    invited(first, ids[0]).await;
    invite(other, "First");
    refused(other, "First", PartyCode::Pending).await;
    invite(chief, "Second");
    invited(second, ids[0]).await;
    answer(first, ids[0], true, false);
    let (copy, shown) = party_copy_members(chief, &ids[..2]).await;
    assert_eq!(copy, party_copy(first, &ids[..2]).await);
    // Members in the receiver's zone come with their entities.
    assert_eq!(shown, [Some(entities[0]), Some(entities[1])]);
    // The formation stored `party_form_clan_only` (true: First), so Second is refused `clan`.
    answer(second, ids[0], true, false);
    refused(chief, "Second", PartyCode::Clan).await;
    refused(second, "Chief", PartyCode::Clan).await;
    invite(first, "Third");
    refused(first, "Third", PartyCode::NotLeader).await;
    invite(other, "Chief");
    refused(other, "Chief", PartyCode::Busy).await;
    join(chief, third, ids[0], &[ids[0], ids[1], ids[3]], "Third").await;
    // Three members and one pending invitation fill a party of four.
    invite(chief, "Last");
    invited(last, ids[0]).await;
    invite(chief, "Other");
    refused(chief, "Other", PartyCode::Full).await;
    answer(last, ids[0], true, false);
    party_copy(last, &[ids[0], ids[1], ids[3], ids[4]]).await;
    // The members get the joiner's `PartyMember` while they only wait (no request of their
    // own), and no new party copy (`PartyInfo`) up to a later session round trip.
    for bot in [&mut *chief, &mut *first, &mut *third] {
        let mut seen = until(
            bot,
            |message| matches!(message, ServerMessage::PartyMember(member) if member.member.id == ids[4].0),
        )
        .await;
        seen.extend(session_barrier(bot).await);
        assert!(
            !seen
                .iter()
                .any(|message| matches!(message, ServerMessage::PartyInfo(_))),
            "{seen:?}"
        );
    }

    chief.party_kick(PartyKick { member: ids[0].0 }).unwrap();
    result(chief, PartyCode::Self_).await;
    chief.party_promote(PartyPromote { member: ids[5].0 }).unwrap();
    result(chief, PartyCode::NotMember).await;
    other.party_leave().unwrap();
    result(other, PartyCode::NotMember).await;
    chief.party_promote(PartyPromote { member: ids[1].0 }).unwrap();
    for bot in [&mut *chief, &mut *first, &mut *last] {
        leader(bot, ids[1]).await;
    }
    chief.party_disband().unwrap();
    result(chief, PartyCode::NotLeader).await;
    first.party_kick(PartyKick { member: ids[3].0 }).unwrap();
    removed(third, ids[3], PartyRemovedReason::Kicked).await;
    removed(chief, ids[3], PartyRemovedReason::Kicked).await;
    // The leader leaves: the first member in join order leads.
    first.party_leave().unwrap();
    removed(first, ids[1], PartyRemovedReason::Left).await;
    leader(last, ids[0]).await;
    chief.party_disband().unwrap();
    disbanded(chief, PartyDisbandedReason::Leader).await;
    disbanded(last, PartyDisbandedReason::Leader).await;
    first.party_leave().unwrap();
    result(first, PartyCode::NotMember).await;

    // A leader leaving a party of two: only `PartyDisbanded { too_few }`, to both.
    // The same name may be invited again 3 s on (NQS-061), on Tokio's clock.
    tokio::time::pause();
    tokio::time::advance(Duration::from_millis(3_100)).await;
    tokio::time::resume();
    form(chief, first, [ids[0], ids[1]], "First").await;
    chief.party_leave().unwrap();
    for bot in [&mut *chief, &mut *first] {
        let reason = message(bot, |message| match message {
            ServerMessage::PartyDisbanded(end) => Some(end.reason),
            ServerMessage::PartyRemoved(removal) => panic!("PartyRemoved before the disband: {removal:?}"),
            ServerMessage::PartyLeader(change) => panic!("PartyLeader before the disband: {change:?}"),
            _ => None,
        })
        .await;
        assert_eq!(reason, PartyDisbandedReason::TooFew);
    }
    world.end().await;
}

/// NQS-062, NQS-064: a decline and a blocking decline answer the inviter `declined` and `blocked`;
/// an acceptance from another zone is refused `zone` to both; with `zone_change = leave` a zone
/// change removes the member (`PartyRemoved { zone }`) before its `ZoneChange`; a member who
/// leaves the world stays in grace (`PartyMemberInfo` offline, no entity), and returning within
/// it gets the party again once in its zone, and nothing of it before; an invitation expires after `invite_timeout` (`timeout`); a member past
/// its grace is removed `offline`; with `leader_leaves = disband` the leader's leave disbands.
#[tokio::test]
async fn nqs_062_064_declines_zone_change_grace_and_expiry() {
    let _timed = Timed::start("nqs_062_064");
    let world = party_world(party_content(
        "[party]\nmembers_invite=true",
        "[party]\ninvite_interval=0.0\ninvite_timeout=5.0\nsame_zone=true\nleader_leaves='disband'\n\
         zone_change='leave'\ndisconnect_grace=2.0\nloot_modes=['round_robin']",
    ))
    .await;
    let players = [
        Player::at("Chief", 1),
        Player::at("Buddy", 1),
        Player::at("Decliner", 1),
        Player::at("Blocker", 1),
        Player::at("Timeout", 1),
        Player {
            gm: true,
            ..Player::at("Traveller", 1)
        },
        Player::at("Third", 1),
    ];
    let ids = seed(&world, &players).await;
    let (mut chief, _, _) = world.join("Chief", ids[0]).await;
    let (mut buddy, _, _) = world.join("Buddy", ids[1]).await;
    let (mut decliner, _, _) = world.join("Decliner", ids[2]).await;
    let (mut blocker, _, _) = world.join("Blocker", ids[3]).await;
    let (mut sleeper, _, _) = world.join("Timeout", ids[4]).await;
    let (mut traveller, _, _) = world.join("Traveller", ids[5]).await;
    let (mut third, _, _) = world.join("Third", ids[6]).await;
    form(&mut chief, &mut buddy, [ids[0], ids[1]], "Buddy").await;
    for (bot, name, block, code) in [
        (&mut decliner, "Decliner", false, PartyCode::Declined),
        (&mut blocker, "Blocker", true, PartyCode::Blocked),
    ] {
        invite(&buddy, name);
        invited(bot, ids[1]).await;
        answer(bot, ids[1], false, block);
        refused(&mut buddy, name, code).await;
    }
    invite(&buddy, "Traveller");
    invited(&mut traveller, ids[1]).await;
    move_zone(&mut traveller, 2).await;
    answer(&traveller, ids[1], true, false);
    refused(&mut buddy, "Traveller", PartyCode::Zone).await;
    refused(&mut traveller, "Buddy", PartyCode::Zone).await;

    join(&mut chief, &mut third, ids[0], &[ids[0], ids[1], ids[6]], "Third").await;
    move_zone(&mut traveller, 1).await;
    join(
        &mut chief,
        &mut traveller,
        ids[0],
        &[ids[0], ids[1], ids[6], ids[5]],
        "Traveller",
    )
    .await;
    traveller.gm_command("zone 2").unwrap();
    let reason = message(&mut traveller, |message| match message {
        ServerMessage::PartyRemoved(removal) if removal.member == ids[5].0 => Some(removal.reason),
        ServerMessage::ZoneChange(_) => panic!("zone change before party removal"),
        _ => None,
    })
    .await;
    assert_eq!(reason, PartyRemovedReason::Zone);
    removed(&mut chief, ids[5], PartyRemovedReason::Zone).await;

    // Grace: offline and back.
    let leave = ClientMessage::ReturnToCharacterSelect(ReturnToCharacterSelect {});
    buddy.send(leave.clone()).unwrap();
    message(&mut buddy, |message| {
        matches!(message, ServerMessage::CharacterList(_)).then_some(())
    })
    .await;
    let offline = message(&mut chief, |message| match message {
        ServerMessage::PartyMemberInfo(info) if info.member == ids[1].0 && !info.online => Some(info),
        _ => None,
    })
    .await;
    assert_eq!(offline.entity, None);
    let entry = buddy.select_character(ids[1].0).await.unwrap();
    // Until it is in its zone again, a returning member is sent nothing of its party; then it
    // gets the whole party.
    chief
        .party_loot(PartyLoot {
            mode: PartyLootMode::RoundRobin,
        })
        .unwrap();
    result(&mut chief, PartyCode::Ok).await;
    let entered = buddy.zone_ready(entry.zone).await.unwrap();
    assert!(entered.party_events.is_empty(), "{:?}", entered.party_events);
    let copy = party_copy(&mut buddy, &[ids[0], ids[1], ids[6]]).await;
    assert_eq!(copy.loot, PartyLootMode::RoundRobin);
    let online = message(&mut chief, |message| match message {
        ServerMessage::PartyMemberInfo(info) if info.member == ids[1].0 && info.entity.is_some() => {
            Some(info)
        }
        _ => None,
    })
    .await;
    assert!(online.online);
    assert_eq!(online.entity, Some(entry.entity));

    // The invitation's 5 s and the 2 s grace on Tokio's clock.
    paused(async {
        invite(&buddy, "Timeout");
        invited(&mut sleeper, ids[1]).await;
        tokio::time::advance(Duration::from_millis(4_900)).await;
        let seen = session_barrier(&mut buddy).await;
        assert!(
            !seen
                .iter()
                .any(|message| matches!(message, ServerMessage::PartyRefused(_))),
            "{seen:?}"
        );
        tokio::time::advance(Duration::from_millis(400)).await;
        refused(&mut buddy, "Timeout", PartyCode::Timeout).await;

        third.send(leave).unwrap();
        message(&mut third, |message| {
            matches!(message, ServerMessage::CharacterList(_)).then_some(())
        })
        .await;
        tokio::time::advance(Duration::from_millis(2_500)).await;
        removed(&mut chief, ids[6], PartyRemovedReason::Offline).await;
    })
    .await;
    join(
        &mut chief,
        &mut blocker,
        ids[0],
        &[ids[0], ids[1], ids[3]],
        "Blocker",
    )
    .await;
    chief.party_leave().unwrap();
    removed(&mut buddy, ids[0], PartyRemovedReason::Left).await;
    disbanded(&mut buddy, PartyDisbandedReason::LeaderLeft).await;
    world.end().await;
}

/// NQS-061 step 5 (Q-1441): an invitee with a trade open is `busy` at the invitation already.
#[tokio::test]
async fn nqs_061_an_invitee_with_a_trade_open_is_busy() {
    let _timed = Timed::start("nqs_061_trade");
    let world = party_world(party_content("", "[party]\ninvite_interval=0.0")).await;
    let players = [
        Player::at("Chief", 1),
        Player::at("Trader", 1),
        Player::at("Partner", 1),
    ];
    let ids = seed(&world, &players).await;
    let (mut chief, _, _) = world.join("Chief", ids[0]).await;
    let (mut trader, _, _) = world.join("Trader", ids[1]).await;
    let (mut partner, partner_entity, _) = world.join("Partner", ids[2]).await;
    trader.ask_trade(partner_entity).unwrap();
    message(&mut partner, |message| {
        matches!(message, ServerMessage::TradeAsked(_)).then_some(())
    })
    .await;
    partner.answer_trade(true).unwrap();
    message(&mut trader, |message| match message {
        ServerMessage::TradeState(state) if state.state == cs_bot::proto::TradePhase::Open => Some(()),
        _ => None,
    })
    .await;
    invite(&chief, "Trader");
    refused(&mut chief, "Trader", PartyCode::Busy).await;
    world.end().await;
}

/// NQS-062, NQS-063: a disband withdraws only its own party's invitations: another player's
/// pending invitation stays and its acceptance forms that party.
#[tokio::test]
async fn nqs_062_063_a_disband_keeps_other_invitations() {
    let _timed = Timed::start("nqs_063_disband");
    let world = party_world(party_content("", "[party]\ninvite_interval=0.0")).await;
    let players = ["Chief", "First", "Other", "Third"].map(|name| Player::at(name, 1));
    let ids = seed(&world, &players).await;
    let (mut chief, _, _) = world.join("Chief", ids[0]).await;
    let (mut first, _, _) = world.join("First", ids[1]).await;
    let (mut other, _, _) = world.join("Other", ids[2]).await;
    let (mut third, _, _) = world.join("Third", ids[3]).await;
    form(&mut chief, &mut first, [ids[0], ids[1]], "First").await;
    invite(&other, "Third");
    invited(&mut third, ids[2]).await;
    chief.party_disband().unwrap();
    for bot in [&mut chief, &mut first] {
        disbanded(bot, PartyDisbandedReason::Leader).await;
    }
    answer(&third, ids[2], true, false);
    let info = party_copy(&mut other, &[ids[2], ids[3]]).await;
    assert_eq!(party_copy(&mut third, &[ids[2], ids[3]]).await, info);
    world.end().await;
}

/// NQS-062: an inviter that leaves its party loses its pending invitations: their acceptance is
/// ignored (no `PartyInfo`, no `PartyRefused`).
#[tokio::test]
async fn nqs_062_an_inviter_leaving_its_party_loses_its_invitations() {
    let _timed = Timed::start("nqs_062_inviter_left");
    let world = party_world(party_content(
        "[party]\nmembers_invite=true",
        "[party]\ninvite_interval=0.0",
    ))
    .await;
    let players = ["Chief", "First", "Second", "Third"].map(|name| Player::at(name, 1));
    let ids = seed(&world, &players).await;
    let (mut chief, _, _) = world.join("Chief", ids[0]).await;
    let (mut first, _, _) = world.join("First", ids[1]).await;
    let (mut second, _, _) = world.join("Second", ids[2]).await;
    let (mut third, third_entity, _) = world.join("Third", ids[3]).await;
    form(&mut chief, &mut first, [ids[0], ids[1]], "First").await;
    join(
        &mut chief,
        &mut second,
        ids[0],
        &[ids[0], ids[1], ids[2]],
        "Second",
    )
    .await;
    invite(&first, "Third");
    invited(&mut third, ids[1]).await;
    first.party_leave().unwrap();
    for bot in [&mut chief, &mut first, &mut second] {
        removed(bot, ids[1], PartyRemovedReason::Left).await;
    }
    answer(&third, ids[1], true, false);
    let seen = zone_barrier(&mut third, third_entity).await;
    assert!(
        !seen.iter().any(|message| matches!(
            message,
            ServerMessage::PartyInfo(_) | ServerMessage::PartyRefused(_)
        )),
        "{seen:?}"
    );
    world.end().await;
}

/// NQS-062, NQS-063 (Q-1729): with `members_invite` off, a leader that promotes another member
/// stops being able to invite, so its pending invitation is withdrawn at the promotion: the
/// invitee's acceptance is ignored (no `PartyInfo`, no `PartyRefused` to either player) and the
/// party keeps its two members, as the new leader's own invitation then shows. With
/// `members_invite` on, the same acceptance joins the promoted party.
#[tokio::test]
async fn nqs_062_063_q_1729_a_promotion_withdraws_the_old_leaders_invitations() {
    let _timed = Timed::start("nqs_062_q_1729_promotion");
    promotion_with_an_invitation_pending(false).await;
    promotion_with_an_invitation_pending(true).await;
}

/// Chief and Member form a party, Chief invites Outsider, then promotes Member; Outsider accepts.
async fn promotion_with_an_invitation_pending(members_invite: bool) {
    let world = party_world(party_content(
        &format!("[party]\nmembers_invite={members_invite}"),
        "[party]\ninvite_interval=0.0",
    ))
    .await;
    let players = ["Chief", "Member", "Outsider"].map(|name| Player::at(name, 1));
    let ids = seed(&world, &players).await;
    let (mut chief, chief_entity, _) = world.join("Chief", ids[0]).await;
    let (mut member, _, _) = world.join("Member", ids[1]).await;
    let (mut outsider, outsider_entity, _) = world.join("Outsider", ids[2]).await;
    form(&mut chief, &mut member, [ids[0], ids[1]], "Member").await;
    invite(&chief, "Outsider");
    invited(&mut outsider, ids[0]).await;
    chief.party_promote(PartyPromote { member: ids[1].0 }).unwrap();
    for bot in [&mut chief, &mut member] {
        leader(bot, ids[1]).await;
    }
    answer(&outsider, ids[0], true, false);
    let promoted = [ids[1], ids[0], ids[2]];
    if members_invite {
        party_copy(&mut outsider, &promoted).await;
        for bot in [&mut chief, &mut member] {
            let joined = message(bot, |message| match message {
                ServerMessage::PartyMember(row) => Some(row.member.id),
                _ => None,
            })
            .await;
            assert_eq!(joined, ids[2].0);
        }
        world.end().await;
        return;
    }
    let seen = zone_barrier(&mut outsider, outsider_entity).await;
    assert!(
        !seen.iter().any(|message| matches!(
            message,
            ServerMessage::PartyInfo(_) | ServerMessage::PartyMember(_) | ServerMessage::PartyRefused(_)
        )),
        "{seen:?}"
    );
    let seen = zone_barrier(&mut chief, chief_entity).await;
    assert!(
        !seen.iter().any(|message| matches!(
            message,
            ServerMessage::PartyMember(_) | ServerMessage::PartyRefused(_)
        )),
        "{seen:?}"
    );
    // The party is unchanged and Outsider holds no invitation: the new leader's invitation is
    // not `pending`, and its acceptance shows the two members before the joiner.
    invite(&member, "Outsider");
    invited(&mut outsider, ids[1]).await;
    answer(&outsider, ids[1], true, false);
    party_copy(&mut outsider, &promoted).await;
    world.end().await;
}

/// NQS-061: an invitation finds its player by the current name: after a rename the old name is
/// `not_found` and the new one is invited.
#[tokio::test]
async fn nqs_061_an_invitation_names_the_player_by_its_current_name() {
    let _timed = Timed::start("nqs_061_rename");
    let world = party_world(party_content("", "[party]\ninvite_interval=0.0")).await;
    let players = [
        Player {
            gm: true,
            ..Player::at("Chief", 1)
        },
        Player::at("Member", 1),
    ];
    let ids = seed(&world, &players).await;
    let (mut chief, _, _) = world.join("Chief", ids[0]).await;
    let (mut member, _, _) = world.join("Member", ids[1]).await;
    assert!(gm_reply(&mut chief, "rename Member Nova").await.ok);
    invite(&chief, "Member");
    refused(&mut chief, "Member", PartyCode::NotFound).await;
    invite(&chief, "Nova");
    invited(&mut member, ids[0]).await;
    world.end().await;
}

/// CSS-142 (Q-2592): after a rename `EntityName` reaches the renamed player and the member in its
/// interest area, and `PartyMember` with the new name goes to the member it does not reach (here
/// in another zone), a replacement of a known row; none to the others.
#[tokio::test]
async fn css_142_q_2592_a_rename_reaches_party_members_out_of_view_by_party_member() {
    let _timed = Timed::start("css_142_party_rename");
    let world = party_world(party_content("", "[party]\ninvite_interval=0.0")).await;
    let players = [
        Player {
            gm: true,
            ..Player::at("Chief", 1)
        },
        Player::at("Near", 1),
        Player {
            gm: true,
            ..Player::at("Far", 1)
        },
    ];
    let ids = seed(&world, &players).await;
    let (mut chief, chief_entity, _) = world.join("Chief", ids[0]).await;
    let (mut near, near_entity, _) = world.join("Near", ids[1]).await;
    let (mut far, far_entity, _) = world.join("Far", ids[2]).await;
    form(&mut chief, &mut near, [ids[0], ids[1]], "Near").await;
    join(&mut chief, &mut far, ids[0], &ids, "Far").await;
    move_zone(&mut far, 2).await;
    zone_barrier(&mut near, near_entity).await;

    let renamed = |message: &ServerMessage| {
        matches!(message, ServerMessage::PartyMember(row)
            if row.member.id == ids[0].0 && row.member.name == "Chieftain")
    };
    let named = |message: &ServerMessage| {
        matches!(message, ServerMessage::EntityName(name)
            if name.id == chief_entity && name.name == "Chieftain")
    };
    chief.gm_command("rename Chief Chieftain").unwrap();
    let seen = until(&mut chief, |message| {
        matches!(message, ServerMessage::GmResult(_))
    })
    .await;
    assert!(
        matches!(seen.last(), Some(ServerMessage::GmResult(reply)) if reply.ok),
        "{seen:?}"
    );
    assert!(seen.iter().any(named), "{seen:?}");
    assert!(!seen.iter().any(renamed), "{seen:?}");

    // In view: `EntityName` only.
    let mut seen = until(&mut near, named).await;
    seen.extend(zone_barrier(&mut near, near_entity).await);
    assert!(!seen.iter().any(renamed), "{seen:?}");
    // In another zone: the party row with the new name, and no `EntityName`.
    let seen = until(&mut far, renamed).await;
    assert!(!seen.iter().any(named), "{seen:?}");
    let row = match seen.last() {
        Some(ServerMessage::PartyMember(row)) => row.member.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!((row.leader, row.zone, row.entity), (true, 1, None));
    assert!(!zone_barrier(&mut far, far_entity).await.iter().any(renamed));
    world.end().await;
}

/// NQS-064, NQS-069: with the default `zone_change` a member entering a zone gets `PartyMemberInfo` of
/// every other member as seen from there: back in the zone of the others, with their entities;
/// NQS-069: there its spawn carries `in_party`.
#[tokio::test]
async fn nqs_064_069_a_member_entering_a_zone_gets_the_others_and_shows_its_party() {
    let _timed = Timed::start("nqs_064_enter");
    let world = party_world(party_content("", "[party]\ninvite_interval=0.0")).await;
    let players = [
        Player::at("Chief", 1),
        Player {
            gm: true,
            ..Player::at("Traveller", 1)
        },
    ];
    let ids = seed(&world, &players).await;
    let (mut chief, chief_entity, _) = world.join("Chief", ids[0]).await;
    let (mut traveller, _, _) = world.join("Traveller", ids[1]).await;
    form(&mut chief, &mut traveller, [ids[0], ids[1]], "Traveller").await;
    move_zone(&mut traveller, 2).await;
    traveller.gm_command("zone 1").unwrap();
    message(&mut traveller, |message| {
        matches!(message, ServerMessage::ZoneChange(change) if change.zone == 1).then_some(())
    })
    .await;
    let entry = traveller.zone_ready(1).await.unwrap();
    let mut seen = entry.party_events;
    seen.extend(zone_barrier(&mut traveller, chief_entity).await);
    let chief_info: Vec<_> = seen
        .iter()
        .filter_map(|message| match message {
            ServerMessage::PartyMemberInfo(info) if info.member == ids[0].0 => Some(info.entity),
            _ => None,
        })
        .collect();
    assert_eq!(chief_info, [Some(chief_entity)], "{seen:?}");
    // NQS-069: its spawn there carries its party bits.
    let bits = message(&mut chief, |message| match message {
        ServerMessage::EntitySpawn(spawn) if spawn.name == "Traveller" => Some(spawn.state),
        _ => None,
    })
    .await;
    assert_eq!(bits & (IN_PARTY | PARTY_LEADER | RECRUIT_MASK | 1), IN_PARTY);
    world.end().await;
}

/// MSG-003, ZON-091, NQS-064 (Q-1684): with the default `zone_change` a member changing zone
/// stays in its party while the next zone loads, shown online in that zone. A member whose
/// zone fails to load sends `ReturnToCharacterSelect` in `zone_loading`: it gets `CharacterList`
/// with no `ZoneEntered` first, and the party sees it go offline (`PartyMemberInfo` offline, no
/// entity) as after a return from the world. It is saved in the zone it was loading, can select
/// the character again at once, enters that zone and gets its party back, shown online again.
#[tokio::test]
async fn zon_091_party_member_released_while_loading_a_zone_goes_offline_and_returns() {
    let _timed = Timed::start("zon_091_party");
    let world = party_world(party_content("", "[party]\ninvite_interval=0.0")).await;
    let players = [
        Player::at("Chief", 1),
        Player {
            gm: true,
            ..Player::at("Traveller", 1)
        },
    ];
    let ids = seed(&world, &players).await;
    let (mut chief, _, _) = world.join("Chief", ids[0]).await;
    let (mut traveller, _, _) = world.join("Traveller", ids[1]).await;
    form(&mut chief, &mut traveller, [ids[0], ids[1]], "Traveller").await;

    zone_change(&mut traveller, 2).await;
    let loading = message(&mut chief, |message| match message {
        ServerMessage::PartyMemberInfo(info) if info.member == ids[1].0 && info.entity.is_none() => {
            Some(info)
        }
        _ => None,
    })
    .await;
    assert_eq!((loading.online, loading.zone), (true, 2), "{loading:?}");

    traveller
        .send(ClientMessage::ReturnToCharacterSelect(ReturnToCharacterSelect {}))
        .unwrap();
    let before = until(&mut traveller, |message| {
        matches!(message, ServerMessage::CharacterList(_))
    })
    .await;
    assert!(
        !before
            .iter()
            .any(|message| matches!(message, ServerMessage::ZoneEntered(_))),
        "{before:?}"
    );
    assert_eq!(member_online(&mut chief, ids[1], false).await.entity, None);
    assert_eq!(world.saved(ids[1]).await.zone, 2);

    let entry = traveller.select_character(ids[1].0).await.unwrap();
    assert_eq!(entry.zone, 2);
    traveller.zone_ready(2).await.unwrap();
    party_copy(&mut traveller, &[ids[0], ids[1]]).await;
    // Back online in zone 2; the chief, in zone 1, is shown no entity for it (NQS-064).
    let online = member_online(&mut chief, ids[1], true).await;
    assert_eq!((online.zone, online.entity), (2, None));
    world.end().await;
}

/// MSG-003, ZON-091, NQS-064 (Q-1686): a member that returned to character selection and
/// selects its character again is shown online to its party while it enters, before its first
/// zone is ready. Its first zone fails to load and it sends `ReturnToCharacterSelect` in
/// `entering`: it gets `CharacterList` at once, with no `ZoneEntered` or party copy first, and
/// the party sees it go offline again (`PartyMemberInfo` offline, no entity). It is saved
/// unmoved, can select the character again at once, enters normally and gets its party back,
/// shown online in the chief's zone with its entity.
#[tokio::test]
async fn zon_091_party_member_released_while_entering_goes_offline_and_returns() {
    let _timed = Timed::start("zon_091_party_entering");
    let world = party_world(party_content("", "[party]\ninvite_interval=0.0")).await;
    let players = [Player::at("Chief", 1), Player::at("Returner", 1)];
    let ids = seed(&world, &players).await;
    let (mut chief, _, _) = world.join("Chief", ids[0]).await;
    let (mut returner, _, _) = world.join("Returner", ids[1]).await;
    form(&mut chief, &mut returner, [ids[0], ids[1]], "Returner").await;

    // Back at character selection, still a member while offline.
    let leave = ClientMessage::ReturnToCharacterSelect(ReturnToCharacterSelect {});
    returner.send(leave.clone()).unwrap();
    until(&mut returner, |message| {
        matches!(message, ServerMessage::CharacterList(_))
    })
    .await;
    member_online(&mut chief, ids[1], false).await;

    // Selected again: shown online while it enters, with no entity yet.
    let entering = returner.select_character(ids[1].0).await.unwrap();
    assert_eq!((entering.zone, entering.position), (1, players[1].position));
    let shown = member_online(&mut chief, ids[1], true).await;
    assert_eq!((shown.zone, shown.entity), (1, None));

    returner.send(leave).unwrap();
    let before = until(&mut returner, |message| {
        matches!(message, ServerMessage::CharacterList(_))
    })
    .await;
    assert!(
        !before.iter().any(|message| matches!(
            message,
            ServerMessage::ZoneEntered(_) | ServerMessage::PartyInfo(_) | ServerMessage::LogoutCountdown(_)
        )),
        "{before:?}"
    );
    assert_eq!(member_online(&mut chief, ids[1], false).await.entity, None);
    let saved = world.saved(ids[1]).await;
    assert_eq!((saved.zone, saved.position), (1, players[1].position));

    let entry = returner.select_character(ids[1].0).await.unwrap();
    assert_eq!((entry.zone, entry.position), (1, players[1].position));
    returner.zone_ready(1).await.unwrap();
    party_copy(&mut returner, &[ids[0], ids[1]]).await;
    // Shown online while it enters again, then with its entity once it is in the zone.
    let online = message(&mut chief, |message| match message {
        ServerMessage::PartyMemberInfo(info)
            if info.member == ids[1].0 && info.online && info.entity.is_some() =>
        {
            Some(info)
        }
        _ => None,
    })
    .await;
    assert_eq!(online.zone, 1, "{online:?}");
    world.end().await;
}

/// `bot`'s `ZoneChange` to `zone` after the GM command, read; the zone is left loading.
async fn zone_change(bot: &mut Bot, zone: u16) {
    bot.gm_command(&format!("zone {zone}")).unwrap();
    let change = message(bot, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change),
        _ => None,
    })
    .await;
    assert_eq!(change.zone, zone);
}

/// The next `PartyMemberInfo` about `member` that `bot` is sent with `online`.
async fn member_online(bot: &mut Bot, member: CharId, online: bool) -> cs_bot::proto::PartyMemberInfo {
    message(bot, |message| match message {
        ServerMessage::PartyMemberInfo(info) if info.member == member.0 && info.online == online => {
            Some(info)
        }
        _ => None,
    })
    .await
}

/// SES-030, MSG-003, on a database file: a player returning to character selection is in
/// `character_select` from the moment it leaves, while its save still waits for busy storage
/// (its party sees it go offline). An in-world request it sends then is dropped unanswered, and
/// a character-selection request is accepted and refused for the save, not a protocol error.
#[tokio::test]
async fn ses_030_msg_003_a_player_saving_on_its_way_to_character_select_is_in_character_select() {
    use cs_bot::proto::{CreateCharacter, CreateCharacterReason};
    let _timed = Timed::start("ses_030_saving_departure");
    let work = tempfile::tempdir().unwrap();
    let db = work.path().join("cs.db");
    let world = World::start_on_file(
        party_content("", "[party]\ninvite_interval=0.0"),
        |config| {
            config.worlds[0].save_retry.initial = Duration::from_millis(30);
            config.storage.busy_timeout = Duration::from_millis(30);
            config.storage.task.max_write_retries = 0;
        },
        &db,
    )
    .await;
    let ids = seed(&world, &[Player::at("Chief", 1), Player::at("Returner", 1)]).await;
    let (mut chief, _, _) = world.join("Chief", ids[0]).await;
    let (mut returner, _, _) = world.join("Returner", ids[1]).await;
    form(&mut chief, &mut returner, [ids[0], ids[1]], "Returner").await;

    let busy = rusqlite::Connection::open(&db).unwrap();
    busy.execute_batch("BEGIN IMMEDIATE").unwrap();
    returner
        .send(ClientMessage::ReturnToCharacterSelect(ReturnToCharacterSelect {}))
        .unwrap();
    member_online(&mut chief, ids[1], false).await;
    returner
        .send(ClientMessage::ChatSend(ChatSend {
            channel: ChatChannel::Say,
            to: None,
            text: "still here".to_owned(),
        }))
        .unwrap();
    returner
        .send(ClientMessage::CreateCharacter(CreateCharacter {
            slot: 1,
            name: "Second".to_owned(),
            nation: 1,
            race: 1,
            class: 1,
            appearance: vec![0, 0],
            stats: Vec::new(),
        }))
        .unwrap();
    let refused = until(&mut returner, |message| {
        matches!(message, ServerMessage::CreateCharacterResult(_))
    })
    .await;
    assert!(
        matches!(refused.last(), Some(ServerMessage::CreateCharacterResult(result))
            if result.result == CreateCharacterReason::NotAllowed),
        "{refused:?}"
    );
    assert!(
        !refused.iter().any(|message| matches!(
            message,
            ServerMessage::ChatFail(_) | ServerMessage::ChatReceive(_)
        )),
        "{refused:?}"
    );
    busy.execute_batch("ROLLBACK").unwrap();
    until(&mut returner, |message| {
        matches!(message, ServerMessage::CharacterList(_))
    })
    .await;
    world.end().await;
}

/// SRV-011, SES-015, ZON-091 (Q-1684), on a database file: two members change zone while
/// storage is busy, so each transfer's own save cannot complete, and each returns to character
/// selection from `zone_loading`. Each is released at once (its party sees it go offline) while
/// its save waits for storage. One waits for its `CharacterList`, which comes once storage is
/// free; the other disconnects before storage is free, and its account is released only once its
/// save is done. Both are saved in the zone they were loading and can be selected again.
#[tokio::test]
async fn zon_091_release_while_loading_saves_through_busy_storage_and_a_disconnect() {
    let _timed = Timed::start("zon_091_busy_storage");
    let work = tempfile::tempdir().unwrap();
    let db = work.path().join("cs.db");
    let world = World::start_on_file(
        party_content("", "[party]\ninvite_interval=0.0"),
        |config| {
            config.worlds[0].simulation_seed = Some(20);
            config.worlds[0].save_retry.initial = Duration::from_millis(30);
            config.storage.busy_timeout = Duration::from_millis(30);
            // A busy write fails back to the session at once, which retries it (SRV-011).
            config.storage.task.max_write_retries = 0;
        },
        &db,
    )
    .await;
    let players = [
        Player::at("Chief", 1),
        Player {
            gm: true,
            ..Player::at("Returner", 1)
        },
        Player {
            gm: true,
            ..Player::at("Leaver", 1)
        },
    ];
    let ids = seed(&world, &players).await;
    let (mut chief, _, _) = world.join("Chief", ids[0]).await;
    let (mut returner, _, _) = world.join("Returner", ids[1]).await;
    let (mut leaver, _, _) = world.join("Leaver", ids[2]).await;
    form(&mut chief, &mut returner, [ids[0], ids[1]], "Returner").await;
    join(&mut chief, &mut leaver, ids[0], &ids, "Leaver").await;

    let busy = rusqlite::Connection::open(&db).unwrap();
    busy.execute_batch("BEGIN IMMEDIATE").unwrap();
    zone_change(&mut returner, 2).await;
    zone_change(&mut leaver, 2).await;
    let leave = ClientMessage::ReturnToCharacterSelect(ReturnToCharacterSelect {});
    returner.send(leave.clone()).unwrap();
    member_online(&mut chief, ids[1], false).await;
    leaver.send(leave).unwrap();
    member_online(&mut chief, ids[2], false).await;
    drop(leaver);
    busy.execute_batch("ROLLBACK").unwrap();

    let before = until(&mut returner, |message| {
        matches!(message, ServerMessage::CharacterList(_))
    })
    .await;
    assert!(
        !before
            .iter()
            .any(|message| matches!(message, ServerMessage::ZoneEntered(_))),
        "{before:?}"
    );
    assert_eq!(world.saved(ids[1]).await.zone, 2);
    let entry = returner.select_character(ids[1].0).await.unwrap();
    assert_eq!(entry.zone, 2);
    returner.zone_ready(2).await.unwrap();

    // The account is released only once the save is done.
    let mut leaver = world.relogged("Leaver").await;
    assert_eq!(world.saved(ids[2]).await.zone, 2);
    let entry = leaver.select_character(ids[2].0).await.unwrap();
    assert_eq!(entry.zone, 2);
    leaver.zone_ready(2).await.unwrap();
    world.end().await;
}

fn chat(bot: &Bot, text: &str) {
    bot.send_chat(ChatSend {
        channel: ChatChannel::Party,
        to: None,
        text: text.into(),
    })
    .unwrap();
}

async fn hears(bot: &mut Bot, text: &str) -> Option<EntityId> {
    let line = message(bot, |message| match message {
        ServerMessage::ChatReceive(line) => Some(line),
        _ => None,
    })
    .await;
    assert_eq!((line.channel, line.text.as_str()), (ChatChannel::Party, text));
    line.from_id
}

/// NQS-066 (party chat reaches every online member): a member loading its next zone is online
/// to its party, so the lines the others send meanwhile wait for it and reach it after its
/// `ZoneEntered`, in order, with no `from_id` (the loading member sees no entity), ahead of the
/// lines sent after it arrived.
#[tokio::test]
async fn nqs_066_party_chat_sent_while_a_member_loads_reaches_it_on_arrival() {
    let _timed = Timed::start("nqs_066_loading");
    let world = party_world(party_content(
        "",
        "[party]\ninvite_interval=0.0\nchat_scope='world'",
    ))
    .await;
    let players = [
        Player::at("Chief", 1),
        Player {
            gm: true,
            ..Player::at("Traveller", 1)
        },
    ];
    let ids = seed(&world, &players).await;
    let (mut chief, chief_entity, _) = world.join("Chief", ids[0]).await;
    let (mut traveller, _, _) = world.join("Traveller", ids[1]).await;
    form(&mut chief, &mut traveller, [ids[0], ids[1]], "Traveller").await;

    zone_change(&mut traveller, 2).await;
    member_online(&mut chief, ids[1], true).await;
    for line in ["first while loading", "second while loading"] {
        chat(&chief, line);
        assert_eq!(hears(&mut chief, line).await, Some(chief_entity));
    }
    traveller.zone_ready(2).await.unwrap();
    chat(&chief, "after arrival");
    for line in ["first while loading", "second while loading"] {
        assert_eq!(hears(&mut traveller, line).await, None);
    }
    hears(&mut traveller, "after arrival").await;
    world.end().await;
}

/// NQS-065, NQS-066, NQS-068, NQS-069: party chat without a party fails `no_channel`; in a party
/// it reaches every member, across zones with `chat_scope = world` and not with `zone`; the state
/// bits `party_leader` and `in_party` reach the view; the loot mode is the leader's to set among
/// `party.loot_modes` (`not_leader`, `not_allowed`, `ok`) and `PartyInfo` reports it; a member's
/// zone change reaches the others as `PartyMemberInfo` (online, no entity).
#[tokio::test]
async fn nqs_065_066_068_069_chat_scopes_loot_mode_and_state_bits() {
    let _timed = Timed::start("nqs_066");
    for scope in ["world", "zone"] {
        let settings = format!("[party]\nchat_scope='{scope}'\nloot_modes=['round_robin']");
        let world = party_world(party_content("", &settings)).await;
        let players = [
            Player::at("Chief", 1),
            Player {
                gm: true,
                ..Player::at("Buddy", 1)
            },
            Player::at("Other", 1),
        ];
        let ids = seed(&world, &players).await;
        let (mut chief, a, _) = world.join("Chief", ids[0]).await;
        let (mut buddy, b, _) = world.join("Buddy", ids[1]).await;
        let (mut other, other_entity, _) = world.join("Other", ids[2]).await;
        chat(&other, "no party");
        let fail = message(&mut other, |message| match message {
            ServerMessage::ChatFail(fail) => Some(fail),
            _ => None,
        })
        .await;
        assert_eq!(fail.reason, ChatFailReason::NoChannel);
        form(&mut chief, &mut buddy, [ids[0], ids[1]], "Buddy").await;
        world.tick(1).await.unwrap();
        for (entity, flags) in [(a, PARTY_LEADER | IN_PARTY), (b, IN_PARTY)] {
            assert_eq!(
                state_of(&mut other, entity).await & (PARTY_LEADER | IN_PARTY),
                flags
            );
        }
        buddy
            .party_loot(PartyLoot {
                mode: PartyLootMode::RoundRobin,
            })
            .unwrap();
        result(&mut buddy, PartyCode::NotLeader).await;
        chief
            .party_loot(PartyLoot {
                mode: PartyLootMode::Random,
            })
            .unwrap();
        result(&mut chief, PartyCode::NotAllowed).await;
        chief
            .party_loot(PartyLoot {
                mode: PartyLootMode::RoundRobin,
            })
            .unwrap();
        let info = message(&mut buddy, |message| match message {
            ServerMessage::PartyInfo(info) => Some(info),
            _ => None,
        })
        .await;
        assert_eq!(info.loot, PartyLootMode::RoundRobin);
        result(&mut chief, PartyCode::Ok).await;
        chat(&chief, "near");
        assert_eq!(hears(&mut chief, "near").await, Some(a));
        assert_eq!(hears(&mut buddy, "near").await, Some(a));
        let seen = zone_barrier(&mut other, other_entity).await;
        assert!(
            !seen
                .iter()
                .any(|message| matches!(message, ServerMessage::ChatReceive(_))),
            "{seen:?}"
        );

        move_zone(&mut buddy, 2).await;
        let info = message(&mut chief, |message| match message {
            ServerMessage::PartyMemberInfo(info) if info.member == ids[1].0 && info.zone == 2 => Some(info),
            _ => None,
        })
        .await;
        assert!(info.online);
        assert_eq!(info.entity, None);
        chat(&chief, "across zones");
        hears(&mut chief, "across zones").await;
        if scope == "world" {
            assert_eq!(hears(&mut buddy, "across zones").await, None);
        } else {
            let seen = session_barrier(&mut buddy).await;
            assert!(
                !seen
                    .iter()
                    .any(|message| matches!(message, ServerMessage::ChatReceive(_))),
                "{seen:?}"
            );
        }
        buddy.party_leave().unwrap();
        removed(&mut chief, ids[1], PartyRemovedReason::Left).await;
        disbanded(&mut chief, PartyDisbandedReason::TooFew).await;
        // The bits clear with the party.
        world.tick(1).await.unwrap();
        assert_eq!(state_of(&mut other, a).await & (PARTY_LEADER | IN_PARTY), 0);
        world.end().await;
    }
}

/// NQS-065: `PartyVitals` coalesce the latest values of every member that changed, at most once per
/// `vitals_interval`, to every member but the subject; `PartyPositions` carry each member's zone
/// and x, z, once per `positions_interval`.
#[tokio::test]
async fn nqs_065_vitals_coalesce_and_positions() {
    let _timed = Timed::start("nqs_065");
    let world = party_world(party_content(
        "",
        "[party]\ninvite_interval=0.0\nvitals_interval=1.0\npositions_interval=0.5",
    ))
    .await;
    let players = [
        Player::at("Chief", 1),
        Player::at("Buddy", 1),
        Player::at("Other", 2),
    ];
    let ids = seed(&world, &players).await;
    let (mut chief, a, _) = world.join("Chief", ids[0]).await;
    let (mut buddy, b, _) = world.join("Buddy", ids[1]).await;
    let (mut other, other_entity, _) = world.join("Other", ids[2]).await;
    form(&mut chief, &mut buddy, [ids[0], ids[1]], "Buddy").await;
    join(&mut chief, &mut other, ids[0], &ids, "Other").await;
    // The intervals run on Tokio's clock.
    paused(async {
        tokio::time::advance(Duration::from_millis(600)).await;
        let positions = message(&mut other, |message| match message {
            ServerMessage::PartyPositions(positions) => Some(positions.positions),
            _ => None,
        })
        .await;
        assert_eq!(
            positions
                .iter()
                .map(|member| (member.member, member.zone, member.x, member.z))
                .collect::<Vec<_>>(),
            [(ids[0].0, 1, 6.0, 4.0), (ids[1].0, 1, 6.0, 4.0)]
        );
        // None again within the interval.
        zone_barrier(&mut other, other_entity).await;
        tokio::time::advance(Duration::from_millis(100)).await;
        let early = zone_barrier(&mut other, other_entity).await;
        assert!(
            !early
                .iter()
                .any(|message| matches!(message, ServerMessage::PartyPositions(_))),
            "{early:?}"
        );
        // An interval passes with no change, then a change within the next interval waits for its end.
        tokio::time::advance(Duration::from_millis(1_100)).await;
        world.zone(CombatTestCommand::Kill(a)).await;
        tokio::time::advance(Duration::from_millis(200)).await;
        let early = zone_barrier(&mut other, other_entity).await;
        assert!(
            !early
                .iter()
                .any(|message| matches!(message, ServerMessage::PartyVitals(_))),
            "{early:?}"
        );
        world.zone(CombatTestCommand::Kill(b)).await;
        tokio::time::advance(Duration::from_millis(1_100)).await;
        let vitals = message(&mut other, |message| match message {
            ServerMessage::PartyVitals(vitals) => Some(vitals.vitals),
            _ => None,
        })
        .await;
        assert_eq!(
            vitals
                .iter()
                .map(|vital| (vital.member, vital.hp))
                .collect::<Vec<_>>(),
            [(ids[0].0, 0), (ids[1].0, 0)]
        );
        let own_filtered = message(&mut buddy, |message| match message {
            ServerMessage::PartyVitals(vitals) => Some(vitals.vitals),
            _ => None,
        })
        .await;
        assert_eq!(
            own_filtered
                .iter()
                .map(|vital| (vital.member, vital.hp))
                .collect::<Vec<_>>(),
            [(ids[0].0, 0)]
        );
    })
    .await;
    world.end().await;
}

/// NQS-064, NQS-065 (Q-1732): a member that returns within its grace and is online again but
/// still entering gets no `PartyVitals` before its `PartyInfo`, although another member's
/// vitals change and are sent to the rest of the party meanwhile. Once in its zone it gets the
/// copy, carrying that change, and only then `PartyVitals`.
#[tokio::test]
async fn nqs_065_q_1732_a_returning_member_gets_no_vitals_before_its_party_info() {
    let _timed = Timed::start("nqs_065_q_1732");
    let world = party_world(party_content(
        "",
        "[party]\ninvite_interval=0.0\nvitals_interval=1.0\npositions_interval=0.0",
    ))
    .await;
    let players = [
        Player::at("Chief", 1),
        Player::at("Returner", 1),
        Player::at("Watcher", 1),
    ];
    let ids = seed(&world, &players).await;
    let (mut chief, a, _) = world.join("Chief", ids[0]).await;
    let (mut returner, _, _) = world.join("Returner", ids[1]).await;
    let (mut watcher, _, _) = world.join("Watcher", ids[2]).await;
    form(&mut chief, &mut returner, [ids[0], ids[1]], "Returner").await;
    join(&mut chief, &mut watcher, ids[0], &ids, "Watcher").await;

    // Back at character selection, in grace; selected again: online, still entering.
    returner
        .send(ClientMessage::ReturnToCharacterSelect(ReturnToCharacterSelect {}))
        .unwrap();
    until(&mut returner, |message| {
        matches!(message, ServerMessage::CharacterList(_))
    })
    .await;
    member_online(&mut chief, ids[1], false).await;
    let entry = returner.select_character(ids[1].0).await.unwrap();
    assert_eq!(member_online(&mut chief, ids[1], true).await.entity, None);

    // The chief dies while the returner enters; the watcher hears it at the next interval.
    paused(async {
        world.zone(CombatTestCommand::Kill(a)).await;
        tokio::time::advance(Duration::from_millis(1_100)).await;
        message(&mut watcher, |message| match message {
            ServerMessage::PartyVitals(vitals)
                if vitals.vitals.iter().any(|v| v.member == ids[0].0 && v.hp == 0) =>
            {
                Some(())
            }
            _ => None,
        })
        .await;

        // In the zone: nothing of the party before `ZoneEntered`, then the copy before any vitals.
        let entered = returner.zone_ready(entry.zone).await.unwrap();
        assert!(entered.party_events.is_empty(), "{:?}", entered.party_events);
        let seen = until(
            &mut returner,
            |message| matches!(message, ServerMessage::PartyMember(member) if member.member.id == ids[2].0),
        )
        .await;
        assert!(
            !seen
                .iter()
                .any(|message| matches!(message, ServerMessage::PartyVitals(_))),
            "{seen:?}"
        );
        assert_eq!(
            copy_messages(&seen),
            [
                ("info", ids[0].0),
                ("member", ids[0].0),
                ("member", ids[1].0),
                ("member", ids[2].0)
            ]
        );
        let chief_row = seen.iter().find_map(|message| match message {
            ServerMessage::PartyMember(member) if member.member.id == ids[0].0 => Some(member.member.hp),
            _ => None,
        });
        assert_eq!(chief_row, Some(0), "{seen:?}");

        // After the copy, the chief's next change reaches it as `PartyVitals`.
        chief.respawn_request().unwrap();
        session_barrier(&mut chief).await;
        tokio::time::advance(Duration::from_millis(1_100)).await;
        let vitals = message(&mut returner, |message| match message {
            ServerMessage::PartyVitals(vitals) => Some(vitals.vitals),
            ServerMessage::PartyInfo(info) => panic!("a second copy: {info:?}"),
            _ => None,
        })
        .await;
        assert!(
            vitals.iter().any(|v| v.member == ids[0].0 && v.hp > 0),
            "{vitals:?}"
        );
        assert!(vitals.iter().all(|v| v.member != ids[1].0), "{vitals:?}");
    })
    .await;
    world.end().await;
}

fn register(bot: &Bot, kind: BoardKind, text: &str) {
    bot.board_register(BoardRegister {
        kind,
        wanted: u32::MAX,
        message: text.into(),
    })
    .unwrap();
}

async fn board_result(bot: &mut Bot, action: BoardAction, kind: BoardKind, code: PartyCode) {
    let value = message(bot, |message| match message {
        ServerMessage::BoardResult(value) => Some(value),
        _ => None,
    })
    .await;
    assert_eq!((value.action, value.kind, value.code), (action, kind, code));
}

async fn listing(
    bot: &mut Bot,
    page: u16,
    kind: BoardQueryKind,
    zone: Option<u16>,
    level_band: u8,
) -> BoardList {
    bot.board_query(BoardQuery {
        page,
        kind,
        zone,
        level_band,
    })
    .unwrap();
    message(bot, |message| match message {
        ServerMessage::BoardList(value) => Some(value),
        _ => None,
    })
    .await
}

async fn asked(leader: &mut Bot, seeker: &Bot, id: CharId) {
    seeker
        .board_join_ask(BoardJoinAsk {
            leader: "Chief".into(),
        })
        .unwrap();
    let ask = message(leader, |message| match message {
        ServerMessage::BoardJoinAsked(ask) => Some(ask),
        _ => None,
    })
    .await;
    assert_eq!((ask.from, ask.level, ask.class), (id.0, 3, 1));
}

async fn board_declined(seeker: &mut Bot, code: PartyCode) {
    let declined = message(seeker, |message| match message {
        ServerMessage::BoardJoinDeclined(declined) => Some(declined),
        _ => None,
    })
    .await;
    assert_eq!((declined.leader.as_str(), declined.code), ("Chief", code));
}

/// The party copy messages (`PartyInfo` by its leader, `PartyMember` by its member) among `seen`.
fn copy_messages(seen: &[ServerMessage]) -> Vec<(&'static str, u64)> {
    seen.iter()
        .filter_map(|message| match message {
            ServerMessage::PartyInfo(info) => Some(("info", info.leader)),
            ServerMessage::PartyMember(member) => Some(("member", member.member.id)),
            _ => None,
        })
        .collect()
}

/// T-MSG-55 (MSG-066, the note "48, parties"): a joiner gets `PartyInfo` and then every member's
/// `PartyMember` in join order with the leader first, the others only the joiner's; a joiner of
/// race 300 arrives as 300 in every `PartyMember` about it; `PartyVitals` and `PartyPositions`
/// dropped under a simulated full queue do not break the copy: the reliable party messages still
/// arrive, and once the queue drains the next vitals and positions carry the current values.
/// NQS-065 (Q-1675): after a drop to a receiver its next `PartyVitals` lists every other member,
/// so a member that changed only during the drop reaches it; other receivers still get only
/// what changed.
#[tokio::test]
async fn t_msg_55_joiner_order_race_300_and_dropped_vitals_keep_the_copy() {
    let _timed = Timed::start("t_msg_55");
    let world = party_world(party_content(
        "",
        "[party]\ninvite_interval=0.0\nvitals_interval=1.0\npositions_interval=0.5",
    ))
    .await;
    let ids = seed(&world, &[Player::at("Chief", 1), Player::at("Buddy", 1)]).await;
    let account = world.account("Joiner", GmLevel::Player).await;
    let joiner_id = world
        .storage()
        .create_character(NewCharacter {
            account_id: account,
            world: WORLD,
            slot: 0,
            name: "Joiner".to_owned(),
            nation: 1,
            race: 300,
            class: 1,
            appearance: vec![],
            state: CharacterState {
                level: 3,
                zone: 1,
                position: [7.0, 0.0, 5.0],
                hp: 100,
                mp: 50,
                ..CharacterState::default()
            },
        })
        .unwrap()
        .await
        .unwrap()
        .id;
    let (mut chief, a, _) = world.join("Chief", ids[0]).await;
    let (mut buddy, b, _) = world.join("Buddy", ids[1]).await;
    let (mut joiner, j, _) = world.join("Joiner", joiner_id).await;
    form(&mut chief, &mut buddy, [ids[0], ids[1]], "Buddy").await;

    invite(&chief, "Joiner");
    invited(&mut joiner, ids[0]).await;
    answer(&joiner, ids[0], true, false);
    let joined = |message: &ServerMessage| matches!(message, ServerMessage::PartyMember(member) if member.member.id == joiner_id.0);
    let mut seen = until(&mut joiner, joined).await;
    seen.extend(zone_barrier(&mut joiner, j).await);
    assert_eq!(
        copy_messages(&seen),
        [
            ("info", ids[0].0),
            ("member", ids[0].0),
            ("member", ids[1].0),
            ("member", joiner_id.0)
        ]
    );
    let races = |seen: &[ServerMessage]| -> Vec<u16> {
        seen.iter()
            .filter_map(|message| match message {
                ServerMessage::PartyMember(member) if member.member.id == joiner_id.0 => {
                    Some(member.member.race)
                }
                _ => None,
            })
            .collect()
    };
    assert_eq!(races(&seen), [300]);
    for (bot, entity) in [(&mut chief, a), (&mut buddy, b)] {
        let mut seen = until(bot, joined).await;
        seen.extend(zone_barrier(bot, entity).await);
        assert_eq!(copy_messages(&seen), [("member", joiner_id.0)]);
        assert_eq!(races(&seen), [300]);
    }

    // The intervals run on Tokio's clock. Buddy's queue is full: the chief's death and every
    // position reach the joiner but not Buddy. The joiner's vitals list only what changed.
    paused(async {
        assert!(world.server().set_outbound_full_for_test(WORLD, ids[1], true));
        world.zone(CombatTestCommand::Kill(a)).await;
        tokio::time::advance(Duration::from_millis(1_100)).await;
        let vitals = message(&mut joiner, |message| match message {
            ServerMessage::PartyVitals(vitals) => Some(vitals.vitals),
            _ => None,
        })
        .await;
        assert!(
            matches!(vitals.as_slice(), [vital] if vital.member == ids[0].0 && vital.hp == 0),
            "{vitals:?}"
        );
        message(&mut joiner, |message| match message {
            ServerMessage::PartyPositions(_) => Some(()),
            _ => None,
        })
        .await;
        let dropped = zone_barrier(&mut buddy, b).await;
        assert!(
            !dropped.iter().any(|message| matches!(
                message,
                ServerMessage::PartyVitals(_) | ServerMessage::PartyPositions(_)
            )),
            "{dropped:?}"
        );

        // NQS-065 (Q-1675): the queue drains. Nothing changes, yet Buddy's next vitals list every
        // other member with its current values: the chief's death, changed only during the drop,
        // reaches it. The other receivers are sent nothing at that interval.
        assert!(world.server().set_outbound_full_for_test(WORLD, ids[1], false));
        tokio::time::advance(Duration::from_millis(1_100)).await;
        let mut vitals = message(&mut buddy, |message| match message {
            ServerMessage::PartyVitals(vitals) => Some(vitals.vitals),
            _ => None,
        })
        .await;
        vitals.sort_by_key(|vital| vital.member);
        let mut expected = [ids[0].0, joiner_id.0];
        expected.sort_unstable();
        assert_eq!(
            vitals.iter().map(|vital| vital.member).collect::<Vec<_>>(),
            expected,
            "{vitals:?}"
        );
        assert!(
            vitals
                .iter()
                .all(|vital| (vital.member == ids[0].0) == (vital.hp == 0)),
            "{vitals:?}"
        );
        for bot in [&mut chief, &mut joiner] {
            let seen = session_barrier(bot).await;
            assert!(
                !seen
                    .iter()
                    .any(|message| matches!(message, ServerMessage::PartyVitals(_))),
                "{seen:?}"
            );
        }

        // Reliable party messages are still sent while the queue is full: the joiner leaves.
        assert!(world.server().set_outbound_full_for_test(WORLD, ids[1], true));
        joiner.party_leave().unwrap();
        removed(&mut buddy, joiner_id, PartyRemovedReason::Left).await;
        let dropped = zone_barrier(&mut buddy, b).await;
        assert!(
            !dropped.iter().any(|message| matches!(
                message,
                ServerMessage::PartyVitals(_) | ServerMessage::PartyPositions(_)
            )),
            "{dropped:?}"
        );

        // The queue drains; the chief comes back. The next vitals and positions Buddy gets carry the
        // party as it is now: with no vitals dropped since the last list, only what changed.
        assert!(world.server().set_outbound_full_for_test(WORLD, ids[1], false));
        chief.respawn_request().unwrap();
        session_barrier(&mut chief).await;
        tokio::time::advance(Duration::from_millis(1_100)).await;
        let vitals = message(&mut buddy, |message| match message {
            ServerMessage::PartyVitals(vitals) => Some(vitals.vitals),
            ServerMessage::PartyInfo(_) | ServerMessage::PartyMember(_) | ServerMessage::PartyRemoved(_) => {
                panic!("the copy changed: {message:?}")
            }
            _ => None,
        })
        .await;
        assert!(
            matches!(vitals.as_slice(), [vital] if vital.member == ids[0].0 && vital.hp > 0),
            "{vitals:?}"
        );
        let positions = message(&mut buddy, |message| match message {
            ServerMessage::PartyPositions(positions) => Some(positions.positions),
            _ => None,
        })
        .await;
        assert_eq!(
            positions
                .iter()
                .map(|position| position.member)
                .collect::<Vec<_>>(),
            [ids[0].0]
        );
    })
    .await;
    world.end().await;
}

/// NQS-080 – NQS-082, NQS-084, NQS-085: registering (`not_member`, `not_leader`, an empty message
/// `not_allowed`, `register`, `update`, `busy` in a party), the message cleaned and cut to
/// `message_max`, the recruit bits, `wanted` 0 for seekers and the party's size; join asks with
/// their refusals (`zone`, `declined` by a blocking leader), a decline, an expiry (`timeout`) and
/// an acceptance that joins and removes both entries; a full party may not register; promotion,
/// disband and logout remove entries (`removed`); adverts reach the scope every interval, and
/// not another nation.
#[tokio::test]
async fn nqs_080_085_board_lifecycle_recruit_bits_join_asks_and_adverts() {
    use BoardAction::{Register, Remove, Removed, Update};
    use BoardKind::{Party, Seeker};

    let _timed = Timed::start("nqs_080");
    let world = party_world(party_content(
        "[party]\nmax_size=3\n[board]\nclass_lines=[[1],[2]]\nmessage_max=12",
        "[party]\nsame_zone=true\n[board]\nquery_interval=0.0\njoin_timeout=20.0\nentry_lifetime=0\nadvert_interval=1",
    ))
    .await;
    let players = [
        Player::at("Chief", 1),
        Player::at("Buddy", 1),
        Player::at("Seeker", 1),
        Player::at("Away", 2),
        Player::at("Blocked", 1),
        Player::at("Slow", 1),
        Player {
            nation: 2,
            ..Player::at("Foreign", 2)
        },
    ];
    let ids = seed(&world, &players).await;
    let (mut chief, a, _) = world.join("Chief", ids[0]).await;
    let (mut buddy, b, _) = world.join("Buddy", ids[1]).await;
    let (mut seeker, c, _) = world.join("Seeker", ids[2]).await;
    let (mut away, _, _) = world.join("Away", ids[3]).await;
    let (mut blocked, _, _) = world.join("Blocked", ids[4]).await;
    let (mut slow, _, _) = world.join("Slow", ids[5]).await;
    let (mut foreign, foreign_entity, _) = world.join("Foreign", ids[6]).await;
    // The leader blocks one asker (CSS-101). The block is in force once its write is stored and
    // the zone has taken up the reply, which then sends its result: a round trip through the
    // session does not wait for the storage thread, so under load the asker's ask could reach the
    // board before the block did.
    chief
        .block_add(cs_bot::proto::BlockAdd {
            name: "Blocked".into(),
        })
        .unwrap();
    let blocked_result = message(&mut chief, |message| match message {
        ServerMessage::SocialResult(result) if result.action == SocialAction::BlockAdd => Some(result.code),
        _ => None,
    })
    .await;
    assert_eq!(blocked_result, SocialCode::Ok);

    seeker.board_remove().unwrap();
    board_result(&mut seeker, Remove, Seeker, PartyCode::NotMember).await;
    register(&seeker, Party, "No party");
    board_result(&mut seeker, Register, Party, PartyCode::NotLeader).await;
    register(&seeker, Seeker, "\t\n");
    board_result(&mut seeker, Register, Seeker, PartyCode::NotAllowed).await;
    register(&seeker, Seeker, "Looking");
    board_result(&mut seeker, Register, Seeker, PartyCode::Ok).await;
    world.tick(1).await.unwrap();
    assert_eq!(state_of(&mut seeker, c).await & RECRUIT_MASK, RECRUIT_SEEKING);
    register(&seeker, Seeker, "Cafe\u{301}\t Party? More");
    board_result(&mut seeker, Update, Seeker, PartyCode::Ok).await;
    let list = listing(&mut chief, 0, BoardQueryKind::Seekers, Some(1), 0).await;
    assert_eq!(list.entries.len(), 1);
    assert_eq!(
        (list.entries[0].message.as_str(), list.entries[0].wanted),
        ("Café Party?", 0)
    );
    seeker.board_remove().unwrap();
    board_result(&mut seeker, Remove, Seeker, PartyCode::Ok).await;
    world.tick(1).await.unwrap();
    assert_eq!(state_of(&mut seeker, c).await & RECRUIT_MASK, 0);
    register(&seeker, Seeker, "Looking");
    board_result(&mut seeker, Register, Seeker, PartyCode::Ok).await;

    form(&mut chief, &mut buddy, [ids[0], ids[1]], "Buddy").await;
    register(&buddy, Seeker, "Already in a party");
    board_result(&mut buddy, Register, Seeker, PartyCode::Busy).await;
    register(&chief, Party, "@Recruiting");
    board_result(&mut chief, Register, Party, PartyCode::Ok).await;
    world.tick(1).await.unwrap();
    assert_eq!(state_of(&mut chief, a).await & RECRUIT_MASK, RECRUIT_RECRUITING);
    let list = listing(&mut buddy, 0, BoardQueryKind::Parties, None, 0).await;
    assert_eq!((list.entries[0].members, list.entries[0].wanted), (2, 3));

    away.board_join_ask(BoardJoinAsk {
        leader: "Chief".into(),
    })
    .unwrap();
    board_declined(&mut away, PartyCode::Zone).await;
    blocked
        .board_join_ask(BoardJoinAsk {
            leader: "Chief".into(),
        })
        .unwrap();
    board_declined(&mut blocked, PartyCode::Declined).await;
    asked(&mut chief, &seeker, ids[2]).await;
    chief
        .board_join_answer(BoardJoinAnswer {
            seeker: ids[2].0,
            accept: false,
        })
        .unwrap();
    board_declined(&mut seeker, PartyCode::Declined).await;

    // The ask's 20 s and the 1 s adverts on Tokio's clock. The asks before the pause run on the real clock,
    // so the timeout is long enough that a slow runner's decline still arrives before it; each step of the
    // held clock stays under the transport's 30 s idle timeout.
    paused(async {
        asked(&mut chief, &slow, ids[5]).await;
        for _ in 0..2 {
            tokio::time::advance(Duration::from_millis(1_100)).await;
            let notice = message(&mut away, |message| match message {
                ServerMessage::Notice(notice) if notice.kind == "party_advert" => Some(notice),
                _ => None,
            })
            .await;
            assert_eq!(notice.text.as_deref(), Some("board.advert"));
            // Q-1721: `[name, message]` as NQS-085 declares them; the message escapes its `@` (STR-012).
            assert_eq!(
                notice.args,
                declared_args::args(
                    declared_args::BOARD_ADVERT,
                    &[("message", "@@Recruiting"), ("name", "Chief")]
                )
            );
        }
        // The adverts reach the party's nation only.
        let quiet = zone_barrier(&mut foreign, foreign_entity).await;
        assert!(
            !quiet.iter().any(
                |message| matches!(message, ServerMessage::Notice(notice) if notice.kind == "party_advert")
            ),
            "{quiet:?}"
        );
        tokio::time::advance(Duration::from_millis(17_800)).await;
        board_declined(&mut slow, PartyCode::Timeout).await;
    })
    .await;

    asked(&mut chief, &seeker, ids[2]).await;
    chief
        .board_join_answer(BoardJoinAnswer {
            seeker: ids[2].0,
            accept: true,
        })
        .unwrap();
    party_copy(&mut seeker, &ids[..3]).await;
    board_result(&mut seeker, Removed, Seeker, PartyCode::Ok).await;
    board_result(&mut chief, Removed, Party, PartyCode::Ok).await;
    world.tick(1).await.unwrap();
    assert_eq!(state_of(&mut chief, a).await & RECRUIT_MASK, 0);
    register(&chief, Party, "full");
    board_result(&mut chief, Register, Party, PartyCode::Full).await;

    chief.party_kick(PartyKick { member: ids[2].0 }).unwrap();
    removed(&mut chief, ids[2], PartyRemovedReason::Kicked).await;
    register(&chief, Party, "Open again");
    board_result(&mut chief, Register, Party, PartyCode::Ok).await;
    chief.party_promote(PartyPromote { member: ids[1].0 }).unwrap();
    board_result(&mut chief, Removed, Party, PartyCode::Ok).await;
    leader(&mut buddy, ids[1]).await;
    register(&buddy, Party, "New lead");
    board_result(&mut buddy, Register, Party, PartyCode::Ok).await;
    world.tick(1).await.unwrap();
    assert_eq!(state_of(&mut buddy, b).await & RECRUIT_MASK, RECRUIT_RECRUITING);
    buddy.party_disband().unwrap();
    board_result(&mut buddy, Removed, Party, PartyCode::Ok).await;
    disbanded(&mut chief, PartyDisbandedReason::Leader).await;
    register(&seeker, Seeker, "Logging out");
    board_result(&mut seeker, Register, Seeker, PartyCode::Ok).await;
    seeker
        .send(ClientMessage::ReturnToCharacterSelect(ReturnToCharacterSelect {}))
        .unwrap();
    board_result(&mut seeker, Removed, Seeker, PartyCode::Ok).await;
    assert!(
        listing(&mut chief, 0, BoardQueryKind::All, None, 0)
            .await
            .entries
            .is_empty()
    );
    world.end().await;
}

/// NQS-083: pages of `page_size`, oldest first, the page clamped to the last and the page count
/// at least 1; filters by kind, zone and level band (index 0 any, 1 the first pair, an
/// unconfigured index none); entries of the viewer's nation only (`board.scope = nation`).
/// NQS-082: an entry older than `entry_lifetime` goes with `removed`.
#[tokio::test]
async fn nqs_082_083_board_paging_filters_scope_and_expiry() {
    let _timed = Timed::start("nqs_083");
    let world = party_world(party_content(
        "[board]\nmessage_max=64\npage_size=10\nlevel_bands=[[2,4],[5,7]]",
        "[board]\nquery_interval=0.0\nentry_lifetime=0",
    ))
    .await;
    let names = [
        "Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot", "Golf", "Hotel", "Indigo", "Juliet", "Kilo",
        "Lima", "Mike", "Novem", "Oscar", "Papa", "Queen", "Romeo", "Sierra", "Tango", "Ultra", "Victor",
        "Whisky", "Xray", "Yankee", "Zulu", "Amber", "Blue", "Cobalt", "Dune", "Elm",
    ];
    let mut players: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(index, name)| Player {
            zone: if index < 2 { 2 } else { 1 },
            level: match index {
                0 => 2,
                1 => 4,
                _ => 5,
            },
            ..Player::at(name, 1)
        })
        .collect();
    players.push(Player {
        nation: 2,
        ..Player::at("Foreign", 1)
    });
    players.push(Player::at("Viewer", 1));
    let ids = seed(&world, &players).await;
    let (mut viewer, _, _) = world.join("Viewer", ids[32]).await;
    let mut bots = Vec::new();
    for (player, &id) in players[..32].iter().zip(&ids) {
        let (mut bot, _, _) = world.join(player.name, id).await;
        register(&bot, BoardKind::Seeker, player.name);
        board_result(&mut bot, BoardAction::Register, BoardKind::Seeker, PartyCode::Ok).await;
        bots.push(bot);
    }
    for page in 0..4 {
        let got = listing(&mut viewer, page, BoardQueryKind::Seekers, None, 0).await;
        assert_eq!((got.page, got.pages), (page, 4));
        let start = usize::from(page) * 10;
        assert_eq!(
            got.entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            &names[start..(start + 10).min(names.len())]
        );
    }
    let got = listing(&mut viewer, u16::MAX, BoardQueryKind::All, None, 0).await;
    assert_eq!((got.page, got.pages, got.entries.len()), (3, 4, 1));
    for (kind, zone, band, expected) in [
        (BoardQueryKind::All, Some(2), 0, &names[..2]),
        (BoardQueryKind::All, None, 1, &names[..2]),
        (BoardQueryKind::Parties, None, 0, &names[..0]),
        (BoardQueryKind::All, None, 3, &names[..0]),
    ] {
        let got = listing(&mut viewer, 5, kind, zone, band).await;
        assert_eq!((got.page, got.pages), (0, 1));
        assert_eq!(
            got.entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            expected
        );
    }
    drop(bots);
    world.end().await;

    let world = party_world(party_content("", "[board]\nquery_interval=0.0\nentry_lifetime=1")).await;
    let ids = seed(&world, &[Player::at("Expiring", 1)]).await;
    let (mut bot, entity, _) = world.join("Expiring", ids[0]).await;
    // The entry's 1 s lifetime runs on Tokio's clock.
    paused(async {
        register(&bot, BoardKind::Seeker, "One second");
        board_result(&mut bot, BoardAction::Register, BoardKind::Seeker, PartyCode::Ok).await;
        world.tick(1).await.unwrap();
        assert_eq!(state_of(&mut bot, entity).await & RECRUIT_MASK, RECRUIT_SEEKING);
        tokio::time::advance(Duration::from_millis(2_100)).await;
        board_result(&mut bot, BoardAction::Removed, BoardKind::Seeker, PartyCode::Ok).await;
    })
    .await;
    world.tick(1).await.unwrap();
    assert_eq!(state_of(&mut bot, entity).await & RECRUIT_MASK, 0);
    assert!(
        listing(&mut bot, 0, BoardQueryKind::All, None, 0)
            .await
            .entries
            .is_empty()
    );
    world.end().await;
}

const EXPERIENCE_RULES: &str = r#"
return {
    hit_chance = function() return "normal" end,
    damage = function(attacker)
        local hp = if attacker.name == "Chief" then 20 elseif attacker.name == "Far" then 30 else 10
        return {hp = hp, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
}
"#;

async fn experience(bot: &mut Bot) -> u64 {
    message(bot, |message| match message {
        ServerMessage::SelfStats(stats) => Some(stats.experience),
        _ => None,
    })
    .await
}

/// NQS-067: the `experience` rule gets each damage entry's party and, per party, its leader and
/// members (level, online, alive, same zone, distance to the victim, entity view); the default
/// rule merges a party's entries (share = ceil(X × d / T)) and splits the share among the members
/// alive within `party.share_range` by level: here the dead member and the one 10 m away get none.
#[tokio::test]
async fn nqs_067_party_experience_views_and_shares() {
    use cs_script::Value;

    let _timed = Timed::start("nqs_067");
    let content = party_content("", "[party]\ninvite_interval=0.0\nshare_range=6.0")
        .rules(EXPERIENCE_RULES)
        .templates("[[row]]\nid=1\nnation=2")
        .combat("[[row]]\nid=1\nhp_max=60\nexperience=101\naggression='peaceful'")
        .zone("[[spawn]]\ntemplate=1\nposition=[5.0,0.0,4.0]\nheading=0.0\nrespawn_mode='never'\n");
    let world = party_world(content).await;
    let players = [
        Player {
            gm: true,
            ..Player::at("Chief", 1)
        },
        Player {
            level: 2,
            ..Player::at("Near", 1)
        },
        Player {
            level: 4,
            position: [15.0, 0.0, 4.0],
            ..Player::at("Far", 1)
        },
        Player::at("Solo", 1),
    ];
    let ids = seed(&world, &players).await;
    let (mut chief, a, entry) = world.join("Chief", ids[0]).await;
    let (mut near, b, _) = world.join("Near", ids[1]).await;
    let (mut far, c, _) = world.join("Far", ids[2]).await;
    let (mut solo, d, _) = world.join("Solo", ids[3]).await;
    let party = form(&mut chief, &mut near, [ids[0], ids[1]], "Near").await;
    join(&mut chief, &mut far, ids[0], &ids[..3], "Far").await;
    let victim = entry.npcs().find(|npc| npc.template == 1).unwrap().id;
    world
        .zone(CombatTestCommand::WatchRuleInputs(vec!["experience".into()]))
        .await;
    world.zone(CombatTestCommand::Kill(b)).await;
    message(&mut near, |message| match message {
        ServerMessage::Death(death) if death.id == b => Some(()),
        _ => None,
    })
    .await;
    for attacker in [a, c, d] {
        world
            .zone(CombatTestCommand::Strike {
                attacker,
                target: victim,
            })
            .await;
    }
    message(&mut chief, |message| match message {
        ServerMessage::Death(death) if death.id == victim => Some(()),
        _ => None,
    })
    .await;
    // The party's 50 of 60 damage: ceil(101 × 50 / 60) = 85, all to Chief; Solo's ceil(101 × 10 / 60).
    assert_eq!(experience(&mut chief).await, 85);
    assert_eq!(experience(&mut solo).await, 17);
    let seen = zone_barrier(&mut far, c).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::SelfStats(stats) if stats.experience > 0)),
        "{seen:?}"
    );

    let CombatTestReply::RuleInputs(inputs) = world.zone(CombatTestCommand::TakeRuleInputs).await else {
        unreachable!()
    };
    let shot = &inputs["experience"][0];
    assert_eq!(shot[1].as_int(), Some(60));
    let Value::List(entries) = &shot[2] else {
        unreachable!()
    };
    for entry in &entries[..2] {
        assert_eq!(
            entry.field("party").unwrap().as_int(),
            Some(i64::from(party.party))
        );
    }
    assert_eq!(entries[2].field("party"), Some(Value::Nil));
    let Value::List(parties) = &shot[3] else {
        unreachable!()
    };
    assert_eq!(parties.len(), 1);
    assert_eq!(
        parties[0].field("leader").unwrap().as_str(),
        Some(ids[0].0.to_string().as_str())
    );
    let Value::List(members) = parties[0].field("members").unwrap() else {
        unreachable!()
    };
    let rows: Vec<_> = members
        .iter()
        .map(|member| {
            (
                member.field("id").unwrap().as_str().unwrap().to_owned(),
                member.field("level").unwrap().as_int(),
                member.field("alive").unwrap().as_bool(),
                member.field("same_zone").unwrap().as_bool(),
                member.field("online").unwrap().as_bool(),
                matches!(member.field("entity"), Some(Value::View(_))),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [(ids[0], 3, true), (ids[1], 2, false), (ids[2], 4, true)].map(|(id, level, alive)| (
            id.0.to_string(),
            Some(level),
            Some(alive),
            Some(true),
            Some(true),
            true
        ))
    );
    let far_distance = members[2].field("distance").unwrap().as_real().unwrap();
    assert!(far_distance > 6.0, "{far_distance}");
    world.end().await;
}

/// NQS-122: parties, invites, board entries and dialogue tokens live in memory only. After a
/// restart over the same database the board is empty, accepting the old invite and answering the
/// old dialogue token do nothing, the old leader leads no party and the old members may seek one.
#[tokio::test]
async fn nqs_122_a_restart_discards_parties_invites_board_entries_and_dialogue_tokens() {
    use BoardAction::Register;
    use BoardKind::{Party, Seeker};
    let _timed = Timed::start("nqs_122");
    let content = super::npc_events::talk_content(
        super::npc_events::TALK,
        "return {}",
        "[party]\ninvite_interval=0.0\n[board]\nquery_interval=0.0",
        "",
    );
    let world = World::start_restartable(content, |config| {
        config.worlds[0].simulation_seed = Some(20);
    })
    .await;
    let players = ["Chief", "Buddy", "Seeker", "Guest"].map(|name| Player {
        level: 1,
        ..Player::at(name, 1)
    });
    let ids = seed(&world, &players).await;
    let (mut chief, _, entry) = world.join("Chief", ids[0]).await;
    let (mut buddy, _, _) = world.join("Buddy", ids[1]).await;
    let (mut seeker, _, _) = world.join("Seeker", ids[2]).await;
    let (mut guest, _, _) = world.join("Guest", ids[3]).await;
    let npc = entry.npcs().find(|npc| npc.template == 1).unwrap().id;

    form(&mut chief, &mut buddy, [ids[0], ids[1]], "Buddy").await;
    invite(&chief, "Guest");
    invited(&mut guest, ids[0]).await;
    register(&chief, Party, "Recruiting");
    board_result(&mut chief, Register, Party, PartyCode::Ok).await;
    register(&seeker, Seeker, "Looking");
    board_result(&mut seeker, Register, Seeker, PartyCode::Ok).await;
    let parties = listing(&mut seeker, 0, BoardQueryKind::Parties, None, 0).await;
    let seekers = listing(&mut seeker, 0, BoardQueryKind::Seekers, None, 0).await;
    assert_eq!((parties.entries.len(), seekers.entries.len()), (1, 1));
    chief.interact(npc).unwrap();
    let menu = message(&mut chief, |message| match message {
        ServerMessage::NpcDialog(dialogue) => Some(dialogue),
        _ => None,
    })
    .await;
    assert_eq!(menu.text, "test.menu");
    drop((chief, buddy, seeker, guest));

    let world = world.restart().await;
    let (mut chief, chief_entity, _) = world.join("Chief", ids[0]).await;
    let (mut buddy, _, _) = world.join("Buddy", ids[1]).await;
    let (mut seeker, _, _) = world.join("Seeker", ids[2]).await;
    let (mut guest, guest_entity, _) = world.join("Guest", ids[3]).await;
    let party_message = |message: &ServerMessage| {
        matches!(
            message,
            ServerMessage::PartyInfo(_)
                | ServerMessage::PartyMember(_)
                | ServerMessage::PartyRefused(_)
                | ServerMessage::PartyInvited(_)
        )
    };

    // The board is empty.
    let parties = listing(&mut seeker, 0, BoardQueryKind::Parties, None, 0).await;
    let seekers = listing(&mut seeker, 0, BoardQueryKind::Seekers, None, 0).await;
    assert_eq!((parties.entries.len(), seekers.entries.len()), (0, 0));
    // The old invite is gone: accepting it does nothing.
    answer(&guest, ids[0], true, false);
    let seen = zone_barrier(&mut guest, guest_entity).await;
    assert!(!seen.iter().any(party_message), "{seen:?}");
    // The old dialogue token is gone: answering it runs nothing.
    chief
        .npc_answer(cs_bot::proto::NpcAnswer {
            token: menu.token,
            choice: 0,
            pick: None,
        })
        .unwrap();
    let seen = zone_barrier(&mut chief, chief_entity).await;
    assert!(
        !seen
            .iter()
            .any(|message| party_message(message) || matches!(message, ServerMessage::NpcDialog(_))),
        "{seen:?}"
    );
    // No one is in a party: the leader leads none and the members may seek one.
    register(&chief, Party, "Recruiting");
    board_result(&mut chief, Register, Party, PartyCode::NotLeader).await;
    for bot in [&mut buddy, &mut guest] {
        register(bot, Seeker, "Looking");
        board_result(bot, Register, Seeker, PartyCode::Ok).await;
    }
    drop((chief, buddy, seeker, guest));
    world.end().await;
}

/// GM-010, NQS-064 (Q-1700): a member whose account is banned leaves its party at once, with no
/// disconnect grace: the others get `PartyRemoved { offline }` and never see it shown offline.
/// A kicked member keeps `party.disconnect_grace` (120 s): the others see it offline, still a
/// member.
#[tokio::test]
async fn gm_010_q_1700_a_ban_leaves_the_party_at_once_and_a_kick_keeps_the_grace() {
    let _timed = Timed::start("gm_010_party");
    let world = party_world(party_content("", "[party]\ninvite_interval=0.0")).await;
    let players = [
        Player::at("Chief", 1),
        Player::at("Banned", 1),
        Player::at("Third", 1),
        Player::at("Kicked", 1),
    ];
    let ids = seed(&world, &players).await;
    let judge_account = world.account("Judge", GmLevel::Administrator).await;
    let judge_id = world.character(judge_account, Seed::new("Judge")).await;
    let (mut chief, _, _) = world.join("Chief", ids[0]).await;
    let (mut banned, _, _) = world.join("Banned", ids[1]).await;
    let (mut third, _, _) = world.join("Third", ids[2]).await;
    let (mut kicked, _, _) = world.join("Kicked", ids[3]).await;
    let (mut judge, _, _) = world.join("Judge", judge_id).await;
    form(&mut chief, &mut banned, [ids[0], ids[1]], "Banned").await;
    join(&mut chief, &mut third, ids[0], &ids[..3], "Third").await;
    join(&mut chief, &mut kicked, ids[0], &ids, "Kicked").await;

    // A kick: the member stays, shown offline, within its grace.
    assert_eq!(gm(&mut judge, "kick Kicked afk farming").await, "kicked Kicked");
    assert_eq!(closed(&mut kicked).await, DisconnectReason::Kicked);
    let offline = message(&mut chief, |message| match message {
        ServerMessage::PartyMemberInfo(info) if info.member == ids[3].0 && !info.online => Some(info),
        ServerMessage::PartyRemoved(removal) => panic!("removed within the grace: {removal:?}"),
        _ => None,
    })
    .await;
    assert_eq!(offline.entity, None);

    // A ban: removed at once, `offline`, with no grace shown first.
    let reply = gm(&mut judge, "ban Banned 1d cheating").await;
    assert!(reply.starts_with("banned Banned until "), "{reply}");
    assert_eq!(closed(&mut banned).await, DisconnectReason::Banned);
    for bot in [&mut chief, &mut third] {
        let removal = message(bot, |message| match message {
            ServerMessage::PartyRemoved(removal) => Some(removal),
            ServerMessage::PartyMemberInfo(info) if info.member == ids[1].0 && !info.online => {
                panic!("the banned member was kept in grace: {info:?}")
            }
            _ => None,
        })
        .await;
        assert_eq!(
            (removal.member, removal.reason),
            (ids[1].0, PartyRemovedReason::Offline)
        );
    }
    // The kicked member is still a member: nothing removed it.
    let seen = session_barrier(&mut chief).await;
    assert!(
        !seen.iter().any(|message| matches!(
            message,
            ServerMessage::PartyRemoved(_) | ServerMessage::PartyDisbanded(_)
        )),
        "{seen:?}"
    );
    drop((chief, third, judge));
    world.end().await;
}
