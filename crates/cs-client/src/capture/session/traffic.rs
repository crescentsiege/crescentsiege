//! Observe decoded live traffic and wait for state-changing replies listed in the recording.

use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    time::{Duration, Instant},
};

use cs_engine::assets::{PrerequisiteMissing, Result};

use crate::{
    front::{
        messages::{ClientMessage, SessionRole},
        session::{SessionError, SessionEvent, SessionPort},
    },
    net::NetSessionPort,
    session::{m10, m11, m13, messages::ClientMessage as WorldRequest, war},
};

use super::{
    held::HeldWatch,
    model::{Direction, Traffic},
};

pub(super) type Connection = Rc<RefCell<Link>>;

/// Q-2023 (REF-030): the replay server's virtual clock, as the replay's client drives it.
pub(super) trait Pump {
    /// Lets the server take what reached it and finish its work, at its clock's time.
    fn settle(&self) -> Result<()>;
    /// Runs the server's simulation to `front`, the time of the client step about to play.
    fn advance_to(&self, front: Duration) -> Result<()>;
    /// Runs the server's clock on by one quantum, while a wait outside the client's steps finds nothing yet.
    fn stall(&self) -> Result<()>;
    /// The time on the server's clock.
    fn now(&self) -> Duration;
    /// Has the server send the client a marker behind everything it sent so far: the marker's line, `None` when the
    /// character is not in the world to send it to.
    fn mark(&self) -> Option<String>;
}

/// When a wait of the replay gives up. On the embedded server's virtual clock (Q-2023) a wait lasts its length on the
/// server's clock, so one that gives up does so at the same server time run to run, and the server's own timeouts
/// (a connection's idle timeout, say) see it as they would in real time; real time then bounds only the stretches
/// that hold the server's clock (a zone's assets loading), at [`HELD_WAITS`] times the wait. On real time: the wait's
/// length in real time.
pub(super) struct Deadline {
    real: Instant,
    server: Option<(Rc<dyn Pump>, Duration)>,
}

/// How many times its length a wait on the virtual clock may last in real time.
const HELD_WAITS: u32 = 6;

impl Deadline {
    pub fn new(link: &Link, wait: Duration) -> Self {
        match &link.pump {
            Some(pump) => Self {
                real: Instant::now() + wait * HELD_WAITS,
                server: Some((Rc::clone(pump), pump.now() + wait)),
            },
            None => Self {
                real: Instant::now() + wait,
                server: None,
            },
        }
    }

    pub fn passed(&self) -> bool {
        Instant::now() >= self.real || self.server.as_ref().is_some_and(|(pump, end)| pump.now() >= *end)
    }
}

/// The start of a marker line [`Pump::mark`] sends; the link takes it out of the traffic.
pub(super) const SYNC_MARK: &str = "[replay-sync] ";

/// The `tracing` target of the line [`Link::sync`] logs at debug level for each client step on the virtual clock: the
/// step, its time, the server's time, the boundary that ended the step's traffic and what the step received
/// (`CS_CAPTURE_LOG=replay_sync=debug`).
pub(super) const SYNC_LOG: &str = "replay_sync";

/// An event as the sync log shows it: a login-role message by name only (it may carry a ticket), a world message
/// whole, the server's wall-clock time aside (real time by design).
fn described(event: &SessionEvent) -> Option<String> {
    use crate::session::messages::ServerMessage;
    match event {
        SessionEvent::Message { message, .. } => {
            let fields = format!("{message:?}");
            Some(
                fields
                    .split([' ', '(', '{'])
                    .next()
                    .unwrap_or_default()
                    .to_owned(),
            )
        }
        SessionEvent::WorldMessage(ServerMessage::ServerClock { .. }) => None,
        SessionEvent::WorldMessage(message) => Some(format!("{message:?}")),
        event => Some(format!("{event:?}")),
    }
}

/// How long the link waits for the client to send its requests, or for the server's marker.
const SYNC_WAIT: Duration = Duration::from_secs(10);

pub(super) struct Link {
    port: NetSessionPort,
    queued: VecDeque<SessionEvent>,
    received: BTreeMap<String, usize>,
    record: bool,
    t: Option<f64>,
    rows: Vec<Traffic>,
    connection_error: Option<SessionError>,
    world_sample: Option<Vec<crate::session::messages::ServerMessage>>,
    sent_attacks: usize,
    /// The heading of the last `MoveInput` the client sent: what the server holds for the character once it accepts
    /// it (REF-033, Q-1924).
    sent_heading: Option<f32>,
    pub suppress_item_spawns: bool,
    /// The last world list the login server sent, as sent (TST-042A compares the list's rows with it).
    pub server_list: Option<Vec<crate::front::messages::WorldSummary>>,
    /// Q-2002 (REF-035): the start's held quests, whose records must not reach the client.
    pub held: HeldWatch,
    /// Q-2212, Q-2224 (REF-030): an external server's entry `StoryScene`, held back from the client unless the start
    /// is a first session.
    pub entry_scene: EntryScene,
    /// Q-2305 (REF-020A): from a `die { hp = "kept" }`, the HP the client is not told.
    pub kept_hp: KeptHp,
    /// Q-2023: the embedded server's virtual clock; `None` for a server on real time.
    pub pump: Option<Rc<dyn Pump>>,
    /// The roles whose connection the client asked for and has not yet seen open or fail (login, world).
    connecting: (bool, bool),
    /// The last marker line the server's clock sent and the link took out of the traffic.
    marked: Option<String>,
    /// What the link took from the port while it synced the server's clock, observed and not yet received: the next
    /// events [`Self::receive`] gives, so a wait sees them as it would have seen them arrive.
    synced: VecDeque<SessionEvent>,
}

impl Link {
    pub fn new(port: NetSessionPort, record: bool) -> Connection {
        Rc::new(RefCell::new(Self {
            port,
            queued: VecDeque::new(),
            received: BTreeMap::new(),
            t: None,
            record,
            rows: vec![],
            connection_error: None,
            world_sample: None,
            sent_attacks: 0,
            sent_heading: None,
            suppress_item_spawns: false,
            server_list: None,
            held: HeldWatch::default(),
            entry_scene: EntryScene::default(),
            kept_hp: KeptHp::default(),
            pump: None,
            connecting: (false, false),
            marked: None,
            synced: VecDeque::new(),
        }))
    }

    /// Q-2023 (REF-030): before a client step at `front` on the replay's clock, the embedded server takes what the
    /// client sent, runs its simulation to `front`, and what it sent by then is queued for the client, so the step
    /// sees the same server traffic run to run. The client's network thread then runs its clock to the server's
    /// (Q-2028). Nothing for a server on real time.
    pub fn sync(&mut self, step: u64, front: Duration) -> Result<()> {
        let Some(pump) = self.pump.clone() else {
            return Ok(());
        };
        let before = self.synced.len();
        self.flush_outbound()?;
        pump.settle()?;
        pump.advance_to(front)?;
        self.follow(pump.as_ref())?;
        let boundary = self.deliver(pump.as_ref())?;
        if tracing::enabled!(target: SYNC_LOG, tracing::Level::DEBUG) {
            let received: Vec<_> = self.synced.iter().skip(before).filter_map(described).collect();
            tracing::debug!(
                target: SYNC_LOG,
                "step {step} at {} ms, server {} ms, {boundary}: {received:?}",
                front.as_millis(),
                pump.now().as_millis(),
            );
        }
        Ok(())
    }

    /// Q-2023: the embedded server takes everything the client has sent and settles at its clock's time; what it sends
    /// meanwhile is kept for the client in order. Nothing for a server on real time.
    pub fn flush(&mut self) -> Result<()> {
        let Some(pump) = self.pump.clone() else {
            return Ok(());
        };
        self.flush_outbound()?;
        pump.settle()
    }

    /// Whether the client's steps run the embedded server's virtual clock (Q-2023), so waits need no real pacing.
    pub fn virtual_clock(&self) -> bool {
        self.pump.is_some()
    }

    /// A wait outside the client's steps found nothing yet: on the virtual clock the server takes what the client
    /// sent and settles, and once it has (`stalled`), its clock runs on by a quantum each time, so the wait ends at the
    /// same server time run to run (Q-2023). On real time: a short sleep.
    pub fn idle(&mut self, stalled: &mut bool) -> Result<()> {
        let Some(pump) = self.pump.clone() else {
            std::thread::sleep(Duration::from_millis(2));
            return Ok(());
        };
        self.flush_outbound()?;
        if *stalled {
            pump.stall()?;
        }
        pump.settle()?;
        self.follow(pump.as_ref())?;
        *stalled = true;
        self.deliver(pump.as_ref()).map(drop)
    }

    /// Runs the embedded server on by `duration` outside the client's steps, as a wait does ([`Self::idle`]): it takes
    /// what the client sent and settles at each tick, so a tick due within `duration` has run; what it sends is kept
    /// for the client. On real time: a sleep of that length.
    pub fn run_server(&mut self, duration: Duration) -> Result<()> {
        let Some(pump) = self.pump.clone() else {
            std::thread::sleep(duration);
            return Ok(());
        };
        self.flush_outbound()?;
        pump.settle()?;
        let end = pump.now() + duration;
        while pump.now() < end {
            pump.stall()?;
        }
        pump.settle()?;
        self.follow(pump.as_ref())?;
        self.deliver(pump.as_ref()).map(drop)
    }

    /// Q-2028 (NET-031): the client's network thread runs its virtual clock on to the server's, wherever the server's
    /// clock has got to, so the client's keep-alive pings and its own timeouts count the same virtual time as the
    /// server's read-idle, queue-full and login deadlines. Sent at this boundary, a ping reaches the server before its
    /// clock moves again.
    fn follow(&mut self, pump: &dyn Pump) -> Result<()> {
        Ok(self.port.advance_clock(pump.now())?)
    }

    /// Whether the client asked for `role`'s connection and has not yet seen it open or fail.
    fn connecting(&mut self, role: SessionRole) -> &mut bool {
        match role {
            SessionRole::Login => &mut self.connecting.0,
            SessionRole::World => &mut self.connecting.1,
        }
    }

    /// Waits until the client's network thread has written every queued request to its socket and has opened (or
    /// failed) each connection the client asked for, and then until it has run out of work, so a request it took
    /// from its queue is written too; the events it takes meanwhile are kept in order.
    fn flush_outbound(&mut self) -> Result<()> {
        let deadline = Instant::now() + SYNC_WAIT;
        loop {
            let sending = [SessionRole::Login, SessionRole::World]
                .into_iter()
                .any(|role| self.port.stats(role).is_some_and(|stats| stats.send_bytes > 0));
            if !sending && self.connecting == (false, false) {
                self.port.settle()?;
                return Ok(());
            }
            if let Some(event) = self.pull() {
                self.synced.push_back(event);
                continue;
            }
            if Instant::now() >= deadline {
                return Err("the replay's client did not finish sending to the embedded server".into());
            }
            // Q-2028: on the virtual clock the network thread counts what the transport wrote when it is woken.
            if sending {
                self.port.settle()?;
            } else {
                std::thread::sleep(Duration::from_micros(100));
            }
        }
    }

    /// Queues for the client what the settled server has sent: up to its marker, or, before the character is in the
    /// world (with no one to send the marker to), what the client's network thread has queued once it has run out of
    /// work, which is all the settled server sent. Names the boundary that ended the traffic.
    fn deliver(&mut self, pump: &dyn Pump) -> Result<&'static str> {
        let Some(mark) = pump.mark() else {
            self.port.settle()?;
            while let Some(event) = self.pull() {
                self.synced.push_back(event);
            }
            return Ok("settled");
        };
        let deadline = Instant::now() + SYNC_WAIT;
        loop {
            if self.marked.as_ref() == Some(&mark) {
                return Ok("marker");
            }
            if let Some(event) = self.pull() {
                self.synced.push_back(event);
                continue;
            }
            if Instant::now() >= deadline {
                return Err("the replay's client did not receive the embedded server's clock marker".into());
            }
            std::thread::sleep(Duration::from_micros(50));
        }
    }

    pub fn start(&mut self) {
        self.received.clear();
        self.t = Some(0.0);
    }

    pub fn time(&mut self, t: f64) {
        self.t = Some(t);
    }

    pub fn rows(&self) -> &[Traffic] {
        &self.rows
    }

    pub fn check_connection(&self) -> Result<()> {
        if let Some(error) = &self.connection_error {
            if error.0.starts_with("socket:") {
                return Err(PrerequisiteMissing(format!("session server is unreachable ({error})")).into());
            }
            return Err(format!("session connection failed ({error})").into());
        }
        // Q-2002 (REF-035): a held quest's record that reached the client fails the run.
        self.held.check()
    }

    pub fn next_message(&self, name: &str) -> BTreeMap<String, usize> {
        BTreeMap::from([(
            name.into(),
            self.received.get(name).copied().unwrap_or_default() + 1,
        )])
    }

    pub fn wait_for(&mut self, required: &BTreeMap<String, usize>) -> Result<()> {
        let deadline = Deadline::new(self, Duration::from_secs(10));
        let mut stalled = false;
        loop {
            let waiting = required
                .iter()
                .find(|&(name, count)| self.received.get(name).unwrap_or(&0) < count);
            let Some((name, _)) = waiting else { return Ok(()) };
            if let Some(event) = self.receive() {
                self.queued.push_back(event);
                stalled = false;
            } else {
                if deadline.passed() {
                    return Err(format!("server state for replay is missing: waiting for {name}").into());
                }
                self.check_connection()?;
                self.idle(&mut stalled)?;
            }
        }
    }

    pub fn wait_for_world(
        &mut self,
        label: &str,
        mut ready: impl FnMut(&crate::session::messages::ServerMessage) -> Result<bool>,
    ) -> Result<()> {
        let deadline = Deadline::new(self, Duration::from_secs(10));
        let mut stalled = false;
        loop {
            if let Some(event) = self.receive() {
                let matched = match &event {
                    SessionEvent::WorldMessage(message) => ready(message),
                    _ => Ok(false),
                };
                self.queued.push_back(event);
                if matched? {
                    return Ok(());
                }
                stalled = false;
            } else {
                self.idle(&mut stalled)?;
            }
            self.check_connection()?;
            if deadline.passed() {
                return Err(format!("session timed out waiting for {label}").into());
            }
        }
    }

    pub fn gm_result(&mut self) -> Result<(bool, String)> {
        use crate::session::messages::ServerMessage;
        let deadline = Deadline::new(self, Duration::from_secs(10));
        let mut stalled = false;
        loop {
            match self.receive() {
                Some(SessionEvent::WorldMessage(ServerMessage::GmResult { ok, text })) => {
                    return Ok((ok, text));
                }
                Some(event) => {
                    self.queued.push_back(event);
                    stalled = false;
                }
                None => self.idle(&mut stalled)?,
            }
            self.check_connection()?;
            if deadline.passed() {
                return Err("session timed out waiting for GM command result".into());
            }
        }
    }

    pub fn sample_world(&mut self) {
        self.world_sample = Some(Vec::new());
    }

    pub fn take_world_sample(&mut self) -> Vec<crate::session::messages::ServerMessage> {
        self.world_sample.as_mut().map(std::mem::take).unwrap_or_default()
    }

    pub fn sent_attacks(&self) -> usize {
        self.sent_attacks
    }

    /// The heading the client last reported to the server in a `MoveInput`, if it sent one.
    pub fn sent_heading(&self) -> Option<f32> {
        self.sent_heading
    }

    /// The next event for the client. On the virtual clock (Q-2023) only what the link took at a boundary: an event
    /// the network thread queues on its own time, such as a connection opening while a step runs, waits for the next
    /// boundary rather than reaching whichever step polls first.
    fn receive(&mut self) -> Option<SessionEvent> {
        if self.pump.is_some() {
            return self.synced.pop_front();
        }
        self.synced.pop_front().or_else(|| self.pull())
    }

    /// Takes the port's next event and observes it, the server clock's markers and a held-back entry scene aside.
    fn pull(&mut self) -> Option<SessionEvent> {
        loop {
            let event = self.port.poll()?;
            if let Some(event) = self.admit(event) {
                return Some(event);
            }
        }
    }

    /// What the client gets of `event`, which the port delivered: nothing for the server clock's marker (Q-2023) or
    /// an entry `StoryScene` held back (Q-2212), which are not the session's traffic; else the event, observed.
    pub(super) fn admit(&mut self, event: SessionEvent) -> Option<SessionEvent> {
        // Q-2023: the server clock's marker is the replay's, not the session's traffic.
        if let SessionEvent::WorldMessage(crate::session::messages::ServerMessage::NoticeLines { lines }) =
            &event
            && let [line] = lines.as_slice()
            && line.starts_with(SYNC_MARK)
        {
            self.marked = Some(line.clone());
            return None;
        }
        if self.entry_scene.holds(&event, self.t) {
            return None;
        }
        let event = self.kept_hp.admit(event, self.t);
        self.take(&event);
        Some(event)
    }

    /// Observes an event the port delivered.
    fn take(&mut self, event: &SessionEvent) {
        match event {
            SessionEvent::Message { message, .. } => {
                self.observe(Direction::In, message);
                if let crate::front::messages::ServerMessage::ServerList { worlds, .. } = message {
                    self.server_list = Some(worlds.clone());
                }
            }
            SessionEvent::WorldMessage(message) => {
                self.observe(Direction::In, message);
                self.held.received(message, self.t);
                if let Some(sample) = &mut self.world_sample {
                    use crate::session::messages::ServerMessage::*;
                    if matches!(
                        message,
                        SelfStats { .. }
                            | TargetHp { .. }
                            | Death { .. }
                            | LootAvailable { .. }
                            | SkillCastStart { .. }
                            | SkillFire { .. }
                            | SkillFailed { .. }
                            | AttackResult { .. }
                            | MoveCorrection { .. }
                    ) {
                        sample.push(message.clone());
                    }
                }
            }
            SessionEvent::ConnectionFailed { role, error } => {
                *self.connecting(*role) = false;
                self.connection_error = Some(error.clone());
            }
            SessionEvent::Connected(role) | SessionEvent::Closed(role) => {
                *self.connecting(*role) = false;
            }
        }
    }

    fn observe(&mut self, direction: Direction, value: &impl std::fmt::Debug) {
        // Q-2002: with quests held, the client's requests are named from the start, the login's included.
        let held = direction == Direction::Out && self.held.active();
        if self.t.is_none() && !held {
            return;
        }
        let fields = format!("{value:?}");
        let message = fields.split([' ', '(', '{']).next().unwrap_or_default();
        if held {
            self.held.sent(message, self.t);
        }
        let Some(t) = self.t else { return };
        if direction == Direction::In {
            *self.received.entry(message.into()).or_default() += 1;
        }
        if self.record {
            // The transport presents one message at a time; there is no compound-message framing in CS.
            let redacted = matches!(
                message,
                "Login"
                    | "LoginOk"
                    | "CreateAccount"
                    | "Ticket"
                    | "WorldTicket"
                    | "RedeemWorldTicket"
                    | "RedeemTicket"
            );
            self.rows.push(Traffic {
                t,
                direction,
                message: message.into(),
                fields: if redacted {
                    String::new()
                } else {
                    fields.strip_prefix(message).unwrap_or_default().trim().into()
                },
                bundled: false,
            });
        }
    }
}

/// Q-2212 (REF-030): a start that is no first session (`first_session` false or absent) replays a character that
/// has seen the story scene the release's entry events open, and a scene that starts the session cannot be closed
/// before a checkpoint on the arrival (BLC-041, BLC-043): the replay's server sends the client no entry
/// `StoryScene`. The embedded server takes that as test state set before the login, and sends none (Q-2224); an
/// external server cannot, so the link holds its entry scene back instead. The entry is what the server sends before
/// the replay's first step in the world that acts, or its first timed server event; a scene that a step or event
/// makes comes after it and still reaches the client. A `first_session = true` start's entry scene reaches the client
/// on either target, and the replay closes it (Q-2136).
#[derive(Debug, Default)]
pub(super) struct EntryScene {
    /// Whether the entry's `StoryScene` is still held back.
    holding: bool,
    /// A note per scene held back, not yet taken into the run's notes.
    notes: Vec<String>,
}

impl EntryScene {
    /// The hold for a start whose `character.first_session` is `first_session`, on an `external` server or the
    /// embedded one, which needs none (Q-2224).
    pub fn of(external: bool, first_session: Option<bool>) -> Self {
        Self {
            holding: external && first_session != Some(true),
            notes: Vec::new(),
        }
    }

    /// The replay acts in the world: what the server sends from now on is not the entry's.
    pub fn end(&mut self) {
        self.holding = false;
    }

    /// Whether `event`, which reached the link at session time `t`, is an entry `StoryScene` held back; each one is
    /// noted.
    fn holds(&mut self, event: &SessionEvent, t: Option<f64>) -> bool {
        let SessionEvent::WorldMessage(crate::session::messages::ServerMessage::StoryScene { scene }) = event
        else {
            return false;
        };
        if !self.holding {
            return false;
        }
        let at = t.map_or_else(
            || "before the session started".to_owned(),
            |t| format!("at {t:.1} s"),
        );
        self.notes.push(format!(
            "held back the entry StoryScene (scene {scene}) the external server sent {at}: the start is no first \
             session, so the recorded character has seen it; the hold stands in for the login's own scenes an \
             external server cannot be set to skip (Q-2212, Q-2224)"
        ));
        true
    }

    /// The notes of the scenes held back since the last call.
    pub fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }
}

/// Q-2305 (REF-020A): a `die { hp = "kept" }` stages the character's death as a recording did whose client was never
/// told its HP reached 0. From the event to the character's `Respawn`, each `SelfStats` that would tell the client an
/// HP of 0 reaches it with the HP it was told last instead, its other fields as sent; the death itself (`Death`) is
/// unchanged.
#[derive(Debug, Default)]
pub(super) struct KeptHp {
    /// The HP the client was told last, by `SelfStats` or `Respawn`.
    told: Option<u32>,
    /// The session time of the kept death, while it holds.
    keeping: Option<f64>,
    /// A note per kept message, not yet taken into the run's notes.
    notes: Vec<String>,
}

impl KeptHp {
    /// A kept `die` at session time `t` fires.
    pub fn keep(&mut self, t: f64) {
        self.keeping = Some(t);
    }

    /// `event` as the client gets it, which reached the link at session time `t`.
    fn admit(&mut self, mut event: SessionEvent, t: Option<f64>) -> SessionEvent {
        use crate::session::messages::ServerMessage::{Respawn, SelfStats};
        match &mut event {
            SessionEvent::WorldMessage(SelfStats { hp, .. }) => match (self.keeping, self.told) {
                (Some(died), Some(told)) if *hp == 0 => {
                    *hp = told;
                    let at = t.map_or_else(String::new, |t| format!(" at {t:.1} s"));
                    self.notes.push(format!(
                        "kept the character's HP at {told} in the SelfStats{at} after the die at {died:.1} s \
                         (hp = \"kept\", Q-2305)"
                    ));
                }
                _ => self.told = Some(*hp),
            },
            SessionEvent::WorldMessage(Respawn { hp, .. }) => {
                self.keeping = None;
                self.told = Some(*hp);
            }
            _ => {}
        }
        event
    }

    /// The notes of the HP kept since the last call.
    pub fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }
}

pub(super) fn gate(message: &str) -> bool {
    matches!(
        message,
        "NpcMenu"
            | "NpcDialog"
            | "ShopOpen"
            | "StorageOpen"
            | "RepairOpen"
            | "LootContents"
            | "Death"
            | "Respawn"
            | "WarpList"
    )
}

pub(super) struct Port(pub Connection);

impl SessionPort for Port {
    fn connect(&mut self, role: SessionRole, host: &str, port: u16) -> std::result::Result<(), SessionError> {
        let mut link = self.0.borrow_mut();
        link.port.connect(role, host, port)?;
        *link.connecting(role) = true;
        Ok(())
    }

    fn send(&mut self, role: SessionRole, message: ClientMessage) -> std::result::Result<(), SessionError> {
        let mut link = self.0.borrow_mut();
        link.observe(Direction::Out, &message);
        link.port.send(role, message)
    }

    fn send_world(&mut self, message: WorldRequest) -> std::result::Result<(), SessionError> {
        let mut link = self.0.borrow_mut();
        link.observe(Direction::Out, &message);
        let attack = matches!(message, WorldRequest::AttackStart { .. });
        let heading = match &message {
            WorldRequest::MoveInput { heading, .. } => Some(*heading),
            _ => None,
        };
        link.port.send_world(message)?;
        if heading.is_some() {
            link.sent_heading = heading;
        }
        if attack && link.world_sample.is_some() {
            link.sent_attacks += 1;
        }
        Ok(())
    }

    fn send_m10(&mut self, message: m10::ClientMessage) -> std::result::Result<(), SessionError> {
        let mut link = self.0.borrow_mut();
        link.observe(Direction::Out, &message);
        link.port.send_m10(message)
    }

    fn send_m11(&mut self, message: m11::ClientMessage) -> std::result::Result<(), SessionError> {
        let mut link = self.0.borrow_mut();
        link.observe(Direction::Out, &message);
        link.port.send_m11(message)
    }

    fn send_m12(&mut self, message: war::ClientMessage) -> std::result::Result<(), SessionError> {
        let mut link = self.0.borrow_mut();
        link.observe(Direction::Out, &message);
        link.port.send_m12(message)
    }

    fn send_m13(&mut self, message: m13::ClientMessage) -> std::result::Result<(), SessionError> {
        let mut link = self.0.borrow_mut();
        link.observe(Direction::Out, &message);
        link.port.send_m13(message)
    }

    fn close(&mut self, role: SessionRole) {
        let mut link = self.0.borrow_mut();
        link.queued.retain(|event| event.role() != role);
        link.synced.retain(|event| event.role() != role);
        link.port.close(role);
        *link.connecting(role) = false;
    }

    fn poll(&mut self) -> Option<SessionEvent> {
        use crate::session::messages::{EntityKind, ServerMessage};

        let mut link = self.0.borrow_mut();
        loop {
            let event = link.queued.pop_front().or_else(|| link.receive())?;
            if !link.suppress_item_spawns
                || !matches!(
                    event,
                    SessionEvent::WorldMessage(ServerMessage::EntitySpawn {
                        kind: EntityKind::Item,
                        ..
                    })
                )
            {
                return Some(event);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        net::realm_tls,
        session::{
            messages::ServerMessage,
            npc::{QuestRecord, QuestStatus, QuestUpdateReason},
        },
    };

    /// Q-2305 (REF-020A): from a `die { hp = "kept" }` to the character's `Respawn`, a `SelfStats` that would tell the
    /// client an HP of 0 reaches it with the HP it was told last, its other fields as sent, and is noted; `Death`
    /// passes as sent. Without a kept death, or after the respawn, an HP of 0 reaches the client.
    #[test]
    fn ref_020a_q2305_a_kept_death_keeps_the_hp_the_client_was_told() {
        let stats = |hp, experience| {
            SessionEvent::WorldMessage(ServerMessage::SelfStats {
                hp,
                hp_max: 18,
                mp: 5,
                mp_max: 9,
                stats: vec![],
                experience,
                hp_source: None,
                attack_interval: None,
                attack_reach: None,
                attack_centre_limit: None,
            })
        };
        let sent = |kept: &mut KeptHp, event| match kept.admit(event, Some(3.0)) {
            SessionEvent::WorldMessage(ServerMessage::SelfStats { hp, experience, .. }) => (hp, experience),
            other => panic!("not SelfStats: {other:?}"),
        };
        let mut kept = KeptHp::default();
        assert_eq!(sent(&mut kept, stats(18, 100)), (18, 100));
        assert_eq!(
            sent(&mut kept, stats(0, 100)),
            (0, 100),
            "no kept death: the 0 is told"
        );
        assert_eq!(sent(&mut kept, stats(18, 100)), (18, 100));
        kept.keep(2.5);
        let death = SessionEvent::WorldMessage(ServerMessage::Death { id: 7, killer: None });
        assert!(matches!(
            kept.admit(death, Some(3.0)),
            SessionEvent::WorldMessage(ServerMessage::Death { id: 7, killer: None })
        ));
        // The death's own SelfStats keeps the HP; its experience (the death's loss) is sent as it is.
        assert_eq!(sent(&mut kept, stats(0, 90)), (18, 90));
        assert_eq!(sent(&mut kept, stats(0, 90)), (18, 90));
        assert_eq!(
            kept.take_notes(),
            ["kept the character's HP at 18 in the SelfStats at 3.0 s after the die at 2.5 s (hp = \"kept\", \
                 Q-2305)"; 2]
        );
        let respawn = SessionEvent::WorldMessage(ServerMessage::Respawn {
            zone: 1,
            position: [0.0; 3],
            heading: 0.0,
            hp: 9,
            mp: 5,
        });
        kept.admit(respawn, Some(4.0));
        assert_eq!(
            sent(&mut kept, stats(0, 90)),
            (0, 90),
            "after the respawn the 0 is told"
        );
        assert!(kept.take_notes().is_empty());
    }

    /// Q-2002 (REF-035): with the start's quests held, a held quest's `QuestUpdate` the link receives fails the run
    /// through `check_connection`, naming the request the client last sent through the link; another quest's passes.
    #[test]
    fn q2002_link_fails_the_run_on_a_held_quests_record() {
        let link = Link::new(
            NetSessionPort::new(realm_tls(&[[7; 32]], false, "127.0.0.1").unwrap()).unwrap(),
            false,
        );
        link.borrow_mut().held.hold(&[91]);
        link.borrow_mut().start();
        link.borrow_mut().time(1.5);
        // Not connected: the send fails, but the link has seen the request.
        let _ = Port(link.clone()).send_world(WorldRequest::AttackStop);
        let update = |quest| {
            SessionEvent::WorldMessage(ServerMessage::QuestUpdate {
                record: QuestRecord {
                    quest,
                    status: QuestStatus::Active,
                    step: 1,
                    variant: 0,
                    counters: vec![0; 4],
                    completions: 0,
                    completed_at: None,
                },
                deleted: false,
                reason: QuestUpdateReason::Start,
            })
        };
        link.borrow_mut().take(&update(92));
        assert!(link.borrow().check_connection().is_ok());
        link.borrow_mut().take(&update(91));
        let error = link.borrow().check_connection().unwrap_err().to_string();
        let start = "session.start.quests_held: quest 91's record (Active, step 1) reached the replay's client at \
                     1.500 s through a QuestUpdate with reason start";
        assert!(
            error.starts_with(start)
                && error.ends_with("the client's last request was AttackStop (at 1.500 s) (Q-2002)"),
            "{error}"
        );
    }

    /// A server clock that stands still and has no one to send a marker to, as before the character is in the world.
    struct Held;

    impl Pump for Held {
        fn settle(&self) -> Result<()> {
            Ok(())
        }

        fn advance_to(&self, _: Duration) -> Result<()> {
            Ok(())
        }

        fn stall(&self) -> Result<()> {
            Ok(())
        }

        fn now(&self) -> Duration {
            Duration::ZERO
        }

        fn mark(&self) -> Option<String> {
            None
        }
    }

    /// Q-2023 (REF-030): on the virtual clock, an event the client's network thread queues on its own time (here a
    /// connection failing while a step runs) is not handed to the client by a poll in the middle of a step, which
    /// would make the step it reaches depend on how fast the thread was; it reaches the client after the next step
    /// boundary.
    #[test]
    fn ref_q2023_an_event_queued_during_a_step_reaches_the_client_at_the_next_boundary() {
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = closed.local_addr().unwrap();
        drop(closed);
        let link = Link::new(
            NetSessionPort::new(realm_tls(&[[7; 32]], false, "127.0.0.1").unwrap()).unwrap(),
            false,
        );
        link.borrow_mut().pump = Some(Rc::new(Held));
        let mut port = Port(link.clone());
        port.connect(SessionRole::Login, "127.0.0.1", address.port())
            .unwrap();
        // The network thread has queued the failure.
        let deadline = Instant::now() + Duration::from_secs(10);
        while link
            .borrow()
            .port
            .stats(SessionRole::Login)
            .is_none_or(|stats| stats.recv_depth == 0)
        {
            assert!(
                Instant::now() < deadline,
                "the connection neither failed nor opened"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            port.poll().is_none(),
            "a poll inside the step took the network thread's event"
        );
        link.borrow_mut().sync(1, Duration::ZERO).unwrap();
        assert!(
            matches!(
                port.poll(),
                Some(SessionEvent::ConnectionFailed {
                    role: SessionRole::Login,
                    ..
                })
            ),
            "the step boundary did not take the event"
        );
    }
}
