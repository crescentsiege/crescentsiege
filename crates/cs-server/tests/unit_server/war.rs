//! The war range's replies (specs/32 MSG-032) on the running server.

use cs_bot::proto::{ClientMessage as C, ServerMessage as S};

use super::*;

/// One request of each kind of the war range, each with the replies MSG-032 pairs with it for a
/// player who is in no war, lobby, arena, election or office, in the order they must come.
fn war_cases(npc: u32) -> Vec<(cs_bot::proto::ClientMessage, Vec<cs_bot::proto::ServerMessage>)> {
    use cs_bot::proto::{self as p, ClientMessage as C, ServerMessage as S};

    let duel = |other, code| {
        S::DuelState(p::DuelState {
            state: p::DuelPhase::None,
            other,
            code,
            result: None,
        })
    };
    let arena = |op| {
        S::ArenaResult(p::ArenaResult {
            op,
            code: p::WkcCode::NotAllowed,
        })
    };
    let question = |op| {
        C::Question(p::Question {
            op,
            name: None,
            text: None,
            count: None,
            code: None,
        })
    };
    vec![
        (
            C::WarInfoRequest(p::WarInfoRequest { war: 9 }),
            vec![
                S::WarObjectives(p::WarObjectives {
                    war: 9,
                    owners: vec![],
                }),
                S::WarScore(p::WarScore {
                    war: 9,
                    scores: vec![],
                }),
            ],
        ),
        (
            C::EventJoin(p::EventJoin { war: 9, join: true }),
            vec![S::EventJoinResult(p::EventJoinResult {
                war: 9,
                joined: false,
                code: p::WkcCode::NotFound,
            })],
        ),
        (
            C::RoomEventJoin(p::RoomEventJoin { event: 4, join: true }),
            vec![S::RoomEventState(p::RoomEventState {
                event: 4,
                phase: p::RoomEventPhase::None,
                code: p::WkcCode::NotOpen,
                joined: 0,
                scores: vec![],
                winner: None,
                seconds: None,
            })],
        ),
        (
            C::DuelChallenge(p::DuelChallenge {
                target: "Opponent".into(),
            }),
            vec![duel(Some("Opponent".into()), p::WkcCode::NotFound)],
        ),
        (
            C::DuelAnswer(p::DuelAnswer { accept: true }),
            vec![duel(None, p::WkcCode::Nothing)],
        ),
        (
            C::ArenaListRequest(p::ArenaListRequest { npc, page: 0 }),
            vec![arena(p::ArenaOp::List)],
        ),
        (
            C::ArenaCreate(p::ArenaCreate {
                npc,
                kind: p::ArenaKind::Clan,
                name: "Room".into(),
                password: None,
            }),
            vec![arena(p::ArenaOp::Create)],
        ),
        (
            C::ArenaJoin(p::ArenaJoin {
                npc,
                room: 7,
                spectate: false,
                password: None,
            }),
            vec![arena(p::ArenaOp::Join)],
        ),
        (
            C::ArenaJoin(p::ArenaJoin {
                npc,
                room: 7,
                spectate: true,
                password: Some("Key".into()),
            }),
            vec![arena(p::ArenaOp::Spectate)],
        ),
        (
            C::LobbyAction(p::LobbyAction {
                action: p::LobbyActionKind::Ready,
            }),
            vec![S::LobbyResult(p::LobbyResult {
                action: p::LobbyActionKind::Ready,
                code: p::WkcCode::NotMember,
            })],
        ),
        (
            C::LobbyChat(p::LobbyChat {
                from: None,
                text: "Hello".into(),
            }),
            vec![],
        ),
        (
            C::LobbyBet(p::LobbyBet {
                slot: 2,
                op: p::LobbyBetOp::Remove,
                at: None,
                serial: None,
                count: 0,
            }),
            vec![S::LobbyBets(p::LobbyBets {
                slots: vec![],
                code: p::WkcCode::NotMember,
            })],
        ),
        (
            C::Report(p::Report {
                name: "Opponent".into(),
                charge: "Example".into(),
            }),
            vec![S::ReportResult(p::ReportResult {
                code: p::WkcCode::NotFound,
            })],
        ),
        (
            C::ReportListRequest(p::ReportListRequest { page: 3 }),
            vec![S::ReportList(p::ReportList {
                page: 3,
                pages: 1,
                rows: vec![],
                code: p::WkcCode::NotAllowed,
            })],
        ),
        (
            C::ReportVote(p::ReportVote {
                report: 8,
                vote: p::ReportVoteKind::Consent,
            }),
            vec![S::ReportVoteResult(p::ReportVoteResult {
                report: 8,
                code: p::WkcCode::NotAllowed,
            })],
        ),
        (question(p::QuestionOp::Answer), vec![]),
        (
            question(p::QuestionOp::Status),
            vec![S::Question(p::Question {
                op: p::QuestionOp::Status,
                name: None,
                text: None,
                count: None,
                code: Some(p::WkcCode::NotAllowed),
            })],
        ),
        (
            C::ElectionRequest(p::ElectionRequest {
                npc,
                op: p::ElectionOp::PostPlan,
                name: None,
                text: Some("Plan".into()),
            }),
            vec![S::ElectionReply(p::ElectionReply {
                op: p::ElectionOp::PostPlan,
                code: p::WkcCode::NotAllowed,
                phase: None,
                starts: None,
                ends: None,
                nominees: vec![],
                text: None,
            })],
        ),
        (
            C::ImpeachRequest(p::ImpeachRequest {
                npc: None,
                op: p::ImpeachRequestOp::SenateVote,
                in_favour: Some(true),
            }),
            vec![S::ImpeachReply(p::ImpeachReply {
                op: p::ImpeachReplyOp::SenateVote,
                code: p::WkcCode::NotInProgress,
                phase: None,
                ends: None,
                names: vec![],
            })],
        ),
        (
            C::RulerCommand(p::RulerCommand {
                command: p::RulerCommandKind::Prize,
                rate: None,
                name: Some("Opponent".into()),
                amount: Some(800),
                weather: None,
                text: None,
            }),
            vec![S::RulerCommandResult(p::RulerCommandResult {
                command: p::RulerCommandKind::Prize,
                code: p::WkcCode::NotRuler,
            })],
        ),
        (
            C::TreasuryRequest(p::TreasuryRequest {
                npc,
                op: p::TreasuryOp::Rate,
                rate: None,
                text: None,
            }),
            vec![S::TreasuryReply(p::TreasuryReply {
                op: p::TreasuryOp::Rate,
                code: p::WkcCode::NotAllowed,
                amount: None,
                rate: None,
                text: None,
            })],
        ),
        (
            C::MapVoteRequest(p::MapVoteRequest {
                npc,
                op: p::MapVoteRequestOp::Vote,
                zone: Some(2),
            }),
            vec![S::MapVoteReply(p::MapVoteReply {
                npc,
                op: p::MapVoteReplyOp::Vote,
                code: p::WkcCode::NotAllowed,
                closes_in: None,
                zones: vec![],
                voted: None,
            })],
        ),
        (
            C::SiegeRequest(p::SiegeRequest {
                npc,
                castle: 4,
                op: p::SiegeOp::SetFee,
                town: None,
                rate: None,
                fee: Some(10),
            }),
            vec![S::SiegeReply(p::SiegeReply {
                castle: 4,
                op: p::SiegeOp::SetFee,
                code: p::WkcCode::NotAllowed,
                clans: vec![],
                applicants: 0,
                chosen: 0,
                fee: None,
                schedule: vec![],
                rates: vec![],
                collected: None,
                own_listed: false,
            })],
        ),
        (
            C::CloakBuy(p::CloakBuy {
                npc,
                cloak: 6,
                colour: 0x12_34_56,
            }),
            vec![S::CloakResult(p::CloakResult {
                cloak: 6,
                code: p::WkcCode::NotAllowed,
            })],
        ),
    ]
}

/// MSG-032: each request of the war range gets exactly its reply, in the order the requests
/// arrived; a reply with an op carries the request's op; `LobbyChat` and a player's
/// `Question { answer }` get none; a `WarInfoRequest` within 2 s of the last answer to the same
/// connection gets none.
#[tokio::test]
async fn msg_032_every_war_request_gets_its_reply_in_request_order() {
    let _timed = Timed::start("msg_032");
    let world = World::start_with(Content::new(), |config| config.limits.rate_war_burst = 40).await;
    let id = world.player(Seed::new("WarTester")).await;
    let (mut bot, entity, _) = world.join("WarTester", id).await;

    let mut cases = war_cases(42);
    let war = 0x0d00..=0x0dff;
    let mut tested: Vec<_> = cases.iter().map(|(request, _)| request.id()).collect();
    tested.dedup();
    assert_eq!(
        tested,
        C::IDS
            .iter()
            .copied()
            .filter(|id| war.contains(id))
            .collect::<Vec<_>>(),
        "one case for each request of the range"
    );
    // The same war's information again, inside its 2 s interval: no answer.
    cases.push((
        C::WarInfoRequest(cs_bot::proto::WarInfoRequest { war: 9 }),
        Vec::new(),
    ));

    let mut expected = Vec::new();
    for (request, replies) in cases {
        bot.send(request).unwrap();
        expected.extend(replies);
    }
    let actual: Vec<S> = zone_barrier(&mut bot, entity)
        .await
        .into_iter()
        .filter(|message| war.contains(&message.id()))
        .collect();
    assert_eq!(actual, expected);
    drop(bot);
    world.end().await;
}

/// WAR-133: a dead character's war-range requests are answered as a living one's, except
/// `DuelChallenge`, an accepting `DuelAnswer`, `ArenaCreate`, `ArenaJoin`, `EventJoin { join }`
/// and `CloakBuy`, whose replies carry `dead`; no request is dropped for death alone.
#[tokio::test]
async fn war_133_a_dead_character_gets_every_reply_and_dead_only_where_listed() {
    use cs_bot::proto::{self as p};

    let _timed = Timed::start("war_133");
    let world = World::start_with(Content::new(), |config| config.limits.rate_war_burst = 80).await;
    let cases = war_cases(42);
    // Leaving an event and declining a duel each have one reply as well.
    let count = cases.iter().map(|(_, replies)| replies.len()).sum::<usize>() + 2;
    let mut requests: Vec<_> = cases.into_iter().map(|(request, _)| request).collect();
    requests.extend([
        C::EventJoin(p::EventJoin { war: 9, join: false }),
        C::DuelAnswer(p::DuelAnswer { accept: false }),
    ]);
    let war = 0x0d00..=0x0dff;
    let mut replies = Vec::new();
    for (name, hp) in [("Living", 50), ("Fallen", 0)] {
        let id = world
            .player(Seed {
                hp,
                ..Seed::new(name)
            })
            .await;
        let (mut bot, _, _) = world.join(name, id).await;
        for request in &requests {
            bot.send(request.clone()).unwrap();
        }
        let mut seen = Vec::new();
        message(&mut bot, |m| {
            if war.contains(&m.id()) {
                seen.push(m);
            }
            (seen.len() == count).then_some(())
        })
        .await;
        replies.push(seen);
    }
    let [living, dead] = <[_; 2]>::try_from(replies).unwrap();

    // The reply a living character gets, carrying `dead`, and which request kind it answers.
    let with_dead = |message: &S| -> (S, &'static str) {
        let mut message = message.clone();
        let kind = match &mut message {
            S::DuelState(reply) => {
                reply.code = p::WkcCode::Dead;
                "duel"
            }
            S::ArenaResult(reply) => {
                reply.code = p::WkcCode::Dead;
                "arena"
            }
            S::EventJoinResult(reply) => {
                reply.code = p::WkcCode::Dead;
                "event_join"
            }
            S::CloakResult(reply) => {
                reply.code = p::WkcCode::Dead;
                "cloak"
            }
            _ => "other",
        };
        (message, kind)
    };
    let mut changed = Vec::new();
    for (alive, dead) in living.iter().zip(&dead) {
        if alive != dead {
            let (expected, kind) = with_dead(alive);
            assert_eq!(dead, &expected);
            changed.push(kind);
        }
    }
    // Challenge and accepting answer; create, join and spectate; join (not leave); the cloak.
    assert_eq!(
        changed,
        ["event_join", "duel", "duel", "arena", "arena", "arena", "cloak"]
    );
    world.end().await;
}
