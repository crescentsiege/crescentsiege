//! Duel challenges and decisions (WKC-070, WKC-071).

use cs_formats::strings::format::Value;
use cs_profile::engine::front::MessageStyle;
use cs_ui::message_box::BoxAnswer;

use super::FrontRuntime;
use crate::session::{
    messages::ServerMessage,
    scenes::WkcCode,
    war::{ClientMessage, DuelPhase, DuelResult},
};

const CHALLENGED: &str = "wkc.duel.challenged";
const WAITING: &str = "wkc.duel.waiting";
const OWN_ANSWER_TEXT: &str = "wkc.duel.own_answer_text";

impl FrontRuntime {
    pub(super) fn challenge_duel(&mut self, target: String) {
        let player = self.hud_player();
        if self.content.profile.bool("wkc.duel.no_party").unwrap_or(true) && (player.party || player.in_party)
        {
            let text = self.competition_literal("wkc.duel.in_party");
            self.war_line(text, self.competition_colour_value("wkc.duel.colour"), false);
            return;
        }
        if self.war.competition.duel.is_none() && self.war_send(ClientMessage::DuelChallenge { target }) {
            self.war.competition.duel = Some(self.war_pending(()).deadline);
        }
    }

    pub(super) fn observe_duel(&mut self, message: &ServerMessage) {
        let ServerMessage::DuelState {
            state,
            other,
            code,
            result,
        } = message
        else {
            return;
        };
        self.war.competition.duel = None;
        let own_refusal = std::mem::take(&mut self.war.competition.duel_refused);
        self.close_box(CHALLENGED);
        self.close_box(WAITING);
        // WKC-071 (Q-2509): `ok` without a result prints nothing whatever the profile's codes hold; with no `ok`
        // row the `other` text isn't used.
        if *state == DuelPhase::None && result.is_none() && *code == WkcCode::Ok {
            return;
        }
        // WKC-071 (Q-2505): with `own_answer_text` false, the `none` that follows the player's own No or Cancel
        // prints nothing; only the other player reads it. A `none` without an own answer (time ran out, the other
        // left) prints.
        if *state == DuelPhase::None
            && result.is_none()
            && own_refusal
            && !self.content.profile.bool(OWN_ANSWER_TEXT).unwrap_or(true)
        {
            return;
        }
        let args = [("name", Value::Text(other.as_deref().unwrap_or_default()))];
        let colour = self.competition_colour_value("wkc.duel.colour");
        match state {
            DuelPhase::Challenged | DuelPhase::Waiting => {
                let (role, style) = if *state == DuelPhase::Challenged {
                    (CHALLENGED, MessageStyle::YesNo)
                } else {
                    (WAITING, MessageStyle::Cancel)
                };
                self.competition_box(role, self.war_format(role, &args), None, style, None);
            }
            DuelPhase::Fighting => self.war_line(self.war_format("wkc.duel.fighting", &args), colour, false),
            DuelPhase::None => match result {
                Some(result) => {
                    let key = match result {
                        DuelResult::Won => "wkc.duel.result.won",
                        DuelResult::Lost => "wkc.duel.result.lost",
                        DuelResult::Draw => "wkc.duel.result.draw",
                    };
                    self.war_line(self.war_format(key, &args), colour, false);
                }
                None => self.war_result_to("DuelState", None, *code, &args, false),
            },
        }
    }

    pub(super) fn advance_duel(&mut self) {
        if self
            .war
            .competition
            .duel
            .is_some_and(|until| self.time.now >= until)
        {
            self.war.competition.duel = None;
            self.war_no_reply();
        }
    }

    pub(super) fn duel_answer(&mut self, role: &str, answer: BoxAnswer) -> bool {
        if !matches!(role, CHALLENGED | WAITING) {
            return false;
        }
        let accept = answer == BoxAnswer::Yes;
        if self.war_send(ClientMessage::DuelAnswer { accept }) {
            self.war.competition.duel = Some(self.war_pending(()).deadline);
            self.war.competition.duel_refused = !accept;
        }
        true
    }
}
