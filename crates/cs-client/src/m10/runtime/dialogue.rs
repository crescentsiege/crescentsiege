use std::collections::{BTreeSet, HashMap, VecDeque};

use cs_formats::{layout::NodeKind, table::Value};
use cs_ui::{
    NodeId, UiEvent, UiFrame,
    windows::{WindowId, WindowPointer},
};

use crate::{
    front::FrontRuntime,
    session::{
        m10::ClientMessage,
        messages::{EntityId, NpcWindow, ServerMessage},
        npc::{DialogCloseReason, DialogQuest, DialogStyle, PromptKind},
    },
};

const TALK: &str = "npc_dialogue";
const MENU: &str = "npc_dialogue_menu";
const POPUP: &str = "quest_popup";
const PROMPT: &str = "npc_prompt";
const STORY: &str = "story_bottom";
const STORY_WINDOWS: [&str; 3] = ["story_top", "story_middle", STORY];

#[derive(Debug)]
struct Dialog {
    token: Option<u32>,
    helper_message: Option<u32>,
    style: DialogStyle,
    window: String,
    title: String,
    body: String,
    spans: Vec<cs_formats::strings::markup::Span>,
    portrait: u32,
    choices: Vec<String>,
    quest: Option<DialogQuest>,
    duration: f64,
    priority: u8,
    event: Option<String>,
    follow: Vec<u32>,
    sound: Option<u32>,
    /// NQP-029: the talk pages, `text` first, each personalised with its spans; `body` and `spans` join them.
    pages: Vec<(String, Vec<Span>)>,
}

type Span = cs_formats::strings::markup::Span;

/// Joins talk pages into one text with `<br><br>` between them (NQP-029 without a pager).
fn join_pages(pages: &[(String, Vec<Span>)]) -> (String, Vec<Span>) {
    let body = pages
        .iter()
        .map(|(body, _)| body.as_str())
        .collect::<Vec<_>>()
        .join("<br><br>");
    let mut spans = Vec::new();
    for (index, (_, page)) in pages.iter().enumerate() {
        if index > 0 {
            spans.push(Span {
                text: "\n\n".into(),
                style: Default::default(),
            });
        }
        spans.extend(page.iter().cloned());
    }
    (body, spans)
}

/// `nqp.windows.npc_dialogue_menu.rows` (NQP-028).
#[derive(Debug)]
struct Rows {
    templates: Vec<String>,
    button: String,
    label: String,
    pitch: i32,
    pitch_from: Option<String>,
    grow: Vec<String>,
    follow: Vec<String>,
    max: usize,
}

/// `nqp.windows.npc_dialogue.pager` (NQP-029).
#[derive(Debug)]
struct Pager {
    previous: Option<String>,
    next: Option<String>,
    single: Vec<String>,
    first: Vec<String>,
    middle: Vec<String>,
    last: Vec<String>,
    enter: Vec<String>,
}

impl Pager {
    /// The controls that show the choices on `page` of a talk of `pages` pages; "" shows none.
    fn choices(&self, page: usize, pages: usize) -> &[String] {
        if pages <= 1 {
            &self.single
        } else if page == 0 {
            &self.first
        } else if page + 1 >= pages {
            &self.last
        } else {
            &self.middle
        }
    }

    /// Every control the pager names.
    fn controls(&self) -> impl Iterator<Item = &str> {
        self.previous
            .iter()
            .chain(&self.next)
            .chain(&self.single)
            .chain(&self.first)
            .chain(&self.middle)
            .chain(&self.last)
            .chain(&self.enter)
            .map(String::as_str)
            .filter(|id| !id.is_empty())
    }
}

fn profile_strings(value: Option<&cs_profile::ProfileValue>) -> Vec<String> {
    match value {
        Some(cs_profile::ProfileValue::List(items)) => items
            .iter()
            .map(|item| crate::m10::profile_str(item).unwrap_or_default().to_owned())
            .collect(),
        _ => Vec::new(),
    }
}

fn profile_string(value: Option<&cs_profile::ProfileValue>) -> Option<String> {
    value.and_then(crate::m10::profile_str).map(str::to_owned)
}

#[derive(Debug)]
enum Content {
    Dialogue(Dialog),
    List {
        npc: EntityId,
        title: String,
        body: String,
        /// The `portraits` row `img_npc` shows; 0 for none.
        portrait: u32,
        choices: Vec<(u32, String)>,
    },
    Prompt {
        token: u32,
        body: String,
        kind: PromptKind,
        limits: (i64, i64, u8),
    },
}

impl Content {
    fn name(&self) -> &str {
        match self {
            Self::Dialogue(dialogue) => &dialogue.window,
            Self::List { .. } => MENU,
            Self::Prompt { .. } => PROMPT,
        }
    }

    fn token(&self) -> Option<u32> {
        match self {
            Self::Dialogue(dialogue) => dialogue.token,
            Self::Prompt { token, .. } => Some(*token),
            Self::List { .. } => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Button {
    Choice(usize),
    Previous,
    Next,
}

fn buttons(count: usize, page_size: usize, page: usize) -> Vec<Button> {
    let start = page.saturating_mul(page_size).min(count);
    let end = start.saturating_add(page_size).min(count);
    (page > 0)
        .then_some(Button::Previous)
        .into_iter()
        .chain((start..end).map(Button::Choice))
        .chain((end < count).then_some(Button::Next))
        .collect()
}

#[derive(Debug)]
struct Active {
    window: WindowId,
    content: Content,
    page: usize,
    buttons: Vec<Button>,
    /// The click targets of template rows (NQP-028) or of the pager's shown controls (NQP-029).
    targets: Vec<(NodeId, Button)>,
    /// The template row copies shown (NQP-028), removed before the next layout and on close.
    copies: Vec<NodeId>,
    /// The number of talk pages when the pager shows them (NQP-029); 0 otherwise.
    talk_pages: usize,
}

#[derive(Debug)]
struct Popup {
    window: WindowId,
    dialog: Dialog,
    started: f64,
    fade_started: Option<f64>,
}

#[derive(Debug, Default)]
pub(super) struct State {
    active: Option<Active>,
    queue: VecDeque<Dialog>,
    popup: Option<Popup>,
    popup_colour: Option<u32>,
    popup_layout_colours: HashMap<NodeId, u32>,
    milestones: BTreeSet<u32>,
    story_waiting: Option<Dialog>,
    story_overlay: Option<Story>,
    intro_checked: bool,
    story_closing: Option<(f64, f64)>,
    /// REF-020A (Q-1828): the portrait a quest list addressed to no NPC shows in the capture
    /// replay, from its setup's `quest_menu.portrait`; none outside a replay.
    replay_list_portrait: Option<u32>,
}

#[derive(Debug)]
enum Story {
    Intro {
        text: Vec<String>,
        index: usize,
        elapsed: f32,
        rate: f32,
        remaining: f32,
        hold: f32,
        left: String,
        right: String,
        shown: bool,
    },
}

impl State {
    pub(super) fn window(&self) -> Option<WindowId> {
        self.active.as_ref().map(|active| active.window)
    }

    pub(super) fn overlay_running(&self) -> bool {
        self.story_overlay.is_some() || self.story_closing.is_some()
    }

    pub(super) fn story_visible(&self) -> bool {
        match &self.story_overlay {
            Some(Story::Intro { shown, .. }) => *shown,
            None => self.story_closing.is_some() || self.story_dialogue_running(),
        }
    }

    pub(super) fn story_dialogue_running(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| active.content.name() == STORY)
    }

    pub(super) fn npc_list(&self) -> Option<EntityId> {
        match &self.active.as_ref()?.content {
            Content::List { npc, .. } => Some(*npc),
            _ => None,
        }
    }
}

impl FrontRuntime {
    pub(super) fn observe_nqp_dialogue(&mut self, message: &ServerMessage) {
        match message {
            ServerMessage::NpcDialog {
                npc,
                token,
                style,
                window,
                title,
                fallback_title,
                text,
                args,
                portrait,
                choices,
                quest,
                close_after,
                sound,
                pages,
            } => {
                let name = window.clone().unwrap_or_else(|| {
                    match style {
                        DialogStyle::Talk if choices.len() <= 2 => TALK,
                        DialogStyle::Talk | DialogStyle::Menu => MENU,
                        DialogStyle::Popup => POPUP,
                        DialogStyle::Viewer | DialogStyle::ViewerPick => "quest_viewer",
                        DialogStyle::Story => STORY,
                    }
                    .to_owned()
                });
                let max_time = self.content.profile.float("nqp.popup.max_time").unwrap_or(30.0);
                let duration = close_after
                    .filter(|seconds| *seconds > 0)
                    .map_or(max_time, f64::from);
                let title = self.nqp_title(
                    *npc,
                    title.as_ref().map(|id| id.as_str()),
                    fallback_title.as_ref().map(|id| id.as_str()),
                    name == TALK,
                    args,
                );
                // NQP-029 (Q-2070): page 0 is `text`, page k is `pages[k - 1]`, all sharing `args`.
                let pages: Vec<_> = std::iter::once(text)
                    .chain(pages)
                    .map(|page| {
                        (
                            self.nqp_personal(page.as_str(), args),
                            self.nqp_spans(page.as_str(), args),
                        )
                    })
                    .collect();
                let (body, spans) = join_pages(&pages);
                let dialog = Dialog {
                    helper_message: None,
                    token: Some(*token),
                    style: *style,
                    window: name,
                    title,
                    body,
                    spans,
                    pages,
                    portrait: *portrait,
                    choices: choices
                        .iter()
                        .map(|choice| self.nqp_personal(choice.label.as_str(), &choice.args))
                        .collect(),
                    quest: quest.clone(),
                    duration: duration.min(max_time),
                    priority: self.content.profile.int("nqp.popup.priority").unwrap_or(5) as u8,
                    event: None,
                    follow: Vec::new(),
                    sound: sound.filter(|id| *id != 0),
                };
                if *style == DialogStyle::Popup {
                    let mute = self
                        .settings
                        .value("helper.mute_quest_talks")
                        .and_then(toml::Value::as_bool)
                        == Some(true);
                    if self.nqp_window(&dialog.window).is_none() || quest.is_some() && mute {
                        self.close_nqp_token(*token, DialogCloseReason::Closed);
                    } else {
                        self.enqueue_popup(dialog);
                        self.advance_nqp_dialogue();
                    }
                } else if dialog.window == STORY && self.nqp_story_running() {
                    self.nqp.dialogue.story_waiting = Some(dialog);
                } else {
                    if dialog.window == TALK {
                        self.close_nqp_popup(Some(DialogCloseReason::Closed));
                    }
                    self.open_nqp_dialogue(Content::Dialogue(dialog));
                }
            }
            ServerMessage::NpcPrompt {
                token,
                text,
                args,
                kind,
                min,
                max,
                max_len,
                ..
            } => {
                self.open_nqp_dialogue(Content::Prompt {
                    token: *token,
                    body: self.nqp_personal(text.as_str(), args),
                    kind: *kind,
                    limits: (*min, *max, *max_len),
                });
            }
            ServerMessage::NpcQuestList {
                npc,
                title,
                text,
                args,
                quests,
                more,
                extra,
                portrait,
            } => {
                let show_done = self.content.profile.bool("quests.npc_list_done").unwrap_or(true);
                // NQP-027 (Q-2199): the listed quests are the choices, in the order received; the server has
                // already chosen and ordered them (NQS-005). Q-1828: the trailing `extra` entries
                // follow `quests` (the NPC-less replay list).
                let listed: Vec<_> = quests
                    .iter()
                    .chain(extra)
                    .filter_map(|entry| {
                        let status = entry
                            .status
                            .or_else(|| self.nqp.quests.record(entry.quest).map(|row| row.status));
                        if !show_done && status == Some(crate::session::npc::QuestStatus::Done) {
                            return None;
                        }
                        Some((entry.quest, status))
                    })
                    .collect();
                if let [(quest, _)] = listed.as_slice()
                    && !more
                    && self
                        .content
                        .profile
                        .bool("nqp.quests.skip_single")
                        .unwrap_or(true)
                {
                    self.close_nqp_dialogue(false);
                    self.nqp_send(ClientMessage::NpcQuestChoose {
                        npc: *npc,
                        quest: *quest,
                    });
                    return;
                }
                let mut choices: Vec<_> = listed
                    .into_iter()
                    .map(|(id, status)| {
                        let mut title = self.nqp_quest_title(id);
                        if let Some(suffix) = self.nqp_status_suffix(status) {
                            title.push(' ');
                            title.push_str(&suffix);
                        }
                        (id, title)
                    })
                    .collect();
                if *more {
                    choices.push((
                        0,
                        self.nqp_text(
                            self.content
                                .profile
                                .str("nqp.quests.more")
                                .unwrap_or("quests.more"),
                            &[],
                        ),
                    ));
                }
                // NQP-027 (Q-1938): an NPC's list shows the wire portrait (0: the layout's own
                // image). REF-020A (Q-1828): a list addressed to no NPC shows the replay setup's
                // portrait, if any, else the wire one (which the server leaves out there).
                let portrait = if *npc == 0 {
                    self.nqp.dialogue.replay_list_portrait.unwrap_or(*portrait)
                } else {
                    *portrait
                };
                self.open_nqp_dialogue(Content::List {
                    npc: *npc,
                    portrait,
                    title: self.nqp_title(
                        Some(*npc),
                        title.as_ref().map(|id| id.as_str()),
                        None,
                        false,
                        args,
                    ),
                    body: self.nqp_personal(text.as_str(), args),
                    choices,
                });
            }
            ServerMessage::NpcDialogClose { token, .. } => {
                if self
                    .nqp
                    .dialogue
                    .active
                    .as_ref()
                    .is_some_and(|active| active.content.token() == Some(*token))
                {
                    self.close_nqp_dialogue(false);
                }
                if self
                    .nqp
                    .dialogue
                    .popup
                    .as_ref()
                    .is_some_and(|popup| popup.dialog.token == Some(*token))
                {
                    self.close_nqp_popup(None);
                }
                self.nqp
                    .dialogue
                    .queue
                    .retain(|entry| entry.token != Some(*token));
                if self
                    .nqp
                    .dialogue
                    .story_waiting
                    .as_ref()
                    .is_some_and(|entry| entry.token == Some(*token))
                {
                    self.nqp.dialogue.story_waiting = None;
                }
            }
            ServerMessage::NpcWindowClose {
                npc,
                window: NpcWindow::Quests,
                ..
            } if self.nqp.dialogue.npc_list() == Some(*npc) => {
                self.close_nqp_dialogue(false);
            }
            _ => {}
        }
    }

    fn nqp_title(
        &self,
        npc: Option<EntityId>,
        title: Option<&str>,
        fallback_title: Option<&str>,
        talk: bool,
        args: &[String],
    ) -> String {
        if let Some(title) = title {
            return self.nqp_personal(title, args);
        }
        let npc = npc
            .and_then(|id| self.world_entities()?.get(id))
            .filter(|npc| crate::hud::subject_visible(npc));
        let plate = || npc.map(|npc| self.content.entity_name(&self.options.language, npc).into_owned());
        if talk
            && self
                .content
                .profile
                .bool("nqp.dialogue.plate_title")
                .unwrap_or(false)
            && let Some(name) = plate().filter(|name| !name.is_empty())
        {
            return name;
        }
        fallback_title
            .map(|title| self.nqp_personal(title, args))
            .or_else(plate)
            .unwrap_or_default()
    }

    fn open_nqp_dialogue(&mut self, content: Content) {
        self.close_nqp_dialogue(false);
        let Some(window) = self.nqp_window(content.name()) else {
            if let Some(token) = content.token() {
                self.close_nqp_token(token, DialogCloseReason::Closed);
            }
            return;
        };
        self.nqp.dialogue.active = Some(Active {
            window,
            content,
            page: 0,
            buttons: Vec::new(),
            targets: Vec::new(),
            copies: Vec::new(),
            talk_pages: 0,
        });
        self.draw_nqp_dialogue();
        self.ui.windows.show(window, false);
        self.ui.windows.focus(window);
        if let Some(node) = self.nqp_control(PROMPT, "edit_value")
            && self
                .nqp
                .dialogue
                .active
                .as_ref()
                .is_some_and(|active| matches!(active.content, Content::Prompt { .. }))
            && let Some(window) = self.ui.windows.window_mut(window)
        {
            window.tree.focus_entry(Some(node));
        }
    }

    pub(super) fn close_nqp_dialogue(&mut self, send: bool) {
        let Some(active) = self.nqp.dialogue.active.take() else {
            return;
        };
        if active.content.name() == STORY {
            self.hide_nqp_story();
        } else {
            self.ui.windows.hide_immediately(active.window);
        }
        // NQP-028: template row copies are discarded when the window closes or shows another dialogue.
        self.remove_nqp_copies(active.window, active.copies);
        if active.content.name() == "quest_viewer" {
            self.clear_dialogue_viewer();
        }
        if send {
            if let Some(token) = active.content.token() {
                self.close_nqp_token(token, DialogCloseReason::Closed);
            } else if let Content::List { npc, .. } = active.content
                && !self.nqp_menu_open(npc)
            {
                self.nqp_close_npc_window(npc, NpcWindow::Quests);
            }
        }
    }

    pub(super) fn close_all_nqp_dialogue(&mut self) {
        self.close_nqp_dialogue(false);
        if let Some(popup) = self.nqp.dialogue.popup.take() {
            self.ui.windows.hide_immediately(popup.window);
            if popup.dialog.token.is_none() && popup.fade_started.is_none() {
                let mut dialog = popup.dialog;
                dialog.duration -= (self.time.now - popup.started).max(0.0);
                if dialog.duration > 0.0 {
                    dialog.sound = None;
                    self.nqp.dialogue.queue.push_front(dialog);
                }
            }
        }
        self.nqp.dialogue.queue.retain(|popup| popup.token.is_none());
        self.nqp.dialogue.story_waiting = None;
        self.hide_nqp_story();
    }

    fn close_nqp_token(&mut self, token: u32, reason: DialogCloseReason) {
        self.nqp_send(ClientMessage::NpcDialogClose { token, reason });
    }

    fn close_nqp_popup(&mut self, reason: Option<DialogCloseReason>) {
        if let Some(popup) = self.nqp.dialogue.popup.take() {
            self.ui.windows.hide_immediately(popup.window);
            if let (Some(token), Some(reason)) = (
                popup.dialog.token,
                reason.filter(|_| popup.fade_started.is_none()),
            ) {
                self.close_nqp_token(token, reason);
            }
        }
    }

    pub(super) fn nqp_popup_opacity(&self) -> Option<(WindowId, f32)> {
        let popup = self.nqp.dialogue.popup.as_ref()?;
        let started = popup.fade_started?;
        let fade = self.content.profile.float("nqp.popup.fade").unwrap_or(0.8);
        Some((
            popup.window,
            if fade > 0.0 {
                (1.0 - (self.time.now - started) / fade) as f32
            } else {
                0.0
            },
        ))
    }

    pub(super) fn advance_nqp_dialogue(&mut self) {
        if self.screen != crate::front::Screen::World {
            return;
        }
        self.advance_nqp_story();
        if !self.nqp_story_running()
            && let Some(dialog) = self.nqp.dialogue.story_waiting.take()
        {
            self.open_nqp_dialogue(Content::Dialogue(dialog));
        }
        let now = self.time.now;
        if let Some(popup) = &self.nqp.dialogue.popup {
            let fade = self.content.profile.float("nqp.popup.fade").unwrap_or(0.8);
            if let Some(started) = popup.fade_started {
                if now - started >= fade {
                    self.close_nqp_popup(None);
                }
            } else if now - popup.started >= popup.dialog.duration {
                let token = popup.dialog.token;
                if let Some(token) = token {
                    self.close_nqp_token(token, DialogCloseReason::Timeout);
                }
                if fade == 0.0 {
                    self.close_nqp_popup(None);
                } else if let Some(popup) = &mut self.nqp.dialogue.popup {
                    popup.fade_started = Some(now);
                    let name = popup.dialog.window.clone();
                    self.nqp_hidden(&name, "btn_0", true);
                    self.nqp_hidden(&name, "btn_1", true);
                }
            } else {
                let frame = self
                    .content
                    .profile
                    .float("nqp.dialogue.portrait_frame")
                    .unwrap_or(0.5);
                let second = now - popup.started >= frame && now - popup.started < 2.0 * frame;
                let name = popup.dialog.window.clone();
                let (first, alternate) = self.nqp_portrait(popup.dialog.portrait);
                self.nqp_texture(&name, "img_npc", if second { alternate.or(first) } else { first });
            }
        }
        if self.nqp.dialogue.popup.is_some()
            || self.nqp_story_running()
            || self
                .nqp
                .dialogue
                .active
                .as_ref()
                .is_some_and(|active| active.content.name() == STORY)
        {
            return;
        }
        if self.familiar_speech_row().is_some() {
            return;
        }
        let Some(dialog) = self.nqp.dialogue.queue.pop_front() else {
            return;
        };
        if let Some(id) = dialog.helper_message
            && self.try_familiar_speech(id)
        {
            return;
        }
        let Some(window) = self.nqp_window(&dialog.window) else {
            if let Some(token) = dialog.token {
                self.close_nqp_token(token, DialogCloseReason::Closed);
            }
            return;
        };
        let name = &dialog.window;
        let two = dialog.choices.len() >= 2;
        let extended = dialog.choices.len() == 1;
        for (role, hidden) in [("txt_talk", extended), ("txt_talk_ext", !extended)] {
            self.nqp_set_text(
                name,
                role,
                if hidden {
                    String::new()
                } else {
                    dialog.body.clone()
                },
            );
            self.nqp_hidden(name, role, hidden);
            if !hidden {
                self.nqp_markup(name, role, Some(dialog.spans.clone()));
            }
        }
        let role = if extended { "txt_talk_ext" } else { "txt_talk" };
        if let Some(id) = self.nqp_control(name, role)
            && let Some(node) = self
                .ui
                .windows
                .window_mut(window)
                .and_then(|window| window.tree.node_mut(id))
            && let NodeKind::Text(spec) = &mut node.kind
        {
            let colours = &mut self.nqp.dialogue;
            let layout_colour = *colours.popup_layout_colours.entry(id).or_insert(spec.colour);
            spec.colour = if dialog.helper_message.is_some() {
                self.content
                    .profile
                    .int("nqp.popup.helper_colour")
                    .map_or(layout_colour, |argb| argb as u32)
            } else {
                colours.popup_colour.unwrap_or(layout_colour)
            };
            colours.popup_colour = Some(spec.colour);
        }
        let labels = if two {
            (dialog.choices.first(), dialog.choices.get(1))
        } else {
            (None, dialog.choices.first())
        };
        for (role, text) in [("btn_0", labels.0), ("btn_1", labels.1)] {
            self.nqp_hidden(name, role, text.is_none());
            self.nqp_set_text(name, role, text.cloned().unwrap_or_default());
        }
        self.nqp_popup_pointer(window, name);
        self.nqp_texture(name, "img_npc", self.nqp_portrait(dialog.portrait).0);
        self.ui
            .windows
            .add_layout_style(window, cs_formats::layout::WindowStyle::NeverFocus);
        // UIS-023 "shown by the engine" (Q-1787): no other window hides and focus stays where it is; the popup
        // still goes in front by its own `always_on_top`.
        self.ui.windows.show_without_opening(window, true);
        if let Some(popup) = self.ui.windows.window(window) {
            let [left, top, right, bottom] = popup.rect();
            let [width, height] = self.ui.windows.viewport().map(|side| side as i32);
            let inset = popup
                .tree
                .scale()
                .pixels(self.content.profile.int("nqp.popup.bottom").unwrap_or(41) as i32);
            self.ui
                .windows
                .move_to(window, [width - (right - left), height - (bottom - top) - inset]);
        }
        self.nqp.popup_sounds.extend(dialog.sound);
        self.nqp.dialogue.popup = Some(Popup {
            window,
            dialog,
            started: now,
            fade_started: None,
        });
    }

    /// NQP-025 (Q-2460): the popup's pointer is its shown `btn_0` and `btn_1`'s alone. Every other control in the
    /// layout is disabled, wherever it sits in the layout order, so a control drawn over the buttons cannot take
    /// their press; the window takes the mouse only over the shown buttons (HUD-031A's `hits`), plus its drag
    /// area where it has one, and any other press over it goes to the window behind, else to the world. Set on
    /// every entry shown, as a rebuilt layout gets new control ids.
    fn nqp_popup_pointer(&mut self, window: WindowId, name: &str) {
        let buttons: Vec<_> = ["btn_0", "btn_1"]
            .into_iter()
            .filter_map(|role| self.nqp_control(name, role))
            .collect();
        let Some(popup) = self.ui.windows.window_mut(window) else {
            return;
        };
        let tree = &mut popup.tree;
        let root = tree.root();
        // The buttons' groups up to the root stay enabled: a disabled parent turns its children off.
        let mut keep = BTreeSet::new();
        for &button in &buttons {
            let mut current = Some(button);
            while let Some(id) = current {
                keep.insert(id);
                current = tree.node(id).and_then(|node| node.parent());
            }
        }
        let mut pending: Vec<_> = root.into_iter().collect();
        while let Some(id) = pending.pop() {
            if buttons.contains(&id) {
                continue;
            }
            let Some(node) = tree.node_mut(id) else {
                continue;
            };
            pending.extend(node.children().iter().copied());
            if !keep.contains(&id) {
                node.disabled = true;
            }
        }
        let pointer = if buttons.is_empty() {
            // Without buttons nothing in the popup takes the mouse.
            WindowPointer {
                pass_through: root.into_iter().collect(),
                ..WindowPointer::default()
            }
        } else {
            WindowPointer {
                hits: buttons,
                drag_area: true,
                ..WindowPointer::default()
            }
        };
        self.ui.windows.set_window_pointer(window, pointer);
    }

    fn draw_nqp_dialogue(&mut self) {
        let Some(mut active) = self.nqp.dialogue.active.take() else {
            return;
        };
        // NQP-028: every layout starts again from the loaded controls.
        self.remove_nqp_copies(active.window, std::mem::take(&mut active.copies));
        active.targets.clear();
        let name = active.content.name();
        match &active.content {
            Content::Prompt {
                body,
                kind,
                limits: (_, _, max_len),
                ..
            } => {
                self.nqp_set_text(name, "txt_title", String::new());
                self.nqp_set_text(name, "txt_message", body.clone());
                self.nqp_set_text(name, "edit_value", String::new());
                if let Some(id) = self.nqp_control(name, "edit_value")
                    && let Some(node) = self
                        .ui
                        .windows
                        .window_mut(active.window)
                        .and_then(|window| window.tree.node_mut(id))
                    && let NodeKind::Entry(entry) = &mut node.kind
                {
                    if *kind == PromptKind::Number {
                        entry.digits = false;
                    }
                    entry.max_bytes = if *kind == PromptKind::Number {
                        20
                    } else {
                        (*max_len).into()
                    };
                }
            }
            Content::Dialogue(dialog) if name == STORY => {
                self.nqp_set_text("story_top", "str_story", dialog.body.clone());
                self.nqp_markup("story_top", "str_story", Some(dialog.spans.clone()));
                self.nqp_set_text("story_middle", "str_intro", String::new());
                let (left, right) = self.nqp_portrait(dialog.portrait);
                self.nqp_texture("story_middle", "img_left", left);
                self.nqp_texture("story_middle", "img_right", right);
                self.nqp_hidden(STORY, "txt_skip", true);
                for index in 0..2 {
                    let choice = dialog.choices.get(index);
                    self.nqp_hidden(STORY, &format!("img_{index}"), choice.is_none());
                    self.nqp_hidden(STORY, &format!("btn_{index}"), choice.is_none());
                    self.nqp_set_text(
                        STORY,
                        &format!("btn_{index}"),
                        choice.cloned().unwrap_or_default(),
                    );
                }
                self.show_nqp_story(true, true);
            }
            Content::Dialogue(dialog) if name == "quest_viewer" => {
                self.draw_dialogue_viewer(
                    dialog.quest.as_ref(),
                    dialog.portrait,
                    &dialog.body,
                    &dialog.choices,
                );
                self.nqp_markup(name, "txt_note", Some(dialog.spans.clone()));
            }
            content => {
                let (title, body, portrait, choices) = match content {
                    Content::Dialogue(dialog) => (
                        &dialog.title,
                        &dialog.body,
                        dialog.portrait,
                        dialog.choices.iter().map(String::as_str).collect::<Vec<_>>(),
                    ),
                    Content::List {
                        title,
                        body,
                        portrait,
                        choices,
                        ..
                    } => (
                        title,
                        body,
                        *portrait,
                        choices.iter().map(|(_, label)| label.as_str()).collect(),
                    ),
                    Content::Prompt { .. } => unreachable!("prompts are drawn separately"),
                };
                // NQP-029 (Q-2070): with a pager the talk window shows one page at a time.
                let pager = match content {
                    Content::Dialogue(dialog) if name == TALK => {
                        self.nqp_pager().map(|pager| (pager, dialog.pages.len().max(1)))
                    }
                    _ => None,
                };
                active.talk_pages = pager.as_ref().map_or(0, |(_, pages)| *pages);
                let rows = if name == MENU { self.nqp_rows() } else { None };
                self.nqp_set_text(name, "txt_title", title.clone());
                let page = match content {
                    Content::Dialogue(dialog) if pager.is_some() => dialog.pages.get(active.page),
                    _ => None,
                };
                // Setting the text scrolls it back to the top, also when the page turns.
                if let Some((text, spans)) = page {
                    self.nqp_set_text(name, "txt_talk", text.clone());
                    self.nqp_markup(name, "txt_talk", Some(spans.clone()));
                } else {
                    self.nqp_set_text(name, "txt_talk", body.clone());
                    let spans = match content {
                        Content::Dialogue(dialog) => Some(dialog.spans.clone()),
                        _ => None,
                    };
                    self.nqp_markup(name, "txt_talk", spans);
                }
                // NQP-027 (Q-1938): a quest list without a portrait shows the layout's own image.
                match content {
                    Content::List { .. } if portrait == 0 => self.nqp_authored_textures(name, "img_npc"),
                    _ => self.nqp_texture(name, "img_npc", self.nqp_portrait(portrait).0),
                }
                let talk = name == TALK;
                let fit = self.content.profile.bool("nqp.dialogue.fit").unwrap_or(true);
                active.buttons.clear();
                if let Some((pager, pages)) = &pager {
                    // The pager's controls show the choices in place of `group_N`.
                    for index in 0..2 {
                        let (group, button) = menu_roles(true, index);
                        self.nqp_hidden(name, &group, true);
                        self.nqp_hidden(name, &button, true);
                    }
                    active.targets = self.draw_nqp_pager(pager, active.page, *pages, choices.len());
                    if fit {
                        let last = self.nqp_control(name, "txt_talk");
                        self.fit_nqp_dialogue(name, active.window, last, false);
                    }
                } else if let Some(rows) = &rows {
                    // NQP-028: all rows when they fit, else NQP-022's pages of `max` - 2 choices.
                    let count = choices.len();
                    let shown = if count <= rows.max {
                        buttons(count, count.max(1), 0)
                    } else {
                        buttons(count, rows.max.saturating_sub(2).max(1), active.page)
                    };
                    let labels: Vec<_> = shown
                        .into_iter()
                        .map(|button| {
                            let label = self.nqp_button_label(button, &choices).unwrap_or_default();
                            (button, label)
                        })
                        .collect();
                    (active.targets, active.copies) = self.draw_nqp_rows(active.window, rows, &labels);
                } else {
                    let page_size = if talk {
                        2
                    } else {
                        self.content
                            .profile
                            .int("nqp.menu.page_size")
                            .unwrap_or(10)
                            .clamp(1, 12) as usize
                    };
                    active.buttons = buttons(choices.len(), page_size, active.page);
                    let mut last = self.nqp_control(name, "txt_talk");
                    let row_count = if talk { 2 } else { 14 };
                    // NQP-028 (Q-2088): every row and its group are hidden before the page is filled, so each
                    // relabelled row's button starts normal (UIS-030).
                    for index in 0..row_count {
                        let (group, button) = menu_roles(talk, index);
                        self.nqp_hidden(name, &group, true);
                        self.nqp_hidden(name, &button, true);
                    }
                    for index in 0..row_count {
                        let (group, button) = menu_roles(talk, index);
                        let label = active
                            .buttons
                            .get(index)
                            .and_then(|button| self.nqp_button_label(*button, &choices));
                        self.nqp_hidden(name, &group, label.is_none());
                        self.nqp_hidden(name, &button, label.is_none());
                        if label.is_some() {
                            last = self.nqp_control(name, &group).or(last);
                        }
                        self.nqp_set_text(name, &button, label.unwrap_or_default());
                    }
                    if fit {
                        self.fit_nqp_dialogue(name, active.window, last, !talk);
                    }
                }
            }
        }
        self.nqp.dialogue.active = Some(active);
    }

    /// A choice's label, or `nqp.menu.previous` / `.next` for the page buttons (NQP-022).
    fn nqp_button_label(&self, button: Button, choices: &[&str]) -> Option<String> {
        let page = |key, default| self.nqp_text(self.content.profile.str(key).unwrap_or(default), &[]);
        match button {
            Button::Choice(choice) => choices.get(choice).map(|label| (*label).to_owned()),
            Button::Previous => Some(page("nqp.menu.previous", "quests.menu.previous")),
            Button::Next => Some(page("nqp.menu.next", "quests.menu.next")),
        }
    }

    /// `nqp.windows.npc_dialogue_menu.rows`, when set (NQP-028).
    fn nqp_rows(&self) -> Option<Rows> {
        let rows = self.nqp_window_setting(MENU, "rows")?;
        let get = |key| crate::m10::field(rows, key);
        Some(Rows {
            templates: profile_strings(get("templates")),
            button: profile_string(get("button")).unwrap_or_default(),
            label: profile_string(get("label")).unwrap_or_default(),
            pitch: match get("pitch") {
                Some(cs_profile::ProfileValue::Int(pitch)) => (*pitch).clamp(0, 65_535) as i32,
                _ => 0,
            },
            pitch_from: profile_string(get("pitch_from")),
            grow: profile_strings(get("grow")),
            follow: profile_strings(get("follow")),
            max: match get("max") {
                Some(cs_profile::ProfileValue::Int(max)) => (*max).clamp(1, 12) as usize,
                _ => 12,
            },
        })
    }

    /// `nqp.windows.npc_dialogue.pager`, when set (NQP-029).
    fn nqp_pager(&self) -> Option<Pager> {
        let pager = self.nqp_window_setting(TALK, "pager")?;
        let get = |key| crate::m10::field(pager, key);
        Some(Pager {
            previous: profile_string(get("previous")),
            next: profile_string(get("next")),
            single: profile_strings(get("single")),
            first: profile_strings(get("first")),
            middle: profile_strings(get("middle")),
            last: profile_strings(get("last")),
            enter: profile_strings(get("enter")),
        })
    }

    /// NQP-029: hides every control the pager names, then shows `previous` and `next` when there is a page before or
    /// after and the control of each choice for this page. Their layout texts stay. Returns the shown click targets.
    fn draw_nqp_pager(
        &mut self,
        pager: &Pager,
        page: usize,
        pages: usize,
        choices: usize,
    ) -> Vec<(NodeId, Button)> {
        for id in pager.controls() {
            self.nqp_hidden(TALK, id, true);
        }
        let turns = [
            (page > 0, pager.previous.as_deref(), Button::Previous),
            (page + 1 < pages, pager.next.as_deref(), Button::Next),
        ];
        let shown: Vec<_> = turns
            .into_iter()
            .filter_map(|(shown, id, button)| Some((id.filter(|_| shown)?, button)))
            .chain(
                pager
                    .choices(page, pages)
                    .iter()
                    .take(choices)
                    .enumerate()
                    .map(|(choice, id)| (id.as_str(), Button::Choice(choice))),
            )
            .filter(|(id, _)| !id.is_empty())
            .collect();
        let mut targets = Vec::new();
        for (id, button) in shown {
            if let Some(node) = self.nqp_control(TALK, id) {
                self.nqp_hidden(TALK, id, false);
                targets.push((node, button));
            }
        }
        targets
    }

    /// NQP-028: lays out one row per entry of `labels` from the template controls. Row 0 is the templates; row i is a
    /// copy of each, moved down i × pitch and drawn above them, in list order. `grow` extends and `follow` moves from
    /// their loaded rects, the window ends at the lowest `follow` bottom and is then placed by its registry rule.
    /// Returns the click targets and the copies.
    fn draw_nqp_rows(
        &mut self,
        id: WindowId,
        rows: &Rows,
        labels: &[(Button, String)],
    ) -> (Vec<(NodeId, Button)>, Vec<NodeId>) {
        let resolve = |ids: &[String]| -> Vec<NodeId> {
            ids.iter()
                .filter_map(|control| self.nqp_control(MENU, control))
                .collect()
        };
        let (templates, grow, follow) = (
            resolve(&rows.templates),
            resolve(&rows.grow),
            resolve(&rows.follow),
        );
        let button = self.nqp_control(MENU, &rows.button);
        let label = self.nqp_control(MENU, &rows.label);
        let pitch_from = rows
            .pitch_from
            .as_deref()
            .and_then(|control| self.nqp_control(MENU, control));
        let Some(window) = self.ui.windows.window(id) else {
            return Default::default();
        };
        let root = window
            .layout_asset()
            .and_then(|asset| self.ui.windows.layout(asset))
            .map(|layout| &layout.root);
        let loaded = |node| Some(layout_node(&window.tree, root?, node)?.rect);
        let pitch = if rows.pitch > 0 {
            rows.pitch
        } else {
            pitch_from
                .and_then(loaded)
                .map_or(0, |[_, top, _, bottom]| bottom - top)
        };
        // Each template with its parent, its loaded position in it and the paths to the button and label in it.
        let plans: Vec<_> = templates
            .iter()
            .filter_map(|&template| {
                let parent = window.tree.node(template)?.parent()?;
                let [x, y, _, _] = loaded(template)?;
                let path = |target| path_below(&window.tree, template, target);
                Some((template, parent, [x, y], path(button), path(label)))
            })
            .collect();
        let Some(window) = self.ui.windows.window_mut(id) else {
            return Default::default();
        };
        let tree = &mut window.tree;
        // Q-2088: every row is hidden before the page is filled, so each relabelled row's button starts normal
        // (UIS-030). The copies of the last layout are already gone; new ones copy the templates' shown state.
        for &template in &templates {
            tree.set_hidden(template, true);
            tree.set_hidden(template, labels.is_empty());
        }
        // Q-2092: hiding a control leaves its own state, so a row button that is itself a template, with no template
        // group around it, is set to normal here; a grouped one was reset by its group's hide.
        if let Some(button) = button.filter(|button| templates.contains(button)) {
            let mut grouped = false;
            let mut parent = tree.node(button).and_then(|node| node.parent());
            while let Some(id) = parent {
                grouped |= templates.contains(&id);
                parent = tree.node(id).and_then(|node| node.parent());
            }
            if !grouped {
                tree.reset_button(button);
            }
        }
        let mut targets = Vec::new();
        let mut copies = Vec::new();
        if let Some((choice, text)) = labels.first() {
            targets.extend(button.map(|node| (node, *choice)));
            if let Some(label) = label {
                write_label(tree, label, text);
            }
        }
        for (row, (choice, text)) in labels.iter().enumerate().skip(1) {
            for (template, parent, [x, y], to_button, to_label) in &plans {
                let Some(copy) = tree.copy_subtree(*template, *parent, [*x, y + row as i32 * pitch]) else {
                    continue;
                };
                let find = |path: &Option<Vec<String>>| tree.find_from(copy, path.as_ref()?);
                if let Some(node) = find(to_button) {
                    targets.push((node, *choice));
                }
                if let Some(node) = find(to_label) {
                    write_label(tree, node, text);
                }
                // Copies answer to no control ID, so that IDs still resolve to the templates.
                clear_control_ids(tree, copy);
                copies.push(copy);
            }
        }
        let delta = tree.scale().pixels(labels.len().saturating_sub(1) as i32 * pitch);
        let origin = tree
            .root()
            .and_then(|root| tree.node(root))
            .map_or([0, 0], |root| [root.rect[0], root.rect[1]]);
        let loaded =
            |tree: &cs_ui::tree::UiTree, node| tree.layout_rect(node).map(|rect| offset(rect, origin));
        for node in grow {
            if let Some([left, top, right, bottom]) = loaded(tree, node) {
                let rect = [left, top, right, bottom + delta];
                if matches!(
                    tree.node(node).map(|node| &node.kind),
                    Some(NodeKind::Image { .. })
                ) {
                    cs_ui::controls::image::set_rect(tree, node, rect);
                } else if let Some(node) = tree.node_mut(node) {
                    node.rect = rect;
                }
            }
        }
        let mut end = None;
        for node in follow {
            if let Some(rect) = loaded(tree, node) {
                let target = offset(rect, [0, delta]);
                if let Some([left, top, ..]) = tree.node(node).map(|node| node.rect) {
                    shift_placed(tree, node, [target[0] - left, target[1] - top]);
                }
                end = end.max(Some(target[3]));
            }
        }
        if let Some(end) = end {
            let [left, top, right, _] = window.rect();
            self.ui.windows.set_region(id, [left, top, right, end.max(top)]);
        }
        self.place_nqp_window(id, MENU);
        (targets, copies)
    }

    /// Places window `id` by its registry rule for its present size, as showing it would (LAY-041).
    fn place_nqp_window(&mut self, id: WindowId, name: &str) {
        use cs_formats::layout::registry::{Placement, control_rect};
        let Some(definition) = self.content.profile.front_data().windows.get(name) else {
            return;
        };
        let windows = &self.ui.windows;
        let Some(window) = windows.window(id) else { return };
        let scale = windows.scale();
        let relative = match &definition.place {
            Placement::Anchor(anchor) => anchor
                .after
                .as_deref()
                .and_then(|after| windows.window(windows.named_window(after)?))
                .map(|reference| reference.rect()),
            Placement::Centre { .. } | Placement::CentreOnShow { .. } => definition
                .centre_on
                .as_deref()
                .zip(window.layout_asset().and_then(|asset| windows.layout(asset)))
                .and_then(|(path, layout)| control_rect(&layout.root, path))
                .map(|rect| scale.rect(rect)),
            _ => None,
        };
        let [x, y, _, _] = cs_ui::placement::place_root(
            &definition.place,
            window.rect(),
            windows.viewport(),
            scale,
            relative,
            definition.centre_halves,
        );
        self.ui.windows.move_to(id, [x, y]);
    }

    fn remove_nqp_copies(&mut self, id: WindowId, copies: Vec<NodeId>) {
        if let Some(window) = self.ui.windows.window_mut(id) {
            for copy in copies {
                window.tree.remove_subtree(copy);
            }
        }
    }

    fn fit_nqp_dialogue(&mut self, name: &str, id: WindowId, last: Option<cs_ui::NodeId>, center: bool) {
        let Some(bottom) = self.nqp_control(name, "img_bottom") else {
            return;
        };
        let Some(window) = self.ui.windows.window_mut(id) else {
            return;
        };
        let Some(tail) = last
            .and_then(|last| window.tree.node(last))
            .map(|node| node.rect[3])
        else {
            return;
        };
        let Some(image) = window.tree.node(bottom) else {
            return;
        };
        let [left, top, right, end] = image.rect;
        let new_end = tail.saturating_add(end - top);
        cs_ui::controls::image::set_rect(&mut window.tree, bottom, [left, tail, right, new_end]);
        let [left, top, right, _] = window.rect();
        self.ui
            .windows
            .set_region(id, [left, top, right, new_end.max(top)]);
        if center {
            let [width, height] = self.ui.windows.viewport().map(|side| side as i32);
            self.ui
                .windows
                .move_to(id, [(width - (right - left)) / 2, (height - (new_end - top)) / 2]);
        }
    }

    /// REF-020A (Q-1828): the portrait the capture replay's next quest lists addressed to no NPC
    /// show, from the setup's `quest_menu.portrait`; `None` keeps none.
    #[cfg(any(test, feature = "dev"))]
    pub(crate) fn set_replay_list_portrait(&mut self, portrait: Option<u32>) {
        self.nqp.dialogue.replay_list_portrait = portrait;
    }

    pub(super) fn nqp_portrait(&self, id: u32) -> (Option<String>, Option<String>) {
        let row = (id != 0)
            .then(|| self.content.tables.get("portraits")?.get(id))
            .flatten();
        let asset = |name| match row.and_then(|row| row.get(name)) {
            Some(Value::Asset(asset)) => Some(asset.to_owned()),
            _ => None,
        };
        (asset("first"), asset("second"))
    }

    /// Whether a quest pop-up is showing and not yet answered.
    pub fn quest_popup_open(&self) -> bool {
        self.nqp
            .dialogue
            .popup
            .as_ref()
            .is_some_and(|popup| popup.fade_started.is_none())
    }

    /// Closes a showing quest pop-up as its close does, then lets the next queued one start.
    pub fn close_quest_popup(&mut self) {
        self.close_nqp_popup(Some(DialogCloseReason::Closed));
        self.advance_nqp_dialogue();
    }

    /// Whether a story text overlay (NQP-051) is showing and can still be skipped.
    /// NQP-051's story windows are showing (intro, dialogue or closing fade); they take every key press.
    pub fn story_windows_shown(&self) -> bool {
        self.nqp.dialogue.story_visible()
    }

    /// A story dialogue is showing, which only one of its choices ends (NQP-051).
    pub fn story_dialogue_shown(&self) -> bool {
        self.nqp.dialogue.story_dialogue_running()
    }

    pub fn story_overlay_skippable(&self) -> bool {
        self.nqp.dialogue.story_overlay.is_some() && self.nqp.dialogue.story_closing.is_none()
    }

    /// Skips a showing story text overlay as Escape or a click on it does.
    pub fn skip_story_overlay(&mut self) {
        if self.story_overlay_skippable() {
            self.fade_nqp_story();
        }
    }

    pub(super) fn nqp_dialogue_input(&mut self, frame: &UiFrame, escape: Option<WindowId>) {
        if self.nqp.dialogue.overlay_running() {
            if self.nqp.dialogue.story_closing.is_none()
                && (escape.is_some_and(|id| Some(id) == self.nqp_window(STORY)) || frame.input.left.press)
            {
                self.fade_nqp_story();
            }
            return;
        }
        if let Some(popup) = &self.nqp.dialogue.popup
            && popup.fade_started.is_none()
        {
            let choices = popup.dialog.choices.len();
            let name = popup.dialog.window.as_str();
            let choice = if choices >= 2 && self.nqp_clicked(frame, name, "btn_0") {
                Some(0)
            } else if choices > 0 && self.nqp_clicked(frame, name, "btn_1") {
                Some(u8::from(choices >= 2))
            } else {
                None
            };
            if let Some(choice) = choice {
                let token = popup.dialog.token;
                let next = popup
                    .dialog
                    .follow
                    .get(usize::from(choice))
                    .copied()
                    .filter(|&id| id != 0);
                if token.is_none_or(|token| {
                    self.nqp_send(ClientMessage::NpcAnswer {
                        token,
                        choice,
                        pick: None,
                    })
                }) {
                    if let Some(popup) = &mut self.nqp.dialogue.popup {
                        popup.fade_started = Some(self.time.now);
                    }
                    if let Some(next) = next {
                        self.enqueue_helper_row(next);
                    }
                }
            }
        }
        let Some(active) = &self.nqp.dialogue.active else {
            return;
        };
        let name = active.content.name();
        let escaped = escape == Some(active.window);
        if (escaped
            && name != STORY
            && (name != PROMPT || self.content.profile.bool("nqp.prompt.escape").unwrap_or(true)))
            || self.nqp_clicked(frame, name, "btn_close")
            || self.nqp_clicked(frame, name, "btn_hide")
            || self.nqp_clicked(frame, name, "group_bottom/btn_close")
            || (name == PROMPT && self.nqp_clicked(frame, name, "btn_cancel"))
        {
            self.close_nqp_dialogue(true);
            return;
        }
        if let Content::Prompt {
            token, kind, limits, ..
        } = &active.content
        {
            let Some(node) = self.nqp_control(name, "edit_value") else {
                return;
            };
            if self.nqp_clicked(frame, name, "btn_ok") || frame.events.contains(&UiEvent::Submit { node }) {
                let value = self
                    .ui
                    .windows
                    .window(active.window)
                    .and_then(|window| window.tree.node(node))
                    .and_then(|node| node.text.as_deref())
                    .unwrap_or_default();
                if let Some((number, text)) = prompt_answer(*kind, *limits, value)
                    && self.nqp_send(ClientMessage::NpcPromptAnswer {
                        token: *token,
                        number,
                        text,
                    })
                {
                    self.close_nqp_dialogue(false);
                }
            }
            return;
        }
        let action = if matches!(name, STORY | "quest_viewer") {
            (0..2)
                .find(|index| {
                    let role = if name == STORY {
                        format!("btn_{index}")
                    } else {
                        format!("group_bottom/btn_menu_{index}")
                    };
                    self.nqp_clicked(frame, name, &role)
                })
                .map(Button::Choice)
        } else if let Some(button) = active
            .targets
            .iter()
            // NQP-028 (Q-2143): text targets do not take the press, so a click on the edge two text rows share
            // reaches both; the row drawn above, the later one, takes it.
            .rev()
            .find_map(|&(node, button)| frame.events.contains(&UiEvent::Click { node }).then_some(button))
            .or_else(|| self.nqp_pager_key(frame, active))
        {
            Some(button)
        } else {
            active.buttons.iter().enumerate().find_map(|(index, button)| {
                self.nqp_clicked(frame, name, &menu_roles(name == TALK, index).1)
                    .then_some(*button)
            })
        };
        match action {
            Some(Button::Previous | Button::Next) => {
                if let Some(active) = &mut self.nqp.dialogue.active {
                    active.page = if action == Some(Button::Previous) {
                        active.page.saturating_sub(1)
                    } else {
                        active.page + 1
                    };
                    self.draw_nqp_dialogue();
                }
            }
            Some(Button::Choice(choice)) => {
                let request = match &active.content {
                    Content::Dialogue(dialog) if choice < dialog.choices.len() => {
                        let pick = self.nqp.quests.pick();
                        if choice == 0 && dialog.style == DialogStyle::ViewerPick && pick.is_none() {
                            self.nqp_info(self.nqp_text("quests.pick_first", &[]), 0xffff_ffff);
                            return;
                        }
                        let Some(token) = dialog.token else { return };
                        ClientMessage::NpcAnswer {
                            token,
                            choice: choice as u8,
                            pick: (dialog.style == DialogStyle::ViewerPick && choice == 0)
                                .then_some(pick)
                                .flatten(),
                        }
                    }
                    Content::List { npc, choices, .. } => {
                        let Some((quest, _)) = choices.get(choice) else {
                            return;
                        };
                        ClientMessage::NpcQuestChoose {
                            npc: *npc,
                            quest: *quest,
                        }
                    }
                    _ => return,
                };
                let story = name == STORY;
                if self.nqp_send(request) {
                    if story {
                        self.nqp.dialogue.active = None;
                        self.fade_nqp_story();
                    } else {
                        self.close_nqp_dialogue(false);
                    }
                }
            }
            None => {}
        }
    }
}

/// The layout node a live node was built from, found by its control ID path.
fn layout_node<'a>(
    tree: &cs_ui::tree::UiTree,
    root: &'a cs_formats::layout::LayoutNode,
    node: NodeId,
) -> Option<&'a cs_formats::layout::LayoutNode> {
    let mut path = Vec::new();
    let mut at = tree.node(node)?;
    while let Some(parent) = at.parent() {
        path.push(at.control_id.as_str());
        at = tree.node(parent)?;
    }
    path.into_iter().rev().try_fold(root, |layout, id| {
        layout.children.iter().rev().find(|child| child.id == id)
    })
}

/// The control IDs from below `ancestor` down to `node`: empty for `ancestor` itself, `None` outside it.
fn path_below(tree: &cs_ui::tree::UiTree, ancestor: NodeId, node: Option<NodeId>) -> Option<Vec<String>> {
    let mut at = node?;
    let mut path = Vec::new();
    while at != ancestor {
        let current = tree.node(at)?;
        path.push(current.control_id.clone());
        at = current.parent()?;
    }
    path.reverse();
    Some(path)
}

/// Writes a row's label into this control only (NQP-028), from its first line.
fn write_label(tree: &mut cs_ui::tree::UiTree, node: NodeId, text: &str) {
    if let Some(control) = tree.node_mut(node) {
        control.text = Some(text.to_owned());
        if let cs_ui::controls::ControlState::Text(state) = &mut control.control {
            state.spans = None;
            state.first_line = 0;
        }
    }
    super::set_button_labels(tree, node, text);
}

fn clear_control_ids(tree: &mut cs_ui::tree::UiTree, root: NodeId) {
    let mut pending = vec![root];
    while let Some(id) = pending.pop() {
        if let Some(node) = tree.node_mut(id) {
            node.control_id.clear();
            pending.extend_from_slice(node.children());
        }
    }
}

fn offset(
    [left, top, right, bottom]: cs_formats::layout::Rect,
    [x, y]: [i32; 2],
) -> cs_formats::layout::Rect {
    [left + x, top + y, right + x, bottom + y]
}

/// Moves a placed subtree by `delta` px.
fn shift_placed(tree: &mut cs_ui::tree::UiTree, root: NodeId, delta: [i32; 2]) {
    let mut pending = vec![root];
    while let Some(id) = pending.pop() {
        if let Some(node) = tree.node_mut(id) {
            node.rect = offset(node.rect, delta);
            node.hit = node.hit.map(|rect| offset(rect, delta));
            node.drag = node.drag.map(|rect| offset(rect, delta));
            pending.extend_from_slice(node.children());
        }
    }
}

impl FrontRuntime {
    /// NQP-029: on a focused paged talk, Left and Right turn the page (with 2 or more pages) and Enter clicks the
    /// first shown control of `enter`.
    fn nqp_pager_key(&self, frame: &UiFrame, active: &Active) -> Option<Button> {
        use cs_ui::input::{ButtonState, KeyboardEvent, LogicalKey, NamedKey};
        if active.talk_pages == 0 || self.ui.windows.focused() != Some(active.window) {
            return None;
        }
        let pressed = |wanted| {
            frame.unhandled_keyboard.iter().any(|event| {
                matches!(event, KeyboardEvent::Key(key)
                    if key.state == ButtonState::Pressed && !key.repeat && !key.synthetic
                        && key.logical == LogicalKey::Named(wanted))
            })
        };
        if active.talk_pages >= 2 {
            if pressed(NamedKey::ArrowLeft) && active.page > 0 {
                return Some(Button::Previous);
            }
            if pressed(NamedKey::ArrowRight) && active.page + 1 < active.talk_pages {
                return Some(Button::Next);
            }
        }
        if !super::enter(frame) {
            return None;
        }
        self.nqp_pager()?.enter.iter().find_map(|id| {
            let node = self.nqp_control(TALK, id)?;
            active
                .targets
                .iter()
                .find_map(|&(target, button)| (target == node).then_some(button))
        })
    }
}

fn menu_roles(talk: bool, index: usize) -> (String, String) {
    if talk {
        (format!("group_{index}"), format!("btn_normal_{index}"))
    } else {
        (format!("group_menu_{index}"), format!("btn_{index}"))
    }
}

fn prompt_answer(
    kind: PromptKind,
    (min, max, max_len): (i64, i64, u8),
    value: &str,
) -> Option<(Option<i64>, Option<String>)> {
    match kind {
        PromptKind::Number => {
            let number = value.parse().ok()?;
            (value.len() <= 20 && (min..=max).contains(&number)).then_some((Some(number), None))
        }
        PromptKind::Text => {
            (!value.is_empty() && value.len() <= usize::from(max_len)).then(|| (None, Some(value.to_owned())))
        }
    }
}

impl FrontRuntime {
    fn enqueue_popup(&mut self, dialog: Dialog) {
        let at = self
            .nqp
            .dialogue
            .queue
            .partition_point(|other| other.priority <= dialog.priority);
        self.nqp.dialogue.queue.insert(at, dialog);
    }

    /// The events of the queued and shown helper messages, in queue order, the shown one last.
    #[cfg(test)]
    pub(super) fn queued_helper_events(&self) -> Vec<String> {
        self.queued_helper_dialogs()
            .filter_map(|dialog| dialog.event.clone())
            .collect()
    }

    /// The `helper_messages` rows queued and shown, in the same order.
    #[cfg(test)]
    pub(super) fn queued_helper_messages(&self) -> Vec<u32> {
        self.queued_helper_dialogs()
            .filter_map(|dialog| dialog.helper_message)
            .collect()
    }

    #[cfg(test)]
    fn queued_helper_dialogs(&self) -> impl Iterator<Item = &Dialog> {
        self.nqp
            .dialogue
            .queue
            .iter()
            .chain(self.nqp.dialogue.popup.as_ref().map(|popup| &popup.dialog))
            .filter(|dialog| dialog.helper_message.is_some())
    }

    pub(super) fn clear_nqp_helper_queue(&mut self) {
        self.nqp.dialogue.milestones.clear();
        self.remove_nqp_helper_event(None);
    }

    fn remove_nqp_helper_event(&mut self, event: Option<&str>) {
        let matches = |dialog: &Dialog| {
            dialog.helper_message.is_some() && event.is_none_or(|name| dialog.event.as_deref() == Some(name))
        };
        self.nqp.dialogue.queue.retain(|dialog| !matches(dialog));
        if self
            .nqp
            .dialogue
            .popup
            .as_ref()
            .is_some_and(|popup| matches(&popup.dialog))
        {
            self.close_nqp_popup(None);
        }
        if let Some(id) = self.familiar_speech_row()
            && event.is_none_or(|name| self.helper_event(id) == Some(name))
        {
            self.clear_own_familiar_speech();
        }
    }

    fn helper_event(&self, id: u32) -> Option<&str> {
        match self.content.tables.get("helper_messages")?.get(id)?.get("event") {
            Some(Value::Str(event)) => Some(event),
            _ => None,
        }
    }

    fn prepare_nqp_helper_event(&mut self, event: &str) -> bool {
        use crate::m10::{field, profile_str};
        let removals: Vec<_> = self
            .content
            .profile
            .list("nqp.helper.removes")
            .unwrap_or_default()
            .iter()
            .filter_map(|row| {
                if field(row, "event").and_then(profile_str) != Some(event) {
                    return None;
                }
                field(row, "removes").and_then(profile_str).map(str::to_owned)
            })
            .collect();
        for removes in removals {
            self.remove_nqp_helper_event(Some(&removes));
        }
        if !self.nqp_helper_allowed() {
            return false;
        }
        let listed = |name| {
            self.content
                .profile
                .list(name)
                .unwrap_or_default()
                .iter()
                .any(|value| profile_str(value) == Some(event))
        };
        let muted = self
            .settings
            .value("helper.mute_messages")
            .and_then(toml::Value::as_bool)
            == Some(true);
        if muted && !listed("nqp.helper.always") {
            return false;
        }
        let contains_event = |dialog: &Dialog| dialog.event.as_deref() == Some(event);
        !listed("nqp.helper.once_queued")
            || !(self.nqp.dialogue.queue.iter().any(contains_event)
                || self
                    .nqp
                    .dialogue
                    .popup
                    .as_ref()
                    .is_some_and(|popup| contains_event(&popup.dialog))
                || self
                    .familiar_speech_row()
                    .is_some_and(|id| self.helper_event(id) == Some(event)))
    }

    pub(crate) fn enqueue_helper_event(&mut self, event: &str, key: Option<i32>) {
        if self.familiar_event_withheld(event) || !self.prepare_nqp_helper_event(event) {
            return;
        }
        let candidates: Vec<_> = self
            .content
            .tables
            .get("helper_messages")
            .into_iter()
            .flat_map(|table| table.rows())
            .filter(|row| {
                matches!(row.get("event"), Some(Value::Str(name)) if name == event)
                    && key.is_none_or(
                        |key| matches!(row.get("key"), Some(Value::Int(value)) if value == i64::from(key)),
                    )
                    && self.helper_filters(*row)
            })
            .filter_map(|row| match row.get("id") {
                Some(Value::UInt(id)) => Some(id as u32),
                _ => None,
            })
            .collect();
        let index = if candidates.len() > 1 {
            self.hud
                .as_mut()
                .map_or(0, |hud| hud.random.integer(candidates.len() as u32) as usize)
        } else {
            0
        };
        if let Some(&id) = candidates.get(index) {
            self.enqueue_helper_row(id);
        }
    }

    fn helper_filters(&self, row: cs_formats::table::RowRef<'_>) -> bool {
        let Some(player) = &self.player else { return false };
        let player_zone = player.zone;
        let player = &player.character.summary;
        let range = |field, value: Option<u64>, wrap| {
            let Some(Value::List(values)) = row.get(field) else {
                return true;
            };
            let [Value::UInt(min), Value::UInt(max)] = values.as_slice() else {
                return false;
            };
            (*min == 0 && *max == 0)
                || value.is_some_and(|value| {
                    if wrap && min > max {
                        value >= *min || value <= *max
                    } else {
                        (*min..=*max).contains(&value)
                    }
                })
        };
        let wall_clock = self.nqp.clock.map(|clock| clock.weekday_hour(self.time.now));
        (!matches!(row.get("speaker"), Some(Value::Enum { name: "pet", .. }))
            || self.familiar_speaker(row).is_some())
            && !matches!(row.get("nations"), Some(Value::List(nations))
                if !nations.is_empty() && !nations.contains(&Value::UInt(u64::from(player.nation))))
            && !matches!(row.get("zone"), Some(Value::UInt(zone)) if zone != 0 && zone != u64::from(player_zone))
            && range("levels", Some(u64::from(player.level)), false)
            && range("hours", wall_clock.map(|(_, hour)| hour), true)
            && !matches!(row.get("weekday"), Some(Value::UInt(day)) if day < 7
                && Some(day) != wall_clock.map(|(weekday, _)| weekday))
    }

    fn enqueue_helper_row(&mut self, id: u32) {
        let Some(row) = self
            .content
            .tables
            .get("helper_messages")
            .and_then(|table| table.get(id))
        else {
            return;
        };
        let Some(Value::Text(text)) = row.get("text") else {
            return;
        };
        let nation = self
            .player
            .as_ref()
            .map_or(0, |player| player.character.summary.nation);
        let portraits = match row.get("portraits") {
            Some(Value::List(rows)) => rows,
            _ => Vec::new(),
        };
        let portrait = [nation, 0]
            .into_iter()
            .find_map(|nation| {
                portraits.iter().find_map(|row| {
                    let mut fields = row.record_fields()?;
                    let Some(Value::UInt(country)) =
                        fields.find_map(|(field, value)| (field == "nation").then_some(value))
                    else {
                        return None;
                    };
                    if *country != u64::from(nation) {
                        return None;
                    }
                    match row
                        .record_fields()?
                        .find_map(|(field, value)| (field == "portrait").then_some(value))
                    {
                        Some(Value::UInt(portrait)) => Some(*portrait as u32),
                        _ => None,
                    }
                })
            })
            .unwrap_or_default();
        let mut choices = Vec::new();
        let mut follow = Vec::new();
        if let Some(Value::List(answers)) = row.get("answers") {
            for answer in answers {
                let Some(fields) = answer.record_fields() else {
                    continue;
                };
                let (mut label, mut next) = (None, 0);
                for (field, value) in fields {
                    match (field, value) {
                        ("label", Value::Text(text)) => label = Some(self.nqp_personal(text, &[])),
                        ("next", Value::UInt(id)) => next = *id as u32,
                        _ => {}
                    }
                }
                if let Some(label) = label {
                    choices.push(label);
                    follow.push(next);
                }
            }
        }
        let max = self
            .content
            .profile
            .float("nqp.popup.max_time_helper")
            .unwrap_or(30.0);
        let duration = match row.get("time") {
            Some(Value::F32(seconds)) if seconds > 0.0 => f64::from(seconds).min(max),
            _ => max,
        };
        let priority = match row.get("priority") {
            Some(Value::UInt(priority)) => priority as u8,
            _ => 5,
        };
        let event = match row.get("event") {
            Some(Value::Str(event)) => Some(event.to_owned()),
            _ => None,
        };
        let sound = match row.get("sound") {
            Some(Value::UInt(id)) if id > 0 => Some(id as u32),
            _ => None,
        };
        let dialog = Dialog {
            helper_message: Some(id),
            token: None,
            style: DialogStyle::Popup,
            window: POPUP.into(),
            title: String::new(),
            body: self.nqp_personal(text, &[]),
            spans: self.nqp_spans(text, &[]),
            pages: Vec::new(),
            portrait,
            choices,
            quest: None,
            duration,
            priority,
            event,
            follow,
            sound,
        };
        self.enqueue_popup(dialog);
    }

    pub(crate) fn nqp_milestone(&mut self) {
        let Some(player) = &self.player else { return };
        let current = (
            u64::from(player.character.summary.level),
            player.character.experience,
        );
        let passed: Vec<_> = self
            .content
            .tables
            .get("helper_messages")
            .into_iter()
            .flat_map(|table| table.rows())
            .filter_map(|row| {
                let (
                    Some(Value::Str("milestone")),
                    Some(Value::UInt(id)),
                    Some(Value::List(levels)),
                    Some(Value::UInt(experience)),
                ) = (
                    row.get("event"),
                    row.get("id"),
                    row.get("levels"),
                    row.get("experience"),
                )
                else {
                    return None;
                };
                let [Value::UInt(level), _] = levels.as_slice() else {
                    return None;
                };
                let id = id as u32;
                ((*level, experience) <= current
                    && !self.nqp.dialogue.milestones.contains(&id)
                    && self.helper_filters(row))
                .then_some((id, matches!(row.get("suppressed"), Some(Value::Bool(true)))))
            })
            .collect();
        self.nqp
            .dialogue
            .milestones
            .extend(passed.iter().map(|(id, _)| *id));
        if let Some((id, false)) = passed.into_iter().max_by_key(|(id, _)| *id)
            && self.prepare_nqp_helper_event("milestone")
        {
            self.enqueue_helper_row(id);
        }
    }
    pub(in crate::front) fn nqp_chat_keyword(&mut self, text: &str) {
        let text = text.to_lowercase();
        let rows: Vec<_> = self
            .content
            .tables
            .get("helper_keywords")
            .into_iter()
            .flat_map(|table| table.rows())
            .filter_map(|row| {
                let (Some(Value::Str(word)), Some(Value::Int(key)), Some(Value::UInt(chance))) =
                    (row.get("word"), row.get("key"), row.get("chance"))
                else {
                    return None;
                };
                text.contains(&word.to_lowercase())
                    .then_some((key as i32, chance as u32))
            })
            .collect();
        let Some(hud) = &mut self.hud else { return };
        let keys: Vec<_> = rows
            .into_iter()
            .filter_map(|(key, chance)| (hud.random.integer(100) < chance).then_some(key))
            .collect();
        if let Some(&key) = keys.get(hud.random.integer(keys.len().max(1) as u32) as usize) {
            self.enqueue_helper_event("chat_keyword", Some(key));
        }
    }
}

impl FrontRuntime {
    pub(super) fn start_nqp_intro(&mut self) {
        if std::mem::replace(&mut self.nqp.dialogue.intro_checked, true) {
            return;
        }
        if self.nqp_story_running() || self.nqp.dialogue.active.is_some() {
            return;
        }
        use crate::m10::{field, profile_str};
        use cs_profile::ProfileValue;
        let Some(row) = self.content.profile.get("nqp.intro") else {
            return;
        };
        let Some(ProfileValue::Int(quest)) = field(row, "quest") else {
            return;
        };
        if self.nqp.quests.record(*quest as u32).is_some() {
            return;
        }
        let string = |key| field(row, key).and_then(profile_str);
        let (Some(text), Some(left), Some(right)) = (string("text"), string("left"), string("right")) else {
            return;
        };
        let (Some(ProfileValue::Float(rate)), Some(ProfileValue::Float(hold))) =
            (field(row, "rate"), field(row, "hold"))
        else {
            return;
        };
        let text = self.nqp_personal(text, &[]);
        let mut units = Vec::new();
        let mut rest = text.as_str();
        while !rest.is_empty() {
            if let Some(tail) = rest.strip_prefix("<br>") {
                units.push("<br>".to_owned());
                rest = tail;
            } else if let Some(ch) = rest.chars().next() {
                units.push(ch.to_string());
                rest = rest.get(ch.len_utf8()..).unwrap_or_default();
            }
        }
        self.nqp.dialogue.story_overlay = Some(Story::Intro {
            text: units,
            index: 0,
            elapsed: 0.0,
            rate: *rate as f32,
            remaining: *hold as f32,
            hold: *hold as f32,
            left: left.to_owned(),
            right: right.to_owned(),
            shown: false,
        });
    }

    fn show_nqp_story(&mut self, middle: bool, choices: bool) {
        self.remember_story_focus();
        let windows = STORY_WINDOWS.map(|name| self.nqp_window(name));
        if !choices {
            self.nqp_hidden(STORY, "txt_skip", false);
            for index in 0..2 {
                self.nqp_hidden(STORY, &format!("btn_{index}"), true);
                self.nqp_hidden(STORY, &format!("img_{index}"), true);
            }
        }
        for (index, id) in windows
            .into_iter()
            .enumerate()
            .filter_map(|(index, id)| id.map(|id| (index, id)))
        {
            if index == 1 && !middle {
                self.ui.windows.hide_immediately(id);
            } else if index == 2 {
                self.ui.windows.show_without_opening(id, true);
            } else {
                self.ui.windows.show_passive(id);
            }
        }
    }

    fn hide_nqp_story(&mut self) {
        self.nqp.dialogue.story_overlay = None;
        self.nqp.dialogue.story_closing = None;
        for name in STORY_WINDOWS {
            if let Some(id) = self.nqp_window(name) {
                self.ui.windows.hide_without_refocus(id);
            }
        }
    }

    fn fade_nqp_story(&mut self) {
        self.nqp.dialogue.story_closing = Some((self.time.now, 0.8));
    }

    pub(super) fn nqp_story_opacity(&self) -> [Option<(WindowId, f32)>; 3] {
        STORY_WINDOWS.map(|name| {
            let (start, duration) = self.nqp.dialogue.story_closing?;
            Some((
                self.nqp_window(name)?,
                if duration > 0.0 {
                    (1.0 - (self.time.now - start) / duration) as f32
                } else {
                    0.0
                },
            ))
        })
    }

    fn advance_nqp_story(&mut self) {
        if let Some((start, duration)) = self.nqp.dialogue.story_closing {
            if self.time.now - start >= duration {
                self.hide_nqp_story();
                if let Some(dialog) = self.nqp.dialogue.story_waiting.take() {
                    self.open_nqp_dialogue(Content::Dialogue(dialog));
                }
            }
            return;
        }
        let Some(mut story) = self.nqp.dialogue.story_overlay.take() else {
            return;
        };
        let mut done = false;
        match &mut story {
            Story::Intro {
                text,
                index,
                elapsed,
                rate,
                remaining,
                hold,
                left,
                right,
                shown,
            } => {
                if !*shown {
                    self.nqp_set_text("story_middle", "str_intro", String::new());
                    self.nqp_set_text("story_top", "str_story", String::new());
                    self.nqp_texture("story_middle", "img_left", Some(left.clone()));
                    self.nqp_texture("story_middle", "img_right", Some(right.clone()));
                    self.show_nqp_story(true, false);
                    *shown = true;
                } else {
                    *elapsed += self.time.dt;
                    *remaining -= self.time.dt;
                    if *elapsed >= *rate && *index < text.len() {
                        *elapsed = 0.0;
                        *index += 1;
                        self.nqp_set_text(
                            "story_middle",
                            "str_intro",
                            text.iter().take(*index).map(String::as_str).collect(),
                        );
                        if *index < text.len() {
                            *remaining = *hold;
                        }
                    }
                    done = *remaining <= 0.0;
                }
            }
        }
        self.nqp.dialogue.story_overlay = Some(story);
        if done {
            self.fade_nqp_story();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_nqp_03_menu_pages_keep_wire_indices() {
        for count in [1, 2, 10] {
            assert_eq!(
                buttons(count, 10, 0),
                (0..count).map(Button::Choice).collect::<Vec<_>>()
            );
        }
        for count in [11, 12] {
            assert_eq!(buttons(count, 10, 0).last(), Some(&Button::Next));
            assert_eq!(
                buttons(count, 10, 1),
                [Button::Previous]
                    .into_iter()
                    .chain((10..count).map(Button::Choice))
                    .collect::<Vec<_>>()
            );
        }
        assert_eq!(
            buttons(12, 4, 1),
            [
                Button::Previous,
                Button::Choice(4),
                Button::Choice(5),
                Button::Choice(6),
                Button::Choice(7),
                Button::Next
            ]
        );
    }

    use crate::session::npc::NpcQuest;

    /// `npc_dialogue_menu` with a title, text, portrait image and 14 choice groups, each holding its button.
    fn menu_layout() -> String {
        let mut layout = String::from(
            "[[root.children]]\nid='txt_title'\nkind='text'\nrect=[0,0,200,16]\nfont={role='ui',size=12}\n\
             [[root.children]]\nid='txt_talk'\nkind='text'\nrect=[0,16,200,40]\nfont={role='ui',size=12}\n\
             [[root.children]]\nid='img_npc'\nkind='image'\nrect=[200,0,240,40]\n",
        );
        for index in 0..14 {
            let top = 40 + index * 16;
            layout.push_str(&format!(
                "[[root.children]]\nkind='window'\nid='group_menu_{index}'\nrect=[0,{top},200,{}]\n\
                 [[root.children.children]]\nkind='button'\nid='btn_{index}'\nrect=[0,0,160,16]\n",
                top + 16
            ));
        }
        layout
    }

    /// A runtime with quests 1 to 40 (titled `Q<id>`, `list_order` falling as the id rises), quest 41 whose title is
    /// empty, portrait 3 and the menu window open.
    fn menu_front() -> FrontRuntime {
        menu_front_with(&menu_layout())
    }

    /// [`menu_front`] with the window layout `layout`.
    fn menu_front_with(layout: &str) -> FrontRuntime {
        let quests: String = (1..=41)
            .map(|id| format!("[[row]]\nid={id}\ntitle='fx.q{id}'\nlist_order={}\n", 100 - id))
            .collect();
        let strings: String = (1..=40)
            .map(|id| format!("'fx.q{id}'='Q{id}'\n"))
            .chain(["'fx.q41'=''\n'fx.greet'='Pick one'\n".to_owned()])
            .collect();
        let (mut front, _) = super::super::helper_tests::front_with(
            "",
            "[nqp.quests]\nskip_single=false",
            &[
                ("quests", quests.as_str()),
                ("portraits", "[[row]]\nid=3\nfirst='tex/portrait-list.ktx2'\n"),
            ],
            &[(MENU, layout)],
            &strings,
        );
        front.ui.windows.create(MENU, 1).unwrap();
        front
    }

    fn quest_list(npc: EntityId, quests: &[u32], extra: &[u32]) -> ServerMessage {
        let entries = |ids: &[u32]| {
            ids.iter()
                .map(|&quest| NpcQuest { quest, status: None })
                .collect::<Vec<_>>()
        };
        ServerMessage::NpcQuestList {
            npc,
            title: None,
            text: cs_formats::strings::StringId("fx.greet".into()),
            args: vec![],
            quests: entries(quests),
            more: false,
            extra: entries(extra),
            portrait: 0,
        }
    }

    /// [`quest_list`] with the trailing `portrait` (Q-1938).
    fn quest_list_with_portrait(npc: EntityId, quests: &[u32], portrait: u32) -> ServerMessage {
        let mut list = quest_list(npc, quests, &[]);
        if let ServerMessage::NpcQuestList { portrait: field, .. } = &mut list {
            *field = portrait;
        }
        list
    }

    /// The shown menu choices' labels, in button order.
    fn labels(front: &FrontRuntime) -> Vec<String> {
        let window = front.ui.windows.window(front.nqp_window(MENU).unwrap()).unwrap();
        (0..14)
            .filter_map(|index| {
                let group = front.nqp_control(MENU, &format!("group_menu_{index}"))?;
                let button = front.nqp_control(MENU, &format!("btn_{index}"))?;
                let shown = !window.tree.node(group)?.hidden;
                let label = window.tree.node(button)?.text.clone().unwrap_or_default();
                shown.then_some(label)
            })
            .collect()
    }

    /// The `img_npc` texture, when shown.
    fn portrait(front: &FrontRuntime) -> Option<String> {
        let window = front.ui.windows.window(front.nqp_window(MENU).unwrap()).unwrap();
        let node = window
            .tree
            .node(front.nqp_control(MENU, "img_npc").unwrap())
            .unwrap();
        match &node.kind {
            NodeKind::Image { texture, .. } if !node.hidden => texture.clone(),
            _ => None,
        }
    }

    /// Clicks the menu's `btn_<index>`.
    fn click(front: &mut FrontRuntime, index: usize) {
        let node = front.nqp_control(MENU, &format!("btn_{index}")).unwrap();
        let frame = UiFrame {
            events: vec![UiEvent::Click { node }],
            ..Default::default()
        };
        front.nqp_dialogue_input(&frame, None);
    }

    fn titles(ids: impl IntoIterator<Item = u32>) -> Vec<String> {
        ids.into_iter().map(|id| format!("Q{id}")).collect()
    }

    /// REF-020A (Q-1828): a quest list addressed to no NPC shows the replay setup's portrait; without one, or for a
    /// list at an NPC, `img_npc` stays empty as before.
    #[test]
    fn q1828_npcless_list_shows_the_replay_portrait_only_when_set() {
        let mut front = menu_front();
        front.observe_nqp_dialogue(&quest_list(0, &[1, 2], &[]));
        assert_eq!(portrait(&front), None);
        front.set_replay_list_portrait(Some(3));
        front.observe_nqp_dialogue(&quest_list(0, &[1, 2], &[]));
        assert_eq!(portrait(&front).as_deref(), Some("tex/portrait-list.ktx2"));
        front.observe_nqp_dialogue(&quest_list(12, &[1, 2], &[]));
        assert_eq!(portrait(&front), None);
        front.set_replay_list_portrait(None);
        front.observe_nqp_dialogue(&quest_list(0, &[1, 2], &[]));
        assert_eq!(portrait(&front), None);
    }

    /// NQP-027 (Q-1938): a quest list without a portrait (0, or absent) shows the layout's own `img_npc` image; with
    /// one, that portrait. The list addressed to no NPC without a replay portrait does the same.
    #[test]
    fn q1938_quest_list_without_a_portrait_shows_the_layouts_own_image() {
        let layout = menu_layout().replace(
            "id='img_npc'\nkind='image'\n",
            "id='img_npc'\nkind='image'\ntexture='tex/layout-npc.ktx2'\n",
        );
        let mut front = menu_front_with(&layout);
        front.observe_nqp_dialogue(&quest_list_with_portrait(12, &[1, 2], 0));
        assert_eq!(portrait(&front).as_deref(), Some("tex/layout-npc.ktx2"));
        front.observe_nqp_dialogue(&quest_list_with_portrait(12, &[1, 2], 3));
        assert_eq!(portrait(&front).as_deref(), Some("tex/portrait-list.ktx2"));
        front.observe_nqp_dialogue(&quest_list_with_portrait(0, &[1, 2], 0));
        assert_eq!(portrait(&front).as_deref(), Some("tex/layout-npc.ktx2"));
    }

    /// NQP-027 (Q-1938): a quest list at an NPC shows its `portrait` in `img_npc` as NQP-024 does; 0 or an unknown
    /// id leaves `img_npc` empty, and the replay setup's portrait (Q-1828) does not apply to it.
    #[test]
    fn q1938_npc_quest_list_shows_its_portrait() {
        let mut front = menu_front();
        front.observe_nqp_dialogue(&quest_list_with_portrait(12, &[1, 2], 3));
        assert_eq!(portrait(&front).as_deref(), Some("tex/portrait-list.ktx2"));
        front.observe_nqp_dialogue(&quest_list_with_portrait(12, &[1, 2], 0));
        assert_eq!(portrait(&front), None);
        front.observe_nqp_dialogue(&quest_list_with_portrait(12, &[1, 2], 99));
        assert_eq!(portrait(&front), None);
        front.set_replay_list_portrait(Some(3));
        front.observe_nqp_dialogue(&quest_list_with_portrait(12, &[1, 2], 0));
        assert_eq!(portrait(&front), None);
        // The list addressed to no NPC keeps the replay setup's portrait.
        front.observe_nqp_dialogue(&quest_list_with_portrait(0, &[1, 2], 0));
        assert_eq!(portrait(&front).as_deref(), Some("tex/portrait-list.ktx2"));
    }

    /// The `img_npc` frame `index`'s texture and normalised uv as drawn: the uv divided by `size`, the texture's
    /// level-0 size, when it counts texels.
    fn frame_drawn(front: &FrontRuntime, index: usize, size: [u32; 2]) -> (Option<String>, [f32; 4]) {
        let window = front.ui.windows.window(front.nqp_window(MENU).unwrap()).unwrap();
        let image = front.nqp_control(MENU, "img_npc").unwrap();
        let frame = window.tree.node(image).unwrap().children()[index];
        let quad = window.tree.image_quad(frame, u32::MAX).unwrap();
        let [width, height] = size.map(|side| side as f32);
        let uv = match quad.texture {
            cs_ui::draw::UiTexture::MappedAsset { .. } => quad.uv,
            _ => {
                let [u0, v0, u1, v1] = quad.uv;
                [u0 / width, v0 / height, u1 / width, v1 / height]
            }
        };
        (quad.texture.asset_id().map(str::to_owned), uv)
    }

    /// LAY-022 (Q-1942): an animated `img_npc` whose two frames are authored with 256 × 256 textures, the first drawn
    /// whole and the second's left half, shows a smaller or larger portrait the same way: each frame keeps its uv's
    /// fraction of its authored texture, so the portrait fills the rect rather than repeating. A list without a
    /// portrait puts each frame's own texture back, drawn with its authored texels.
    #[test]
    fn q1942_animated_portrait_frames_keep_their_authored_fraction() {
        let layout = menu_layout().replace(
            "id='img_npc'\nkind='image'\nrect=[200,0,240,40]\n",
            "id='img_npc'\nkind='image'\nrect=[200,0,456,256]\nanimated=true\nfps=2\n\
             [[root.children.children]]\nkind='image'\nrect=[0,0,256,256]\ntexture='tex/frame-a.ktx2'\n\
             uv=[0,0,256,256]\n\
             [[root.children.children]]\nkind='image'\nrect=[0,0,256,256]\ntexture='tex/frame-b.ktx2'\n\
             uv=[0,0,128,256]\n",
        );
        let mut front = menu_front_with(&layout);
        front.content.image_sizes = std::sync::Arc::new(
            [("tex/frame-a.ktx2", [256, 256]), ("tex/frame-b.ktx2", [256, 256])]
                .map(|(id, size)| (id.to_owned(), size))
                .into(),
        );
        let portrait = Some("tex/portrait-list.ktx2".to_owned());
        // The portrait's own size does not matter: the same fraction fills the rect, smaller or larger.
        for size in [[64, 64], [512, 1024]] {
            front.observe_nqp_dialogue(&quest_list_with_portrait(12, &[1, 2], 3));
            assert_eq!(
                frame_drawn(&front, 0, size),
                (portrait.clone(), [0.0, 0.0, 1.0, 1.0])
            );
            assert_eq!(
                frame_drawn(&front, 1, size),
                (portrait.clone(), [0.0, 0.0, 0.5, 1.0])
            );
        }
        front.observe_nqp_dialogue(&quest_list_with_portrait(12, &[1, 2], 0));
        let window = front.ui.windows.window(front.nqp_window(MENU).unwrap()).unwrap();
        let image = front.nqp_control(MENU, "img_npc").unwrap();
        assert!(!window.tree.node(image).unwrap().hidden);
        for (index, texture, uv) in [
            (0, "tex/frame-a.ktx2", [0.0, 0.0, 256.0, 256.0]),
            (1, "tex/frame-b.ktx2", [0.0, 0.0, 128.0, 256.0]),
        ] {
            let frame = window.tree.node(image).unwrap().children()[index];
            let quad = window.tree.image_quad(frame, u32::MAX).unwrap();
            assert_eq!(
                (quad.texture, quad.uv),
                (cs_ui::draw::UiTexture::Asset(texture.into()), uv)
            );
        }
    }

    /// NQP-027 (Q-1828): `extra` follows `quests`, so a list of 64 entries (repeats included) pages ten at a time
    /// through seven pages; Next page shows only while entries remain, and every list keeps the server's order
    /// although `list_order` falls as the id rises (Q-2199).
    #[test]
    fn q1828_extra_entries_follow_quests_and_page_ten_at_a_time() {
        let mut front = menu_front();
        let quests: Vec<u32> = (1..=32).collect();
        let extra: Vec<u32> = (33..=40).chain(33..=40).chain(1..=16).collect();
        front.observe_nqp_dialogue(&quest_list(0, &quests, &extra));
        let all: Vec<u32> = quests.iter().chain(&extra).copied().collect();
        assert_eq!(all.len(), 64);
        let next = front.nqp_text("quests.menu.next", &[]);
        let previous = front.nqp_text("quests.menu.previous", &[]);
        for page in 0..7 {
            let shown = labels(&front);
            let start = page * 10;
            let end = (start + 10).min(all.len());
            let mut expected = Vec::new();
            if page > 0 {
                expected.push(previous.clone());
            }
            expected.extend(titles(all[start..end].iter().copied()));
            if end < all.len() {
                expected.push(next.clone());
            }
            assert_eq!(shown, expected, "page {page}");
            if page < 6 {
                click(&mut front, shown.len() - 1);
            }
        }
        // The last page (4 entries) offers no Next page.
        assert!(!labels(&front).contains(&next));
        // At an NPC too the list keeps the order received, although `list_order` falls as the id rises (Q-2199).
        front.observe_nqp_dialogue(&quest_list(12, &[1, 2, 3], &[]));
        assert_eq!(labels(&front), titles([1, 2, 3]));
    }

    /// NQP-027 (Q-1828): a page that ends the list offers no Next page, also when it is full.
    #[test]
    fn q1828_a_full_last_page_offers_no_next_page() {
        let mut front = menu_front();
        let quests: Vec<u32> = (1..=20).collect();
        front.observe_nqp_dialogue(&quest_list(0, &quests, &[]));
        let next = front.nqp_text("quests.menu.next", &[]);
        assert_eq!(labels(&front).last(), Some(&next));
        click(&mut front, 10);
        let mut expected = vec![front.nqp_text("quests.menu.previous", &[])];
        expected.extend(titles(11..=20));
        assert_eq!(labels(&front), expected);
    }

    use cs_ui::tree::ButtonVisual;

    struct Platform;

    impl cs_ui::UiPlatform for Platform {
        fn set_ime_allowed(&mut self, _allowed: bool) {}
        fn set_ime_purpose(&mut self, _purpose: cs_ui::ImePurpose) {}
        fn set_ime_cursor_area(&mut self, _rect: cs_formats::layout::Rect) {}
        fn clipboard_text(&mut self) -> Option<String> {
            None
        }
        fn set_clipboard_text(&mut self, _text: &str) {}
        fn set_cursor_shape(&mut self, _shape: cs_ui::CursorShape) {}
    }

    /// One frame of mouse passes through the window walk with the cursor at `point`; its clicks reach the dialogue.
    fn pass(front: &mut FrontRuntime, [x, y]: [f64; 2], left: cs_ui::input::MouseButtonState) -> UiFrame {
        let input = cs_ui::input::UiInput {
            cursor: Some(cs_ui::input::CursorPosition { x, y }),
            left,
            ..Default::default()
        };
        let frame = front.ui.frame_sampled(
            input,
            std::time::Duration::ZERO,
            &mut Platform,
            &mut front.controls,
        );
        front.nqp_dialogue_input(&frame, None);
        frame
    }

    const ROW_HOVER: &str = "sound/row.ogg";

    fn row_hover() -> UiEvent {
        UiEvent::PlaySound {
            asset: ROW_HOVER.into(),
        }
    }

    /// The centre of a node and its visual.
    fn button_at(front: &FrontRuntime, name: &str, node: NodeId) -> ([f64; 2], ButtonVisual) {
        let window = front.ui.windows.window(front.nqp_window(name).unwrap()).unwrap();
        let node = window.tree.node(node).unwrap();
        let [l, t, r, b] = node.rect;
        (
            [f64::from(l + r) / 2.0, f64::from(t + b) / 2.0],
            node.button_visual,
        )
    }

    /// The centre of the menu's `btn_<index>` and its visual.
    fn menu_row(front: &FrontRuntime, index: usize) -> ([f64; 2], ButtonVisual) {
        button_at(
            front,
            MENU,
            front.nqp_control(MENU, &format!("btn_{index}")).unwrap(),
        )
    }

    /// [`menu_front`] whose row buttons play [`ROW_HOVER`], on page 1 of quests 1 to 35: Previous, Q11 to Q20 and
    /// Next, as on page 2, so the rows keep their places as the page turns.
    fn paged_menu() -> FrontRuntime {
        let layout = menu_layout().replace(
            "kind='button'\n",
            &format!("kind='button'\nsounds={{hover='{ROW_HOVER}'}}\n"),
        );
        let mut front = menu_front_with(&layout);
        let quests: Vec<u32> = (1..=35).collect();
        front.observe_nqp_dialogue(&quest_list(0, &quests, &[]));
        click(&mut front, 10);
        assert_eq!(labels(&front)[3], "Q13");
        front
    }

    /// NQP-022, NQP-028 (Q-2088): a page turn hides every row and its group before filling the next page, so the
    /// relabelled row under a resting cursor is normal after the turn; the next pass shows hover again, with its sound.
    #[test]
    fn nqp_028_q2088_a_page_turn_resets_the_row_under_a_resting_cursor() {
        let mut front = paged_menu();
        let (at, _) = menu_row(&front, 3);
        assert!(
            pass(&mut front, at, Default::default())
                .events
                .contains(&row_hover())
        );
        assert!(
            !pass(&mut front, at, Default::default())
                .events
                .contains(&row_hover())
        );
        assert_eq!(menu_row(&front, 3), (at, ButtonVisual::Hover));
        click(&mut front, 11);
        assert_eq!(labels(&front)[3], "Q23");
        assert_eq!(menu_row(&front, 3), (at, ButtonVisual::Normal));
        assert!(
            pass(&mut front, at, Default::default())
                .events
                .contains(&row_hover())
        );
        assert_eq!(menu_row(&front, 3), (at, ButtonVisual::Hover));
    }

    /// NQP-028, UIS-030 (Q-2041, Q-2088): the cursor goes from a hovered row onto Next and clicks it; Next, asked
    /// first, acts, so no pass sees the row's leave. The page turn sets the row back to normal all the same.
    #[test]
    fn nqp_028_q2088_a_row_whose_leave_was_missed_ends_normal_after_the_turn() {
        let mut front = paged_menu();
        let ((at, _), (next, _)) = (menu_row(&front, 3), menu_row(&front, 11));
        pass(&mut front, at, Default::default());
        let press = cs_ui::input::MouseButtonState {
            press: true,
            held: true,
            ..Default::default()
        };
        let release = cs_ui::input::MouseButtonState {
            release: true,
            ..Default::default()
        };
        pass(&mut front, next, press);
        assert_eq!(menu_row(&front, 3).1, ButtonVisual::Hover);
        pass(&mut front, next, release);
        assert_eq!(labels(&front)[3], "Q23");
        for point in [next, [1.0, 1.0]] {
            pass(&mut front, point, Default::default());
            assert_eq!(menu_row(&front, 3).1, ButtonVisual::Normal, "{point:?}");
        }
    }

    /// NQP-027 (Q-1828): a quest whose title is empty in the client's language stays listed, with an empty label.
    #[test]
    fn q1828_an_untitled_quest_is_listed_with_an_empty_label() {
        let mut front = menu_front();
        front.observe_nqp_dialogue(&quest_list(0, &[1, 41, 2], &[]));
        assert_eq!(labels(&front), ["Q1", "", "Q2"]);
    }

    #[test]
    fn t_nqp_03_prompt_checks_numeric_bounds_and_utf8_bytes() {
        assert_eq!(
            prompt_answer(PromptKind::Number, (-3, 2, 0), "-3"),
            Some((Some(-3), None))
        );
        assert_eq!(prompt_answer(PromptKind::Number, (-3, 2, 0), "3"), None);
        assert!(prompt_answer(PromptKind::Text, (0, 0, 2), "é").is_some());
        assert_eq!(prompt_answer(PromptKind::Text, (0, 0, 2), "éé"), None);
    }

    use std::{cell::RefCell, rc::Rc};

    use cs_formats::strings::StringId;
    use cs_platform::input::{KeyEvent, PhysicalKey};
    use cs_ui::input::{ButtonState, KeyboardEvent, LogicalKey, NamedKey};

    use crate::session::npc::DialogChoice;

    type Sent = Rc<RefCell<Vec<ClientMessage>>>;

    const ROWS: &str = "[nqp.windows.npc_dialogue_menu]\nrows={templates=['img_row','btn_row','txt_row'],\
                        button='btn_row',label='txt_row',pitch_from='img_back',grow=['img_back'],follow=['img_end'],max=4}";

    /// `npc_dialogue_menu` with a body, a 20 px background `img_back`, one template row on it (image, button, label)
    /// and `img_end` under them.
    const ROWS_LAYOUT: &str = "[[root.children]]\nid='txt_talk'\nkind='text'\nrect=[0,0,200,40]\nfont={role='ui',size=12}\n\
        [[root.children]]\nid='img_back'\nkind='image'\nrect=[0,40,200,60]\n\
        [[root.children]]\nid='img_row'\nkind='image'\nrect=[0,40,200,60]\n\
        [[root.children]]\nid='btn_row'\nkind='button'\nrect=[10,40,190,60]\n\
        [[root.children]]\nid='txt_row'\nkind='text'\nrect=[20,42,180,58]\nfont={role='ui',size=12}\n\
        [[root.children]]\nid='img_end'\nkind='image'\nrect=[0,60,200,80]\n";

    const PAGER: &str = "[nqp.windows.npc_dialogue]\npager={previous='btn_prev',next='btn_next',single=['btn_ok_center'],\
                         first=['','btn_up'],middle=['','btn_up'],last=['btn_ok_right','btn_up'],\
                         enter=['btn_ok_right','btn_ok_center']}";

    /// `npc_dialogue` with a body and the pager's buttons; `btn_ok_center` holds the authored caption `OK`.
    const TALK_LAYOUT: &str = "[[root.children]]\nid='txt_talk'\nkind='text'\nrect=[0,0,200,40]\nfont={role='ui',size=12}\ncolour=0xff112233\n\
        [[root.children]]\nid='btn_prev'\nkind='button'\nrect=[0,50,40,70]\n\
        [[root.children]]\nid='btn_up'\nkind='button'\nrect=[40,50,80,70]\n\
        [[root.children]]\nid='btn_ok_center'\nkind='button'\nrect=[80,50,120,70]\n\
        [[root.children.children]]\nid='str_ok'\nkind='text'\nrect=[0,0,40,20]\nfont={role='ui',size=12}\ntext={literal='OK'}\n\
        [[root.children]]\nid='btn_ok_right'\nkind='button'\nrect=[120,50,160,70]\n\
        [[root.children]]\nid='btn_next'\nkind='button'\nrect=[160,50,200,70]\n";

    fn dialog_front(profile: &str, window: &str, layout: &str) -> (FrontRuntime, Sent) {
        let strings: String = (0..12)
            .map(|index| format!("'fx.c{index}'='C{index}'\n"))
            .chain(["'fx.body'='Body'\n'fx.p1'='Page one'\n'fx.p2'='Page two'\n".to_owned()])
            .collect();
        let (mut front, sent) =
            super::super::helper_tests::front_with("", profile, &[], &[(window, layout)], &strings);
        front.ui.windows.create(window, 1).unwrap();
        (front, sent)
    }

    fn npc_dialog(style: DialogStyle, choices: usize, pages: &[&str]) -> ServerMessage {
        ServerMessage::NpcDialog {
            npc: None,
            token: 7,
            style,
            window: None,
            title: None,
            fallback_title: None,
            text: StringId("fx.body".into()),
            args: vec![],
            portrait: 0,
            choices: (0..choices)
                .map(|index| DialogChoice {
                    label: StringId(format!("fx.c{index}")),
                    args: vec![],
                })
                .collect(),
            quest: None,
            close_after: None,
            sound: None,
            pages: pages.iter().map(|id| StringId((*id).into())).collect(),
        }
    }

    fn tree<'a>(front: &'a FrontRuntime, name: &str) -> &'a cs_ui::tree::UiTree {
        &front
            .ui
            .windows
            .window(front.nqp_window(name).unwrap())
            .unwrap()
            .tree
    }

    /// A node's rect relative to its window's origin.
    fn at(front: &FrontRuntime, name: &str, node: NodeId) -> cs_formats::layout::Rect {
        let [left, top, ..] = front
            .ui
            .windows
            .window(front.nqp_window(name).unwrap())
            .unwrap()
            .rect();
        offset(tree(front, name).node(node).unwrap().rect, [-left, -top])
    }

    fn control(front: &FrontRuntime, name: &str, id: &str) -> NodeId {
        front.nqp_control(name, id).unwrap()
    }

    /// The window's bottom relative to its top.
    fn height(front: &FrontRuntime, name: &str) -> i32 {
        let [_, top, _, bottom] = front
            .ui
            .windows
            .window(front.nqp_window(name).unwrap())
            .unwrap()
            .rect();
        bottom - top
    }

    fn copies(front: &FrontRuntime) -> Vec<NodeId> {
        front.nqp.dialogue.active.as_ref().unwrap().copies.clone()
    }

    /// The shown rows' labels: the template label, then each copy's.
    fn row_labels(front: &FrontRuntime) -> Vec<String> {
        let tree = tree(front, MENU);
        let label = control(front, MENU, "txt_row");
        std::iter::once(label)
            .filter(|&node| !tree.node(node).unwrap().hidden)
            .chain(
                copies(front)
                    .into_iter()
                    .filter(|&node| matches!(tree.node(node).unwrap().kind, NodeKind::Text(_))),
            )
            .map(|node| tree.node(node).unwrap().text.clone().unwrap_or_default())
            .collect()
    }

    fn click_node(front: &mut FrontRuntime, node: NodeId) {
        let frame = UiFrame {
            events: vec![UiEvent::Click { node }],
            ..Default::default()
        };
        front.nqp_dialogue_input(&frame, None);
    }

    fn click_id(front: &mut FrontRuntime, name: &str, id: &str) {
        let node = control(front, name, id);
        click_node(front, node);
    }

    fn click_copy(front: &mut FrontRuntime, index: usize) {
        let node = copies(front)[index];
        click_node(front, node);
    }

    fn press(front: &mut FrontRuntime, named: NamedKey) {
        let mut frame = UiFrame::default();
        frame.unhandled_keyboard.push(KeyboardEvent::Key(KeyEvent {
            physical: PhysicalKey::Unidentified(None),
            logical: LogicalKey::Named(named),
            location: Default::default(),
            state: ButtonState::Pressed,
            repeat: false,
            synthetic: false,
        }));
        front.nqp_dialogue_input(&frame, None);
    }

    fn answers(sent: &Sent) -> Vec<u8> {
        sent.borrow()
            .iter()
            .filter_map(|message| match message {
                ClientMessage::NpcAnswer { token: 7, choice, .. } => Some(*choice),
                _ => None,
            })
            .collect()
    }

    /// NQP-028 (Q-2070): row i copies each template in list order, i × pitch (`pitch_from`'s loaded height) down,
    /// above the templates; the copies answer to no control ID and the label copy shows choice i.
    #[test]
    fn nqp_028_rows_copy_the_templates_down_by_the_pitch_in_list_order() {
        let (mut front, _) = dialog_front(ROWS, MENU, ROWS_LAYOUT);
        front.observe_nqp_dialogue(&npc_dialog(DialogStyle::Menu, 3, &[]));
        let copies = copies(&front);
        assert_eq!(copies.len(), 6);
        let tree = tree(&front, MENU);
        assert_eq!(
            &tree.node(tree.root().unwrap()).unwrap().children()[6..],
            copies.as_slice()
        );
        let templates = ["img_row", "btn_row", "txt_row"].map(|id| control(&front, MENU, id));
        for (index, &copy) in copies.iter().enumerate() {
            let template = templates[index % 3];
            let row = (index / 3 + 1) as i32;
            let [left, top, right, bottom] = at(&front, MENU, template);
            assert_eq!(
                at(&front, MENU, copy),
                [left, top + 20 * row, right, bottom + 20 * row],
                "{index}"
            );
            assert_eq!(
                std::mem::discriminant(&tree.node(copy).unwrap().kind),
                std::mem::discriminant(&tree.node(template).unwrap().kind)
            );
            assert!(tree.node(copy).unwrap().control_id.is_empty());
            assert!(!tree.node(copy).unwrap().hidden);
        }
        assert_eq!(row_labels(&front), ["C0", "C1", "C2"]);
        assert_eq!(control(&front, MENU, "txt_row"), templates[2]);
    }

    /// NQP-028: the template button is choice 0's click target and row i's copy of it choice i's.
    #[test]
    fn nqp_028_row_buttons_send_their_choice_index() {
        for row in 0..3 {
            let (mut front, sent) = dialog_front(ROWS, MENU, ROWS_LAYOUT);
            front.observe_nqp_dialogue(&npc_dialog(DialogStyle::Menu, 3, &[]));
            let button = if row == 0 {
                control(&front, MENU, "btn_row")
            } else {
                copies(&front)[3 * (row - 1) + 1]
            };
            click_node(&mut front, button);
            assert_eq!(answers(&sent), [row as u8]);
            assert!(front.nqp.dialogue.active.is_none());
        }
    }

    /// NQP-028: `grow` extends its bottom and `follow` moves down by (n − 1) × pitch, and the window ends at the
    /// lowest `follow` bottom; each show starts again from the loaded rects, without the previous copies.
    #[test]
    fn nqp_028_grow_follow_and_height_restart_from_the_loaded_rects() {
        let (mut front, _) = dialog_front(ROWS, MENU, ROWS_LAYOUT);
        front.observe_nqp_dialogue(&npc_dialog(DialogStyle::Menu, 3, &[]));
        let (back, end) = (
            control(&front, MENU, "img_back"),
            control(&front, MENU, "img_end"),
        );
        assert_eq!(at(&front, MENU, back), [0, 40, 200, 100]);
        assert_eq!(at(&front, MENU, end), [0, 100, 200, 120]);
        assert_eq!(height(&front, MENU), 120);
        let old = copies(&front);
        front.observe_nqp_dialogue(&npc_dialog(DialogStyle::Menu, 1, &[]));
        assert!(old.iter().all(|&copy| tree(&front, MENU).node(copy).is_none()));
        assert!(copies(&front).is_empty());
        assert_eq!(at(&front, MENU, back), [0, 40, 200, 60]);
        assert_eq!(at(&front, MENU, end), [0, 60, 200, 80]);
        assert_eq!(height(&front, MENU), 80);
        assert_eq!(row_labels(&front), ["C0"]);
        front.observe_nqp_dialogue(&npc_dialog(DialogStyle::Menu, 2, &[]));
        assert_eq!(at(&front, MENU, end), [0, 80, 200, 100]);
        front.close_nqp_dialogue(false);
        let tree = tree(&front, MENU);
        assert_eq!(tree.node(tree.root().unwrap()).unwrap().children().len(), 6);
    }

    /// NQP-028: more than `max` choices page as NQP-022 with P = `max` − 2, sending the choice's own index.
    #[test]
    fn nqp_028_rows_past_max_page_with_max_minus_two_choices() {
        let (mut front, sent) = dialog_front(ROWS, MENU, ROWS_LAYOUT);
        front.observe_nqp_dialogue(&npc_dialog(DialogStyle::Menu, 4, &[]));
        assert_eq!(row_labels(&front), ["C0", "C1", "C2", "C3"]);
        front.observe_nqp_dialogue(&npc_dialog(DialogStyle::Menu, 6, &[]));
        let next = front.nqp_button_label(Button::Next, &[]).unwrap();
        let previous = front.nqp_button_label(Button::Previous, &[]).unwrap();
        assert_eq!(row_labels(&front), ["C0".to_owned(), "C1".into(), next.clone()]);
        assert_eq!(height(&front, MENU), 120);
        click_copy(&mut front, 4);
        assert_eq!(
            row_labels(&front),
            [previous.clone(), "C2".into(), "C3".into(), next]
        );
        assert_eq!(height(&front, MENU), 140);
        click_copy(&mut front, 7);
        assert_eq!(row_labels(&front), [previous, "C4".into(), "C5".into()]);
        click_id(&mut front, MENU, "btn_row");
        assert_eq!(row_labels(&front)[1], "C2");
        click_copy(&mut front, 1);
        assert_eq!(answers(&sent), [2]);
    }

    /// [`ROWS`] whose template row is the image `img_row` and the group `grp_row` holding the label and the button.
    const ROWS_GROUP: &str = "[nqp.windows.npc_dialogue_menu]\nrows={templates=['img_row','grp_row'],\
                              button='btn_row',label='txt_row',pitch_from='img_back',grow=['img_back'],follow=['img_end'],max=4}";

    const ROWS_GROUP_LAYOUT: &str = "[[root.children]]\nid='txt_talk'\nkind='text'\nrect=[0,0,200,40]\nfont={role='ui',size=12}\n\
        [[root.children]]\nid='img_back'\nkind='image'\nrect=[0,40,200,60]\n\
        [[root.children]]\nid='img_row'\nkind='image'\nrect=[0,40,200,60]\n\
        [[root.children]]\nid='grp_row'\nkind='window'\nrect=[0,40,200,60]\n\
        [[root.children.children]]\nid='txt_row'\nkind='text'\nrect=[20,2,180,18]\nfont={role='ui',size=12}\n\
        [[root.children.children]]\nid='btn_row'\nkind='button'\nrect=[10,0,190,20]\nsounds={hover='sound/row.ogg'}\n\
        [[root.children]]\nid='img_end'\nkind='image'\nrect=[0,60,200,80]\n";

    /// NQP-028 (Q-2088): a page turn hides every template row before filling the next page, so the button inside the
    /// row-0 template group is normal after the turn under a resting cursor; the next pass hovers it again.
    #[test]
    fn nqp_028_q2088_a_page_turn_resets_the_template_rows_button() {
        let (mut front, _) = dialog_front(ROWS_GROUP, MENU, ROWS_GROUP_LAYOUT);
        // Pages 1 and 2 of eight choices both show Previous, two choices and Next.
        front.observe_nqp_dialogue(&npc_dialog(DialogStyle::Menu, 8, &[]));
        let next = |front: &FrontRuntime| {
            front
                .nqp
                .dialogue
                .active
                .as_ref()
                .unwrap()
                .targets
                .iter()
                .find_map(|&(node, button)| (button == Button::Next).then_some(node))
        };
        let target = next(&front).unwrap();
        click_node(&mut front, target);
        let button = control(&front, MENU, "btn_row");
        let (at, _) = button_at(&front, MENU, button);
        assert!(
            pass(&mut front, at, Default::default())
                .events
                .contains(&row_hover())
        );
        assert_eq!(button_at(&front, MENU, button), (at, ButtonVisual::Hover));
        let target = next(&front).unwrap();
        click_node(&mut front, target);
        assert_eq!(front.nqp.dialogue.active.as_ref().unwrap().page, 2);
        assert_eq!(button_at(&front, MENU, button), (at, ButtonVisual::Normal));
        assert!(
            pass(&mut front, at, Default::default())
                .events
                .contains(&row_hover())
        );
        assert_eq!(button_at(&front, MENU, button), (at, ButtonVisual::Hover));
    }

    /// The click target of the Next row.
    fn next_target(front: &FrontRuntime) -> NodeId {
        front
            .nqp
            .dialogue
            .active
            .as_ref()
            .unwrap()
            .targets
            .iter()
            .find_map(|&(node, button)| (button == Button::Next).then_some(node))
            .unwrap()
    }

    /// [`ROWS`], whose row button `btn_row` is itself a template with no group around it and plays [`ROW_HOVER`], on
    /// page 1 of eight choices: Previous, two choices and Next, as on page 2, so the rows keep their places.
    fn ungrouped_rows() -> (FrontRuntime, NodeId) {
        let layout = ROWS_LAYOUT.replace(
            "id='btn_row'\nkind='button'\n",
            &format!("id='btn_row'\nkind='button'\nsounds={{hover='{ROW_HOVER}'}}\n"),
        );
        let (mut front, _) = dialog_front(ROWS, MENU, &layout);
        front.observe_nqp_dialogue(&npc_dialog(DialogStyle::Menu, 8, &[]));
        let target = next_target(&front);
        click_node(&mut front, target);
        assert_eq!(front.nqp.dialogue.active.as_ref().unwrap().page, 1);
        let button = control(&front, MENU, "btn_row");
        (front, button)
    }

    /// NQP-028 (Q-2092): a row button that is itself a template, with no group around it, is set to normal by the
    /// page turn; under a resting cursor the next pass hovers it again, with its sound.
    #[test]
    fn nqp_028_q2092_a_page_turn_sets_an_ungrouped_template_button_to_normal() {
        let (mut front, button) = ungrouped_rows();
        let (at, _) = button_at(&front, MENU, button);
        assert!(
            pass(&mut front, at, Default::default())
                .events
                .contains(&row_hover())
        );
        assert!(
            !pass(&mut front, at, Default::default())
                .events
                .contains(&row_hover())
        );
        assert_eq!(button_at(&front, MENU, button), (at, ButtonVisual::Hover));
        let target = next_target(&front);
        click_node(&mut front, target);
        assert_eq!(front.nqp.dialogue.active.as_ref().unwrap().page, 2);
        assert_eq!(button_at(&front, MENU, button), (at, ButtonVisual::Normal));
        assert!(
            pass(&mut front, at, Default::default())
                .events
                .contains(&row_hover())
        );
        assert_eq!(button_at(&front, MENU, button), (at, ButtonVisual::Hover));
    }

    /// NQP-028, UIS-030 (Q-2041, Q-2092): the cursor goes from the hovered ungrouped template button onto Next and
    /// clicks it; Next, asked first, acts, so no pass sees the template button's leave. The turn sets it to normal.
    #[test]
    fn nqp_028_q2092_an_ungrouped_template_button_whose_leave_was_missed_ends_normal() {
        let (mut front, button) = ungrouped_rows();
        let (at, _) = button_at(&front, MENU, button);
        let (next, _) = button_at(&front, MENU, next_target(&front));
        pass(&mut front, at, Default::default());
        let press = cs_ui::input::MouseButtonState {
            press: true,
            held: true,
            ..Default::default()
        };
        let release = cs_ui::input::MouseButtonState {
            release: true,
            ..Default::default()
        };
        pass(&mut front, next, press);
        assert_eq!(button_at(&front, MENU, button).1, ButtonVisual::Hover);
        pass(&mut front, next, release);
        assert_eq!(front.nqp.dialogue.active.as_ref().unwrap().page, 2);
        for point in [next, [1.0, 1.0]] {
            pass(&mut front, point, Default::default());
            assert_eq!(
                button_at(&front, MENU, button).1,
                ButtonVisual::Normal,
                "{point:?}"
            );
        }
    }

    /// NQP-028: with no choices the templates are hidden and nothing is copied.
    #[test]
    fn nqp_028_no_choices_hide_the_templates() {
        let (mut front, _) = dialog_front(ROWS, MENU, ROWS_LAYOUT);
        front.observe_nqp_dialogue(&npc_dialog(DialogStyle::Menu, 2, &[]));
        front.observe_nqp_dialogue(&npc_dialog(DialogStyle::Menu, 0, &[]));
        assert!(copies(&front).is_empty());
        for id in ["img_row", "btn_row", "txt_row"] {
            assert!(
                tree(&front, MENU).node(control(&front, MENU, id)).unwrap().hidden,
                "{id}"
            );
        }
        assert!(front.nqp.dialogue.active.as_ref().unwrap().targets.is_empty());
        assert_eq!(height(&front, MENU), 80);
    }

    /// Template rows whose click target is the label text itself, with no name plate: `txt_title` and `img_bottom`
    /// map to "".
    const TEXT_ROWS: &str = "[nqp.windows.npc_dialogue_menu]\nrows={templates=['Text_Menu'],button='Text_Menu',\
        label='Text_Menu',pitch_from='Text_Menu',grow=['img_lmenu','img_cmenu','img_rmenu'],\
        follow=['img_lBottom','img_cBottom','img_rBottom'],max=10}\nids={txt_title='',img_bottom=''}";

    /// `npc_dialogue_menu` with an unused title, a body, three side pieces and a 16 px label text on them, and three
    /// bottom pieces under them.
    const TEXT_ROWS_LAYOUT: &str = "[[root.children]]\nid='txt_title'\nkind='text'\nrect=[0,0,200,16]\nfont={role='ui',size=12}\n\
        [[root.children]]\nid='txt_talk'\nkind='text'\nrect=[0,16,200,40]\nfont={role='ui',size=12}\n\
        [[root.children]]\nid='img_lmenu'\nkind='image'\nrect=[0,40,20,56]\n\
        [[root.children]]\nid='img_cmenu'\nkind='image'\nrect=[20,40,180,56]\n\
        [[root.children]]\nid='img_rmenu'\nkind='image'\nrect=[180,40,200,56]\n\
        [[root.children]]\nid='Text_Menu'\nkind='text'\nrect=[20,40,180,56]\nfont={role='ui',size=12}\n\
        [[root.children]]\nid='img_lBottom'\nkind='image'\nrect=[0,56,20,72]\n\
        [[root.children]]\nid='img_cBottom'\nkind='image'\nrect=[20,56,180,72]\n\
        [[root.children]]\nid='img_rBottom'\nkind='image'\nrect=[180,56,200,72]\n";

    /// [`TEXT_ROWS`] showing a titled dialogue of three choices.
    fn text_rows(profile: &str) -> (FrontRuntime, Sent) {
        let (mut front, sent) = dialog_front(profile, MENU, TEXT_ROWS_LAYOUT);
        let mut dialog = npc_dialog(DialogStyle::Menu, 3, &[]);
        if let ServerMessage::NpcDialog { title, .. } = &mut dialog {
            *title = Some(StringId("fx.c9".into()));
        }
        front.observe_nqp_dialogue(&dialog);
        (front, sent)
    }

    /// Presses the left button at `point`, given relative to the menu's origin.
    fn press_at(front: &mut FrontRuntime, [x, y]: [i32; 2]) {
        let [left, top, ..] = front
            .ui
            .windows
            .window(front.nqp_window(MENU).unwrap())
            .unwrap()
            .rect();
        let press = cs_ui::input::MouseButtonState {
            press: true,
            held: true,
            ..Default::default()
        };
        pass(front, [f64::from(left + x), f64::from(top + y)], press);
    }

    /// NQP-028 (Q-2143): with the label text as `button`, n choices give n rows of it pitched by its own height, each
    /// written once with its choice; a press inside row k's text picks choice k, also on the edge it shares with the
    /// row above; a press beside the text, below the rows or between rows pitched apart picks nothing. `txt_title`
    /// and `img_bottom` mapped to "" are skipped.
    #[test]
    fn nqp_028_q2143_a_text_button_picks_its_rows_choice() {
        let (front, _) = text_rows(TEXT_ROWS);
        let label = control(&front, MENU, "Text_Menu");
        let copied = copies(&front);
        assert_eq!(copied.len(), 2);
        let rows: Vec<_> = std::iter::once(label).chain(copied).collect();
        let tree = tree(&front, MENU);
        for (row, &node) in rows.iter().enumerate() {
            let shift = 16 * row as i32;
            assert_eq!(at(&front, MENU, node), [20, 40 + shift, 180, 56 + shift], "{row}");
            assert_eq!(
                tree.node(node).unwrap().text.as_deref(),
                Some(format!("C{row}").as_str())
            );
        }
        assert_eq!(
            front.nqp.dialogue.active.as_ref().unwrap().targets,
            rows.iter()
                .enumerate()
                .map(|(row, &node)| (node, Button::Choice(row)))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            at(&front, MENU, control(&front, MENU, "img_cmenu")),
            [20, 40, 180, 88]
        );
        assert_eq!(
            at(&front, MENU, control(&front, MENU, "img_rBottom")),
            [180, 88, 200, 104]
        );
        assert_eq!(height(&front, MENU), 104);
        assert_eq!(tree.node(tree.find(["txt_title"]).unwrap()).unwrap().text, None);

        for (row, point) in [
            (0, [100, 48]),
            (1, [30, 64]),
            (2, [170, 80]),
            (1, [100, 56]),
            (2, [100, 72]),
        ] {
            let (mut front, sent) = text_rows(TEXT_ROWS);
            press_at(&mut front, point);
            assert_eq!(answers(&sent), [row], "{point:?}");
            assert!(front.nqp.dialogue.active.is_none());
        }
        let (mut front, sent) = text_rows(TEXT_ROWS);
        for point in [[10, 64], [190, 48], [100, 96]] {
            press_at(&mut front, point);
        }
        assert!(answers(&sent).is_empty());
        assert!(front.nqp.dialogue.active.is_some());

        let (mut front, sent) = text_rows(&TEXT_ROWS.replace("pitch_from=", "pitch=20,pitch_from="));
        assert_eq!(at(&front, MENU, copies(&front)[0]), [20, 60, 180, 76]);
        press_at(&mut front, [100, 58]);
        assert!(answers(&sent).is_empty());
        press_at(&mut front, [100, 62]);
        assert_eq!(answers(&sent), [1]);
    }

    fn shown(front: &FrontRuntime, id: &str) -> bool {
        !tree(front, TALK).node(control(front, TALK, id)).unwrap().hidden
    }

    fn shown_controls(front: &FrontRuntime) -> Vec<&'static str> {
        ["btn_prev", "btn_up", "btn_ok_center", "btn_ok_right", "btn_next"]
            .into_iter()
            .filter(|id| shown(front, id))
            .collect()
    }

    /// The text `txt_talk` draws and its first line.
    fn talk_text(front: &FrontRuntime, name: &str) -> (String, usize) {
        let node = tree(front, name).node(control(front, name, "txt_talk")).unwrap();
        let cs_ui::controls::ControlState::Text(state) = &node.control else {
            panic!("text")
        };
        let text = state
            .spans
            .iter()
            .flatten()
            .map(|span| span.text.as_str())
            .collect();
        (text, state.first_line)
    }

    fn scroll_down(front: &mut FrontRuntime) {
        let id = front.nqp_window(TALK).unwrap();
        let node = control(front, TALK, "txt_talk");
        let tree = &mut front.ui.windows.window_mut(id).unwrap().tree;
        if let cs_ui::controls::ControlState::Text(state) = &mut tree.node_mut(node).unwrap().control {
            state.first_line = 3;
        }
    }

    /// NQP-029 (Q-2070): page 0 is `text` and page k `pages[k − 1]`, each shown alone from its top; previous and
    /// next show when there is a page before or after and turn the page; the first, middle and last lists name
    /// the controls of the choices.
    #[test]
    fn nqp_029_pager_turns_pages_and_shows_each_pages_choices() {
        let (mut front, sent) = dialog_front(PAGER, TALK, TALK_LAYOUT);
        front.observe_nqp_dialogue(&npc_dialog(DialogStyle::Talk, 2, &["fx.p1", "fx.p2"]));
        assert_eq!(talk_text(&front, TALK), ("Body".into(), 0));
        assert_eq!(shown_controls(&front), ["btn_up", "btn_next"]);
        scroll_down(&mut front);
        click_id(&mut front, TALK, "btn_next");
        assert_eq!(talk_text(&front, TALK), ("Page one".into(), 0));
        assert_eq!(shown_controls(&front), ["btn_prev", "btn_up", "btn_next"]);
        click_id(&mut front, TALK, "btn_next");
        assert_eq!(talk_text(&front, TALK).0, "Page two");
        assert_eq!(shown_controls(&front), ["btn_prev", "btn_up", "btn_ok_right"]);
        click_id(&mut front, TALK, "btn_prev");
        assert_eq!(talk_text(&front, TALK).0, "Page one");
        assert!(answers(&sent).is_empty());
        click_id(&mut front, TALK, "btn_next");
        click_id(&mut front, TALK, "btn_ok_right");
        assert_eq!(answers(&sent), [0]);
        assert!(front.nqp.dialogue.active.is_none());

        let (mut front, sent) = dialog_front(PAGER, TALK, TALK_LAYOUT);
        front.observe_nqp_dialogue(&npc_dialog(DialogStyle::Talk, 2, &["fx.p1"]));
        click_id(&mut front, TALK, "btn_up");
        assert_eq!(answers(&sent), [1]);
    }

    /// NQP-029: Left and Right turn the page with 2 or more pages, and do nothing on a one-page talk.
    #[test]
    fn nqp_029_left_and_right_turn_pages() {
        let (mut front, sent) = dialog_front(PAGER, TALK, TALK_LAYOUT);
        front.observe_nqp_dialogue(&npc_dialog(DialogStyle::Talk, 2, &["fx.p1", "fx.p2"]));
        press(&mut front, NamedKey::ArrowLeft);
        assert_eq!(talk_text(&front, TALK).0, "Body");
        press(&mut front, NamedKey::ArrowRight);
        assert_eq!(talk_text(&front, TALK).0, "Page one");
        press(&mut front, NamedKey::ArrowRight);
        press(&mut front, NamedKey::ArrowRight);
        assert_eq!(talk_text(&front, TALK).0, "Page two");
        press(&mut front, NamedKey::ArrowLeft);
        assert_eq!(talk_text(&front, TALK).0, "Page one");
        front.observe_nqp_dialogue(&npc_dialog(DialogStyle::Talk, 2, &[]));
        press(&mut front, NamedKey::ArrowRight);
        assert_eq!(front.nqp.dialogue.active.as_ref().unwrap().page, 0);
        assert!(answers(&sent).is_empty());
    }

    /// NQP-029: a one-page talk shows `single`'s controls; the pager's controls keep their layout texts, and Enter
    /// clicks the first shown control of `enter`.
    #[test]
    fn nqp_029_single_page_keeps_layout_captions_and_enter_clicks_the_first_shown() {
        let (mut front, sent) = dialog_front(PAGER, TALK, TALK_LAYOUT);
        front.observe_nqp_dialogue(&npc_dialog(DialogStyle::Talk, 2, &[]));
        assert_eq!(shown_controls(&front), ["btn_ok_center"]);
        let tree = tree(&front, TALK);
        let ok = control(&front, TALK, "btn_ok_center");
        let caption = tree.node(ok).unwrap().children()[0];
        assert_eq!(tree.node(ok).unwrap().text, None);
        assert_eq!(tree.node(caption).unwrap().text, None);
        press(&mut front, NamedKey::Enter);
        assert_eq!(answers(&sent), [0]);

        let (mut front, sent) = dialog_front(PAGER, TALK, TALK_LAYOUT);
        front.observe_nqp_dialogue(&npc_dialog(DialogStyle::Talk, 2, &["fx.p1"]));
        press(&mut front, NamedKey::Enter);
        assert!(
            answers(&sent).is_empty(),
            "no enter control shows on the first page"
        );
        press(&mut front, NamedKey::ArrowRight);
        press(&mut front, NamedKey::Enter);
        assert_eq!(answers(&sent), [0]);
    }

    /// NQP-029: without a pager the pages are one text joined by `<br><br>`; a dialogue without pages is unchanged.
    #[test]
    fn nqp_029_without_a_pager_pages_join_with_two_breaks() {
        let (mut front, _) = dialog_front("", TALK, TALK_LAYOUT);
        front.observe_nqp_dialogue(&npc_dialog(DialogStyle::Talk, 0, &["fx.p1", "fx.p2"]));
        assert_eq!(talk_text(&front, TALK).0, "Body\n\nPage one\n\nPage two");
        front.observe_nqp_dialogue(&npc_dialog(DialogStyle::Talk, 0, &[]));
        assert_eq!(talk_text(&front, TALK).0, "Body");
        let (mut front, _) = dialog_front(PAGER, MENU, ROWS_LAYOUT);
        front.observe_nqp_dialogue(&npc_dialog(DialogStyle::Menu, 3, &["fx.p1"]));
        assert_eq!(talk_text(&front, MENU).0, "Body\n\nPage one");
    }

    /// NQP-023 (Q-2070): the window's `wrap_margin` and `text_colour` reach its text; unset, the margin is 0 and the
    /// control keeps its own colour.
    #[test]
    fn nqp_023_window_wrap_margin_and_text_colour_apply_to_the_text() {
        let style = |front: &FrontRuntime| {
            let node = tree(front, TALK).node(control(front, TALK, "txt_talk")).unwrap();
            let (NodeKind::Text(spec), cs_ui::controls::ControlState::Text(state)) =
                (&node.kind, &node.control)
            else {
                panic!("text")
            };
            (state.wrap_margin, spec.colour)
        };
        let (mut front, _) = dialog_front(
            "[nqp.windows.npc_dialogue]\nwrap_margin=14\ntext_colour=0xffffffff",
            TALK,
            TALK_LAYOUT,
        );
        front.observe_nqp_dialogue(&npc_dialog(DialogStyle::Talk, 0, &[]));
        assert_eq!(style(&front), (14, 0xffff_ffff));
        let (mut front, _) = dialog_front("", TALK, TALK_LAYOUT);
        front.observe_nqp_dialogue(&npc_dialog(DialogStyle::Talk, 0, &[]));
        assert_eq!(style(&front), (0, 0xff11_2233));
    }

    /// NQP-001 (Q-2072): `txt_title`, `img_npc` and `img_bottom` remapped to "" are skipped: no title or portrait is
    /// written, and `nqp.dialogue.fit` leaves `img_bottom` and the window at their loaded rects.
    #[test]
    fn nqp_001_controls_remapped_to_empty_are_skipped() {
        const LAYOUT: &str = "[[root.children]]\nid='txt_title'\nkind='text'\nrect=[0,0,200,16]\nfont={role='ui',size=12}\n\
            [[root.children]]\nid='img_npc'\nkind='image'\nrect=[200,0,240,40]\n\
            [[root.children]]\nid='txt_talk'\nkind='text'\nrect=[0,16,200,40]\nfont={role='ui',size=12}\n\
            [[root.children]]\nkind='window'\nid='group_0'\nrect=[0,40,200,56]\n\
            [[root.children.children]]\nkind='button'\nid='btn_normal_0'\nrect=[0,0,160,16]\n\
            [[root.children]]\nid='img_bottom'\nkind='image'\nrect=[0,100,200,120]\n";
        let open = |profile: &str| {
            let (mut front, _) = super::super::helper_tests::front_with(
                "",
                profile,
                &[("portraits", "[[row]]\nid=3\nfirst='tex/portrait.ktx2'\n")],
                &[(TALK, LAYOUT)],
                "'fx.body'='Body'\n'fx.title'='Title'\n'fx.c0'='C0'\n",
            );
            front.ui.windows.create(TALK, 1).unwrap();
            let mut dialog = npc_dialog(DialogStyle::Talk, 1, &[]);
            if let ServerMessage::NpcDialog { title, portrait, .. } = &mut dialog {
                *title = Some(StringId("fx.title".into()));
                *portrait = 3;
            }
            front.observe_nqp_dialogue(&dialog);
            front
        };
        let state = |front: &FrontRuntime| {
            let tree = tree(front, TALK);
            let node = |id: &str| tree.node(tree.find([id]).unwrap()).unwrap();
            let texture = match &node("img_npc").kind {
                NodeKind::Image { texture, .. } => texture.clone(),
                _ => None,
            };
            (
                node("txt_title").text.clone(),
                texture,
                at(front, TALK, tree.find(["img_bottom"]).unwrap()),
                height(front, TALK),
            )
        };
        assert_eq!(
            state(&open("")),
            (
                Some("Title".into()),
                Some("tex/portrait.ktx2".into()),
                [0, 56, 200, 76],
                76
            )
        );
        assert_eq!(
            state(&open(
                "[nqp.windows.npc_dialogue.ids]\ntxt_title=''\nimg_npc=''\nimg_bottom=''"
            )),
            (None, None, [0, 100, 200, 120], 300)
        );
    }
}
