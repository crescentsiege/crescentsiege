//! World-scoped name-change tickets and persistence.

use cs_proto::{NameChangeKind, NameChangeOpen, NameChangeReason, ServerMessage, SocialAction, SocialCode};
use cs_storage::social::HoldingsChange;
use cs_storage::world::{NameSource, NameSubject, Rename, WorldRequest, WorldResponse};
use cs_storage::{CharId, StorageReply, fold_name};
use tokio::time::Instant;

use super::{State, api::ClanService, result};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Ticket {
    pub(super) id: u32,
    pub(crate) subject: NameSubject,
    pub(crate) serial: Option<u64>,
    expires: Instant,
}

impl Ticket {
    fn kind(self) -> NameChangeKind {
        match self.subject {
            NameSubject::Character(_) => NameChangeKind::Character,
            NameSubject::Clan(_) => NameChangeKind::Clan,
        }
    }

    pub(crate) fn message(self, reason: NameChangeReason) -> ServerMessage {
        ServerMessage::NameChangeOpen(NameChangeOpen {
            ticket: self.id,
            kind: self.kind(),
            reason,
        })
    }
}

pub(crate) struct Write {
    pub(crate) reply: StorageReply<WorldResponse>,
    pub(crate) request: Rename,
    pub(crate) actor: Option<CharId>,
    pub(crate) ticket: Option<Ticket>,
}

impl ClanService {
    pub(crate) fn open_name_change(
        &self,
        id: CharId,
        kind: NameChangeKind,
        serial: Option<u64>,
    ) -> Result<u32, SocialCode> {
        let mut state = self.0.lock();
        let session = state.online.get(&id).cloned().ok_or(SocialCode::Offline)?;
        let ticket = (|| {
            let subject = self.subject_for(&state, id, kind)?;
            if state.busy_characters.contains(&id) {
                return Err(SocialCode::Busy);
            }
            let next = state.next_ticket.checked_add(1).ok_or(SocialCode::Limit)?;
            state.next_ticket = next;
            let ticket = Ticket {
                id: next,
                subject,
                serial,
                expires: Instant::now() + self.0.settings.ticket_timeout,
            };
            state.tickets.insert(id, ticket);
            Ok(ticket)
        })();
        match ticket {
            Ok(ticket) => {
                session.send_clan(ticket.message(NameChangeReason::Start));
                Ok(ticket.id)
            }
            Err(code) => {
                session.send_clan(result(SocialAction::NameChange, code, None, None));
                Err(code)
            }
        }
    }

    fn subject_for(
        &self,
        state: &State,
        id: CharId,
        kind: NameChangeKind,
    ) -> Result<NameSubject, SocialCode> {
        let member = state.member(id);
        match kind {
            NameChangeKind::Character if member.is_some() && !self.0.settings.character_in_clan => {
                Err(SocialCode::AlreadyInClan)
            }
            NameChangeKind::Character => Ok(NameSubject::Character(id)),
            NameChangeKind::Clan => {
                let member = member.ok_or(SocialCode::NoPermission)?;
                if !self.0.settings.rename_duties.contains(&member.duty) {
                    return Err(SocialCode::NoPermission);
                }
                Ok(NameSubject::Clan(member.clan))
            }
        }
    }

    pub(crate) fn ticket(&self, owner: CharId, id: u32) -> Result<Ticket, SocialCode> {
        let state = self.0.lock();
        let ticket = state
            .tickets
            .get(&owner)
            .copied()
            .filter(|ticket| ticket.id == id && ticket.expires > Instant::now())
            .ok_or(SocialCode::Expired)?;
        if state.busy_characters.contains(&owner) {
            return Err(SocialCode::Busy);
        }
        let subject = self.subject_for(&state, owner, ticket.kind())?;
        if subject != ticket.subject {
            return Err(SocialCode::Expired);
        }
        Ok(ticket)
    }

    pub(crate) fn checked_name(&self, subject: NameSubject, raw: &str) -> Result<String, SocialCode> {
        match subject {
            NameSubject::Character(_) => self.0.settings.character_name(raw),
            NameSubject::Clan(_) => self.0.settings.clan_name(raw),
        }
    }

    pub(crate) fn begin_rename(
        &self,
        actor: Option<CharId>,
        subject: NameSubject,
        name: String,
        payment: Option<HoldingsChange>,
        ticket: Option<Ticket>,
    ) -> Result<Write, SocialCode> {
        let mut state = self.0.lock();
        if let (Some(actor), Some(ticket)) = (actor, ticket)
            && (!state
                .tickets
                .get(&actor)
                .is_some_and(|current| current.id == ticket.id)
                || ticket.expires <= Instant::now()
                || self.subject_for(&state, actor, ticket.kind())? != subject)
        {
            return Err(SocialCode::Expired);
        }
        let lock = RenameLock::new(&state, actor, subject)?;
        let source = match (actor, ticket) {
            (
                Some(actor),
                Some(Ticket {
                    serial: Some(serial), ..
                }),
            ) => NameSource::Item { actor, serial },
            (Some(actor), Some(_)) => NameSource::Service(actor),
            (Some(actor), None) => NameSource::Gm(actor),
            (None, _) => NameSource::Administrator,
        };
        let request = Rename {
            world: self.0.world,
            subject,
            name,
            payment,
            clan_hold_seconds: self.0.settings.name_hold,
            source,
        };
        let reply = self
            .0
            .storage
            .upgrade()
            .ok_or(SocialCode::Other)?
            .world_request(WorldRequest::Rename(Box::new(request.clone())))
            .map_err(|error| {
                tracing::warn!(%error, ?subject, "could not queue name change");
                SocialCode::Other
            })?;
        lock.apply(&mut state);
        Ok(Write {
            reply,
            request,
            actor,
            ticket,
        })
    }

    pub(crate) fn finish_rename(
        &self,
        request: &Rename,
        actor: Option<CharId>,
        ticket: Option<Ticket>,
        response: Result<WorldResponse, cs_storage::ReplyError>,
    ) -> Result<String, SocialCode> {
        let mut state = self.0.lock();
        RenameLock::release(&mut state, actor, request.subject);
        let old = match response {
            Ok(WorldResponse::Renamed(old)) => old,
            Ok(WorldResponse::NameTaken) => return Err(SocialCode::NameTaken),
            Ok(WorldResponse::NameSubjectMissing) => return Err(SocialCode::NotFound),
            outcome => {
                tracing::warn!(?outcome, ?actor, subject = ?request.subject, "name change write failed");
                return Err(SocialCode::Other);
            }
        };
        if let (Some(actor), Some(ticket)) = (actor, ticket)
            && state
                .tickets
                .get(&actor)
                .is_some_and(|current| current.id == ticket.id)
        {
            state.tickets.remove(&actor);
        }
        match request.subject {
            NameSubject::Character(id) => {
                if let Some(member) = state.member_mut(id) {
                    member.name.clone_from(&request.name);
                }
                for invite in state.invites.values_mut().filter(|invite| invite.target == id) {
                    invite.name.clone_from(&request.name);
                }
            }
            NameSubject::Clan(id) => {
                if let Some(group) = state.clans.get_mut(&id) {
                    group.record.name.clone_from(&request.name);
                }
                let old_folded = fold_name(&old);
                let new_folded = fold_name(&request.name);
                if old_folded != new_folded {
                    state.names.remove(&old_folded);
                    state.names.insert(new_folded, id);
                    let until = crate::login::now().saturating_add(self.0.settings.name_hold);
                    state.holds.insert(old_folded, until);
                }
                state.revision = state.revision.wrapping_add(1);
                if let Some(group) = state.clans.get(&id) {
                    for id in group.members.keys().copied() {
                        state.send_info(&self.0.settings, id);
                    }
                }
            }
        }
        tracing::info!(?actor, subject = ?request.subject, source = ?request.source,
            old_name = %old, new_name = %request.name, time = crate::login::now(), "name change");
        Ok(old)
    }

    pub(crate) fn member_zones(&self, clan: u32) -> std::collections::BTreeSet<cs_storage::ZoneId> {
        let state = self.0.lock();
        state
            .clans
            .get(&clan)
            .into_iter()
            .flat_map(|group| group.members.keys())
            .filter_map(|id| state.online.get(id)?.resident_zone())
            .collect()
    }

    #[cfg(unix)]
    pub(crate) fn update_offline_character_name(&self, id: CharId, name: &str) {
        if let Some(member) = self.0.lock().member_mut(id) {
            member.name = name.to_owned();
        }
    }
}

struct RenameLock {
    actor: Option<CharId>,
    subject: NameSubject,
}

impl RenameLock {
    fn new(state: &State, actor: Option<CharId>, subject: NameSubject) -> Result<Self, SocialCode> {
        if state.rank_clan_write
            || actor.is_some_and(|id| state.busy_characters.contains(&id))
            || match subject {
                NameSubject::Character(id) => state.busy_characters.contains(&id),
                NameSubject::Clan(id) => state.busy_clans.contains(&id),
            }
        {
            return Err(SocialCode::Busy);
        }
        Ok(Self { actor, subject })
    }

    fn apply(&self, state: &mut State) {
        state.busy_characters.extend(self.actor);
        match self.subject {
            NameSubject::Character(id) => {
                state.busy_characters.insert(id);
            }
            NameSubject::Clan(id) => {
                state.busy_clans.insert(id);
            }
        }
    }

    fn release(state: &mut State, actor: Option<CharId>, subject: NameSubject) {
        if let Some(actor) = actor {
            state.busy_characters.remove(&actor);
        }
        match subject {
            NameSubject::Character(id) => {
                state.busy_characters.remove(&id);
            }
            NameSubject::Clan(id) => {
                state.busy_clans.remove(&id);
            }
        }
    }
}
