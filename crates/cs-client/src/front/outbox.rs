//! The frame's outbox (ENG-094): messages produced during a frame wait here, in the order they were produced, until
//! F8 hands them to the session port as one batch. It holds at most `engine.send_batch_max` messages; a message
//! beyond that is refused to its sender, logged at most once per message type per minute, and counted.

use std::collections::HashMap;

use super::{
    messages::SessionRole,
    session::{OutboxMessage, SessionError},
};

/// A refused message type is logged at most once per this many seconds of the frame clock (ENG-094).
pub(crate) const REFUSAL_LOG_EVERY: f64 = 60.0;

#[derive(Debug)]
pub(crate) struct Outbox {
    messages: Vec<OutboxMessage>,
    max: usize,
    /// Messages refused since start.
    refused: u64,
    /// The size of the batch the last F8 handed over (ENG-121's outbox size).
    handed: usize,
    warnings: RefusalLog,
}

impl Outbox {
    pub(crate) fn new(max: u32) -> Self {
        Self {
            messages: Vec::new(),
            max: usize::try_from(max).unwrap_or(usize::MAX),
            refused: 0,
            handed: 0,
            warnings: RefusalLog::default(),
        }
    }

    /// Adds `message` produced at `now` (seconds on the frame clock) after those already waiting, or refuses it when
    /// the outbox is full.
    pub(crate) fn push(&mut self, message: OutboxMessage, now: f64) -> Result<(), SessionError> {
        if self.messages.len() < self.max {
            self.messages.push(message);
            return Ok(());
        }
        self.refused = self.refused.saturating_add(1);
        let kind = message.kind();
        if let Some(suppressed) = self.warnings.check(&kind, now) {
            tracing::warn!(
                message = %kind,
                send_batch_max = self.max,
                suppressed,
                refused = self.refused,
                "frame outbox full: message refused"
            );
        }
        Err(SessionError(format!(
            "the frame outbox is full ({} messages)",
            self.max
        )))
    }

    /// F8: the whole outbox, in order, leaving it empty.
    pub(crate) fn take(&mut self) -> Vec<OutboxMessage> {
        self.handed = self.messages.len();
        std::mem::take(&mut self.messages)
    }

    /// Drops the waiting messages for `role`'s connection, which has closed.
    pub(crate) fn drop_role(&mut self, role: SessionRole) {
        self.messages.retain(|message| message.role() != role);
    }

    pub(crate) fn clear(&mut self) {
        self.messages.clear();
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    /// Messages refused since start.
    #[cfg(test)]
    pub(crate) fn refused(&self) -> u64 {
        self.refused
    }

    /// The size of the batch the last F8 handed over.
    pub(crate) fn handed(&self) -> usize {
        self.handed
    }

    #[cfg(test)]
    pub(crate) fn messages(&self) -> &[OutboxMessage] {
        &self.messages
    }
}

/// When each refused message type was last logged, and how many of its refusals were not logged since, as
/// ENG-093's backlog warning does for one kind of event.
#[derive(Debug, Default)]
struct RefusalLog(HashMap<String, (f64, u64)>);

impl RefusalLog {
    /// Whether to log a refusal of `kind` at `now`; if so, the number of its refusals not logged since the last one.
    fn check(&mut self, kind: &str, now: f64) -> Option<u64> {
        match self.0.get_mut(kind) {
            Some((last, suppressed)) if now >= *last && now - *last < REFUSAL_LOG_EVERY => {
                *suppressed = suppressed.saturating_add(1);
                None
            }
            Some((last, suppressed)) => {
                *last = now;
                Some(std::mem::take(suppressed))
            }
            None => {
                self.0.insert(kind.to_owned(), (now, 0));
                Some(0)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        front::messages::ClientMessage,
        session::messages::{ChatChannel, ClientMessage as WorldRequest},
    };

    fn chat(text: &str) -> OutboxMessage {
        OutboxMessage::World(WorldRequest::ChatSend {
            channel: ChatChannel::Say,
            to: None,
            text: text.into(),
        })
    }

    /// ENG-094: the message types are named by group and variant, without their fields.
    #[test]
    fn eng_094_message_kinds_name_the_group_and_variant() {
        assert_eq!(chat("hello").kind(), "world.ChatSend");
        assert_eq!(
            OutboxMessage::Front(SessionRole::Login, ClientMessage::ServerListRequest).kind(),
            "front.ServerListRequest"
        );
        assert_eq!(
            OutboxMessage::World(WorldRequest::Target { target: Some(4) }).kind(),
            "world.Target"
        );
    }

    /// ENG-094: a refused type is logged once, then not again within a minute; each type has its own minute, and
    /// the next line carries the refusals left out.
    #[test]
    fn eng_094_refusals_are_logged_once_per_type_per_minute() {
        let mut log = RefusalLog::default();
        assert_eq!(log.check("world.ChatSend", 10.0), Some(0));
        assert_eq!(log.check("world.ChatSend", 10.5), None);
        assert_eq!(log.check("world.Target", 11.0), Some(0));
        assert_eq!(log.check("world.ChatSend", 69.9), None);
        assert_eq!(log.check("world.Target", 70.9), None);
        assert_eq!(log.check("world.ChatSend", 70.0), Some(2));
        assert_eq!(log.check("world.ChatSend", 70.1), None);
        assert_eq!(log.check("world.Target", 71.0), Some(1));
    }

    /// ENG-094: the outbox keeps the order of production up to its cap; the message beyond it is refused to its
    /// sender and counted, and F8 takes the whole outbox, recording its size.
    #[test]
    fn eng_094_outbox_refuses_beyond_its_cap_and_counts() {
        let mut outbox = Outbox::new(3);
        for n in 0..3 {
            outbox.push(chat(&n.to_string()), 1.0).unwrap();
        }
        assert!(outbox.push(chat("3"), 1.0).is_err());
        assert!(outbox.push(chat("4"), 1.0).is_err());
        assert_eq!(outbox.refused(), 2);
        assert_eq!(outbox.messages(), [chat("0"), chat("1"), chat("2")]);
        let batch = outbox.take();
        assert_eq!(batch, [chat("0"), chat("1"), chat("2")]);
        assert_eq!(outbox.handed(), 3);
        assert!(outbox.is_empty());
        outbox.push(chat("5"), 2.0).unwrap();
        assert_eq!(outbox.refused(), 2);
    }
}
