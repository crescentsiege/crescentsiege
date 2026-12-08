//! Data-driven NPC map vote (WKC-086).

use cs_formats::strings::format::Value;
use cs_profile::ProfileValue;
use cs_ui::{
    NodeId, UiFrame,
    draw::{UiFilter, UiQuad, UiTexture},
    windows::WindowId,
};

use super::{FrontRuntime, Pending, timed_out};
use crate::{
    m10::{field, map::column, profile_str},
    m12::integer,
    session::{
        messages::{EntityId, ServerMessage, ZoneId},
        war::{ClientMessage, MapVoteReplyOp, MapVoteRequestOp, MapVotes, WkcCode},
    },
};

const WINDOW: &str = "map_vote";
const MENU: &str = "group_menu";
const LIST: &str = "group_mapList";
const SELECT: &str = "group_mapSelect";
const RESULTS: &str = "group_mapResult";

#[derive(Default)]
pub(super) struct Vote {
    npc: Option<EntityId>,
    page: Option<u8>,
    history: Vec<u8>,
    rows: Vec<MapVotes>,
    selected: Option<ZoneId>,
    pressed_picture: Option<ZoneId>,
    closes_in: Option<u32>,
    pending: Option<Pending<Request>>,
}

#[derive(Clone, Copy)]
enum Request {
    Time,
    Maps(u8),
    Vote(ZoneId),
}

impl Request {
    fn wire(self) -> (MapVoteRequestOp, Option<ZoneId>) {
        match self {
            Self::Time => (MapVoteRequestOp::Time, None),
            Self::Maps(_) => (MapVoteRequestOp::Maps, None),
            Self::Vote(zone) => (MapVoteRequestOp::Vote, Some(zone)),
        }
    }

    fn matches(self, op: MapVoteReplyOp) -> bool {
        matches!(
            (self, op),
            (Self::Time, MapVoteReplyOp::Time)
                | (Self::Maps(_), MapVoteReplyOp::Maps)
                | (Self::Vote(_), MapVoteReplyOp::Vote)
        )
    }
}

impl Vote {
    pub(super) fn npc(&self) -> Option<EntityId> {
        self.npc
    }
}

impl FrontRuntime {
    fn map_vote_page(&self, page: u8) -> Option<&ProfileValue> {
        self.content
            .profile
            .list("wkc.map_vote.pages")?
            .iter()
            .find(|row| integer(row, "page") == Some(page.into()))
    }

    fn map_vote_view(&self, view: &str) -> Option<u8> {
        let row = self
            .content
            .profile
            .list("wkc.map_vote.pages")?
            .iter()
            .find(|row| field(row, "view").and_then(profile_str) == Some(view))?;
        u8::try_from(integer(row, "page")?).ok()
    }

    fn map_vote_request(&mut self, request: Request) {
        let vote = &self.war.competition.map_vote;
        if let Some(npc) = vote.npc.filter(|_| vote.pending.is_none()) {
            let (op, zone) = request.wire();
            if self.war_send(ClientMessage::MapVoteRequest { npc, op, zone }) {
                self.war.competition.map_vote.pending = Some(self.war_pending(request));
            }
        }
    }

    pub(super) fn observe_map_vote(&mut self, message: &ServerMessage) {
        let ServerMessage::MapVoteReply {
            npc,
            op,
            code,
            closes_in,
            zones,
            voted,
        } = message
        else {
            return;
        };
        if *op == MapVoteReplyOp::Open {
            if *code == WkcCode::Ok
                && let Some(menu) = self.map_vote_view("menu")
                && self.competition_show(WINDOW, &[]).is_some()
            {
                self.war.competition.map_vote = Vote {
                    npc: Some(*npc),
                    rows: zones.iter().take(4).copied().collect(),
                    selected: *voted,
                    closes_in: *closes_in,
                    ..Vote::default()
                };
                self.show_map_vote_page(menu, false);
            }
            self.war_result("MapVoteReply", Some("open"), *code);
            return;
        }
        let vote = &mut self.war.competition.map_vote;
        if vote.npc != Some(*npc) {
            return;
        }
        let Some(request) = vote
            .pending
            .as_ref()
            .map(|pending| pending.request)
            .filter(|request| request.matches(*op))
        else {
            return;
        };
        vote.pending = None;
        vote.pressed_picture = None;
        if *op != MapVoteReplyOp::Vote || closes_in.is_some() {
            vote.closes_in = *closes_in;
        }
        if *op != MapVoteReplyOp::Time {
            vote.rows = zones.iter().take(4).copied().collect();
            vote.selected = *voted;
        }
        let (key, page) = match request {
            Request::Time => ("time", None),
            Request::Maps(page) => ("maps", (*code == WkcCode::Ok).then_some(page)),
            Request::Vote(_) => {
                let view = match code {
                    WkcCode::Ok => "voted",
                    WkcCode::NotOpen => "vote_over",
                    WkcCode::Already => "already_voted",
                    _ => "not_authorised",
                };
                let page = self
                    .content
                    .profile
                    .get("wkc.map_vote.reply_pages")
                    .and_then(|pages| field(pages, view))
                    .and_then(|page| match page {
                        ProfileValue::Int(page) => u8::try_from(*page).ok(),
                        _ => None,
                    });
                ("vote", page)
            }
        };
        if let Some(page) = page.filter(|page| self.map_vote_page(*page).is_some()) {
            self.show_map_vote_page(page, true);
        } else {
            self.render_map_vote();
        }
        self.war_result("MapVoteReply", Some(key), *code);
    }

    fn show_map_vote_page(&mut self, page: u8, remember: bool) {
        let Some(view) = self
            .map_vote_page(page)
            .and_then(|page| field(page, "view"))
            .and_then(profile_str)
        else {
            return;
        };
        let request_time = matches!(view, "menu" | "results");
        let vote = &mut self.war.competition.map_vote;
        vote.pressed_picture = None;
        if let Some(previous) = vote
            .page
            .replace(page)
            .filter(|previous| remember && *previous != page)
        {
            vote.history.push(previous);
        }
        self.render_map_vote();
        if request_time {
            self.map_vote_request(Request::Time);
        }
    }

    pub(super) fn advance_map_vote(&mut self, frame: &UiFrame, escape: Option<WindowId>, modal: bool) {
        if timed_out(&mut self.war.competition.map_vote.pending, self.time.now) {
            self.war_no_reply();
        }
        if self.war.competition.map_vote.npc.is_none() || modal || self.arena_lobby_active() {
            return;
        }
        if self.competition_escaped(WINDOW, escape) || !self.competition_visible(WINDOW) {
            self.close_map_vote(true);
            return;
        }
        let vote = &self.war.competition.map_vote;
        if vote.pending.is_some() {
            return;
        }
        let Some(page) = vote.page.and_then(|page| self.map_vote_page(page)) else {
            return;
        };
        let view = field(page, "view").and_then(profile_str);
        let buttons = field(page, "buttons")
            .and_then(|buttons| match buttons {
                ProfileValue::List(buttons) => Some(buttons.as_slice()),
                _ => None,
            })
            .unwrap_or_default();
        let action = buttons.iter().find_map(|button| {
            let control = field(button, "control").and_then(profile_str)?;
            let label = self.war_text(field(button, "label").and_then(profile_str)?, &[]);
            (!label.is_empty() && self.competition_click(frame, WINDOW, control))
                .then(|| field(button, "action").and_then(profile_str))
                .flatten()
        });
        if let Some(action) = action.map(str::to_owned) {
            self.map_vote_action(&action);
        } else if view == Some("maps")
            && self.competition_focused(WINDOW)
            && (frame.input.left.press || frame.input.left.release)
        {
            let selection = vote
                .rows
                .iter()
                .enumerate()
                .find(|(index, _)| {
                    let path = self.competition_row(WINDOW, "group_mapList/img_map{n}", *index);
                    self.competition_hit(frame, WINDOW, &path)
                })
                .map(|(_, row)| row.zone);
            let vote = &mut self.war.competition.map_vote;
            if frame.input.left.press {
                vote.pressed_picture = selection;
                return;
            }
            if let Some(zone) = vote
                .pressed_picture
                .take()
                .filter(|zone| Some(*zone) == selection)
            {
                if vote.selected == Some(zone) {
                    if let Some(page) = self.map_vote_view("chosen") {
                        self.show_map_vote_page(page, true);
                    }
                } else {
                    self.war.competition.map_vote.selected = Some(zone);
                    self.render_map_vote();
                }
            }
        }
    }

    fn map_vote_action(&mut self, action: &str) {
        if let Some(page) = action.strip_prefix("page:").and_then(|page| page.parse().ok()) {
            self.show_map_vote_page(page, true);
            return;
        }
        match action {
            "close" => self.close_map_vote(true),
            "back" => {
                let vote = &self.war.competition.map_vote;
                let explicit = vote
                    .page
                    .and_then(|page| self.map_vote_page(page))
                    .and_then(|page| integer(page, "back_to"))
                    .and_then(|page| u8::try_from(page).ok());
                let back = self.war.competition.map_vote.history.pop();
                if let Some(page) = explicit.or(back) {
                    self.show_map_vote_page(page, false);
                }
            }
            "request:maps" | "request:results" => {
                if let Some(page) = self.map_vote_view(action.trim_start_matches("request:")) {
                    self.map_vote_request(Request::Maps(page));
                }
            }
            "request:time" => self.map_vote_request(Request::Time),
            "request:vote" => {
                if let Some(zone) = self.war.competition.map_vote.selected {
                    self.map_vote_request(Request::Vote(zone));
                }
            }
            _ => {}
        }
    }

    pub(super) fn close_map_vote(&mut self, notify: bool) {
        let npc = self.war.competition.map_vote.npc;
        self.war.competition.map_vote = Vote::default();
        self.competition_hide(WINDOW);
        if notify && let Some(npc) = npc {
            self.war_close_npc(npc);
        }
    }

    fn vote_picture(&self, zone: ZoneId) -> Option<String> {
        match self
            .content
            .tables
            .get("zones")?
            .get(u32::from(zone))?
            .get("vote_picture")?
        {
            cs_formats::table::Value::Asset(asset) => Some(asset.into()),
            _ => None,
        }
    }

    fn vote_zone_name(&self, zone: ZoneId) -> String {
        self.content
            .tables
            .get("zones")
            .and_then(|zones| zones.get(u32::from(zone)))
            .and_then(|row| column(row.get("label")).or_else(|| column(row.get("name"))))
            .map(|id| self.war_text(id, &[]))
            .unwrap_or_default()
    }

    fn render_map_vote(&mut self) {
        let vote = &self.war.competition.map_vote;
        let Some(page) = vote.page.and_then(|page| self.map_vote_page(page)).cloned() else {
            return;
        };
        let Some(view) = field(&page, "view").and_then(profile_str) else {
            return;
        };
        let group = match view {
            "menu" => MENU,
            "maps" => LIST,
            "voted" | "results" => RESULTS,
            _ => SELECT,
        };
        let rows = vote.rows.clone();
        let selected = vote.selected;
        let time = vote.closes_in;
        let name = selected.map(|zone| self.vote_zone_name(zone)).unwrap_or_default();
        let mut args = vec![("map", Value::Text(&name))];
        if let Some(time) = time {
            args.extend([
                ("h", Value::UInt(u64::from(time / 3600))),
                ("m", Value::UInt(u64::from(time / 60 % 60))),
            ]);
        }
        for path in [MENU, LIST, SELECT, RESULTS] {
            self.competition_hidden(WINDOW, path, path != group);
        }
        for path in ["group_mapList/btn_left", "group_mapList/btn_right"] {
            self.competition_hidden(WINDOW, path, true);
        }
        let page_texts: std::collections::BTreeSet<_> = self
            .content
            .profile
            .list("wkc.map_vote.pages")
            .unwrap_or_default()
            .iter()
            .filter_map(|page| match field(page, "texts") {
                Some(ProfileValue::Record(texts)) => Some(texts.keys()),
                _ => None,
            })
            .flatten()
            .cloned()
            .collect();
        for path in page_texts {
            self.competition_set_text(WINDOW, &path, String::new());
        }
        for path in [
            "group_menu/Main_talk",
            "group_menu/str_time",
            "group_mapList/str_mapname",
            "group_mapList/textmain_half_up",
            "group_mapSelect/str_selectmap",
            "group_mapResult/str_end",
        ] {
            let fallback = match path {
                "group_mapList/str_mapname" | "group_mapSelect/str_selectmap" => name.clone(),
                _ => String::new(),
            };
            self.competition_set_text(WINDOW, path, fallback);
        }
        if let Some(ProfileValue::Record(texts)) = field(&page, "texts") {
            for (path, id) in texts {
                if let Some(id) = profile_str(id) {
                    let source = self.content.strings.resolve(&self.options.language, id);
                    let needs_time = path.ends_with("/str_time")
                        || path.ends_with("/str_end")
                        || ["{h}", "{m}", "{h:", "{m:"]
                            .iter()
                            .any(|part| source.text.contains(part));
                    let text = if time.is_none() && needs_time {
                        String::new()
                    } else {
                        self.war_text(id, &args)
                    };
                    self.competition_set_text(WINDOW, path, text);
                }
            }
        }
        if selected.is_none() && view == "chosen" {
            self.competition_set_text(WINDOW, "group_mapSelect/str_selectmap", String::new());
        }
        self.competition_image(
            WINDOW,
            "group_mapSelect/img_mainmap",
            selected
                .filter(|_| view == "chosen")
                .and_then(|zone| self.vote_picture(zone)),
        );
        for index in 0..4 {
            let row = rows.get(index);
            let picture = row.and_then(|row| self.vote_picture(row.zone));
            let map = self.competition_row(WINDOW, "group_mapList/img_map{n}", index);
            let result = self.competition_row(WINDOW, "group_mapResult/img_result{n}", index);
            let count = self.competition_row(WINDOW, "group_mapResult/str_num{n}", index);
            self.competition_image(WINDOW, &map, picture.clone());
            self.competition_image(WINDOW, &result, picture);
            self.competition_set_text(
                WINDOW,
                &count,
                row.map(|row| row.votes.to_string()).unwrap_or_default(),
            );
            self.competition_hidden(WINDOW, &count, row.is_none());
        }
        let controls: Vec<_> = self
            .content
            .profile
            .list("wkc.map_vote.pages")
            .unwrap_or_default()
            .iter()
            .filter_map(|row| field(row, "buttons"))
            .filter_map(|value| match value {
                ProfileValue::List(rows) => Some(rows),
                _ => None,
            })
            .flatten()
            .filter_map(|button| field(button, "control").and_then(profile_str).map(str::to_owned))
            .collect();
        for control in controls
            .into_iter()
            .chain((0..3).map(|index| format!("btn{index:02}")))
        {
            self.competition_hidden(WINDOW, &control, true);
        }
        for index in 0..3 {
            let label = format!("btnstr{index:02}");
            self.competition_set_text(WINDOW, &label, String::new());
            self.competition_hidden(WINDOW, &label, true);
        }
        if let Some(ProfileValue::List(buttons)) = field(&page, "buttons") {
            for (index, button) in buttons.iter().enumerate() {
                let Some(control) = field(button, "control").and_then(profile_str) else {
                    continue;
                };
                let suffix = control
                    .strip_prefix("btn")
                    .and_then(|index| index.parse::<usize>().ok())
                    .unwrap_or(index);
                let path = format!("btnstr{suffix:02}");
                let label = field(button, "label")
                    .and_then(profile_str)
                    .map(|id| self.war_text(id, &[]))
                    .unwrap_or_default();
                let hidden = label.is_empty() || self.competition_control(WINDOW, &path).is_none();
                self.competition_set_text(WINDOW, &path, label);
                self.competition_hidden(WINDOW, &path, hidden);
                self.competition_hidden(WINDOW, control, hidden);
            }
        }
    }

    pub(in crate::front) fn map_vote_overlay(&self) -> Vec<(NodeId, UiQuad)> {
        let vote = &self.war.competition.map_vote;
        let Some(index) = vote.rows.iter().position(|row| Some(row.zone) == vote.selected) else {
            return Vec::new();
        };
        let path = self.competition_row(WINDOW, "group_mapList/img_map{n}", index);
        let Some(window) = self
            .war_window(WINDOW)
            .and_then(|id| self.ui.windows.window(id))
            .filter(|window| window.visible())
        else {
            return Vec::new();
        };
        let Some(root) = window.tree.root() else {
            return Vec::new();
        };
        let Some(node) = self
            .competition_control(WINDOW, &path)
            .filter(|&node| window.tree.is_visible(node))
            .and_then(|node| window.tree.node(node))
        else {
            return Vec::new();
        };
        let [l, t, r, b] = node.rect.map(|v| v as f32);
        let width = self.ui.windows.scale().factor() as f32;
        let colour = self.competition_colour_value("wkc.map_vote.frame_colour");
        [
            [l, t, r, t + width],
            [l, b - width, r, b],
            [l, t, l + width, b],
            [r - width, t, r, b],
        ]
        .into_iter()
        .map(|rect| {
            (
                root,
                UiQuad {
                    rect,
                    texture: UiTexture::Solid,
                    uv: [0.0; 4],
                    colour,
                    filter: UiFilter::Point,
                },
            )
        })
        .collect()
    }
}
