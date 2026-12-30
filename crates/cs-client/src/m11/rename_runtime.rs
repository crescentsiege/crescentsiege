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
                let sent = self.social.rename.submitted.take();
                if sent.is_some() {
                    self.social.rename.ticket = None;
                } else if !start_refusal(*code) {
                    // CSC-160 (Q-2587): with no name sent, only a refused start (CSS-141) is ours to show.
                    return;
                }
                let text = if let Some((kind, submitted)) = sent.filter(|_| *code == SocialCode::Ok) {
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
        let own = world.store.own() == Some(id);
        if own && let Some(player) = &mut self.player {
            player.character.summary.name = name.to_owned();
            self.refresh_social_identity();
        }
        // NQP-066 (Q-2592, #238): the party window's row of that player follows the new name too.
        self.party_rename_entity(id, own, name);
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

/// CSC-160 (Q-2587): the codes CSS-141 refuses a name change's start with, sent before any name.
fn start_refusal(code: SocialCode) -> bool {
    matches!(
        code,
        SocialCode::AlreadyInClan | SocialCode::NoPermission | SocialCode::Busy
    )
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

    const PARTY: &str = "party";

    /// #238 (CSC-160, NQP-060): a world with a party of the player (`Aster`, id 1, its row with no entity) leading
    /// and `Rowan` (id 2, entity 5, online in the player's zone), with `Wren` (entity 9) in view outside the party.
    /// Each `static_name_N` is a static with a `label` text, as NQP-060 binds it. One frame has drawn both rows.
    fn party_fixture() -> Fixture {
        const ROWS: [&str; 4] = [
            "static_name_0",
            "static_name_0/label",
            "static_name_1",
            "static_name_1/label",
        ];
        let mut f = Fixture::new("", &[(PARTY, &ROWS), ("hp_bar", &["text_id"])], |source| {
            let mut layout = crate::front::social_test::fixture_layout(&ROWS);
            for row in &mut layout.root.children {
                row.kind = cs_formats::layout::NodeKind::Static;
            }
            source.insert(
                format!("ui/{PARTY}.cslayout"),
                cs_formats::layout::write(&layout).unwrap(),
            );
        });
        f.spawn(5, "Rowan", 1, [2.0, 0.0, 2.0], None);
        f.spawn(9, "Wren", 1, [4.0, 0.0, 4.0], None);
        f.reply(Reply::PartyInfo(p::PartyInfo {
            party: 3,
            leader: 1,
            loot: p::PartyLootMode::Taker,
            max_size: 8,
        }));
        for (id, entity, name) in [(1, None, "Aster"), (2, Some(5), "Rowan")] {
            f.reply(Reply::PartyMember(p::PartyMember {
                member: p::Member {
                    id,
                    entity,
                    name: name.into(),
                    leader: id == 1,
                    level: 10,
                    class: 1,
                    race: 1,
                    nation: 1,
                    hp: 50,
                    hp_max: 50,
                    mp: 10,
                    mp_max: 10,
                    zone: 7,
                    online: true,
                },
            }));
        }
        f.front.run_ui(&mut crate::front::HeadlessPlatform);
        assert_eq!(party_rows(&f), ["Aster", "Rowan"]);
        f
    }

    /// The names the party window's rows show, in display order.
    fn party_rows(f: &Fixture) -> [&str; 2] {
        ["static_name_0/label", "static_name_1/label"].map(|row| f.text(PARTY, row))
    }

    fn rename(f: &mut Fixture, id: u32, name: &str) {
        f.reply(Reply::EntityName(p::EntityName {
            id,
            name: name.into(),
        }));
        f.front.run_ui(&mut crate::front::HeadlessPlatform);
    }

    /// #238 (CSC-160, NQP-060): another member's `EntityName` renames its party row; the player's row keeps its name.
    #[test]
    fn t_csc_160_238_another_members_new_name_shows_in_its_party_row() {
        let mut f = party_fixture();
        rename(&mut f, 5, "Thorn");
        assert_eq!(f.front.world_entities().unwrap().get(5).unwrap().name, "Thorn");
        assert_eq!(party_rows(&f), ["Aster", "Thorn"]);
    }

    /// #238 (CSC-160, NQP-060): the player's own `EntityName` renames the player's own party row, which carries no
    /// entity, as well as `hp_bar`'s name.
    #[test]
    fn t_csc_160_238_the_players_new_name_shows_in_its_own_party_row() {
        let mut f = party_fixture();
        rename(&mut f, 1, "Briar");
        assert_eq!(f.text("hp_bar", "text_id"), "Briar");
        assert_eq!(party_rows(&f), ["Briar", "Rowan"]);
    }

    /// #238 (CSC-160): renaming a player outside the party renames that entity only; the party rows keep their names.
    #[test]
    fn t_csc_160_238_a_non_members_new_name_leaves_the_party_rows_alone() {
        let mut f = party_fixture();
        rename(&mut f, 9, "Thorn");
        assert_eq!(f.front.world_entities().unwrap().get(9).unwrap().name, "Thorn");
        assert_eq!(party_rows(&f), ["Aster", "Rowan"]);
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

    /// Q-2587 (CSC-160): a row for each start refusal of CSS-141, and a `*` row for any other failure.
    fn refused_start_fixture() -> Fixture {
        Fixture::new(
            "clans.name.chars='ascii_alnum'\nsocial.results=[\
             {action=\"name_change\",code=\"already_in_clan\",text=\"results.in_clan\",show=\"box\"},\
             {action=\"name_change\",code=\"no_permission\",text=\"results.no_right\",show=\"line\"},\
             {action=\"name_change\",code=\"busy\",text=\"results.busy\",show=\"box\"},\
             {action=\"name_change\",code=\"*\",text=\"results.refused\",show=\"box\"}]",
            &[
                (ENTRY, &["text_explanation", "edit_id", "btn_ok", "btn_cancel"]),
                (CONFIRM, &["text_01", "btn_ok", "btn_cancel"]),
                (OK, &["text_01", "btn_ok"]),
                ("hp_bar", &["text_id"]),
            ],
            |source| {
                source.insert(
                    "strings/en/names.toml",
                    "\"names.clan.confirm\"='Confirm clan name?'\n\"names.clan.ok\"='Now named {name}'\n",
                );
                source.insert(
                    "strings/en/results.toml",
                    "\"results.in_clan\"='Leave your clan to rename'\n\
                     \"results.no_right\"='Only a chief may rename'\n\
                     \"results.busy\"='Try again shortly'\n\"results.refused\"='Refused here'\n",
                );
            },
        )
    }

    fn name_change_answer(f: &mut Fixture, code: p::SocialCode) {
        f.reply(Reply::SocialResult(p::SocialResult {
            action: p::SocialAction::NameChange,
            code,
            name: None,
            amount: None,
            ids: vec![],
            detail: None,
        }));
    }

    /// Q-2587 (CSC-160): a start CSS-141 refuses comes with no name sent; the result box shows the row's
    /// text, and only there: no line, no other box, whatever the row's `show`. OK dismisses it.
    fn refused_start_shows_its_row(code: p::SocialCode, text: &str) {
        let mut f = refused_start_fixture();
        let shown = |f: &Fixture| {
            (
                f.front.hud().map(|hud| hud.lines().len()),
                f.front.state().boxes.len(),
            )
        };
        let before = shown(&f);
        assert!(!f.visible(OK));
        name_change_answer(&mut f, code);
        assert!(f.visible(OK));
        assert_eq!(f.text(OK, "text_01"), text);
        assert!(!f.visible(ENTRY) && !f.visible(CONFIRM));
        assert!(f.requests().is_empty());
        assert_eq!(shown(&f), before);
        f.front.rename_social_input(&f.click(OK, "btn_ok"));
        assert!(!f.visible(OK));
    }

    #[test]
    fn t_csc_160_q2587_start_refused_already_in_clan_shows_its_row_with_no_name_sent() {
        refused_start_shows_its_row(p::SocialCode::AlreadyInClan, "Leave your clan to rename");
    }

    #[test]
    fn t_csc_160_q2587_start_refused_no_permission_shows_its_row_with_no_name_sent() {
        refused_start_shows_its_row(p::SocialCode::NoPermission, "Only a chief may rename");
    }

    #[test]
    fn t_csc_160_q2587_start_refused_busy_shows_its_row_with_no_name_sent() {
        refused_start_shows_its_row(p::SocialCode::Busy, "Try again shortly");
    }

    /// Q-2587 (CSC-160): with no name sent, any other name change answer (`ok`, or a failure CSS-141 does
    /// not refuse a start with) shows nothing, though the `*` row would give it text; a sent name's answer
    /// still shows.
    #[test]
    fn t_csc_160_q2587_other_answers_with_no_name_sent_show_nothing() {
        let mut f = refused_start_fixture();
        for code in [p::SocialCode::Ok, p::SocialCode::Offline, p::SocialCode::NotFound] {
            name_change_answer(&mut f, code);
            assert!(!f.visible(OK), "{code:?}");
        }
        f.reply(Reply::NameChangeOpen(p::NameChangeOpen {
            ticket: 17,
            kind: p::NameChangeKind::Clan,
            reason: p::NameChangeReason::Start,
        }));
        f.set_entry(ENTRY, "edit_id", "Lantern");
        f.front.rename_social_input(&f.click(ENTRY, "btn_ok"));
        f.front.rename_social_input(&f.click(CONFIRM, "btn_ok"));
        assert_eq!(f.requests().len(), 1);
        name_change_answer(&mut f, p::SocialCode::Offline);
        assert!(f.visible(OK));
        assert_eq!(f.text(OK, "text_01"), "Refused here");
        f.front.rename_social_input(&f.click(OK, "btn_ok"));
        name_change_answer(&mut f, p::SocialCode::Offline);
        assert!(!f.visible(OK));
    }
}
