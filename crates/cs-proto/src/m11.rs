use crate::{ClientMessage, SocialAction, SocialCode, SocialResult};

/// The CSS-144 refusal for a dead requester's room creation, room entry or mail send.
/// All other clan and social requests proceed to their normal checks, including checks
/// on a target's life. Call this after session admission and rate limiting.
pub fn dead_social_refusal(request: &ClientMessage, mail_dead_can_send: bool) -> Option<SocialResult> {
    let action = match request {
        ClientMessage::RoomCreate(_) => SocialAction::RoomCreate,
        ClientMessage::RoomEnter(_) => SocialAction::RoomEnter,
        ClientMessage::MailSend(_) if !mail_dead_can_send => SocialAction::MailSend,
        _ => return None,
    };
    Some(SocialResult {
        action,
        code: SocialCode::Dead,
        name: None,
        amount: None,
        ids: Vec::new(),
        detail: None,
    })
}
