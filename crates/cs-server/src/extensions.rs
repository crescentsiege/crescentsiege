//! Operator extensions (specs/33 VER-007; specs/32 MSG-002 reserves `0x7000`–`0x7FFF` for them).
//!
//! specs/33, specs/32 and specs/40 define no configuration entry for operator extensions, so an
//! operator's build registers them in code, on [`ServerConfig::extensions`], before the server
//! starts. Each extension declares the message IDs it defines, the minor that introduced each one,
//! and a handler for the messages clients send. `HelloOk` lists the extensions the client also
//! knows at the same major, each at the lower minor. A message outside that list, newer than its
//! listed minor, or sent before `HelloOk` is never sent by the server, and closes the connection
//! with a protocol error when a client sends it (Q-1528: the same in both directions, never
//! silently ignored). Client extension messages count in LIM-011's everything-else bucket
//! (specs/45, Q-1528).
//!
//! [`ServerConfig::extensions`]: crate::config::ServerConfig::extensions

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use cs_net::limits::MessageLimiter;
use cs_net::{ConnectionHandle, ExtensionFrame, ExtensionHook, PreDecodeDecision, TrySendError};
use cs_proto::{Extension, ProtocolVersion, Role, ServerMessage, WireError};
use tracing::{info, warn};

/// The `HelloOk` list holds at most this many extensions (specs/32).
const MAX_LISTED: usize = 32;
/// Extension names are `string<32>` on the wire (specs/32).
const MAX_NAME_BYTES: usize = 32;

type Handler = dyn Fn(&ExtensionPeer, ExtensionFrame) + Send + Sync;

/// One operator extension: its name, `major.minor`, message IDs and handler.
#[derive(Clone)]
pub struct OperatorExtension {
    name: String,
    version: ProtocolVersion,
    /// Message ID → the minor that introduced it. A listed ID may be sent in either direction.
    messages: BTreeMap<u16, u16>,
    handler: Arc<Handler>,
}

impl OperatorExtension {
    /// An extension whose client messages go to `handler`, which runs on the connection's reader
    /// and so must be short and nonblocking (it may reply through the [`ExtensionPeer`]).
    pub fn new(
        name: impl Into<String>,
        version: ProtocolVersion,
        handler: impl Fn(&ExtensionPeer, ExtensionFrame) + Send + Sync + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            version,
            messages: BTreeMap::new(),
            handler: Arc::new(handler),
        }
    }

    /// Declares message `id` of this extension, introduced at minor `since`.
    #[must_use]
    pub fn message(mut self, id: u16, since: u16) -> Self {
        self.messages.insert(id, since);
        self
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn version(&self) -> ProtocolVersion {
        self.version
    }
}

impl fmt::Debug for OperatorExtension {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OperatorExtension")
            .field("name", &self.name)
            .field("version", &self.version)
            .field("messages", &self.messages)
            .finish_non_exhaustive()
    }
}

/// Two extensions are equal when they declare the same name, version and messages; a handler has
/// no identity a configuration could compare.
impl PartialEq for OperatorExtension {
    fn eq(&self, other: &Self) -> bool {
        (&self.name, self.version, &self.messages) == (&other.name, other.version, &other.messages)
    }
}

impl Eq for OperatorExtension {}

/// A registration the server refuses.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExtensionError {
    #[error("extension name {0:?} must be 1 to 32 ASCII bytes")]
    Name(String),
    #[error("extension {0:?} is registered twice")]
    Duplicate(String),
    #[error("at most 32 extensions fit in HelloOk")]
    TooMany,
    #[error("message {id:#06x} of extension {name:?} is not a free operator extension ID (MSG-002)")]
    Id { name: String, id: u16 },
    #[error("message {id:#06x} of extension {name:?} is already declared by another extension")]
    Shared { name: String, id: u16 },
    #[error("message {id:#06x} of extension {name:?} is newer than the extension's minor")]
    Since { name: String, id: u16 },
}

/// The operator extensions this server supports (VER-007).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtensionRegistry {
    extensions: Vec<Arc<OperatorExtension>>,
}

impl ExtensionRegistry {
    /// Adds an extension. Names compare exactly (ASCII, case sensitive).
    pub fn register(&mut self, extension: OperatorExtension) -> Result<(), ExtensionError> {
        let name = &extension.name;
        if name.is_empty() || name.len() > MAX_NAME_BYTES || !name.is_ascii() {
            return Err(ExtensionError::Name(name.clone()));
        }
        if self.extensions.iter().any(|other| other.name == *name) {
            return Err(ExtensionError::Duplicate(name.clone()));
        }
        if self.extensions.len() >= MAX_LISTED {
            return Err(ExtensionError::TooMany);
        }
        for (&id, &since) in &extension.messages {
            let error = |make: fn(String, u16) -> ExtensionError| make(name.clone(), id);
            if !cs_net::is_extension_id(id) {
                return Err(error(|name, id| ExtensionError::Id { name, id }));
            }
            if self
                .extensions
                .iter()
                .any(|other| other.messages.contains_key(&id))
            {
                return Err(error(|name, id| ExtensionError::Shared { name, id }));
            }
            if since > extension.version.minor {
                return Err(error(|name, id| ExtensionError::Since { name, id }));
            }
        }
        self.extensions.push(Arc::new(extension));
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.extensions.is_empty()
    }

    fn advertised(&self) -> Vec<Extension> {
        self.extensions
            .iter()
            .map(|extension| Extension {
                name: extension.name.clone(),
                version: extension.version,
            })
            .collect()
    }

    /// The extensions both sides use: those the client lists at the same major, each at the lower
    /// minor, in registration order. A name the client lists twice is an error (a protocol error).
    pub(crate) fn negotiate(&self, client: &[Extension]) -> Result<Negotiated, WireError> {
        let list = cs_proto::shared_extensions(&self.advertised(), client)?;
        let entries = list
            .iter()
            .filter_map(|shared| {
                let extension = self.extensions.iter().find(|ours| ours.name == shared.name)?;
                Some((extension.clone(), shared.version.minor))
            })
            .collect();
        Ok(Negotiated { list, entries })
    }
}

/// The extensions one session negotiated (VER-007), each with its negotiated minor.
#[derive(Debug, Clone, Default)]
pub(crate) struct Negotiated {
    list: Vec<Extension>,
    entries: Vec<(Arc<OperatorExtension>, u16)>,
}

impl Negotiated {
    /// `HelloOk`'s list.
    pub(crate) fn list(&self) -> &[Extension] {
        &self.list
    }

    /// The negotiated extension that defines message `id` at or below its negotiated minor.
    fn admit(&self, id: u16) -> Option<&Arc<OperatorExtension>> {
        self.entries
            .iter()
            .find(|(extension, minor)| extension.messages.get(&id).is_some_and(|since| since <= minor))
            .map(|(extension, _)| extension)
    }
}

/// A send the server refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ExtensionSendError {
    /// VER-007: the message belongs to no extension in `HelloOk`'s list, or is newer than its
    /// listed minor. Nothing was sent.
    #[error("message {0:#06x} is not part of an extension negotiated with this client")]
    NotNegotiated(u16),
    #[error("the outbound queue is full")]
    Full,
    #[error("the connection is closed")]
    Closed,
}

/// One session as an extension handler sees it, after `HelloOk`.
pub struct ExtensionPeer {
    handle: ConnectionHandle<ServerMessage>,
    negotiated: Negotiated,
    role: Role,
}

impl fmt::Debug for ExtensionPeer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExtensionPeer")
            .field("negotiated", &self.negotiated.list)
            .field("role", &self.role)
            .finish_non_exhaustive()
    }
}

impl ExtensionPeer {
    pub(crate) fn new(handle: ConnectionHandle<ServerMessage>, negotiated: Negotiated, role: Role) -> Self {
        Self {
            handle,
            negotiated,
            role,
        }
    }

    /// The session's role (login or world).
    pub fn role(&self) -> Role {
        self.role
    }

    /// The extensions `HelloOk` listed for this session.
    pub fn negotiated(&self) -> &[Extension] {
        self.negotiated.list()
    }

    /// Sends a message of a negotiated extension. One absent from `HelloOk`'s list, or newer than
    /// its listed minor, is refused and never sent (VER-007).
    pub fn send(&self, id: u16, body: Vec<u8>) -> Result<(), ExtensionSendError> {
        let frame = self
            .negotiated
            .admit(id)
            .and_then(|_| ExtensionFrame::new(id, body))
            .ok_or_else(|| {
                warn!(
                    message_id = id,
                    "refused to send an operator extension message that was not negotiated"
                );
                ExtensionSendError::NotNegotiated(id)
            })?;
        match self.handle.try_send_extension(frame) {
            Ok(_) => Ok(()),
            Err(TrySendError::Full(_)) => Err(ExtensionSendError::Full),
            Err(TrySendError::Closed(_)) => Err(ExtensionSendError::Closed),
        }
    }
}

/// The session's slot for its peer, filled when `HelloOk` is sent.
pub(crate) type PeerSlot = Arc<OnceLock<ExtensionPeer>>;

/// The reader hook that admits a client's extension messages.
///
/// Before `HelloOk`, or for a message of no negotiated extension or newer than its negotiated
/// minor, the connection closes with a protocol error (MSG-004): VER-007 has a receiver treat
/// such a message as one its phase does not allow, never silently ignored (Q-1528). The server
/// never sends one either ([`ExtensionPeer::send`]), so the rule holds in both directions. This
/// check comes before the rate limit, so a full bucket cannot turn the error into a silent drop.
///
/// An admitted message then spends the connection's LIM-011 everything-else bucket (Q-1528), the
/// same `limiter` the session's typed messages use: over the bucket it is dropped and counted
/// before its handler runs, and past the flood threshold the connection closes with a protocol
/// error, exactly as for any everything-else message.
pub(crate) fn hook(slot: PeerSlot, limiter: Arc<Mutex<MessageLimiter>>) -> ExtensionHook {
    Box::new(move |frame| {
        let id = frame.id();
        let Some(peer) = slot.get() else {
            info!(message_id = id, "operator extension message before HelloOk");
            return PreDecodeDecision::ProtocolError;
        };
        let Some(extension) = peer.negotiated.admit(id).cloned() else {
            info!(
                message_id = id,
                "operator extension message that was not negotiated"
            );
            return PreDecodeDecision::ProtocolError;
        };
        let decision = limiter
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .check_extension(id);
        if decision == PreDecodeDecision::Accept {
            (extension.handler)(peer, frame);
        }
        decision
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(major: u16, minor: u16) -> ProtocolVersion {
        ProtocolVersion { major, minor }
    }

    fn extension(name: &str, major: u16, minor: u16) -> OperatorExtension {
        OperatorExtension::new(name, version(major, minor), |_, _| {})
    }

    fn listed(name: &str, major: u16, minor: u16) -> Extension {
        Extension {
            name: name.into(),
            version: version(major, minor),
        }
    }

    #[test]
    fn ver_007_registration_checks_names_ids_and_versions() {
        let mut registry = ExtensionRegistry::default();
        registry
            .register(extension("maps", 1, 2).message(0x7000, 0).message(0x7001, 2))
            .unwrap();
        for (bad, error) in [
            (extension("", 1, 0), ExtensionError::Name(String::new())),
            (
                extension(&"x".repeat(33), 1, 0),
                ExtensionError::Name("x".repeat(33)),
            ),
            (extension("é", 1, 0), ExtensionError::Name("é".into())),
            (extension("maps", 2, 0), ExtensionError::Duplicate("maps".into())),
            (
                extension("low", 1, 0).message(0x6fff, 0),
                ExtensionError::Id {
                    name: "low".into(),
                    id: 0x6fff,
                },
            ),
            (
                extension("shared", 1, 0).message(0x7001, 0),
                ExtensionError::Shared {
                    name: "shared".into(),
                    id: 0x7001,
                },
            ),
            (
                extension("ahead", 1, 0).message(0x7002, 1),
                ExtensionError::Since {
                    name: "ahead".into(),
                    id: 0x7002,
                },
            ),
        ] {
            assert_eq!(registry.register(bad), Err(error));
        }
        // "Maps" differs from "maps": names compare exactly.
        registry.register(extension("Maps", 1, 0)).unwrap();
        for index in 2..32 {
            registry.register(extension(&format!("e{index}"), 1, 0)).unwrap();
        }
        assert_eq!(
            registry.register(extension("e32", 1, 0)),
            Err(ExtensionError::TooMany)
        );
    }

    #[test]
    fn ver_007_admits_only_negotiated_messages_at_the_negotiated_minor() {
        let mut registry = ExtensionRegistry::default();
        registry
            .register(extension("maps", 1, 2).message(0x7000, 0).message(0x7001, 2))
            .unwrap();
        registry
            .register(extension("votes", 2, 0).message(0x7010, 0))
            .unwrap();
        let negotiated = registry
            .negotiate(&[listed("votes", 1, 0), listed("maps", 1, 1)])
            .unwrap();
        assert_eq!(negotiated.list(), [listed("maps", 1, 1)]);
        assert!(negotiated.admit(0x7000).is_some());
        // Introduced at 1.2, newer than the negotiated 1.1.
        assert!(negotiated.admit(0x7001).is_none());
        // `votes` was dropped: the majors differ.
        assert!(negotiated.admit(0x7010).is_none());
        assert!(negotiated.admit(0x7fff).is_none());
        assert!(
            registry
                .negotiate(&[listed("maps", 1, 0), listed("maps", 1, 1)])
                .is_err()
        );
    }
}
