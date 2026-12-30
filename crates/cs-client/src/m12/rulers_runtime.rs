//! Election, impeachment, treasury and ruler command behaviour.

use cs_formats::strings::format::Value;
use cs_profile::ProfileValue;
use cs_ui::{
    UiEvent, UiFrame,
    controls::{ControlState, list::Row},
    input::NamedKey,
    windows::WindowId,
};
use time::OffsetDateTime;

use super::{FrontRuntime, dialogs::key};
use crate::{
    m10::{field, profile_str},
    m12::{integer, list},
    session::{
        messages::{EntityId, ServerMessage},
        war::*,
    },
};

#[derive(Default)]
pub(super) struct Rulers {
    ruler: Option<String>,
    treasury: Option<u64>,
    fund: Option<u64>,
    chief: bool,
    page: Option<u8>,
    history: Vec<u8>,
    phase: Option<&'static str>,
    starts: Option<UtcTime>,
    ends: Option<UtcTime>,
    offset: i16,
    weather: Option<u16>,
    names: String,
    for_nomination: bool,
    nominees: Vec<ElectionNominee>,
    nominee: Option<usize>,
    plans: Vec<ElectionNominee>,
    reading_plan: bool,
    choice: Option<Choice>,
    tax: u8,
}

struct Choice {
    npc: Option<EntityId>,
    name: Option<String>,
    actions: [String; 3],
}

// Use the wire spelling for both the profile action and reply-code lookup.
macro_rules! wire_names {
    ($type:ident: $($variant:ident => $name:literal),+ $(,)?) => {
        impl $type {
            pub(super) fn wire(self) -> &'static str {
                match self { $(Self::$variant => $name),+ }
            }
        }
    };
}

wire_names!(ElectionOp: Schedule => "schedule", Nominate => "nominate", TurnDown => "turn_down",
    Nominees => "nominees", Vote => "vote", Plans => "plans", Plan => "plan", PostPlan => "post_plan");
wire_names!(ElectionPhase: None => "none", Nomination => "nomination", Election => "election",
    ImpeachmentElection => "impeachment_election");
wire_names!(ImpeachRequestOp: Propose => "propose", SenateVote => "senate_vote", PublicVote => "public_vote",
    Status => "status", Supporters => "supporters");
wire_names!(ImpeachReplyOp: Propose => "propose", SenateVote => "senate_vote", PublicVote => "public_vote",
    Status => "status", Supporters => "supporters", Prompt => "prompt");
wire_names!(ImpeachPhase: None => "none", Senate => "senate", Public => "public");
wire_names!(TreasuryOp: Check => "check", Collect => "collect", Rate => "rate", SetRate => "set_rate",
    RulerItem => "ruler_item", Introduction => "introduction", WriteIntroduction => "write_introduction");
wire_names!(RulerCommand: CoinEvent => "coin_event", ExpEvent => "exp_event", Prize => "prize",
    Weather => "weather", RoyalOrder => "royal_order");

pub(super) use wire_names;

pub(super) fn parse_wire<'a, T: serde::Deserialize<'a>>(name: &'a str) -> Option<T> {
    use serde::de::value::{Error, StrDeserializer};
    T::deserialize(StrDeserializer::<Error>::new(name)).ok()
}

impl Rulers {
    fn local(&self, utc: Option<UtcTime>) -> Option<OffsetDateTime> {
        let utc = i64::try_from(utc?).ok()?;
        OffsetDateTime::from_unix_timestamp(utc.checked_add(i64::from(self.offset) * 60)?).ok()
    }

    /// WKC-104 schedule placeholders as numbers, so typed slots (`{hour:int}`) format them (STR-010); blank
    /// without a schedule.
    fn schedule_values(&self) -> [Value<'static>; 7] {
        let start = self.local(self.starts);
        let end = self.local(self.ends);
        let number = |date: Option<OffsetDateTime>, part: fn(OffsetDateTime) -> u8| {
            date.map_or(Value::Blank, |date| Value::UInt(part(date).into()))
        };
        [
            number(start, |d| u8::from(d.month())),
            number(start, OffsetDateTime::day),
            number(start, OffsetDateTime::hour),
            number(start, OffsetDateTime::minute),
            number(end, |d| {
                if d.time() == time::Time::MIDNIGHT {
                    24
                } else {
                    d.hour()
                }
            }),
            number(end, OffsetDateTime::minute),
            number(start, |d| (d.hour() + 23) % 24),
        ]
    }
}

const ELECTION_TEXTS: &[&str] = &[
    "textmain_full",
    "textmain_half",
    "textmain_half_up",
    "textmain_half_down",
    "textsub_full",
    "textsub_ext",
    "textsub_half01",
    "textsub_half02",
];

impl FrontRuntime {
    pub(super) fn observe_rulers(&mut self, message: &ServerMessage) {
        match message {
            ServerMessage::ServerClock { offset_minutes, .. } => {
                self.war.rulers.offset = *offset_minutes;
                if self.war_visible("election") {
                    self.render_election();
                }
            }
            ServerMessage::TimeOfDay { weather, .. } => self.war.rulers.weather = Some(*weather),
            ServerMessage::ZoneChange { .. } => {
                self.war.rulers = Rulers {
                    offset: self.war.rulers.offset,
                    ..Rulers::default()
                };
            }
            ServerMessage::RulerOpen {
                npc,
                window,
                ruler,
                treasury,
                fund,
                is_ruler,
            } => {
                for name in super::dialogs::RULER_WINDOWS {
                    self.war_dismiss(name);
                }
                self.war.result_window = None;
                self.war.rulers.choice = None;
                self.war.rulers.ruler.clone_from(ruler);
                match window {
                    RulerWindow::Election => {
                        self.war.rulers.history.clear();
                        let profile = &self.content.profile;
                        let lost = profile
                            .int("wkc.election.war")
                            .and_then(|id| self.war.status.war(id as u16))
                            .and_then(|war| war.last_winner)
                            .zip(self.player.as_ref())
                            .is_some_and(|(winner, player)| winner != player.character.summary.nation);
                        let start = if lost {
                            "wkc.election.lost_page"
                        } else {
                            "wkc.election.start_page"
                        };
                        self.open_election(*npc, self.election_page_number(start), false);
                    }
                    RulerWindow::Treasury => {
                        self.war.rulers.treasury = *treasury;
                        self.war.rulers.fund = *fund;
                        self.war.rulers.chief = *is_ruler;
                        self.open_treasury(*npc);
                    }
                }
            }
            ServerMessage::ElectionReply {
                op,
                code,
                phase,
                starts,
                ends,
                nominees,
                text,
            } => {
                let source = self.war_reply("ElectionReply", op.wire());
                if let Some(source) = source {
                    if *code == WkcCode::Ok
                        && let Some(npc) = self.war_npc(source)
                    {
                        self.election_reply(
                            npc,
                            source,
                            *op,
                            (*phase, *starts, *ends),
                            nominees,
                            text.as_deref(),
                        );
                    }
                    if *op == ElectionOp::PostPlan {
                        self.war_entry("election_plan", "edit_board", String::new());
                    }
                    if *op != ElectionOp::Schedule || *code != WkcCode::Ok {
                        self.war_result("ElectionReply", Some(op.wire()), *code);
                    }
                }
            }
            ServerMessage::ImpeachReply {
                op,
                code,
                phase,
                ends,
                names,
            } => {
                if *op == ImpeachReplyOp::Prompt {
                    if *code == WkcCode::Ok {
                        self.open_ruler_choice("senate_vote", None, None);
                    } else if self.ruler_choice_purpose("senate_vote").is_some() {
                        self.war_result("ImpeachReply", Some(op.wire()), *code);
                    }
                } else if self.war_reply("ImpeachReply", op.wire()).is_some() {
                    self.war.rulers.phase = phase.map(ImpeachPhase::wire);
                    self.war.rulers.starts = None;
                    self.war.rulers.ends = *ends;
                    self.war.rulers.names = names.join(", ");
                    if self.war_visible("election") {
                        self.render_election();
                    }
                    self.war_result("ImpeachReply", Some(op.wire()), *code);
                }
            }
            ServerMessage::TreasuryReply {
                op,
                code,
                amount,
                rate,
                text,
            } => {
                let source = self.war_reply("TreasuryReply", op.wire());
                if let Some(source) = source {
                    self.treasury_reply(source, *op, *code, *amount, *rate, text.as_deref());
                }
            }
            ServerMessage::RulerCommandResult { command, code } => {
                self.war_result("RulerCommandResult", Some(command.wire()), *code);
            }
            _ => {}
        }
    }

    fn election_page_number(&self, key: &str) -> u8 {
        self.content.profile.int(key).unwrap_or_default() as u8
    }

    fn election_page(&self, page: u8) -> Option<&ProfileValue> {
        self.content
            .profile
            .list("wkc.election.pages")?
            .iter()
            .find(|row| integer(row, "page") == Some(i64::from(page)))
    }

    fn open_election(&mut self, npc: EntityId, page: u8, remember: bool) -> bool {
        if self.election_page(page).is_none() || !self.war_show("election", Some(npc)) {
            return false;
        }
        if remember
            && let Some(previous) = self.war.rulers.page
            && previous != page
        {
            self.war.rulers.history.push(previous);
        }
        self.war.rulers.page = Some(page);
        self.render_election();
        true
    }

    fn render_election(&mut self) {
        let Some(page) = self
            .war
            .rulers
            .page
            .and_then(|id| self.election_page(id))
            .cloned()
        else {
            return;
        };
        for control in ELECTION_TEXTS {
            self.war_text_set("election", control, String::new());
        }
        let all_pages = self
            .content
            .profile
            .list("wkc.election.pages")
            .unwrap_or_default()
            .to_vec();
        for row in &all_pages {
            if let Some(ProfileValue::Record(texts)) = field(row, "texts") {
                for control in texts.keys() {
                    self.war_text_set("election", control, String::new());
                }
            }
            for button in list(row, "buttons") {
                if let Some(path) = field(button, "control").and_then(profile_str) {
                    self.war_hidden("election", path, true);
                }
            }
        }
        for n in 0..5 {
            self.war_hidden("election", &format!("btn{n:02}"), true);
            let label = format!("btnstr{n:02}");
            self.war_text_set("election", &label, String::new());
            self.war_hidden("election", &label, true);
        }
        if let Some(ProfileValue::Record(texts)) = field(&page, "texts") {
            let [month, day, hour, minute, end_hour, end_minute, hour_before] =
                self.war.rulers.schedule_values();
            for (control, template) in texts {
                let id = profile_str(template)
                    .or_else(|| field(template, self.war.rulers.phase?).and_then(profile_str));
                let rendered = id.map_or_else(String::new, |id| {
                    let mut args = [
                        (
                            "ruler",
                            Value::Text(self.war.rulers.ruler.as_deref().unwrap_or_default()),
                        ),
                        ("month", month),
                        ("day", day),
                        ("hour", hour),
                        ("minute", minute),
                        ("end_hour", end_hour),
                        ("end_minute", end_minute),
                        ("hour_before", hour_before),
                        ("names", Value::Text(&self.war.rulers.names)),
                    ];
                    // Detect use of the ruler parameter through formatting, preserving literal braces.
                    let rendered = self.war_text(id, &args);
                    if self.war.rulers.ruler.as_deref().is_none_or(str::is_empty) {
                        if let Some((_, value)) = args.first_mut() {
                            *value = Value::Text("ruler");
                        }
                        if rendered != self.war_text(id, &args) {
                            return self.war_format("wkc.election.no_ruler", &[]);
                        }
                    }
                    rendered
                });
                self.war_text_set("election", control, rendered);
            }
        }
        for button in list(&page, "buttons") {
            if let (Some(control), Some(label)) = (
                field(button, "control").and_then(profile_str),
                field(button, "label").and_then(profile_str),
            ) {
                self.war_hidden("election", control, false);
                if let Some(n) = (0..5).find(|n| {
                    let node = self.war_control("election", control);
                    node.is_some() && node == self.war_control("election", &format!("btn{n:02}"))
                }) {
                    let label_control = format!("btnstr{n:02}");
                    self.war_text_set("election", &label_control, self.war_text(label, &[]));
                    self.war_hidden("election", &label_control, false);
                }
            }
        }
    }

    fn election_reply(
        &mut self,
        npc: EntityId,
        source: &str,
        op: ElectionOp,
        (phase, starts, ends): (Option<ElectionPhase>, Option<UtcTime>, Option<UtcTime>),
        nominees: &[ElectionNominee],
        text: Option<&str>,
    ) {
        match op {
            ElectionOp::Schedule => {
                self.war.rulers.phase = phase.map(ElectionPhase::wire);
                self.war.rulers.starts = starts;
                self.war.rulers.ends = ends;
                self.war.rulers.names.clear();
                if std::mem::take(&mut self.war.rulers.for_nomination) {
                    if self.open_nominate(npc) {
                        self.war_hide(source);
                    }
                } else {
                    self.open_election(npc, self.election_page_number("wkc.election.schedule_page"), true);
                }
            }
            ElectionOp::Nominees => {
                if self.war_show("election_list", Some(npc)) {
                    self.war_hide(source);
                    self.war.rulers.nominees = nominees.iter().take(10).cloned().collect();
                    self.war.rulers.nominee = None;
                    self.render_nominees();
                }
            }
            ElectionOp::Plans => {
                if self.war_show("election_board", Some(npc)) {
                    self.war_hide(source);
                    self.war.rulers.plans = nominees.iter().take(10).cloned().collect();
                    self.render_election_board(true);
                }
            }
            ElectionOp::Plan => {
                self.war.rulers.reading_plan = true;
                self.war_text_set("election_board", "str_board", text.unwrap_or_default().to_owned());
                self.war_hidden("election_board", "str_board", false);
                self.war_hidden("election_board", "list_board", true);
            }
            _ => {}
        }
    }

    fn open_nominate(&mut self, npc: EntityId) -> bool {
        if !self.war_show("election_nominate", Some(npc)) {
            return false;
        }
        let [_, _, hour, _, _, _, hour_before] = self.war.rulers.schedule_values();
        let line = if self.war.rulers.phase == Some("election") && hour != Value::Blank {
            self.war_format(
                "wkc.election.nominate_text",
                &[("hour", hour), ("hour_before", hour_before)],
            )
        } else {
            self.war_format("wkc.election.no_schedule", &[])
        };
        self.war_text_set("election_nominate", "text_main", line);
        self.war_entry("election_nominate", "edit_id", String::new());
        true
    }

    fn render_nominees(&mut self) {
        for n in 0..10 {
            let row = self.war.rulers.nominees.get(n);
            let name = row.map_or_else(String::new, |row| row.name.clone());
            let clan = row.map_or_else(String::new, |row| {
                row.clan.as_ref().map_or_else(
                    || self.war_format("wkc.election.no_clan", &[]),
                    |clan| clan.name.clone(),
                )
            });
            let empty = row.is_none();
            let checked = self.war.rulers.nominee == Some(n);
            self.war_text_set("election_list", &format!("strid{n:02}"), name);
            self.war_text_set("election_list", &format!("strclan{n:02}"), clan);
            let path = format!("btn{n:02}");
            self.war_hidden("election_list", &path, empty);
            if let Some(node) = self.war_node_mut("election_list", &path) {
                node.set_checked(checked);
            }
        }
    }

    fn render_election_board(&mut self, replace: bool) {
        self.war.rulers.reading_plan = false;
        self.war_hidden("election_board", "list_board", false);
        self.war_hidden("election_board", "str_board", true);
        self.war_text_set("election_board", "str_board", String::new());
        if replace {
            let rows: Vec<_> = self
                .war
                .rulers
                .plans
                .iter()
                .map(|row| Row::new(&row.name))
                .collect();
            let first = (!rows.is_empty()).then_some(0);
            let spacing = self
                .content
                .profile
                .int("wkc.election.board_spacing")
                .unwrap_or(6) as i32;
            if let Some(node) = self.war_node_mut("election_board", "list_board")
                && let ControlState::List(list) = &mut node.control
            {
                list.set_rows(rows);
                list.spacing = spacing;
                list.set_first_row(0);
                list.set_selected(first);
            }
        }
    }

    fn ruler_choice_purpose(&self, purpose: &str) -> Option<&ProfileValue> {
        self.content
            .profile
            .get("wkc.ruler_choice")
            .and_then(|root| field(root, purpose))
    }

    fn open_ruler_choice(&mut self, purpose: &str, npc: Option<EntityId>, name: Option<String>) -> bool {
        let Some(row) = self.ruler_choice_purpose(purpose) else {
            return false;
        };
        let Some(template) = field(row, "text").and_then(profile_str) else {
            return false;
        };
        let action = |button| field(row, button).and_then(profile_str).unwrap_or("none");
        let actions = if purpose == "senate_vote" && npc.is_none() {
            let against = if action("against") == "none" {
                "none"
            } else {
                "request:senate_vote"
            };
            ["request:senate_vote", against, "none"]
        } else {
            ["ok", "against", "cancel"].map(action)
        }
        .map(str::to_owned);
        let requires = |ops: &[&str]| {
            actions.iter().any(|action| {
                action
                    .strip_prefix("request:")
                    .is_some_and(|op| ops.contains(&op))
            })
        };
        let needs_name = matches!(purpose, "nominate" | "vote") || requires(&["nominate", "vote", "plan"]);
        let needs_fund = purpose == "collect" || requires(&["collect"]);
        if (needs_name && name.is_none()) || (needs_fund && self.war.rulers.fund.is_none()) {
            return false;
        }
        let fund = self.war.rulers.fund;
        let grouped = fund.map(|amount| self.war_grouped(amount)).unwrap_or_default();
        let amount = fund.map_or(Value::Blank, |number| Value::Shown {
            text: &grouped,
            number,
        });
        let line = self.war_text(
            template,
            &[
                ("name", Value::Text(name.as_deref().unwrap_or_default())),
                ("amount", amount),
            ],
        );
        let against = actions.get(1).is_some_and(|action| action != "none");
        let label = if against { "in_favour" } else { "ok" };
        let ok_text = self.ruler_choice_label(label);
        let against_text = self.ruler_choice_label("against_label");
        if line.is_empty()
            || self.war_control("ruler_choice", "text_msg").is_none()
            || !self.war_show("ruler_choice", npc)
        {
            return false;
        }
        self.war.rulers.choice = Some(Choice { npc, name, actions });
        self.war_text_set("ruler_choice", "text_msg", line);
        if let Some(node) = self.war_node_mut("ruler_choice", "text_ok") {
            node.text = Some(ok_text.unwrap_or_default());
        }
        if let Some(node) = self.war_node_mut("ruler_choice", "text_against") {
            node.text = against_text;
        }
        self.war_hidden("ruler_choice", "btn_against", !against);
        self.war_hidden("ruler_choice", "text_against", !against);
        true
    }

    fn ruler_choice_label(&self, label: &str) -> Option<String> {
        let id = field(self.content.profile.get("wkc.ruler_choice")?, label).and_then(profile_str)?;
        Some(self.war_text(id, &[]))
    }

    fn election_action(
        &mut self,
        source: &'static str,
        npc: Option<EntityId>,
        action: &str,
        name: Option<String>,
        side: Option<bool>,
        nomination: bool,
    ) {
        let (verb, operand) = action.split_once(':').unwrap_or((action, ""));
        match verb {
            "page" => {
                if let (Some(npc), Ok(page)) = (npc, operand.parse()) {
                    self.open_election(npc, page, true);
                }
            }
            "back" => {
                let prior = self
                    .war
                    .rulers
                    .page
                    .and_then(|page| self.election_page(page))
                    .and_then(|page| integer(page, "back_to"))
                    .map(|page| page as u8)
                    .or_else(|| self.war.rulers.history.pop());
                if let (Some(npc), Some(page)) = (npc, prior) {
                    self.open_election(npc, page, false);
                }
            }
            "choice" => {
                if self.open_ruler_choice(operand, npc, name) {
                    self.war_hide(source);
                }
            }
            "window" => {
                let Some(npc) = npc else { return };
                let opened = match operand {
                    "election" => self.open_election(npc, self.war.rulers.page.unwrap_or(0), false),
                    "election_nominate" => self.open_nominate(npc),
                    "election_plan" => {
                        if !self.war_show("election_plan", Some(npc)) {
                            return;
                        }
                        self.war_entry("election_plan", "edit_board", String::new());
                        true
                    }
                    "election_list" => {
                        if !self.war_show("election_list", Some(npc)) {
                            return;
                        }
                        self.render_nominees();
                        true
                    }
                    "election_board" => {
                        if !self.war_show("election_board", Some(npc)) {
                            return;
                        }
                        self.render_election_board(true);
                        true
                    }
                    "treasury" => self.open_treasury(npc),
                    _ => false,
                };
                if opened && source != operand {
                    self.war_hide(source);
                }
            }
            "request" => {
                if operand == "collect" {
                    if self.war.rulers.fund.is_some() {
                        self.treasury_send(source, npc, TreasuryOp::Collect, None, None);
                    }
                } else if let Some(op) = parse_wire::<ElectionOp>(operand) {
                    if let Some(npc) = npc
                        && (!matches!(op, ElectionOp::Nominate | ElectionOp::Vote | ElectionOp::Plan)
                            || name.is_some())
                        && op != ElectionOp::PostPlan
                        && self.war_request(
                            source,
                            "ElectionReply",
                            op.wire(),
                            ClientMessage::ElectionRequest {
                                npc,
                                op,
                                name,
                                text: None,
                            },
                        )
                        && op == ElectionOp::Schedule
                    {
                        self.war.rulers.for_nomination = nomination;
                    }
                } else if let Some(op) = parse_wire::<ImpeachRequestOp>(operand) {
                    let in_favour = matches!(op, ImpeachRequestOp::SenateVote | ImpeachRequestOp::PublicVote)
                        .then_some(side)
                        .flatten();
                    if (npc.is_some() || op == ImpeachRequestOp::SenateVote)
                        && (!matches!(op, ImpeachRequestOp::SenateVote | ImpeachRequestOp::PublicVote)
                            || in_favour.is_some())
                    {
                        self.war_request(
                            source,
                            "ImpeachReply",
                            op.wire(),
                            ClientMessage::ImpeachRequest { npc, op, in_favour },
                        );
                    }
                }
            }
            "close" => self.war_hide(source),
            _ => {}
        }
    }

    pub(super) fn advance_rulers(&mut self, frame: &UiFrame, escape: Option<WindowId>, modal: bool) {
        if modal || self.war_visible("ruler_box") {
            return;
        }
        let escaped = |name| escape.is_some() && self.war_window(name) == escape;
        if self.war_visible("ruler_choice") {
            let button = ["btn_ok", "btn_against", "btn_cancel"]
                .into_iter()
                .position(|path| self.war_pressed(frame, "ruler_choice", path));
            if button.is_some() || escaped("ruler_choice") {
                self.war_hide("ruler_choice");
                if let Some(choice) = self.war.rulers.choice.take()
                    && let Some(index) = button
                    && let Some(action) = choice.actions.get(index)
                {
                    self.election_action(
                        "ruler_choice",
                        choice.npc,
                        action,
                        choice.name,
                        [Some(true), Some(false), None].get(index).copied().flatten(),
                        false,
                    );
                }
            }
            return;
        }
        // WKC-002: Escape closes these windows; for the tax rate it is the negative button, so it closes it as
        // `btn_cancel` does and sends no rate (WKC-098, Q-2584).
        for &name in super::dialogs::RULER_WINDOWS.iter().skip(2) {
            if escaped(name) && self.war_visible(name) {
                if name == "election_nominate" {
                    self.return_from_nominate();
                } else if name == "election_list" {
                    self.return_from_nominees();
                } else {
                    self.war_dismiss(name);
                }
                return;
            }
        }
        self.election_input(frame);
        self.treasury_input(frame);
    }

    fn return_from_nominate(&mut self) {
        if let Some(npc) = self.war_npc("election_nominate") {
            self.open_election(
                npc,
                self.election_page_number("wkc.election.nominate_back"),
                false,
            );
        }
        self.war_hide("election_nominate");
    }

    fn return_from_nominees(&mut self) {
        if let Some(npc) = self.war_npc("election_list") {
            self.open_election(npc, self.war.rulers.page.unwrap_or(0), false);
        }
        self.war_hide("election_list");
    }

    fn election_input(&mut self, frame: &UiFrame) {
        if self.war_active("election") {
            let button = self
                .war
                .rulers
                .page
                .and_then(|page| self.election_page(page))
                .and_then(|page| {
                    list(page, "buttons").iter().find(|row| {
                        field(row, "control")
                            .and_then(profile_str)
                            .is_some_and(|path| self.war_pressed(frame, "election", path))
                    })
                });
            if let Some(button) = button
                && let Some(action) = field(button, "action").and_then(profile_str)
            {
                let action = action.to_owned();
                let nomination = matches!(field(button, "for_nomination"), Some(ProfileValue::Bool(true)));
                self.election_action(
                    "election",
                    self.war_npc("election"),
                    &action,
                    None,
                    None,
                    nomination,
                );
                return;
            }
        }
        if self.war_active("election_nominate") {
            let window = "election_nominate";
            if self.war_pressed(frame, window, "btn_cancel") {
                self.return_from_nominate();
            } else if (self.war_pressed(frame, window, "btn_ok")
                || (self.war_focused(window)
                    && self.war_control(window, "btn_ok").is_some()
                    && key(frame, NamedKey::Enter)))
                && let Some(entry) = self.war_node(window, "edit_id")
            {
                let name = entry.text.as_deref().unwrap_or_default();
                let limit = self.content.profile.int("wkc.election.name_max").unwrap_or(20) as usize;
                let error = if name.is_empty() {
                    Some("wkc.election.enter_name")
                } else if name.chars().count() > limit || name.len() > 32 {
                    Some("wkc.election.bad_name")
                } else {
                    None
                };
                if let Some(error) = error {
                    self.war_ruler_result(self.war_format(error, &[]));
                } else if self.open_ruler_choice("nominate", self.war_npc(window), Some(name.to_owned())) {
                    self.war_hide(window);
                }
            }
        }
        if self.war_active("election_list") {
            let window = "election_list";
            if self.war_pressed(frame, window, "btn_close") {
                self.return_from_nominees();
            } else if self.war_pressed(frame, window, "btn_agree") {
                let selected = self
                    .war
                    .rulers
                    .nominee
                    .and_then(|n| self.war.rulers.nominees.get(n));
                if let Some(row) = selected
                    && self.open_ruler_choice("vote", self.war_npc(window), Some(row.name.clone()))
                {
                    self.war_hide(window);
                }
            } else if let Some(n) = (0..self.war.rulers.nominees.len())
                .find(|n| self.war_pressed(frame, window, &format!("btn{n:02}")))
            {
                self.war.rulers.nominee = (self.war.rulers.nominee != Some(n)).then_some(n);
                self.render_nominees();
            }
        }
        if self.war_active("election_board") {
            self.election_board_input(frame);
        }
        let window = "election_plan";
        if self.war_active(window) {
            if self.war_pressed(frame, window, "btn_close") {
                self.war_hide(window);
            } else if self.war_pressed(frame, window, "btn_ok")
                && let (Some(npc), Some(entry)) = (self.war_npc(window), self.war_node(window, "edit_board"))
            {
                let text = entry.text.clone().unwrap_or_default();
                if text.len() <= 1024 {
                    let op = ElectionOp::PostPlan;
                    self.war_request(
                        window,
                        "ElectionReply",
                        op.wire(),
                        ClientMessage::ElectionRequest {
                            npc,
                            op,
                            name: None,
                            text: Some(text),
                        },
                    );
                }
            }
        }
    }

    fn election_board_input(&mut self, frame: &UiFrame) {
        let window = "election_board";
        if self.war_pressed(frame, window, "btn_close") {
            self.war_hide(window);
            return;
        }
        let focused = self.war_focused(window);
        let ok = self.war_pressed(frame, window, "btn_ok")
            || (focused && self.war_control(window, "btn_ok").is_some() && key(frame, NamedKey::Enter));
        if self.war.rulers.reading_plan {
            if ok {
                self.render_election_board(false);
            }
            return;
        }
        let count = self.war.rulers.plans.len();
        let list_id = self.war_control(window, "list_board");
        let up = focused && (key(frame, NamedKey::ArrowUp) || key(frame, NamedKey::ArrowRight));
        let down = focused && (key(frame, NamedKey::ArrowDown) || key(frame, NamedKey::ArrowLeft));
        let Some(node) = self.war_node_mut(window, "list_board") else {
            return;
        };
        let ControlState::List(list) = &mut node.control else {
            return;
        };
        if count == 0 {
            return;
        }
        if let Some(n) = list.selected() {
            if up {
                list.set_selected(Some((n + count - 1) % count));
            }
            if down {
                list.set_selected(Some((n + 1) % count));
            }
        }
        let double = frame.events.iter().find_map(|event| match event {
            UiEvent::RowDoubleClick { node, row } if Some(*node) == list_id => Some(*row),
            _ => None,
        });
        let requested = double.or_else(|| ok.then(|| list.selected()).flatten());
        if let Some(row) = requested.and_then(|n| self.war.rulers.plans.get(n)) {
            self.election_action(
                window,
                self.war_npc(window),
                "request:plan",
                Some(row.name.clone()),
                None,
                false,
            );
        }
    }
}

const TREASURY_BUTTONS: &[(&str, &str)] = &[
    ("btn_checktax", "str_checktax"),
    ("btn_taxchange", "str_taxchange"),
    ("btn_taxcollection", "str_taxcollection"),
    ("btn_tribute", "str_tribute"),
    ("btn_introduce", "str_in"),
];

impl FrontRuntime {
    fn treasury_amount(&self, key: &str) -> String {
        let key = if key == "wkc.treasury.check" && self.content.profile.str(key).is_none() {
            "wkc.treasury.amount"
        } else {
            key
        };
        self.war.rulers.treasury.map_or_else(String::new, |number| {
            let text = self.war_grouped(number);
            self.war_format(key, &[("amount", Value::Shown { text: &text, number })])
        })
    }

    fn open_treasury(&mut self, npc: EntityId) -> bool {
        if !self.war_show("treasury", Some(npc)) {
            return false;
        }
        let ruler = self.war.rulers.chief;
        let role = if ruler { "ruler" } else { "citizen" };
        let nation = self.player.as_ref().map_or(0, |p| p.character.summary.nation);
        let text = self
            .content
            .profile
            .get(&format!("wkc.treasury.{role}"))
            .and_then(|record| field(record, &nation.to_string()))
            .and_then(profile_str)
            .map_or_else(String::new, |id| self.war_text(id, &[]));
        self.war_text_set("treasury", "str_notice", text);
        let amount = if ruler {
            String::new()
        } else {
            self.treasury_amount("wkc.treasury.amount")
        };
        self.war_text_set("treasury", "str_notice2", amount);
        for &(button, label) in TREASURY_BUTTONS {
            self.war_hidden("treasury", button, !ruler);
            self.war_hidden("treasury", label, !ruler);
        }
        let missing_fund = self.war.rulers.fund.is_none();
        if let Some(node) = self.war_node_mut("treasury", "btn_taxcollection") {
            node.disabled = missing_fund;
        }
        true
    }

    fn treasury_send(
        &mut self,
        source: &'static str,
        npc: Option<EntityId>,
        op: TreasuryOp,
        rate: Option<u8>,
        text: Option<String>,
    ) -> bool {
        npc.is_some_and(|npc| {
            self.war_request(
                source,
                "TreasuryReply",
                op.wire(),
                ClientMessage::TreasuryRequest { npc, op, rate, text },
            )
        })
    }

    fn treasury_reply(
        &mut self,
        source: &str,
        op: TreasuryOp,
        code: WkcCode,
        amount: Option<u64>,
        rate: Option<u8>,
        text: Option<&str>,
    ) {
        if op == TreasuryOp::WriteIntroduction {
            let key = if code == WkcCode::Ok {
                "wkc.introduction.saved"
            } else {
                "wkc.introduction.failed"
            };
            let colour = if code == WkcCode::Ok {
                u32::MAX
            } else {
                self.introduction_error_colour()
            };
            self.war_line(self.war_format(key, &[]), colour, false);
            return;
        }
        if code == WkcCode::Ok
            && let Some(npc) = self.war_npc(source)
        {
            match op {
                TreasuryOp::Rate => {
                    if let Some(rate) = rate
                        && self.war_show("tax_rate", Some(npc))
                    {
                        self.war.rulers.tax = rate;
                        self.war_text_set("tax_rate", "text_money", rate.to_string());
                    }
                }
                TreasuryOp::Introduction => {
                    if self.war_show("introduction", Some(npc)) {
                        let text = text
                            .filter(|line| !line.is_empty())
                            .map_or_else(|| self.war_format("wkc.introduction.default", &[]), str::to_owned);
                        self.war_entry("introduction", "edit_nation", text);
                    }
                }
                TreasuryOp::SetRate => self.war_hide("tax_rate"),
                _ => {}
            }
        }
        let grouped = amount.map(|a| self.war_grouped(a)).unwrap_or_default();
        let amount = amount.map_or(Value::Blank, |number| Value::Shown {
            text: &grouped,
            number,
        });
        let rate = rate.map_or(Value::Blank, |rate| Value::UInt(rate.into()));
        self.war_result_to(
            "TreasuryReply",
            Some(op.wire()),
            code,
            &[("amount", amount), ("rate", rate)],
            false,
        );
    }

    fn introduction_error_colour(&self) -> u32 {
        self.content
            .profile
            .int("wkc.introduction.error_colour")
            .unwrap_or(0xffff0000) as u32
    }

    fn ruler_item_in_bag(&self) -> bool {
        let number = self.content.profile.int("ruler.item").unwrap_or_default() as u32;
        let Some(hud) = &self.hud else { return false };
        if number == 0 {
            return false;
        }
        let base_mode = self.content.profile.str("wkc.treasury.item_check") == Some("base");
        let options = cs_profile::engine::items_ui::Options::from_profile(&self.content.profile);
        let data = crate::front::item_runtime::data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let base = base_mode
            .then(|| data.item(number).map(|item| item.base()))
            .flatten();
        let bags = hud.items.core.copy.areas(&data);
        hud.items.core.copy.slots.iter().any(|(&(area, _), item)| {
            bags.iter()
                .any(|bag| bag.id == area && bag.kind == crate::items::moves::AreaKind::Bag)
                && (item.item == number
                    || base.is_some_and(|base| data.item(item.item).is_some_and(|item| item.base() == base)))
        })
    }

    fn treasury_input(&mut self, frame: &UiFrame) {
        let window = "treasury";
        // The tax rate and the introduction hide the treasury when they open (WKC-098, WKC-099, Q-2584); while
        // either shows, the treasury's buttons do nothing.
        if self.war_active(window) && !self.war_visible("tax_rate") && !self.war_visible("introduction") {
            let npc = self.war_npc(window);
            if self.war_pressed(frame, window, "btn_close") {
                self.war_hide(window);
            } else if self.war.rulers.chief {
                if self.war_pressed(frame, window, "btn_checktax") {
                    self.war_ruler_result(self.treasury_amount("wkc.treasury.check"));
                    self.war_hide(window);
                } else if self.war_pressed(frame, window, "btn_taxchange") {
                    self.treasury_send(window, npc, TreasuryOp::Rate, None, None);
                } else if self.war_pressed(frame, window, "btn_taxcollection") {
                    self.open_ruler_choice("collect", npc, None);
                } else if self.war_pressed(frame, window, "btn_tribute") {
                    if self.ruler_item_in_bag() {
                        self.war_ruler_result(self.war_format("wkc.treasury.have_item", &[]));
                    } else {
                        self.treasury_send(window, npc, TreasuryOp::RulerItem, None, None);
                    }
                } else if self.war_pressed(frame, window, "btn_introduce") {
                    self.treasury_send(window, npc, TreasuryOp::Introduction, None, None);
                }
            }
        }
        let window = "tax_rate";
        if self.war_active(window) {
            if self.war_pressed(frame, window, "btn_cancel") {
                self.war_hide(window);
            } else if self.war_pressed(frame, window, "btn_ok")
                && self.war_control(window, "text_money").is_some()
            {
                self.treasury_send(
                    window,
                    self.war_npc(window),
                    TreasuryOp::SetRate,
                    Some(self.war.rulers.tax),
                    None,
                );
            } else {
                let max = self.content.profile.int("ruler.tax_max").unwrap_or(10) as u8;
                let rate = &mut self.war.rulers.tax;
                let current = *rate;
                let next = if self.war_pressed(frame, window, "btn_up") {
                    current.saturating_add(1).min(max)
                } else if self.war_pressed(frame, window, "btn_down") {
                    current.saturating_sub(1).min(max)
                } else {
                    current
                };
                if next != current {
                    self.war.rulers.tax = next;
                    self.war_text_set(window, "text_money", next.to_string());
                }
            }
        }
        let window = "introduction";
        if self.war_active(window) {
            if self.war_pressed(frame, window, "btn_cancel") {
                self.war_hide(window);
                return;
            }
            let close = self.war_pressed(frame, window, "btn_ok");
            if (close || self.war_pressed(frame, window, "btn_modify"))
                && let Some(entry) = self.war_node(window, "edit_nation")
            {
                let text = entry
                    .text
                    .clone()
                    .filter(|line| !line.is_empty())
                    .unwrap_or_else(|| self.war_format("wkc.introduction.default", &[]));
                if text.len() > self.content.profile.int("ruler.intro_max").unwrap_or(200) as usize
                    || text.len() > 256
                {
                    self.war_line(
                        self.war_format("wkc.introduction.too_long", &[]),
                        self.introduction_error_colour(),
                        false,
                    );
                } else if self.treasury_send(
                    window,
                    self.war_npc(window),
                    TreasuryOp::WriteIntroduction,
                    None,
                    Some(text),
                ) && close
                {
                    self.war_hide(window);
                }
            }
        }
    }

    pub(in crate::front) fn ruler_command(&mut self, word: &str, rest: &str) {
        let Some(row) = self.content.profile.list("wkc.ruler.commands").and_then(|rows| {
            rows.iter()
                .find(|row| field(row, "word").and_then(profile_str) == Some(word))
        }) else {
            return;
        };
        let Some(command) = field(row, "command")
            .and_then(profile_str)
            .and_then(parse_wire::<RulerCommand>)
        else {
            return;
        };
        let mut tail = rest.trim();
        let (mut rate, mut name, mut amount, mut text) = (None, None, None, None);
        let mut weather = integer(row, "weather").and_then(|v| u16::try_from(v).ok());
        for arg in list(row, "args").iter().filter_map(profile_str) {
            if arg == "text" {
                text = Some(tail.to_owned());
                tail = "";
                continue;
            }
            let (word, remaining) = tail.split_once(char::is_whitespace).unwrap_or((tail, ""));
            tail = remaining.trim_start();
            match arg {
                "rate" => rate = word.parse::<u8>().ok(),
                "name" if !word.is_empty() && word.len() <= 32 => name = Some(word.to_owned()),
                "amount" => amount = word.parse::<u64>().ok(),
                "weather" => weather = word.parse::<u16>().ok(),
                _ => {}
            }
        }
        if !tail.is_empty() {
            return;
        }
        match command {
            RulerCommand::RoyalOrder
                if !text.as_ref().is_some_and(|text| {
                    (1..=self.content.profile.int("wkc.ruler.order_max").unwrap_or(100) as usize)
                        .contains(&text.chars().count())
                        && text.len() <= 256
                }) =>
            {
                return;
            }
            RulerCommand::Prize
                if name.is_none() || !amount.is_some_and(|amount| (1..=2_000_000_000).contains(&amount)) =>
            {
                return;
            }
            RulerCommand::ExpEvent | RulerCommand::CoinEvent => {
                let kind = if command == RulerCommand::ExpEvent {
                    "exp"
                } else {
                    "coin"
                };
                let allowed = self
                    .content
                    .profile
                    .list(&format!("wkc.ruler.{kind}_rates"))
                    .or_else(|| self.content.profile.list(&format!("ruler.{kind}_rates")))
                    .unwrap_or_default();
                if !rate.is_some_and(|rate| allowed.contains(&ProfileValue::Int(i64::from(rate)))) {
                    self.war_ruler_result(self.war_format(&format!("wkc.ruler.{kind}_rates_text"), &[]));
                    return;
                }
            }
            RulerCommand::Weather => {
                let Some(preset) = weather else { return };
                let preset = ProfileValue::Int(i64::from(preset));
                if !self
                    .content
                    .profile
                    .list("ruler.weathers")
                    .unwrap_or_default()
                    .contains(&preset)
                {
                    return;
                }
                if let Some(current) = self.war.rulers.weather {
                    if Some(current) == weather {
                        self.war_ruler_result(self.war_format("wkc.ruler.same_weather", &[]));
                        return;
                    }
                    let current = ProfileValue::Int(i64::from(current));
                    if self.content.profile.list("wkc.ruler.weather_exclusive").unwrap_or_default().iter().any(|pair| {
                        matches!(pair, ProfileValue::List(values) if values.contains(&current) && values.contains(&preset))
                    }) {
                        self.war_ruler_result(self.war_format("wkc.ruler.clear_only", &[]));
                        return;
                    }
                }
            }
            _ => {}
        }
        self.send_war(ClientMessage::RulerCommand {
            command,
            rate,
            name,
            amount,
            weather,
            text,
        });
    }
}
