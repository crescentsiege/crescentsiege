//! Character select to loading hand-over (GST-140 to GST-142).

use cs_ui::draw::{UiDrawList, UiFilter, UiQuad, UiTexture};

use crate::front::{FrontRuntime, Screen, messages::DisconnectReason};

pub(in crate::front) struct Handover {
    started: f64,
    fade_rate: f64,
    alpha: f64,
    clip_ended: bool,
}

impl FrontRuntime {
    /// Whether a scene host steps the chosen clip and reports it with [`Self::report_chosen_clip`]; a hand-over started
    /// while it is not set has no clip to wait for. The select scene's host sets it on each frame it reports.
    /// With no scene host or no model, there is no clip to wait for.
    pub fn follow_chosen_clip(&mut self, follow: bool) {
        self.follow_chosen_clip = follow;
    }

    /// A scene host reports the result of stepping the chosen clip on this frame (GST-141, ANI-005).
    pub fn report_chosen_clip(&mut self, ended: bool) {
        if let Some(handover) = &mut self.handover {
            handover.clip_ended |= ended;
            self.finish_handover_if_ready();
        }
    }

    pub fn handover_alpha(&self) -> Option<f64> {
        self.handover.as_ref().map(|handover| handover.alpha)
    }

    pub(in crate::front) fn start_handover(&mut self, id: u64) -> bool {
        if self.screen != Screen::CharacterSelect
            || self.select.selecting != Some(id)
            || self.handover.is_some()
        {
            return false;
        }
        self.choose_select_character(id);
        self.handover = Some(Handover {
            started: self.time.now,
            fade_rate: self.select_camera().map_or(66.0 / 255.0, |camera| {
                f64::from(camera.descriptor().fade_per_second())
            }),
            clip_ended: !self.follow_chosen_clip
                || self.select_camera().and_then(|camera| camera.chosen()).is_none(),
            alpha: 0.0,
        });
        true
    }

    pub(in crate::front) fn tick_handover(&mut self) {
        if let Some(handover) = &mut self.handover {
            handover.alpha = ((self.time.now - handover.started) * handover.fade_rate).clamp(0.0, 1.0);
            self.finish_handover_if_ready();
        }
    }

    fn finish_handover_if_ready(&mut self) {
        let Some(handover) = &self.handover else { return };
        let faded = handover.alpha >= 1.0;
        let ready = match self.content.profile.str("front.select.handover") {
            Some("fade_end") => faded,
            Some("both") => faded && handover.clip_ended,
            _ => handover.clip_ended,
        };
        if ready {
            self.skip_handover();
        }
    }

    pub(in crate::front) fn skip_handover(&mut self) -> bool {
        if self.handover.is_none() {
            return false;
        }
        self.front_audio.stop_music(&mut self.audio.mixer);
        self.request_screen(Screen::Loading);
        true
    }

    pub(in crate::front) fn select_disconnect_role(&self, reason: DisconnectReason) -> &'static str {
        if reason == DisconnectReason::Banned
            && self.screen == Screen::CharacterSelect
            && self.select.selecting.is_some()
            && self.handover.is_none()
        {
            "select.blocked"
        } else {
            reason.message_role()
        }
    }

    pub(in crate::front) fn draw_handover(&self, list: &mut UiDrawList) {
        if let Some(alpha) = self.handover_alpha().filter(|alpha| *alpha > 0.0) {
            let [width, height] = self.ui.windows.viewport().map(|value| value as f32);
            list.quads.push(UiQuad {
                texture: UiTexture::Solid,
                rect: [0.0, 0.0, width, height],
                uv: [0.0; 4],
                colour: ((alpha * 255.0).round() as u32) << 24,
                filter: UiFilter::Point,
            });
        }
    }
}
