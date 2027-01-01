use super::*;
use cs_proto::{PartyAnswer, PartyInvited, PartyRefused};

use crate::zone::PartyCandidate;
use crate::zone::entity::addressable;

#[derive(Debug)]
pub(super) struct Invite {
    pub from: CharId,
    pub party: Option<u32>,
    until: Instant,
}

#[derive(Debug, Default)]
pub(super) struct InviteRate {
    next: Option<Instant>,
    names: HashMap<String, Instant>,
}

impl InviteRate {
    fn allows(&mut self, name: String, interval: Duration, now: Instant) -> bool {
        self.names.retain(|_, until| *until > now);
        if self.next.is_some_and(|until| until > now) || self.names.contains_key(&name) {
            return false;
        }
        self.next = Some(now + interval);
        self.names.insert(name, now + Duration::from_secs(3));
        true
    }
}

/// A character's rule view and its NQS-061 step 5 state (alive; a trade open, a stall or a browse
/// session), sampled from its zone before the party state is locked.
type Sample = (CharId, EntityId, Option<Value>, Option<PartyCandidate>);

#[derive(Default)]
pub(super) struct RuleViews(Option<(Sample, Sample)>);

impl RuleViews {
    pub(super) fn new(caller: Sample, peer: Sample) -> Self {
        Self(Some((caller, peer)))
    }

    fn get(&self, player: &Player, flags: u32) -> Value {
        let view = self
            .0
            .as_ref()
            .and_then(|(caller, peer)| {
                [caller, peer].into_iter().find_map(|(id, entity, view, _)| {
                    (*id == player.session.char_id && *entity == player.session.entity)
                        .then_some(view.as_ref())
                        .flatten()
                })
            })
            .unwrap_or(&player.fallback);
        let Value::View(view) = view else {
            return view.clone();
        };
        let state = player.session.state.borrow();
        let vitals = player.session.party_vitals();
        Value::View(cs_script::View::new(view.fields().map(|(key, value)| {
            let value = match key {
                "level" => Value::Int(state.level.into()),
                "zone" => Value::Int(state.zone.into()),
                "in_party" => Value::Bool(flags & bits::IN_PARTY != 0),
                "party_leader" => Value::Bool(flags & bits::PARTY_LEADER != 0),
                "class" => Value::Int(vitals.class.into()),
                "hp" => Value::Int(state.hp.into()),
                "mp" => Value::Int(state.mp.min(vitals.mp_max).into()),
                "hp_max" => Value::Int(vitals.hp_max.into()),
                "mp_max" => Value::Int(vitals.mp_max.into()),
                "position" => Value::List(
                    state
                        .position
                        .into_iter()
                        .map(|v| Value::Real(v.into()))
                        .collect(),
                ),
                _ => value.clone(),
            };
            (key, value)
        })))
    }

    fn candidate(&self, player: &Player) -> Option<PartyCandidate> {
        let (caller, peer) = self.0.as_ref()?;
        [caller, peer].into_iter().find_map(|(id, entity, _, candidate)| {
            (*id == player.session.char_id && *entity == player.session.entity)
                .then_some(*candidate)
                .flatten()
        })
    }

    fn pair(&self, state: &State, from: &Player, to: &Player) -> [Value; 2] {
        [from, to].map(|p| self.get(p, state.flags(p.session.char_id)))
    }
}

impl State {
    pub(super) fn invite(
        &mut self,
        service: &Parties,
        from: CharId,
        name: &str,
        views: &RuleViews,
        now: Instant,
        at_once: bool,
    ) {
        let Some(inviter) = self.players.get_mut(&from) else {
            return;
        };
        if !inviter
            .invites
            .allows(fold_name(name), service.settings.invite_interval, now)
        {
            return;
        }
        let result = self.check_invite(service, from, name, views);
        let to = match result {
            Ok(to) => to,
            Err(code) => {
                self.refuse(from, name, code);
                return;
            }
        };
        if at_once {
            // ROM-015: within a team in a room the invitation is accepted at once; no question is shown.
            let party = self.membership.get(&from).copied();
            if let Err(code) = self.accept(service, (from, to), party, views, now) {
                self.refuse(from, name, code);
            }
            return;
        }
        let Some(inviter) = self.players.get(&from) else {
            return;
        };
        let expires = service.settings.invite_timeout;
        let invitation = PartyInvited {
            from: from.0,
            name: inviter.session.name(),
            level: inviter.session.state.borrow().level,
            class: inviter.session.party_vitals().class,
            expires: expires.as_secs_f64().ceil() as u16,
        };
        self.invites.insert(
            to,
            Invite {
                from,
                party: self.membership.get(&from).copied(),
                until: now + expires,
            },
        );
        self.send(to, ServerMessage::PartyInvited(invitation));
    }

    fn check_invite(
        &mut self,
        service: &Parties,
        from: CharId,
        name: &str,
        views: &RuleViews,
    ) -> Result<CharId, PartyCode> {
        let inviter = self.players.get(&from).ok_or(PartyCode::NotFound)?;
        if fold_name(name) == fold_name(&inviter.session.name()) {
            return Err(PartyCode::Self_);
        }
        if !self.can_invite(from, &service.settings) {
            self.invites.retain(|_, invite| invite.from != from);
            return Err(PartyCode::NotLeader);
        }
        self.has_room(from, &service.settings)?;
        let to = self.find(name).ok_or(PartyCode::NotFound)?;
        // GM-002 (Q-1765): an invisible GM the inviter cannot see is answered as a name not found.
        let invitee = self
            .players
            .get(&to)
            .filter(|invitee| addressable(invitee.session.invisible(), inviter.session.gm_level()))
            .ok_or(PartyCode::NotFound)?;
        self.check_busy(inviter, invitee, views)?;
        if self.invites.contains_key(&to) {
            return Err(PartyCode::Pending);
        }
        if invitee.blocks(inviter, service.settings.blocks_max) {
            return Err(PartyCode::Declined);
        }
        self.check_rules(service, inviter, invitee, views, true)?;
        Ok(to)
    }

    /// NQS-061 step 5's `busy` (Q-1441): the invitee is in a party, either of the two is dead, or
    /// the invitee has a trade open, a stall or a browse session.
    fn check_busy(&self, inviter: &Player, invitee: &Player, views: &RuleViews) -> Result<(), PartyCode> {
        let candidate = |player: &Player| views.candidate(player);
        let dead = |player: &Player| {
            player.session.state.borrow().hp == 0 || candidate(player).is_some_and(|c| !c.alive)
        };
        if self.membership.contains_key(&invitee.session.char_id)
            || dead(inviter)
            || dead(invitee)
            || candidate(invitee).is_some_and(|c| c.busy)
        {
            return Err(PartyCode::Busy);
        }
        Ok(())
    }

    fn can_invite(&self, id: CharId, settings: &Settings) -> bool {
        self.party(id)
            .is_none_or(|party| party.leader == id || settings.members_invite)
    }

    pub(super) fn has_room(&self, from: CharId, settings: &Settings) -> Result<(), PartyCode> {
        let party = self.party(from);
        let reserved = self
            .invites
            .values()
            .filter(|invite| {
                settings.reserve_invites
                    && party.map_or(invite.from == from && invite.party.is_none(), |p| {
                        invite.party == Some(p.id)
                    })
            })
            .count();
        let members = party.map_or(1, |party| party.members.len());
        if members + reserved >= usize::from(settings.max_size) {
            return Err(PartyCode::Full);
        }
        Ok(())
    }

    pub(super) fn check_rules(
        &self,
        service: &Parties,
        inviter: &Player,
        invitee: &Player,
        views: &RuleViews,
        check_level: bool,
    ) -> Result<(), PartyCode> {
        // NQS-061 steps 6 to 9 in their order (Q-1441): zone, nation, `party_allowed`, level.
        let settings = &service.settings;
        let from_zone = inviter.session.state.borrow().zone;
        if settings.same_zone && from_zone != invitee.session.state.borrow().zone {
            return Err(PartyCode::Zone);
        }
        if !settings.cross_nation && inviter.session.nation != invitee.session.nation {
            return Err(PartyCode::Nation);
        }
        let [a, b] = views.pair(self, inviter, invitee);
        let clan_only = self
            .party(inviter.session.char_id)
            .is_some_and(|party| party.clan_only);
        let code = service
            .rule("party_allowed", &[a.clone(), b.clone(), Value::Bool(clan_only)])
            .as_ref()
            .and_then(Value::as_str)
            .map_or(PartyCode::Ok, party_code);
        if code != PartyCode::Ok {
            return Err(code);
        }
        if check_level && !service.level_ok(&a, &b) {
            return Err(PartyCode::Level);
        }
        Ok(())
    }

    pub(super) fn answer(
        &mut self,
        service: &Parties,
        to: CharId,
        answer: PartyAnswer,
        views: &RuleViews,
        now: Instant,
    ) {
        let from = CharId(answer.from);
        if !self.invites.get(&to).is_some_and(|invite| invite.from == from) {
            return;
        }
        let Some(invite) = self.invites.remove(&to) else {
            return;
        };
        let Some(invitee) = self.players.get(&to) else {
            return;
        };
        let name = invitee.session.name();
        if !answer.accept || answer.blocked {
            let code = if answer.blocked {
                PartyCode::Blocked
            } else {
                PartyCode::Declined
            };
            self.refuse(from, &name, code);
        } else if let Err(code) = self.accept(service, (from, to), invite.party, views, now) {
            let inviter = self.players.get(&from).map(|p| p.session.name());
            self.refuse(from, &name, code);
            if let Some(inviter) = inviter {
                self.refuse(to, &inviter, code);
            }
        }
    }

    pub(super) fn accept(
        &mut self,
        service: &Parties,
        (from, to): (CharId, CharId),
        recorded_party: Option<u32>,
        views: &RuleViews,
        now: Instant,
    ) -> Result<(), PartyCode> {
        let inviter = self
            .players
            .get(&from)
            .filter(|p| p.online())
            .ok_or(PartyCode::NotFound)?;
        if self.membership.get(&from).copied() != recorded_party || !self.can_invite(from, &service.settings)
        {
            self.invites.retain(|_, invite| invite.from != from);
            return Err(PartyCode::NotLeader);
        }
        self.has_room(from, &service.settings)?;
        let invitee = self
            .players
            .get(&to)
            .filter(|p| p.online())
            .ok_or(PartyCode::NotFound)?;
        self.check_busy(inviter, invitee, views)?;
        self.check_rules(service, inviter, invitee, views, false)?;
        let formed = recorded_party.is_none();
        let id = if let Some(id) = recorded_party {
            self.parties
                .get_mut(&id)
                .ok_or(PartyCode::NotFound)?
                .members
                .push(to);
            id
        } else {
            let id = self.next_id.checked_add(1).ok_or(PartyCode::Other)?;
            self.next_id = id;
            let clan_only = service
                .rule("party_form_clan_only", &views.pair(self, inviter, invitee))
                .and_then(|result| result.as_bool())
                .unwrap_or(false);
            self.parties.insert(
                id,
                Party {
                    id,
                    leader: from,
                    members: vec![from, to],
                    loot: service.settings.default_loot,
                    clan_only,
                    _created: now,
                    next_vitals: now + service.settings.vitals_interval,
                    next_positions: now + service.settings.positions_interval,
                    loot_turn: Arc::default(),
                },
            );
            self.membership.insert(from, id);
            for invite in self.invites.values_mut().filter(|invite| invite.from == from) {
                invite.party = Some(id);
            }
            id
        };
        self.membership.insert(to, id);
        self.establish_member_updates(to);
        if formed {
            self.establish_member_updates(from);
        }
        self.membership_version = self.membership_version.wrapping_add(1);
        self.cancel_pending(to);
        let Some(party) = self.parties.get(&id) else {
            return Ok(());
        };
        let leader = party.leader;
        let full = party.members.len() == usize::from(service.settings.max_size);
        self.copy(party, to, service.settings.max_size);
        if formed {
            self.copy(party, from, service.settings.max_size);
        } else {
            for &receiver in party.members.iter().filter(|&&receiver| receiver != to) {
                self.send_member(to, receiver, leader);
                self.send_layers_to(to, receiver);
            }
        }
        self.remove_entry(to, None);
        if formed || full {
            self.remove_entry(leader, None);
        }
        Ok(())
    }

    pub(super) fn refuse(&self, id: CharId, name: &str, code: PartyCode) {
        self.send(
            id,
            ServerMessage::PartyRefused(PartyRefused {
                name: name.into(),
                code,
                detail: None,
            }),
        );
    }

    pub(super) fn expire_invites(&mut self, now: Instant) {
        let expired: Vec<_> = self
            .invites
            .iter()
            .filter_map(|(&to, invite)| (invite.until <= now).then_some(to))
            .collect();
        for to in expired {
            if let Some(invite) = self.invites.remove(&to)
                && let Some(player) = self.players.get(&to)
            {
                self.refuse(invite.from, &player.session.name(), PartyCode::Timeout);
            }
        }
    }
}

impl Parties {
    fn rule(&self, name: &str, args: &[Value]) -> Option<Value> {
        match self.rules.call_registered(name, args) {
            Ok(value) => value,
            Err(error) => {
                tracing::warn!(rule = name, %error, "party rule failed");
                None
            }
        }
    }

    fn level_ok(&self, inviter: &Value, invitee: &Value) -> bool {
        let args = [inviter.clone(), invitee.clone(), Value::enum_name("server")];
        if let Some(allowed) = self
            .rules
            .call_override("party_level_ok", &args)
            .and_then(|v| v.as_bool())
        {
            return allowed;
        }
        let level = |entity: &Value| entity.field("level").and_then(|v| v.as_int()).unwrap_or(1);
        let (low, high) = self
            .rules
            .call_override("party_level_band", &[Value::Int(level(invitee))])
            .as_ref()
            .map_or((1, i64::from(self.max_level)), |band| {
                let limit = |name| band.field(name).and_then(|v| v.as_int());
                (
                    limit("low").unwrap_or(1),
                    limit("high").unwrap_or(i64::from(self.max_level)),
                )
            });
        (low..=high).contains(&level(inviter))
    }
}

fn party_code(name: &str) -> PartyCode {
    use PartyCode::*;
    match name {
        "ok" => Ok,
        "declined" => Declined,
        "blocked" => Blocked,
        "timeout" => Timeout,
        "self" => Self_,
        "not_found" => NotFound,
        "busy" => Busy,
        "pending" => Pending,
        "full" => Full,
        "level" => Level,
        "nation" => Nation,
        "zone" => Zone,
        "region" => Region,
        "not_leader" => NotLeader,
        "not_member" => NotMember,
        "not_allowed" => NotAllowed,
        "clan" => Clan,
        "clan_zone" => ClanZone,
        _ => Other,
    }
}
