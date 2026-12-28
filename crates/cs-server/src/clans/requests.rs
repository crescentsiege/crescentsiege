use cs_proto::{ClanInvited, ClanMembers, ClanTransferCandidates, ClientMessage, EntityId};
use cs_script::Value;
use cs_storage::{ItemLogEntry, ItemLogKind, ItemParty, ZoneId};

use super::{
    api::ClanService,
    settings::{ChiefLeave, clean, wire_note},
    *,
};

#[derive(Debug)]
pub(crate) enum Request {
    Create(String),
    Invite(EntityId),
    Answer(cs_proto::ClanInviteAnswer),
    Leave,
    Remove(String),
    Duty(cs_proto::ClanSetDuty),
    Disband,
    Notice(String),
    /// CSS-050A: the sender's own note.
    Note(String),
    Members,
    Candidates,
    Transfer(String),
    AllianceInvite(EntityId),
    AllianceAnswer(cs_proto::AllianceAnswer),
    AllianceLeave,
    AllianceRemove(u32),
    AllianceList,
    /// CSS-072A: the alliance's notice.
    AllianceNotice(String),
    WarDeclare(cs_proto::ClanWarDeclare),
    WarAnswer(cs_proto::ClanWarAnswer),
    WarWithdraw,
    WarSurrender,
    Ranking(cs_proto::RankingRequest),
    Points,
    Donations,
    Donate(u64),
    Method(ClanMethod),
    SymbolCheck,
    SymbolUpload(cs_proto::SymbolUpload),
    Symbols(Vec<u32>),
}

impl Request {
    pub(crate) fn from_client(message: &ClientMessage) -> Option<Self> {
        use ClientMessage as C;
        Some(match message {
            C::ClanCreate(q) => Self::Create(q.name.clone()),
            C::ClanInvite(q) => Self::Invite(q.target),
            C::ClanInviteAnswer(q) => Self::Answer(q.clone()),
            C::ClanLeave(_) => Self::Leave,
            C::ClanRemove(q) => Self::Remove(q.name.clone()),
            C::ClanSetDuty(q) => Self::Duty(q.clone()),
            C::ClanDisband(_) => Self::Disband,
            C::ClanNoticeSet(q) => Self::Notice(q.text.clone()),
            C::ClanMemberNoteSet(q) => Self::Note(q.text.clone()),
            C::ClanMembersRequest(_) => Self::Members,
            C::ClanTransferCandidatesRequest(_) => Self::Candidates,
            C::ClanTransfer(q) => Self::Transfer(q.name.clone()),
            C::AllianceInvite(q) => Self::AllianceInvite(q.target),
            C::AllianceAnswer(q) => Self::AllianceAnswer(q.clone()),
            C::AllianceLeave(_) => Self::AllianceLeave,
            C::AllianceRemove(q) => Self::AllianceRemove(q.clan),
            C::AllianceListRequest(_) => Self::AllianceList,
            C::AllianceNoticeSet(q) => Self::AllianceNotice(q.text.clone()),
            C::ClanWarDeclare(q) => Self::WarDeclare(q.clone()),
            C::ClanWarAnswer(q) => Self::WarAnswer(q.clone()),
            C::ClanWarWithdraw(_) => Self::WarWithdraw,
            C::ClanWarSurrender(_) => Self::WarSurrender,
            C::RankingRequest(q) => Self::Ranking(q.clone()),
            C::ClanPointsRequest(_) => Self::Points,
            C::ClanDonationsRequest(_) => Self::Donations,
            C::ClanDonate(q) => Self::Donate(q.amount),
            C::ClanMethodSet(q) => Self::Method(q.method),
            C::SymbolCheck(_) => Self::SymbolCheck,
            C::SymbolUpload(q) => Self::SymbolUpload(q.clone()),
            C::SymbolRequest(q) => Self::Symbols(q.clans.clone()),
            _ => return None,
        })
    }

    fn action(&self) -> Option<SocialAction> {
        use SocialAction as A;
        Some(match self {
            Self::Create(_) => A::ClanCreate,
            Self::Invite(_) => A::ClanInvite,
            Self::Answer(q) if q.accept => A::ClanJoin,
            Self::Leave => A::ClanLeave,
            Self::Remove(_) => A::ClanRemove,
            Self::Duty(_) => A::ClanDuty,
            Self::Disband => A::ClanDisband,
            // CSS-050A has no action of its own: a refused note is answered as a notice is
            // (CSS-050, CSS-143).
            Self::Notice(_) | Self::Note(_) => A::ClanNotice,
            Self::Transfer(_) | Self::Candidates => A::ClanTransfer,
            Self::SymbolUpload(_) => A::SymbolUpload,
            Self::Donate(_) => A::ClanDonate,
            Self::Method(_) => A::ClanMethod,
            Self::Ranking(_) => A::Ranking,
            Self::Points | Self::Donations => return None,
            Self::AllianceInvite(_) => A::AllianceInvite,
            Self::AllianceAnswer(q) if q.accept => A::AllianceJoin,
            Self::AllianceRemove(_) => A::AllianceRemove,
            Self::AllianceLeave => A::AllianceLeave,
            Self::AllianceNotice(_) => A::AllianceNotice,
            Self::AllianceAnswer(_) | Self::AllianceList => return None,
            Self::WarDeclare(q) => conflicts::action(q.kind == cs_proto::ClanWarKind::Battle),
            Self::WarAnswer(_) | Self::WarWithdraw | Self::WarSurrender => A::ClanWar,
            Self::Answer(_) | Self::Members | Self::SymbolCheck | Self::Symbols(_) => return None,
        })
    }
}

pub(crate) struct Actor<'a> {
    pub(crate) session: &'a ZoneSession,
    pub(crate) zone: ZoneId,
    pub(crate) class: u16,
    pub(crate) level: u16,
    pub(crate) money: u64,
    pub(crate) state: &'a cs_storage::CharacterState,
    pub(crate) revision: u64,
    /// The area of the actor's familiar places, left out of [`Actor::pending`].
    pub(crate) familiar_area: Option<u8>,
    pub(crate) item_busy: bool,
    pub(crate) npc: bool,
    pub(crate) nearby: &'a BTreeSet<EntityId>,
    pub(crate) viewers: &'a BTreeSet<EntityId>,
    pub(crate) rule_view: Value,
}

impl Actor<'_> {
    /// engine#216: the actor's state in memory as a character save writes it, carried by a paid
    /// write so that money, items or a counter edited since the last save are what it charges.
    pub(super) fn pending(&self) -> Option<Box<cs_storage::CharacterState>> {
        Some(Box::new(crate::zone::persistent_state(
            self.state,
            self.class,
            self.familiar_area,
        )))
    }

    /// GM-002 (Q-1765): whether a clan request of this actor may name `peer`; an invisible GM the
    /// actor cannot see is answered as a character that is not there.
    pub(super) fn addresses(&self, peer: &ZoneSession) -> bool {
        crate::zone::entity::addressable(peer.invisible(), self.session.gm_level())
    }
}

#[derive(Debug)]
pub(crate) struct Planned {
    pub(super) request: store::Request,
    actor: Option<CharId>,
    clan: u32,
    other_clans: Vec<u32>,
    name: Option<String>,
    characters: Vec<CharId>,
    pub(super) cost: u64,
    effect: ChangeReply,
}

#[derive(Debug)]
pub(crate) enum ChangeReply {
    Administrative(super::admin::Effect),
    DepartureDisband,
    Created,
    Joined(Invite),
    Left {
        member: Member,
        chief: Option<Member>,
        removed: bool,
    },
    Duty(Member),
    Chief {
        old: Member,
        new: Member,
    },
    Disband,
    Notice,
    /// CSS-050A: the actor's note changed; it is answered with the new member list only.
    Note,
    /// CSS-072A: the alliance's notice changed; it is answered with the new alliance list only.
    AllianceNotice,
    Cloak,
    CloakPurchase(i64),
    /// NQS-022 `clan_tier` (Q-2213): a tier set by an event, maybe with its alliance left and
    /// its cloak cleared.
    Tier,
    Points {
        wire_amount: i64,
        reason: String,
    },
    Donation,
    PlayerPoints {
        counter: u64,
        donated: Option<u64>,
    },
    Symbol,
    Alliance {
        action: SocialAction,
        invite: Option<alliances::Invitation>,
        /// MSG-053 (Q-2485): the stored name of the clan the request named, for its `ok` result.
        name: Option<String>,
    },
    Conflict {
        battle: bool,
        scores: api::ConflictScores,
        reservation: Option<crate::war::battles::Reservation>,
    },
}

impl Planned {
    pub(crate) fn change(&self) -> Option<&store::Change> {
        match &self.request {
            store::Request::Change { change, .. }
            | store::Request::DeleteCharacter { change, .. }
            | store::Request::Donate { change, .. }
            | store::Request::Refund { change, .. }
            | store::Request::Symbol { change, .. } => Some(change),
            _ => None,
        }
    }

    pub(crate) fn payment(&self) -> u64 {
        self.cost
    }

    pub(super) fn update(actor: Option<CharId>, change: store::Change, effect: ChangeReply) -> Self {
        let clan = change.clan.id;
        let mut other_clans = Vec::new();
        if let Some(end) = &change.conflict_end {
            other_clans.extend(end.clans.into_iter().filter(|&peer| peer != clan));
        }
        let characters = actor
            .into_iter()
            .chain(change.upsert.iter().map(|member| member.character))
            .chain(change.remove.iter().copied())
            .collect();
        Self {
            request: store::Request::Change { actor, change },
            actor,
            clan,
            other_clans,
            name: None,
            characters,
            cost: 0,
            effect,
        }
    }

    pub(super) fn conflict(
        request: store::Request,
        clans: [u32; 2],
        actor: Option<CharId>,
        battle: bool,
        scores: api::ConflictScores,
        reservation: Option<crate::war::battles::Reservation>,
    ) -> Self {
        let [clan, other] = clans;
        Self {
            request,
            clan,
            actor,
            other_clans: vec![other],
            name: None,
            cost: 0,
            characters: actor.into_iter().collect(),
            effect: ChangeReply::Conflict {
                battle,
                scores,
                reservation,
            },
        }
    }

    pub(super) fn allows_refund(&self, settings: &Settings) -> bool {
        match &self.effect {
            ChangeReply::Left { .. } => true,
            ChangeReply::Disband => settings.refund_on_disband,
            _ => false,
        }
    }

    pub(super) fn set_refunds(&mut self, counters: Vec<store::CounterWrite>, change: store::Change) {
        if let store::Request::Change { actor, .. } = self.request {
            self.request = store::Request::Refund {
                actor,
                counters,
                change,
            };
        }
    }

    fn refuse(&self, state: &State, code: SocialCode) -> SocialCode {
        if let ChangeReply::Joined(invite) = &self.effect {
            invite_finished(state, invite, code);
        }
        if let ChangeReply::Alliance {
            invite: Some(invite), ..
        } = &self.effect
        {
            state.alliance_invite_result(invite, code);
            if let Some(actor) = self.actor {
                state.send(actor, result(SocialAction::AllianceJoin, code, None, None));
            }
        }
        code
    }

    fn action(&self) -> Option<SocialAction> {
        use SocialAction as A;
        Some(match &self.effect {
            ChangeReply::Administrative(_) => return None,
            ChangeReply::Created => A::ClanCreate,
            ChangeReply::Joined(_) => A::ClanJoin,
            ChangeReply::Left { removed: true, .. } => A::ClanRemove,
            ChangeReply::Left { .. } => A::ClanLeave,
            ChangeReply::Duty(_) => A::ClanDuty,
            ChangeReply::Chief { .. } => A::ClanTransfer,
            ChangeReply::Disband => A::ClanDisband,
            ChangeReply::Notice | ChangeReply::Note => A::ClanNotice,
            ChangeReply::Symbol => A::SymbolUpload,
            ChangeReply::PlayerPoints { donated, .. } => {
                if donated.is_some() {
                    A::ClanDonate
                } else {
                    A::ClanMethod
                }
            }
            ChangeReply::Alliance { action, .. } => *action,
            ChangeReply::AllianceNotice => A::AllianceNotice,
            ChangeReply::Conflict { battle, .. } => conflicts::action(*battle),
            _ => return None,
        })
    }
}

impl Write {
    pub(crate) fn payment(&self) -> u64 {
        self.plan.payment()
    }
    pub(crate) fn counter(&self) -> Option<&store::CounterWrite> {
        if let store::Request::Donate { counter, .. } = &self.plan.request {
            Some(counter)
        } else {
            None
        }
    }

    pub(crate) fn payer(&self) -> Option<CharId> {
        self.plan.actor.filter(|_| self.plan.cost != 0)
    }
}

impl ClanService {
    /// Plans the departure of a member who leaves without a request: a deleted (CHA-004) or a
    /// sealed (IXS-045) character (CSS-157). It leaves as CSS-032; a chief follows
    /// `clans.chief_leave` with `refuse` treated as `transfer`, and with no other member the clan
    /// is disbanded. `None` when the character is in no clan.
    fn departure(&self, state: &State, id: CharId, utc: i64) -> Option<Planned> {
        let group = state.group(id)?;
        let member = group.members.get(&id)?.clone();
        let s = &self.0.settings;
        if group.record.chief == id && (s.chief_leave == ChiefLeave::Disband || group.members.len() == 1) {
            let mut plan = self.disband(state, group, id, utc);
            plan.effect = ChangeReply::DepartureDisband;
            return Some(plan);
        }
        let mut change = group.change();
        let chief = (group.record.chief == id)
            .then(|| group.candidates(s, false).into_iter().next())
            .flatten()
            .map(|member| {
                let mut member = member.clone();
                member.duty = s.chief;
                member
            });
        if let Some(new) = &chief {
            change.clan.chief = new.character;
            change.upsert.push(new.clone());
            add_pending(&mut change, new.character, store::PendingKind::Chief, utc);
        }
        change.remove.push(id);
        self.regrade(
            &mut change.clan,
            group.member_count().saturating_sub(1),
            &self.0.rules,
            true,
        );
        Some(Planned::update(
            None,
            change,
            ChangeReply::Left {
                member,
                chief,
                removed: false,
            },
        ))
    }

    /// Plans and reserves the clan departure of a character about to be sealed (CSS-157,
    /// IXS-045). The returned handle carries the change for the seal's storage transaction and
    /// publishes it, or releases the reservation, when the seal finishes.
    pub(crate) fn seal_departure(&self, id: CharId) -> Result<Option<api::SealDeparture>, SocialCode> {
        let mut state = self.0.lock();
        let utc = crate::login::now();
        let Some(mut plan) = self.departure(&state, id, utc) else {
            return Ok(None);
        };
        if let store::Request::Change { change, .. } = &mut plan.request
            && change.disband.is_none()
        {
            // The sealed member learns of the departure when it is next released and enters
            // (CSS-045), as an offline member removed from its clan does.
            add_pending(change, id, store::PendingKind::Removed, utc);
        }
        // The departure is logged with the sealed character as its actor (CSS-162).
        plan.actor = Some(id);
        self.reserve(&mut state, &mut plan)?;
        Ok(Some(api::SealDeparture::new(self.clone(), plan)))
    }

    pub(crate) async fn delete_member(
        &self,
        id: CharId,
    ) -> Option<Result<cs_storage::DeleteCharacterOutcome, api::ClanError>> {
        let write = {
            let mut state = self.0.lock();
            let mut plan = self.departure(&state, id, crate::login::now())?;
            if let store::Request::Change { mut change, .. } = plan.request {
                change.pending.retain(|entry| entry.character != id);
                plan.request = store::Request::DeleteCharacter {
                    character: id,
                    change,
                };
            }
            self.begin(&mut state, plan).map_err(api::ClanError::Refused)
        };
        Some(match write {
            Ok(write) => self.finish_delete(write).await,
            Err(error) => Err(error),
        })
    }

    pub(crate) fn request(
        &self,
        actor: Actor<'_>,
        request: Request,
        now: Instant,
        simulation: &Arc<crate::zone::Simulation>,
    ) -> Option<Write> {
        self.tick(now);
        let mut state = self.0.lock();
        let id = actor.session.char_id;
        let action = match &request {
            Request::WarAnswer(q) => state
                .challenges
                .get(&q.challenge)
                .filter(|war| war.to == id)
                .map(|war| conflicts::action(war.conflict.battle)),
            Request::WarWithdraw => Some(conflicts::action(
                state.challenge(id).is_some_and(|war| war.conflict.battle),
            )),
            Request::WarSurrender => Some(conflicts::action(
                state
                    .group(id)
                    .and_then(|group| state.conflict(group.record.id))
                    .is_some_and(|war| war.battle),
            )),
            _ => request.action(),
        };
        let reply = |code| {
            if let Some(action) = action {
                actor.session.send_clan(result(action, code, None, None));
            }
        };
        let answer = matches!(request, Request::Answer(_) | Request::AllianceAnswer(_));
        if state.busy_characters.contains(&id)
            && !answer
            && !matches!(
                request,
                Request::Members
                    | Request::SymbolCheck
                    | Request::Symbols(_)
                    | Request::AllianceList
                    | Request::Points
                    | Request::Donations
            )
        {
            reply(SocialCode::Busy);
            return None;
        }
        let plan = self.plan(&mut state, &actor, request, now);
        match plan {
            Ok(Some(mut plan)) if self.refunds(&plan) => {
                if let Err(code) = self.reserve(&mut state, &mut plan) {
                    reply(code);
                } else {
                    let service = self.clone();
                    let simulation = simulation.clone();
                    tokio::spawn(async move { service.finish_refunds(simulation, plan).await });
                }
                None
            }
            Ok(Some(plan)) => match self.begin(&mut state, plan) {
                Ok(write) => Some(write),
                Err(error) => {
                    if !answer {
                        reply(error);
                    }
                    None
                }
            },
            Ok(None) => None,
            Err(code) => {
                reply(code);
                None
            }
        }
    }

    fn plan(
        &self,
        state: &mut State,
        actor: &Actor<'_>,
        request: Request,
        now: Instant,
    ) -> Result<Option<Planned>, SocialCode> {
        let settings = &self.0.settings;
        let id = actor.session.char_id;
        let utc = crate::login::now();
        match request {
            Request::Create(raw) => self.create(state, actor, &raw, utc).map(Some),
            Request::Members => {
                if actor.session.allow_clan_list(now, settings.list_interval) {
                    state.send(id, ServerMessage::ClanMembers(member_list(state, settings, id)));
                }
                Ok(None)
            }
            Request::Invite(target) => self.invite(state, actor, target, now).map(|()| None),
            Request::Answer(answer) => Ok(self.answer(state, actor, answer, utc, now)),
            Request::AllianceInvite(target) => self.invite_alliance(state, actor, target, now).map(|()| None),
            Request::AllianceAnswer(q) => Ok(self.answer_alliance(state, actor, q, now)),
            Request::AllianceLeave => self.leave_alliance(state, id, None).map(Some),
            Request::AllianceRemove(clan) => self.leave_alliance(state, id, Some(clan)).map(Some),
            Request::AllianceList => {
                state.alliance_list(settings, id, now);
                Ok(None)
            }
            Request::AllianceNotice(text) => self.alliance_notice(state, id, &text).map(Some),
            Request::WarDeclare(q) => self.declare(state, actor, q, now, utc).map(|()| None),
            Request::WarAnswer(q) => self.answer_war(state, id, q, now, utc),
            Request::WarWithdraw => self.withdraw_war(state, id).map(|()| None),
            Request::WarSurrender => self.surrender(state, id, utc).map(Some),
            Request::Ranking(q) => self.ranking_request(state, id, q, now).map(|()| None),
            Request::Points => {
                self.points_request(state, actor, now);
                Ok(None)
            }
            Request::Donations => {
                self.donations_request(state, id, now);
                Ok(None)
            }
            Request::Donate(amount) => self.player_donate(state, actor, amount, now).map(Some),
            Request::Method(method) => self.set_method(state, actor, method, now).map(Some),
            Request::SymbolCheck => {
                self.symbol_check(state, id, utc);
                Ok(None)
            }
            Request::SymbolUpload(upload) => self.symbol_upload(state, actor, upload, utc).map(Some),
            Request::Symbols(clans) => {
                state.queue_symbols(id, clans, now, settings.symbol.send_rate);
                Ok(None)
            }
            request => self.existing(state, actor, request, utc),
        }
    }

    fn create(&self, state: &State, actor: &Actor<'_>, raw: &str, utc: i64) -> Result<Planned, SocialCode> {
        let s = &self.0.settings;
        let id = actor.session.char_id;
        let name = s.clan_name(raw)?;
        if state.membership.contains_key(&id) {
            return Err(SocialCode::AlreadyInClan);
        }
        if !s.create_zone(actor.zone) || s.create_npc && !actor.npc {
            return Err(SocialCode::WrongPlace);
        }
        if let Some(output) = self
            .0
            .rules
            .call_override("clan_create_allowed", std::slice::from_ref(&actor.rule_view))
        {
            let code = output.field("code").unwrap_or(output);
            let refusal = social_code(code.as_str().unwrap_or("other"));
            if refusal == SocialCode::Other {
                tracing::warn!(character = %id, "clan_create_allowed returned other");
            }
            if refusal != SocialCode::Ok {
                return Err(refusal);
            }
        }
        if actor.level < s.create_level {
            return Err(SocialCode::LevelTooLow);
        }
        if actor.money < s.create_cost {
            return Err(SocialCode::NotEnoughMoney);
        }
        let key = fold_name(&name);
        if state.names.contains_key(&key) || state.holds.get(&key).is_some_and(|&held| held > utc) {
            return Err(SocialCode::NameTaken);
        }
        if state.creating.contains(&key) || (s.create_cost > 0 && actor.item_busy) {
            return Err(SocialCode::Busy);
        }
        if state.names.len().saturating_add(state.creating.len()) >= 1_000_000 {
            return Err(SocialCode::Limit);
        }
        let mut clan = Clan::new(actor.session.nation, name, id, s.create_tier, s.grade(0), utc);
        self.regrade(&mut clan, 1, &self.0.rules, false);
        let chief = actor.member(0, s.chief, utc);
        let payment = (s.create_cost != 0).then(|| store::Payment {
            revision: actor.revision,
            pending: actor.pending(),
            log: ItemLogEntry {
                time: utc,
                kind: ItemLogKind::Clan,
                item: None,
                related_serial: None,
                from: Some(ItemParty::Character {
                    id,
                    name: actor.session.name(),
                }),
                to: None,
                zone: actor.zone,
                money: s.create_cost,
            },
        });
        Ok(Planned {
            request: store::Request::Create {
                world: self.0.world,
                clan,
                chief,
                payment,
            },
            actor: Some(id),
            clan: 0,
            other_clans: Vec::new(),
            name: Some(key),
            characters: vec![id],
            cost: s.create_cost,
            effect: ChangeReply::Created,
        })
    }

    fn invite(
        &self,
        state: &mut State,
        actor: &Actor<'_>,
        target: EntityId,
        now: Instant,
    ) -> Result<(), SocialCode> {
        let from = actor.session.char_id;
        let group = state.group(from).ok_or(SocialCode::NotInClan)?;
        let clan = group.record.id;
        let clan_name = group.record.name.clone();
        if !group
            .members
            .get(&from)
            .is_some_and(|member| self.0.settings.permits(member.duty, "invite"))
        {
            return Err(SocialCode::NoPermission);
        }
        let to = state
            .online
            .values()
            .find(|peer| {
                peer.entity == target
                    && (actor.nearby.contains(&target) || target == actor.session.entity)
                    && actor.addresses(peer)
            })
            .ok_or(SocialCode::NotFound)?
            .char_id;
        self.check_invite(state, clan, from, to, actor.zone)?;
        let peer = state.online.get(&to).ok_or(SocialCode::NotFound)?;
        let expires = now + self.0.settings.invite_timeout;
        loop {
            state.next_invite = state.next_invite.wrapping_add(1).max(1);
            if !state.invites.contains_key(&state.next_invite) {
                break;
            }
        }
        let id = state.next_invite;
        let invitation = ClanInvited {
            invite: id,
            clan: clan_name,
            inviter: actor.session.name(),
        };
        let name = peer.name();
        state.invites.insert(
            id,
            Invite {
                clan,
                inviter: from,
                target: to,
                name,
                expires,
            },
        );
        state.reservations.insert(to, id);
        state.invite_deadlines.insert((expires, id));
        *state.invite_counts.entry(clan).or_default() += 1;
        state.send(to, ServerMessage::ClanInvited(invitation));
        Ok(())
    }

    fn check_invite(
        &self,
        state: &State,
        clan: u32,
        from: CharId,
        to: CharId,
        zone: ZoneId,
    ) -> Result<(), SocialCode> {
        let s = &self.0.settings;
        let group = state.clans.get(&clan).ok_or(SocialCode::NoPermission)?;
        let source = group.members.get(&from).ok_or(SocialCode::NoPermission)?;
        if !s.permits(source.duty, "invite") {
            return Err(SocialCode::NoPermission);
        }
        let target = state.online.get(&to).ok_or(SocialCode::NotFound)?;
        if target.state.borrow().hp == 0 {
            return Err(SocialCode::Dead);
        }
        if group.record.nation != target.nation {
            return Err(SocialCode::OtherNation);
        }
        if to == from {
            return Err(SocialCode::SelfTarget);
        }
        if state.membership.contains_key(&to) {
            return Err(SocialCode::AlreadyInClan);
        }
        if let Some(inviter) = state.online.get(&from)
            && target.declines(from, inviter.gm_level(), s.blocks_max)
        {
            return Err(SocialCode::Declined);
        }
        if state.reservations.contains_key(&to)
            || state.busy_characters.contains(&to)
            || state.busy_clans.contains(&clan)
        {
            return Err(SocialCode::Busy);
        }
        let reserved = state.invite_counts.get(&clan).copied().unwrap_or_default();
        let full = group.members.len() + reserved >= usize::from(s.member_max(group.record.tier));
        let duty_full = s.duty(s.join).is_some_and(|duty| {
            duty.max != 0 && group.duty_count(s.join, to) + reserved >= usize::from(duty.max)
        });
        if full || duty_full {
            return Err(SocialCode::ClanFull);
        }
        if !s.action_zone(zone) {
            return Err(SocialCode::WrongZone);
        }
        Ok(())
    }

    fn answer(
        &self,
        state: &mut State,
        actor: &Actor<'_>,
        answer: cs_proto::ClanInviteAnswer,
        utc: i64,
        now: Instant,
    ) -> Option<Planned> {
        let id = actor.session.char_id;
        if !state
            .invites
            .get(&answer.invite)
            .is_some_and(|invite| invite.target == id && invite.expires > now)
        {
            return None;
        }
        let invite = state.take_invite(answer.invite)?;
        if !answer.accept {
            state.send(
                invite.inviter,
                result(
                    SocialAction::ClanInvite,
                    SocialCode::Declined,
                    Some(&invite.name),
                    None,
                ),
            );
            return None;
        }
        let checks = (|| {
            let peer = state
                .online
                .get(&invite.inviter)
                .ok_or(SocialCode::NoPermission)?;
            if !state
                .member(invite.inviter)
                .is_some_and(|m| m.clan == invite.clan && self.0.settings.permits(m.duty, "invite"))
            {
                return Err(SocialCode::NoPermission);
            }
            let zone = peer.resident_zone().ok_or(SocialCode::NotFound)?;
            if zone != actor.zone || !actor.viewers.contains(&peer.entity) {
                return Err(SocialCode::NotFound);
            }
            self.check_invite(state, invite.clan, invite.inviter, id, zone)
        })();
        if let Err(code) = checks {
            invite_finished(state, &invite, code);
            return None;
        }
        let group = state.clans.get(&invite.clan)?;
        let mut change = group.change();
        change
            .upsert
            .push(actor.member(invite.clan, self.0.settings.join, utc));
        self.regrade(
            &mut change.clan,
            group.member_count().saturating_add(1),
            &self.0.rules,
            true,
        );
        Some(Planned::update(Some(id), change, ChangeReply::Joined(invite)))
    }

    fn existing(
        &self,
        state: &State,
        actor: &Actor<'_>,
        request: Request,
        utc: i64,
    ) -> Result<Option<Planned>, SocialCode> {
        let s = &self.0.settings;
        let id = actor.session.char_id;
        let group = state.group(id).ok_or(SocialCode::NotInClan)?;
        let source = group.members.get(&id).ok_or(SocialCode::NotInClan)?;
        let chief = group.record.chief == id;
        let permit = |permission| {
            s.permits(source.duty, permission)
                .then_some(())
                .ok_or(SocialCode::NoPermission)
        };
        let place = || {
            s.action_zone(actor.zone)
                .then_some(())
                .ok_or(SocialCode::WrongZone)
        };
        let mut change = group.change();
        let effect = match request {
            Request::Candidates => {
                if !chief {
                    return Err(SocialCode::NoPermission);
                }
                state.send(
                    id,
                    ServerMessage::ClanTransferCandidates(ClanTransferCandidates {
                        names: group
                            .candidates(s, true)
                            .into_iter()
                            .map(|member| member.name.clone())
                            .collect(),
                    }),
                );
                return Ok(None);
            }
            _ if state.busy_clans.contains(&group.record.id) => return Err(SocialCode::Busy),
            Request::Leave => {
                place()?;
                if chief && s.chief_leave == ChiefLeave::Refuse {
                    return Err(SocialCode::NoPermission);
                }
                if chief && (s.chief_leave == ChiefLeave::Disband || group.members.len() == 1) {
                    if state.conflict(group.record.id).is_some() {
                        return Err(SocialCode::InProgress);
                    }
                    return Ok(Some(self.disband(state, group, id, utc)));
                }
                let successor = if chief {
                    group.candidates(s, false).into_iter().next().map(|member| {
                        let mut member = member.clone();
                        member.duty = s.chief;
                        member
                    })
                } else {
                    None
                };
                if let Some(next) = &successor {
                    change.clan.chief = next.character;
                    change.upsert.push(next.clone());
                    add_pending(&mut change, next.character, store::PendingKind::Chief, utc);
                }
                change.remove.push(id);
                if !self.has_refunds() {
                    self.regrade(
                        &mut change.clan,
                        group.member_count().saturating_sub(1),
                        &self.0.rules,
                        true,
                    );
                }
                ChangeReply::Left {
                    member: source.clone(),
                    chief: successor,
                    removed: false,
                }
            }
            Request::Remove(name) => {
                permit("remove")?;
                let target = group.named(&name).ok_or(SocialCode::NotMember)?;
                if target.character == id {
                    return Err(SocialCode::SelfTarget);
                }
                if target.character == group.record.chief
                    || (!chief && s.sort(source.duty) >= s.sort(target.duty))
                {
                    return Err(SocialCode::NoPermission);
                }
                place()?;
                change.remove.push(target.character);
                add_pending(&mut change, target.character, store::PendingKind::Removed, utc);
                if !self.has_refunds() {
                    self.regrade(
                        &mut change.clan,
                        group.member_count().saturating_sub(1),
                        &self.0.rules,
                        true,
                    );
                }
                ChangeReply::Left {
                    member: target.clone(),
                    chief: None,
                    removed: true,
                }
            }
            Request::Duty(q) => {
                permit("appoint")?;
                let duty = s
                    .duty(q.duty)
                    .filter(|duty| !duty.external && (duty.appointable || q.duty == s.join))
                    .ok_or(SocialCode::NoPermission)?;
                if q.duty == s.chief {
                    return Err(SocialCode::NoPermission);
                }
                let mut target = group.named(&q.name).ok_or(SocialCode::NotMember)?.clone();
                if !s.duty_offline && !state.online.contains_key(&target.character) {
                    return Err(SocialCode::Offline);
                }
                if duty.max != 0 && group.duty_count(q.duty, target.character) >= usize::from(duty.max) {
                    return Err(SocialCode::ClanFull);
                }
                if target.character == group.record.chief
                    || (!chief
                        && (s.sort(source.duty) >= s.sort(target.duty)
                            || s.sort(source.duty) >= s.sort(q.duty)))
                {
                    return Err(SocialCode::NoPermission);
                }
                target.duty = q.duty;
                change.upsert.push(target.clone());
                ChangeReply::Duty(target)
            }
            Request::Disband => {
                if !chief {
                    return Err(SocialCode::NoPermission);
                }
                place()?;
                if state.conflict(group.record.id).is_some() {
                    return Err(SocialCode::InProgress);
                }
                return Ok(Some(self.disband(state, group, id, utc)));
            }
            Request::Notice(text) => {
                permit("notice")?;
                let text = clean(&text, true);
                if text.len() > s.notice_max {
                    return Err(SocialCode::TooLong);
                }
                change.clan.notice = text;
                change.clan.notice_setter = Some(id);
                change.clan.notice_time = Some(utc);
                ChangeReply::Notice
            }
            Request::Note(text) => {
                let mut member = source.clone();
                member.note = s.note(&text)?;
                change.upsert.push(member);
                ChangeReply::Note
            }
            Request::Transfer(name) => {
                if !chief {
                    return Err(SocialCode::NoPermission);
                }
                if change
                    .clan
                    .last_transfer
                    .is_some_and(|time| ((utc - time) as f64) < s.transfer_interval)
                {
                    return Err(SocialCode::TooSoon);
                }
                let folded = fold_name(&name);
                let mut target = group
                    .candidates(s, true)
                    .into_iter()
                    .find(|member| fold_name(&member.name) == folded)
                    .ok_or(SocialCode::NotMember)?
                    .clone();
                if s.transfer_online && !state.online.contains_key(&target.character) {
                    return Err(SocialCode::Offline);
                }
                if s.duty(s.transfer_old).is_some_and(|duty| {
                    duty.max != 0
                        && group.duty_count(s.transfer_old, target.character) >= usize::from(duty.max)
                }) {
                    return Err(SocialCode::ClanFull);
                }
                let mut old = source.clone();
                old.duty = s.transfer_old;
                target.duty = s.chief;
                change.clan.chief = target.character;
                change.clan.last_transfer = Some(utc);
                change.upsert.extend([old.clone(), target.clone()]);
                add_pending(&mut change, target.character, store::PendingKind::Chief, utc);
                ChangeReply::Chief { old, new: target }
            }
            _ => return Ok(None),
        };
        Ok(Some(Planned::update(Some(id), change, effect)))
    }

    fn disband(&self, state: &State, group: &Group, actor: CharId, now: i64) -> Planned {
        let mut change = group.change();
        change.disband = Some(store::Disband {
            time: now,
            hold_until: now.saturating_add(self.0.settings.name_hold),
        });
        change.remove.extend(group.members.keys().copied());
        for peer in group.members.keys().copied() {
            add_pending(&mut change, peer, store::PendingKind::Disbanded, now);
        }
        change.alliances = state.detach_alliance(group.record.id);
        if let Some(war) = state.conflict(group.record.id) {
            change.conflict_end = Some(conflicts::loss(war, group.record.id, now, false));
        }
        Planned::update(Some(actor), change, ChangeReply::Disband)
    }

    pub(super) fn regrade(&self, clan: &mut Clan, members: u16, rules: &Rules, tier: bool) {
        let s = &self.0.settings;
        clan.grade = grade_of(s, rules, clan, members);
        if tier
            && let Some(new) = rules
                .call_override("clan_tier", &[rule_clan(clan, members, s.member_max(clan.tier))])
                .map(|output| output.field("tier").unwrap_or(output))
                .and_then(|tier| tier.as_int())
                .and_then(|tier| u8::try_from(tier).ok())
        {
            self.retier(clan, new);
        } else {
            self.stop_tier_features(clan);
        }
    }

    /// CSS-065: sets a tier that has a `clan_tiers` row (an unknown one is logged and the tier
    /// kept) and stops the features the clan's tier lacks. Returns whether the tier was known.
    pub(super) fn retier(&self, clan: &mut Clan, new: u8) -> bool {
        let known = self.0.settings.tier_exists(new);
        if known {
            clan.tier = new;
        } else {
            tracing::warn!(clan = clan.id, tier = new, "unknown clan tier");
        }
        self.stop_tier_features(clan);
        known
    }

    /// CSS-065: a points method the tier lacks falls back to `free`. An alliance the tier lacks
    /// is left when the write is reserved (`validate_reservation`).
    fn stop_tier_features(&self, clan: &mut Clan) {
        if !self.0.settings.feature(clan.tier, "points_method") {
            clan.automatic = false
        }
    }

    pub(super) fn begin(&self, state: &mut State, mut plan: Planned) -> Result<Write, SocialCode> {
        self.validate_reservation(state, &mut plan)?;
        let reply = self.0.submit(plan.request.clone()).map_err(|error| {
            tracing::warn!(%error, "could not queue clan write");
            plan.refuse(state, SocialCode::Other)
        })?;
        Self::mark_reserved(state, &plan);
        Ok(Write { reply, plan })
    }

    pub(super) fn reserve(&self, state: &mut State, plan: &mut Planned) -> Result<(), SocialCode> {
        self.validate_reservation(state, plan)?;
        Self::mark_reserved(state, plan);
        Ok(())
    }

    pub(super) fn add_refund_alliances(
        &self,
        plan: &mut Planned,
        change: &mut store::Change,
    ) -> Result<(), SocialCode> {
        let mut state = self.0.lock();
        change.alliances = state.detach_alliance(plan.clan);
        let affected = state.alliance_affected(&change.alliances);
        let peers: Vec<_> = affected
            .into_iter()
            .filter(|clan| *clan != plan.clan && !plan.other_clans.contains(clan))
            .collect();
        if peers.iter().any(|clan| state.busy_clans.contains(clan)) {
            return Err(SocialCode::Busy);
        }
        state.busy_clans.extend(peers.iter().copied());
        plan.other_clans.extend(peers);
        Ok(())
    }

    fn validate_reservation(&self, state: &mut State, plan: &mut Planned) -> Result<(), SocialCode> {
        if let store::Request::Change { change, .. } | store::Request::DeleteCharacter { change, .. } =
            &mut plan.request
            && change.clan.alliance != 0
            && !self.0.settings.feature(change.clan.tier, "alliance")
            && change.alliances.is_empty()
        {
            change.alliances = state.detach_alliance(change.clan.id);
        }
        if let Some(change) = plan.change() {
            let affected = state.alliance_affected(&change.alliances);
            plan.other_clans
                .extend(affected.into_iter().filter(|&clan| clan != plan.clan));
        }
        if state.rank_clan_write
            || state.busy_clans.contains(&plan.clan)
            || plan
                .other_clans
                .iter()
                .any(|clan| state.busy_clans.contains(clan))
            || plan
                .characters
                .iter()
                .any(|id| state.busy_characters.contains(id))
        {
            return Err(plan.refuse(state, SocialCode::Busy));
        }
        Ok(())
    }

    fn mark_reserved(state: &mut State, plan: &Planned) {
        if let Some(name) = &plan.name {
            state.creating.insert(name.clone());
        }
        if plan.clan != 0 {
            state.busy_clans.insert(plan.clan);
        }
        state.busy_clans.extend(plan.other_clans.iter().copied());
        state.busy_characters.extend(plan.characters.iter().copied());
        if let Some(change) = plan.change() {
            for pending in &change.pending {
                *state.pending_writes.entry(pending.character).or_default() += 1;
            }
        }
    }

    pub(crate) fn finish_reserved(&self, plan: Planned, committed: bool) {
        let response = committed
            .then(|| WorldResponse::Clan(store::Response::Changed(Vec::new())))
            .ok_or(SocialCode::Other);
        let (complete, _) = self.finish_outcome(plan, response);
        complete.queue_after_tag();
    }

    /// Completes a departure written by another storage transaction (a seal, CSS-157). Its
    /// pending entries were stored without being returned, so an online recipient (the new chief)
    /// is sent them from storage, as at world entry (CSS-045), and they are acknowledged once.
    pub(super) fn finish_departure(&self, plan: Planned, committed: bool) {
        let recipients: Vec<ZoneSession> = if committed && let Some(change) = plan.change() {
            let state = self.0.lock();
            let ids: BTreeSet<_> = change.pending.iter().map(|entry| entry.character).collect();
            ids.iter()
                .filter_map(|id| state.online.get(id))
                .filter(|peer| peer.resident_zone().is_some())
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        self.finish_reserved(plan, committed);
        for session in recipients {
            let service = self.clone();
            tokio::spawn(async move { service.deliver_pending(&session).await });
        }
    }

    pub(crate) fn finish(
        &self,
        plan: Planned,
        response: Result<WorldResponse, cs_storage::ReplyError>,
    ) -> (Completion, SocialCode) {
        self.finish_outcome(
            plan,
            response.map_err(|error| match error {
                cs_storage::ReplyError::Storage(cs_storage::StorageError::StaleClanNationalPoints) => {
                    SocialCode::PointsTooLow
                }
                error => {
                    tracing::warn!(%error, "clan storage write failed");
                    SocialCode::Other
                }
            }),
        )
    }

    pub(super) fn finish_outcome(
        &self,
        plan: Planned,
        response: Result<WorldResponse, SocialCode>,
    ) -> (Completion, SocialCode) {
        let mut state = self.0.lock();
        let mut messages = Completion::default();
        state.busy_clans.remove(&plan.clan);
        for clan in &plan.other_clans {
            state.busy_clans.remove(clan);
        }
        for character in &plan.characters {
            state.busy_characters.remove(character);
        }
        if let Some(name) = &plan.name {
            state.creating.remove(name);
        }
        let before = state
            .clans
            .get(&plan.clan)
            .map(|group| (group.record.tier, group.record.grade));
        let alliance_peers = match &plan.request {
            store::Request::Change { change, .. }
            | store::Request::Donate { change, .. }
            | store::Request::Refund { change, .. }
            | store::Request::DeleteCharacter { change, .. } => state.alliance_affected(&change.alliances),
            _ => BTreeSet::new(),
        };
        let mut pending_events = Vec::new();
        let code = match response {
            Ok(WorldResponse::Clan(store::Response::Created(id))) => {
                if let store::Request::Create {
                    mut clan, mut chief, ..
                } = plan.request.clone()
                {
                    clan.id = id;
                    chief.clan = id;
                    state.names.insert(fold_name(&clan.name), id);
                    state.clans.insert(
                        id,
                        Group {
                            record: clan,
                            members: BTreeMap::new(),
                        },
                    );
                    state.insert_member(chief);
                }
                SocialCode::Ok
            }
            Ok(WorldResponse::Clan(store::Response::ConflictStarted(id))) => {
                if let store::Request::StartConflict { conflict, .. } = &plan.request {
                    let mut conflict = conflict.clone();
                    conflict.id = id;
                    let duration = self.war_conflict_started(id, &conflict, &plan.effect);
                    state.add_conflict(conflict.clone(), duration);
                    state.announce_conflict(&conflict, cs_proto::ClanWarPhase::Begun);
                }
                SocialCode::Ok
            }
            Ok(WorldResponse::Clan(store::Response::Done)) => {
                if let store::Request::EndConflict(end) = &plan.request {
                    state.apply_conflict_end(end);
                    self.war_conflict_ended(end.id);
                }
                SocialCode::Ok
            }
            Ok(WorldResponse::Clan(
                store::Response::Changed(pending) | store::Response::CharacterDeleted(_, pending),
            )) => {
                if let Some(change) = plan.change() {
                    if let Some(end) = &change.conflict_end {
                        state.apply_conflict_end(end);
                        self.war_conflict_ended(end.id);
                    }
                    state.apply(change);
                }
                pending_events = pending;
                SocialCode::Ok
            }
            Ok(WorldResponse::Clan(store::Response::NameTaken)) => SocialCode::NameTaken,
            Ok(WorldResponse::Clan(store::Response::Limit)) => SocialCode::Limit,
            Ok(WorldResponse::Clan(store::Response::InProgress)) => SocialCode::InProgress,
            Ok(WorldResponse::Clan(store::Response::NotInProgress)) => SocialCode::NotInProgress,
            Err(code) => code,
            result => {
                tracing::warn!(?result, "unexpected clan storage response");
                SocialCode::Other
            }
        };
        if let Some(change) = plan.change()
            && !change.pending.is_empty()
        {
            for pending in &change.pending {
                if let Some(count) = state.pending_writes.get_mut(&pending.character) {
                    *count -= 1;
                    if *count == 0 {
                        state.pending_writes.remove(&pending.character);
                    }
                }
            }
            self.0.pending_committed.notify_waiters();
        }
        if code == SocialCode::Ok {
            state.revision = state.revision.wrapping_add(1);
            messages.revision = state.revision;
            if matches!(
                plan.effect,
                ChangeReply::Symbol
                    | ChangeReply::Disband
                    | ChangeReply::DepartureDisband
                    | ChangeReply::Administrative(super::admin::Effect::Disband)
            ) {
                state.invalidate_symbol(plan.clan);
            }
            for clan in alliance_peers {
                if let Some(group) = state.clans.get(&clan) {
                    for &peer in group.members.keys() {
                        state.send(peer, state.relations(peer));
                        state.send_info(&self.0.settings, peer);
                    }
                }
            }
            self.notify(&state, &plan, &mut messages);
            self.resolve_pending(&mut state, &plan, pending_events);
            if let Some(group) = state.clans.get(&plan.clan)
                && before.is_some_and(|old| old != (group.record.tier, group.record.grade))
            {
                state.event(
                    plan.clan,
                    None,
                    event(
                        ClanEventKind::Tier,
                        None,
                        None,
                        Some(i64::from(group.record.tier)),
                    ),
                );
            }
        } else if let ChangeReply::Joined(invite) = &plan.effect {
            invite_finished(&state, invite, code);
        } else if let ChangeReply::Alliance {
            invite: Some(invite), ..
        } = &plan.effect
        {
            state.alliance_invite_result(invite, code);
            if let Some(actor) = plan.actor {
                state.send(actor, result(SocialAction::AllianceJoin, code, None, None));
            }
        } else if let (Some(id), Some(action)) = (plan.actor, plan.action()) {
            state.send(id, result(action, code, None, None));
        }
        (messages, code)
    }

    fn resolve_pending(&self, state: &mut State, plan: &Planned, pending: Vec<store::Pending>) {
        let old_chief = match &plan.effect {
            ChangeReply::Chief { old, .. }
            | ChangeReply::Left { member: old, .. }
            | ChangeReply::Administrative(super::admin::Effect::Chief(old, _)) => Some(old.name.as_str()),
            _ => None,
        };
        for entry in pending {
            let sent = state.online.get(&entry.character).is_some_and(|peer| {
                peer.resident_zone().is_some()
                    && peer.send_clan(pending_message(&entry, &peer.name(), old_chief))
            });
            if sent {
                state
                    .pending_acks
                    .entry(entry.character)
                    .or_default()
                    .delivered
                    .insert(entry.id);
            }
        }
        self.flush_pending_acks(state);
    }

    fn notify(&self, state: &State, plan: &Planned, messages: &mut Completion) {
        let id = plan.actor;
        let audit_actor = match &plan.request {
            store::Request::DeleteCharacter { character, .. } => Some(*character),
            _ => id,
        };
        let clan = plan.clan;
        let settings = &self.0.settings;
        let defer = |messages: &mut Completion, id, message| {
            if let Some(peer) = state.online.get(&id) {
                messages.after_tag.push((peer.clone(), message));
            }
        };
        match &plan.effect {
            ChangeReply::Administrative(effect) => {
                if let store::Request::Change { change, .. } = &plan.request {
                    self.notify_admin(state, change, effect, id);
                }
            }
            ChangeReply::Created => {
                if let Some(id) = id {
                    state.send_info(settings, id);
                    state.send(id, state.relations(id));
                    // MSG-053 (Q-2485): the new clan's stored name and the price paid.
                    let name = match &plan.request {
                        store::Request::Create { clan, .. } => Some(clan.name.as_str()),
                        _ => None,
                    };
                    defer(
                        messages,
                        id,
                        result(SocialAction::ClanCreate, SocialCode::Ok, name, Some(plan.cost)),
                    );
                    tracing::info!(character = %id, clan = ?state.membership.get(&id), "clan created");
                }
            }
            ChangeReply::Joined(invite) => {
                state.send_info(settings, invite.target);
                state.send(invite.target, state.relations(invite.target));
                state.send(
                    invite.target,
                    result(SocialAction::ClanJoin, SocialCode::Ok, None, None),
                );
                state.event(
                    clan,
                    None,
                    event(ClanEventKind::Joined, Some(&invite.name), None, None),
                );
                self.update_info(state, plan, Some(invite.target));
                defer(
                    messages,
                    invite.inviter,
                    result(SocialAction::ClanInvite, SocialCode::Ok, Some(&invite.name), None),
                );
            }
            ChangeReply::Left {
                member,
                chief,
                removed,
            } => {
                let kind = if *removed {
                    ClanEventKind::Removed
                } else {
                    ClanEventKind::Left
                };
                let message = event(kind, Some(&member.name), None, None);
                state.send_info(settings, member.character);
                state.send(member.character, state.relations(member.character));
                state.event(clan, None, message);
                if let Some(chief) = chief {
                    state.event(
                        clan,
                        Some(chief.character),
                        event(ClanEventKind::Chief, Some(&member.name), Some(&chief.name), None),
                    );
                    tracing::info!(clan, actor = ?audit_actor, chief = %chief.character, old = %member.character, "clan chief changed on departure");
                }
                self.update_info(state, plan, None);
                if let (Some(id), Some(action)) = (id, plan.action()) {
                    // MSG-053 (Q-2485): a removal repeats the removed member's stored name.
                    let name = removed.then_some(member.name.as_str());
                    defer(messages, id, result(action, SocialCode::Ok, name, None));
                }
            }
            ChangeReply::Duty(member) => {
                state.event(
                    clan,
                    None,
                    event(
                        ClanEventKind::Duty,
                        Some(&member.name),
                        None,
                        Some(i64::from(member.duty)),
                    ),
                );
                state.send_info(settings, member.character);
                if let Some(id) = id {
                    defer(
                        messages,
                        id,
                        result(SocialAction::ClanDuty, SocialCode::Ok, Some(&member.name), None),
                    );
                }
            }
            ChangeReply::Chief { old, new } => {
                state.event(
                    clan,
                    Some(new.character),
                    event(ClanEventKind::Chief, Some(&old.name), Some(&new.name), None),
                );
                state.send_info(settings, old.character);
                state.send_info(settings, new.character);
                tracing::info!(clan, actor = ?audit_actor, chief = %new.character, old = %old.character, "clan chief transferred");
                // CSS-035, MSG-053 (Q-2485): the new chief's stored name.
                if let Some(id) = id {
                    defer(
                        messages,
                        id,
                        result(SocialAction::ClanTransfer, SocialCode::Ok, Some(&new.name), None),
                    );
                }
            }
            ChangeReply::Disband | ChangeReply::DepartureDisband => {
                if let Some(id) = id.filter(|_| matches!(&plan.effect, ChangeReply::Disband)) {
                    state.send(id, result(SocialAction::ClanDisband, SocialCode::Ok, None, None));
                }
                tracing::info!(clan, actor = ?audit_actor, "clan disbanded");
                if let store::Request::Change { change, .. }
                | store::Request::DeleteCharacter { change, .. } = &plan.request
                {
                    for &peer in &change.remove {
                        state.send_info(settings, peer);
                        state.send(peer, state.relations(peer));
                    }
                }
            }
            // CSS-050A: no event; the sender gets the new list whatever the interval of CSS-037,
            // and the list's interval is left as it was.
            ChangeReply::Note => {
                if let Some(id) = id {
                    state.send(id, ServerMessage::ClanMembers(member_list(state, settings, id)));
                }
            }
            // CSS-072A: no event and no result; the sender gets the new alliance list whatever the
            // 3 s of CSS-072, which this neither starts nor resets. The others see the notice with
            // their next list.
            ChangeReply::AllianceNotice => {
                if let Some(id) = id {
                    state.send(
                        id,
                        ServerMessage::AllianceList(state.alliance_reply(settings, id)),
                    );
                }
            }
            ChangeReply::Notice => {
                state.event(clan, None, event(ClanEventKind::Notice, None, None, None));
                self.update_info(state, plan, None);
                if let Some(id) = id {
                    state.send(id, result(SocialAction::ClanNotice, SocialCode::Ok, None, None));
                }
            }
            ChangeReply::Points { wire_amount, reason } => {
                state.event(
                    clan,
                    None,
                    event(ClanEventKind::PointsUsed, None, None, Some(*wire_amount)),
                );
                tracing::info!(clan, amount = wire_amount, reason, "clan points spent");
                self.update_info(state, plan, None);
            }
            ChangeReply::Cloak | ChangeReply::CloakPurchase(_) | ChangeReply::Tier => {
                if let ChangeReply::CloakPurchase(amount) = plan.effect
                    && amount != 0
                {
                    state.event(
                        clan,
                        None,
                        event(ClanEventKind::PointsUsed, None, None, Some(amount)),
                    );
                }
                for group in state.clans.values().filter(|group| {
                    group.record.id == clan || (settings.share_cloak && group.record.alliance == clan)
                }) {
                    for &peer in group.members.keys() {
                        state.send_info(settings, peer);
                    }
                }
            }
            ChangeReply::Donation => self.update_info(state, plan, None),
            ChangeReply::PlayerPoints { counter, donated } => {
                self.update_info(state, plan, None);
                if let Some(id) = id {
                    // An accepted donation can regrade the clan out of the donation tier.
                    // Its receipt still reports the committed counter and balance (CSS-060).
                    self.send_points(state, id, *counter, false);
                    if let Some(action) = plan.action() {
                        defer(messages, id, result(action, SocialCode::Ok, None, *donated));
                    }
                }
            }
            ChangeReply::Conflict { scores, .. } => {
                if let store::Request::EndConflict(end) = &plan.request {
                    tracing::info!(id = end.id, result = ?end.outcome, by_surrender = end.by_surrender,
                        kills_by_clan = ?scores.kills_by_clan, scores = ?scores.scores, "clan conflict ended");
                }
            }
            ChangeReply::Alliance { action, invite, name } => {
                if let Some(invite) = invite {
                    defer(
                        messages,
                        invite.from,
                        result(
                            SocialAction::AllianceInvite,
                            SocialCode::Ok,
                            Some(&invite.name),
                            None,
                        ),
                    );
                }
                if let Some(id) = id {
                    defer(
                        messages,
                        id,
                        result(*action, SocialCode::Ok, name.as_deref(), None),
                    );
                }
            }
            ChangeReply::Symbol => {
                self.update_info(state, plan, None);
                if let Some(group) = state.clans.get(&clan) {
                    let symbol = &group.record.symbol;
                    tracing::info!(clan, character = ?symbol.setter, version = symbol.version, time = ?symbol.time, "clan symbol changed");
                    for &peer in group.members.keys() {
                        defer(messages, peer, event(ClanEventKind::Symbol, None, None, None));
                    }
                }
                if let Some(id) = id {
                    defer(
                        messages,
                        id,
                        result(SocialAction::SymbolUpload, SocialCode::Ok, None, Some(plan.cost)),
                    );
                }
            }
        }
    }

    fn update_info(&self, state: &State, plan: &Planned, except: Option<CharId>) {
        if let Some(group) = state.clans.get(&plan.clan) {
            for id in group.members.keys().copied().filter(|id| Some(*id) != except) {
                state.send_info(&self.0.settings, id);
            }
        }
    }
}

impl State {
    pub(super) fn apply(&mut self, change: &store::Change) {
        let id = change.clan.id;
        self.apply_alliance_edits(&change.alliances);
        if let Some(disband) = change.disband {
            self.cancel_clan_challenge(id);
            self.cancel_clan_alliance_invites(id);
            self.clans.remove(&id);
            let name = fold_name(&change.clan.name);
            self.names.remove(&name);
            self.holds.insert(name, disband.hold_until);
            let invites: Vec<_> = self
                .invites
                .iter()
                .filter_map(|(&key, invite)| (invite.clan == id).then_some(key))
                .collect();
            for invite in invites {
                self.take_invite(invite);
            }
        } else if let Some(group) = self.clans.get_mut(&id) {
            let alliance = group.record.alliance;
            group.record = change.clan.clone();
            group.record.alliance = alliance;
            // CSS-072A: a notice ends with the alliance, also one this change's record still carries.
            if alliance != id {
                group.record.alliance_notice.clear();
            }
            for peer in &change.remove {
                group.members.remove(peer);
            }
        }
        for peer in &change.remove {
            self.membership.remove(peer);
        }
        for member in &change.upsert {
            self.insert_member(member.clone());
        }
    }
}

impl Group {
    pub(super) fn change(&self) -> store::Change {
        store::Change {
            clan: self.record.clone(),
            upsert: Vec::new(),
            remove: Vec::new(),
            pending: Vec::new(),
            disband: None,
            conflict_end: None,
            alliances: Vec::new(),
        }
    }

    pub(super) fn duty_count(&self, duty: u8, except: CharId) -> usize {
        self.members
            .values()
            .filter(|member| member.duty == duty && member.character != except)
            .count()
    }

    pub(super) fn candidates(&self, settings: &Settings, limit: bool) -> Vec<&Member> {
        let mut members: Vec<_> = self
            .members
            .values()
            .filter(|member| {
                member.character != self.record.chief && (!limit || settings.transfer_allowed(member.duty))
            })
            .collect();
        members.sort_by_key(|member| (settings.sort(member.duty), member.joined, member.character));
        if limit {
            members.truncate(settings.transfer_rows);
        }
        members
    }
}

impl Actor<'_> {
    fn member(&self, clan: u32, duty: u8, utc: i64) -> Member {
        Member {
            character: self.session.char_id,
            clan,
            name: self.session.name(),
            level: self.level,
            class: self.class,
            duty,
            joined: utc,
            donated: 0,
            last_online: utc,
            note: String::new(),
        }
    }
}

/// CSS-037: the member list `id` is sent: every member of its clan, ordered by duty `sort`, then
/// online first, then join time, then character id, with the clan's member maximum; an online
/// member's level and class are its character's now, an offline member's those it left with.
/// Q-2425: an offline member carries its last online time and an online member none; every member
/// carries its note (CSS-050A). A requester without a clan gets `max` 0 and no members.
fn member_list(state: &State, settings: &Settings, id: CharId) -> ClanMembers {
    let mut reply = ClanMembers {
        max: 0,
        members: Vec::new(),
    };
    if let Some(group) = state.group(id) {
        reply.max = settings.member_max(group.record.tier);
        let mut members: Vec<_> = group.members.values().collect();
        members.sort_by_key(|member| member_order(state, settings, member));
        reply.members.extend(members.into_iter().take(256).map(|m| {
            let peer = state.online.get(&m.character);
            cs_proto::ClanMember {
                name: m.name.clone(),
                duty: m.duty,
                online: peer.is_some(),
                level: peer.map_or(m.level, |peer| peer.state.borrow().level),
                class: peer.map_or(m.class, |peer| peer.party_vitals().class),
                last_online: peer
                    .is_none()
                    .then(|| u64::try_from(m.last_online).ok())
                    .flatten(),
                note: wire_note(&m.note).unwrap_or_default(),
            }
        }));
    }
    reply
}

/// CSS-037: where `member` comes in its clan's member list: by its duty's `sort`, then online
/// first, then by join time, then by character id. CSS-072A orders a clan's officers so too.
pub(super) fn member_order(state: &State, settings: &Settings, member: &Member) -> (u8, bool, i64, CharId) {
    (
        settings.sort(member.duty),
        !state.online.contains_key(&member.character),
        member.joined,
        member.character,
    )
}

fn invite_finished(state: &State, invite: &Invite, code: SocialCode) {
    state.send(invite.target, result(SocialAction::ClanJoin, code, None, None));
    state.send(
        invite.inviter,
        result(SocialAction::ClanInvite, code, Some(&invite.name), None),
    );
}

pub(super) fn add_pending(change: &mut store::Change, character: CharId, kind: store::PendingKind, utc: i64) {
    change.pending.push(store::Pending {
        id: 0,
        character,
        kind,
        clan_name: change.clan.name.clone(),
        time: utc,
    });
}

/// CSS-065: the grade the rule `clan_grade` gives `clan` with `members` members, else the
/// `clans.grades` row its points reach.
pub(super) fn grade_of(s: &Settings, rules: &Rules, clan: &Clan, members: u16) -> u8 {
    rules
        .call_override("clan_grade", &[rule_clan(clan, members, s.member_max(clan.tier))])
        .map(|output| output.field("grade").unwrap_or(output))
        .and_then(|grade| grade.as_int())
        .and_then(|grade| u8::try_from(grade).ok())
        .filter(|grade| (1..=s.grade_max).contains(grade))
        .unwrap_or_else(|| s.grade(clan.points))
}

pub(super) fn rule_clan(clan: &Clan, members: u16, max: u16) -> Value {
    Value::record([
        ("id", Value::Int(i64::from(clan.id))),
        ("name", Value::str(&clan.name)),
        ("chief", Value::str(&clan.chief.0.to_string())),
        ("nation", Value::Int(i64::from(clan.nation))),
        ("tier", Value::Int(i64::from(clan.tier))),
        ("grade", Value::Int(i64::from(clan.grade))),
        ("ranking", Value::Int(i64::from(clan.ranking))),
        ("points", script_amount(clan.points)),
        ("members", Value::Int(i64::from(members))),
        ("member_max", Value::Int(i64::from(max))),
        (
            "created",
            script_amount(u64::try_from(clan.created).unwrap_or_default()),
        ),
        ("wins", Value::Int(i64::from(clan.wins))),
        ("losses", Value::Int(i64::from(clan.losses))),
        ("alliance", Value::Int(i64::from(clan.alliance))),
    ])
}

pub(super) fn script_amount(value: u64) -> Value {
    Value::Int(
        i64::try_from(value)
            .unwrap_or(cs_script::MAX_SAFE_INTEGER)
            .min(cs_script::MAX_SAFE_INTEGER),
    )
}

pub(crate) fn social_code(name: &str) -> SocialCode {
    use SocialCode::*;
    match name {
        "ok" => Ok,
        "not_found" => NotFound,
        "offline" => Offline,
        "dead" => Dead,
        "other_nation" => OtherNation,
        "already_in_clan" => AlreadyInClan,
        "already_allied" => AlreadyAllied,
        "not_in_clan" => NotInClan,
        "not_member" => NotMember,
        "no_permission" => NoPermission,
        "clan_full" => ClanFull,
        "self" => SelfTarget,
        "declined" => Declined,
        "wrong_zone" => WrongZone,
        "wrong_place" => WrongPlace,
        "level_too_low" => LevelTooLow,
        "not_enough_money" => NotEnoughMoney,
        "money_limit" => MoneyLimit,
        "name_taken" => NameTaken,
        "name_invalid" => NameInvalid,
        "too_long" => TooLong,
        "name_too_long" => NameTooLong,
        "too_soon" => TooSoon,
        "limit" => Limit,
        "duplicate" => Duplicate,
        "too_far" => TooFar,
        "busy" => Busy,
        "not_allowed" => NotAllowed,
        "tier_too_low" => TierTooLow,
        "points_too_low" => PointsTooLow,
        "amount_too_high" => AmountTooHigh,
        "amount_too_low" => AmountTooLow,
        "in_progress" => InProgress,
        "not_in_progress" => NotInProgress,
        "password" => Password,
        "full" => Full,
        "mailbox_full" => MailboxFull,
        "item_not_allowed" => ItemNotAllowed,
        "no_space" => NoSpace,
        "too_heavy" => TooHeavy,
        "stale" => Stale,
        "price_changed" => PriceChanged,
        "expired" => Expired,
        "unavailable" => Unavailable,
        // CSS-140 (Q-2097): every listed rule code name maps to its own code.
        "no_target" => NoTarget,
        _ => Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CSS-140, CSS-150: every code name a rule such as `clan_create_allowed` may return reads
    /// as its `SocialCode`; `other` and an unknown name read as `other`.
    #[test]
    fn css_140_rule_code_names_read_as_their_social_codes() {
        use SocialCode as C;
        let named = [
            ("ok", C::Ok),
            ("not_found", C::NotFound),
            ("offline", C::Offline),
            ("dead", C::Dead),
            ("other_nation", C::OtherNation),
            ("already_in_clan", C::AlreadyInClan),
            ("already_allied", C::AlreadyAllied),
            ("not_in_clan", C::NotInClan),
            ("not_member", C::NotMember),
            ("no_permission", C::NoPermission),
            ("clan_full", C::ClanFull),
            ("self", C::SelfTarget),
            ("declined", C::Declined),
            ("wrong_zone", C::WrongZone),
            ("wrong_place", C::WrongPlace),
            ("level_too_low", C::LevelTooLow),
            ("not_enough_money", C::NotEnoughMoney),
            ("money_limit", C::MoneyLimit),
            ("name_taken", C::NameTaken),
            ("name_invalid", C::NameInvalid),
            ("too_long", C::TooLong),
            ("name_too_long", C::NameTooLong),
            ("too_soon", C::TooSoon),
            ("limit", C::Limit),
            ("duplicate", C::Duplicate),
            ("too_far", C::TooFar),
            ("busy", C::Busy),
            ("not_allowed", C::NotAllowed),
            ("tier_too_low", C::TierTooLow),
            ("points_too_low", C::PointsTooLow),
            ("amount_too_high", C::AmountTooHigh),
            ("amount_too_low", C::AmountTooLow),
            ("in_progress", C::InProgress),
            ("not_in_progress", C::NotInProgress),
            ("password", C::Password),
            ("full", C::Full),
            ("mailbox_full", C::MailboxFull),
            ("item_not_allowed", C::ItemNotAllowed),
            ("no_space", C::NoSpace),
            ("too_heavy", C::TooHeavy),
            ("stale", C::Stale),
            ("price_changed", C::PriceChanged),
            ("expired", C::Expired),
            ("unavailable", C::Unavailable),
            ("no_target", C::NoTarget),
        ];
        for (name, code) in named {
            assert_eq!(social_code(name), code, "{name}");
            assert_ne!(code, C::Other, "{name}");
        }
        for name in ["other", "Ok", "", "unknown"] {
            assert_eq!(social_code(name), C::Other, "{name}");
        }
    }
}
