//! Route class-change messages and clicks through the front runtime.

use cs_formats::{strings::format::Formatter, table::Value};
use cs_profile::engine::skills_ui::{Settings, SkillString};
use cs_ui::UiFrame;

use super::{FrontRuntime, Screen};
use crate::session::messages::{ClassChangeOfferCode, ClassChangeResultCode, EntityId, ServerMessage};

impl FrontRuntime {
    /// A focused message box takes no mouse input from the window (UIS-052, Q-1842).
    pub(super) fn class_window_input(&mut self, frame: &UiFrame) {
        if self.screen == Screen::World
            && let Some(hud) = &mut self.hud
            && let Some(request) = hud.class_window.input(&hud.windows, &mut self.ui.windows, frame)
            && let Err(error) = self.send_world(request)
        {
            tracing::warn!(%error, "class change request send failed");
        }
    }

    pub(super) fn observe_class_window(&mut self, message: &ServerMessage) {
        match message {
            ServerMessage::ClassChangeOffer { npc, code, classes } => {
                self.open_class_window(*npc, *code, classes);
            }
            ServerMessage::ClassChangeResult { code, .. } if *code != ClassChangeResultCode::Ok => {
                if let Some(text) = self.class_string(SkillString::ClassRefused) {
                    let colour = Settings::from_profile(&self.content.profile).colour_error;
                    self.hud_line(text, colour);
                }
            }
            ServerMessage::ClassChanged { id, class } => {
                if let Some(entities) = &mut self.world_entities {
                    entities.store.set_class(*id, *class);
                    if entities.store.own() == Some(*id)
                        && let Some(player) = &mut self.player
                    {
                        player.character.summary.class = *class;
                    }
                }
            }
            ServerMessage::ZoneChange { .. } => {
                if let Some(hud) = &mut self.hud {
                    hud.class_window.close(&hud.windows, &mut self.ui.windows);
                }
            }
            _ => {}
        }
    }

    fn open_class_window(&mut self, npc: EntityId, code: ClassChangeOfferCode, classes: &[u16]) {
        use crate::hud::Text;
        let code = if code == ClassChangeOfferCode::Offer && classes.is_empty() {
            ClassChangeOfferCode::None
        } else {
            code
        };
        let message = match code {
            ClassChangeOfferCode::Offer => SkillString::ClassOffer,
            ClassChangeOfferCode::TooLow => SkillString::ClassTooLow,
            ClassChangeOfferCode::None => SkillString::ClassNone,
            ClassChangeOfferCode::NotAllowed => SkillString::ClassNotAllowed,
        };
        let is_offer = code == ClassChangeOfferCode::Offer;
        let offered = classes.first().copied().filter(|_| is_offer);
        // SKC-080: the name comes from the classes table, a creation table the profile keeps (not in
        // `content.tables`).
        let info = offered.and_then(|class| {
            let profile = &self.content.profile;
            let row = profile
                .front_data()
                .creation
                .table("classes")
                .or_else(|| self.content.tables.get("classes"))?
                .get(u32::from(class))?;
            let (Value::Text(name) | Value::Str(name)) = row.get("name")? else {
                return None;
            };
            Text {
                profile: &self.content.profile,
                catalog: &self.content.strings,
                language: &self.options.language,
            }
            .optional_format(name, &[])
        });
        // SKC-080 (Q-2299): a code whose text the package doesn't define opens no window.
        let Some(text) = self.class_string(message) else {
            return;
        };
        let labels = [Some(text), self.class_string(SkillString::ClassWarning), info];
        if let Some(hud) = &mut self.hud {
            hud.class_window.open(
                &hud.windows,
                &mut self.ui.windows,
                offered.map(|class| (npc, class)),
                labels,
                is_offer,
            );
        }
    }

    fn class_string(&self, string: SkillString) -> Option<String> {
        let value = string.resolve(
            &self.content.profile,
            &self.content.strings,
            &self.options.language,
        )?;
        Some(Formatter::new(value.language).format(&value.text, |_| None))
    }
}
