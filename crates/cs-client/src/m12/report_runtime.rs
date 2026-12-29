//! Player reports, authority review and GM questions (WKC-080–WKC-082).

use cs_formats::strings::format::{Value, calendar_date};
use cs_profile::engine::{front::MessageStyle, hud::Action};
use cs_ui::{UiFrame, input::NamedKey, message_box::BoxAnswer, windows::WindowId};

use super::{FrontRuntime, Pending, key, row_index, timed_out};
use crate::{
    m10::{field, profile_str},
    session::{
        messages::ServerMessage,
        scenes::UtcTime,
        war::{ClientMessage, QuestionOp, ReportRow, ReportVote, WkcCode},
    },
};

const CHECK: &str = "report_check";
const REPORT: &str = "wkc.report.prompt";
const ASK: &str = "wkc.question.prompt";
const ANSWER: &str = "wkc.question.asked";
const DETAIN: &str = "wkc.question.detain";
const REPORTED: &str = "wkc.report.reported";
const ANSWER_SECONDS: f64 = 60.0;

#[derive(Default)]
pub(super) struct Reports {
    charge_target: Option<String>,
    charge_wait: Option<Pending<()>>,
    check: Check,
    ask_target: Option<String>,
    question_wait: Option<Pending<()>>,
    answer_until: Option<f64>,
    detain_target: Option<String>,
}

#[derive(Default)]
struct Check {
    page: u16,
    pages: u16,
    rows: Vec<ReportRow>,
    selected: Option<usize>,
    pending: Option<Pending<CheckRequest>>,
    opened: bool,
    colours: Vec<u32>,
}

/// WKC-081A (Q-2421, Q-2519): where the report window shows the votes (`wkc.report.votes`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum ReportVotes {
    Rows,
    Selected,
    Text,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CheckRequest {
    Page(u16),
    Vote(u32),
}

impl FrontRuntime {
    pub(super) fn war_report_command(&mut self, action: Action, name: Option<&str>) {
        let Some(target) = name else { return };
        let (role, title, limit) = match action {
            Action::Report if self.war.competition.reports.charge_wait.is_none() => (REPORT, None, 129),
            Action::Question
                if self.input.world.gm_level >= 2 && self.war.competition.reports.question_wait.is_none() =>
            {
                (ASK, Some(target.to_owned()), 128)
            }
            _ => return,
        };
        if self.competition_box(
            role,
            self.competition_literal(role),
            title,
            MessageStyle::Ok,
            Some(limit),
        ) {
            let reports = &mut self.war.competition.reports;
            if action == Action::Report {
                reports.charge_target = Some(target.to_owned());
            } else {
                reports.ask_target = Some(target.to_owned());
            }
        }
    }

    pub(super) fn report_box_answer(&mut self, role: &str, answer: BoxAnswer, text: Option<&str>) -> bool {
        let text = text.unwrap_or_default();
        let reports = &mut self.war.competition.reports;
        match role {
            REPORT => {
                if let Some(name) = reports.charge_target.take() {
                    let limit = self.content.profile.int("wkc.report.max_bytes").unwrap_or(30) as usize;
                    if text.is_empty() || text.len() > limit {
                        let key = if text.is_empty() {
                            "wkc.report.empty"
                        } else {
                            "wkc.report.too_long"
                        };
                        self.war_line(self.competition_literal(key), u32::MAX, false);
                    } else if self.war_send(ClientMessage::Report {
                        name,
                        charge: text.into(),
                    }) {
                        self.war.competition.reports.charge_wait = Some(self.war_pending(()));
                    }
                }
            }
            ASK => {
                if let Some(name) = reports
                    .ask_target
                    .take()
                    .filter(|_| !text.is_empty() && text.len() <= 128)
                {
                    self.send_question(QuestionOp::Ask, Some(name), Some(text.into()));
                }
            }
            ANSWER => {
                if reports
                    .answer_until
                    .take()
                    .is_some_and(|until| self.time.now < until)
                    && text.len() <= 128
                {
                    self.send_question(QuestionOp::Answer, None, Some(text.into()));
                }
            }
            DETAIN => {
                let target = reports.detain_target.take();
                if answer == BoxAnswer::Yes {
                    self.send_question(QuestionOp::Detain, target, None);
                }
            }
            _ => return false,
        }
        true
    }

    fn send_question(&mut self, op: QuestionOp, name: Option<String>, text: Option<String>) {
        if self.war_send(ClientMessage::Question {
            op,
            name,
            text,
            count: None,
            code: None,
        }) && op != QuestionOp::Answer
        {
            self.war.competition.reports.question_wait = Some(self.war_pending(()));
        }
    }

    fn report_authority(&self) -> bool {
        let profile = &self.content.profile;
        let expr = profile
            .str("wkc.report.authority")
            .unwrap_or("gm_level >= 2 | title:1");
        let title = self
            .world_entities()
            .and_then(|store| store.own_entity())
            .and_then(|entity| entity.standing)
            .map_or(0, |standing| standing.title);
        let gm = self.input.world.gm_level;
        let player = self.hud_player();
        crate::m11::clan::condition(expr, |_, term| {
            if let Some((field, value)) = term.split_once(">=") {
                return field.trim() == "gm_level" && value.trim().parse().is_ok_and(|value: u8| gm >= value);
            }
            if let Some(value) = term.strip_prefix("title:") {
                return value.parse().is_ok_and(|value: u16| title == value);
            }
            player.matches(term)
        })
    }

    pub(super) fn open_report_check(&mut self) {
        if !self.report_authority()
            || self
                .war_window(CHECK)
                .and_then(|id| self.ui.windows.window(id))
                .is_none_or(|window| window.tree.root().is_none())
            || self.war.competition.reports.check.pending.is_some()
        {
            return;
        }
        self.report_page(1);
    }

    fn report_page(&mut self, page: u16) {
        if self.war_send(ClientMessage::ReportListRequest { page }) {
            self.war.competition.reports.check.pending = Some(self.war_pending(CheckRequest::Page(page)));
        }
    }

    pub(super) fn observe_reports(&mut self, message: &ServerMessage) {
        match message {
            ServerMessage::ReportResult { code } => {
                self.war.competition.reports.charge_wait = None;
                self.war_result("ReportResult", None, *code);
            }
            ServerMessage::Reported {
                reporter,
                charge,
                date,
            } => self.war_box(self.reported_text(reporter, charge, *date)),
            ServerMessage::ReportList {
                page,
                pages,
                rows,
                code,
            } => {
                let check = &mut self.war.competition.reports.check;
                if check
                    .pending
                    .as_ref()
                    .is_some_and(|pending| match pending.request {
                        CheckRequest::Page(requested) => *code == WkcCode::Ok && requested != *page,
                        CheckRequest::Vote(_) => true,
                    })
                    || (!check.opened && check.pending.is_none())
                {
                    return;
                }
                check.pending = None;
                if *code == WkcCode::Ok {
                    self.replace_reports(*page, *pages, rows);
                }
                self.war_result("ReportList", None, *code);
            }
            ServerMessage::ReportVoteResult { report, code } => {
                let check = &mut self.war.competition.reports.check;
                if !check
                    .pending
                    .as_ref()
                    .is_some_and(|pending| pending.request == CheckRequest::Vote(*report))
                {
                    return;
                }
                check.pending = None;
                let page = check.page;
                if *code == WkcCode::Ok {
                    self.report_page(page);
                }
                self.war_result("ReportVoteResult", None, *code);
            }
            ServerMessage::Question {
                op,
                name,
                text,
                count,
                code,
            } => {
                self.observe_question(*op, name.as_deref(), text.as_deref(), *count, *code);
            }
            _ => {}
        }
    }

    fn observe_question(
        &mut self,
        op: QuestionOp,
        name: Option<&str>,
        text: Option<&str>,
        count: Option<u16>,
        code: Option<WkcCode>,
    ) {
        match op {
            QuestionOp::Asked => {
                let text = self.war_format(ANSWER, &[("question", Value::Text(text.unwrap_or_default()))]);
                self.war.competition.reports.answer_until = self
                    .competition_box(ANSWER, text, None, MessageStyle::Ok, Some(128))
                    .then_some(self.time.now + ANSWER_SECONDS);
            }
            QuestionOp::Answered => {
                let text = match text.filter(|text| !text.is_empty()) {
                    Some(text) => self.war_format("wkc.question.answered", &[("answer", Value::Text(text))]),
                    None => self.competition_literal("wkc.question.no_answer"),
                };
                if self.competition_box(DETAIN, text, None, MessageStyle::YesNo, None) {
                    self.war.competition.reports.detain_target = name.map(str::to_owned);
                }
            }
            QuestionOp::Status => {
                self.war.competition.reports.question_wait = None;
                self.war.competition.reports.detain_target = None;
                self.close_box(DETAIN);
                match code {
                    Some(WkcCode::Ok) => {
                        let text = if let Some(name) = name {
                            self.war_format("wkc.question.detained", &[("name", Value::Text(name))])
                        } else if let Some(count) = count {
                            self.war_format("wkc.question.remaining", &[("count", Value::UInt(count.into()))])
                        } else {
                            String::new()
                        };
                        self.war_box(text);
                    }
                    Some(code) => self.war_result("Question", Some("status"), code),
                    None => {}
                }
            }
            _ => {}
        }
    }

    /// WKC-080 (Q-2533): the reported box's text, `wkc.report.reported` with `{reporter}`, `{charge}` and `{date}`
    /// (the report's date as WKC-081 writes it); without the key, the bare charge.
    fn reported_text(&self, reporter: &str, charge: &str, date: UtcTime) -> String {
        let Some(id) = self.content.profile.str(REPORTED) else {
            return charge.to_owned();
        };
        let date = self.report_date(date);
        self.war_text(
            id,
            &[
                ("reporter", Value::Text(reporter)),
                ("charge", Value::Text(charge)),
                ("date", Value::Text(&date)),
            ],
        )
    }

    /// WKC-081: a report's date, the UTC calendar date of `date` in the player's language; empty when it is not a
    /// date.
    fn report_date(&self, date: UtcTime) -> String {
        i64::try_from(date)
            .ok()
            .and_then(|date| time::OffsetDateTime::from_unix_timestamp(date).ok())
            .and_then(|date| {
                calendar_date(
                    &self.options.language,
                    date.year(),
                    date.month().into(),
                    date.day(),
                )
            })
            .unwrap_or_default()
    }

    fn replace_reports(&mut self, page: u16, pages: u16, rows: &[ReportRow]) {
        if !self.war.competition.reports.check.opened && self.competition_show(CHECK, &[]).is_none() {
            return;
        }
        let colours = if self.war.competition.reports.check.colours.is_empty() {
            (0..8)
                .map(|index| {
                    let path = self.competition_row(CHECK, "text_user{n}", index);
                    self.competition_node(CHECK, &path)
                        .and_then(|node| match &node.kind {
                            cs_formats::layout::NodeKind::Text(style) => Some(style.colour),
                            _ => None,
                        })
                        .unwrap_or(u32::MAX)
                })
                .collect()
        } else {
            std::mem::take(&mut self.war.competition.reports.check.colours)
        };
        let check = &mut self.war.competition.reports.check;
        check.opened = true;
        check.colours = colours;
        check.page = page;
        check.pages = pages.min(1000);
        check.rows = rows.iter().take(8).cloned().collect();
        check.selected = (!check.rows.is_empty()).then_some(0);
        self.render_report_check();
    }

    pub(super) fn advance_reports(&mut self, frame: &UiFrame, escape: Option<WindowId>, modal: bool) {
        let reports = &mut self.war.competition.reports;
        let expired = [
            timed_out(&mut reports.charge_wait, self.time.now),
            timed_out(&mut reports.question_wait, self.time.now),
            timed_out(&mut reports.check.pending, self.time.now),
        ];
        if reports.answer_until.is_some_and(|until| self.time.now >= until) {
            reports.answer_until = None;
            self.close_box(ANSWER);
        }
        for _ in expired.into_iter().filter(|expired| *expired) {
            self.war_no_reply();
        }
        if modal || !self.war.competition.reports.check.opened {
            return;
        }
        if self.competition_escaped(CHECK, escape) || !self.competition_visible(CHECK) {
            self.close_report_check();
            return;
        }
        if self.war.competition.reports.check.pending.is_some() {
            return;
        }
        if self.competition_click(frame, CHECK, "btn_close") {
            self.close_report_check();
            return;
        }
        let prev = self.competition_click(frame, CHECK, "btn_prev")
            || (self.competition_focused(CHECK) && key(frame, NamedKey::ArrowLeft));
        let next = self.competition_click(frame, CHECK, "btn_next")
            || (self.competition_focused(CHECK) && key(frame, NamedKey::ArrowRight));
        let check = &self.war.competition.reports.check;
        if let Some(page) = match (prev, next) {
            (true, _) if check.page > 1 => Some(check.page - 1),
            (_, true) if check.page < check.pages => Some(check.page + 1),
            _ => None,
        } {
            self.report_page(page);
            return;
        }
        let clicked = frame
            .input
            .left
            .release
            .then(|| {
                // WKC-081A (Q-2421, Q-2519): with the selected report's votes, only the names select a row.
                let patterns: &[&str] = if self.report_votes() != ReportVotes::Rows {
                    &["text_user{n}"]
                } else {
                    &["text_user{n}", "text_agree{n}", "text_opposite{n}"]
                };
                (0..check.rows.len()).find(|&index| {
                    patterns.iter().any(|pattern| {
                        self.competition_hit(frame, CHECK, &self.competition_row(CHECK, pattern, index))
                    })
                })
            })
            .flatten();
        let selected = clicked.or_else(|| {
            if !self.competition_focused(CHECK) {
                return None;
            }
            if key(frame, NamedKey::ArrowUp) {
                row_index(check.selected, check.rows.len(), -1)
            } else if key(frame, NamedKey::ArrowDown) {
                row_index(check.selected, check.rows.len(), 1)
            } else {
                None
            }
        });
        if let Some(selected) = selected {
            self.war.competition.reports.check.selected = Some(selected);
            self.render_report_check();
        }
        let check = &self.war.competition.reports.check;
        let Some(row) = check.selected.and_then(|index| check.rows.get(index)) else {
            return;
        };
        let vote = if self.competition_click(frame, CHECK, "btn_doing0") {
            if row.mine {
                Some(ReportVote::Cancel)
            } else {
                self.report_authority().then_some(ReportVote::Consent)
            }
        } else if self.competition_click(frame, CHECK, "btn_doing1") {
            if row.mine {
                self.close_report_check();
                return;
            }
            self.report_authority().then_some(ReportVote::Object)
        } else {
            None
        };
        if let Some(vote) = vote {
            let report = row.report;
            if self.war_send(ClientMessage::ReportVote { report, vote }) {
                self.war.competition.reports.check.pending =
                    Some(self.war_pending(CheckRequest::Vote(report)));
            }
        }
    }

    fn close_report_check(&mut self) {
        let check = &mut self.war.competition.reports.check;
        *check = Check {
            colours: std::mem::take(&mut check.colours),
            ..Check::default()
        };
        self.competition_hide(CHECK);
    }

    /// WKC-081A (Q-2421, Q-2519): where the votes show (`wkc.report.votes`): each row's (WKC-081), the selected
    /// report's in `text_agree0` and `text_opposite0`, or the selected report's in `text_yesno`.
    fn report_votes(&self) -> ReportVotes {
        match self.content.profile.str("wkc.report.votes") {
            Some("selected") => ReportVotes::Selected,
            Some("text") => ReportVotes::Text,
            _ => ReportVotes::Rows,
        }
    }

    /// WKC-081 (Q-2555): the texts of `text_cur_page` and `text_total_page`, `wkc.report.page_text` with `{page}` and
    /// `wkc.report.pages_text` with `{pages}`; without its key, each is the bare number.
    fn report_page_texts(&self, page: u16, pages: u16) -> [String; 2] {
        [
            ("wkc.report.page_text", "page", page),
            ("wkc.report.pages_text", "pages", pages),
        ]
        .map(|(key, name, number)| match self.content.profile.str(key) {
            Some(id) => self.war_text(id, &[(name, Value::UInt(number.into()))]),
            None => number.to_string(),
        })
    }

    fn render_report_check(&mut self) {
        let check = &self.war.competition.reports.check;
        let selected = check.selected;
        let rows = check.rows.clone();
        let colours = check.colours.clone();
        let page = check.page;
        let pages = check.pages;
        let selected_colour = self.competition_colour_value("wkc.report.selected_colour");
        let votes = self.report_votes();
        for index in 0..8 {
            let row = rows.get(index);
            for (pattern, value) in [
                ("text_user{n}", row.map(|row| row.name.clone())),
                ("text_agree{n}", row.map(|row| row.consents.to_string())),
                ("text_opposite{n}", row.map(|row| row.objections.to_string())),
            ] {
                // WKC-081A (Q-2421, Q-2519): the rows' votes are neither needed nor written.
                if votes != ReportVotes::Rows && pattern != "text_user{n}" {
                    continue;
                }
                let path = self.competition_row(CHECK, pattern, index);
                self.competition_set_text(CHECK, &path, value.unwrap_or_default());
                self.competition_hidden(CHECK, &path, row.is_none());
                if pattern == "text_user{n}" {
                    let colour = if selected == Some(index) {
                        selected_colour
                    } else {
                        colours.get(index).copied().unwrap_or(u32::MAX)
                    };
                    self.competition_colour(CHECK, &path, colour);
                }
            }
        }
        let [page_text, pages_text] = self.report_page_texts(page, pages);
        self.competition_set_text(CHECK, "text_cur_page", page_text);
        self.competition_set_text(CHECK, "text_total_page", pages_text);
        self.competition_hidden(CHECK, "text_waring", true);
        let row = selected.and_then(|index| rows.get(index));
        match votes {
            ReportVotes::Rows => {}
            ReportVotes::Selected => {
                // WKC-081A (Q-2421): `text_agree0` and `text_opposite0` show the selected report's votes.
                for (control, value) in [
                    ("text_agree0", row.map(|row| row.consents.to_string())),
                    ("text_opposite0", row.map(|row| row.objections.to_string())),
                ] {
                    self.competition_set_text(CHECK, control, value.unwrap_or_default());
                }
            }
            ReportVotes::Text => {
                // WKC-081A (Q-2519): `text_yesno` shows both, 0 and 0 with no row selected.
                let (yes, no) = row.map_or((0, 0), |row| (row.consents, row.objections));
                let text = self.war_format(
                    "wkc.report.votes_text",
                    &[("yes", Value::UInt(yes.into())), ("no", Value::UInt(no.into()))],
                );
                self.competition_set_text(CHECK, "text_yesno", text);
            }
        }
        let date = row.map(|row| self.report_date(row.date)).unwrap_or_default();
        for (control, field_key, bare) in [
            ("text_target", "target", row.map(|r| r.name.clone())),
            ("text_reporting", "reporter", row.map(|r| r.reporter.clone())),
            ("text_agreement", "agreement", row.map(|r| r.consents.to_string())),
            ("text_date", "date", row.map(|_| date.clone())),
            ("text_contents", "", row.map(|r| r.charge.clone())),
        ] {
            let text = row
                .and_then(|row| {
                    let id = field(self.content.profile.get("wkc.report.fields")?, field_key)
                        .and_then(profile_str)?;
                    Some(self.war_text(
                        id,
                        &[
                            ("name", Value::Text(&row.name)),
                            ("reporter", Value::Text(&row.reporter)),
                            ("count", Value::UInt(row.consents.into())),
                            ("date", Value::Text(&date)),
                        ],
                    ))
                })
                .or(bare)
                .unwrap_or_default();
            self.competition_set_text(CHECK, control, text);
        }
        if let Some(node) = self.competition_node_mut(CHECK, "text_contents")
            && let cs_formats::layout::NodeKind::Text(style) = &mut node.kind
        {
            style.single_line = false;
        }
        let actions = row.and_then(|row| {
            if row.mine {
                Some(["cancel", "close"])
            } else {
                self.report_authority().then_some(["consent", "object"])
            }
        });
        for (index, button) in ["btn_doing0", "btn_doing1"].into_iter().enumerate() {
            self.competition_hidden(CHECK, button, actions.is_none());
            let label = actions
                .and_then(|labels| labels.get(index).copied())
                .and_then(|label| {
                    field(self.content.profile.get("wkc.report.labels")?, label).and_then(profile_str)
                })
                .map(|id| self.war_text(id, &[]));
            for child in ["text_forward", "text_back"] {
                if let Some(node) = self.competition_node_mut(CHECK, &format!("{button}/{child}")) {
                    node.text = label.clone();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::front::{FrontRuntime, social_test::Fixture};

    // 1,700,000,000 seconds is 2023-11-14 22:13:20 UTC.
    const DATE: u64 = 1_700_000_000;

    fn front(wkc: &str) -> FrontRuntime {
        Fixture::new("", &[], |source| {
            source.insert(
                cs_profile::MANIFEST_ID,
                "name='report-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['social','hud','wkc']",
            );
            source.insert("profile/wkc.toml", wkc);
            source.insert(
                "strings/en/report.toml",
                "\"report.reported\"='{reporter} filed on {date}: {charge}'\n\
                 \"report.page\"='Page {page} of'\n\
                 \"report.pages\"='{pages} in all'\n\
                 \"report.page_book\"='Page {page} of book {book}'",
            );
        })
        .front
    }

    /// WKC-080 (Q-2533): with `wkc.report.reported` the box names the reporter, shows the charge literally and the
    /// report's date in WKC-081's form (the UTC calendar date in the player's language, here `en`).
    #[test]
    fn wkc_080_q_2533_reported_text_names_the_reporter_the_charge_and_the_date() {
        let front = front("[wkc.report]\nreported = \"report.reported\"\n");
        assert_eq!(front.report_date(DATE), "11/14/2023");
        assert_eq!(
            front.reported_text("Witness", "{a literal charge}", DATE),
            "Witness filed on 11/14/2023: {a literal charge}"
        );
    }

    /// WKC-080 (Q-2533): without `wkc.report.reported` the box shows the bare charge, as before the key.
    #[test]
    fn wkc_080_q_2533_reported_text_without_the_key_is_the_bare_charge() {
        let front = front("");
        assert_eq!(
            front.reported_text("Witness", "{a literal charge}", DATE),
            "{a literal charge}"
        );
    }

    const PAGES: &str = "[wkc.report]\npage_text = \"report.page\"\npages_text = \"report.pages\"\n";

    /// WKC-081 (Q-2555): with both keys, `text_cur_page` and `text_total_page` show their texts, each with its number.
    #[test]
    fn wkc_081_q_2555_page_texts_take_the_page_and_the_page_count() {
        let front = front(PAGES);
        assert_eq!(front.report_page_texts(1, 3), ["Page 1 of", "3 in all"]);
        assert_eq!(front.report_page_texts(2, 3), ["Page 2 of", "3 in all"]);
    }

    /// WKC-081 (Q-2555): without the keys each shows the bare number, as before them; one key alone leaves the other
    /// bare.
    #[test]
    fn wkc_081_q_2555_page_texts_without_the_keys_are_the_bare_numbers() {
        assert_eq!(front("").report_page_texts(1, 3), ["1", "3"]);
        let page_only = front("[wkc.report]\npage_text = \"report.page\"\n");
        assert_eq!(page_only.report_page_texts(2, 3), ["Page 2 of", "3"]);
    }

    /// Collects each logged event's fields while it is the default subscriber.
    struct Events(std::sync::Mutex<Vec<String>>);

    struct Fields(String);

    impl tracing::field::Visit for Fields {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            self.0.push_str(&format!("{}={value:?} ", field.name()));
        }
    }

    impl tracing::Subscriber for Events {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            let mut fields = Fields(String::new());
            event.record(&mut fields);
            if let Ok(mut events) = self.0.lock() {
                events.push(fields.0);
            }
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    /// WKC-081 (Q-2555) with STR-013: a placeholder other than `{page}` is the content's problem: it shows as its own
    /// text and is logged, and `{page}` is still filled.
    #[test]
    fn wkc_081_q_2555_an_unknown_placeholder_in_a_page_text_is_a_content_problem() {
        let front = front("[wkc.report]\npage_text = \"report.page_book\"\n");
        let events = std::sync::Arc::new(Events(std::sync::Mutex::new(Vec::new())));
        let texts = tracing::subscriber::with_default(std::sync::Arc::clone(&events), || {
            front.report_page_texts(2, 3)
        });
        assert_eq!(texts, ["Page 2 of book {book}", "3"]);
        let events = events.0.lock().unwrap().clone();
        assert_eq!(
            events
                .iter()
                .filter(|event| event.contains("argument=\"book\"") && event.contains("missing=true"))
                .count(),
            1,
            "{events:#?}"
        );
        assert!(
            !events.iter().any(|event| event.contains("argument=\"page\"")),
            "{events:#?}"
        );
    }
}
