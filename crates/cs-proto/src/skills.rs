use crate::{
    ClassChangeOffer, ClassChangeOfferCode, ClassChangeResult, ClassChangeResultCode, ClientMessage,
    ServerMessage, SkillResetCode, SkillResetResult,
};

/// What the skill handler does with a request from a dead character (MSG-004).
#[derive(Debug, Clone, PartialEq)]
pub enum DeadSkillRequest {
    /// Continue to the skill handler. Casts are checked under SKS-031, and
    /// cancellation can only affect the sender's own main cast started while dead.
    Continue,
    /// Ignore the projectile report. A previously fired projectile can land on its timer.
    Drop,
    /// Send this refusal to the requester.
    Reply(Box<ServerMessage>),
}

/// Classify a skill request from a dead character using their current reset price,
/// free points, and class for refusal replies. Other ranges return `None`.
pub fn check_dead_skill_request(
    request: &ClientMessage,
    reset_price: u64,
    free: u16,
    class: u16,
) -> Option<DeadSkillRequest> {
    use ClientMessage as C;
    use DeadSkillRequest::{Continue, Drop, Reply};

    let reply = |message| Reply(Box::new(message));
    Some(match request {
        C::SkillCast(_) | C::SkillCancel(_) | C::StatusCancel(_) | C::SkillPointSpend(_) => Continue,
        C::ProjectileHit(_) => Drop,
        C::SkillReset(request) => reply(ServerMessage::SkillResetResult(SkillResetResult {
            query: request.query,
            code: SkillResetCode::NotAllowed,
            price: reset_price,
            free,
        })),
        C::ClassChangeQuery(request) => reply(ServerMessage::ClassChangeOffer(ClassChangeOffer {
            npc: request.npc,
            code: ClassChangeOfferCode::NotAllowed,
            classes: Vec::new(),
        })),
        C::ClassChange(_) => reply(ServerMessage::ClassChangeResult(ClassChangeResult {
            code: ClassChangeResultCode::NotAllowed,
            class,
        })),
        _ => return None,
    })
}
