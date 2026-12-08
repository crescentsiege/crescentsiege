//! Typed, in-process world fixtures for developer hosts and headless tests (GST-197).

use std::{
    fmt,
    sync::{Arc, Mutex, PoisonError},
};

use serde::{Deserialize, Deserializer, de::Error as _};

use super::{
    m10, m11, m13, m13_fixture,
    messages::{ClientMessage, EntityId, ServerMessage, Tick},
    social_fixture, war, war_fixture,
};

/// A reusable script played from tick zero each time a character enters the world.
#[derive(Debug, Clone)]
pub struct WorldScript {
    pub(crate) entity: EntityId,
    pub(crate) starts_dead: bool,
    pub(crate) timeline: Vec<(Tick, ServerMessage)>,
    pub(crate) replies: Vec<Reply>,
    map_notes: Vec<MapNote>,
}

#[derive(Debug, Clone)]
pub(crate) struct Reply {
    pub(crate) request: WorldRequest,
    pub(crate) messages: Vec<(Tick, ServerMessage)>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScriptFile {
    entity: EntityId,
    #[serde(default)]
    timeline: Vec<TimelineEntry>,
    #[serde(default)]
    replies: Vec<ReplyEntry>,
    #[serde(default)]
    map_notes: Vec<MapNote>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TimelineEntry {
    tick: Tick,
    message: ServerMessage,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplyEntry {
    #[serde(deserialize_with = "read_request")]
    request: WorldRequest,
    messages: Vec<TimelineEntry>,
}

/// Requests recorded by the world stub, including the client-local M10 to M13 ranges.
#[derive(Debug, Clone, PartialEq)]
pub enum WorldRequest {
    World(ClientMessage),
    M10(m10::ClientMessage),
    M11(m11::ClientMessage),
    M12(war::ClientMessage),
    M13(m13::ClientMessage),
}

fn read_request<'de, D: Deserializer<'de>>(deserializer: D) -> Result<WorldRequest, D::Error> {
    let value = toml::Value::deserialize(deserializer)?;
    let world_error = match ClientMessage::deserialize(value.clone()) {
        Ok(message) => return Ok(WorldRequest::World(message)),
        Err(error) => error,
    };
    let m10_error = match m10::ClientMessage::deserialize(value.clone()) {
        Ok(message) => return Ok(WorldRequest::M10(message)),
        Err(error) => error,
    };
    let m11_error = match m11::ClientMessage::deserialize(value.clone()) {
        Ok(message) => return Ok(WorldRequest::M11(message)),
        Err(error) => error,
    };
    let m12_error = match war::ClientMessage::deserialize(value.clone()) {
        Ok(message) => return Ok(WorldRequest::M12(message)),
        Err(error) => error,
    };
    m13::ClientMessage::deserialize(value)
        .map(WorldRequest::M13)
        .map_err(|m13_error| {
            D::Error::custom(format_args!(
                "world request: {}; M10 request: {}; M11 request: {}; M12 request: {}; M13 request: {}",
                world_error.message(),
                m10_error.message(),
                m11_error.message(),
                m12_error.message(),
                m13_error.message()
            ))
        })
}

impl From<ClientMessage> for WorldRequest {
    fn from(message: ClientMessage) -> Self {
        Self::World(message)
    }
}

impl From<m10::ClientMessage> for WorldRequest {
    fn from(message: m10::ClientMessage) -> Self {
        Self::M10(message)
    }
}

impl From<m11::ClientMessage> for WorldRequest {
    fn from(message: m11::ClientMessage) -> Self {
        Self::M11(message)
    }
}

impl From<war::ClientMessage> for WorldRequest {
    fn from(message: war::ClientMessage) -> Self {
        Self::M12(message)
    }
}

impl From<m13::ClientMessage> for WorldRequest {
    fn from(message: m13::ClientMessage) -> Self {
        Self::M13(message)
    }
}

/// Synthetic client-side note data for a host testing HLP-070. Notes travel
/// through the fixture, with the same fields as the character's saved notes.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapNote {
    pub page: u16,
    pub kind: u8,
    pub u: f32,
    pub v: f32,
    pub text: String,
}

impl WorldScript {
    /// Load a TOML timeline for the specs/32 item messages.
    ///
    /// Reply message ticks are delays. Add other world messages to the result with
    /// [Self::at] and [Self::on_send].
    pub fn parse_items(text: &str) -> Result<Self, toml::de::Error> {
        Self::parse(text)
    }

    /// Load a TOML timeline for specs/32 Items, Skills and M10 to M13 messages.
    ///
    /// Reply message ticks are delays. Each reply matches the entire request.
    pub fn parse(text: &str) -> Result<Self, toml::de::Error> {
        let script: ScriptFile = toml::from_str(text)?;
        for row in &script.replies {
            if let WorldRequest::World(message) = &row.request {
                super::skills::validate_request(message).map_err(toml::de::Error::custom)?;
            }
            m13_fixture::validate_request(&row.request).map_err(toml::de::Error::custom)?;
            m10::validate_request(&row.request).map_err(toml::de::Error::custom)?;
            if let WorldRequest::M11(message) = &row.request {
                social_fixture::validate_request(message).map_err(toml::de::Error::custom)?;
            }
            if let WorldRequest::M12(message) = &row.request {
                war_fixture::validate_request(message).map_err(toml::de::Error::custom)?;
            }
        }
        for row in script
            .timeline
            .iter()
            .chain(script.replies.iter().flat_map(|row| &row.messages))
        {
            super::skills::validate_message(&row.message).map_err(toml::de::Error::custom)?;
            m10::validate_message(&row.message).map_err(toml::de::Error::custom)?;
            social_fixture::validate_message(&row.message).map_err(toml::de::Error::custom)?;
            war_fixture::validate_message(&row.message).map_err(toml::de::Error::custom)?;
            m13_fixture::validate_message(&row.message).map_err(toml::de::Error::custom)?;
        }
        for note in &script.map_notes {
            if !(0.0..=1.0).contains(&note.u) || !(0.0..=1.0).contains(&note.v) {
                return Err(toml::de::Error::custom("map note coordinates must be in 0..=1"));
            }
        }
        Ok(Self {
            entity: script.entity,
            starts_dead: false,
            map_notes: script.map_notes,
            timeline: script
                .timeline
                .into_iter()
                .map(|row| (row.tick, row.message))
                .collect(),
            replies: script
                .replies
                .into_iter()
                .map(|row| Reply {
                    request: row.request,
                    messages: row
                        .messages
                        .into_iter()
                        .map(|row| (row.tick, row.message))
                        .collect(),
                })
                .collect(),
        })
    }

    /// Assign the own entity ID that the front stub sends in EnterWorld.
    pub fn new(entity: EntityId) -> Self {
        Self {
            entity,
            starts_dead: false,
            timeline: Vec::new(),
            replies: Vec::new(),
            map_notes: Vec::new(),
        }
    }

    /// Start with zero HP and the dead flag. Schedule the follow-up Death separately.
    pub fn with_dead_entry(mut self) -> Self {
        self.starts_dead = true;
        self
    }

    /// Schedule a server message at an absolute script tick.
    pub fn at(mut self, tick: Tick, message: ServerMessage) -> Self {
        self.timeline.push((tick, message));
        self
    }

    /// Schedule a batch of replies with delays in ticks. Each send consumes the
    /// first unused batch whose request equals the message sent.
    pub fn on_send(
        mut self,
        request: impl Into<WorldRequest>,
        messages: impl IntoIterator<Item = (Tick, ServerMessage)>,
    ) -> Self {
        self.replies.push(Reply {
            request: request.into(),
            messages: messages.into_iter().collect(),
        });
        self
    }

    /// Supply a saved world-map note to a fixture host.
    pub fn with_map_note(mut self, note: MapNote) -> Self {
        self.map_notes.push(note);
        self
    }

    pub fn map_notes(&self) -> &[MapNote] {
        &self.map_notes
    }
}

/// A world request delivered to the stub and the script tick at which it arrived.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedMessage {
    pub tick: Tick,
    pub message: ClientMessage,
}

/// An accepted request in a client catalogue.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedRequest {
    pub tick: Tick,
    pub request: WorldRequest,
}

/// The request log can be inspected after the stub is moved into a client host.
#[derive(Clone, Default)]
pub struct WorldRecording(Arc<Mutex<Vec<RecordedRequest>>>);

impl fmt::Debug for WorldRecording {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorldRecording").finish_non_exhaustive()
    }
}

impl WorldRecording {
    /// Snapshots all accepted in-world requests in send order, including unmatched requests.
    pub fn messages(&self) -> Vec<RecordedMessage> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter_map(|entry| match &entry.request {
                WorldRequest::World(message) => Some(RecordedMessage {
                    tick: entry.tick,
                    message: message.clone(),
                }),
                WorldRequest::M10(_) | WorldRequest::M11(_) | WorldRequest::M12(_) | WorldRequest::M13(_) => {
                    None
                }
            })
            .collect()
    }

    /// Snapshots requests from every catalogue in send order.
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub(crate) fn push(&self, message: RecordedRequest) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(message);
    }
}

pub(crate) const TICK_RATE: u16 = 30;

pub(crate) struct WorldRun {
    pub(crate) start: f64,
    pub(crate) used: Vec<bool>,
}

impl WorldRun {
    pub(crate) fn new(start: f64, replies: usize) -> Self {
        Self {
            start,
            used: vec![false; replies],
        }
    }

    pub(crate) fn time(start: f64, tick: Tick) -> f64 {
        start + f64::from(tick) / f64::from(TICK_RATE)
    }

    pub(crate) fn tick(&self, now: f64) -> Tick {
        let estimate = ((now - self.start) * f64::from(TICK_RATE)) as Tick;
        let next = estimate.saturating_add(1);
        // Check against the same rounded deadlines as the scheduler.
        if Self::time(self.start, next) <= now {
            next
        } else if Self::time(self.start, estimate) > now {
            estimate.saturating_sub(1)
        } else {
            estimate
        }
    }
}
