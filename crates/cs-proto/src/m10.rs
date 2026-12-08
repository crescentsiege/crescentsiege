use crate::{
    ClientMessage, ObjectCode, ObjectResult, ObjectService, QuestAction, QuestCode, QuestResult,
    ServerMessage, TownCode, TownResult,
};

/// Disposition of an M10 request from a dead character (MSG-060, MSG-140).
#[derive(Debug, Clone, PartialEq)]
pub enum DeadM10Request {
    /// Apply the existing feature checks (including stale tokens and closed NPC sessions).
    Continue,
    /// Ignore the request and preserve its dialogue token.
    Drop,
    /// Send the refusal to the requester.
    Reply(Box<ServerMessage>),
}

/// Classify an M10 request after session admission and rate limiting.
///
/// Dead characters may close dialogues, choose quests or warps, and ask for a stat reset.
/// The normal handlers see the NPC session closed, so choices are stale and stat resets
/// return `too_far` (NQS-007). Requests in other ranges return `None`.
pub fn check_dead_m10_request(request: &ClientMessage) -> Option<DeadM10Request> {
    use ClientMessage as C;
    use DeadM10Request::{Continue, Drop, Reply};

    let reply = |message| Reply(Box::new(message));
    Some(match request {
        C::NpcAnswer(_) | C::NpcPromptAnswer(_) => Drop,
        C::QuestRequest(request) => match request.action {
            QuestAction::Check | QuestAction::Abandon => Continue,
            QuestAction::Start | QuestAction::Complete => reply(ServerMessage::QuestResult(QuestResult {
                seq: Some(request.seq),
                quest: request.quest,
                code: QuestCode::NotAllowed,
                detail: None,
            })),
        },
        C::ObjectUse(request) => reply(ServerMessage::ObjectResult(ObjectResult {
            event_id: request.event_id,
            service: ObjectService::None,
            code: ObjectCode::Failed,
        })),
        C::TownReturn(request) => reply(ServerMessage::TownResult(TownResult {
            seq: request.seq,
            code: TownCode::Dead,
        })),
        C::NpcDialogClose(_)
        | C::NpcQuestChoose(_)
        | C::StatReset(_)
        | C::WarpChoose(_)
        | C::PartyInvite(_)
        | C::PartyAnswer(_)
        | C::PartyLeave(_)
        | C::PartyKick(_)
        | C::PartyDisband(_)
        | C::PartyPromote(_)
        | C::PartyLoot(_)
        | C::BoardQuery(_)
        | C::BoardRegister(_)
        | C::BoardRemove(_)
        | C::BoardJoinAsk(_)
        | C::BoardJoinAnswer(_)
        | C::Recommend(_) => Continue,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::{DeadM10Request, check_dead_m10_request};
    use crate::{
        ClientMessage as C, DialogCloseReason, NpcAnswer, NpcDialogClose, NpcPromptAnswer, ObjectCode,
        ObjectResult, ObjectService, ObjectUse, QuestAction, QuestCode, QuestRequest, QuestResult, Recommend,
        ServerMessage, TownCode, TownResult, TownReturn,
    };

    fn quest(action: QuestAction) -> C {
        C::QuestRequest(QuestRequest {
            seq: 41,
            action,
            quest: 7,
            npc: None,
            pick: None,
        })
    }

    /// MSG-060: what a dead character's requests of the NPC, quest and party range get.
    #[test]
    fn msg_060_dead_quest_start_and_object_use_are_refused_and_answers_are_dropped() {
        for action in [QuestAction::Start, QuestAction::Complete] {
            assert_eq!(
                check_dead_m10_request(&quest(action)),
                Some(DeadM10Request::Reply(Box::new(ServerMessage::QuestResult(
                    QuestResult {
                        seq: Some(41),
                        quest: 7,
                        code: QuestCode::NotAllowed,
                        detail: None,
                    }
                ))))
            );
        }
        for action in [QuestAction::Check, QuestAction::Abandon] {
            assert_eq!(
                check_dead_m10_request(&quest(action)),
                Some(DeadM10Request::Continue)
            );
        }
        assert_eq!(
            check_dead_m10_request(&C::ObjectUse(ObjectUse { event_id: 12 })),
            Some(DeadM10Request::Reply(Box::new(ServerMessage::ObjectResult(
                ObjectResult {
                    event_id: 12,
                    service: ObjectService::None,
                    code: ObjectCode::Failed,
                }
            ))))
        );
        assert_eq!(
            check_dead_m10_request(&C::NpcAnswer(NpcAnswer {
                token: 3,
                choice: 0,
                pick: None,
            })),
            Some(DeadM10Request::Drop)
        );
        assert_eq!(
            check_dead_m10_request(&C::NpcPromptAnswer(NpcPromptAnswer {
                token: 3,
                number: None,
                text: Some("answer".to_owned()),
            })),
            Some(DeadM10Request::Drop)
        );
        assert_eq!(
            check_dead_m10_request(&C::NpcDialogClose(NpcDialogClose {
                token: 3,
                reason: DialogCloseReason::Closed,
            })),
            Some(DeadM10Request::Continue)
        );
    }

    /// MSG-140: a dead character's `TownReturn` is answered `dead` with its seq, and its
    /// `Recommend` is handled as a live sender's.
    #[test]
    fn msg_140_dead_town_return_is_answered_dead_and_recommend_continues() {
        assert_eq!(
            check_dead_m10_request(&C::TownReturn(TownReturn { seq: 900 })),
            Some(DeadM10Request::Reply(Box::new(ServerMessage::TownResult(
                TownResult {
                    seq: 900,
                    code: TownCode::Dead,
                }
            ))))
        );
        assert_eq!(
            check_dead_m10_request(&C::Recommend(Recommend { target: 5 })),
            Some(DeadM10Request::Continue)
        );
    }
}
