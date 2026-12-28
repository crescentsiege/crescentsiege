//! World-session chat policy and the state shared by the chat and information windows.

pub(crate) mod command;
pub(super) mod command_list;
mod filter;
pub(super) mod output;
mod window;

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use cs_formats::{
    strings::{format::Value, player::fold_case},
    table::Table,
};
use cs_profile::{
    Profile,
    engine::hud::{
        self, ChatChannel, ChatProtocolChannel, ChatRoute, ChatTab, ChatView, HudSettings, HudString,
        InfoGroup, InfoTab, NoticeKind, SYSTEM_GROUP, TaskbarButton, WhisperPlain, WindowRole,
    },
};
use cs_ui::windows::WindowManager;
use cs_world::{
    effects::random::Pcg32,
    entities::{Kind, state},
};

use crate::session::messages::{ChatChannel as Wire, ChatFailReason, ClientMessage, EntityId, ServerMessage};

use super::{
    Event, Line, Player, Text, WorldTextContext,
    plates::{AliasContext, Plates},
    windows::Windows,
};
use filter::Filter;
use output::Output;
use window::Window;

pub(super) const ROLES: [WindowRole; 2] = [WindowRole::Chat, WindowRole::InfoBox];

#[derive(Debug)]
pub(crate) enum Intent {
    Send(ClientMessage),
    Command(command::Invocation),
    WhisperPartner(String),
}

#[derive(Debug)]
pub(crate) struct WhisperDelivery {
    pub partner: String,
    /// The line in its HUD-104 chat form, for the main chat and for matching echoes.
    pub line: Line,
    /// The text alone, as a whisper window shows it (CSC-122).
    pub text: String,
    pub own: bool,
    pub failure: bool,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Preferences {
    pub views: [usize; 2],
    pub enabled: [bool; 2],
}

#[derive(Debug)]
pub(crate) struct Chat {
    channels: Vec<ChatChannel>,
    in_party: bool,
    clan_alt: bool,
    shown: Vec<bool>,
    selected: Option<usize>,
    tabs: Vec<ChatTab>,
    tab: usize,
    /// HUD-108A (Q-2405): the chat window's further buttons.
    buttons: Vec<TaskbarButton>,
    /// HUD-109 (Q-2401): the information box's line groups and tabs, and the chosen tab (the first at the start).
    info_groups: Vec<InfoGroup>,
    info_tabs: Vec<InfoTab>,
    info_tab: usize,
    views: Vec<ChatView>,
    preferences: Option<Preferences>,
    windows: [Window; 2],
    docked: bool,
    outputs: [Output; 2],
    commands: Vec<hud::Command>,
    settings: HudSettings,
    recent: VecDeque<String>,
    history: VecDeque<String>,
    recall: Option<usize>,
    draft: String,
    partner: Option<String>,
    filter: Filter,
    blocked_names: BTreeSet<String>,
    whisper_blocked: Option<bool>,
    addressed_whispers: VecDeque<String>,
    whisper_delivery: Option<WhisperDelivery>,
    block_sent: bool,
    filter_open: bool,
    close_entry: bool,
    pending: Vec<Event>,
    now: f64,
}

impl Chat {
    pub fn new(profile: &Profile) -> Self {
        let channels = hud::chat_channels(profile);
        Self {
            selected: channels.iter().position(|channel| channel.send.is_some()),
            shown: channels.iter().map(|channel| channel.shown).collect(),
            channels,
            in_party: false,
            clan_alt: false,
            tabs: hud::chat_tabs(profile),
            tab: 0,
            buttons: hud::chat_buttons(profile),
            info_groups: hud::info_groups(profile),
            info_tabs: hud::info_tabs(profile),
            info_tab: 0,
            views: hud::chat_views(profile),
            preferences: None,
            windows: Default::default(),
            docked: false,
            outputs: Default::default(),
            commands: hud::commands(profile),
            settings: HudSettings::from_profile(profile),
            recent: VecDeque::new(),
            history: VecDeque::new(),
            recall: None,
            draft: String::new(),
            partner: None,
            filter: Filter::default(),
            blocked_names: BTreeSet::new(),
            whisper_blocked: None,
            addressed_whispers: VecDeque::new(),
            whisper_delivery: None,
            block_sent: false,
            filter_open: false,
            close_entry: false,
            pending: Vec::new(),
            now: 0.0,
        }
    }

    pub fn load_filter(&mut self, table: Option<&Table>) {
        self.filter = Filter::from_table(table);
    }

    pub fn set_blocked_names(&mut self, names: &[String]) {
        self.blocked_names = names.iter().map(|name| fold_case(name).into_owned()).collect();
    }

    pub fn set_time(&mut self, now: f64) {
        self.now = now;
    }

    pub fn zone_change(
        &mut self,
        ui: &mut WindowManager,
        windows: &Windows,
        text: Text<'_>,
        keeps_world: bool,
    ) {
        self.close_entry = false;
        self.recall = None;
        if self.settings.chat_reset_on_zone
            && !keeps_world
            && let Some(index) = self.channels.iter().position(|channel| channel.send.is_some())
        {
            self.select_channel(ui, windows, text, index);
        }
    }

    pub fn lines(&self, info: bool) -> impl Iterator<Item = &Line> {
        self.outputs
            .get(usize::from(info))
            .into_iter()
            .flat_map(Output::lines)
    }

    pub fn take_notices(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.pending)
    }

    pub fn select_partner(&mut self, partner: String) {
        if !partner.is_empty() {
            self.partner = Some(partner);
        }
    }

    pub fn parse(&self, text: Text<'_>, line: &str, player: Player) -> Option<command::Invocation> {
        command::parse(&self.commands, &self.settings, text, line, player)
    }

    pub fn expand_command(
        &self,
        template: &str,
        invocation: &command::Invocation,
        zone: u16,
        target: Option<&str>,
    ) -> Option<String> {
        command::expand(template, invocation, zone, target)
    }

    pub fn sync_block(&mut self, blocked: bool) -> Option<ClientMessage> {
        if self.whisper_blocked.replace(blocked) != Some(blocked)
            && let Some(index) = self.whisper()
            && let Some(shown) = self.shown.get_mut(index)
        {
            *shown = !blocked;
        }
        (self.block_sent != blocked).then_some(ClientMessage::WhisperBlock { blocked })
    }

    pub fn block_sent(&mut self, blocked: bool) {
        self.block_sent = blocked;
    }

    fn whisper(&self) -> Option<usize> {
        self.channels
            .iter()
            .position(|row| row.send == Some(ChatProtocolChannel::Whisper))
    }

    pub(crate) fn set_party_available(&mut self, available: bool) {
        // Leaving a party moves the selection off a channel whose `requires` needs one (Q-2439). Such a channel
        // selected by its button while outside a party (NQP-069, Q-1885) stays selected through later updates that
        // find no party either.
        let left = self.in_party && !available;
        self.in_party = available;
        if left
            && let Some(selected) = self.selected
            && !self.available(selected)
        {
            self.selected = (0..self.channels.len())
                .find(|&i| self.available(i) && self.channels.get(i).is_some_and(|row| row.send.is_some()));
        }
    }

    pub(crate) fn set_clan_alt(&mut self, alternate: bool) {
        self.clan_alt = alternate;
    }

    /// HUD-100, HUD-115 (Q-2439): whether channel `channel` can be used now. Only its row's `requires` decides, never
    /// its name or its `send`: a row without one is sent on, and the server answers. A party mark (`party`,
    /// `in_party`) holds while the player is in a party; any other mark is tested on the player's state when a line
    /// is sent ([`Chat::send`]).
    fn available(&self, channel: usize) -> bool {
        self.channels
            .get(channel)
            .is_some_and(|row| match row.requires.as_deref() {
                Some("party" | "in_party" | "me:in_party") => self.in_party,
                _ => true,
            })
    }

    /// Whether a line of `channel` is shown and the channel can send now: its filter is on and the channel is usable.
    fn shown(&self, channel: usize) -> bool {
        self.available(channel) && self.filter_shown(channel)
    }

    /// HUD-114: the channel's filter state alone. It starts at the row's `shown` and its `filter_toggle` flips it for
    /// every channel, also the party channel outside a party; `requires` and party membership limit only sending
    /// (HUD-100, HUD-115).
    fn filter_shown(&self, channel: usize) -> bool {
        self.shown.get(channel) == Some(&true)
    }

    pub(crate) fn channel(&self, name: &str) -> Option<usize> {
        self.channels.iter().position(|row| row.name == name)
    }

    pub(super) fn social_line(&mut self, channel: &str, line: Line) -> Option<ChatRoute> {
        let index = self.channel(channel);
        let route = index
            .and_then(|index| self.channels.get(index))
            .map_or(ChatRoute::Chat, |row| row.route);
        self.route(index, route, None, line);
        if index.is_none_or(|index| self.shown(index)) {
            Some(route)
        } else {
            None
        }
    }

    /// An information line (HUD-015). `string` is the ID of the string the line was made from, when it was made from
    /// one: it puts the line in its HUD-109 group (Q-2401).
    pub fn information(&mut self, has_info: bool, line: Line, string: Option<&str>) {
        let system = self.channel("system");
        let route = system
            .and_then(|i| self.channels.get(i))
            .map_or(ChatRoute::Info, |channel| channel.route);
        let route = if route == ChatRoute::Info && !has_info {
            ChatRoute::Chat
        } else {
            route
        };
        let group = self.info_group(string);
        self.route_in(system, route, None, line, group);
    }

    /// HUD-109 (Q-2401): the group of a line made from string `string`: the first group listing it, else `system`.
    fn info_group(&self, string: Option<&str>) -> usize {
        string
            .and_then(|id| {
                self.info_groups
                    .iter()
                    .position(|group| group.strings.iter().any(|listed| listed == id))
            })
            .unwrap_or_else(|| self.system_group())
    }

    /// The index of the `system` group: its place when `hud.info.groups` lists it, else after the listed groups.
    fn system_group(&self) -> usize {
        self.info_groups
            .iter()
            .position(|group| group.name == SYSTEM_GROUP)
            .unwrap_or(self.info_groups.len())
    }

    /// HUD-109 (Q-2401): the groups the chosen information tab shows, or `None` for every line (no tabs, or a tab
    /// with no groups).
    fn info_tab_groups(&self) -> Option<Vec<usize>> {
        let tab = self.info_tabs.get(self.info_tab)?;
        (!tab.groups.is_empty()).then(|| {
            tab.groups
                .iter()
                .filter_map(|name| {
                    if name == SYSTEM_GROUP {
                        Some(self.system_group())
                    } else {
                        self.info_groups.iter().position(|group| group.name == *name)
                    }
                })
                .collect()
        })
    }

    pub(super) fn post_line(&mut self, route: ChatRoute, line: Line) {
        self.route(None, route, None, line);
    }

    /// GM-015 (Q-2266): a GM command's answer, one chat line per non-empty line of `text`, in order, with no sender
    /// and no channel, so tabs and filters never hide it; no word filter, alias, garbling or balloon. Returns the
    /// lines posted.
    pub(super) fn gm_reply(&mut self, ok: bool, text: &str) -> Vec<Line> {
        let colour = if ok {
            self.settings.chat_gm_reply_colour
        } else {
            self.settings.chat_gm_refused_colour
        };
        let lines: Vec<Line> = text
            .split('\n')
            .map(|row| row.trim_end_matches('\r'))
            .filter(|row| !row.is_empty())
            .map(|row| Line {
                text: row.to_owned(),
                colour,
            })
            .collect();
        if let Some(out) = self.outputs.first_mut() {
            for line in &lines {
                out.push_fixed(line.clone(), self.now, self.settings.chat_scrollback as usize);
            }
        }
        lines
    }

    pub(crate) fn filter_text(&self, value: &str) -> String {
        self.filter.apply(value, self.settings.chat_filter_lowercase)
    }

    fn route(&mut self, channel: Option<usize>, route: ChatRoute, sender: Option<String>, line: Line) {
        let group = self.system_group();
        self.route_in(channel, route, sender, line, group);
    }

    /// [Self::route] for a line of information group `group` (HUD-109): the information box keeps
    /// `hud.chat.scrollback` lines of each group; the chat output keeps them all as one.
    fn route_in(
        &mut self,
        channel: Option<usize>,
        route: ChatRoute,
        sender: Option<String>,
        line: Line,
        group: usize,
    ) {
        let is_output = matches!(route, ChatRoute::Chat | ChatRoute::Info | ChatRoute::Whisper);
        if line.text.is_empty()
            || (self.settings.chat_filter_on_arrival || !is_output)
                && channel.is_some_and(|channel| !self.shown(channel))
        {
            return;
        }
        let (out, group) = match route {
            ChatRoute::Chat | ChatRoute::Whisper => (self.outputs.first_mut(), 0),
            ChatRoute::Info => (self.outputs.get_mut(1), group),
            ChatRoute::TopNotice | ChatRoute::Centre | ChatRoute::Ticker => {
                let timing = channel.and_then(|i| self.channels.get(i)?.notice);
                self.pending.push(Event::ChatNotice { route, timing, line });
                return;
            }
            ChatRoute::Drop => return,
        };
        if let Some(out) = out {
            out.push_in(
                channel,
                sender,
                line,
                self.now,
                self.settings.chat_scrollback as usize,
                group,
            );
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "an incoming world-session event and its presentation context"
    )]
    pub(super) fn observe(
        &mut self,
        ui: &mut WindowManager,
        windows: &Windows,
        frame: WorldTextContext<'_>,
        message: &ServerMessage,
        tables: &BTreeMap<String, Table>,
        plates: &Plates,
        random: &mut Pcg32,
    ) -> Option<(ChatRoute, Line, Option<EntityId>)> {
        let WorldTextContext {
            entities,
            text,
            zone,
            gm_level,
            ..
        } = frame;
        match message {
            ServerMessage::ChatReceive {
                channel,
                from_id,
                from,
                text: body,
                sender,
                to,
            } => {
                let index = self
                    .channels
                    .iter()
                    .position(|row| row.receive.iter().any(|kind| kind == protocol(*channel)))?;
                let row = self.channels.get(index)?;
                let route = row.route;
                let switches = route == ChatRoute::Chat && row.send.is_some() && *channel != Wire::Whisper;
                let balloon = from_id.filter(|_| row.balloon);
                let own = to.is_some()
                    || match from_id {
                        Some(id) => Some(*id) == entities.own(),
                        None => {
                            sender.is_some() && entities.own_entity().is_some_and(|own| own.name == *from)
                        }
                    };
                let speaker_gm = sender.is_some_and(|sender| sender.gm);
                if self.settings.blocks_hide_chat
                    && !speaker_gm
                    && *channel != Wire::Gm
                    && !from_id
                        .and_then(|id| entities.get(id))
                        .is_some_and(|entity| entity.state & state::GM != 0)
                    && row.name != "system"
                    && self.blocked_names.contains(fold_case(from).as_ref())
                {
                    return None;
                }
                let mut body = if row.word_filter {
                    self.filter_text(body)
                } else {
                    body.clone()
                };
                body = body.replace('\n', hud::chat_newline(text.profile));
                let speaker = from_id.and_then(|id| entities.get(id));
                let local = entities.own_entity();
                let nation = local.map_or(0, |own| own.nation);
                let gm = speaker_gm
                    || gm_level > 0
                    || speaker.is_some_and(|speaker| speaker.state & state::GM != 0)
                    || local.is_some_and(|own| own.state & state::GM != 0);
                let enemy_nation = match speaker {
                    Some(speaker) if speaker.kind == Kind::Player => Some(speaker.nation),
                    None => sender.map(|sender| sender.nation),
                    _ => None,
                };
                let name = enemy_nation
                    .filter(|_| !from.is_empty())
                    .and_then(|enemy_nation| {
                        plates.alias(
                            text,
                            AliasContext {
                                zone,
                                own_nation: nation,
                                enemy_nation,
                                gm,
                            },
                        )
                    });
                if row.garble
                    && self.settings.chat_garble_enemy
                    && sender.is_some_and(|sender| sender.nation != nation)
                    && !gm
                    && !frame.hostility.zone_rules().talk_other_nations
                {
                    body = body
                        .chars()
                        .map(|_| {
                            let number = random.integer(10);
                            char::from(b'!' + number as u8)
                        })
                        .collect();
                }
                let colour = if speaker_gm && row.gm_colour {
                    self.settings.chat_gm_colour
                } else {
                    row.colour
                };
                let entity_name = speaker
                    .filter(|speaker| matches!(speaker.kind, Kind::Npc | Kind::Monster))
                    .map(|speaker| {
                        text.entity_name(speaker, tables.get(cs_profile::engine::npcs::NPC_TEMPLATES))
                    });
                let line = named(
                    text,
                    name.as_deref().or(entity_name.as_deref()).unwrap_or(from),
                    body.clone(),
                    colour,
                );
                let reply = (!from.is_empty()
                    && name.is_none()
                    && speaker.is_none_or(|speaker| speaker.kind == Kind::Player))
                .then(|| from.to_owned());
                let shown = self.shown(index);
                if *channel == Wire::Whisper && route == ChatRoute::Whisper && shown {
                    self.whisper_delivery = Some(WhisperDelivery {
                        partner: to.as_ref().unwrap_or(from).clone(),
                        line,
                        text: body,
                        own,
                        failure: false,
                    });
                    if let Some(to) = to {
                        self.acknowledge_whisper(to);
                        self.select_partner(to.clone());
                    }
                    return None;
                }
                self.route(Some(index), route, reply, line.clone());
                if own {
                    if let Some(to) = to {
                        if let Some(index) = self.addressed_whispers.iter().position(|name| name == to) {
                            self.addressed_whispers.remove(index);
                        }
                        self.select_partner(to.clone());
                    }
                    if switches {
                        self.select_channel(ui, windows, text, index);
                    }
                }
                return shown.then_some((route, line, balloon));
            }
            ServerMessage::ChatFail { reason } => {
                let id = match reason {
                    ChatFailReason::NoSuchPlayer => HudString::NoSuchPlayer,
                    ChatFailReason::Blocked => HudString::WhisperBlocked,
                    _ => return None,
                };
                if *reason == ChatFailReason::NoSuchPlayer
                    && let Some(name) = text.profile.str("hud.chat.whisper_fail_select")
                    && let Some(index) = self.channel(name)
                {
                    self.select_channel(ui, windows, text, index);
                }
                let name = self.addressed_whispers.pop_front().unwrap_or_default();
                let line = Line {
                    text: text.hud(id, &[("name", Value::Text(&name))]),
                    colour: 0xffffff00,
                };
                self.whisper_delivery = Some(WhisperDelivery {
                    partner: name,
                    text: line.text.clone(),
                    line,
                    own: false,
                    failure: true,
                });
            }
            _ => {}
        }
        None
    }

    pub(super) fn notice(
        &mut self,
        text: Text<'_>,
        (kind, definition): (&str, &NoticeKind),
        value: String,
        from: Option<&str>,
        route: ChatRoute,
    ) -> Option<Line> {
        let (channel, line, shown) = self.notice_line(text, (kind, definition), value, from, route)?;
        self.route_notice(channel, route, from.map(str::to_owned), line.clone());
        shown.then_some(line)
    }

    /// A notice's channel and line for `route`, and whether the channel is shown, without routing it; `None`
    /// when it is dropped. HUD-130 (Q-2509): an `info` notice that comes before the info box is built is made
    /// here and routed by [Self::route_notice] once the box is.
    pub(super) fn notice_line(
        &self,
        text: Text<'_>,
        (kind, definition): (&str, &NoticeKind),
        value: String,
        from: Option<&str>,
        route: ChatRoute,
    ) -> Option<(Option<usize>, Line, bool)> {
        let channel = definition
            .channel
            .as_deref()
            .and_then(|name| self.channel(name))
            .or_else(|| {
                self.channels
                    .iter()
                    .position(|row| row.receive.iter().any(|name| name == kind))
            })
            .or_else(|| self.channel("system"));
        let shown = channel.is_none_or(|channel| self.shown(channel));
        if !shown
            && (self.settings.chat_filter_on_arrival || !matches!(route, ChatRoute::Chat | ChatRoute::Info))
        {
            return None;
        }
        let row = channel.and_then(|i| self.channels.get(i));
        let value = if definition.word_filter || row.is_some_and(|row| row.word_filter) {
            self.filter_text(&value)
        } else {
            value
        };
        let line = named(
            text,
            from.filter(|_| definition.named).unwrap_or_default(),
            value.replace('\n', hud::chat_newline(text.profile)),
            row.map_or(definition.colour, |row| row.colour),
        );
        Some((channel, line, shown))
    }

    /// Routes a line made by [Self::notice_line].
    pub(super) fn route_notice(
        &mut self,
        channel: Option<usize>,
        route: ChatRoute,
        sender: Option<String>,
        line: Line,
    ) {
        self.route(channel, route, sender, line);
    }

    pub(super) fn npc_shout(
        &mut self,
        text: Text<'_>,
        name: &str,
        value: String,
    ) -> Option<(ChatRoute, Line, Line)> {
        let index = self.channel(hud::npc_shout_channel(text.profile))?;
        let row = self.channels.get(index)?;
        let route = row.route;
        let value = if row.word_filter {
            self.filter_text(&value)
        } else {
            value
        };
        let balloon = Line {
            text: value.replace('\n', hud::chat_newline(text.profile)),
            colour: row.colour,
        };
        let line = named(text, name, balloon.text.clone(), balloon.colour);
        self.route(Some(index), route, None, line.clone());
        self.shown(index).then_some((route, line, balloon))
    }

    pub fn send_clan(
        &mut self,
        ui: &mut WindowManager,
        windows: &Windows,
        text: Text<'_>,
        rest: &str,
        player: Player,
    ) -> Option<Intent> {
        let index = self
            .channels
            .iter()
            .position(|channel| channel.send == Some(ChatProtocolChannel::Clan))?;
        if rest.is_empty() {
            self.select_channel(ui, windows, text, index);
            return None;
        }
        self.send(index, false, rest, player)
    }

    pub(crate) fn has_channel_prefix(&self, value: &str) -> bool {
        self.channels
            .iter()
            .any(|channel| !channel.prefix.is_empty() && value.starts_with(&channel.prefix))
    }

    pub(crate) fn submit(&mut self, text: Text<'_>, value: String, player: Player) -> Option<Intent> {
        if value.is_empty() {
            return None;
        }
        push_bounded(
            &mut self.history,
            usize::from(self.settings.chat_history),
            value.clone(),
        );
        let value = value.replace('\n', hud::chat_newline(text.profile));
        let command_prefix = hud::chat_command_prefix(text.profile);
        let prefix = self
            .channels
            .iter()
            .enumerate()
            .filter(|(_, channel)| !channel.prefix.is_empty() && value.starts_with(&channel.prefix))
            .max_by_key(|(i, channel)| (channel.prefix.len(), std::cmp::Reverse(*i)));
        let stripped = prefix.and_then(|(i, row)| Some((i, value.strip_prefix(&row.prefix)?)));
        let explicit_command = stripped
            .map(|(_, body)| body)
            .filter(|body| body.starts_with(command_prefix));
        if let Some(command) = value
            .starts_with(command_prefix)
            .then_some(value.as_str())
            .or(explicit_command)
        {
            return self.parse(text, command, player).map(Intent::Command);
        }
        let (channel, body) = stripped.or_else(|| Some((self.selected?, value.as_str())))?;
        self.send(channel, stripped.is_some(), body, player)
    }

    fn send(&mut self, channel: usize, prefixed: bool, value: &str, player: Player) -> Option<Intent> {
        let row = self.channels.get(channel)?;
        if !self.shown(channel) || row.requires.as_deref().is_some_and(|term| !player.matches(term)) {
            return None;
        }
        let protocol = row.send?;
        let repeat_block = row.repeat_block;
        let (to, body) = if protocol == ChatProtocolChannel::Whisper {
            if let (false, WhisperPlain::Partner, Some(partner)) =
                (prefixed, self.settings.chat_whisper_plain, &self.partner)
            {
                (Some(partner.clone()), value)
            } else {
                let Some((name, body)) = value.split_once(' ') else {
                    return (!value.is_empty()).then(|| Intent::WhisperPartner(value.to_owned()));
                };
                let name = if !prefixed && self.settings.chat_whisper_plain == WhisperPlain::FirstWordCut {
                    name.char_indices()
                        .next_back()
                        .and_then(|(i, _)| name.get(..i))
                        .unwrap_or_default()
                } else {
                    name
                };
                if name.is_empty() {
                    return None;
                }
                if body.is_empty() && prefixed {
                    return Some(Intent::WhisperPartner(name.to_owned()));
                }
                self.select_partner(name.into());
                (Some(name.into()), body)
            }
        } else {
            (None, value)
        };
        let limit = usize::from(self.settings.chat_repeat_count);
        if body.trim_matches(' ').is_empty() || body.len() > 512 {
            return None;
        }
        if repeat_block && player.gm_level == 0 && limit > 0 {
            push_bounded(&mut self.recent, limit, body.to_owned());
            if self.recent.len() == limit && self.recent.iter().all(|line| line == body) {
                return None;
            }
        }
        Some(Intent::Send(ClientMessage::ChatSend {
            channel: wire(protocol),
            to,
            text: body.to_owned(),
        }))
    }

    pub(crate) fn take_whisper(&mut self) -> Option<WhisperDelivery> {
        self.whisper_delivery.take()
    }

    pub(crate) fn whisper_access(&self, text: Text<'_>) -> Result<(), String> {
        if let Some(index) = self.whisper()
            && !self.shown(index)
        {
            let line = self
                .channels
                .get(index)
                .and_then(|row| row.blocked_text.as_deref())
                .map_or_else(String::new, |id| text.format(id, &[]));
            return Err(line);
        }
        if self.whisper_blocked == Some(true) {
            return Err(String::new());
        }
        Ok(())
    }

    pub(crate) fn fallback_whisper(&mut self, delivery: WhisperDelivery) {
        self.route(
            self.whisper(),
            ChatRoute::Chat,
            Some(delivery.partner),
            delivery.line,
        );
    }

    fn acknowledge_whisper(&mut self, name: &str) {
        if let Some(index) = self
            .addressed_whispers
            .iter()
            .position(|target| fold_case(target) == fold_case(name))
        {
            self.addressed_whispers.remove(index);
        }
    }

    pub fn sent_whisper(&mut self, addressed: String) {
        push_bounded(&mut self.addressed_whispers, 256, addressed);
    }
}

fn push_bounded<T>(queue: &mut VecDeque<T>, limit: usize, value: T) {
    if limit != 0 {
        if queue.len() == limit {
            queue.pop_front();
        }
        queue.push_back(value);
    }
}

fn named(text: Text<'_>, name: &str, value: String, colour: u32) -> Line {
    let value = if name.is_empty() {
        value
    } else {
        text.hud(
            HudString::ChatLine,
            &[("name", Value::Text(name)), ("text", Value::Text(&value))],
        )
    };
    Line { text: value, colour }
}

fn protocol(channel: Wire) -> &'static str {
    match channel {
        Wire::Say => "say",
        Wire::Shout => "shout",
        Wire::Whisper => "whisper",
        Wire::Nation => "nation",
        Wire::Gm => "gm",
        Wire::Party => "party",
        Wire::Clan => "clan",
        Wire::Alliance => "alliance",
        Wire::Command => "command",
        Wire::Stall => "stall",
    }
}

fn wire(channel: ChatProtocolChannel) -> Wire {
    match channel {
        ChatProtocolChannel::Say => Wire::Say,
        ChatProtocolChannel::Shout => Wire::Shout,
        ChatProtocolChannel::Whisper => Wire::Whisper,
        ChatProtocolChannel::Nation => Wire::Nation,
        ChatProtocolChannel::Gm => Wire::Gm,
        ChatProtocolChannel::Party => Wire::Party,
        ChatProtocolChannel::Clan => Wire::Clan,
        ChatProtocolChannel::Alliance => Wire::Alliance,
        ChatProtocolChannel::Command => Wire::Command,
        ChatProtocolChannel::Stall => Wire::Stall,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cs_profile::engine::{engine_tables, profile_schema};

    fn fixture(extra: &str) -> Profile {
        let source = cs_profile::MemorySource::new()
            .with(
                cs_profile::MANIFEST_ID,
                "name='chat-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud']",
            )
            .with("profile/hud.toml", extra);
        Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap()
    }

    fn player() -> Player {
        Player {
            zone: 1,
            nation: 1,
            gm_level: 0,
            gm: false,
            sitting: false,
            still: true,
            helper_ready: false,
            party: false,
            in_party: false,
            party_leader: false,
            recruiting: false,
            running: None,
            party_invite_shown: false,
            marks: Default::default(),
        }
    }

    // GM-015 (Q-2266): each non-empty line of a GM answer is one chat line, in order, with no sender, in the answer
    // or refusal colour; hidden channels with filtering on arrival don't drop it.
    #[test]
    fn t_gm_03_answers_post_each_line_in_its_colour_past_filters() {
        let mut chat = Chat::new(&fixture(
            "chat.filter_on_arrival=true\nchat.gm_reply_colour=0xff112233\nchat.gm_refused_colour=0xff445566",
        ));
        chat.shown.fill(false);
        let posted = chat.gm_reply(true, "[1/2]\nzone 1 at 12, 12\n\nrow two\r\n");
        chat.gm_reply(false, "unknown command");
        let lines: Vec<_> = chat
            .lines(false)
            .map(|line| (line.text.as_str(), line.colour))
            .collect();
        assert_eq!(
            lines,
            [
                ("[1/2]", 0xff11_2233),
                ("zone 1 at 12, 12", 0xff11_2233),
                ("row two", 0xff11_2233),
                ("unknown command", 0xff44_5566),
            ]
        );
        assert_eq!(posted.len(), 3);
    }

    #[test]
    fn t_hud_12_first_word_cut_selects_the_whole_word_without_a_separator() {
        let mut chat = Chat::new(&fixture("chat.whisper_plain='first_word_cut'"));
        let whisper = chat.whisper().unwrap();
        assert!(matches!(
            chat.send(whisper, false, "Rowan", player()),
            Some(Intent::WhisperPartner(name)) if name == "Rowan"
        ));
        assert!(chat.send(whisper, false, " leading space", player()).is_none());
    }

    #[test]
    fn t_hud_11_records_blocked_repeats_across_channels_and_exempts_gms() {
        let mut chat = Chat::new(&fixture(""));
        let say = chat.channel("say").unwrap();
        let shout = chat.channel("shout").unwrap();
        assert!(chat.send(say, false, "echo", player()).is_some());
        assert!(chat.send(shout, true, "echo", player()).is_some());
        assert!(chat.send(say, false, "echo", player()).is_none());
        assert_eq!(chat.recent, ["echo", "echo", "echo"]);
        assert!(chat.send(shout, false, "echo", player()).is_none());
        let gm = Player {
            gm_level: 1,
            ..player()
        };
        assert!(chat.send(say, false, "different", gm).is_some());
        assert!(chat.send(say, false, "echo", player()).is_none());
    }

    /// HUD-100, HUD-115 (Q-2439): only a channel's `requires` blocks it, never its name or its `send`. Outside a
    /// party, a party row with `requires = 'party'` sends nothing, while one without it is sent and left to the
    /// server's answer; in a party both send.
    #[test]
    fn hud_115_q_2439_only_its_requires_blocks_a_channel() {
        let in_party = Player {
            party: true,
            in_party: true,
            ..player()
        };
        for (requires, sent_outside) in [(",requires='party'", false), ("", true)] {
            let profile = fixture(&format!(
                "chat.channels=[{{name='say',send='say'}},{{name='party',send='party'{requires}}}]"
            ));
            let mut chat = Chat::new(&profile);
            let party = chat.channel("party").unwrap();
            let sent = |intent: Option<Intent>| {
                matches!(
                    intent,
                    Some(Intent::Send(ClientMessage::ChatSend {
                        channel: Wire::Party,
                        ..
                    }))
                )
            };
            assert_eq!(
                sent(chat.send(party, false, "outside", player())),
                sent_outside,
                "{requires:?}"
            );
            chat.set_party_available(true);
            assert!(sent(chat.send(party, false, "inside", in_party)), "{requires:?}");
        }
    }

    /// A local player for whom the `requires` term `term`, a mark of HUD-011 or a state of HLP-020, is `on`; None when
    /// no state of the local player makes it so. A term the shared lists do not name panics.
    fn holding(term: &str, on: bool) -> Option<Player> {
        use crate::hud::OwnMarks;
        let base = player();
        let marks = |marks: OwnMarks| Player { marks, ..base };
        let none = OwnMarks::default();
        let clan = OwnMarks { clan: 7, ..none };
        Some(match term {
            "own_clan" => marks(if on { clan } else { none }),
            "allied_clan" => marks(OwnMarks {
                alliance: if on { 3 } else { 0 },
                ..clan
            }),
            "friend" => marks(OwnMarks { friend: on, ..none }),
            "blocked" => marks(OwnMarks { blocked: on, ..none }),
            "clan_war" => marks(OwnMarks { clan_war: on, ..clan }),
            "clan_battle_opponent" => marks(OwnMarks {
                clan_battle_opponent: on,
                ..clan
            }),
            "reported" => marks(OwnMarks { reported: on, ..none }),
            "event" => marks(OwnMarks { event: on, ..none }),
            "hostile" | "never" => return (!on).then_some(base),
            "party" => Player { party: on, ..base },
            "in_party" => Player { in_party: on, ..base },
            "party_leader" => Player {
                party_leader: on,
                ..base
            },
            "recruiting" => Player {
                recruiting: on,
                ..base
            },
            "sitting" => Player { sitting: on, ..base },
            "standing" => Player { sitting: !on, ..base },
            "helper_ready" => Player {
                helper_ready: on,
                ..base
            },
            "helper_locked" => Player {
                helper_ready: !on,
                ..base
            },
            "running" => Player {
                running: Some(on),
                ..base
            },
            "walking" => Player {
                running: Some(!on),
                ..base
            },
            "party_invite_shown" => Player {
                party_invite_shown: on,
                ..base
            },
            "party_button_shown" => Player {
                party_invite_shown: !on,
                ..base
            },
            _ => {
                let (prefix, value) = term
                    .split_once(':')
                    .unwrap_or_else(|| panic!("unknown term {term}"));
                let value: u16 = value.parse().unwrap();
                let other = value.wrapping_add(1);
                match prefix {
                    "clan_duty" => {
                        let duty = if on { value } else { other % 256 };
                        marks(OwnMarks {
                            duty: u8::try_from(duty).ok()?,
                            ..clan
                        })
                    }
                    "title" => marks(OwnMarks {
                        title: if on { value } else { other },
                        ..none
                    }),
                    "nation" => Player {
                        nation: u8::try_from(if on { value } else { other % 256 }).unwrap(),
                        ..base
                    },
                    _ => panic!("unknown term {term}"),
                }
            }
        })
    }

    /// HUD-100, HUD-115 (Q-2483): every term the profile check takes in a channel's `requires`, each mark of HUD-011
    /// and each state of HLP-020 in the shared lists, sends a line on that channel while it holds for the local player
    /// and none while it does not. Only `hostile` (WAR-006: never towards oneself), `never` and a duty above 255 never
    /// hold.
    #[test]
    fn hud_100_q_2483_every_accepted_requires_term_sends_only_while_it_holds() {
        let numbered = hud::HUD_NUMBERED_MARKS
            .iter()
            .flat_map(|prefix| ["0", "1", "100", "300"].map(|value| format!("{prefix}:{value}")));
        let terms: Vec<String> = hud::HUD_MARKS
            .iter()
            .chain(hud::SHOW_WHEN_STATES)
            .map(|term| (*term).to_owned())
            .chain(numbered)
            .chain(["nation:2".to_owned()])
            .collect();
        let mut never = Vec::new();
        for term in &terms {
            let profile = fixture(&format!(
                "chat.channels=[{{name='guarded',send='clan',requires='{term}'}}]"
            ));
            let mut chat = Chat::new(&profile);
            chat.set_party_available(true);
            let channel = chat.channel("guarded").unwrap();
            let mut sent = |text: &str, player: Player| {
                matches!(
                    chat.send(channel, false, text, player),
                    Some(Intent::Send(ClientMessage::ChatSend {
                        channel: Wire::Clan,
                        ..
                    }))
                )
            };
            let off = holding(term, false).unwrap_or_else(|| panic!("{term}: no state where it fails"));
            assert!(!sent("off", off), "{term}: sent while it fails");
            match holding(term, true) {
                Some(on) => assert!(sent("on", on), "{term}: not sent while it holds"),
                None => never.push(term.as_str()),
            }
        }
        assert_eq!(never, ["hostile", "never", "clan_duty:300"]);
    }

    #[test]
    fn t_hud_11_zone_reset_respects_the_profile_and_world_reuse() {
        for (enabled, keeps_world, channel) in [
            (true, false, "say"),
            (true, true, "party"),
            (false, false, "party"),
        ] {
            let profile = fixture(&format!(
                "chat.reset_on_zone={enabled}\nchat.channels=[{{name='say',send='say'}},{{name='party',send='party'}}]"
            ));
            let mut chat = Chat::new(&profile);
            chat.set_party_available(true);
            let mut ui = WindowManager::new(Default::default(), [800, 600], Default::default()).unwrap();
            let windows = Windows::default();
            let catalog = cs_formats::strings::Catalog::new("en").unwrap();
            let text = Text {
                profile: &profile,
                catalog: &catalog,
                language: "en",
            };
            let party = chat.channel("party").unwrap();
            chat.select_channel(&mut ui, &windows, text, party);
            chat.zone_change(&mut ui, &windows, text, keeps_world);
            assert_eq!(chat.selected, chat.channel(channel));
        }
    }
}
