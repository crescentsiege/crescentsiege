//! GM questions and durable detentions (WAR-087).

use std::time::Duration;

use cs_profile::{Profile, ProfileValue};
use cs_proto::{Question, QuestionOp, ServerMessage, WkcCode};
use cs_storage::{
    CharId, GmLevel, WorldId,
    moderation::{Action, Detention, Response, Stamp},
};
use tokio::time::Instant;

use super::{
    Context, Error, Wars, World,
    data::Home,
    entry::draw_home,
    reports::{clean, code, store},
};
use crate::{
    content::ContentError,
    zone::{Placement, ZoneSession},
};

#[derive(Default)]
pub(super) struct Settings {
    answer: Duration,
    detain: Option<Home>,
}

impl Settings {
    pub(super) fn load(profile: &Profile) -> Result<Self, ContentError> {
        let detain = match profile.get("question.detain") {
            Some(ProfileValue::Record(fields)) => {
                let position = match fields.get("area") {
                    Some(ProfileValue::List(area)) => match area.as_slice() {
                        [
                            ProfileValue::Float(x),
                            ProfileValue::Float(z),
                            ProfileValue::Float(end_x),
                            ProfileValue::Float(end_z),
                        ] if x <= end_x && z <= end_z => {
                            Some([*x as f32, *z as f32, *end_x as f32, *end_z as f32])
                        }
                        _ => None,
                    },
                    _ => None,
                };
                let zone = match fields.get("zone") {
                    Some(ProfileValue::Int(zone)) => u16::try_from(*zone).ok(),
                    _ => None,
                };
                let Some((area, zone)) = position.zip(zone) else {
                    return Err(ContentError::Profile(
                        "question.detain requires a zone and an ordered rectangle".into(),
                    ));
                };
                let heading = match fields.get("heading") {
                    Some(ProfileValue::Float(value)) => *value as f32,
                    _ => 0.0,
                };
                Some(Home { zone, area, heading })
            }
            _ => None,
        };
        Ok(Self {
            answer: Duration::from_secs(profile.int("question.answer_seconds").unwrap_or(60) as u64),
            detain,
        })
    }
}

pub(super) struct Pending {
    gm: CharId,
    name: String,
    answer_by: Option<Instant>,
}

impl Wars {
    pub(crate) async fn question(
        &self,
        ctx: &Context<'_>,
        player: &ZoneSession,
        request: Question,
    ) -> Option<ServerMessage> {
        use QuestionOp::*;
        let world = self.worlds.get(&ctx.world)?;
        let _actor = world.actor.lock().await;
        self.question_timeouts(ctx, world);
        if request.op == Answer {
            let text = question_text(request.text.as_deref()).ok()?;
            let response = world
                .state()
                .questions
                .get_mut(&player.char_id)
                .and_then(|pending| pending.answer_by.take().map(|_| pending.gm));
            if let Some(gm) = response.and_then(|id| ctx.simulation.session_by_character(ctx.world, id)) {
                gm.send_war(answered(player.name(), text));
            }
            return None;
        }
        if !matches!(request.op, Ask | Detain | Status) {
            return None;
        }
        let mut reply = Question {
            op: Status,
            name: None,
            text: None,
            count: None,
            code: None,
        };
        let (operation, refusal) = if player.gm_level() < GmLevel::GameMaster {
            (WkcCode::NotAllowed, None)
        } else if request.op == Status {
            reply.count = Some(world.state().detentions.len().min(usize::from(u16::MAX)) as u16);
            (WkcCode::Ok, None)
        } else {
            self.question_target(ctx, world, player, &request).await
        };
        // GM-003 (Q-1700): the caller, the request as its command line, any reason (a detention's
        // text, GM-010) and the result, as a GM command's line gives them; and, as there, why a
        // target was treated as not online.
        tracing::info!(
            event = crate::logging::GM_COMMAND_EVENT,
            character_id = %player.char_id,
            character = %player.name(),
            command = ?audit_line(&request),
            ok = operation == WkcCode::Ok,
            result = %code_name(operation),
            reason = detain_reason(&request).as_deref(),
            audit_reason = refusal.as_deref(),
            "GM question"
        );
        if request.op == Detain && operation == WkcCode::Ok {
            reply.name = request.name;
        }
        reply.code = Some(operation);
        Some(ServerMessage::Question(reply))
    }

    async fn question_target(
        &self,
        ctx: &Context<'_>,
        world: &World,
        gm: &ZoneSession,
        request: &Question,
    ) -> (WkcCode, Option<String>) {
        let Some(name) = request.name.as_ref() else {
            return (WkcCode::NotFound, None);
        };
        let Some(target) = ctx.simulation.session_by_name(ctx.world, name) else {
            return (offline(ctx, name).await, None);
        };
        // GM-010, GM-002 (Q-1700): a target of a higher GM level answers exactly as a character
        // that is not online; only the audit line says why.
        let (caller_level, target_level) = (gm.gm_level().as_u8(), target.gm_level().as_u8());
        if target_level > caller_level {
            return (
                offline(ctx, name).await,
                Some(format!(
                    "target GM level {target_level} exceeds caller GM level {caller_level}"
                )),
            );
        }
        (self.question_online(ctx, world, gm, request, &target).await, None)
    }

    async fn question_online(
        &self,
        ctx: &Context<'_>,
        world: &World,
        gm: &ZoneSession,
        request: &Question,
        target: &ZoneSession,
    ) -> WkcCode {
        if request.op == QuestionOp::Ask {
            let Ok(Some(text)) = question_text(request.text.as_deref()) else {
                return WkcCode::Invalid;
            };
            if text.is_empty() {
                return WkcCode::Invalid;
            }
            let delivered = target.send_war(ServerMessage::Question(Question {
                op: QuestionOp::Asked,
                name: Some(gm.name()),
                text: Some(text),
                count: None,
                code: None,
            }));
            if !delivered {
                return WkcCode::Offline;
            }
            world.state().questions.insert(
                target.char_id,
                Pending {
                    gm: gm.char_id,
                    name: target.name(),
                    answer_by: Some(self.instant() + self.data.questions.answer),
                },
            );
            return WkcCode::Ok;
        }
        let ready = world
            .state()
            .questions
            .get(&target.char_id)
            .is_some_and(|pending| pending.gm == gm.char_id && pending.answer_by.is_none());
        if !ready {
            return WkcCode::Nothing;
        }
        let Some(placement) = self
            .data
            .questions
            .detain
            .and_then(|home| draw_home(home, ctx.maps, world))
            .filter(|placement| {
                ctx.simulation
                    .zone(ctx.world, placement.zone)
                    .is_some_and(|zone| zone.available())
            })
        else {
            return WkcCode::NotAllowed;
        };
        let record = Detention {
            character: target.char_id,
            zone: placement.zone,
            position: placement.position,
            heading: placement.heading,
        };
        let stamp = Stamp {
            since: self.wall_time(),
            author: gm.name(),
        };
        let result = code(store(ctx, Action::Detain(record, stamp)).await);
        if result == WkcCode::Ok {
            {
                let mut state = world.state();
                state.questions.remove(&target.char_id);
                state.detentions.insert(target.char_id, record);
                state.pending_detentions.insert(target.char_id);
            }
            Self::place_detentions(ctx, world).await;
        }
        result
    }

    pub(super) fn question_timeouts(&self, ctx: &Context<'_>, world: &World) {
        if world.state().questions.is_empty() {
            return;
        }
        let now = self.instant();
        let gms: std::collections::BTreeSet<_> = ctx
            .simulation
            .world_sessions(ctx.world)
            .into_iter()
            .filter(|player| player.online() && player.gm_level() >= GmLevel::GameMaster)
            .map(|player| player.char_id)
            .collect();
        let mut expired = Vec::new();
        {
            let mut state = world.state();
            state.questions.retain(|_, pending| {
                if !gms.contains(&pending.gm) {
                    return false;
                }
                if pending.answer_by.is_some_and(|deadline| now >= deadline) {
                    pending.answer_by = None;
                    expired.push((pending.gm, pending.name.clone()));
                }
                true
            });
        }
        for (id, name) in expired {
            if let Some(gm) = ctx.simulation.session_by_character(ctx.world, id) {
                gm.send_war(answered(name, None));
            }
        }
    }

    pub(super) async fn restore_detentions(ctx: &Context<'_>, world: &World) -> Result<(), Error> {
        let Response::Detentions(rows) = store(ctx, Action::Detentions).await? else {
            return Err(Error::ModerationReply);
        };
        world
            .state()
            .detentions
            .extend(rows.into_iter().map(|row| (row.character, row)));
        Ok(())
    }

    pub(super) async fn place_detentions(ctx: &Context<'_>, world: &World) {
        let pending = std::mem::take(&mut world.state().pending_detentions);
        for id in pending {
            let row = world.state().detentions.get(&id).copied();
            let Some(row) = row else {
                continue;
            };
            let host = ctx
                .simulation
                .session_by_character(ctx.world, id)
                .and_then(|session| ctx.simulation.zone(ctx.world, session.resident_zone()?));
            if let Some(host) = host
                && host.place(id, row.zone, row.position, row.heading).await.is_ok()
            {
                continue;
            }
            if ctx.simulation.selecting_or_present(ctx.world, id) {
                world.state().pending_detentions.insert(id);
            }
        }
    }

    pub(crate) fn detention(&self, world: WorldId, id: CharId) -> Option<Placement> {
        let state = self.worlds.get(&world)?.state();
        let row = state.detentions.get(&id)?;
        Some(Placement {
            zone: row.zone,
            position: row.position,
            heading: row.heading,
        })
    }

    pub(crate) fn detention_at_entry(&self, character: &mut cs_storage::Character) -> bool {
        let Some(placement) = self.detention(character.world, character.id) else {
            return false;
        };
        if character.state.zone == placement.zone {
            return false;
        }
        character.state.zone = placement.zone;
        character.state.position = placement.position;
        character.state.heading = placement.heading;
        true
    }

    pub(crate) async fn gm_release(&self, ctx: &Context<'_>, name: &str) -> Result<(), &'static str> {
        let world = self.worlds.get(&ctx.world).ok_or("not_found")?;
        let _actor = world.actor.lock().await;
        let id = lookup(ctx, name)
            .await
            .map_err(|_| "failed")?
            .map(|row| row.id)
            .ok_or("not_found")?;
        match store(ctx, Action::Release(id)).await {
            Ok(Response::Ok) => {
                let mut state = world.state();
                state.detentions.remove(&id);
                state.pending_detentions.remove(&id);
                Ok(())
            }
            Ok(Response::NotFound) => Err("nothing"),
            _ => Err("failed"),
        }
    }
}

/// A GM's `ask`, `detain` or `status` request as the GM-003 audit line names it, as if it had
/// been typed: `question detain <name>`, `question ask <name> <text>`, `question status`. Each
/// request moderates a player, so it is audited as a GM command is (GM-003, ARCH-123).
/// GM-013, MSG-031 (Q-1705): the code a GM's question request over the GM bucket is answered
/// with. `WkcCode` has no `rate_limited`; `too_soon` stands for it (Q: spec gap, the audit line
/// says `rate limited`).
pub(crate) const RATE_LIMITED: WkcCode = WkcCode::TooSoon;

/// GM-013, MSG-031 (Q-1705): a GM's question request over the GM bucket does not run. A request
/// that a reply answers (`ask`, `detain`, `status`) gets GM-013's audit line, as a GM command
/// over the limit does, and its reply, `Question { status }` with [`RATE_LIMITED`], for the
/// caller to send at most once a second. Any other op gets no reply (MSG-032) and is dropped.
pub(crate) fn rate_limited(caller: CharId, name: &str, request: &Question) -> Option<ServerMessage> {
    if !matches!(
        request.op,
        QuestionOp::Ask | QuestionOp::Detain | QuestionOp::Status
    ) {
        return None;
    }
    tracing::info!(
        event = crate::logging::GM_COMMAND_EVENT,
        character_id = %caller,
        character = %name,
        command = ?audit_line(request),
        ok = false,
        result = %crate::gm::RATE_LIMITED,
        reason = detain_reason(request).as_deref(),
        "GM question"
    );
    Some(ServerMessage::Question(Question {
        op: QuestionOp::Status,
        name: None,
        text: None,
        count: None,
        code: Some(RATE_LIMITED),
    }))
}

fn audit_line(request: &Question) -> String {
    let op = match request.op {
        QuestionOp::Ask => "ask",
        QuestionOp::Detain => "detain",
        QuestionOp::Status => "status",
        QuestionOp::Asked => "asked",
        QuestionOp::Answer => "answer",
        QuestionOp::Answered => "answered",
    };
    let mut line = format!("question {op}");
    for part in [request.name.as_deref(), request.text.as_deref()]
        .into_iter()
        .flatten()
    {
        line.push(' ');
        line.push_str(&clean(part));
    }
    line
}

/// A detention's reason (GM-010, Q-1700): the text of the `detain` request, cleaned; none when
/// empty. Other requests carry none.
fn detain_reason(request: &Question) -> Option<String> {
    (request.op == QuestionOp::Detain)
        .then(|| request.text.as_deref().map(clean))
        .flatten()
        .filter(|text| !text.is_empty())
}

/// The reply for a named character that is not online: `offline` when it exists, `not_found`
/// when nobody has the name (WAR-087).
async fn offline(ctx: &Context<'_>, name: &str) -> WkcCode {
    match lookup(ctx, name).await {
        Ok(Some(_)) => WkcCode::Offline,
        Ok(None) => WkcCode::NotFound,
        Err(error) => code(Err(error)),
    }
}

/// The reply code as the protocol names it (`ok`, `not_found`, `nothing`, ...).
fn code_name(code: WkcCode) -> String {
    let mut name = String::new();
    for character in format!("{code:?}").chars() {
        if character.is_ascii_uppercase() && !name.is_empty() {
            name.push('_');
        }
        name.push(character.to_ascii_lowercase());
    }
    name
}

fn question_text(raw: Option<&str>) -> Result<Option<String>, WkcCode> {
    let text = raw.map(clean);
    if text.as_ref().is_some_and(|text| text.len() > 128) {
        return Err(WkcCode::Invalid);
    }
    Ok(text)
}

async fn lookup(ctx: &Context<'_>, name: &str) -> Result<Option<cs_storage::Character>, Error> {
    Ok(ctx.storage.get_character_by_name(ctx.world, name)?.await?)
}

fn answered(name: String, text: Option<String>) -> ServerMessage {
    ServerMessage::Question(Question {
        op: QuestionOp::Answered,
        name: Some(name),
        text,
        count: None,
        code: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(op: QuestionOp, name: Option<&str>, text: Option<&str>) -> Question {
        Question {
            op,
            name: name.map(str::to_owned),
            text: text.map(str::to_owned),
            count: None,
            code: None,
        }
    }

    /// GM-003, WAR-087: a GM's question request is audited as the command line it stands for,
    /// with the name and the cleaned text, and its reply code as the protocol names it.
    #[test]
    fn gm_003_war_087_question_requests_read_as_command_lines_with_protocol_codes_and_reasons() {
        assert_eq!(
            audit_line(&request(QuestionOp::Detain, Some("Rowdy"), None)),
            "question detain Rowdy"
        );
        assert_eq!(
            audit_line(&request(QuestionOp::Ask, Some("Rowdy"), Some(" why the spam? "))),
            "question ask Rowdy why the spam?"
        );
        assert_eq!(
            audit_line(&request(QuestionOp::Status, None, None)),
            "question status"
        );
        // GM-010 (Q-1700): a detention's text is its reason; other requests have none.
        assert_eq!(
            detain_reason(&request(QuestionOp::Detain, Some("Rowdy"), Some(" spam\n "))).as_deref(),
            Some("spam")
        );
        assert_eq!(
            detain_reason(&request(QuestionOp::Detain, Some("Rowdy"), Some("  "))),
            None
        );
        assert_eq!(
            detain_reason(&request(QuestionOp::Detain, Some("Rowdy"), None)),
            None
        );
        assert_eq!(
            detain_reason(&request(QuestionOp::Ask, Some("Rowdy"), Some("why?"))),
            None
        );
        for (code, name) in [
            (WkcCode::Ok, "ok"),
            (WkcCode::NotAllowed, "not_allowed"),
            (WkcCode::NotFound, "not_found"),
            (WkcCode::Offline, "offline"),
            (WkcCode::Nothing, "nothing"),
            (WkcCode::Invalid, "invalid"),
        ] {
            assert_eq!(code_name(code), name);
        }
    }
}
