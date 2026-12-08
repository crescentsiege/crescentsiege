//! Live connections, for the status line and the shutdown notices (SRV-003, SRV-030).

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use cs_proto::{Role, ServerMessage, SessionState};
use cs_storage::CharId;
use tokio::sync::watch;

use crate::net::SessionOutput;

/// Every live session's output. A session is listed from its start until its transport has
/// closed.
pub(crate) struct Connections {
    next: AtomicU64,
    live: Mutex<HashMap<u64, SessionOutput>>,
    count: watch::Sender<usize>,
    /// Characters whose shutdown save has started and not yet finished (SRV-003).
    saving: Mutex<BTreeSet<CharId>>,
}

impl Default for Connections {
    fn default() -> Self {
        Self {
            next: AtomicU64::new(0),
            live: Mutex::default(),
            count: watch::channel(0).0,
            saving: Mutex::default(),
        }
    }
}

/// Keeps a character listed as saving; dropping it (the save finished, or its session ended)
/// removes it.
pub(crate) struct Saving {
    connections: Arc<Connections>,
    id: CharId,
}

impl Drop for Saving {
    fn drop(&mut self) {
        self.connections
            .saving
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.id);
    }
}

/// Keeps a session listed; dropping it removes the session.
pub(crate) struct Registration {
    connections: Arc<Connections>,
    id: u64,
}

impl Drop for Registration {
    fn drop(&mut self) {
        let mut live = self.connections.lock();
        live.remove(&self.id);
        self.connections.count.send_replace(live.len());
    }
}

impl Connections {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, SessionOutput>> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Lists a session until the returned registration is dropped.
    pub(crate) fn register(self: &Arc<Self>, output: SessionOutput) -> Registration {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let mut live = self.lock();
        live.insert(id, output);
        self.count.send_replace(live.len());
        Registration {
            connections: self.clone(),
            id,
        }
    }

    /// Lists `id` as saving for shutdown until the returned guard is dropped.
    pub(crate) fn saving(self: &Arc<Self>, id: CharId) -> Saving {
        self.saving
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id);
        Saving {
            connections: self.clone(),
            id,
        }
    }

    /// Characters whose shutdown save has not been confirmed yet.
    pub(crate) fn unsaved(&self) -> Vec<CharId> {
        self.saving
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .copied()
            .collect()
    }

    /// Number of live connections.
    pub(crate) fn len(&self) -> usize {
        *self.count.borrow()
    }

    /// Resolves once no connection is left.
    pub(crate) async fn wait_empty(&self) {
        let _ = self.count.subscribe().wait_for(|count| *count == 0).await;
    }

    /// A copy of the live outputs, so callers never hold the lock while they send.
    pub(crate) fn outputs(&self) -> Vec<SessionOutput> {
        self.lock().values().cloned().collect()
    }

    /// Sends a world `Notice` to every connection in a state where it is valid (`entering`,
    /// `in_world`, `zone_loading`), and returns how many took it. A connection whose outbound
    /// queue is full is closed by its output (NET-032).
    pub(crate) fn broadcast_notice(&self, message: &ServerMessage) -> usize {
        self.outputs()
            .into_iter()
            .filter(|output| takes_notices(output.state()))
            // A notice changes no state; the world role sends it.
            .filter(|output| output.send(Role::World, message.clone()))
            .count()
    }
}

/// Counts `outputs` per protocol state, in protocol order. Callers pass one snapshot, so the
/// counts add up to the snapshot's length.
pub(crate) fn by_state(outputs: &[SessionOutput]) -> Vec<(SessionState, usize)> {
    let mut counts: Vec<(SessionState, usize)> = ALL_STATES.iter().map(|&state| (state, 0)).collect();
    for output in outputs {
        let state = output.state();
        if let Some((_, count)) = counts.iter_mut().find(|(known, _)| *known == state) {
            *count += 1;
        }
    }
    counts
}

/// The states in which `Notice` is valid (32-messages).
const fn takes_notices(state: SessionState) -> bool {
    matches!(
        state,
        SessionState::Entering | SessionState::InWorld | SessionState::ZoneLoading
    )
}

/// Every protocol state, in the order of the status line.
pub(crate) const ALL_STATES: [SessionState; 8] = [
    SessionState::Hello,
    SessionState::Login,
    SessionState::ServerSelect,
    SessionState::Ticket,
    SessionState::CharacterSelect,
    SessionState::Entering,
    SessionState::InWorld,
    SessionState::ZoneLoading,
];

/// The state's name in the status line and report.
pub(crate) const fn state_name(state: SessionState) -> &'static str {
    match state {
        SessionState::Hello => "hello",
        SessionState::Login => "login",
        SessionState::ServerSelect => "server_select",
        SessionState::Ticket => "ticket",
        SessionState::CharacterSelect => "character_select",
        SessionState::Entering => "entering",
        SessionState::InWorld => "in_world",
        SessionState::ZoneLoading => "zone_loading",
    }
}
