//! Strict TOML and a frame-clock-driven in-memory session (GST-197, REF-018).

use std::{collections::VecDeque, fs::File, io::Read, path::Path};

use cs_formats::strings::StringId;
use serde::Deserialize;

use crate::session::{
    m10,
    messages::{ClientMessage as WorldMessageRequest, ServerMessage as WorldMessage},
    stub::{RecordedRequest, TICK_RATE, WorldRecording, WorldRequest, WorldRun, WorldScript},
};

use super::{
    messages::*,
    session::{SessionError, SessionEvent, SessionPort},
};

const MAX_BYTES: usize = 1024 * 1024;
const MAX_EVENTS: usize = 1024;
const STUB_MOTD: &str = "front.stub.motd";

#[derive(Debug, thiserror::Error)]
pub enum StubError {
    #[error("could not read front stub: {0}")]
    Io(#[from] std::io::Error),
    #[error("front stub is not UTF-8")]
    Utf8(#[from] std::str::Utf8Error),
    #[error("invalid front stub: {0}")]
    Toml(String),
    #[error("invalid front stub: {0}")]
    Invalid(&'static str),
    #[error("invalid front stub: item {0} has no available equipment slot")]
    Equipment(u32),
    #[error("invalid front stub: zone {0} has no row in the mounted content")]
    Zone(String),
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StubConfig {
    account: Option<Account>,
    accounts: Vec<Account>,
    worlds: Vec<WorldEntry>,
    groups: Vec<Group>,
    notices: Vec<NoticeEntry>,
    motd: Option<String>,
    characters: Vec<Character>,
    last_winner: u8,
    content_release: Option<u64>,
    #[serde(skip)]
    release_hash: [u8; 32],
    answers: Answers,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Account {
    name: String,
    password: String,
    #[serde(default)]
    nation: u8,
    #[serde(default)]
    gm_level: u8,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Group {
    name: String,
    worlds: Vec<WorldEntry>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum WorldEntry {
    Name(String),
    Detailed(World),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct World {
    id: u16,
    name: String,
    #[serde(default = "open")]
    status: WorldStatus,
    #[serde(default = "low", alias = "band")]
    population: Population,
    characters: Option<u8>,
}

fn open() -> WorldStatus {
    WorldStatus::Open
}
fn low() -> Population {
    Population::Low
}

#[derive(Deserialize)]
#[serde(untagged)]
enum NoticeEntry {
    Pair([String; 2]),
    Detailed(Notice),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Notice {
    title: String,
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Character {
    slot: u8,
    id: Option<u64>,
    name: String,
    nation: u8,
    race: u16,
    class: u16,
    level: u16,
    #[serde(default)]
    zone: Zone,
    #[serde(default)]
    appearance: Option<Vec<u16>>,
    #[serde(default)]
    equipment: Vec<Equipment>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Zone {
    Row(u16),
    Asset(cs_pack_core::AssetId),
}

impl Default for Zone {
    fn default() -> Self {
        Self::Row(0)
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Equipment {
    Slot([u32; 2]),
    Item(u32),
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Answers {
    connect_login: Answer<Connect>,
    connect_world: Answer<Connect>,
    hello_login: Answer<Hello>,
    hello_world: Answer<Hello>,
    login: Answer<Login>,
    register: Answer<RegistrationResult>,
    server_list: Answer<OkResult>,
    select_server: Answer<OkResult>,
    ticket: Answer<OkResult>,
    create: Answer<CreateResult>,
    delete: Answer<DeleteResult>,
    select: Answer<OkResult>,
    zone_ready: Answer<OkResult>,
    return_to_character_select: Answer<OkResult>,
    logout: Answer<Logout>,
    disconnect: Answer<OkResult>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Connect {
    Ok,
    Failed,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum OkResult {
    Ok,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Logout {
    Ok,
    Countdown,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Hello {
    Ok(OkResult),
    Reject(HelloRejectReason),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Login {
    Ok(OkResult),
    Fail(LoginFailReason),
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields, bound(deserialize = "R: Deserialize<'de>"))]
struct Answer<R> {
    result: Option<R>,
    delay: f64,
    disconnect: Option<DisconnectReason>,
    drop: bool,
    // The added fields are validated against the request that consumes them.
    level: Option<u16>,
    until: Option<u64>,
    seconds: Option<u32>,
}

impl<R> Default for Answer<R> {
    fn default() -> Self {
        Self {
            result: None,
            delay: 0.0,
            disconnect: None,
            drop: false,
            level: None,
            until: None,
            seconds: None,
        }
    }
}

impl<R> Answer<R> {
    fn validate(&self, level: bool, until: bool, seconds: bool) -> Result<(), StubError> {
        if !self.delay.is_finite() || self.delay < 0.0 {
            return Err(StubError::Invalid("answer delay must be finite and nonnegative"));
        }
        let variants =
            u8::from(self.result.is_some()) + u8::from(self.disconnect.is_some()) + u8::from(self.drop);
        if variants > 1
            || (!level && self.level.is_some())
            || (!until && self.until.is_some())
            || (!seconds && self.seconds.is_some())
        {
            return Err(StubError::Invalid("incompatible answer fields"));
        }
        Ok(())
    }

    fn schedule(
        &self,
        queue: &mut VecDeque<Scheduled>,
        now: f64,
        role: SessionRole,
        response: impl FnOnce() -> Vec<SessionEvent>,
    ) -> Result<(), SessionError> {
        let message = |message| SessionEvent::Message { role, message };
        let events = if self.drop {
            vec![SessionEvent::Closed(role)]
        } else if let Some(reason) = self.disconnect {
            vec![
                message(ServerMessage::Disconnect { reason, detail: None }),
                SessionEvent::Closed(role),
            ]
        } else {
            response()
        };
        enqueue(queue, now + self.delay, events)
    }

    fn overridden(&self) -> bool {
        self.drop || self.disconnect.is_some()
    }
}

/// Looks up a manifest's zone asset in the mounted content's protocol table.
pub fn find_zone(content: &super::roles::FrontContent, asset: &cs_pack_core::AssetId) -> Option<u16> {
    use cs_formats::table::{KeyRef, Value};
    content
        .tables
        .get("zones")?
        .rows()
        .filter_map(|row| match (row.key(), row.get("zone")) {
            (KeyRef::U32(id), Some(Value::Asset(path))) if path == asset.as_str() => u16::try_from(id).ok(),
            _ => None,
        })
        .min()
}

impl StubConfig {
    pub fn read(path: &Path) -> Result<Self, StubError> {
        let mut bytes = Vec::new();
        File::open(path)?
            .take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        Self::parse(&bytes)
    }

    /// Parses the file and rejects unknown request names, answer values and fields.
    pub fn parse(bytes: &[u8]) -> Result<Self, StubError> {
        if bytes.len() > MAX_BYTES {
            return Err(StubError::Invalid("file exceeds 1 MiB"));
        }
        let config: Self = toml::from_str(std::str::from_utf8(bytes)?)
            .map_err(|error| StubError::Toml(error.message().to_owned()))?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<(), StubError> {
        use std::collections::BTreeSet;

        let mut names = BTreeSet::new();
        if self
            .account
            .iter()
            .chain(&self.accounts)
            .any(|a| a.name.is_empty() || !names.insert(&a.name))
        {
            return Err(StubError::Invalid("empty or duplicate account name"));
        }
        let entries = self.world_entries();
        if entries.count() > 64 {
            return Err(StubError::Invalid("expected at most 64 worlds"));
        }
        self.world_ids()?;
        let mut slots = BTreeSet::new();
        let mut ids = BTreeSet::new();
        for c in &self.characters {
            if c.slot >= 16 || !slots.insert(c.slot) || !ids.insert(c.id.unwrap_or(u64::from(c.slot) + 1)) {
                return Err(StubError::Invalid("invalid or repeated character slot or ID"));
            }
            let mut equipment_slots = BTreeSet::new();
            if c.equipment.len() > 32
                || c.equipment.iter().any(|entry| match entry {
                    Equipment::Slot([slot, _]) => *slot > 31 || !equipment_slots.insert(*slot),
                    Equipment::Item(_) => false,
                })
            {
                return Err(StubError::Invalid("invalid or repeated equipment slot"));
            }
        }
        if self.notices.len() > 3 {
            return Err(StubError::Invalid("expected at most three notices"));
        }
        if let Some(id) = &self.motd
            && id.parse::<StringId>().is_err()
        {
            return Err(StubError::Invalid("motd must be a string ID"));
        }
        let a = &self.answers;
        a.connect_login.validate(false, false, false)?;
        a.connect_world.validate(false, false, false)?;
        a.hello_login.validate(false, false, false)?;
        a.hello_world.validate(false, false, false)?;
        a.login.validate(false, true, true)?;
        a.register.validate(false, false, false)?;
        a.server_list.validate(false, false, false)?;
        a.select_server.validate(false, false, false)?;
        a.ticket.validate(false, false, false)?;
        a.create.validate(true, false, false)?;
        a.delete.validate(false, false, false)?;
        a.select.validate(false, false, false)?;
        a.zone_ready.validate(false, false, false)?;
        a.return_to_character_select.validate(false, false, true)?;
        a.logout.validate(false, false, true)?;
        a.disconnect.validate(false, false, false)
    }

    fn world_entries(&self) -> impl Iterator<Item = &WorldEntry> {
        self.worlds
            .iter()
            .chain(self.groups.iter().flat_map(|group| &group.worlds))
    }

    fn world_ids(&self) -> Result<std::collections::BTreeSet<u16>, StubError> {
        let mut ids = std::collections::BTreeSet::new();
        for entry in self.world_entries() {
            match entry {
                WorldEntry::Detailed(world) if world.id == 0 || !ids.insert(world.id) => {
                    return Err(StubError::Invalid("invalid or repeated world IDs"));
                }
                WorldEntry::Name(name) if name.is_empty() => {
                    return Err(StubError::Invalid("empty world name"));
                }
                _ => {}
            }
        }
        Ok(ids)
    }

    pub fn from_table(value: toml::Table) -> Result<Self, StubError> {
        let config: Self = toml::Value::Table(value)
            .try_into()
            .map_err(|error: toml::de::Error| StubError::Toml(error.message().to_owned()))?;
        config.validate()?;
        Ok(config)
    }

    /// Use the mounted release hash and honor a scripted release number when present.
    pub fn default_content_release(&mut self, release: u64, release_hash: [u8; 32]) {
        self.content_release.get_or_insert(release);
        self.release_hash = release_hash;
    }

    /// The race of a slot whose appearance the capture needs to search.
    pub fn unknown_appearance_races(&self) -> impl Iterator<Item = (u8, u16)> + '_ {
        self.characters
            .iter()
            .filter(|character| character.appearance.is_none())
            .map(|character| (character.slot, character.race))
    }

    /// Lists slots whose appearances were omitted in the fixture (REF-018).
    pub fn unknown_appearances(&self) -> impl Iterator<Item = u8> + '_ {
        self.characters
            .iter()
            .filter(|c| c.appearance.is_none())
            .map(|c| c.slot)
    }

    pub fn set_appearance(&mut self, slot: u8, appearance: Vec<u16>) -> bool {
        let Some(character) = self.characters.iter_mut().find(|c| c.slot == slot) else {
            return false;
        };
        character.appearance = Some(appearance);
        true
    }

    /// Builds the offline port for a fixture with explicit equipment slots.
    pub fn into_port(self, slot_count: u8, separator: &str) -> Result<StubPort, StubError> {
        self.into_port_with_item_slots(slot_count, separator, |_| Vec::new())
    }

    /// Resolves bare item numbers using the first free slot in each item's authored order (REF-018).
    pub fn into_port_with_item_slots(
        self,
        slot_count: u8,
        separator: &str,
        item_slots: impl FnMut(u32) -> Vec<u8>,
    ) -> Result<StubPort, StubError> {
        self.into_port_with_assets(slot_count, separator, item_slots, |_| None)
    }

    /// Resolves the profile's numeric zone rows and authored equipment slots.
    pub fn into_port_with_assets(
        self,
        slot_count: u8,
        separator: &str,
        mut item_slots: impl FnMut(u32) -> Vec<u8>,
        mut zone_row: impl FnMut(&cs_pack_core::AssetId) -> Option<u16>,
    ) -> Result<StubPort, StubError> {
        let mut ids = self.world_ids()?;
        let mut world = |entry| -> Result<World, StubError> {
            match entry {
                WorldEntry::Detailed(world) => Ok(world),
                WorldEntry::Name(name) => {
                    let id = (1..=u16::MAX)
                        .find(|id| ids.insert(*id))
                        .ok_or(StubError::Invalid("no world ID available"))?;
                    Ok(World {
                        id,
                        name,
                        status: open(),
                        population: low(),
                        characters: None,
                    })
                }
            }
        };
        let mut slots = vec![None; usize::from(slot_count.min(16))];
        for c in self.characters {
            let slot = slots.get_mut(usize::from(c.slot)).ok_or(StubError::Invalid(
                "character slot exceeds the profile's slot count",
            ))?;
            let mut equipment: Vec<_> = c
                .equipment
                .iter()
                .filter_map(|entry| match *entry {
                    Equipment::Slot([slot, item]) => Some(EquippedItem {
                        slot: slot as u8,
                        item,
                    }),
                    Equipment::Item(_) => None,
                })
                .collect();
            for entry in c.equipment {
                if let Equipment::Item(item) = entry {
                    let slot = item_slots(item)
                        .into_iter()
                        .find(|slot| *slot < 32 && !equipment.iter().any(|entry| entry.slot == *slot))
                        .ok_or(StubError::Equipment(item))?;
                    equipment.push(EquippedItem { slot, item });
                }
            }
            *slot = Some(CharacterSummary {
                id: c.id.unwrap_or(u64::from(c.slot) + 1),
                name: c.name,
                nation: c.nation,
                race: c.race,
                class: c.class,
                level: c.level,
                zone: match c.zone {
                    Zone::Row(row) => row,
                    Zone::Asset(asset) => {
                        zone_row(&asset).ok_or_else(|| StubError::Zone(asset.to_string()))?
                    }
                },
                appearance: c.appearance.unwrap_or_default(),
                equipment,
            });
        }
        let mut worlds = Vec::new();
        let summary = |w: World, name| WorldSummary {
            id: w.id,
            name,
            status: w.status,
            population: w.population,
            characters: w.characters.unwrap_or(slots.iter().flatten().count() as u8),
        };
        for entry in self.worlds {
            let world = world(entry)?;
            let name = world.name.clone();
            worlds.push(summary(world, name));
        }
        for group in self.groups {
            for entry in group.worlds {
                let world = world(entry)?;
                let name = if separator.is_empty() {
                    world.name.clone()
                } else {
                    format!("{}{separator}{}", group.name, world.name)
                };
                worlds.push(summary(world, name));
            }
        }
        let notices = self
            .notices
            .into_iter()
            .map(|entry| match entry {
                NoticeEntry::Pair([title, text]) => (title, text),
                NoticeEntry::Detailed(Notice { title, text }) => (title, text),
            })
            .collect::<Vec<_>>();
        let motd = if notices.is_empty() {
            self.motd.map(StringId)
        } else {
            Some(StringId(STUB_MOTD.into()))
        };
        Ok(StubPort {
            rename: None,
            accounts: self.account.into_iter().chain(self.accounts).collect(),
            worlds,
            slots,
            notices,
            motd,
            last_winner: self.last_winner,
            content_release: self.content_release.unwrap_or_default(),
            release_hash: self.release_hash,
            answers: self.answers,
            queue: VecDeque::new(),
            now: 0.0,
            login_open: false,
            world_open: false,
            account_nation: 0,
            ticket: None,
            next_ticket: 0,
            world_script: None,
            world_run: None,
            world_recording: WorldRecording::default(),
        })
    }
}

struct Scheduled {
    at: f64,
    event: SessionEvent,
}

fn enqueue(queue: &mut VecDeque<Scheduled>, at: f64, events: Vec<SessionEvent>) -> Result<(), SessionError> {
    enqueue_schedule(
        queue,
        events.len(),
        events.into_iter().map(|event| Scheduled { at, event }),
    )
}

fn enqueue_schedule(
    queue: &mut VecDeque<Scheduled>,
    count: usize,
    entries: impl Iterator<Item = Scheduled>,
) -> Result<(), SessionError> {
    if count > MAX_EVENTS - queue.len() {
        return Err(SessionError("stub event queue is full".into()));
    }
    for scheduled in entries {
        let position = queue.partition_point(|entry| entry.at <= scheduled.at);
        queue.insert(position, scheduled);
    }
    Ok(())
}

/// Both ends run on the client thread. Messages cross an owned, bounded queue and become
/// visible on the first poll at or after their scheduled frame time.
pub struct StubPort {
    rename: Option<super::screens::rename::StubRename>,
    accounts: Vec<Account>,
    worlds: Vec<WorldSummary>,
    slots: Vec<Option<CharacterSummary>>,
    notices: Vec<(String, String)>,
    motd: Option<StringId>,
    last_winner: u8,
    content_release: u64,
    release_hash: [u8; 32],
    answers: Answers,
    queue: VecDeque<Scheduled>,
    now: f64,
    login_open: bool,
    world_open: bool,
    account_nation: u8,
    ticket: Option<Ticket>,
    next_ticket: u64,
    world_script: Option<WorldScript>,
    world_run: Option<WorldRun>,
    world_recording: WorldRecording,
}

impl StubPort {
    /// Attach a reusable world script before connecting.
    pub fn with_world_script(mut self, script: WorldScript) -> Self {
        self.world_script = Some(script);
        self
    }

    /// Gives the fixture host access to the recording even after it takes ownership of the port.
    pub fn world_recording(&self) -> WorldRecording {
        self.world_recording.clone()
    }

    /// Enable the GST-130 fixture extension without changing the serialized stub format.
    pub fn with_rename(mut self, rename: super::screens::rename::StubRename) -> Self {
        self.rename = Some(rename);
        self
    }

    fn open(&mut self, role: SessionRole) -> &mut bool {
        match role {
            SessionRole::Login => &mut self.login_open,
            SessionRole::World => &mut self.world_open,
        }
    }

    fn end_world_run(&mut self) {
        self.world_run = None;
        self.queue
            .retain(|entry| !matches!(entry.event, SessionEvent::WorldMessage(_)));
    }

    fn send_script_request(&mut self, request: WorldRequest) -> Result<(), SessionError> {
        let (Some(script), Some(run)) = (&self.world_script, &mut self.world_run) else {
            return Err(SessionError("the scripted world session is not active".into()));
        };
        let tick = run.tick(self.now);
        let start = run.start;
        if let Some((reply, used)) = script
            .replies
            .iter()
            .zip(&mut run.used)
            .find(|(reply, used)| !**used && reply.request == request)
        {
            enqueue_schedule(
                &mut self.queue,
                reply.messages.len(),
                reply.messages.iter().map(|(delay, message)| Scheduled {
                    at: WorldRun::time(start, tick.saturating_add(*delay)).max(self.now),
                    event: SessionEvent::WorldMessage(message.clone()),
                }),
            )?;
            *used = true;
        }
        self.world_recording.push(RecordedRequest { tick, request });
        Ok(())
    }
}

impl SessionPort for StubPort {
    fn advance(&mut self, now: f64) {
        self.now = self.now.max(now);
    }

    fn send_world(&mut self, message: WorldMessageRequest) -> Result<(), SessionError> {
        self.send_script_request(message.into())
    }

    fn send_m10(&mut self, message: m10::ClientMessage) -> Result<(), SessionError> {
        self.send_script_request(message.into())
    }

    fn send_m11(&mut self, message: crate::session::m11::ClientMessage) -> Result<(), SessionError> {
        self.send_script_request(message.into())
    }

    fn send_m12(&mut self, message: crate::session::war::ClientMessage) -> Result<(), SessionError> {
        self.send_script_request(message.into())
    }

    fn send_m13(&mut self, message: crate::session::m13::ClientMessage) -> Result<(), SessionError> {
        self.send_script_request(message.into())
    }

    fn notices(&self) -> &[(String, String)] {
        &self.notices
    }

    fn connect(&mut self, role: SessionRole, _host: &str, _port: u16) -> Result<(), SessionError> {
        self.close(role);
        let answer = match role {
            SessionRole::Login => &self.answers.connect_login,
            SessionRole::World => &self.answers.connect_world,
        };
        answer.schedule(&mut self.queue, self.now, role, || {
            let event = match answer.result {
                Some(Connect::Failed) => SessionEvent::ConnectionFailed {
                    role,
                    error: SessionError("stub connection refused".into()),
                },
                _ => SessionEvent::Connected(role),
            };
            vec![event]
        })
    }

    fn send(&mut self, role: SessionRole, message: ClientMessage) -> Result<(), SessionError> {
        if !*self.open(role) {
            return Err(SessionError("stub connection is closed".into()));
        }
        let event = |message| SessionEvent::Message { role, message };
        macro_rules! answer {
            ($request:ident, $response:expr) => {
                self.answers
                    .$request
                    .schedule(&mut self.queue, self.now, role, || vec![event($response)])
            };
        }
        match message {
            ClientMessage::Hello {
                role,
                protocol,
                realm,
                ..
            } => {
                let a = match role {
                    SessionRole::Login => &self.answers.hello_login,
                    SessionRole::World => &self.answers.hello_world,
                };
                a.schedule(&mut self.queue, self.now, role, || {
                    vec![event(match a.result {
                        Some(Hello::Reject(reason)) => ServerMessage::HelloReject {
                            reason,
                            min_client_build: None,
                        },
                        Some(Hello::Ok(OkResult::Ok)) | None => ServerMessage::HelloOk {
                            protocol,
                            realm_name: realm,
                            content_release: self.content_release,
                            release_hash: self.release_hash,
                            motd: self.motd.clone(),
                            // The stub answers `CreateAccount` (GST-048).
                            registration: true,
                        },
                    })]
                })
            }
            ClientMessage::Login { account, password } => {
                let a = &self.answers.login;
                let found = self
                    .accounts
                    .iter()
                    .position(|a| a.name == account.0 && a.password == password.0);
                if !a.overridden() {
                    self.account_nation = found.and_then(|i| self.accounts.get(i)).map_or(0, |a| a.nation);
                }
                answer!(
                    login,
                    match (&a.result, found) {
                        (Some(Login::Fail(reason)), _) => ServerMessage::LoginFail {
                            reason: *reason,
                            until: a.until,
                            retry_after: a.seconds
                        },
                        (Some(Login::Ok(OkResult::Ok)), _) | (None, Some(_)) => ServerMessage::LoginOk {
                            account_id: found.map_or(1, |i| i as u64 + 1),
                            gm_level: found.and_then(|i| self.accounts.get(i)).map_or(0, |a| a.gm_level)
                        },
                        _ => ServerMessage::LoginFail {
                            reason: LoginFailReason::BadCredentials,
                            until: None,
                            retry_after: None
                        },
                    }
                )
            }
            ClientMessage::CreateAccount { account, password } => {
                let a = &self.answers.register;
                let result = a.result.unwrap_or(RegistrationResult::Disabled);
                answer!(register, ServerMessage::CreateAccountResult { result })?;
                if !a.overridden()
                    && result == RegistrationResult::Ok
                    && !self.accounts.iter().any(|a| a.name == account.0)
                {
                    self.accounts.push(Account {
                        name: account.0,
                        password: password.0,
                        nation: 0,
                        gm_level: 0,
                    });
                }
                Ok(())
            }
            ClientMessage::ServerListRequest => answer!(
                server_list,
                ServerMessage::ServerList {
                    worlds: self.worlds.clone(),
                    rulers: None
                }
            ),
            ClientMessage::SelectServer { world } => {
                let a = &self.answers.select_server;
                let mut ticket = [0; 32];
                self.next_ticket = self.next_ticket.wrapping_add(1);
                ticket
                    .split_at_mut(8)
                    .0
                    .copy_from_slice(&self.next_ticket.to_le_bytes());
                let ticket = Ticket(ticket);
                let exists = self.worlds.iter().any(|w| w.id == world);
                answer!(
                    select_server,
                    if exists {
                        ServerMessage::WorldTicket {
                            ticket: ticket.clone(),
                            host: "stub".into(),
                            port: 1,
                            expires_in: 30,
                        }
                    } else {
                        ServerMessage::Disconnect {
                            reason: DisconnectReason::Kicked,
                            detail: None,
                        }
                    }
                )?;
                if exists && !a.overridden() {
                    self.ticket = Some(ticket);
                }
                Ok(())
            }
            ClientMessage::Ticket { ticket } => {
                let valid = self.ticket.as_ref() == Some(&ticket);
                let a = &self.answers.ticket;
                a.schedule(&mut self.queue, self.now, role, || {
                    if valid {
                        vec![
                            event(ServerMessage::WarState {
                                last_winner: self.last_winner,
                                open: false,
                            }),
                            event(ServerMessage::CharacterList {
                                slots: self.slots.clone(),
                            }),
                        ]
                    } else {
                        vec![
                            event(ServerMessage::Disconnect {
                                reason: DisconnectReason::Kicked,
                                detail: None,
                            }),
                            SessionEvent::Closed(role),
                        ]
                    }
                })?;
                if !a.overridden() && valid {
                    self.ticket = None;
                }
                Ok(())
            }
            ClientMessage::CreateCharacter {
                slot,
                name,
                nation,
                race,
                class,
                appearance,
                ..
            } => {
                let a = &self.answers.create;
                let target = self.slots.get(usize::from(slot));
                let result = a.result.unwrap_or_else(|| {
                    if !matches!(target, Some(None)) {
                        CreateResult::SlotUsed
                    } else if name.is_empty() {
                        CreateResult::NameInvalid
                    } else if self
                        .slots
                        .iter()
                        .flatten()
                        .any(|c| c.name.eq_ignore_ascii_case(&name))
                    {
                        CreateResult::NameTaken
                    } else {
                        CreateResult::Ok
                    }
                });
                let id = (1..)
                    .find(|id| !self.slots.iter().flatten().any(|c| c.id == *id))
                    .unwrap_or_default();
                let summary = (result == CreateResult::Ok).then_some(CharacterSummary {
                    id,
                    name,
                    nation: if nation == 0 { self.account_nation } else { nation },
                    race,
                    class,
                    level: a.level.unwrap_or(1),
                    zone: 0,
                    appearance,
                    equipment: Vec::new(),
                });
                answer!(
                    create,
                    ServerMessage::CreateCharacterResult {
                        result,
                        summary: summary.clone()
                    }
                )?;
                if !a.overridden()
                    && summary.is_some()
                    && let Some(slot) = self.slots.get_mut(usize::from(slot))
                {
                    *slot = summary;
                }
                Ok(())
            }
            ClientMessage::DeleteCharacter { id, confirm_name } => {
                let a = &self.answers.delete;
                let target = self
                    .slots
                    .iter_mut()
                    .find(|c| c.as_ref().is_some_and(|c| c.id == id));
                let result = a
                    .result
                    .unwrap_or(match target.as_deref().and_then(Option::as_ref) {
                        None => DeleteResult::NotFound,
                        Some(c) if c.name != confirm_name => DeleteResult::NameMismatch,
                        Some(_) => DeleteResult::Ok,
                    });
                answer!(delete, ServerMessage::DeleteCharacterResult { result })?;
                if !a.overridden()
                    && result == DeleteResult::Ok
                    && let Some(slot) = target
                {
                    *slot = None;
                }
                Ok(())
            }
            ClientMessage::SelectCharacter { id } => {
                let a = &self.answers.select;
                if a.overridden() {
                    return a.schedule(&mut self.queue, self.now, role, Vec::new);
                }
                let selected = self.slots.iter().flatten().find(|c| c.id == id).cloned();
                let Some(summary) = selected else {
                    return answer!(
                        select,
                        ServerMessage::Disconnect {
                            reason: DisconnectReason::Other,
                            detail: None
                        }
                    );
                };
                if self.rename.as_ref().is_some_and(|rename| rename.required(id)) {
                    return answer!(select, ServerMessage::RenameRequired { id });
                }
                let zone = summary.zone;
                let mut character = CharacterState {
                    summary,
                    hp: 1,
                    hp_max: 1,
                    mp: 0,
                    mp_max: 0,
                    stats: Vec::new(),
                    experience: 0,
                    experience_next: 0,
                    flags: 0,
                    social: None,
                };
                if let Some(script) = &self.world_script
                    && role == SessionRole::World
                {
                    if script.starts_dead {
                        character.hp = 0;
                        character.flags |= crate::session::messages::state_bits::DEAD;
                    }
                    if self.world_run.is_some()
                        || self.queue.iter().any(|entry| {
                            matches!(
                                entry.event,
                                SessionEvent::WorldMessage(WorldMessage::EnterWorld { .. })
                            )
                        })
                    {
                        return Err(SessionError(
                            "a scripted world entry is already pending or active".into(),
                        ));
                    }
                    let start = self.now + a.delay;
                    let entry = Scheduled {
                        at: start,
                        event: SessionEvent::WorldMessage(WorldMessage::EnterWorld {
                            zone,
                            position: [0.0; 3],
                            heading: 0.0,
                            character: Box::new(character.into()),
                            tick: 0,
                            tick_rate: TICK_RATE,
                            time_of_day: 12.0,
                            entity: script.entity,
                        }),
                    };
                    return enqueue_schedule(
                        &mut self.queue,
                        1 + script.timeline.len(),
                        std::iter::once(entry).chain(script.timeline.iter().map(|(tick, message)| {
                            Scheduled {
                                at: WorldRun::time(start, *tick),
                                event: SessionEvent::WorldMessage(message.clone()),
                            }
                        })),
                    );
                }
                answer!(
                    select,
                    ServerMessage::EnterWorld {
                        zone,
                        position: [0.0; 3],
                        heading: 0.0,
                        character: Box::new(character),
                        tick: 0,
                        tick_rate: TICK_RATE,
                        time_of_day: 12.0,
                    }
                )
            }
            ClientMessage::RenameCharacter { id, name } => {
                let Some(rename) = self.rename.as_mut().filter(|_| role == SessionRole::World) else {
                    return Err(SessionError(
                        "the stub has no rename extension for this session".into(),
                    ));
                };
                let result = rename.result(id, &name, &self.slots);
                enqueue(
                    &mut self.queue,
                    self.now,
                    vec![event(ServerMessage::RenameCharacterResult { id, result })],
                )?;
                rename.apply(id, name, &mut self.slots, result);
                Ok(())
            }
            ClientMessage::ZoneReady { zone } if role == SessionRole::World && self.world_run.is_some() => {
                self.answers
                    .zone_ready
                    .schedule(&mut self.queue, self.now, role, || {
                        vec![SessionEvent::WorldMessage(WorldMessage::ZoneEntered { zone })]
                    })
            }
            ClientMessage::ZoneReady { zone } => answer!(zone_ready, ServerMessage::ZoneEntered { zone }),
            ClientMessage::ReturnToCharacterSelect => {
                let a = &self.answers.return_to_character_select;
                if let Some(seconds) = a.seconds
                    && !a.overridden()
                {
                    enqueue(
                        &mut self.queue,
                        self.now + a.delay,
                        vec![event(ServerMessage::LogoutCountdown {
                            seconds: seconds.min(u32::from(u16::MAX)) as u16,
                        })],
                    )?;
                    enqueue(
                        &mut self.queue,
                        self.now + a.delay + f64::from(seconds),
                        vec![event(ServerMessage::CharacterList {
                            slots: self.slots.clone(),
                        })],
                    )
                } else {
                    answer!(
                        return_to_character_select,
                        ServerMessage::CharacterList {
                            slots: self.slots.clone()
                        }
                    )
                }
            }
            ClientMessage::Logout => {
                let a = &self.answers.logout;
                if matches!(a.result, Some(Logout::Countdown)) {
                    let seconds = a.seconds.unwrap_or(1).min(u32::from(u16::MAX)) as u16;
                    enqueue(
                        &mut self.queue,
                        self.now + a.delay,
                        vec![event(ServerMessage::LogoutCountdown { seconds })],
                    )?;
                    enqueue(
                        &mut self.queue,
                        self.now + a.delay + f64::from(seconds),
                        vec![SessionEvent::Closed(role)],
                    )
                } else {
                    a.schedule(&mut self.queue, self.now, role, || {
                        vec![SessionEvent::Closed(role)]
                    })
                }
            }
            ClientMessage::Disconnect { .. } => {
                self.answers
                    .disconnect
                    .schedule(&mut self.queue, self.now, role, || {
                        vec![SessionEvent::Closed(role)]
                    })
            }
        }
    }

    fn close(&mut self, role: SessionRole) {
        *self.open(role) = false;
        self.queue.retain(|entry| entry.event.role() != role);
        if role == SessionRole::World {
            self.world_run = None;
        }
    }

    fn poll(&mut self) -> Option<SessionEvent> {
        if self.queue.front()?.at > self.now {
            return None;
        }
        let Scheduled { at, event } = self.queue.pop_front()?;
        match event {
            SessionEvent::Connected(role) => *self.open(role) = true,
            SessionEvent::Closed(role) => self.close(role),
            SessionEvent::WorldMessage(WorldMessage::EnterWorld { .. }) => {
                if let Some(script) = &self.world_script
                    && self.world_run.is_none()
                {
                    self.world_run = Some(WorldRun::new(at, script.replies.len()));
                }
            }
            SessionEvent::Message {
                role: SessionRole::World,
                message: ServerMessage::CharacterList { .. },
            } if self.world_script.is_some() => self.end_world_run(),
            _ => {}
        }
        Some(event)
    }
}

impl std::fmt::Debug for StubConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StubConfig").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for StubPort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StubPort")
            .field("queued_events", &self.queue.len())
            .finish_non_exhaustive()
    }
}
