use cs_formats::strings::{
    format::Value,
    player::{NameCharacters, NameError, NameRule, NameUse},
};
use cs_profile::engine::fonts;
use cs_ui::{UiEvent, UiFrame};

use super::{FrontRuntime, int};
use crate::session::{
    m11::ClientMessage,
    messages::{EntityId, ServerMessage, SocialTag},
    social::{NameChangeKind, NameChangeReason, SocialAction, SocialCode},
};

const ENTRY: &str = "name_change";
const CONFIRM: &str = "name_change_confirm";
const OK: &str = "name_change_ok";

#[derive(Default)]
pub(super) struct Rename {
    ticket: Option<(u32, NameChangeKind)>,
    confirm: Option<Confirmation>,
    submitted: Option<(NameChangeKind, String)>,
}

enum Confirmation {
    Retry,
    Change(String),
}

impl FrontRuntime {
    pub(super) fn observe_rename(&mut self, message: &ServerMessage) {
        match message {
            ServerMessage::NameChangeOpen { ticket, kind, reason } => {
                self.social_hide(CONFIRM);
                self.social_hide(OK);
                self.social.rename.ticket = Some((*ticket, *kind));
                self.social.rename.confirm = None;
                self.social.rename.submitted = None;
                let reason = match reason {
                    NameChangeReason::Start => "start",
                    NameChangeReason::Taken => "taken",
                    NameChangeReason::Invalid => "invalid",
                };
                let text = self.social_format(&format!("names.{}.{reason}", name_kind(*kind)), &[]);
                self.social_set(ENTRY, "text_explanation", text);
                self.social_set(ENTRY, "edit_id", String::new());
                self.show_rename_entry();
            }
            ServerMessage::SocialResult {
                action: SocialAction::NameChange,
                code,
                name,
                amount,
                detail,
                ..
            } => {
                let Some((kind, submitted)) = self.social.rename.submitted.take() else {
                    return;
                };
                self.social.rename.ticket = None;
                let text = if *code == SocialCode::Ok {
                    let name = name.as_deref().unwrap_or(&submitted);
                    self.social_format(
                        &format!("names.{}.ok", name_kind(kind)),
                        &[("name", Value::Text(name))],
                    )
                } else {
                    self.social_result_text(
                        "name_change",
                        crate::m11::code_key(*code),
                        name.as_deref(),
                        *amount,
                        detail.as_ref(),
                    )
                    .map_or_else(String::new, |(text, _, _, _)| text)
                };
                if self.social_centre(OK, 0).is_some() {
                    self.social_set(OK, "text_01", text);
                }
            }
            _ => {}
        }
    }

    fn show_rename_entry(&mut self) {
        if self.social_centre(ENTRY, 0).is_some() {
            self.social_entry_rules(ENTRY, "edit_id", 256, false, false);
            self.social_focus(ENTRY, "edit_id");
        }
    }

    pub(super) fn rename_social_input(&mut self, frame: &UiFrame) {
        if self.social_clicked(frame, OK, "btn_ok") || self.social_clicked(frame, OK, "btn_cancel") {
            self.social_hide(OK);
        }
        if self.social_clicked(frame, ENTRY, "btn_cancel")
            || self.social_clicked(frame, CONFIRM, "btn_cancel")
        {
            self.social_hide(ENTRY);
            self.social_hide(CONFIRM);
            self.social.rename.ticket = None;
            self.social.rename.confirm = None;
            return;
        }
        let submit = self
            .social_control(ENTRY, "edit_id")
            .is_some_and(|node| frame.events.contains(&UiEvent::Submit { node }));
        if self.social_showing(ENTRY) && (self.social_clicked(frame, ENTRY, "btn_ok") || submit) {
            self.prepare_rename();
        }
        if self.social_clicked(frame, CONFIRM, "btn_ok") {
            self.social_hide(CONFIRM);
            match self.social.rename.confirm.take() {
                Some(Confirmation::Retry) => self.show_rename_entry(),
                Some(Confirmation::Change(name))
                    if let Some((ticket, kind)) = self.social.rename.ticket
                        && self.social_send(ClientMessage::NameChange {
                            ticket,
                            name: name.clone(),
                        }) =>
                {
                    self.social.rename.submitted = Some((kind, name));
                }
                _ => {}
            }
        }
    }

    fn prepare_rename(&mut self) {
        let Some((_, kind)) = self.social.rename.ticket else {
            return;
        };
        let raw = self.social_entry(ENTRY, "edit_id");
        self.social_hide(ENTRY);
        let (rule, usage) = self.m11_name_rule(kind);
        let (id, confirmation) = match rule.check(&raw) {
            Err(NameError::Empty) => {
                self.social.rename.ticket = None;
                return;
            }
            Err(NameError::Length) => ("names.too_long".to_owned(), Confirmation::Retry),
            Ok(name) if !self.content.name_filter.is_blocked(usage, &name) => (
                format!("names.{}.confirm", name_kind(kind)),
                Confirmation::Change(name),
            ),
            _ => ("names.invalid".to_owned(), Confirmation::Retry),
        };
        if self.social_control(CONFIRM, "btn_ok").is_some() && self.social_centre(CONFIRM, 0).is_some() {
            self.social.rename.confirm = Some(confirmation);
            let value = self.social_format(&id, &[]);
            self.social_set(CONFIRM, "text_01", value);
        }
    }

    fn m11_name_rule(&self, kind: NameChangeKind) -> (NameRule, NameUse) {
        let profile = &self.content.profile;
        let mut rule = fonts::name_rule(profile);
        if kind == NameChangeKind::Character {
            return (rule, NameUse::Character);
        }
        rule.min_bytes = int(profile, "clans.name.min_bytes", 2usize);
        rule.max_bytes = int(profile, "clans.name.max_bytes", 24usize);
        rule.min_graphemes = int(profile, "clans.name.min_graphemes", 2usize);
        rule.max_graphemes = int(profile, "clans.name.max_graphemes", 16usize);
        match profile.str("clans.name.chars") {
            Some("name_rule") => {}
            Some("ascii_alnum") => rule.characters = NameCharacters::AsciiAlnum,
            _ => {
                rule.characters = NameCharacters::SingleScript;
            }
        }
        (rule, NameUse::Clan)
    }

    pub(super) fn rename_social_entity(&mut self, id: EntityId, name: &str) {
        let Some(world) = &mut self.world_entities else {
            return;
        };
        world.store.set_name(id, name);
        if world.store.own() == Some(id)
            && let Some(player) = &mut self.player
        {
            player.character.summary.name = name.to_owned();
            self.refresh_social_identity();
        }
        self.update_target_bar(false);
    }

    pub(super) fn update_social_entity(&mut self, id: EntityId, social: &SocialTag) {
        let Some(world) = &mut self.world_entities else {
            return;
        };
        world
            .store
            .set_social(id, crate::world::entities::social_tag(social));
        if world.store.own() == Some(id)
            && let Some(player) = &mut self.player
        {
            player.character.social = Some(social.clone());
        }
    }
}

fn name_kind(kind: NameChangeKind) -> &'static str {
    match kind {
        NameChangeKind::Character => "character",
        NameChangeKind::Clan => "clan",
    }
}

#[cfg(test)]
mod tests {
    use cs_proto::{self as p, ClientMessage as Request, ServerMessage as Reply};

    use super::*;
    use crate::front::social_test::Fixture;

    #[test]
    fn t_csc_160_rename_retries_confirms_and_updates_own_entity() {
        let mut f = Fixture::new(
            "clans.name.chars='ascii_alnum'",
            &[
                (ENTRY, &["text_explanation", "edit_id", "btn_ok", "btn_cancel"]),
                (CONFIRM, &["text_01", "btn_ok", "btn_cancel"]),
                (OK, &["text_01", "btn_ok"]),
                ("hp_bar", &["text_id"]),
            ],
            |source| {
                source.insert(
                    "strings/en/names.toml",
                    r#"
"names.clan.taken" = "Try a different name"
"names.invalid" = "Invalid characters"
"names.clan.confirm" = "Confirm clan name?"
"names.clan.ok" = "Now named {name}"
"#,
                );
            },
        );
        f.reply(Reply::NameChangeOpen(p::NameChangeOpen {
            ticket: 17,
            kind: p::NameChangeKind::Clan,
            reason: p::NameChangeReason::Taken,
        }));
        assert!(f.visible(ENTRY));
        assert_eq!(f.text(ENTRY, "text_explanation"), "Try a different name");
        assert_eq!(f.text(ENTRY, "edit_id"), "");
        f.set_entry(ENTRY, "edit_id", "Bad!");
        f.front.rename_social_input(&f.click(ENTRY, "btn_ok"));
        assert!(!f.visible(ENTRY));
        assert_eq!(f.text(CONFIRM, "text_01"), "Invalid characters");
        f.front.rename_social_input(&f.click(CONFIRM, "btn_ok"));
        assert!(f.visible(ENTRY));
        f.set_entry(ENTRY, "edit_id", "Lantern");
        f.front.rename_social_input(&f.click(ENTRY, "btn_ok"));
        assert_eq!(f.text(CONFIRM, "text_01"), "Confirm clan name?");
        assert!(f.requests().is_empty());
        f.front.rename_social_input(&f.click(CONFIRM, "btn_ok"));
        assert_eq!(
            f.requests(),
            [Request::NameChange(p::NameChange {
                ticket: 17,
                name: "Lantern".into()
            })]
        );
        f.reply(Reply::SocialResult(p::SocialResult {
            action: p::SocialAction::NameChange,
            code: p::SocialCode::Ok,
            name: None,
            amount: None,
            ids: vec![],
            detail: None,
        }));
        assert_eq!(f.text(OK, "text_01"), "Now named Lantern");
        f.reply(Reply::EntityName(p::EntityName {
            id: 1,
            name: "Briar".into(),
        }));
        assert_eq!(
            f.front.world_entities().unwrap().own_entity().unwrap().name,
            "Briar"
        );
        assert_eq!(f.text("hp_bar", "text_id"), "Briar");
    }

    /// #178 (CSC-002, Q-2457; CSC-160): a name change's result fills `name_change_ok` only. `ok` shows
    /// `names.<kind>.ok`, never a `*` row's failure text, and an `ok` row does not replace it (CSC-160 names that
    /// text); a code with no row of its own shows the `*` row's text. Neither prints a line or posts a box, whatever
    /// the row's `show`.
    #[test]
    fn t_csc_002_q2457_name_change_ok_never_takes_the_wildcard_row() {
        for show in ["line", "box"] {
            for ok_row in [false, true] {
                let context = format!("show {show}, ok row {ok_row}");
                let ok = if ok_row {
                    format!(r#"{{action="name_change",code="ok",text="results.done",show="{show}"}},"#)
                } else {
                    String::new()
                };
                let mut f = Fixture::new(
                    &format!(
                        "clans.name.chars='ascii_alnum'\nsocial.results=[{{action=\"name_change\",code=\"*\",\
                         text=\"results.refused\",show=\"{show}\"}},{ok}]"
                    ),
                    &[
                        (ENTRY, &["text_explanation", "edit_id", "btn_ok", "btn_cancel"]),
                        (CONFIRM, &["text_01", "btn_ok", "btn_cancel"]),
                        (OK, &["text_01", "btn_ok"]),
                        ("hp_bar", &["text_id"]),
                    ],
                    |source| {
                        source.insert(
                            "strings/en/names.toml",
                            "\"names.clan.confirm\" = \"Confirm clan name?\"\n\"names.clan.ok\" = \"Now named {name}\"\n",
                        );
                        source.insert(
                            "strings/en/results.toml",
                            "\"results.refused\"='Refused here'\n\"results.done\"='Done here'\n",
                        );
                    },
                );
                let shown = |f: &Fixture| {
                    (
                        f.front.hud().map(|hud| hud.lines().len()),
                        f.front.state().boxes.len(),
                    )
                };
                let answer = |f: &mut Fixture, code: p::SocialCode| {
                    f.reply(Reply::NameChangeOpen(p::NameChangeOpen {
                        ticket: 17,
                        kind: p::NameChangeKind::Clan,
                        reason: p::NameChangeReason::Start,
                    }));
                    f.set_entry(ENTRY, "edit_id", "Lantern");
                    f.front.rename_social_input(&f.click(ENTRY, "btn_ok"));
                    f.front.rename_social_input(&f.click(CONFIRM, "btn_ok"));
                    assert_eq!(f.requests().len(), 1);
                    f.reply(Reply::SocialResult(p::SocialResult {
                        action: p::SocialAction::NameChange,
                        code,
                        name: None,
                        amount: None,
                        ids: vec![],
                        detail: None,
                    }));
                };
                let before = shown(&f);
                answer(&mut f, p::SocialCode::Ok);
                assert!(f.visible(OK), "{context}");
                assert_eq!(f.text(OK, "text_01"), "Now named Lantern", "{context}");
                assert_eq!(shown(&f), before, "{context}");
                answer(&mut f, p::SocialCode::Offline);
                assert_eq!(f.text(OK, "text_01"), "Refused here", "{context}");
                assert_eq!(shown(&f), before, "{context}");
            }
        }
    }
}
