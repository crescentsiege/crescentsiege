use std::collections::{BTreeMap, BTreeSet};

use cs_formats::strings::{
    format::{Formatter, Value, calendar_date},
    player::fold_case,
};
use cs_profile::engine::{hud::WindowRole, items_ui::Options};
use cs_ui::{
    UiEvent, UiFrame,
    controls::{ControlState, list::Row},
    placement::contains,
};

use super::{FrontRuntime, int};
use crate::{
    front::item_runtime::data,
    items::{
        core::{CountPrompt, Source, pos},
        inventory,
    },
    session::{
        m11::ClientMessage,
        messages::ItemInst,
        messages::ServerMessage,
        social::{LetterHead, LetterKind, MailAttachment, SocialAction, SocialCode},
    },
};

const MAIL: &str = "mail";
const READ: &str = "mail_read";
const ALARM: &str = "mail_alarm";
const ADDRESS: &str = "mail_address";
const RECEIVE: &str = "group_receive_item";
const DELETE: &str = "group_remove_item";
const SEND: &str = "group_mailsend";
const ITEM: &str = "group_mailsend/area_item";
const TO: &str = "group_mailsend/edit_receivername";
const SUBJECT: &str = "group_mailsend/edit_subject";
const BODY: &str = "group_mailsend/edit_text";

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Received,
    Delete,
    Send,
}

#[derive(Default)]
pub(super) struct Letters {
    pub(super) count: Option<(usize, u16)>,
    unread: u16,
    alarm_shown: bool,
    list_at: Option<f64>,
    letters: Vec<LetterHead>,
    tab: Tab,
    page: usize,
    checks: BTreeSet<u64>,
    rows: Vec<u64>,
    clan_members: Vec<String>,
    reader: Option<Reader>,
    reading: Option<(u64, bool)>,
    taking: Option<u64>,
    money: u64,
    attachment: Option<(MailAttachment, ItemInst)>,
    was_open: bool,
    notified: bool,
    icon_dismissed: bool,
    drop_handled: bool,
}

struct Reader {
    id: u64,
    text: String,
    item: Option<ItemInst>,
    history: bool,
}

impl FrontRuntime {
    pub(super) fn observe_letters(&mut self, message: &ServerMessage) {
        match message {
            ServerMessage::MailNotify {
                unread,
                letters,
                capacity,
                arrived,
            } => {
                let mail = &mut self.social.letters;
                let first = !mail.notified;
                mail.notified = true;
                mail.count = Some((usize::from(*letters), *capacity));
                mail.unread = *unread;
                mail.icon_dismissed = false;
                let alarm = *arrived
                    || first
                        && *unread != 0
                        && self.content.profile.bool("mail.alarm_on_entry").unwrap_or(true);
                if alarm && !mail.alarm_shown {
                    mail.alarm_shown = true;
                    let name =
                        self.social_format("mail.alarm_name", &[("name", Value::Text(self.social_name()))]);
                    self.mail_alarm("mail.alarm_text", name);
                    self.social_sound("mail.alarm_sound", false);
                    self.enqueue_helper_event("mail", None);
                }
            }
            ServerMessage::MailList { letters, capacity } => {
                let mail = &mut self.social.letters;
                mail.letters.clone_from(letters);
                mail.count = Some((letters.len(), *capacity));
                let system_first = self.content.profile.str("mail.order") == Some("system_first");
                mail.letters.sort_by_key(|letter| {
                    (
                        system_first && !matches!(letter.kind, LetterKind::System | LetterKind::Notice),
                        std::cmp::Reverse(letter.sent),
                        letter.id,
                    )
                });
                mail.checks.clear();
                if mail
                    .reader
                    .as_ref()
                    .is_some_and(|read| !letters.iter().any(|letter| letter.id == read.id))
                {
                    self.close_mail_reader();
                }
            }
            ServerMessage::MailBody { id, text, item } => {
                let Some((expected, history)) = self.social.letters.reading else {
                    return;
                };
                if expected != *id || !self.social_showing(MAIL) {
                    return;
                }
                self.social.letters.reading = None;
                self.social.letters.reader = Some(Reader {
                    id: *id,
                    text: text.clone(),
                    item: item.clone(),
                    history,
                });
                if let Some(letter) = self
                    .social
                    .letters
                    .letters
                    .iter_mut()
                    .find(|letter| letter.id == *id)
                {
                    letter.read = true;
                }
                if let Some(reader) = self.social_show(READ)
                    && let Some(window) = self.social_window(MAIL).and_then(|id| self.ui.windows.window(id))
                {
                    let [_, top, right, _] = window.rect();
                    self.social_place(reader, [right, top]);
                }
                if let Some(node) = self.social_node_mut(READ, "str_mailtext") {
                    if let ControlState::Text(state) = &mut node.control {
                        state.first_line = 0;
                    }
                    if let cs_formats::layout::NodeKind::Text(text) = &mut node.kind {
                        text.single_line = false;
                        text.line_spacing = 3;
                    }
                }
            }
            ServerMessage::ClanMembers { members, .. } => {
                self.social.letters.clan_members = members.iter().map(|member| member.name.clone()).collect();
                if self.social_showing(ADDRESS) {
                    self.render_mail_address();
                }
            }
            ServerMessage::SocialResult {
                action: SocialAction::MailSend,
                code,
                ..
            } => match code {
                SocialCode::Ok => {
                    self.clear_mail_draft();
                    self.mail_alarm("mail.sent_text", String::new());
                }
                SocialCode::MailboxFull => self.mail_alarm("mail.full_text", String::new()),
                _ => {}
            },
            ServerMessage::SocialResult {
                action: SocialAction::MailRead,
                ..
            } => self.social.letters.reading = None,
            ServerMessage::SocialResult {
                action: SocialAction::MailTake,
                code,
                ids,
                ..
            } => {
                if let Some(id) = self.social.letters.taking.take()
                    && *code == SocialCode::Ok
                {
                    if let Some(letter) = self
                        .social
                        .letters
                        .letters
                        .iter_mut()
                        .find(|letter| letter.id == id)
                    {
                        letter.money = 0;
                        letter.item = None;
                    }
                    self.remove_mail(ids);
                    if self
                        .social
                        .letters
                        .reader
                        .as_ref()
                        .is_some_and(|read| read.id == id)
                    {
                        self.close_mail_reader();
                    }
                }
            }
            ServerMessage::SocialResult {
                action: SocialAction::MailDelete,
                code: SocialCode::Ok,
                ids,
                ..
            } => self.remove_mail(ids),
            _ => return,
        }
        self.render_mail();
    }

    fn remove_mail(&mut self, ids: &[u64]) {
        let mail = &mut self.social.letters;
        mail.letters.retain(|letter| !ids.contains(&letter.id));
        mail.checks.retain(|id| !ids.contains(id));
        if let Some((_, max)) = mail.count {
            mail.count = Some((mail.letters.len(), max));
        }
        if mail.reader.as_ref().is_some_and(|read| ids.contains(&read.id)) {
            self.close_mail_reader();
        }
    }

    pub(in crate::front) fn toggle_social_mail(&mut self, toggle: bool) {
        if self.social_blocked_by("mail.blocked_by") {
            self.note_window_refusal(MAIL, "mail.blocked_by");
            return;
        }
        if self.social_showing(MAIL) {
            if toggle {
                self.close_mail();
            }
            return;
        }
        if self.social_show(MAIL).is_none() {
            return;
        }
        self.social_hide("status");
        self.social.letters.was_open = true;
        self.social.letters.page = 0;
        self.mail_tab(Tab::Received);
        let now = self.time.now;
        let gate = self
            .content
            .profile
            .float("social.gates.mail_list")
            .unwrap_or(2.0);
        if self.social.letters.list_at.is_none_or(|at| now - at >= gate)
            && self.social_send(ClientMessage::MailListRequest {})
        {
            self.social.letters.list_at = Some(now);
        }
        self.render_mail();
    }

    fn close_mail(&mut self) {
        self.social_hide(MAIL);
        self.close_mail_reader();
        self.social_hide(ADDRESS);
        self.social.letters.attachment = None;
        self.social.letters.checks.clear();
        self.social.letters.was_open = false;
    }

    fn close_mail_reader(&mut self) {
        let showing = self.social_showing(READ);
        self.social_hide(READ);
        if showing
            && self.social_showing(MAIL)
            && let Some(mail) = self.social_window(MAIL)
        {
            self.ui.windows.focus(mail);
        }
        self.social.letters.reader = None;
        self.social.letters.reading = None;
    }

    fn clear_mail_draft(&mut self) {
        for field in [TO, SUBJECT, BODY] {
            self.social_set(MAIL, field, String::new());
        }
        self.social.letters.money = 0;
        self.social.letters.attachment = None;
    }

    fn mail_tab(&mut self, tab: Tab) {
        self.social.letters.tab = tab;
        self.close_mail_reader();
        self.social_hide(ADDRESS);
        for (group, kind) in [(RECEIVE, Tab::Received), (DELETE, Tab::Delete), (SEND, Tab::Send)] {
            self.social_hidden(MAIL, group, tab != kind);
        }
        if tab == Tab::Send {
            self.social_entry_rules(MAIL, TO, 32, false, false);
            self.social_entry_rules(
                MAIL,
                SUBJECT,
                int(&self.content.profile, "mail.subject_max", 32usize),
                false,
                false,
            );
            self.social_entry_rules(
                MAIL,
                BODY,
                int(&self.content.profile, "mail.text_max", 512usize),
                false,
                true,
            );
            self.social_focus(MAIL, TO);
        }
    }

    fn mail_alarm(&mut self, id: &str, name: String) {
        let above = self
            .ui
            .windows
            .scale()
            .pixels(int(&self.content.profile, "mail.alarm_above", 160i32));
        if self.social_centre(ALARM, above).is_some() {
            let text = self.social_format(id, &[]);
            self.social_set(ALARM, "str_text", text);
            self.social_set(ALARM, "str_username", name);
        }
    }

    fn mail_icon(&self) -> Option<(cs_ui::windows::WindowId, cs_ui::NodeId)> {
        let hud = self.hud.as_ref()?;
        let bar = hud.windows.id(WindowRole::HpBar)?;
        let tree = &self.ui.windows.window(bar)?.tree;
        let node = crate::hud::windows::Lookup::new(&self.content.profile, WindowRole::HpBar, tree, None)
            .find(tree, "img_mail_on")?;
        Some((bar, node))
    }

    pub(super) fn letters_input(&mut self, frame: &UiFrame) {
        if self.social_clicked(frame, ALARM, "btn_ok") {
            self.social_hide(ALARM);
        }
        if let Some((bar, node)) = self.mail_icon()
            && frame.input.left.release
            && frame.input.cursor.is_some_and(|point| {
                crate::items::core::window_at(&self.ui.windows, point, |_| true) == Some(bar)
                    && self.ui.windows.window(bar).is_some_and(|window| {
                        window.accepts_input()
                            && window.tree.is_visible(node)
                            && window.tree.node(node).is_some_and(|node| node.hit_test(point))
                    })
            })
            && !self.social_blocked_by("mail.blocked_by")
        {
            self.toggle_social_mail(true);
            self.social.letters.icon_dismissed = true;
        }
        if !self.social_showing(MAIL) {
            if self.social.letters.was_open {
                if self.social_blocked_by("mail.blocked_by") {
                    self.social_show(MAIL);
                } else {
                    self.close_mail();
                }
            }
            self.render_mail();
            return;
        }
        let (group, close, tabs) = match self.social.letters.tab {
            Tab::Received => (
                RECEIVE,
                "btn_close",
                [("btn_remove_item", Tab::Delete), ("btn_mailsend", Tab::Send)],
            ),
            Tab::Delete => (
                DELETE,
                "btn_remove_close",
                [("btn_receive_item", Tab::Received), ("btn_mailsend", Tab::Send)],
            ),
            Tab::Send => (
                SEND,
                "btn_close",
                [
                    ("btn_receive_item", Tab::Received),
                    ("btn_remove_item", Tab::Delete),
                ],
            ),
        };
        if self.social_clicked(frame, MAIL, &format!("{group}/{close}")) {
            if !self.social_blocked_by("mail.blocked_by") {
                self.close_mail();
            }
            return;
        }
        for (button, tab) in tabs {
            if self.social_clicked(frame, MAIL, &format!("{group}/{button}")) {
                self.mail_tab(tab);
                self.render_mail();
                return;
            }
        }
        match self.social.letters.tab {
            Tab::Send => self.mail_send_input(frame),
            Tab::Received => self.mail_list_input(frame, false),
            Tab::Delete => self.mail_list_input(frame, true),
        }
        self.mail_reader_input(frame);
        self.render_mail();
    }

    fn mail_list_input(&mut self, frame: &UiFrame, history: bool) {
        let (group, prefix) = if history {
            (DELETE, "btn_remove_")
        } else {
            (RECEIVE, "btn_")
        };
        let clicked = |this: &Self, key| this.social_clicked(frame, MAIL, &format!("{group}/{prefix}{key}"));
        if !self.social.letters.rows.is_empty() {
            let pages = self.mail_page_groups(history).len();
            let max = if pages == 0 {
                0
            } else {
                self.social
                    .letters
                    .letters
                    .len()
                    .div_ceil(pages)
                    .saturating_sub(1)
            };
            if clicked(self, "pre") {
                self.social.letters.page = self.social.letters.page.saturating_sub(1);
            }
            if clicked(self, "next") {
                self.social.letters.page = (self.social.letters.page + 1).min(max);
            }
        }
        if history && clicked(self, "check_all") {
            let checked = self
                .social
                .letters
                .rows
                .iter()
                .all(|id| self.social.letters.checks.contains(id));
            for &id in &self.social.letters.rows {
                if checked {
                    self.social.letters.checks.remove(&id);
                } else {
                    self.social.letters.checks.insert(id);
                }
            }
        }
        if history && clicked(self, "delete") {
            let ids = self
                .social
                .letters
                .rows
                .iter()
                .copied()
                .filter(|id| self.social.letters.checks.contains(id))
                .take(100)
                .collect::<Vec<_>>();
            if !ids.is_empty() {
                self.social_send(ClientMessage::MailDelete { ids });
            }
        }
        let rows = self.social.letters.rows.clone();
        for (path, &id) in self.mail_page_groups(history).iter().zip(&rows) {
            if history
                && self.social_clicked(frame, MAIL, &format!("{path}/btn_check"))
                && !self.social.letters.checks.remove(&id)
            {
                self.social.letters.checks.insert(id);
            }
            let area = if history { "area_remove_mail" } else { "area_mail" };
            if self.mail_area(frame, MAIL, &format!("{path}/{area}"), false)
                && self.social_send(ClientMessage::MailRead { id })
            {
                self.social.letters.reading = Some((id, history));
            }
        }
    }

    fn mail_reader_input(&mut self, frame: &UiFrame) {
        if !self.social_showing(READ) {
            self.social.letters.reader = None;
            return;
        }
        if self.social_clicked(frame, READ, "btn_close") {
            self.close_mail_reader();
            return;
        }
        self.social_scroll_text(READ, "str_mailtext", "scroll", frame);
        let Some(read) = &self.social.letters.reader else {
            return;
        };
        let Some(letter) = self
            .social
            .letters
            .letters
            .iter()
            .find(|letter| letter.id == read.id)
        else {
            return;
        };
        let id = read.id;
        let receivable = !read.history && (letter.money != 0 || read.item.is_some());
        if receivable
            && self.social.letters.taking.is_none()
            && (self.social_clicked(frame, READ, "btn_receive_item")
                || read.item.is_some() && self.mail_area(frame, READ, "area_mailitem", true))
            && self.social_send(ClientMessage::MailTake { id })
        {
            self.social.letters.taking = Some(id);
        }
        if self.social_clicked(frame, READ, "btn_remove") {
            self.social_send(ClientMessage::MailDelete { ids: vec![id] });
        }
        if self.social_clicked(frame, READ, "btn_remail")
            && let Some(letter) = self.social.letters.letters.iter().find(|letter| letter.id == id)
            && !letter.from.is_empty()
        {
            let from = letter.from.clone();
            let subject =
                self.social_format("mail.reply_subject", &[("subject", Value::Text(&letter.subject))]);
            self.mail_tab(Tab::Send);
            self.social_set(MAIL, TO, from);
            self.social_set(MAIL, SUBJECT, subject);
        }
    }

    fn mail_send_input(&mut self, frame: &UiFrame) {
        self.social_tab_input(MAIL, &[TO, SUBJECT, BODY], frame);
        self.mail_money_answer(frame);
        if self.mail_area(frame, MAIL, "group_mailsend/area_sendmoney", false) {
            self.open_mail_money();
        }
        if self.mail_area(frame, MAIL, ITEM, false) && !self.letters_attachment_drop(frame) {
            self.inventory_toggle(true);
        }
        if self.social_clicked(frame, MAIL, "group_mailsend/btn_address_list") {
            if self.social_showing(ADDRESS) {
                self.social_hide(ADDRESS);
            } else if let Some(id) = self.social_show(ADDRESS) {
                self.render_mail_address();
                if let Some([l, _, _, b]) = self.social_rect(MAIL, TO) {
                    self.social_place(id, [l, b]);
                }
            }
        }
        if let Some(list) = self.social_control(ADDRESS, "list_address")
            && let Some(index) = frame.events.iter().find_map(|event| match event {
                UiEvent::RowDoubleClick { node, row } if *node == list => Some(*row),
                _ => None,
            })
            && let Some(node) = self.social_node_mut(ADDRESS, "list_address")
            && let ControlState::List(list) = &node.control
            && let Some(name) = list.rows().get(index).map(|row| row.text.clone())
        {
            self.social_set(MAIL, TO, name);
            self.social_hide(ADDRESS);
            self.social_focus(MAIL, TO);
        }
        if self.social_clicked(frame, MAIL, "group_mailsend/btn_mailsend") {
            self.send_social_mail();
        }
    }

    fn send_social_mail(&mut self) {
        let to = self.social_entry(MAIL, TO).trim_end().to_owned();
        let subject = self.social_entry(MAIL, SUBJECT);
        let text = self.social_entry(MAIL, BODY);
        if to.is_empty() || subject.is_empty() {
            return;
        }
        let mail = &self.social.letters;
        let money = mail.money;
        let item = mail.attachment.as_ref().map(|(item, _)| item.clone());
        let postage = self.mail_postage();
        let failure = if fold_case(&to) == fold_case(self.social_name()) {
            Some("self")
        } else if to.len() > 32
            || subject.len() > int(&self.content.profile, "mail.subject_max", 32usize)
            || text.len() > int(&self.content.profile, "mail.text_max", 512usize)
        {
            Some("too_long")
        } else if money.saturating_add(postage) > self.social_carried_money() {
            Some("not_enough_money")
        } else if money > int(&self.content.profile, "mail.money_max", 100_000_000u64) {
            Some("amount_too_high")
        } else {
            None
        };
        if let Some(code) = failure {
            self.show_social_result("mail_send", code, Some(&to), Some(money), None);
            return;
        }
        if !self.validate_mail_attachment() {
            return;
        }
        self.social_send(ClientMessage::MailSend {
            to,
            subject,
            text,
            money,
            item,
            postage,
        });
    }

    fn social_carried_money(&self) -> u64 {
        self.hud.as_ref().map_or(0, |hud| hud.items.core.copy.money)
    }

    fn mail_postage(&self) -> u64 {
        let mail = &self.social.letters;
        if let Some(postage) = self.scripted_mail_postage(mail.money, mail.attachment.is_some()) {
            return postage;
        }
        let postage = |key| int(&self.content.profile, key, 0u64);
        let mut amount = postage("mail.postage.letter");
        if mail.money > 0 {
            amount = amount.max(postage("mail.postage.money"));
        }
        if mail.attachment.is_some() {
            amount = amount.max(postage("mail.postage.item"));
        }
        amount
    }

    fn scripted_mail_postage(&self, money: u64, has_item: bool) -> Option<u64> {
        let hud = self.hud.as_ref()?;
        let player = self.player.as_ref()?;
        let options = Options::from_profile(&self.content.profile);
        let data = data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let context = crate::skills::window::rules::Context::new(
            &data,
            &hud.items.core.copy,
            player,
            self.world_entities()?.own_entity(),
            self.content.rules.as_deref(),
            self.input.world.gm_level,
            None,
        );
        context.mail_postage(&hud.skill_window, money, has_item)
    }

    fn render_mail_address(&mut self) {
        let mut names = BTreeMap::new();
        let own = fold_case(self.social_name());
        for name in self
            .social
            .letters
            .clan_members
            .iter()
            .map(String::as_str)
            .chain(self.social.friends.names())
        {
            let key = fold_case(name);
            if key != own {
                names.insert(key.into_owned(), Row::new(name));
            }
        }
        if let Some(node) = self.social_node_mut(ADDRESS, "list_address")
            && let ControlState::List(list) = &mut node.control
        {
            list.set_rows(names.into_values().collect());
            list.set_selected(None);
            list.set_first_row(0);
        }
    }

    fn mail_page_groups(&self, history: bool) -> Vec<String> {
        let (group, prefix) = if history {
            (DELETE, "group_remove_mail")
        } else {
            (RECEIVE, "group_mail")
        };
        (0..16)
            .map(|index| format!("{group}/{prefix}{index:02}"))
            .filter(|path| self.social_control(MAIL, path).is_some())
            .take(int(&self.content.profile, "mail.page_size", 16usize))
            .collect()
    }

    pub(in crate::front) fn sync_mail_indicator(&mut self) {
        let icon_on = self.social.letters.unread > 0 && !self.social.letters.icon_dismissed;
        if let Some((id, node)) = self.mail_icon()
            && let Some(window) = self.ui.windows.window_mut(id)
        {
            window.tree.set_hidden(node, !icon_on);
        }
    }

    fn render_mail(&mut self) {
        self.sync_mail_indicator();
        if !self.social_showing(MAIL) {
            return;
        }
        let count = self
            .social
            .letters
            .count
            .map_or_else(String::new, |(count, max)| {
                self.social_format(
                    "mail.count_text",
                    &[
                        ("count", Value::UInt(count as u64)),
                        ("max", Value::UInt(max.into())),
                    ],
                )
            });
        self.social_set(MAIL, "group_receive_item/str_mailcount", count);
        let history = self.social.letters.tab == Tab::Delete;
        if self.social.letters.tab == Tab::Send {
            self.render_mail_draft();
        } else {
            self.render_mail_page(history);
        }
        self.render_mail_reader();
    }

    fn render_mail_page(&mut self, history: bool) {
        let paths = self.mail_page_groups(history);
        let pages = if paths.is_empty() {
            0
        } else {
            self.social.letters.letters.len().div_ceil(paths.len())
        };
        let page = self.social.letters.page.min(pages.saturating_sub(1));
        self.social.letters.page = page;
        let text = if pages > 0 {
            self.social_format(
                "mail.page_text",
                &[
                    ("page", Value::UInt((page + 1) as u64)),
                    ("pages", Value::UInt(pages as u64)),
                ],
            )
        } else {
            String::new()
        };
        let (group, prefix, page_control) = if history {
            (DELETE, "group_remove_mail", "str_remove_page")
        } else {
            (RECEIVE, "group_mail", "str_page")
        };
        self.social_set(MAIL, &format!("{group}/{page_control}"), text);
        let letters = self
            .social
            .letters
            .letters
            .iter()
            .skip(page * paths.len())
            .take(paths.len())
            .cloned()
            .collect::<Vec<_>>();
        self.social.letters.rows = letters.iter().map(|letter| letter.id).collect();
        for index in 0..16 {
            let path = format!("{group}/{prefix}{index:02}");
            if paths.iter().take(letters.len()).any(|used| *used == path) {
                continue;
            }
            self.social_hidden(MAIL, &path, true);
            let roles: &[_] = if history {
                &[
                    "str_remove_subject",
                    "str_remove_sender",
                    "str_remove_date",
                    "str_eliminateday",
                ]
            } else {
                &[
                    "str_subject",
                    "str_sendretext",
                    "str_date",
                    "str_eliminateday",
                    "str_count",
                ]
            };
            for role in roles {
                self.social_set(MAIL, &format!("{path}/{role}"), String::new());
            }
            if let Some(node) = self.social_node_mut(MAIL, &format!("{path}/btn_check"))
                && let ControlState::Button(button) = &mut node.control
            {
                button.set_checked(false);
            }
        }
        for (path, letter) in paths.iter().zip(&letters) {
            self.social_hidden(MAIL, path, false);
            let (subject, sender, date) = if history {
                ("str_remove_subject", "str_remove_sender", "str_remove_date")
            } else {
                ("str_subject", "str_sendretext", "str_date")
            };
            let days = self.mail_days(letter);
            for (field, value) in [
                (subject, self.mail_subject(letter)),
                (sender, self.mail_sender(letter)),
                (date, self.mail_date(letter.sent, history)),
                ("str_eliminateday", days.clone()),
            ] {
                self.social_set(MAIL, &format!("{path}/{field}"), value);
            }
            self.social_hidden(MAIL, &format!("{path}/str_eliminateday"), days.is_empty());
            if history {
                let checked = self.social.letters.checks.contains(&letter.id);
                if let Some(node) = self.social_node_mut(MAIL, &format!("{path}/btn_check"))
                    && let ControlState::Button(button) = &mut node.control
                {
                    button.set_checked(checked);
                }
            } else {
                let count = letter
                    .item
                    .as_ref()
                    .filter(|item| item.count > 1)
                    .map_or_else(String::new, |item| item.count.to_string());
                self.social_set(MAIL, &format!("{path}/str_count"), count);
            }
        }
    }

    fn render_mail_reader(&mut self) {
        let Some(read) = &self.social.letters.reader else {
            return;
        };
        let Some(letter) = self
            .social
            .letters
            .letters
            .iter()
            .find(|letter| letter.id == read.id)
        else {
            return;
        };
        let can_take = !read.history && (read.item.is_some() || letter.money > 0);
        let item = read.item.clone();
        let fields = [
            ("str_mailsubject", self.mail_subject(letter)),
            ("str_sendername", self.mail_sender(letter)),
            ("str_mailtext", read.text.replace('|', "\n")),
            ("str_mailmoney", self.mail_money(letter.money)),
            (
                "str_itemcount",
                item.as_ref()
                    .map_or_else(String::new, |item| item.count.to_string()),
            ),
        ];
        for (path, text) in fields {
            self.social_set(READ, path, text);
        }
        self.social_hidden(READ, "btn_receive_item", !can_take);
    }

    fn render_mail_draft(&mut self) {
        let money = self.social.letters.money;
        let item = self
            .social
            .letters
            .attachment
            .as_ref()
            .map(|(_, item)| item.clone());
        let fields = [
            (
                "group_mailsend/str_mymoney",
                self.mail_money(self.social_carried_money()),
            ),
            ("group_mailsend/str_sendmoney", self.mail_money(money)),
            ("group_mailsend/str_mailmoney", {
                let postage = self.mail_postage();
                let text = self.mail_money(postage);
                let amount = Value::Shown {
                    text: &text,
                    number: postage,
                };
                self.social_format("mail.postage_text", &[("amount", amount)])
            }),
            (
                "group_mailsend/str_count",
                item.as_ref()
                    .filter(|item| item.count > 1)
                    .map_or_else(String::new, |item| item.count.to_string()),
            ),
        ];
        for (path, text) in fields {
            self.social_set(MAIL, path, text);
        }
    }

    fn mail_subject(&self, letter: &LetterHead) -> String {
        match letter.kind {
            LetterKind::Notice => self.social_format(
                "mail.notice_subject",
                &[("subject", Value::Text(&letter.subject))],
            ),
            LetterKind::System if letter.subject.is_empty() => letter
                .item
                .as_ref()
                .map_or_else(String::new, |item| self.mail_item_name(item.item)),
            _ => letter.subject.clone(),
        }
    }

    fn mail_sender(&self, letter: &LetterHead) -> String {
        if letter.kind == LetterKind::System || letter.from.is_empty() {
            return String::new();
        }
        self.social_format("mail.sender_text", &[("name", Value::Text(&letter.from))])
    }

    fn mail_date(&self, sent: u64, history: bool) -> String {
        let Some(date) = i64::try_from(sent)
            .ok()
            .and_then(|sent| time::OffsetDateTime::from_unix_timestamp(sent).ok())
        else {
            return String::new();
        };
        let (year, month, day) = (date.year(), u8::from(date.month()), date.day());
        let date = calendar_date(&self.options.language, year, month, day).unwrap_or_default();
        let id = if history {
            "mail.history_date_text"
        } else {
            "mail.date_text"
        };
        // Numbers for typed slots such as `{month:int:02}`, with zero-padded text for untyped slots (STR-010,
        // Q-1570). `sent` is unsigned, so the year is never before 1970.
        let year = u64::try_from(year).unwrap_or_default();
        let fields = [(year, 4), (year % 100, 2), (month.into(), 2), (day.into(), 2)]
            .map(|(number, width)| (format!("{number:0width$}"), number));
        let [year, yy, month, day] = fields.each_ref().map(|(text, number)| Value::Shown {
            text,
            number: *number,
        });
        self.social_format(
            id,
            &[
                ("date", Value::Text(&date)),
                ("year", year),
                ("yy", yy),
                ("month", month),
                ("day", day),
            ],
        )
    }

    fn mail_days(&self, letter: &LetterHead) -> String {
        let kind = match letter.kind {
            LetterKind::Player => "player",
            LetterKind::System => "system",
            LetterKind::Notice => "notice",
            LetterKind::Returned => "returned",
        };
        if self
            .content
            .profile
            .list("mail.hide_days_for")
            .unwrap_or_default()
            .iter()
            .filter_map(crate::m10::profile_str)
            .any(|row| row == kind)
        {
            return String::new();
        }
        let days = letter.expires.saturating_sub(self.social_utc()).div_ceil(86400);
        self.social_format("mail.days_text", &[("days", Value::UInt(days))])
    }

    fn mail_money(&self, money: u64) -> String {
        let options = Options::from_profile(&self.content.profile);
        self.hud.as_ref().map_or_else(
            || {
                let template = cs_profile::engine::items_ui::money_template(
                    &self.content.profile,
                    &self.content.strings,
                    &self.options.language,
                );
                Formatter::new(&self.options.language).format(&template.text, |name| {
                    (name == "money").then_some(Value::UInt(money))
                })
            },
            |hud| {
                data(
                    &self.content,
                    &self.options.language,
                    &hud.items.player,
                    &hud.items.rows,
                    &options,
                )
                .money(money)
            },
        )
    }

    pub(crate) fn mail_hover_item(
        &self,
        point: cs_ui::input::CursorPosition,
    ) -> Option<(cs_ui::windows::WindowId, ItemInst)> {
        let (window, path, item) = match crate::items::core::window_at(&self.ui.windows, point, |_| true) {
            id if id.is_some() && id == self.social_window(READ) => (
                READ,
                "area_mailitem",
                self.social.letters.reader.as_ref()?.item.as_ref()?,
            ),
            id if id.is_some() && id == self.social_window(MAIL) && self.social.letters.tab == Tab::Send => {
                (MAIL, ITEM, &self.social.letters.attachment.as_ref()?.1)
            }
            _ => return None,
        };
        contains(self.social_rect(window, path)?, point)
            .then_some((self.social_window(window)?, item.clone()))
    }

    pub(in crate::front) fn mail_icon_overlay(
        &self,
        overlay: &mut Vec<(cs_ui::NodeId, cs_ui::draw::UiQuad)>,
    ) {
        use crate::session::messages::ItemInst;
        use cs_ui::draw::{UiDrawList, UiQuad, UiTexture};

        if !self.social_showing(MAIL) {
            return;
        }
        let Some(hud) = &self.hud else { return };
        let options = Options::from_profile(&self.content.profile);
        let data = data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let mut draw = |window: &str, path: &str, item: Option<&ItemInst>, fallback: Option<&str>| {
            let Some((node, rect)) = self
                .social_control(window, path)
                .zip(self.social_rect(window, path))
            else {
                return;
            };
            if let Some(item) = item {
                let mut list = UiDrawList::default();
                data.draw_icon(&mut list, item, window, rect.map(|n| n as f32), false);
                overlay.extend(list.quads.into_iter().map(|quad| (node, quad)));
            } else if let Some(asset) = fallback.filter(|id| !id.is_empty()) {
                overlay.push((
                    node,
                    UiQuad {
                        texture: UiTexture::MappedAsset {
                            id: asset.to_owned(),
                            angle: 0.0,
                        },
                        rect: rect.map(|n| n as f32),
                        uv: [0.0, 0.0, 1.0, 1.0],
                        colour: u32::MAX,
                        filter: self.ui.windows.scale().filter(),
                    },
                ));
            }
        };
        let mail = &self.social.letters;
        if mail.tab == Tab::Send {
            draw(MAIL, ITEM, mail.attachment.as_ref().map(|(_, item)| item), None);
        } else {
            let history = mail.tab == Tab::Delete;
            for (path, id) in self.mail_page_groups(history).iter().zip(&mail.rows) {
                let Some(letter) = mail.letters.iter().find(|letter| letter.id == *id) else {
                    continue;
                };
                let item = letter.item.as_ref().map(|item| ItemInst {
                    item: item.item,
                    count: item.count,
                    serial: 0,
                    durability: 0,
                    state: 0,
                    expires: None,
                    props: Vec::new(),
                });
                let icon = if letter.money != 0 {
                    "mail.icon_money"
                } else {
                    "mail.icon_letter"
                };
                let area = if history { "area_remove_item" } else { "area_item" };
                draw(
                    MAIL,
                    &format!("{path}/{area}"),
                    item.as_ref(),
                    self.content.profile.str(icon),
                );
            }
        }
        if self.social_showing(READ)
            && let Some(reader) = &mail.reader
        {
            draw(READ, "area_mailitem", reader.item.as_ref(), None);
        }
    }

    fn mail_item_name(&self, item: u32) -> String {
        let Some(hud) = &self.hud else {
            return String::new();
        };
        let options = Options::from_profile(&self.content.profile);
        data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        )
        .item(item)
        .and_then(|item| item.get("name"))
        .and_then(|value| match value {
            cs_world::items::ItemValue::Text(id) => {
                Some(self.content.format(&self.options.language, id, &[]))
            }
            _ => None,
        })
        .unwrap_or_default()
    }

    fn mail_area(&self, frame: &UiFrame, name: &str, path: &str, double: bool) -> bool {
        let pressed = if double {
            frame.input.left.double
        } else {
            frame.input.left.release
        };
        pressed
            && frame.input.cursor.is_some_and(|point| {
                let Some(window) = self.social_window(name) else {
                    return false;
                };
                crate::items::core::window_at(&self.ui.windows, point, |_| true) == Some(window)
                    && self
                        .social_rect(name, path)
                        .is_some_and(|rect| contains(rect, point))
                    && self.social_control(name, path).is_some_and(|id| {
                        self.ui
                            .windows
                            .window(window)
                            .is_some_and(|window| window.tree.is_visible(id))
                    })
            })
    }

    fn open_mail_money(&mut self) {
        let Some(owner) = self.social_window(MAIL) else {
            return;
        };
        let Some(hud) = &mut self.hud else { return };
        if hud.items.core.count.is_some() {
            return;
        }
        let options = Options::from_profile(&self.content.profile);
        let data = data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        hud.items.core.open_count(
            &mut self.ui.windows,
            &hud.item_windows,
            &data,
            CountPrompt {
                owner,
                available: u64::MAX,
                start: Some(self.social.letters.money),
                money: true,
                icon: None,
                above: None,
            },
        );
    }

    fn mail_money_answer(&mut self, frame: &UiFrame) {
        let Some(owner) = self.social_window(MAIL) else {
            return;
        };
        let Some(hud) = &mut self.hud else { return };
        let Some(count) = hud.items.core.count.as_ref().filter(|count| count.owner == owner) else {
            return;
        };
        let ok = hud
            .item_windows
            .control(&self.ui.windows, "count_dialog", "btn_ok");
        let submit = frame.events.contains(&UiEvent::Submit { node: count.entry })
            || ok.is_some_and(|node| frame.events.contains(&UiEvent::Click { node }));
        let amount = if submit
            && self
                .ui
                .windows
                .window(count.window)
                .and_then(|window| window.tree.node(count.entry))
                .and_then(|node| node.text.as_deref())
                == Some("0")
        {
            hud.items.core.close_count(&mut self.ui.windows, false);
            Some(0)
        } else {
            hud.items
                .core
                .count_answer(&mut self.ui.windows, &hud.item_windows, &frame.events)
        };
        if let Some(amount) = amount {
            let code = if amount > self.social_carried_money() {
                Some("not_enough_money")
            } else if amount > int(&self.content.profile, "mail.money_max", 100_000_000u64) {
                Some("amount_too_high")
            } else {
                None
            };
            if let Some(code) = code {
                self.show_social_result("mail_send", code, None, Some(amount), None);
            } else {
                self.social.letters.money = amount;
            }
        }
    }

    pub(in crate::front) fn mail_drop_before_items(&mut self, frame: &UiFrame) {
        if self.social_showing(MAIL)
            && self.social.letters.tab == Tab::Send
            && self.mail_area(frame, MAIL, ITEM, false)
            && let Some(hand) = self.hud.as_mut().and_then(|hud| hud.items.core.hand.take())
        {
            self.social.letters.drop_handled = true;
            let accepted = if let Some(hud) = &self.hud
                && let Source::Place(place) = hand.cell.source
            {
                let options = Options::from_profile(&self.content.profile);
                let data = data(
                    &self.content,
                    &self.options.language,
                    &hud.items.player,
                    &hud.items.rows,
                    &options,
                );
                Some(hand.cell.window) == hud.item_windows.id(inventory::NAME)
                    && hud
                        .items
                        .core
                        .copy
                        .areas(&data)
                        .iter()
                        .any(|area| area.id == place.0 && area.kind == crate::items::moves::AreaKind::Bag)
                    && !data.context(&hand.item, MAIL).flagged("no_trade")
                    && !self.content.profile.bool("mail.refuse_items").unwrap_or(false)
                    && hud
                        .items
                        .core
                        .copy
                        .slots
                        .get(&place)
                        .is_some_and(|item| item == &hand.item)
            } else {
                false
            };
            if accepted && let Source::Place(place) = hand.cell.source {
                self.social.letters.attachment = Some((
                    MailAttachment {
                        pos: pos(place),
                        count: hand.item.count,
                    },
                    hand.item,
                ));
            } else {
                self.show_social_result("mail_send", "item_not_allowed", None, None, None);
            }
        }
    }

    fn letters_attachment_drop(&mut self, _: &UiFrame) -> bool {
        std::mem::take(&mut self.social.letters.drop_handled)
    }

    fn validate_mail_attachment(&mut self) -> bool {
        if let Some((attachment, item)) = &self.social.letters.attachment
            && self.hud.as_ref().and_then(|hud| {
                hud.items
                    .core
                    .copy
                    .slots
                    .get(&crate::items::core::place(attachment.pos))
            }) != Some(item)
        {
            self.social.letters.attachment = None;
            self.show_social_result("mail_send", "stale", None, None, None);
            return false;
        }
        true
    }
}

#[cfg(test)]
#[path = "letters_tests.rs"]
mod tests;
