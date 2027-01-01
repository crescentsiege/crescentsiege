use std::collections::{BTreeMap, BTreeSet};

use cs_formats::{
    layout::NodeKind,
    strings::{format::Value, player::fold_case},
    table::Value as Column,
};
use cs_profile::{ProfileValue, engine::hud::TextEffect};
use cs_ui::{UiFrame, controls::ControlState, windows::WindowId};
use cs_world::entities::{Entity, Kind, Life};

use crate::{
    front::FrontRuntime,
    m10::{field, profile_str},
    session::{
        m10::ClientMessage as Request,
        messages::{CharId, EntityId, ServerMessage},
        npc::{Member, PartyCode, PartyDisbandedReason, PartyLootMode, PartyRemovedReason},
    },
    world::pick::Selection,
};

use super::BoxAnswer;

const PARTY: &str = "party";
const INVITE: &str = "party.invited";
const CONFIRM: &str = "party.confirm";
const BLOCK: &str = "social.refuse_party";

#[derive(Debug, Default)]
pub(super) struct State {
    members: Vec<Row>,
    party: Option<u32>,
    leader: Option<CharId>,
    pub(super) max_size: Option<u8>,
    loot: Option<PartyLootMode>,
    provisional: bool,
    selected: Option<CharId>,
    target: Option<Selection>,
    repeats: BTreeMap<String, f64>,
    invite: Option<(CharId, f64)>,
    confirmation: Option<Request>,
    dismissed: bool,
}

#[derive(Debug)]
struct Row {
    member: Member,
    bars: [Bar; 2],
    layers: BTreeSet<u8>,
}

impl Row {
    fn new(member: Member) -> Self {
        let mut row = Self {
            member,
            bars: [Bar::default(); 2],
            layers: BTreeSet::new(),
        };
        row.snap_bars();
        row
    }

    fn snap_bars(&mut self) {
        self.update_bars(None);
        for bar in &mut self.bars {
            bar.start = bar.target;
        }
    }

    fn update_bars(&mut self, animation: Option<(f64, f64)>) {
        for (bar, (current, max)) in self.bars.iter_mut().zip([
            (self.member.hp, self.member.hp_max),
            (self.member.mp, self.member.mp_max),
        ]) {
            if max != 0 {
                let target = (u64::from(current) * 100 / u64::from(max)).min(100) as f64;
                if target != bar.target {
                    let (start, at) =
                        animation.map_or((target, 0.0), |(now, rate)| (bar.value(now, rate), now));
                    *bar = Bar { start, target, at };
                }
            }
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct Bar {
    start: f64,
    target: f64,
    at: f64,
}

impl Bar {
    fn value(self, now: f64, rate: f64) -> f64 {
        let distance = self.target - self.start;
        let step = ((now - self.at).max(0.0) * rate).min(distance.abs());
        self.start + step.copysign(distance)
    }
}

impl State {
    fn row_mut(&mut self, id: CharId) -> Option<&mut Row> {
        self.members.iter_mut().find(|row| row.member.id == id)
    }

    pub(super) fn len(&self) -> usize {
        self.members.len()
    }

    pub(super) fn established(&self) -> bool {
        self.party.is_some() || !self.provisional && !self.members.is_empty()
    }

    pub(super) fn contains(&self, id: CharId) -> bool {
        self.members.iter().any(|row| row.member.id == id)
    }

    /// The party copy's member ids in display order.
    #[cfg(test)]
    pub(super) fn order(&self) -> Vec<CharId> {
        self.members.iter().map(|row| row.member.id).collect()
    }
}

impl FrontRuntime {
    fn party_own_id(&self) -> Option<CharId> {
        Some(self.player.as_ref()?.character.summary.id)
    }

    pub(super) fn party_is_leader(&self) -> bool {
        self.party_own_id()
            .is_some_and(|own| self.nqp.party.leader == Some(own))
            && self.nqp.party.established()
    }

    /// Whether the entity is a member of the player's party copy (HLP-020's `party_invite_shown`, Q-2057).
    pub(crate) fn party_has_entity(&self, id: EntityId) -> bool {
        self.nqp
            .party
            .members
            .iter()
            .any(|row| row.member.entity == Some(id))
    }

    /// NQP-066 (Q-2592, #238; CSC-160): `EntityName` renames the party copy's row of that player: the player's own
    /// row by its id when the entity is the player's own (that row may carry no entity), another's when its entity
    /// is that id. The window draws the new name on its next frame (NQP-060). The leader mark, the selection and the
    /// display order follow member ids, not names, and stay as they are.
    pub(crate) fn party_rename_entity(&mut self, id: EntityId, own: bool, name: &str) {
        let own = self.party_own_id().filter(|_| own);
        for row in &mut self.nqp.party.members {
            if Some(row.member.id) == own || row.member.entity == Some(id) {
                name.clone_into(&mut row.member.name);
            }
        }
    }

    pub(crate) fn hud_party(&self) -> (usize, bool) {
        let count = self.nqp.party.len();
        (count, count > 0 && !self.nqp.party.dismissed)
    }

    pub(crate) fn party_chat_enabled(&self) -> bool {
        self.nqp.party.len() != 0
    }

    pub(super) fn party_max_size(&self) -> u8 {
        self.nqp
            .party
            .max_size
            .unwrap_or_else(|| self.content.profile.int("party.max_size").unwrap_or(8) as u8)
            .clamp(2, 64)
    }

    fn party_rate(&self) -> f64 {
        self.content.profile.float("nqp.party.bar_rate").unwrap_or(50.0)
    }

    pub(super) fn party_zone(&self) -> u16 {
        self.player.as_ref().map_or(0, |player| player.zone)
    }

    pub(super) fn party_zone_listed(&self, key: &str) -> bool {
        self.content
            .profile
            .list(key)
            .is_some_and(|zones| zones.contains(&ProfileValue::Int(i64::from(self.party_zone()))))
    }

    pub(super) fn party_line(&mut self, key: &str, args: &[(&str, Value<'_>)]) {
        let text = self.party_text(key, args);
        if matches!(key, "party.invite_sent" | "party.invite_failed") || key.starts_with("party.board.") {
            self.party_line_resolved(text);
        } else {
            let colour = if key == "party.blocked_self" {
                "nqp.party.blocked_colour"
            } else {
                "nqp.party.line_colour"
            };
            self.party_print(text, self.nqp_colour(colour));
        }
    }

    pub(super) fn party_line_resolved(&mut self, text: String) {
        let colour = self
            .content
            .profile
            .int("nqp.party.info_colour")
            .unwrap_or(0xffffff00) as u32;
        self.party_print(text, colour);
    }

    fn party_print(&mut self, text: String, colour: u32) {
        if !text.is_empty() {
            self.nqp_info(text, colour);
        }
    }

    pub(super) fn party_text(&self, key: &str, args: &[(&str, Value<'_>)]) -> String {
        if let Some(text) = (crate::hud::Text {
            profile: &self.content.profile,
            catalog: &self.content.strings,
            language: &self.options.language,
        })
        .optional_format(key, args)
        {
            return text;
        }
        let english = match key {
            "party.no_target" => "Select a living player.",
            "party.invite_failed" => "{name} could not be invited.",
            "party.invite_sent" => "Party invitation sent to {name}.",
            INVITE => "{name} (level {level}, {class}) invites you to a party.",
            "party.blocked_self" => "Party invitations are blocked.",
            "party.block.on" => "Party invitations blocked.",
            "party.block.off" => "Party invitations allowed.",
            "party.joined" => "{name} joined the party.",
            "party.new_leader" => "{name} is the party leader.",
            "party.confirm_kick" => "Remove {name} from the party?",
            "party.confirm_leave" => "Leave the party?",
            "party.confirm_disband" => "Disband the party?",
            "party.locked" => "You cannot leave the party in this zone.",
            "party.sign.seeking" => "Seeking party ({low}–{high})",
            "party.sign.recruiting" => "Recruiting party members",
            _ => super::party_board::english(key).unwrap_or_else(|| party_outcome(key)),
        };
        cs_formats::strings::format::Formatter::new("en").format(english, |name| {
            args.iter()
                .find_map(|(key, value)| (*key == name).then_some(*value))
        })
    }

    pub(super) fn party_question(&self, key: &str, name: &str, level: u16, class: u16) -> String {
        let label = self
            .content
            .table("classes")
            .and_then(|classes| classes.get(u32::from(class)))
            .and_then(|row| match row.get("name") {
                Some(Column::Text(id)) => Some(self.nqp_text(id, &[])),
                _ => None,
            })
            .unwrap_or_default();
        self.party_text(
            key,
            &[
                ("name", Value::Text(name)),
                ("level", Value::Int(i64::from(level))),
                ("class", Value::Text(&label)),
            ],
        )
    }

    pub(super) fn observe_party(&mut self, message: &ServerMessage) {
        let own = self.party_own_id();
        let rate = self.party_rate();
        let now = self.time.now;
        let mut changed = true;
        match message {
            ServerMessage::PartyInfo {
                party,
                leader,
                loot,
                max_size,
            } => {
                if self.nqp.party.party != Some(*party) {
                    self.clear_party();
                }
                self.nqp.party.party = Some(*party);
                self.nqp.party.leader = Some(*leader);
                self.nqp.party.max_size = Some(*max_size);
                self.nqp.party.loot = Some(*loot);
                for row in &mut self.nqp.party.members {
                    row.snap_bars();
                }
            }
            ServerMessage::PartyMember { member } => {
                let mut member = member.clone();
                if Some(member.id) == own
                    && let Some(player) = &self.player
                {
                    let character = &player.character;
                    member.level = character.summary.level;
                    member.class = character.summary.class;
                    (member.hp, member.hp_max) = (character.hp, character.hp_max);
                    (member.mp, member.mp_max) = (character.mp, character.mp_max);
                }
                if self.nqp.party.provisional {
                    self.nqp.party.members.clear();
                    self.nqp.party.provisional = false;
                }
                if member.leader && self.nqp.party.leader.is_none() {
                    self.nqp.party.leader = Some(member.id);
                }
                if let Some(row) = self.nqp.party.row_mut(member.id) {
                    row.member = member;
                    row.snap_bars();
                } else if self.nqp.party.len() < 64 {
                    let index = if self.nqp.party.leader == Some(member.id) {
                        0
                    } else if Some(member.id) == own
                        && self
                            .content
                            .profile
                            .bool("nqp.party.join_self_first")
                            .unwrap_or(false)
                    {
                        // NQP-066 (Q-1982, Q-1983): a non-leader player's own row goes right after the leader's, or
                        // first while the leader's row has not arrived (that row then takes the first row itself).
                        let leader = self.nqp.party.leader;
                        self.nqp
                            .party
                            .members
                            .iter()
                            .position(|row| Some(row.member.id) == leader)
                            .map_or(0, |index| index + 1)
                    } else {
                        self.nqp.party.len()
                    };
                    self.nqp.party.members.insert(index, Row::new(member.clone()));
                    for row in self.nqp.party.members.iter_mut().skip(index + 1) {
                        row.snap_bars();
                    }
                    self.nqp.party.dismissed = false;
                    if Some(member.id) != own {
                        self.party_line("party.joined", &[("name", Value::Text(&member.name))]);
                    }
                    self.board_maybe_recruit();
                }
            }
            ServerMessage::PartyRefused { name, code, detail } => {
                self.party_result_line("party.refused", *code, Some(name), detail.as_ref());
                if self.nqp.party.provisional {
                    self.clear_party();
                }
                changed = false;
            }
            ServerMessage::PartyRemoved { member, reason } => {
                let reason = removed_reason(*reason);
                if Some(*member) == own {
                    self.clear_party();
                    self.party_line(&format!("party.removed.{reason}"), &[]);
                } else if let Some(index) = self
                    .nqp
                    .party
                    .members
                    .iter()
                    .position(|row| row.member.id == *member)
                {
                    let row = self.nqp.party.members.remove(index);
                    for shifted in self.nqp.party.members.iter_mut().skip(index) {
                        shifted.snap_bars();
                    }
                    self.party_line(
                        &format!("party.member_removed.{reason}"),
                        &[("name", Value::Text(&row.member.name))],
                    );
                }
            }
            ServerMessage::PartyDisbanded { reason } => {
                self.clear_party();
                if let Some(reason) = disband_reason(*reason) {
                    self.party_line(&format!("party.disbanded.{reason}"), &[]);
                }
            }
            ServerMessage::PartyLeader { member } => {
                self.nqp.party.leader = Some(*member);
                let rows = &mut self.nqp.party.members;
                if let Some(index) = rows.iter().position(|row| row.member.id == *member)
                    && let Some(rows) = rows.get_mut(..=index)
                {
                    rows.rotate_right(1);
                    if index != 0 {
                        for row in rows.iter_mut() {
                            row.snap_bars();
                        }
                    }
                    if Some(*member) != own
                        && let Some(row) = rows.first()
                    {
                        let name = row.member.name.clone();
                        self.party_line("party.new_leader", &[("name", Value::Text(&name))]);
                    }
                }
                if !self.party_is_leader() {
                    self.board_clear_asks();
                }
            }
            ServerMessage::PartyMemberInfo {
                member,
                level,
                class,
                zone,
                online,
                entity,
            } => {
                if let Some(row) = self.nqp.party.row_mut(*member) {
                    if Some(*member) != own {
                        row.member.level = *level;
                        row.member.class = *class;
                    }
                    row.member.zone = *zone;
                    row.member.online = *online;
                    row.member.entity = *entity;
                }
            }
            ServerMessage::PartyVitals { vitals } => {
                for vital in vitals {
                    if Some(vital.member) != own
                        && let Some(row) = self.nqp.party.row_mut(vital.member)
                    {
                        row.member.hp = vital.hp;
                        row.member.hp_max = vital.hp_max;
                        row.member.mp = vital.mp;
                        row.member.mp_max = vital.mp_max;
                        row.update_bars(Some((now, rate)));
                    }
                }
            }
            ServerMessage::SelfStats {
                hp,
                hp_max,
                mp,
                mp_max,
                ..
            } => {
                if let Some(row) = own.and_then(|id| self.nqp.party.row_mut(id)) {
                    row.member.hp = *hp;
                    row.member.hp_max = *hp_max;
                    row.member.mp = *mp;
                    row.member.mp_max = *mp_max;
                    row.update_bars(Some((now, rate)));
                }
                changed = false;
            }
            ServerMessage::LevelChange { id, level, .. } => {
                if self.world_entities().and_then(|store| store.own()) == Some(*id)
                    && let Some(row) = own.and_then(|id| self.nqp.party.row_mut(id))
                {
                    row.member.level = *level;
                }
                changed = false;
            }
            ServerMessage::ClassChanged { id, class } => {
                if self.world_entities().and_then(|store| store.own()) == Some(*id)
                    && let Some(row) = own.and_then(|id| self.nqp.party.row_mut(id))
                {
                    row.member.class = *class;
                }
                changed = false;
            }
            ServerMessage::PartyStatus { member, kind, on } => {
                if Some(*member) != own
                    && let Some(row) = self.nqp.party.row_mut(*member)
                {
                    if *on {
                        row.layers.insert(*kind);
                    } else {
                        row.layers.remove(kind);
                    }
                }
                changed = false;
            }
            ServerMessage::PartyInvited {
                from,
                name,
                level,
                class,
                expires,
            } => {
                self.receive_party_invite(*from, name, *level, *class, *expires);
                changed = false;
            }
            ServerMessage::PartyResult { code, detail } => {
                self.party_result_line("party.result", *code, None, detail.as_ref());
                changed = false;
            }
            _ => return,
        }
        if changed {
            self.sync_party_target(true);
        }
    }

    fn clear_party(&mut self) {
        self.nqp.party.members.clear();
        self.nqp.party.party = None;
        self.nqp.party.provisional = false;
        self.nqp.party.leader = None;
        self.nqp.party.max_size = None;
        self.nqp.party.loot = None;
        self.nqp.party.selected = None;
        self.nqp.party.dismissed = false;
        self.nqp.party.confirmation = None;
        self.close_box(CONFIRM);
        self.set_world_party(Vec::new());
        if let Some(hud) = &mut self.hud {
            hud.chat.set_party_available(false);
        }
        self.board_party_cleared();
        if let Some(window) = self.nqp_window(PARTY) {
            self.ui.windows.hide_immediately(window);
        }
    }

    pub(super) fn party_for_zone(&mut self) {
        self.close_box(CONFIRM);
        self.nqp.party.confirmation = None;
        if self
            .content
            .profile
            .bool("nqp.party.invite_zone_close")
            .unwrap_or(false)
        {
            self.nqp.party.invite = None;
            self.close_box(INVITE);
        }
        self.nqp.party.selected = None;
        self.nqp.party.target = None;
        self.set_world_party(Vec::new());
    }

    pub(super) fn sync_party_target(&mut self, members_changed: bool) {
        let target = self.world_target();
        if members_changed {
            let available = self.party_chat_enabled();
            if let Some(hud) = &mut self.hud {
                hud.chat.set_party_available(available);
            }
            let zone = self.party_zone();
            let members = self
                .nqp
                .party
                .members
                .iter()
                .filter_map(|row| {
                    (row.member.online && row.member.zone == zone)
                        .then_some(row.member.entity)
                        .flatten()
                })
                .collect();
            self.set_world_party(members);
        }
        if target != self.nqp.party.target {
            self.nqp.party.target = target;
            self.nqp.party.selected = self.party_target_row().map(|(_, row)| row.id);
        } else if members_changed {
            self.nqp.party.selected = self
                .party_target_row()
                .map(|(_, row)| row.id)
                .or_else(|| self.nqp.party.selected.filter(|&id| self.nqp.party.contains(id)));
        }
    }

    pub(crate) fn selected_party_member(&self) -> Option<Option<u32>> {
        let selected = self.nqp.party.selected?;
        let row = self
            .nqp
            .party
            .members
            .iter()
            .find(|row| row.member.id == selected)?;
        Some(
            row.member
                .entity
                .filter(|_| row.member.online && row.member.zone == self.party_zone()),
        )
    }

    fn party_target_row(&self) -> Option<(usize, &Member)> {
        let Some(Selection::Entity(id)) = self.world_target() else {
            return None;
        };
        let zone = self.party_zone();
        self.nqp
            .party
            .members
            .iter()
            .map(|row| &row.member)
            .enumerate()
            .find(|(_, member)| member.entity == Some(id) && member.zone == zone && member.online)
    }

    fn receive_party_invite(&mut self, from: CharId, name: &str, level: u16, class: u16, expires: u16) {
        if expires == 0 {
            return;
        }
        if self.party_zone_listed("nqp.party.accept_zones") {
            self.nqp_send(Request::PartyAnswer {
                from,
                accept: true,
                blocked: false,
            });
        } else if self
            .current_setting(BLOCK)
            .and_then(toml::Value::as_bool)
            .unwrap_or(false)
        {
            self.nqp_send(Request::PartyAnswer {
                from,
                accept: false,
                blocked: true,
            });
            self.party_line("party.blocked_self", &[]);
        } else {
            let text = self.party_question(INVITE, name, level, class);
            self.nqp_box(INVITE, text, true);
            self.nqp.party.invite = self
                .has_yes_no_controls(INVITE)
                .then_some((from, self.time.now + f64::from(expires)));
            if self.nqp.party.invite.is_none() {
                self.close_box(INVITE);
            }
        }
    }

    /// REF-020A (Q-1890): whether the client shows a party invitation it can still answer (NQP-065's box).
    #[cfg(feature = "dev")]
    pub(crate) fn replay_party_invited(&self) -> bool {
        self.nqp.party.invite.is_some()
    }

    /// REF-020A (Q-1890): the replay's character accepts the party invitation the client shows, as the box's Yes
    /// button does (NQP-065); `false` when it shows none.
    #[cfg(feature = "dev")]
    pub(crate) fn replay_accept_party_invite(&mut self) -> bool {
        self.replay_party_invited()
            && self.dispatch(crate::front::ScreenAction::BoxAnswer {
                role: INVITE.into(),
                answer: BoxAnswer::Yes,
                text: None,
            })
    }

    /// REF-020A (Q-1890): the party copy in display order: each member's name, and whether it has the leader mark.
    #[cfg(feature = "dev")]
    pub(crate) fn replay_party_rows(&self) -> Vec<(String, bool)> {
        self.nqp
            .party
            .members
            .iter()
            .map(|row| {
                (
                    row.member.name.clone(),
                    self.nqp.party.leader == Some(row.member.id),
                )
            })
            .collect()
    }

    /// Q-1906 (REF-020A): the HP, maximum HP, MP and maximum MP the party row of the member named `name` draws.
    #[cfg(feature = "dev")]
    pub(crate) fn replay_party_vitals(&self, name: &str) -> Option<[u32; 4]> {
        self.nqp
            .party
            .members
            .iter()
            .find(|row| row.member.name == name)
            .map(|row| {
                let member = &row.member;
                [member.hp, member.hp_max, member.mp, member.mp_max]
            })
    }

    pub(crate) fn party_invite_name(&mut self, name: String) {
        self.party_send_invite(name, None, true, true);
    }

    pub(super) fn party_invite_from_board(&mut self, name: String) {
        self.party_send_invite(name, None, false, true);
    }

    fn party_send_invite(
        &mut self,
        name: String,
        entity: Option<u32>,
        report_failure: bool,
        report_sent: bool,
    ) {
        if entity.is_some_and(|id| {
            self.world_entities()
                .and_then(|store| store.get(id))
                .is_none_or(|target| target.kind != Kind::Player || target.life != Life::Alive)
        }) {
            self.party_print(self.party_text("party.no_target", &[]), 0xffff0000);
            return;
        }
        let now = self.time.now;
        let repeat = self.content.profile.float("nqp.party.repeat").unwrap_or(3.0);
        self.nqp.party.repeats.retain(|_, last| now - *last < repeat);
        let folded = fold_case(&name).into_owned();
        if name.is_empty() {
            return;
        }
        if self.nqp.party.repeats.contains_key(&folded) {
            if report_failure {
                self.party_line("party.invite_failed", &[("name", Value::Text(&name))]);
            }
            return;
        }
        self.nqp.party.repeats.insert(folded.clone(), now);
        let target = self.world_entities().and_then(|store| {
            if let Some(id) = entity {
                store.get(id)
            } else {
                store
                    .remote()
                    .find(|entity| entity.kind == Kind::Player && fold_case(&entity.name) == folded)
            }
        });
        if let Some(target) = target
            && self.content.profile.bool("nqp.party.check_level").unwrap_or(true)
            && !self.party_level_allowed(target)
        {
            self.party_line_resolved(self.party_text("party.refused.level", &[("name", Value::Text(&name))]));
            return;
        }
        if self.nqp.party.established()
            && !self.party_is_leader()
            && !self.content.profile.bool("party.members_invite").unwrap_or(false)
        {
            if report_failure {
                self.party_line("party.invite_failed", &[("name", Value::Text(&name))]);
            }
            return;
        }
        if self.nqp_send(Request::PartyInvite { name: name.clone() }) {
            if report_sent {
                self.party_line("party.invite_sent", &[("name", Value::Text(&name))]);
            }
            if self.nqp.party.members.is_empty()
                && self
                    .content
                    .profile
                    .bool("nqp.party.provisional_row")
                    .unwrap_or(false)
                && let Some(player) = &self.player
            {
                let own = &player.character.summary;
                let member = Member {
                    id: own.id,
                    entity: self
                        .world_entities()
                        .and_then(|store| store.own_entity())
                        .map(|entity| entity.id),
                    name: own.name.clone(),
                    level: own.level,
                    race: own.race,
                    class: own.class,
                    nation: own.nation,
                    leader: true,
                    hp: player.character.hp,
                    hp_max: player.character.hp_max,
                    mp: player.character.mp,
                    mp_max: player.character.mp_max,
                    zone: player.zone,
                    online: true,
                };
                self.nqp.party.leader = Some(own.id);
                self.nqp.party.provisional = true;
                self.nqp.party.members.push(Row::new(member));
                self.sync_party_target(true);
            }
        }
    }

    pub(crate) fn party_menu_action(&mut self, action: &str, id: u32, name: String) {
        match action {
            "party_invite" => self.party_send_invite(name, Some(id), true, true),
            "party_request" => self.board_ask(name),
            "party_remove" if self.world_target() == Some(Selection::Entity(id)) => {
                self.party_server_action(action, &[]);
            }
            _ => {}
        }
    }

    pub(crate) fn party_server_action(&mut self, action: &str, words: &[String]) -> bool {
        match action {
            "party_invite" | "party_invite_quiet" => {
                let quiet = action == "party_invite_quiet";
                let target = match self.world_target() {
                    Some(Selection::Entity(id)) => self
                        .world_entities()
                        .and_then(|store| store.get(id))
                        .filter(|entity| {
                            entity.kind == Kind::Player
                                && entity.life == Life::Alive
                                && !entity.hidden_enemy()
                                && (!quiet || !self.world_hostile(entity.id))
                        })
                        .map(|entity| (entity.name.clone(), entity.id)),
                    _ => None,
                };
                if let Some((name, id)) = target {
                    self.party_send_invite(name, Some(id), !quiet, !quiet);
                } else {
                    self.nqp_info(self.party_text("party.no_target", &[]), 0xffff0000);
                }
            }
            "party_request" => {
                if let Some(Selection::Entity(id)) = self.world_target()
                    && let Some(target) = self
                        .world_entities()
                        .and_then(|store| store.get(id))
                        .filter(|entity| entity.kind == Kind::Player && !entity.hidden_enemy())
                {
                    self.board_ask(target.name.clone());
                }
            }
            "party_remove" => {
                if self.party_is_leader()
                    && let Some((_, member)) = self.party_target_row()
                    && Some(member.id) != self.party_own_id()
                {
                    self.confirm_party(
                        Request::PartyKick { member: member.id },
                        "party.confirm_kick",
                        &member.name.clone(),
                    );
                }
            }
            "party_button" => {
                self.party_button();
            }
            "party_leave" => {
                if !self.party_locked() {
                    self.nqp_send(Request::PartyLeave {});
                }
            }
            "party_promote" => {
                if let Some((_, member)) = self.party_target_row() {
                    self.nqp_send(Request::PartyPromote { member: member.id });
                }
            }
            "party_disband" => {
                self.nqp_send(Request::PartyDisband {});
            }
            "party_loot" => {
                let mode = match words.first().map(String::as_str) {
                    Some("taker") => PartyLootMode::Taker,
                    Some("round_robin") => PartyLootMode::RoundRobin,
                    Some("random") => PartyLootMode::Random,
                    _ => return true,
                };
                self.nqp_send(Request::PartyLoot { mode });
            }
            "party_block" | "party_allow" => {
                let blocked = action == "party_block";
                if self
                    .settings
                    .store
                    .commit(BLOCK, toml::Value::Boolean(blocked))
                    .is_ok()
                {
                    self.party_line(
                        if blocked {
                            "party.block.on"
                        } else {
                            "party.block.off"
                        },
                        &[],
                    );
                }
            }
            "board" => self.open_party_board(),
            _ => return false,
        }
        true
    }

    fn party_locked(&mut self) -> bool {
        let locked = self.party_zone_listed("nqp.party.locked_zones");
        if locked {
            self.nqp_box("party.locked", self.party_text("party.locked", &[]), false);
        }
        locked
    }

    fn confirm_party(&mut self, request: Request, text: &str, name: &str) {
        self.nqp_box(
            CONFIRM,
            self.party_text(text, &[("name", Value::Text(name))]),
            true,
        );
        self.nqp.party.confirmation = self.has_yes_no_controls(CONFIRM).then_some(request);
        if self.nqp.party.confirmation.is_none() {
            self.close_box(CONFIRM);
        }
    }

    pub(in crate::front) fn party_box_answer(&mut self, role: &str, answer: BoxAnswer) -> bool {
        match role {
            INVITE => {
                if let Some((from, expiry)) = self.nqp.party.invite.take()
                    && self.time.now < expiry
                    && matches!(answer, BoxAnswer::Yes | BoxAnswer::No)
                {
                    self.nqp_send(Request::PartyAnswer {
                        from,
                        accept: answer == BoxAnswer::Yes,
                        blocked: false,
                    });
                }
            }
            CONFIRM => {
                if let Some(request) = self.nqp.party.confirmation.take()
                    && answer == BoxAnswer::Yes
                {
                    let valid = match request {
                        Request::PartyKick { member } => {
                            self.party_is_leader() && self.nqp.party.contains(member)
                        }
                        Request::PartyDisband {} => self.party_is_leader(),
                        Request::PartyLeave {} => self.nqp.party.established() && !self.party_locked(),
                        _ => false,
                    };
                    if valid {
                        self.nqp_send(request);
                    }
                }
            }
            _ => return self.board_box_answer(role, answer),
        }
        true
    }

    pub(super) fn advance_party(&mut self) {
        if self
            .nqp
            .party
            .invite
            .is_some_and(|(_, expiry)| self.time.now >= expiry)
        {
            self.nqp.party.invite = None;
            self.close_box(INVITE);
        }
        self.sync_party_target(false);
        if let Some(window) = self.nqp_window(PARTY) {
            let showing = self.nqp.party.len() != 0 && !self.nqp.party.dismissed;
            if showing {
                self.ui.windows.show_managed(window);
                self.render_party(window);
            } else {
                self.ui.windows.hide_immediately(window);
            }
        }
    }

    pub(super) fn party_player_menu_input(&mut self, frame: &UiFrame) {
        const MENU: &str = "player_menu";
        let Some(window) = self.nqp_window(MENU) else {
            return;
        };
        let Some((tree, root)) = self
            .ui
            .windows
            .window(window)
            .filter(|window| window.accepts_input())
            .and_then(|window| Some((&window.tree, window.tree.root()?)))
        else {
            return;
        };
        let action = self
            .content
            .profile
            .list("menu.fixed")
            .unwrap_or_default()
            .iter()
            .find_map(|row| {
                if field(row, "shown") == Some(&ProfileValue::Bool(false)) {
                    return None;
                }
                let action = field(row, "action").and_then(profile_str)?;
                if !matches!(action, "party_invite" | "party_request" | "party_remove") {
                    return None;
                }
                let control = field(row, "control").and_then(profile_str)?;
                let node = self
                    .hud
                    .as_ref()
                    .and_then(|hud| hud.m11_control(MENU, &format!("base_default/{control}")))
                    .or_else(|| crate::hud::find_control(tree, [root], ["base_default", control]))?;
                (tree.is_visible(node) && frame.events.contains(&cs_ui::UiEvent::Click { node }))
                    .then(|| action.to_owned())
            });
        if let Some(action) = action {
            self.ui.windows.hide(window);
            self.party_server_action(&action, &[]);
        }
    }

    pub(super) fn party_input(&mut self, frame: &UiFrame, escape: Option<WindowId>) {
        let Some(window) = self.nqp_window(PARTY) else {
            return;
        };
        if escape == Some(window) {
            self.nqp.party.dismissed = true;
            self.ui.windows.hide_immediately(window);
            return;
        }
        if !self
            .ui
            .windows
            .window(window)
            .is_some_and(|window| window.accepts_input())
        {
            return;
        }
        let count = self.nqp.party.len();
        for index in 0..count {
            if self.nqp_control(PARTY, &format!("static_name_{index}")).is_none() {
                break;
            }
            let swap = if self.nqp_clicked(frame, PARTY, &format!("btn_up_{index}")) {
                Some((index + count - 1) % count)
            } else if self.nqp_clicked(frame, PARTY, &format!("btn_down_{index}")) {
                Some((index + 1) % count)
            } else {
                None
            };
            if let Some(other) = swap {
                if let Ok([first, second]) = self.nqp.party.members.get_disjoint_mut([index, other]) {
                    std::mem::swap(first, second);
                    first.snap_bars();
                    second.snap_bars();
                    self.sync_party_target(true);
                }
                break;
            }
            if self.nqp_clicked(frame, PARTY, &format!("area_{index}"))
                || self.nqp_clicked(frame, PARTY, &format!("static_name_{index}"))
            {
                if let Some(row) = self.nqp.party.members.get(index) {
                    let id = row.member.id;
                    let target = row
                        .member
                        .entity
                        .filter(|_| row.member.online && row.member.zone == self.party_zone());
                    self.select_party_target(target);
                    self.nqp.party.target = self.world_target();
                    self.nqp.party.selected = Some(id);
                }
                break;
            }
        }
        if self.nqp.party.established() && self.nqp_clicked(frame, PARTY, "btn_party") && self.party_button()
        {
            return;
        }
        self.render_party(window);
    }

    /// NQP-067's leave step, shared by `btn_party` and the HUD command `server` `party_button` (Q-2057): as leader a
    /// targeted member in display row 2 or later is kicked, else the party is disbanded (or left with
    /// `nqp.party.leader_button = "leave"`); a member leaves. Each asks first. Out of a party it does nothing. True
    /// when it asked the leader's question.
    fn party_button(&mut self) -> bool {
        if !self.nqp.party.established() {
            return false;
        }
        if self.party_is_leader() {
            if let Some((index, member)) = self.party_target_row()
                && index >= 1
                && Some(member.id) != self.party_own_id()
            {
                self.confirm_party(
                    Request::PartyKick { member: member.id },
                    "party.confirm_kick",
                    &member.name.clone(),
                );
                return true;
            }
            if self.content.profile.str("nqp.party.leader_button") != Some("leave") {
                self.confirm_party(Request::PartyDisband {}, "party.confirm_disband", "");
                return true;
            }
        }
        if !self.party_locked() {
            self.confirm_party(Request::PartyLeave {}, "party.confirm_leave", "");
        }
        false
    }

    fn render_party(&mut self, window: WindowId) {
        let profile = &self.content.profile;
        let name_effect = TextEffect::from_profile(profile, "nqp.party.name_effect");
        let leader_colour = profile.int("nqp.party.leader_colour").unwrap_or(0xffffff00) as u32;
        let layers = profile.list("nqp.party.layers").unwrap_or_default();
        let period = profile.float("nqp.party.layer_period").unwrap_or(1.0);
        let rate = self.party_rate();
        let own = self.party_own_id();
        let now = self.time.now;
        let own_layers = self.hud.as_ref().map_or(&[][..], |hud| hud.status_layers());
        let controls: Vec<_> = (0..64)
            .map_while(|i| {
                let find = |role: &str| self.nqp_control(PARTY, &format!("{role}_{i}"));
                Some((
                    find("static_name")?,
                    [
                        "progress_hp",
                        "progress_mp",
                        "area",
                        "btn_up",
                        "btn_down",
                        "class",
                        "txt_level",
                    ]
                    .map(find),
                    layers
                        .iter()
                        .filter_map(|layer| {
                            let suffix = field(layer, "suffix").and_then(profile_str)?;
                            let ProfileValue::Int(kind) = field(layer, "kind")? else {
                                return None;
                            };
                            Some((
                                *kind as u8,
                                self.nqp_control(PARTY, &format!("progress_hp_{i}_{suffix}"))?,
                            ))
                        })
                        .collect::<Vec<_>>(),
                ))
            })
            .collect();
        let Some(window) = self.ui.windows.window_mut(window) else {
            return;
        };
        for (index, (name, [hp, mp, area, up, down, class, level], layers)) in
            controls.into_iter().enumerate()
        {
            let row = self.nqp.party.members.get(index);
            let occupied = row.is_some();
            for node in [Some(name), mp, area, up, down, class, level]
                .into_iter()
                .flatten()
            {
                window.tree.set_hidden(node, !occupied);
            }
            let label = row.map(|row| {
                (
                    row.member.name.as_str(),
                    if self.nqp.party.leader == Some(row.member.id) {
                        leader_colour
                    } else {
                        0xffffffff
                    },
                )
            });
            set_party_label(&mut window.tree, name, label, Some(name_effect));
            if let Some(level) = level {
                let value = row.map(|row| row.member.level.to_string());
                party_label(
                    &mut window.tree,
                    level,
                    value.as_deref().map(|text| (text, 0xffffffff)),
                );
            }
            if let Some(node) = window.tree.node_mut(name) {
                node.tooltip = row.map(|row| {
                    cs_formats::layout::TextValue::Literal(format!(
                        "{} · {}",
                        row.member.name, row.member.level
                    ))
                });
            }
            let active: Vec<_> = layers
                .iter()
                .filter_map(|(kind, node)| {
                    let row = row?;
                    let on = if Some(row.member.id) == own {
                        own_layers.contains(kind)
                    } else {
                        row.layers.contains(kind)
                    };
                    (on && window
                        .tree
                        .node(*node)
                        .is_some_and(|node| matches!(node.control, ControlState::Progress(_))))
                    .then_some(*node)
                })
                .collect();
            let layer = if active.is_empty() {
                None
            } else {
                active.get((now / period) as usize % active.len()).copied()
            };
            let [hp_value, mp_value] = row.map_or([0.0; 2], |row| row.bars.map(|bar| bar.value(now, rate)));
            for (node, value, hidden) in [
                (hp, hp_value, !occupied || layer.is_some()),
                (mp, mp_value, !occupied),
            ]
            .into_iter()
            .chain(
                layers
                    .into_iter()
                    .map(|(_, node)| (Some(node), hp_value, Some(node) != layer)),
            ) {
                if let Some(node) = node {
                    window.tree.set_hidden(node, hidden);
                    if let Some(node) = window.tree.node_mut(node)
                        && let ControlState::Progress(progress) = &mut node.control
                    {
                        progress.set_exact(0, 100, value);
                    }
                }
            }
        }
    }

    pub(crate) fn party_level_band(&self, level: u16) -> (u16, u16) {
        self.content
            .rules
            .as_ref()
            .and_then(|rules| {
                let mut rules = rules.lock().ok()?;
                if !rules.is_scripted("party_level_band") || rules.is_disabled("party_level_band") {
                    return None;
                }
                let band = rules
                    .call(
                        "party_level_band",
                        &[cs_script::Value::Int(i64::from(level.max(1)))],
                    )
                    .ok()?;
                if rules.consecutive_failures("party_level_band") != 0 {
                    return None;
                }
                let low = u16::try_from(band.field("low")?.as_int()?).ok()?;
                let high = u16::try_from(band.field("high")?.as_int()?).ok()?;
                (low <= high).then_some((low, high))
            })
            .unwrap_or_else(|| {
                let configured = self.content.profile.int("level.max").filter(|&max| max > 0);
                let table_max = self.content.tables.get("levels").and_then(|levels| {
                    levels
                        .rows()
                        .filter_map(|row| match row.key() {
                            cs_formats::table::KeyRef::U32(level) => u16::try_from(level).ok(),
                            _ => None,
                        })
                        .max()
                        .map(|level| i64::from(level.saturating_add(1)))
                });
                (1, configured.or(table_max).unwrap_or(i64::from(u16::MAX)) as u16)
            })
    }

    fn party_level_allowed(&self, target: &Entity) -> bool {
        let Some(own) = self.world_entities().and_then(|store| store.own_entity()) else {
            return true;
        };
        let zone = self.party_zone();
        let scripted = self.content.rules.as_ref().and_then(|rules| {
            let mut rules = rules.lock().ok()?;
            if !rules.is_scripted("party_level_ok") || rules.is_disabled("party_level_ok") {
                return None;
            }
            let output = rules
                .call(
                    "party_level_ok",
                    &[
                        party_view(own, zone),
                        party_view(target, zone),
                        cs_script::Value::enum_name("client"),
                    ],
                )
                .ok()?;
            if rules.consecutive_failures("party_level_ok") != 0 {
                return None;
            }
            output.field("allowed")?.as_bool()
        });
        scripted.unwrap_or_else(|| {
            let (low, high) = self.party_level_band(target.level);
            (low..=high).contains(&own.level)
        })
    }

    pub(super) fn party_result_line(
        &mut self,
        prefix: &str,
        code: PartyCode,
        name: Option<&str>,
        detail: Option<&crate::session::messages::ItemDetail>,
    ) {
        if let Some(detail) = detail {
            self.party_print(
                self.nqp_personal(detail.text.as_str(), &detail.args),
                self.nqp_colour("nqp.party.line_colour"),
            );
        } else {
            let key = format!("{prefix}.{}", party_code(code));
            if let Some(name) = name {
                self.party_line(&key, &[("name", Value::Text(name))]);
            } else {
                self.party_line(&key, &[]);
            }
        }
    }
}

fn party_view(entity: &Entity, zone: u16) -> cs_script::Value {
    use cs_script::{Value, View};
    let integer = |value: u32| Value::Int(value.into());
    Value::View(View::new([
        ("id", integer(entity.id)),
        ("kind", Value::enum_name("player")),
        ("name", Value::str(&entity.name)),
        ("nation", integer(entity.nation.into())),
        ("level", integer(entity.level.max(1).into())),
        (
            "race",
            entity
                .player
                .map_or(Value::Nil, |player| integer(player.race.into())),
        ),
        (
            "class",
            entity
                .player
                .map_or(Value::Nil, |player| integer(player.class.into())),
        ),
        ("zone", integer(zone.max(1).into())),
        ("hp", integer(entity.hp_pct.into())),
        ("hp_max", integer(100)),
        ("mp", integer(0)),
        ("mp_max", integer(0)),
        (
            "gm",
            integer(u32::from(
                entity.state & crate::session::messages::state_bits::GM != 0,
            )),
        ),
        (
            "protected",
            Value::Bool(entity.state & crate::session::messages::state_bits::PROTECTED != 0),
        ),
        (
            "posture",
            Value::enum_name(
                if entity.state & crate::session::messages::state_bits::SITTING != 0 {
                    "sitting"
                } else {
                    "standing"
                },
            ),
        ),
        ("stats", Value::map(Vec::<(String, Value)>::new())),
        ("base_values", Value::map(Vec::<(String, Value)>::new())),
        (
            "in_party",
            Value::Bool(entity.state & crate::session::messages::state_bits::IN_PARTY != 0),
        ),
        (
            "party_leader",
            Value::Bool(entity.state & crate::session::messages::state_bits::PARTY_LEADER != 0),
        ),
    ]))
}

pub(super) fn party_label(tree: &mut cs_ui::tree::UiTree, root: cs_ui::NodeId, label: Option<(&str, u32)>) {
    set_party_label(tree, root, label, None);
}

fn set_party_label(
    tree: &mut cs_ui::tree::UiTree,
    root: cs_ui::NodeId,
    label: Option<(&str, u32)>,
    effect: Option<TextEffect>,
) {
    let children = tree
        .node(root)
        .map_or_else(Vec::new, |node| node.children().to_vec());
    for id in std::iter::once(root).chain(children) {
        if let Some(node) = tree.node_mut(id)
            && let NodeKind::Text(spec) = &mut node.kind
        {
            node.text = Some(label.map_or("", |(text, _)| text).to_owned());
            if let Some((_, colour)) = label {
                spec.colour = colour;
            }
            if let Some(effect) = effect {
                crate::hud::set_text_effect(node, effect);
            }
        }
    }
}

pub(super) fn party_code(code: PartyCode) -> &'static str {
    match code {
        PartyCode::Ok => "ok",
        PartyCode::Declined => "declined",
        PartyCode::Blocked => "blocked",
        PartyCode::Timeout => "timeout",
        PartyCode::Self_ => "self",
        PartyCode::NotFound => "not_found",
        PartyCode::Busy => "busy",
        PartyCode::Pending => "pending",
        PartyCode::Full => "full",
        PartyCode::Level => "level",
        PartyCode::Nation => "nation",
        PartyCode::Zone => "zone",
        PartyCode::Region => "region",
        PartyCode::NotLeader => "not_leader",
        PartyCode::NotMember => "not_member",
        PartyCode::NotAllowed => "not_allowed",
        PartyCode::Other => "other",
        PartyCode::Clan => "clan",
        PartyCode::ClanZone => "clan_zone",
    }
}

fn removed_reason(reason: PartyRemovedReason) -> &'static str {
    match reason {
        PartyRemovedReason::Left => "left",
        PartyRemovedReason::Kicked => "kicked",
        PartyRemovedReason::Zone => "zone",
        PartyRemovedReason::Offline => "offline",
    }
}

/// The line's key for a disband reason; `event_over` (an event room ended) prints none.
fn disband_reason(reason: PartyDisbandedReason) -> Option<&'static str> {
    match reason {
        PartyDisbandedReason::Leader => Some("leader"),
        PartyDisbandedReason::TooFew => Some("too_few"),
        PartyDisbandedReason::LeaderLeft => Some("leader_left"),
        PartyDisbandedReason::Gm => Some("gm"),
        PartyDisbandedReason::EventOver => None,
    }
}

fn party_outcome(key: &str) -> &'static str {
    match key {
        "party.removed.left" => "You left the party.",
        "party.removed.kicked" => "You were removed from the party.",
        "party.removed.zone" => "You left the party when you changed zones.",
        "party.removed.offline" => "You were removed from the party while offline.",
        "party.member_removed.left" => "{name} left the party.",
        "party.member_removed.kicked" => "{name} was removed from the party.",
        "party.member_removed.zone" => "{name} left the party when they changed zones.",
        "party.member_removed.offline" => "{name} was removed from the party while offline.",
        "party.disbanded.leader" => "The leader disbanded the party.",
        "party.disbanded.too_few" => "The party disbanded because too few members remain.",
        "party.disbanded.leader_left" => "The party disbanded when its leader left.",
        "party.disbanded.gm" => "The party was disbanded by a GM.",
        "party.result.clan" | "party.refused.clan" => {
            "Only members of the leader's clan can join this party."
        }
        "party.result.clan_zone" | "party.refused.clan_zone" => {
            "Only members of the same clan can form a party here."
        }
        "party.result.ok" => "Party action completed.",
        "party.result.declined" => "The party action was declined.",
        "party.result.blocked" => "The party action was blocked.",
        "party.result.timeout" => "The party action timed out.",
        "party.result.self" => "You cannot perform that party action on yourself.",
        "party.result.not_found" => "The party member could not be found.",
        "party.result.busy" => "The party member is busy.",
        "party.result.pending" => "The party action is already pending.",
        "party.result.full" => "The party is full.",
        "party.result.level" => "The character is outside the party's level range.",
        "party.result.nation" => "The character is in a different nation.",
        "party.result.zone" => "The character is in a different zone.",
        "party.result.region" => "The character is in a different region.",
        "party.result.not_leader" => "Only the party leader can do that.",
        "party.result.not_member" => "That character is not in the party.",
        "party.result.not_allowed" => "That party action is unavailable.",
        "party.refused.declined" => "{name} declined the invitation.",
        "party.refused.blocked" => "{name} is refusing party invitations.",
        "party.refused.timeout" => "The invitation to {name} expired.",
        "party.refused.self" => "You cannot invite yourself.",
        "party.refused.not_found" => "{name} could not be found.",
        "party.refused.busy" => "{name} is busy.",
        "party.refused.pending" => "An invitation to {name} is already pending.",
        "party.refused.full" => "The party is full.",
        "party.refused.level" => "{name} is outside the party's level range.",
        "party.refused.nation" => "{name} is in a different nation.",
        "party.refused.zone" => "{name} is in a different zone.",
        "party.refused.region" => "{name} is in a different region.",
        "party.refused.not_leader" => "Only the party leader can invite.",
        "party.refused.not_member" => "{name} is no longer in the party.",
        "party.refused.not_allowed" => "The invitation to {name} is unavailable.",
        "party.refused.ok" => "The invitation to {name} succeeded.",
        "party.refused.other" => "The invitation to {name} failed.",
        _ => "The party action failed.",
    }
}

impl FrontRuntime {
    pub(crate) fn party_recruit_sign(&self, entity: &Entity) -> Option<String> {
        use crate::session::messages::state_bits::RECRUIT_MASK;
        match (entity.state & RECRUIT_MASK) >> 11 {
            1 => {
                let (low, high) = self.party_level_band(entity.level);
                Some(self.party_text(
                    "party.sign.seeking",
                    &[
                        ("low", Value::UInt(low.into())),
                        ("high", Value::UInt(high.into())),
                    ],
                ))
            }
            2 => Some(self.party_text("party.sign.recruiting", &[])),
            _ => None,
        }
    }

    pub(super) fn party_roster_overlay(&self, quads: &mut Vec<(cs_ui::NodeId, cs_ui::draw::UiQuad)>) {
        use cs_ui::draw::{UiQuad, UiTexture};
        let Some(window) = self.nqp_window(PARTY).and_then(|id| self.ui.windows.window(id)) else {
            return;
        };
        let Some(root) = window.tree.root() else {
            return;
        };
        if !window.visible() {
            return;
        }
        let profile = &self.content.profile;
        let scale = window.tree.scale().factor() as f32;
        let filter = window.tree.scale().filter();
        for (i, row) in self.nqp.party.members.iter().enumerate() {
            let find = |key| self.nqp_control(PARTY, &format!("{key}_{i}"));
            let Some(name) = find("static_name").and_then(|id| window.tree.node(id)) else {
                break;
            };
            if let Some(area) = find("class").and_then(|id| window.tree.node(id))
                && let Some(image) = profile
                    .list("nqp.party.class_icons")
                    .unwrap_or_default()
                    .iter()
                    .find_map(|icon| {
                        (matches_id(icon, "classes", row.member.class.into())
                            && matches_id(icon, "nations", row.member.nation.into()))
                        .then(|| field(icon, "image").and_then(profile_str))
                        .flatten()
                    })
            {
                quads.push((root, icon_quad(image, area.rect.map(|edge| edge as f32), filter)));
            }
            if self.nqp.party.selected != Some(row.member.id) {
                continue;
            }
            let Some(hp) = find("progress_hp").and_then(|id| window.tree.node(id)) else {
                continue;
            };
            let [nl, nt, nr, nb] = name.rect;
            let [hl, ht, hr, hb] = hp.rect;
            let [l, t, r, b] = [nl.min(hl), nt.min(ht), nr.max(hr), nb.max(hb)].map(|edge| edge as f32);
            let [l, t, r, b] = [l - 2.0 * scale, t - 2.0 * scale, r + 2.0 * scale, b + 2.0 * scale];
            let colour = profile.int("nqp.party.select_colour").unwrap_or(0xff00ff00) as u32;
            quads.extend(
                [
                    [l, t, r, t + scale],
                    [l, b - scale, r, b],
                    [l, t + scale, l + scale, b - scale],
                    [r - scale, t + scale, r, b - scale],
                ]
                .into_iter()
                .map(|rect| {
                    (
                        root,
                        UiQuad {
                            texture: UiTexture::Solid,
                            rect,
                            uv: [0.0; 4],
                            colour,
                            filter,
                        },
                    )
                }),
            );
        }
    }
}

pub(super) fn matches_id(row: &ProfileValue, key: &str, id: i64) -> bool {
    match field(row, key) {
        Some(ProfileValue::List(ids)) => ids.is_empty() || ids.contains(&ProfileValue::Int(id)),
        _ => true,
    }
}

pub(super) fn icon_quad(id: &str, rect: [f32; 4], filter: cs_ui::draw::UiFilter) -> cs_ui::draw::UiQuad {
    cs_ui::draw::UiQuad {
        texture: cs_ui::draw::UiTexture::MappedAsset {
            id: id.to_owned(),
            angle: 0.0,
        },
        rect,
        uv: [0.0, 0.0, 1.0, 1.0],
        colour: 0xffffffff,
        filter,
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use super::super::helper_tests::front_parts;
    use super::*;

    fn member(id: CharId, entity: Option<EntityId>, name: &str, zone: u16) -> ServerMessage {
        ServerMessage::PartyMember {
            member: Member {
                id,
                entity,
                name: name.into(),
                leader: id == 1,
                level: 9,
                class: 1,
                race: 1,
                nation: 1,
                hp: 80,
                hp_max: 100,
                mp: 20,
                mp_max: 40,
                zone,
                online: true,
            },
        }
    }

    /// The names the party window's occupied rows show after a frame's party pass, in display order: each
    /// `static_name_N` is a static with a `label` text, as NQP-060 binds it.
    fn rows(front: &mut FrontRuntime) -> Vec<String> {
        front.advance_party();
        let window = front.ui.windows.window(front.nqp_window(PARTY).unwrap()).unwrap();
        (0..4)
            .filter_map(|index| {
                let role = format!("static_name_{index}");
                let node = window.tree.find([role.as_str(), "label"])?;
                window
                    .tree
                    .node(node)?
                    .text
                    .clone()
                    .filter(|text| !text.is_empty())
            })
            .collect()
    }

    /// The HUD lines and message boxes shown so far.
    fn printed(front: &FrontRuntime) -> (usize, usize) {
        let lines = front.hud.as_ref().map_or(0, |hud| {
            hud.lines().len() + hud.chat_lines(false).count() + hud.chat_lines(true).count()
        });
        (lines, front.state().boxes.len())
    }

    fn queries(sent: &Rc<RefCell<Vec<Request>>>) -> usize {
        sent.borrow()
            .iter()
            .filter(|request| matches!(request, Request::BoardQuery { page: 0, .. }))
            .count()
    }

    /// NQP-066 (Q-2592, #238; CSS-142): a member that `EntityName` does not reach, in another zone with no entity,
    /// is renamed by a `PartyMember` for its known id. That is a replacement: its row shows the new name, the row
    /// count stays, no line or box shows and the leader's recruit opening (`recruit_at`, one above the party's size)
    /// is not made. A new member's join prints its line and, reaching `recruit_at`, makes the opening, so both
    /// checks can see them.
    #[test]
    fn t_nqp_066_q2592_a_known_members_renamed_party_member_replaces_its_row_silently() {
        let layout: String = (0..4)
            .map(|index| {
                format!(
                    "[[root.children]]\nid='static_name_{index}'\nkind='static'\nrect=[0,{top},100,{bottom}]\n\
                     [[root.children.children]]\nid='label'\nkind='text'\nfont={{role='ui',size=12}}\n\
                     rect=[0,{top},100,{bottom}]\n",
                    top = index * 20,
                    bottom = index * 20 + 19
                )
            })
            .collect();
        let (mut front, sent) = front_parts(
            "",
            "[nqp.party]\nrecruit_at = 4\n",
            &[("hud", "profile/hud.toml", crate::front::social_test::DEFAULT_HUD)],
            &[],
            &[(PARTY, &layout)],
            "",
        );
        front.ui.windows.create(PARTY, 1).unwrap();
        front.enter_hud();
        front.observe_party(&ServerMessage::PartyInfo {
            party: 3,
            leader: 1,
            loot: PartyLootMode::Taker,
            max_size: 8,
        });
        front.observe_party(&member(1, None, "Aster", 14));
        front.observe_party(&member(2, Some(5), "Rowan", 14));
        let joined = printed(&front);
        front.observe_party(&member(3, None, "Moss", 20));
        assert!(
            printed(&front).0 > joined.0,
            "a new member's join prints party.joined"
        );
        assert_eq!(rows(&mut front), ["Aster", "Rowan", "Moss"]);
        assert_eq!(queries(&sent), 0, "three members open nothing");

        let before = printed(&front);
        front.observe_party(&member(3, None, "Fern", 20));
        assert_eq!(rows(&mut front), ["Aster", "Rowan", "Fern"]);
        assert_eq!(front.hud_party().0, 3, "the row count");
        assert_eq!(printed(&front), before, "no party.joined line and no box");
        assert_eq!(queries(&sent), 0, "no recruit opening");

        front.observe_party(&member(4, None, "Sage", 20));
        assert_eq!(rows(&mut front), ["Aster", "Rowan", "Fern", "Sage"]);
        assert_eq!(queries(&sent), 1, "a new member's join reaches recruit_at");
    }
}
