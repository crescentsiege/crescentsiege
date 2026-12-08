use cs_bot::proto::{
    BoardAction, BoardJoinAnswer, BoardJoinAsk, BoardKind, BoardList, BoardQuery, BoardQueryKind,
    BoardRegister, ChatChannel, ChatFailReason, ChatSend, PartyAnswer, PartyCode, PartyDisbandedReason,
    PartyInfo, PartyInvite, PartyInvited, PartyKick, PartyLoot, PartyLootMode, PartyPromote,
    PartyRemovedReason,
    entity_state_bits::{IN_PARTY, PARTY_LEADER, RECRUIT_MASK, RECRUIT_RECRUITING, RECRUIT_SEEKING},
};
use cs_storage::{CharacterState, GmLevel};

use super::*;

#[derive(Clone, Copy)]
pub(super) struct Player {
    pub(super) name: &'static str,
    pub(super) zone: u16,
    pub(super) nation: u8,
    pub(super) level: u16,
    pub(super) position: [f32; 3],
    pub(super) gm: bool,
}

impl Player {
    pub(super) fn at(name: &'static str, zone: u16) -> Self {
        Self {
            name,
            zone,
            nation: 1,
            level: 3,
            position: [6.0, 0.0, 4.0],
            gm: false,
        }
    }
}

impl Fixture {
    pub(super) async fn party_start(
        release: &BuiltRelease,
        players: &[Player],
        blocks: &[(usize, usize)],
    ) -> (Self, Vec<CharId>) {
        let (temp, _, mut config, tls) = fixture(release);
        config.worlds[0].tick_rate_hz = HZ as u16;
        config.worlds[0].simulation_seed = Some(20);
        config.manual_zone_ticks_for_test = true;
        config.limits.rate_social_burst = 100;
        config.login.password_hash.memory_kib = 1024;
        seed(&config, &players.iter().map(|p| p.name).collect::<Vec<_>>());
        let database = config.storage.path.clone();
        let db = SqliteStorage::open_default(&database).unwrap();
        let ids: Vec<_> = players
            .iter()
            .map(|player| {
                let account = db.get_account_by_name(player.name).unwrap().unwrap();
                if player.gm {
                    db.set_gm_level(account.id, GmLevel::GameMaster).unwrap();
                }
                db.create_character(&cs_storage::NewCharacter {
                    account_id: account.id,
                    world: WORLD,
                    slot: 0,
                    name: player.name.into(),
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
                        ..Default::default()
                    },
                })
                .unwrap()
                .id
            })
            .collect();
        let raw = rusqlite::Connection::open(&database).unwrap();
        for &(owner, other) in blocks {
            raw.execute(
                "INSERT INTO blocks (character, other, added) VALUES (?1, ?2, 0)",
                [
                    i64::try_from(ids[owner].0).unwrap(),
                    i64::try_from(ids[other].0).unwrap(),
                ],
            )
            .unwrap();
        }
        drop(raw);
        drop(db);
        (
            Self {
                server: Server::start(config).await.unwrap(),
                database,
                tls,
                _temp: temp,
            },
            ids,
        )
    }
}

fn invite(bot: &Bot, name: &str) {
    bot.party_invite(PartyInvite { name: name.into() }).unwrap();
}

async fn invited(bot: &mut Bot, id: CharId) -> PartyInvited {
    let invite = receive(bot, |message| match message {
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
    let msg = receive(bot, |message| match message {
        ServerMessage::PartyRefused(msg) => Some(msg),
        _ => None,
    })
    .await;
    assert_eq!((msg.name.as_str(), msg.code), (name, expected));
}

async fn result(bot: &mut Bot, expected: PartyCode) {
    let msg = receive(bot, |message| match message {
        ServerMessage::PartyResult(msg) => Some(msg),
        _ => None,
    })
    .await;
    assert_eq!(msg.code, expected);
}

async fn party_copy(bot: &mut Bot, members: &[CharId]) -> PartyInfo {
    let info = receive(bot, |message| match message {
        ServerMessage::PartyInfo(info) => Some(info),
        ServerMessage::PartyMember(_) => unreachable!("member before party info"),
        _ => None,
    })
    .await;
    assert_eq!(info.leader, members[0].0);
    for &id in members {
        let member = receive(bot, |message| match message {
            ServerMessage::PartyMember(m) => Some(m.member),
            _ => None,
        })
        .await;
        assert_eq!(member.id, id.0);
        assert_eq!(member.leader, id.0 == info.leader);
        assert!(member.level >= 1);
        assert_eq!(member.class, 1);
        assert!(member.hp_max >= member.hp);
    }
    info
}

pub(super) async fn form(a: &mut Bot, b: &mut Bot, ids: [CharId; 2], name: &str) -> PartyInfo {
    invite(a, name);
    let request = invited(b, ids[0]).await;
    assert!((5..=600).contains(&request.expires));
    answer(b, ids[0], true, false);
    let info = party_copy(a, &ids).await;
    assert_eq!(party_copy(b, &ids).await, info);
    info
}

pub(super) async fn join(a: &mut Bot, b: &mut Bot, leader: CharId, members: &[CharId], name: &str) {
    invite(a, name);
    invited(b, leader).await;
    answer(b, leader, true, false);
    party_copy(b, members).await;
    let joined = receive(a, |message| match message {
        ServerMessage::PartyMember(m) => Some(m.member.id),
        _ => None,
    })
    .await;
    assert_eq!(joined, members.last().unwrap().0);
}

async fn move_zone(bot: &mut Bot, zone: u16) {
    bot.gm_command(&format!("zone {zone}")).unwrap();
    let change = receive(bot, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change),
        _ => None,
    })
    .await;
    assert_eq!(change.zone, zone);
    bot.zone_ready(zone).await.unwrap();
}

async fn removed(bot: &mut Bot, id: CharId, reason: PartyRemovedReason) {
    let msg = receive(bot, |message| match message {
        ServerMessage::PartyRemoved(msg) if msg.member == id.0 => Some(msg),
        _ => None,
    })
    .await;
    assert_eq!((msg.member, msg.reason), (id.0, reason));
}

async fn disbanded(bot: &mut Bot, reason: PartyDisbandedReason) {
    let msg = receive(bot, |message| match message {
        ServerMessage::PartyDisbanded(msg) => Some(msg),
        _ => None,
    })
    .await;
    assert_eq!(msg.reason, reason);
}

async fn leader(bot: &mut Bot, expected: CharId) {
    let msg = receive(bot, |message| match message {
        ServerMessage::PartyLeader(msg) => Some(msg),
        _ => None,
    })
    .await;
    assert_eq!(msg.member, expected.0);
}

const CHECK_RULES: &str = r#"
return {
    party_level_ok = function(_, invitee, side)
        assert(side == "server")
        return invitee.name ~= "Low"
    end,
    party_allowed = function(_, invitee, clan_only)
        if clan_only and invitee.name == "Second" then
            return "clan"
        end
        if invitee.name == "ClanZone" then
            return "clan_zone"
        end
        if invitee.name == "Denied" then
            return "region"
        end
        return "ok"
    end,
    party_form_clan_only = function(_, invitee) return invitee.name == "First" end,
}
"#;

#[tokio::test]
async fn t_nqs_09_invitation_checks_formation_and_reservations() {
    let release = death_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            ("profile/quests_party.toml", "[party]\nmax_size=4"),
            (
                "profile/world/quests_party.toml",
                "[party]\ninvite_interval=0.0\ncross_nation=false\nsame_zone=true",
            ),
            ("profile/rules/party_checks.luau", CHECK_RULES),
            (
                "tables/nations.toml",
                "[[row]]\nid=1\nname='nation.one'\n[[row]]\nid=2\nname='nation.two'",
            ),
        ]),
        ..Default::default()
    });
    let players = [
        Player::at("Chief", 1),
        Player::at("First", 1),
        Player::at("Second", 1),
        Player::at("Third", 1),
        Player::at("Blocked", 1),
        Player {
            nation: 2,
            ..Player::at("Foreign", 1)
        },
        Player::at("Low", 1),
        Player::at("Away", 2),
        Player::at("Denied", 1),
        Player::at("Last", 1),
        Player::at("Other", 1),
        Player::at("ClanZone", 1),
    ];
    let (f, ids) = Fixture::party_start(&release, &players, &[(4, 0)]).await;
    let mut bots = Vec::new();
    for (p, &id) in players.iter().zip(&ids) {
        bots.push(f.login(p.name, id).await.0);
    }
    let [chief, first, second, third, _, _, _, _, _, last, other, _] = bots.as_mut_slice() else {
        unreachable!()
    };
    for (name, code) in [
        ("cHIEF", PartyCode::Self_),
        ("Missing", PartyCode::NotFound),
        ("Blocked", PartyCode::Declined),
        ("Foreign", PartyCode::Nation),
        ("Low", PartyCode::Level),
        ("Away", PartyCode::Zone),
        ("Denied", PartyCode::Region),
        ("ClanZone", PartyCode::ClanZone),
    ] {
        invite(chief, name);
        refused(chief, name, code).await;
    }
    invite(chief, "First");
    invited(first, ids[0]).await;
    invite(other, "First");
    refused(other, "First", PartyCode::Pending).await;
    invite(chief, "Second");
    invited(second, ids[0]).await;
    answer(first, ids[0], true, false);
    let copy = party_copy(chief, &ids[..2]).await;
    assert_eq!(copy, party_copy(first, &ids[..2]).await);
    answer(second, ids[0], true, false);
    refused(chief, "Second", PartyCode::Clan).await;
    refused(second, "Chief", PartyCode::Clan).await;

    invite(first, "Third");
    refused(first, "Third", PartyCode::NotLeader).await;
    invite(other, "Chief");
    refused(other, "Chief", PartyCode::Busy).await;
    join(chief, third, ids[0], &[ids[0], ids[1], ids[3]], "Third").await;
    invite(chief, "Last");
    invited(last, ids[0]).await;
    invite(chief, "Nobody");
    refused(chief, "Nobody", PartyCode::Full).await;
    answer(last, ids[0], true, false);
    party_copy(last, &[ids[0], ids[1], ids[3], ids[9]]).await;

    chief.party_kick(PartyKick { member: ids[0].0 }).unwrap();
    result(chief, PartyCode::Self_).await;
    chief.party_promote(PartyPromote { member: ids[10].0 }).unwrap();
    result(chief, PartyCode::NotMember).await;
    chief.party_promote(PartyPromote { member: ids[1].0 }).unwrap();
    leader(chief, ids[1]).await;
    leader(first, ids[1]).await;
    leader(last, ids[1]).await;
    chief.party_disband().unwrap();
    result(chief, PartyCode::NotLeader).await;
    first.party_kick(PartyKick { member: ids[3].0 }).unwrap();
    removed(third, ids[3], PartyRemovedReason::Kicked).await;
    first.party_leave().unwrap();
    removed(first, ids[1], PartyRemovedReason::Left).await;
    leader(last, ids[0]).await;
    chief.party_disband().unwrap();
    disbanded(chief, PartyDisbandedReason::Leader).await;
    disbanded(last, PartyDisbandedReason::Leader).await;
    first.party_leave().unwrap();
    result(first, PartyCode::NotMember).await;
    f.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_nqs_09_decline_timeout_transfer_and_grace() {
    let release = death_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            ("profile/quests_party.toml", "[party]\nmembers_invite=true"),
            (
                "profile/world/quests_party.toml",
                "[party]\ninvite_interval=0.0\ninvite_timeout=5.0\nsame_zone=true\nleader_leaves='disband'\nzone_change='leave'\ndisconnect_grace=2.0",
            ),
        ]),
        ..Default::default()
    });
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
    let (f, ids) = Fixture::party_start(&release, &players, &[]).await;
    let (mut chief, _, _) = f.login("Chief", ids[0]).await;
    let (mut buddy, _, _) = f.login("Buddy", ids[1]).await;
    let (mut decliner, _, _) = f.login("Decliner", ids[2]).await;
    let (mut blocker, _, _) = f.login("Blocker", ids[3]).await;
    let (mut sleeper, _, _) = f.login("Timeout", ids[4]).await;
    let (mut traveller, _, _) = f.login("Traveller", ids[5]).await;
    let (mut third, _, _) = f.login("Third", ids[6]).await;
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
    let started = tokio::time::Instant::now();
    invite(&buddy, "Timeout");
    invited(&mut sleeper, ids[1]).await;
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
    let reason = receive(&mut traveller, |message| match message {
        ServerMessage::PartyRemoved(msg) if msg.member == ids[5].0 => Some(msg.reason),
        ServerMessage::ZoneChange(_) => unreachable!("zone change before party removal"),
        _ => None,
    })
    .await;
    assert_eq!(reason, PartyRemovedReason::Zone);
    removed(&mut chief, ids[5], PartyRemovedReason::Zone).await;

    let leave = ClientMessage::ReturnToCharacterSelect(cs_bot::proto::ReturnToCharacterSelect {});
    buddy.send(leave.clone()).unwrap();
    receive(&mut buddy, |msg| {
        matches!(msg, ServerMessage::CharacterList(_)).then_some(())
    })
    .await;
    let offline = receive(&mut chief, |message| match message {
        ServerMessage::PartyMemberInfo(info) if info.member == ids[1].0 && !info.online => Some(info),
        _ => None,
    })
    .await;
    assert_eq!(offline.entity, None);
    let entry = buddy.select_character(ids[1].0).await.unwrap();
    buddy.zone_ready(entry.zone).await.unwrap();
    party_copy(&mut buddy, &[ids[0], ids[1], ids[6]]).await;
    let online = receive(&mut chief, |message| match message {
        ServerMessage::PartyMemberInfo(info) if info.member == ids[1].0 && info.entity.is_some() => {
            Some(info)
        }
        _ => None,
    })
    .await;
    assert!(online.online);
    assert_eq!(online.entity, Some(entry.entity));

    // Reconnecting cancelled Buddy's first invite. A new invite lives for exactly the configured window.
    tokio::time::sleep_until(started + Duration::from_secs(3)).await;
    invite(&buddy, "Timeout");
    invited(&mut sleeper, ids[1]).await;
    timeout(Duration::from_secs(7), async {
        loop {
            if let ServerMessage::PartyRefused(msg) = buddy.recv().await.unwrap() {
                assert_eq!((msg.name.as_str(), msg.code), ("Timeout", PartyCode::Timeout));
                break;
            }
        }
    })
    .await
    .unwrap();

    third.send(leave).unwrap();
    receive(&mut third, |msg| {
        matches!(msg, ServerMessage::CharacterList(_)).then_some(())
    })
    .await;
    removed(&mut chief, ids[6], PartyRemovedReason::Offline).await;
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
    f.server.shutdown().await.unwrap();
}

const LEVEL_RULE: &str = r#"
return {
    party_level_ok = function(_, invitee, side)
        return invitee.name ~= "LowAway"
    end,
}
"#;

/// NQS-061 steps 5 to 9 in their new order and `party.reserve_invites` false (Q-1441).
#[tokio::test]
async fn t_nqs_09_q_1441_busy_zone_before_level_and_unreserved_invitations() {
    let release = death_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "profile/world/quests_party.toml",
                "[party]\ninvite_interval=0.0\nsame_zone=true\nreserve_invites=false",
            ),
            ("profile/rules/party_level.luau", LEVEL_RULE),
        ]),
        ..Default::default()
    });
    let mut players = vec![Player::at("Chief", 1)];
    for name in ["One", "Two", "Three", "Four", "Five", "Six"] {
        players.push(Player::at(name, 1));
    }
    for name in ["Extra", "Late", "Fallen", "Trader", "Partner"] {
        players.push(Player::at(name, 1));
    }
    players.push(Player::at("LowAway", 2));
    let (f, ids) = Fixture::party_start(&release, &players, &[]).await;
    let mut bots = Vec::new();
    let mut entities = Vec::new();
    for (p, &id) in players.iter().zip(&ids) {
        let (bot, entry, _) = f.login(p.name, id).await;
        bots.push(bot);
        entities.push(entry.entity);
    }
    let [
        chief,
        one,
        two,
        three,
        four,
        five,
        six,
        extra,
        late,
        fallen,
        trader,
        partner,
        _,
    ] = bots.as_mut_slice()
    else {
        unreachable!()
    };

    // Another zone and out of the level band: the zone check (6) comes before the level check (9).
    invite(chief, "LowAway");
    refused(chief, "LowAway", PartyCode::Zone).await;

    // Step 5: a dead invitee, a dead inviter and an invitee with a trade open are all `busy`.
    f.apply(1, Command::Kill(entities[9])).await;
    invite(chief, "Fallen");
    refused(chief, "Fallen", PartyCode::Busy).await;
    invite(fallen, "Extra");
    refused(fallen, "Extra", PartyCode::Busy).await;
    trader.ask_trade(entities[11]).unwrap();
    receive(partner, |message| {
        matches!(message, ServerMessage::TradeAsked(_)).then_some(())
    })
    .await;
    partner.answer_trade(true).unwrap();
    receive(trader, |message| match message {
        ServerMessage::TradeState(state) if state.state == cs_bot::proto::TradePhase::Open => Some(()),
        _ => None,
    })
    .await;
    invite(chief, "Trader");
    refused(chief, "Trader", PartyCode::Busy).await;

    // Without reservations a party of seven (of eight) may have two invitations out; the second
    // acceptance finds the party full.
    form(chief, one, [ids[0], ids[1]], "One").await;
    let mut members = vec![ids[0], ids[1]];
    for (index, bot) in [(2, two), (3, three), (4, four), (5, five), (6, six)] {
        members.push(ids[index]);
        join(chief, bot, ids[0], &members, players[index].name).await;
    }
    invite(chief, "Extra");
    invited(extra, ids[0]).await;
    invite(chief, "Late");
    invited(late, ids[0]).await;
    answer(extra, ids[0], true, false);
    members.push(ids[7]);
    party_copy(extra, &members).await;
    answer(late, ids[0], true, false);
    refused(chief, "Late", PartyCode::Full).await;
    refused(late, "Chief", PartyCode::Full).await;
    f.server.shutdown().await.unwrap();
}

/// NQS-063 (Q-1438): a leader leaving a party of two sends only `PartyDisbanded { too_few }`, to both.
#[tokio::test]
async fn t_nqs_09_q_1438_leader_leaving_a_party_of_two_disbands_it_for_both() {
    let release = death_release(ReleaseOverrides {
        extra_files: BTreeMap::from([("profile/world/quests_party.toml", "[party]\ninvite_interval=0.0")]),
        ..Default::default()
    });
    let players = [Player::at("Chief", 1), Player::at("Buddy", 1)];
    let (f, ids) = Fixture::party_start(&release, &players, &[]).await;
    let (mut chief, _, _) = f.login("Chief", ids[0]).await;
    let (mut buddy, _, _) = f.login("Buddy", ids[1]).await;
    form(&mut chief, &mut buddy, [ids[0], ids[1]], "Buddy").await;
    chief.party_leave().unwrap();
    for bot in [&mut chief, &mut buddy] {
        let reason = receive(bot, |message| match message {
            ServerMessage::PartyDisbanded(msg) => Some(msg.reason),
            ServerMessage::PartyRemoved(msg) => panic!("PartyRemoved before the disband: {msg:?}"),
            ServerMessage::PartyLeader(msg) => panic!("PartyLeader before the disband: {msg:?}"),
            _ => None,
        })
        .await;
        assert_eq!(reason, PartyDisbandedReason::TooFew);
    }
    // The party is gone for both: neither is a member any more.
    for bot in [&mut chief, &mut buddy] {
        bot.party_leave().unwrap();
        result(bot, PartyCode::NotMember).await;
    }
    f.server.shutdown().await.unwrap();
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
    let line = receive(bot, |msg| match msg {
        ServerMessage::ChatReceive(line) => Some(line),
        _ => None,
    })
    .await;
    assert_eq!((line.channel, line.text.as_str()), (ChatChannel::Party, text));
    line.from_id
}

#[tokio::test]
async fn t_nqs_10_party_chat_scopes_transfer_and_state_bits() {
    for scope in ["world", "zone"] {
        let settings = format!("[party]\nchat_scope='{scope}'\nloot_modes=['round_robin']");
        let release = death_release(ReleaseOverrides {
            extra_files: BTreeMap::from([("profile/world/quests_party.toml", settings.as_str())]),
            ..Default::default()
        });
        let players = [
            Player::at("Chief", 1),
            Player {
                gm: true,
                ..Player::at("Buddy", 1)
            },
            Player::at("Other", 1),
        ];
        let (f, ids) = Fixture::party_start(&release, &players, &[]).await;
        let (mut chief, a, _) = f.login("Chief", ids[0]).await;
        let (mut buddy, b, _) = f.login("Buddy", ids[1]).await;
        let (mut other, _, _) = f.login("Other", ids[2]).await;
        chat(&other, "no party");
        let fail = receive(&mut other, |msg| match msg {
            ServerMessage::ChatFail(f) => Some(f),
            _ => None,
        })
        .await;
        assert_eq!(fail.reason, ChatFailReason::NoChannel);
        form(&mut chief, &mut buddy, [ids[0], ids[1]], "Buddy").await;
        f.advance(1, 1).await;
        for (entity, flags) in [(a.entity, PARTY_LEADER | IN_PARTY), (b.entity, IN_PARTY)] {
            let state = receive(&mut other, |msg| match msg {
                ServerMessage::EntityState(state) if state.id == entity => Some(state),
                _ => None,
            })
            .await;
            assert_eq!(state.state & (PARTY_LEADER | IN_PARTY), flags);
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
        let info = receive(&mut buddy, |msg| match msg {
            ServerMessage::PartyInfo(info) => Some(info),
            _ => None,
        })
        .await;
        assert_eq!(info.loot, PartyLootMode::RoundRobin);
        result(&mut chief, PartyCode::Ok).await;
        chat(&chief, "near");
        assert_eq!(hears(&mut chief, "near").await, Some(a.entity));
        assert_eq!(hears(&mut buddy, "near").await, Some(a.entity));
        without(&mut other, |msg| matches!(msg, ServerMessage::ChatReceive(_))).await;

        move_zone(&mut buddy, 2).await;
        let info = receive(&mut chief, |msg| match msg {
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
            without(&mut buddy, |msg| matches!(msg, ServerMessage::ChatReceive(_))).await;
        }
        buddy.party_leave().unwrap();
        removed(&mut chief, ids[1], PartyRemovedReason::Left).await;
        disbanded(&mut chief, PartyDisbandedReason::TooFew).await;
        f.server.shutdown().await.unwrap();
    }
}

fn register(bot: &Bot, kind: BoardKind, message: &str) {
    bot.board_register(BoardRegister {
        kind,
        wanted: u32::MAX,
        message: message.into(),
    })
    .unwrap();
}

async fn board_result(bot: &mut Bot, action: BoardAction, kind: BoardKind, code: PartyCode) {
    let value = receive(bot, |msg| match msg {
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
    receive(bot, |msg| match msg {
        ServerMessage::BoardList(value) => Some(value),
        _ => None,
    })
    .await
}

async fn recruit(bot: &mut Bot, id: EntityId, expected: u32) {
    let state = receive(bot, |msg| match msg {
        ServerMessage::EntityState(state) if state.id == id => Some(state.state),
        _ => None,
    })
    .await;
    assert_eq!(state & RECRUIT_MASK, expected);
}

async fn asked(leader: &mut Bot, seeker: &Bot, id: CharId) {
    seeker
        .board_join_ask(BoardJoinAsk {
            leader: "Chief".into(),
        })
        .unwrap();
    let msg = receive(leader, |msg| match msg {
        ServerMessage::BoardJoinAsked(msg) => Some(msg),
        _ => None,
    })
    .await;
    assert_eq!((msg.from, msg.level, msg.class), (id.0, 3, 1));
}

async fn board_declined(seeker: &mut Bot, code: PartyCode) {
    let msg = timeout(Duration::from_secs(8), async {
        loop {
            if let ServerMessage::BoardJoinDeclined(msg) = seeker.recv().await.unwrap() {
                break msg;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!((msg.leader.as_str(), msg.code), ("Chief", code));
}

#[tokio::test]
async fn t_nqs_11_board_lifecycle_join_asks_and_adverts() {
    use BoardAction::{Register, Remove, Removed, Update};
    use BoardKind::{Party, Seeker};
    let release = death_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "profile/quests_party.toml",
                "[party]\nmax_size=3\n[board]\nclass_lines=[[1],[2]]\nmessage_max=12",
            ),
            (
                "profile/world/quests_party.toml",
                r#"
[party]
same_zone=true
[board]
query_interval=0.0
join_timeout=5.0
entry_lifetime=0
advert_interval=1
"#,
            ),
        ]),
        ..Default::default()
    });
    let players = [
        Player::at("Chief", 1),
        Player::at("Buddy", 1),
        Player::at("Seeker", 1),
        Player::at("Away", 2),
        Player::at("Blocked", 1),
        Player::at("Slow", 1),
    ];
    let (f, ids) = Fixture::party_start(&release, &players, &[(0, 4)]).await;
    let (mut chief, a, _) = f.login("Chief", ids[0]).await;
    let (mut buddy, b, _) = f.login("Buddy", ids[1]).await;
    let (mut seeker, c, _) = f.login("Seeker", ids[2]).await;
    let (mut away, _, _) = f.login("Away", ids[3]).await;
    let (mut blocked, _, _) = f.login("Blocked", ids[4]).await;
    let (mut slow, _, _) = f.login("Slow", ids[5]).await;

    seeker.board_remove().unwrap();
    board_result(&mut seeker, Remove, Seeker, PartyCode::NotMember).await;
    register(&seeker, Party, "No party");
    board_result(&mut seeker, Register, Party, PartyCode::NotLeader).await;
    register(&seeker, Seeker, "\t\n");
    board_result(&mut seeker, Register, Seeker, PartyCode::NotAllowed).await;
    register(&seeker, Seeker, "Looking");
    board_result(&mut seeker, Register, Seeker, PartyCode::Ok).await;
    f.advance(1, 1).await;
    recruit(&mut seeker, c.entity, RECRUIT_SEEKING).await;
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
    f.advance(1, 1).await;
    recruit(&mut seeker, c.entity, 0).await;
    register(&seeker, Seeker, "Looking");
    board_result(&mut seeker, Register, Seeker, PartyCode::Ok).await;

    form(&mut chief, &mut buddy, [ids[0], ids[1]], "Buddy").await;
    register(&buddy, Seeker, "Already in a party");
    board_result(&mut buddy, Register, Seeker, PartyCode::Busy).await;
    register(&chief, Party, "@Recruiting");
    board_result(&mut chief, Register, Party, PartyCode::Ok).await;
    f.advance(1, 1).await;
    recruit(&mut chief, a.entity, RECRUIT_RECRUITING).await;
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
    asked(&mut chief, &slow, ids[5]).await;
    for _ in 0..2 {
        let notice = receive(&mut away, |msg| match msg {
            ServerMessage::Notice(n) => Some(n),
            _ => None,
        })
        .await;
        assert_eq!(notice.kind, "party_advert");
        assert_eq!(notice.text.as_deref(), Some("board.advert"));
        assert_eq!(notice.args, ["Chief", "@@Recruiting"]);
    }
    board_declined(&mut slow, PartyCode::Timeout).await;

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
    f.advance(1, 1).await;
    recruit(&mut chief, a.entity, 0).await;
    assert_eq!(f.player(1, c.entity).await.2 & RECRUIT_MASK, 0);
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
    f.advance(1, 1).await;
    assert_eq!(f.player(1, b.entity).await.2 & RECRUIT_MASK, RECRUIT_RECRUITING);
    buddy.party_disband().unwrap();
    board_result(&mut buddy, Removed, Party, PartyCode::Ok).await;
    disbanded(&mut chief, PartyDisbandedReason::Leader).await;
    register(&seeker, Seeker, "Logging out");
    board_result(&mut seeker, Register, Seeker, PartyCode::Ok).await;
    seeker
        .send(ClientMessage::ReturnToCharacterSelect(
            cs_bot::proto::ReturnToCharacterSelect {},
        ))
        .unwrap();
    board_result(&mut seeker, Removed, Seeker, PartyCode::Ok).await;
    receive(&mut seeker, |msg| {
        matches!(msg, ServerMessage::CharacterList(_)).then_some(())
    })
    .await;
    assert!(
        listing(&mut chief, 0, BoardQueryKind::All, None, 0)
            .await
            .entries
            .is_empty()
    );
    f.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_nqs_11_board_paging_filters_and_entry_expiry() {
    let rules = "
[board]
query_interval=0.0
entry_lifetime=0
";
    let release = death_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "profile/quests_party.toml",
                "[board]\nmessage_max=64\npage_size=10\nlevel_bands=[[2,4],[5,7]]",
            ),
            ("profile/world/quests_party.toml", rules),
            (
                "tables/nations.toml",
                "[[row]]\nid=1\nname='nation.one'\n[[row]]\nid=2\nname='nation.two'",
            ),
        ]),
        ..Default::default()
    });
    let names = [
        "Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot", "Golf", "Hotel", "Indigo", "Juliet", "Kilo",
        "Lima", "Mike", "Novem", "Oscar", "Papa", "Queen", "Romeo", "Sierra", "Tango", "Ultra", "Victor",
        "Whisky", "Xray", "Yankee", "Zulu", "Amber", "Blue", "Cobalt", "Dune", "Elm",
    ];
    let mut players: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(i, name)| Player {
            zone: if i < 2 { 2 } else { 1 },
            level: if i == 0 {
                2
            } else if i == 1 {
                4
            } else {
                5
            },
            ..Player::at(name, 1)
        })
        .collect();
    players.push(Player {
        nation: 2,
        ..Player::at("Foreign", 1)
    });
    players.push(Player::at("Viewer", 1));
    let (f, ids) = Fixture::party_start(&release, &players, &[]).await;
    let (mut viewer, _, _) = f.login("Viewer", ids[32]).await;
    let mut bots = Vec::new();
    for (p, &id) in players[..32].iter().zip(&ids) {
        let (mut bot, _, _) = f.login(p.name, id).await;
        register(&bot, BoardKind::Seeker, p.name);
        board_result(&mut bot, BoardAction::Register, BoardKind::Seeker, PartyCode::Ok).await;
        bots.push(bot);
    }
    for page in 0..4 {
        let got = listing(&mut viewer, page, BoardQueryKind::Seekers, None, 0).await;
        assert_eq!((got.page, got.pages), (page, 4));
        let names_on_page = got
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>();
        let start = usize::from(page) * 10;
        assert_eq!(names_on_page, &names[start..(start + 10).min(names.len())]);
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
    f.server.shutdown().await.unwrap();

    let release = death_release(ReleaseOverrides {
        extra_files: BTreeMap::from([(
            "profile/world/quests_party.toml",
            "[board]\nquery_interval=0.0\nentry_lifetime=1",
        )]),
        ..Default::default()
    });
    let (f, ids) = Fixture::party_start(&release, &[Player::at("Expiring", 1)], &[]).await;
    let (mut bot, entry, _) = f.login("Expiring", ids[0]).await;
    register(&bot, BoardKind::Seeker, "One second");
    board_result(&mut bot, BoardAction::Register, BoardKind::Seeker, PartyCode::Ok).await;
    f.advance(1, 1).await;
    recruit(&mut bot, entry.entity, RECRUIT_SEEKING).await;
    board_result(&mut bot, BoardAction::Removed, BoardKind::Seeker, PartyCode::Ok).await;
    f.advance(1, 1).await;
    recruit(&mut bot, entry.entity, 0).await;
    assert!(
        listing(&mut bot, 0, BoardQueryKind::All, None, 0)
            .await
            .entries
            .is_empty()
    );
    f.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_nqs_09_party_vitals_coalesce_and_positions_exclude_receiver() {
    let release = death_release(ReleaseOverrides {
        extra_files: BTreeMap::from([(
            "profile/world/quests_party.toml",
            "[party]\ninvite_interval=0.0\nvitals_interval=1.0\npositions_interval=0.1",
        )]),
        ..Default::default()
    });
    let players = [
        Player::at("Chief", 1),
        Player::at("Buddy", 1),
        Player::at("Other", 2),
    ];
    let (f, ids) = Fixture::party_start(&release, &players, &[]).await;
    let (mut chief, a, _) = f.login("Chief", ids[0]).await;
    let (mut buddy, b, _) = f.login("Buddy", ids[1]).await;
    let (mut other, _, _) = f.login("Other", ids[2]).await;
    form(&mut chief, &mut buddy, [ids[0], ids[1]], "Buddy").await;
    join(&mut chief, &mut other, ids[0], &ids, "Other").await;
    let positions = receive(&mut other, |msg| match msg {
        ServerMessage::PartyPositions(positions) => Some(positions.positions),
        _ => None,
    })
    .await;
    assert_eq!(
        positions
            .iter()
            .map(|m| (m.member, m.zone, m.x, m.z))
            .collect::<Vec<_>>(),
        [(ids[0].0, 1, 6.0, 4.0), (ids[1].0, 1, 6.0, 4.0)]
    );
    f.apply(1, Command::Kill(a.entity)).await;
    f.apply(1, Command::Kill(b.entity)).await;
    let vitals = receive(&mut other, |msg| match msg {
        ServerMessage::PartyVitals(vitals) => Some(vitals.vitals),
        _ => None,
    })
    .await;
    assert_eq!(
        vitals.iter().map(|v| (v.member, v.hp)).collect::<Vec<_>>(),
        [(ids[0].0, 0), (ids[1].0, 0)]
    );
    let own_filtered = receive(&mut buddy, |msg| match msg {
        ServerMessage::PartyVitals(vitals) => Some(vitals.vitals),
        _ => None,
    })
    .await;
    assert_eq!(own_filtered.len(), 1);
    assert_eq!((own_filtered[0].member, own_filtered[0].hp), (ids[0].0, 0));
    f.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_nqs_04_party_condition_and_event_recipients() {
    let release = super::super::dialogues::release(
        "
[[event]]
id=1
when=[{op='party',member=true,leader=true,size_min=2,size_max=2}]
do=[{op='notice',kind='system',text='test.answer',to='party'}]
else=32
[[event]]
id=32
do=[{op='say',text='test.fallback'}]
",
        "return {}",
        "",
    );
    let players = ["EventLeader", "EventMember"].map(|name| Player {
        level: 1,
        ..Player::at(name, 1)
    });
    let (fixture, ids) = Fixture::party_start(&release, &players, &[]).await;
    let (mut leader, _, nearby) = fixture.login("EventLeader", ids[0]).await;
    let (mut member, _, _) = fixture.login("EventMember", ids[1]).await;
    let npc = nearby.iter().find(|npc| npc.template == 1).unwrap().id;
    let fallback = |message| match message {
        ServerMessage::NpcDialog(message) => Some(message.text),
        _ => None,
    };
    leader.interact(npc).unwrap();
    assert_eq!(receive(&mut leader, fallback).await, "test.fallback");
    form(&mut leader, &mut member, [ids[0], ids[1]], "EventMember").await;
    member.interact(npc).unwrap();
    assert_eq!(receive(&mut member, fallback).await, "test.fallback");
    leader.interact(npc).unwrap();
    for bot in [&mut leader, &mut member] {
        let text = receive(bot, |message| match message {
            ServerMessage::Notice(message) if message.text.as_deref() == Some("test.answer") => message.text,
            _ => None,
        })
        .await;
        assert_eq!(text, "test.answer");
    }
    fixture.server.shutdown().await.unwrap();
}

/// NQS-122, T-NQS-15: a restart starts with no parties, pending invites, board entries or
/// dialogue tokens.
#[tokio::test]
async fn nqs_122_restart_discards_parties_invites_board_and_dialogues() {
    use BoardAction::Register;
    use BoardKind::{Party, Seeker};
    let release = super::super::dialogues::release(
        "
[[event]]
id=1
do=[{op='menu',text='test.menu',choices=[{label='test.pick',event=21}]}]
[[event]]
id=21
do=[{op='say',text='test.answer'}]
",
        "return {}",
        "[party]\ninvite_interval=0.0\n[board]\nquery_interval=0.0",
    );
    let players = ["Chief", "Buddy", "Seeker", "Guest"].map(|name| Player {
        level: 1,
        ..Player::at(name, 1)
    });
    let (f, ids) = Fixture::party_start(&release, &players, &[]).await;
    let (mut chief, _, nearby) = f.login("Chief", ids[0]).await;
    let (mut buddy, _, _) = f.login("Buddy", ids[1]).await;
    let (mut seeker, _, _) = f.login("Seeker", ids[2]).await;
    let (mut guest, _, _) = f.login("Guest", ids[3]).await;
    let npc = nearby.iter().find(|npc| npc.template == 1).unwrap().id;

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
    let menu = receive(&mut chief, |message| match message {
        ServerMessage::NpcDialog(dialogue) => Some(dialogue),
        _ => None,
    })
    .await;
    assert_eq!(menu.text, "test.menu");
    drop((chief, buddy, seeker, guest));

    let config = f.server.config().clone();
    f.server.shutdown().await.unwrap();
    let f = Fixture {
        server: Server::start(config).await.unwrap(),
        ..f
    };
    let (mut chief, chief_entry, _) = f.login("Chief", ids[0]).await;
    let (mut buddy, _, _) = f.login("Buddy", ids[1]).await;
    let (mut seeker, _, _) = f.login("Seeker", ids[2]).await;
    let (mut guest, guest_entry, _) = f.login("Guest", ids[3]).await;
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
    zone_barrier(&mut guest, guest_entry.entity, party_message).await;
    // The old dialogue token is gone: answering it runs nothing.
    chief
        .npc_answer(cs_bot::proto::NpcAnswer {
            token: menu.token,
            choice: 0,
            pick: None,
        })
        .unwrap();
    zone_barrier(&mut chief, chief_entry.entity, |message| {
        party_message(message) || matches!(message, ServerMessage::NpcDialog(_))
    })
    .await;
    // No one is in a party: the leader leads none and the members may seek one.
    register(&chief, Party, "Recruiting");
    board_result(&mut chief, Register, Party, PartyCode::NotLeader).await;
    for bot in [&mut buddy, &mut guest] {
        register(bot, Seeker, "Looking");
        board_result(bot, Register, Seeker, PartyCode::Ok).await;
    }
    f.server.shutdown().await.unwrap();
}
