//! Client-side clan session, confirmations and commands.

#[path = "alliance_window.rs"]
mod alliance;
#[path = "clan_page.rs"]
mod page;
#[path = "clan_points.rs"]
mod points;
#[path = "rankings_runtime.rs"]
mod rankings;
#[path = "symbols_runtime.rs"]
pub(crate) mod symbols;
#[path = "clan_window.rs"]
mod window;

use std::collections::BTreeMap;

use cs_formats::{
    layout::NodeKind,
    strings::{
        format::Value,
        player::{NameCharacters, NameRule, NameUse, fold_case},
    },
};
use cs_profile::engine::{
    fonts,
    front::{MessageBehaviour, MessageStyle},
};
use cs_ui::{BoxAnswer, NodeId, UiFrame, tree::UiTree, windows::WindowId};
use cs_world::entities::{Entity, EntityId, Kind};

use crate::{
    front::{FrontRuntime, Screen, roles::PostedBox},
    hud::{Line, Text, rules},
    m11::{
        clan::{self, feature, label, number, records, row, string_field, uint_field},
        war,
    },
    session::{
        m11::ClientMessage as Request,
        messages::{ServerMessage as Reply, SocialClan, SocialTag, state_bits},
        social::{
            AllianceClan, ClanEventKind, ClanMember, ClanMethod, ClanRecord, ClanWarKind, ClanWarPhase,
            ClanWarResult, SocialAction, SocialCode,
        },
    },
};

const INVITE: &str = "clans.invite";
const DECISION: &str = "clans.decision";
const DONATION: &str = "clans.donation";
const POINT_ERROR: &str = "clans.points.error";
/// The string IDs CSC-180 marks *required*; every other clan string is optional (HUD-003).
const REQUIRED_STRINGS: &[&str] = &[
    "clans.no_clan",
    "clans.member_count",
    "clans.create.prompt",
    "clans.create.confirm",
    "clans.invite.question",
];

#[derive(Debug, Default)]
pub(super) struct State {
    pub(super) record: Option<ClanRecord>,
    symbols: symbols::State,
    rankings: rankings::State,
    duty: u8,
    deferred: Vec<Reply>,
    lost: bool,
    notice_dirty: bool,
    event_refresh: bool,
    members: Option<(usize, u16, Vec<ClanMember>)>,
    refreshing_members: bool,
    selected: Option<usize>,
    member_scroll: Scroll,
    alliance: Option<Vec<AllianceClan>>,
    ally_selected: Option<usize>,
    transfer: Vec<String>,
    transfer_selected: Option<usize>,
    points: Option<(u64, u64, ClanMethod)>,
    method: Option<ClanMethod>,
    pending_method: Option<ClanMethod>,
    donation_scroll: Scroll,
    sent: BTreeMap<&'static str, f64>,
    invite_until: Option<f64>,
    decisions: BTreeMap<&'static str, Decision>,
    /// CSC-056 (Q-2505): the player's own No to a challenge or Cancel of its own, sent; the `declined` or
    /// `withdrawn` that follows it has not come yet.
    war_refused: bool,
    page: Option<&'static str>,
    areas: std::collections::BTreeSet<u16>,
    /// CSC-025 (Q-2425): the clan window.
    window: window::State,
    /// CSC-052 (Q-2447): the alliance window.
    ally_window: alliance::State,
}

#[derive(Debug, Default)]
struct Scroll {
    first: usize,
    max: usize,
    wheel: f32,
}

#[derive(Debug)]
enum Decision {
    Send(Request),
    Invite(u32, bool),
    WarChallenge(u32),
    Donation { amount: u64, step: usize },
}

impl FrontRuntime {
    /// The localized grade line of a clan cloak (CSC-014).
    pub fn clan_cloak_grade(&self, cloak: u16) -> Option<String> {
        clan::cloak::grade_line(self.clan_text(), &self.content.tables, cloak)
    }

    fn clan_text(&self) -> Text<'_> {
        Text {
            profile: &self.content.profile,
            catalog: &self.content.strings,
            language: &self.options.language,
        }
    }

    fn clan_string(&self, id: &str, args: &[(&str, Value<'_>)]) -> Option<String> {
        let required = REQUIRED_STRINGS.contains(&id);
        let id = self.social_id(id);
        if required {
            // CSC-180: required strings follow STR-004 (a missing ID shows in brackets) instead of printing nothing.
            Some(self.clan_text().format(id, args))
        } else {
            self.clan_text().optional_format(id, args)
        }
    }

    pub(super) fn enter_clan(&mut self) {
        self.diagnose_clan_tabs();
        for message in std::mem::take(&mut self.clan.deferred) {
            self.observe_clan(&message);
        }
    }

    pub(super) fn observe_clan(&mut self, message: &Reply) {
        if let Reply::EnterWorld { character, .. } = message {
            let previous_symbols = std::mem::take(&mut self.clan.symbols);
            // CSC-090A: the board's title last used stays for the session.
            let board = self.clan.rankings.board.carry();
            self.clan = State::default();
            self.clan.symbols = previous_symbols;
            self.reset_symbols(self.settings_world);
            self.reset_rankings();
            self.clan.rankings.board = board;
            self.observe_symbols(message);
            if let Some(tag) = &character.social {
                self.clan_apply_tag(tag);
            }
            return;
        }
        self.observe_rankings(message);
        if !matches!(
            message,
            Reply::ClanInfo { .. } | Reply::SymbolAllowed { .. } | Reply::SocialResult { .. }
        ) {
            self.observe_symbols(message);
        }
        if let Reply::ZoneChange { .. } = message {
            self.close_box(symbols::CONFIRM);
            for role in std::mem::take(&mut self.clan.decisions).into_keys() {
                self.close_box(role);
            }
            self.close_box(war::WAITING);
            self.clan.invite_until = None;
            self.clan.page = None;
            self.clan.areas.clear();
            self.clan.deferred.clear();
            return;
        }
        if self.screen != Screen::World {
            if matches!(
                message,
                Reply::ClanCreateOpen {}
                    | Reply::ClanInvited { .. }
                    | Reply::ClanInfo { .. }
                    | Reply::SymbolAllowed { .. }
                    | Reply::ClanMembers { .. }
                    | Reply::ClanEvent { .. }
                    | Reply::ClanPoints { .. }
                    | Reply::ClanDonations { .. }
                    | Reply::ClanTransferCandidates { .. }
                    | Reply::AllianceList { .. }
                    | Reply::AllianceInvited { .. }
                    | Reply::ClanWarChallenged { .. }
                    | Reply::ClanWarState { .. }
                    | Reply::SocialResult { .. }
                    | Reply::EntitySocial { .. }
            ) {
                self.clan.deferred.push(message.clone());
            }
            return;
        }
        if matches!(
            message,
            Reply::ClanInfo { .. } | Reply::SymbolAllowed { .. } | Reply::SocialResult { .. }
        ) {
            self.observe_symbols(message);
        }
        match message {
            Reply::ClanCreateOpen {} => self.clan_create_open(),
            Reply::ClanInvited {
                invite,
                clan,
                inviter,
            } => {
                self.clan_decision(
                    INVITE,
                    "clans.invite.question",
                    &[("clan", Value::Text(clan)), ("name", Value::Text(inviter))],
                    Decision::Invite(*invite, false),
                );
                self.clan.invite_until = Some(
                    self.time.now
                        + self
                            .content
                            .profile
                            .float("clans.invite.box_timeout")
                            .unwrap_or(30.0),
                );
            }
            Reply::AllianceInvited { invite, clan, chief } => self.clan_decision(
                "clans.alliance.invite",
                "alliances.invite.question",
                &[("clan", Value::Text(clan)), ("name", Value::Text(chief))],
                Decision::Invite(*invite, true),
            ),
            Reply::ClanWarChallenged {
                challenge,
                kind,
                clan,
                chief,
            } => self.clan_decision(
                war::CHALLENGE,
                &format!("clans.war.{}.question", war::kind_key(*kind)),
                &[("clan", Value::Text(clan)), ("name", Value::Text(chief))],
                Decision::WarChallenge(*challenge),
            ),
            Reply::ClanInfo { duty, clan } => {
                self.clan.lost = false;
                let alliance =
                    |record: Option<&ClanRecord>| record.map(|record| (record.id, record.alliance));
                let changed =
                    clan.is_some() && alliance(self.clan.record.as_ref()) != alliance(clan.as_ref());
                self.clan_record(*duty, clan.clone());
                self.clan_update_own_tag();
                if changed {
                    self.clan_alliance_changed();
                }
            }
            Reply::ClanMembers { max, members } => {
                self.clan.refreshing_members = false;
                if self.clan.record.is_some() {
                    let limit = number(&self.content.profile, "clans.list_rows", 40) as usize;
                    let rows: Vec<_> = members.iter().take(limit).cloned().collect();
                    // CSC-022 (Q-1837): each fill selects its first row; with no rows nothing is selected.
                    self.clan.selected = (!rows.is_empty()).then_some(0);
                    self.clan.members = Some((members.len(), *max, rows));
                    self.clan.member_scroll = Scroll::default();
                    self.clan_window_members(members);
                    self.clan_render_members();
                }
            }
            Reply::ClanEvent {
                kind,
                name,
                other,
                value,
            } => {
                let removed = *kind == ClanEventKind::Removed
                    && name.as_deref().is_some_and(|name| self.clan_is_self(name));
                let key = if removed {
                    "removed_self"
                } else {
                    clan::event_key(*kind)
                };
                if let Some(line) = self.clan_string(
                    &format!("clans.event.{key}"),
                    &[
                        ("name", optional_text(name.as_deref())),
                        ("other", optional_text(other.as_deref())),
                        ("value", value.map_or(Value::Blank, Value::Int)),
                    ],
                ) {
                    let profile = &self.content.profile;
                    let channel = profile.str("clans.event_channel").unwrap_or("clan").to_owned();
                    let colour = number(profile, "clans.event_colour", 0xff00ff00) as u32;
                    self.clan_line(Some(&channel), line, colour);
                }
                self.clan.lost |= removed || *kind == ClanEventKind::Disbanded;
                self.clan.event_refresh |= matches!(
                    kind,
                    ClanEventKind::Joined
                        | ClanEventKind::Left
                        | ClanEventKind::Removed
                        | ClanEventKind::Duty
                        | ClanEventKind::Chief
                        | ClanEventKind::Tier
                );
            }
            Reply::EntitySocial { id, social }
                if self.world_entities().and_then(|store| store.own()) == Some(*id) =>
            {
                self.clan_apply_tag(social);
                self.clan_update_own_tag();
            }
            Reply::ClanPoints {
                ok,
                counter,
                points,
                method,
            } => {
                self.clan.points = ok.then_some((*counter, *points, *method));
                self.clan.method = ok.then_some(*method);
                self.clan_render_points();
            }
            Reply::ClanDonations { entries } => self.clan_donation_list(entries),
            Reply::ClanTransferCandidates { names } => self.clan_transfer_rows(names),
            Reply::AllianceList {
                leader,
                clans,
                notice,
            } if self.clan.record.is_some() => {
                self.clan.ally_selected = None;
                self.clan.alliance = Some(clans.clone());
                self.alliance_window_list(*leader, notice);
                self.clan_render_alliances();
            }
            Reply::ClanWarState {
                kind,
                state,
                opponent_name,
                result,
                wins,
                losses,
                ..
            } => {
                self.clan_war_state(*kind, *state, opponent_name, *result, [*wins, *losses]);
            }
            Reply::SocialResult {
                action,
                code,
                name,
                amount,
                detail,
                ..
            } if clan::action_key(*action).is_some() => {
                if *action == SocialAction::ClanCreate && *code == SocialCode::NameTaken {
                    self.clan_name_open("clans.create.taken");
                    return;
                }
                let detail = detail
                    .as_ref()
                    .map(|detail| self.clan_text().positional(&detail.text, &detail.args));
                self.clan_result(*action, *code, name.as_deref(), *amount, detail);
                match action {
                    SocialAction::ClanCreate if *code == SocialCode::Ok => {
                        if let Some(line) =
                            self.clan_string("clans.create.cost_line", &[("amount", optional_uint(*amount))])
                        {
                            self.hud_line(
                                line,
                                number(&self.content.profile, "social.fail_colour", 0xffff3b3b) as u32,
                            );
                        }
                    }
                    // CSC-084 (Q-2176): the registration fee the result reports, as clan creation's cost line.
                    SocialAction::SymbolUpload
                        if *code == SocialCode::Ok && amount.is_some_and(|amount| amount > 0) =>
                    {
                        if let Some(line) =
                            self.clan_string("clans.symbol.cost_line", &[("amount", optional_uint(*amount))])
                        {
                            self.hud_line(
                                line,
                                number(&self.content.profile, "social.fail_colour", 0xffff3b3b) as u32,
                            );
                        }
                    }
                    SocialAction::ClanNotice => self.clan_note_answer(*code),
                    SocialAction::AllianceNotice => self.alliance_notice_answer(*code),
                    SocialAction::ClanDonate => self.clan_hide("clan_points"),
                    SocialAction::ClanMethod => {
                        let method = self.clan.pending_method.take();
                        if *code == SocialCode::Ok {
                            if let Some(method) = method {
                                let id = match method {
                                    ClanMethod::Auto => "clans.points.method_text.auto",
                                    ClanMethod::Free => "clans.points.method_text.free",
                                };
                                if let Some(line) = self.clan_string(id, &[]) {
                                    self.hud_line(
                                        line,
                                        number(&self.content.profile, "clans.points.line_colour", 0xffffffff)
                                            as u32,
                                    );
                                }
                            }
                            self.clan_hide("clan_points_method");
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn clan_record(&mut self, duty: u8, record: Option<ClanRecord>) {
        let previous = self.clan.record.as_ref();
        let next = record.as_ref();
        if previous.map(|r| r.id) != next.map(|r| r.id) {
            self.clan.decisions.remove(DECISION);
            self.clan.decisions.remove(DONATION);
            self.close_box(DECISION);
            self.close_box(DONATION);
            self.clan.members = None;
            self.clan.refreshing_members = false;
            self.clan.selected = None;
            self.clan.member_scroll = Scroll::default();
            self.clan.transfer.clear();
            self.clan.transfer_selected = None;
            self.clan.points = None;
            self.clan.method = None;
            self.clan.pending_method = None;
            self.clan_editor_close();
            for window in [
                "clan_points",
                "clan_points_menu",
                "clan_points_method",
                "clan_donations",
                "clan_transfer",
            ] {
                self.clan_hide(window);
            }
        }
        let previous = self.clan.record.as_ref();
        let moved = previous.map(|r| (r.id, r.alliance)) != next.map(|r| (r.id, r.alliance));
        self.clan.notice_dirty |= previous.map(|r| &r.notice) != next.map(|r| &r.notice);
        if moved {
            self.clan.alliance = None;
            self.clan.ally_selected = None;
            self.alliance_window_reset();
        }
        self.clan.record = record;
        self.clan.duty = duty;
        self.clan_render_members();
        self.clan_render_alliances();
    }

    fn clan_apply_tag(&mut self, social: &SocialTag) {
        let Some(tag) = &social.clan else {
            self.clan_record(0, None);
            return;
        };
        let mut record = self.clan.record.clone().filter(|record| record.id == tag.id);
        if record.is_none() {
            record = Some(ClanRecord {
                id: tag.id,
                name: String::new(),
                nation: self.hud_player().nation,
                tier: 0,
                grade: 0,
                ranking: 0,
                points: 0,
                members: 0,
                member_max: 0,
                alliance: 0,
                alliance_leader: false,
                symbol: 0,
                notice: String::new(),
                method: ClanMethod::Free,
                cloak: 0,
                cloak_colour: 0,
                wins: 0,
                losses: 0,
            });
        }
        if let Some(record) = &mut record {
            record.name.clone_from(&tag.name);
            record.tier = tag.tier;
            record.grade = tag.grade;
            record.alliance_leader &= record.alliance == tag.alliance;
            record.alliance = tag.alliance;
            record.symbol = tag.symbol;
            record.cloak = tag.cloak;
            record.cloak_colour = tag.cloak_colour;
        }
        self.clan_record(tag.duty, record);
    }

    fn clan_update_own_tag(&mut self) {
        let tag = self.clan.record.as_ref().map(|record| SocialClan {
            id: record.id,
            name: record.name.clone(),
            duty: self.clan.duty,
            tier: record.tier,
            grade: record.grade,
            alliance: record.alliance,
            symbol: record.symbol,
            cloak: record.cloak,
            cloak_colour: record.cloak_colour,
            place: self
                .world_entities()
                .and_then(|store| store.own_entity())
                .and_then(|own| own.social.as_ref())
                .and_then(|tag| tag.clan.as_ref())
                .filter(|clan| clan.id == record.id)
                .and_then(|clan| clan.place),
        });
        if let Some(world) = &mut self.world_entities {
            world.set_own_clan(&self.content, tag.as_ref(), self.time.now);
        }
    }

    pub(in crate::front) fn update_clan_areas(&mut self, id: u16, zone: &cs_formats::zone::Zone) {
        if self.player.as_ref().is_none_or(|player| player.zone != id) {
            return;
        }
        self.clan.areas.clear();
        if let Some(world) = &self.world_controls {
            let [x, _, z] = world.mover.position.to_array();
            self.clan
                .areas
                .extend(cs_world::zone::area_codes(&zone.areas, [x, z]));
        }
    }

    pub(super) fn advance_clan(&mut self) {
        self.advance_symbols();
        if self.screen != Screen::World {
            return;
        }
        if std::mem::take(&mut self.clan.lost) {
            self.clan_record(0, None);
            self.clan_update_own_tag();
        }
        if std::mem::take(&mut self.clan.notice_dirty) {
            self.clan_notice_changed();
        }
        if self.clan.invite_until.is_some_and(|until| self.time.now >= until) {
            self.clan.invite_until = None;
            self.clan.decisions.remove(INVITE);
            self.close_box(INVITE);
        }
        self.clan_sync_page();
        if std::mem::take(&mut self.clan.event_refresh)
            && (self.clan.page.is_some_and(|page| self.clan_visible(page))
                || self.clan_visible(cs_profile::engine::ui_bindings::social::CLAN_WINDOW))
        {
            self.clan_members_request(false);
        }
    }

    fn clan_war_state(
        &mut self,
        kind: ClanWarKind,
        state: ClanWarPhase,
        opponent: &str,
        result: Option<ClanWarResult>,
        [wins, losses]: [u32; 2],
    ) {
        let args = [
            ("clan", Value::Text(opponent)),
            ("wins", Value::UInt(u64::from(wins))),
            ("losses", Value::UInt(u64::from(losses))),
        ];
        let mut own_refusal = false;
        if !matches!(state, ClanWarPhase::Pending | ClanWarPhase::Record) {
            own_refusal = std::mem::take(&mut self.clan.war_refused);
            self.close_box(war::WAITING);
            self.close_box(war::CHALLENGE);
            self.clan.decisions.remove(war::CHALLENGE);
        }
        // CSC-056 (Q-2505): with `clans.war.own_answer_text` false, the `declined` or `withdrawn` that follows
        // the player's own No or Cancel shows no row; one without an own answer (time ran out) shows as before.
        let quiet = own_refusal
            && matches!(state, ClanWarPhase::Declined | ClanWarPhase::Withdrawn)
            && !war::own_answer_text(&self.content.profile);
        if let Some(row) = war::state_row(&self.content.profile, kind, state, result).filter(|_| !quiet) {
            let (id, show, channel, colour) = (
                row.text.to_owned(),
                row.show.to_owned(),
                row.channel.map(str::to_owned),
                row.colour,
            );
            let text = self.clan_text().format(&id, &args);
            self.clan_show_text(
                "clans.war.state",
                &id,
                Some(text),
                &show,
                channel.as_deref(),
                colour,
            );
        }
        if state == ClanWarPhase::Pending {
            let id = format!("clans.war.{}.waiting", war::kind_key(kind));
            self.clan_box_string(war::WAITING, &id, &args, MessageStyle::Cancel);
        }
    }

    fn clan_notice_changed(&mut self) {
        let profile = &self.content.profile;
        let content = self
            .clan
            .record
            .as_ref()
            .map(|record| record.notice.as_str())
            .filter(|s| !s.is_empty());
        let title = profile.str("clans.notice_title").unwrap_or("clans.notice_title");
        let title = self.clan_string(title, &[]).unwrap_or_default();
        let mode = profile.str("clans.notice_show").unwrap_or("strip");
        let notice = content.filter(|_| mode == "strip").map(|text| {
            (
                number(profile, "clans.notice_style", 0) as u8,
                title.clone(),
                text.to_owned(),
            )
        });
        if mode == "notice"
            && let Some(body) = content
        {
            let kind = profile.str("clans.notice_kind").unwrap_or("system");
            let text = Text {
                profile,
                catalog: &self.content.strings,
                language: &self.options.language,
            };
            let line = self.hud.as_mut().and_then(|hud| {
                hud.notice_kind(
                    &mut self.ui.windows,
                    text,
                    None,
                    (
                        kind,
                        body.to_owned(),
                        (!title.is_empty()).then_some(title.as_str()),
                    ),
                    self.time.now,
                    None,
                )
            });
            if let Some(line) = line {
                self.clan_post_box("clans.notice", "clans.notice_title", line.text, MessageStyle::Ok);
            }
        }
        self.set_clan_strip_notice(notice);
    }

    pub(super) fn clan_command(&mut self, action: &str, argument: &str) -> bool {
        let profile = &self.content.profile;
        match action {
            "symbol" => self.open_symbol_registration(),
            "clan_create" => {
                if !profile.bool("clans.create_npc").unwrap_or(false) {
                    self.clan_create_open();
                }
            }
            "clan_invite" => self.clan_invite(false),
            "alliance_invite" => self.clan_invite(true),
            "clan_leave" if self.clan.record.is_some() => {
                let id = if u64::from(self.clan.duty) == number(profile, "clans.chief_duty", 1) {
                    "clans.leave.chief_confirm"
                } else {
                    "clans.leave.confirm"
                };
                self.clan_decision(DECISION, id, &[], Decision::Send(Request::ClanLeave {}));
            }
            "clan_disband" if self.clan_permission("disband") => {
                self.clan_decision(
                    DECISION,
                    "clans.disband.confirm",
                    &[],
                    Decision::Send(Request::ClanDisband {}),
                );
            }
            "clan_notice" if self.clan_permission("notice") => {
                if argument.len() <= number(profile, "clans.notice_max", 256) as usize {
                    self.clan_send(Request::ClanNoticeSet {
                        text: argument.to_owned(),
                    });
                } else {
                    self.clan_result(SocialAction::ClanNotice, SocialCode::TooLong, None, None, None);
                }
            }
            "clan_remove" => self.clan_remove(self.clan_target_name(argument)),
            "clan_appoint" => self.clan_appoint(self.clan_target_name(argument)),
            "clan_war" | "clan_battle" | "clan_surrender" => {
                let argument = argument.trim();
                let target = if argument.is_empty() {
                    self.clan_target().map(|entity| entity.id)
                } else {
                    None
                };
                self.clan_war_action(action, target, (!argument.is_empty()).then_some(argument));
            }
            "alliance_leave" => self.clan_leave_alliance(),
            "alliance_remove" => self.clan_remove_alliance(),
            "clan_leave" | "clan_disband" | "clan_notice" => {}
            _ => return false,
        }
        true
    }

    fn clan_target_name(&self, argument: &str) -> Option<String> {
        if argument.is_empty() {
            self.clan_target().map(|entity| entity.name.clone())
        } else {
            Some(argument.to_owned())
        }
    }

    fn clan_target(&self) -> Option<&Entity> {
        let world = self.world_entities.as_ref()?;
        world
            .store
            .get(world.selected?)
            .filter(|entity| entity.kind == Kind::Player)
    }

    pub(super) fn clan_war_action(&mut self, action: &str, target: Option<EntityId>, name: Option<&str>) {
        let kind = match action {
            "clan_war" => Some(ClanWarKind::War),
            "clan_battle" => Some(ClanWarKind::Battle),
            "clan_surrender" => None,
            _ => return,
        };
        let profile = &self.content.profile;
        let check_kind = kind.map_or("surrender", war::kind_key);
        let store = self.world_entities();
        let target_entity = store.and_then(|store| {
            if let Some(name) = name {
                let name = fold_case(name);
                store.entities().find(|entity| {
                    entity.kind == Kind::Player && !entity.hidden_enemy() && fold_case(&entity.name) == name
                })
            } else {
                store.get(target?)
            }
        });
        let failed = records(profile, "clans.war.checks").find(|row| {
            string_field(Some(row), "kind") == Some(check_kind)
                && string_field(Some(row), "fail_when")
                    .is_some_and(|expression| self.clan_condition_for(expression, target_entity))
        });
        if let Some(row) = failed {
            let args = [(
                "name",
                Value::Text(
                    name.or_else(|| target_entity.map(|entity| entity.name.as_str()))
                        .unwrap_or_default(),
                ),
            )];
            if let Some(id) = string_field(Some(row), "text") {
                let text = self.clan_text().format(id, &args);
                self.clan_line(None, text, war::colour(profile));
            }
            return;
        }
        match kind {
            Some(kind) if name.is_some() || target.is_some() => {
                self.clan_send(Request::ClanWarDeclare {
                    kind,
                    target,
                    name: name.map(str::to_owned),
                });
            }
            None => {
                self.clan_send(Request::ClanWarSurrender {});
            }
            Some(_) => {}
        }
    }

    fn clan_invite(&mut self, alliance: bool) {
        let (permission, action) = if alliance {
            ("alliance", SocialAction::AllianceInvite)
        } else {
            ("invite", SocialAction::ClanInvite)
        };
        if !self.clan_permission(permission) {
            return;
        }
        let Some(target) = self.clan_target().map(|entity| entity.id) else {
            self.clan_result(action, SocialCode::NoTarget, None, None, None);
            return;
        };
        if !alliance && !self.clan_gate("clan_admit", 0.0) {
            return;
        }
        self.clan_send(if alliance {
            Request::AllianceInvite { target }
        } else {
            Request::ClanInvite { target }
        });
    }

    fn clan_remove(&mut self, name: Option<String>) {
        if let Some(name) = name
            && self.clan_permission("remove")
            && self.clan_gate("clan_remove", 0.0)
        {
            if self.content.profile.bool("clans.confirm_remove").unwrap_or(true) {
                let display_name = name.clone();
                self.clan_decision(
                    DECISION,
                    "clans.remove_confirm",
                    &[("name", Value::Text(&display_name))],
                    Decision::Send(Request::ClanRemove { name }),
                );
            } else {
                self.clan_send(Request::ClanRemove { name });
            }
        }
    }

    fn clan_appoint(&mut self, name: Option<String>) {
        if let Some(name) = name
            && !self.clan_is_self(&name)
            && self.clan_permission("appoint")
            && self.clan_gate("clan_appoint", 0.0)
        {
            let duty = number(&self.content.profile, "clans.appoint_duty", 2) as u8;
            self.clan_send(Request::ClanSetDuty { name, duty });
        }
    }

    fn clan_create_open(&mut self) {
        let profile = &self.content.profile;
        let cost = number(profile, "clans.create_cost", 0);
        let level = number(profile, "clans.create_level", 1);
        let failed = records(profile, "clans.create_checks")
            .find(|rule| string_field(Some(rule), "fail_when").is_some_and(|test| self.clan_condition(test)));
        if let Some(rule) = failed {
            if let Some(id) = string_field(Some(rule), "text") {
                let id = id.to_owned();
                self.clan_box_string(
                    "clans.create.check",
                    &id,
                    &[("cost", Value::UInt(cost)), ("level", Value::UInt(level))],
                    MessageStyle::Ok,
                );
            }
            return;
        }
        self.clan_name_open("clans.create.prompt");
    }

    fn clan_name_open(&mut self, prompt: &str) {
        let text = self.clan_string(prompt, &[]).unwrap_or_default();
        let limit = number(&self.content.profile, "clans.name.max_bytes", 24) as u16;
        self.clan_set_text("clan_name", "Text_Message", text);
        self.clan_show("clan_name", true);
        self.clan_prepare_entry("clan_name", "Edit_Clan", limit, false);
    }

    fn clan_name_submit(&mut self) {
        let Some(raw) = self
            .clan_entry("clan_name", "Edit_Clan")
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        self.clan_hide("clan_name");
        let profile = &self.content.profile;
        let mut rule = fonts::name_rule(profile);
        match profile.str("clans.name.chars").unwrap_or("letters_digits") {
            "name_rule" => {}
            "ascii_alnum" => {
                rule.characters = NameCharacters::AsciiAlnum;
                rule.forbidden.clear();
            }
            _ => {
                rule.characters = NameCharacters::SingleScript;
                rule.forbidden.clear();
            }
        }
        rule.min_bytes = number(profile, "clans.name.min_bytes", 2) as usize;
        rule.max_bytes = number(profile, "clans.name.max_bytes", 24) as usize;
        rule.min_graphemes = number(profile, "clans.name.min_graphemes", 2) as usize;
        rule.max_graphemes = number(profile, "clans.name.max_graphemes", 16) as usize;
        let name = NameRule::normalize(&raw);
        let code = if name.len() > rule.max_bytes {
            Some(SocialCode::NameTooLong)
        } else if rule.check(&name).is_err() || self.content.name_filter.is_blocked(NameUse::Clan, &name) {
            Some(SocialCode::NameInvalid)
        } else {
            None
        };
        if let Some(code) = code {
            self.clan_result(SocialAction::ClanCreate, code, Some(&name), None, None);
            return;
        }
        let cost = number(profile, "clans.create_cost", 0);
        self.clan_decision(
            DECISION,
            "clans.create.confirm",
            &[("cost", Value::UInt(cost))],
            Decision::Send(Request::ClanCreate { name }),
        );
    }

    fn clan_result(
        &mut self,
        action: SocialAction,
        code: SocialCode,
        name: Option<&str>,
        amount: Option<u64>,
        detail: Option<String>,
    ) {
        let Some(action) = clan::action_key(action) else {
            return;
        };
        let code = clan::code_key(code);
        let profile = &self.content.profile;
        let matched = records(profile, "social.results").find(|row| {
            matches_row(string_field(Some(row), "action"), action)
                && matches_code(string_field(Some(row), "code"), code)
        });
        // CSC-002 (Q-2515): `ok` with no row prints nothing, a `detail` included.
        if matched.is_none() && code == "ok" {
            return;
        }
        let row_colour = if matched.is_some() {
            0xffffff00
        } else {
            number(profile, "social.fail_colour", 0xffff3b3b) as u32
        };
        let colour = uint_field(matched, "colour").unwrap_or(row_colour);
        let show = string_field(matched, "show").unwrap_or("line").to_owned();
        let close = string_field(matched, "close").map(str::to_owned);
        let cost = if action == "clan_create" {
            Some(number(profile, "clans.create_cost", 0))
        } else if matches!(action, "symbol_check" | "symbol_upload") {
            self.clan.symbols.cost
        } else {
            amount
        };
        let max = match (action, code) {
            ("clan_create", "name_invalid" | "name_too_long") => {
                Some(number(profile, "clans.name.max_bytes", 24))
            }
            ("clan_donate", _) => Some(number(profile, "clans.donate_max", 1_000_000_000)),
            _ => None,
        };
        let args = [
            ("name", optional_text(name)),
            ("amount", optional_uint(amount)),
            ("cost", optional_uint(cost)),
            (
                "clan",
                optional_text(self.clan.record.as_ref().map(|clan| clan.name.as_str())),
            ),
            ("max", optional_uint(max)),
        ];
        let id = string_field(matched, "text")
            .map(str::to_owned)
            .or_else(|| (matched.is_none() && code != "ok").then(|| format!("social.code.{code}")));
        let line = detail.or_else(|| id.as_deref().and_then(|id| self.clan_string(id, &args)));
        if let Some(window) = close {
            self.clan_hide(&window);
        }
        self.clan_show_text(
            "clans.result",
            id.as_deref().unwrap_or_default(),
            line,
            &show,
            None,
            colour,
        );
    }

    fn clan_show_text(
        &mut self,
        role: &str,
        id: &str,
        line: Option<String>,
        show: &str,
        channel: Option<&str>,
        colour: u32,
    ) {
        if let Some(line) = line {
            match show {
                "box" => {
                    self.clan_post_box(role, id, line, MessageStyle::Ok);
                }
                "line" => self.clan_line(channel, line, colour),
                _ => {}
            }
        }
    }

    fn clan_line(&mut self, channel: Option<&str>, text: String, colour: u32) {
        if let Some(channel) = channel
            && let Some(hud) = &mut self.hud
        {
            hud.social_channel_line(&self.ui.windows, channel, Line { text, colour });
        } else {
            self.hud_line(text, colour);
        }
    }

    fn clan_box_string(
        &mut self,
        role: &str,
        id: &str,
        args: &[(&str, Value<'_>)],
        style: MessageStyle,
    ) -> bool {
        self.close_box(role);
        let Some(text) = self.clan_string(id, args) else {
            return false;
        };
        self.clan_post_box(role, id, text, style)
    }

    fn clan_post_box(&mut self, role: &str, id: &str, text: String, style: MessageStyle) -> bool {
        self.close_box(role);
        self.post_resolved_box(PostedBox {
            role: role.to_owned(),
            text_id: id.to_owned(),
            title_id: None,
            text,
            title: None,
            style,
            behaviour: MessageBehaviour::None,
        });
        let answer = match style {
            MessageStyle::YesNo => BoxAnswer::Yes,
            MessageStyle::Cancel => BoxAnswer::Cancel,
            _ => BoxAnswer::Ok,
        };
        let usable = self
            .ui
            .messages
            .focused()
            .is_some_and(|view| view.has_answer(answer));
        if !usable {
            self.close_box(role);
        }
        usable
    }

    fn clan_decision(&mut self, role: &'static str, id: &str, args: &[(&str, Value<'_>)], pending: Decision) {
        self.clan.decisions.remove(role);
        self.close_box(role);
        let text = if matches!(pending, Decision::WarChallenge(_)) {
            Some(self.clan_text().format(self.social_id(id), args))
        } else {
            self.clan_string(id, args)
        };
        if let Some(text) = text
            && self.clan_post_box(role, id, text, MessageStyle::YesNo)
        {
            self.clan.decisions.insert(role, pending);
        }
    }

    pub(super) fn clan_box_answer(&mut self, role: &str, answer: BoxAnswer) -> bool {
        if role == symbols::CONFIRM {
            self.symbol_confirm(answer);
            return true;
        }
        if role == war::WAITING {
            if answer == BoxAnswer::Cancel && self.clan_send(Request::ClanWarWithdraw {}) {
                self.clan.war_refused = true;
            }
            return true;
        }
        if role == POINT_ERROR {
            self.clan_clear_entry("clan_points", "edit_point");
            return true;
        }
        let Some(decision) = self.clan.decisions.remove(role) else {
            return false;
        };
        let accept = answer == BoxAnswer::Yes;
        match decision {
            Decision::Send(request) if accept => {
                self.clan_send(request);
            }
            Decision::Invite(invite, alliance) => {
                if alliance {
                    self.clan_send(Request::AllianceAnswer { invite, accept });
                } else {
                    self.clan.invite_until = None;
                    self.clan_send(Request::ClanInviteAnswer { invite, accept });
                }
            }
            Decision::WarChallenge(challenge) => {
                if self.clan_send(Request::ClanWarAnswer { challenge, accept }) {
                    self.clan.war_refused = !accept;
                }
            }
            Decision::Donation { amount, step } if accept => self.clan_confirm_donation(amount, step),
            Decision::Donation { .. } => self.clan_clear_entry("clan_points", "edit_point"),
            Decision::Send(_) => {}
        }
        true
    }

    fn clan_send(&mut self, request: Request) -> bool {
        if !self.world_connected || self.screen != Screen::World {
            return false;
        }
        match self.queue_message(crate::front::session::OutboxMessage::M11(request)) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(%error, "clan request failed");
                false
            }
        }
    }

    fn clan_gate(&mut self, gate: &'static str, minimum: f64) -> bool {
        let key = if gate == "clan_transfer_submit" {
            "clan_transfer"
        } else {
            gate
        };
        let seconds = self
            .content
            .profile
            .float(&format!("social.gates.{key}"))
            .unwrap_or(match gate {
                "clan_admit" | "clan_appoint" | "clan_remove" | "alliance_list" => 3.0,
                "clan_points_request" | "clan_donations_request" => 2.0,
                _ => 5.0,
            })
            .max(minimum);
        if self
            .clan
            .sent
            .get(gate)
            .is_some_and(|last| self.time.now < last + seconds)
        {
            return false;
        }
        self.clan.sent.insert(gate, self.time.now);
        true
    }

    fn clan_is_self(&self, name: &str) -> bool {
        self.world_entities()
            .and_then(|store| store.own_entity())
            .is_some_and(|own| clan::same_name(&own.name, name))
    }

    fn clan_permission(&self, name: &str) -> bool {
        self.clan.record.is_some()
            && feature(
                row(&self.content.tables, "clan_duties", self.clan.duty),
                "permissions",
                name,
            )
    }

    pub(in crate::front) fn clan_feature(&self, name: &str) -> bool {
        self.clan.record.as_ref().is_some_and(|record| {
            feature(
                row(&self.content.tables, "clan_tiers", record.tier),
                "features",
                name,
            )
        })
    }

    fn clan_condition(&self, expression: &str) -> bool {
        let target = self
            .world_entities
            .as_ref()
            .and_then(|world| world.store.get(world.selected?));
        self.clan_condition_for(expression, target)
    }

    fn clan_condition_for(&self, expression: &str, target: Option<&Entity>) -> bool {
        let own = self.world_entities().and_then(|store| store.own_entity());
        clan::condition(expression, |local, mark| {
            if let Some(nation) = rules::own_nation_term(mark) {
                return own.is_some_and(|own| nation == Ok(own.nation));
            }
            mark == "true"
                || if local || mark.contains('<') {
                    self.clan_local_mark(mark)
                } else {
                    own.zip(target)
                        .is_some_and(|(own, target)| self.clan_target_mark(own, target, mark))
                }
        })
    }

    /// The own record's clan id, alliance and duty, all 0 outside a clan: what CSC-010's clan marks read for the local
    /// player (Q-2483).
    pub(super) fn clan_own_record(&self) -> (u32, u32, u8) {
        self.clan
            .record
            .as_ref()
            .map_or((0, 0, 0), |record| (record.id, record.alliance, self.clan.duty))
    }

    fn clan_local_mark(&self, mark: &str) -> bool {
        if let Some((key, value)) = mark.split_once('<') {
            let value = value.trim().parse::<u64>().ok();
            let player = self.player.as_ref();
            let current = match key.trim() {
                "level" => player.map(|player| u64::from(player.character.summary.level)),
                "money" => self.hud.as_ref().map(|hud| hud.item_info.tooltip.carried.money),
                _ => None,
            };
            return current.zip(value).is_some_and(|(current, limit)| current < limit);
        }
        let own = self.world_entities().and_then(|store| store.own_entity());
        let record = self.clan.record.as_ref();
        match mark {
            "top_clan" => self.own_top_clan(),
            "in_clan" => record.is_some(),
            "in_alliance" => record.is_some_and(|record| record.alliance != 0),
            "alliance_leader" => record.is_some_and(|record| record.alliance != 0 && record.alliance_leader),
            "selected_self" => self
                .clan_member()
                .is_some_and(|member| self.clan_is_self(&member.name)),
            "gm" => own.is_some_and(|own| own.state & state_bits::GM != 0),
            "room" => own.and_then(|own| own.social.as_ref()?.room.as_ref()).is_some(),
            _ => {
                if let Some(permission) = mark.strip_prefix("clan_perm:") {
                    self.clan_permission(permission)
                } else if let Some(feature) = mark.strip_prefix("clan_feature:") {
                    self.clan_feature(feature)
                } else if let Some(duty) = mark.strip_prefix("clan_duty:") {
                    record.is_some() && duty.parse::<u8>() == Ok(self.clan.duty)
                } else if let Some(range) = mark.strip_prefix("clan_tier:") {
                    record.is_some_and(|record| clan::in_range(record.tier, range))
                } else if let Some(range) = mark.strip_prefix("clan_grade:") {
                    record.is_some_and(|record| clan::in_range(record.grade, range))
                } else if let Some(area) = mark.strip_prefix("area:") {
                    area.parse().is_ok_and(|code| self.clan.areas.contains(&code))
                } else {
                    own.is_some_and(|own| {
                        self.hud
                            .as_ref()
                            .is_some_and(|hud| hud.social_plate_mark(own, own, mark))
                    })
                }
            }
        }
    }

    fn clan_target_mark(&self, own: &Entity, target: &Entity, mark: &str) -> bool {
        use crate::{hud, session::messages::EntityKind};
        use cs_profile::engine::hud::{RelationUse, neutral_nations, neutral_types};
        let profile = &self.content.profile;
        let tag = target.social.as_ref().and_then(|tag| tag.clan.as_ref());
        if mark == "in_clan" {
            return tag.is_some();
        }
        if mark == "clan_chief" {
            return tag.is_some_and(|tag| u64::from(tag.duty) == number(profile, "clans.chief_duty", 1));
        }
        let kind = match target.kind {
            Kind::Player => EntityKind::Player,
            Kind::Npc => EntityKind::Npc,
            Kind::Monster => EntityKind::Monster,
            Kind::Item => EntityKind::Item,
        };
        let subject = rules::Subject {
            local: own.id == target.id,
            kind,
            nation: target.nation,
            npc_type: hud::plate_npc_type(target, &self.content.tables).unwrap_or_default(),
        };
        rules::relation(
            subject,
            own.nation,
            self.hud_player().zone,
            RelationUse::Target,
            &neutral_nations(profile),
            &neutral_types(profile),
        )
        .is_some_and(|relation| {
            rules::matches(mark, relation, kind, own.nation, &|mark| {
                (mark == "party"
                    && self
                        .world_entities
                        .as_ref()
                        .is_some_and(|world| world.targeting.party.contains(&target.id)))
                    || self
                        .hud
                        .as_ref()
                        .is_some_and(|hud| hud.social_plate_mark(target, own, mark))
            })
        })
    }

    fn clan_window(&self, name: &str) -> Option<WindowId> {
        let window = self
            .hud
            .as_ref()
            .and_then(|hud| hud.windows.m11_window(name))
            .or_else(|| self.ui.windows.named_window(name))?;
        self.ui.windows.window(window)?.tree.root()?;
        Some(window)
    }

    fn clan_node(&self, name: &str, control: &str) -> Option<NodeId> {
        self.hud.as_ref()?.m11_control(name, control)
    }

    fn clan_tree(&mut self, name: &str) -> Option<&mut UiTree> {
        let id = self.clan_window(name)?;
        Some(&mut self.ui.windows.window_mut(id)?.tree)
    }

    fn clan_visible(&self, name: &str) -> bool {
        self.clan_window(name)
            .and_then(|id| self.ui.windows.window(id))
            .is_some_and(|window| window.accepts_input())
    }

    fn clan_show(&mut self, name: &str, centre: bool) -> bool {
        let Some(id) = self.clan_window(name) else {
            return false;
        };
        if centre
            && !self.clan_visible(name)
            && let Some(window) = self.ui.windows.window(id)
        {
            let [left, top, right, bottom] = window.rect();
            let [width, height] = self.ui.windows.viewport();
            self.ui.windows.offset_window(
                id,
                [
                    (width as i32 - (right - left)) / 2 - left,
                    (height as i32 - (bottom - top)) / 2 - top,
                ],
            );
        }
        self.ui.windows.show(id, false)
    }

    fn clan_hide(&mut self, name: &str) {
        if let Some(window) = self.clan_window(name) {
            self.ui.windows.hide(window);
        }
    }

    fn clan_hit(&self, window: &str, control: &str, node: NodeId) -> bool {
        self.clan_node(window, control) == Some(node)
            && self.clan_visible(window)
            && self
                .clan_window(window)
                .and_then(|id| self.ui.windows.window(id))
                .is_some_and(|window| {
                    window.tree.is_visible(node) && window.tree.node(node).is_some_and(|node| !node.disabled)
                })
    }

    fn clan_set_text(&mut self, window: &str, control: &str, value: String) {
        if let Some(id) = self.clan_node(window, control)
            && let Some(node) = self.clan_tree(window).and_then(|tree| tree.node_mut(id))
        {
            node.text = Some(value);
        }
    }

    fn clan_entry(&self, window: &str, control: &str) -> Option<String> {
        let id = self.clan_node(window, control)?;
        let window = self.ui.windows.window(self.clan_window(window)?)?;
        window.tree.node(id)?.text.clone()
    }

    fn clan_clear_entry(&mut self, window: &str, control: &str) {
        let Some(id) = self.clan_node(window, control) else {
            return;
        };
        if let Some(node) = self.clan_tree(window).and_then(|tree| tree.node_mut(id)) {
            node.text = Some(String::new());
            node.control = cs_ui::controls::ControlState::Entry(Default::default());
        }
    }

    fn clan_prepare_entry(&mut self, window: &str, control: &str, limit: u16, replace: bool) {
        let Some(id) = self.clan_node(window, control) else {
            return;
        };
        if let Some(tree) = self.clan_tree(window) {
            if let Some(node) = tree.node_mut(id)
                && let NodeKind::Entry(spec) = &mut node.kind
            {
                spec.max_bytes = limit;
                spec.multi_line = false;
                spec.text.single_line = true;
                spec.digits = control == "edit_point";
                spec.replace_on_first_key = replace;
            }
            tree.focus_entry(Some(id));
        }
        self.clan_clear_entry(window, control);
    }

    fn clan_member(&self) -> Option<&ClanMember> {
        self.clan.members.as_ref()?.2.get(self.clan.selected?)
    }

    pub(super) fn clan_input(&mut self, frame: &UiFrame) {
        if self.screen == Screen::World {
            self.clan_page_input(frame);
            self.clan_points_input(frame);
            self.ranking_board_input(frame);
            for event in &frame.events {
                match *event {
                    cs_ui::UiEvent::Click { node } if self.clan_hit("clan_name", "btn_no", node) => {
                        self.clan_hide("clan_name")
                    }
                    cs_ui::UiEvent::Click { node } if self.clan_hit("clan_name", "btn_yes", node) => {
                        self.clan_name_submit()
                    }
                    cs_ui::UiEvent::Submit { node }
                        if self.clan_hit("clan_name", "Edit_Clan", node)
                            && self
                                .clan_node("clan_name", "btn_yes")
                                .is_some_and(|yes| self.clan_hit("clan_name", "btn_yes", yes)) =>
                    {
                        self.clan_name_submit()
                    }
                    _ => {}
                }
            }
        }
    }
}

fn matches_row(value: Option<&str>, key: &str) -> bool {
    matches!(value, Some("*")) || value == Some(key)
}

/// CSC-002 (Q-2457): a result row's `code`, where `*` stands for every failure and so never matches `ok`.
fn matches_code(value: Option<&str>, code: &str) -> bool {
    matches_row(value, code) && !(value == Some("*") && code == "ok")
}

fn optional_text(value: Option<&str>) -> Value<'_> {
    Value::Text(value.unwrap_or_default())
}

fn optional_uint(value: Option<u64>) -> Value<'static> {
    value.map_or(Value::Blank, Value::UInt)
}

#[cfg(test)]
#[path = "clan_tests.rs"]
mod tests;
