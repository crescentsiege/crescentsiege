//! Stable clan service interfaces for server systems (CSS-158).
//!
//! Obtain a world-scoped handle with [`crate::server::Server::clans`]. Read methods return
//! committed state. Mutation methods can be awaited outside zone ticks. They
//! publish changes only after storage acknowledges the write.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

pub use cs_proto::{ClanWarKind, NameChangeKind};
pub use cs_storage::{CharId, ItemInstance};

use super::{ChangeReply, Inner, Planned, State, Write};
use cs_proto::SocialCode;
use cs_script::Value;

pub type ClanId = u32;
pub type ClanConflictId = u64;
pub type LetterId = u64;
pub type NameChangeTicket = u32;

/// Handle for the clan state and storage queue of one world.
#[derive(Clone, Debug)]
pub struct ClanService(pub(super) Arc<Inner>);

/// The clan data exposed for a single character, including offline members.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Membership {
    pub clan: ClanId,
    pub duty: u8,
    pub tier: u8,
    pub grade: u8,
    pub alliance: Option<ClanId>,
}

/// Relation as viewed by targeting and combat rules (CSS-078).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClanRelation {
    None,
    Same,
    Allied,
    War,
    Battle,
}

/// Result from the perspective of the two clans originally passed to `start_conflict`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConflictResult {
    WinA,
    WinB,
    Draw,
}

/// Final statistics for a clan war or battle owned by another server system.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ConflictScores {
    pub kills_by_clan: BTreeMap<ClanId, u32>,
    pub scores: BTreeMap<String, i64>,
}

/// Persistent subject ID in a configured ranking.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RankingSubject {
    Character(CharId),
    Clan(ClanId),
}

/// A subject's place in one ranking partition.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RankingPlace {
    pub nation: u8,
    pub place: u32,
    pub score: i64,
    /// CSS-091: the previous place minus this one, 0 for a new entry.
    pub change: i32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SystemLetterKind {
    System,
    Notice,
}

/// Contents of a letter issued by another server system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemLetter {
    pub receiver: CharId,
    pub kind: SystemLetterKind,
    pub sender_name: String,
    pub subject: String,
    pub text: String,
    pub money: u64,
    pub item: Option<ItemInstance>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ClanError {
    #[error("clan service refused: {0:?}")]
    Refused(SocialCode),
    #[error("clan points spend exceeds i64::MAX (spec#148)")]
    SpendAboveWireLimit,
    #[error("clan service feature is not yet available: {0}")]
    NotYet(&'static str),
}

/// The reserved clan departure of a character being sealed (CSS-157, IXS-045).
///
/// The clan and its members stay reserved until [`Self::finish`]; the seal's storage transaction
/// writes [`Self::change`]. Dropping an unfinished departure releases the reservation unchanged.
#[derive(Debug)]
pub(crate) struct SealDeparture {
    service: ClanService,
    plan: Option<Planned>,
}

impl SealDeparture {
    pub(super) fn new(service: ClanService, plan: Planned) -> Self {
        Self {
            service,
            plan: Some(plan),
        }
    }

    /// The clan change to write in the seal's transaction.
    pub(crate) fn change(&self) -> Option<cs_storage::clans::Change> {
        self.plan.as_ref()?.change().cloned()
    }

    /// Publishes the committed departure, or releases the reservation when the seal failed.
    pub(crate) fn finish(mut self, committed: bool) {
        if let Some(plan) = self.plan.take() {
            self.service.finish_departure(plan, committed);
        }
    }
}

impl Drop for SealDeparture {
    fn drop(&mut self) {
        if let Some(plan) = self.plan.take() {
            self.service.finish_departure(plan, false);
        }
    }
}

impl ClanService {
    pub(crate) fn seal_roles(&self, character: CharId) -> (bool, bool) {
        let state = self.0.lock();
        let Some(group) = state.group(character) else {
            return (false, false);
        };
        let office = group
            .members
            .get(&character)
            .and_then(|member| self.0.settings.duty(member.duty))
            .is_some_and(|duty| duty.external);
        (group.record.chief == character, office)
    }

    pub(crate) fn sealed_member_left(&self, character: CharId) {
        let mut state = self.0.lock();
        let Some(clan) = state.membership.remove(&character) else {
            return;
        };
        let Some(member) = state
            .clans
            .get_mut(&clan)
            .and_then(|group| group.members.remove(&character))
        else {
            return;
        };
        state.event(
            clan,
            None,
            super::event(cs_proto::ClanEventKind::Left, Some(&member.name), None, None),
        );
    }

    /// Looks up the committed clan, duty, tier, grade and optional alliance of a character.
    pub fn membership(&self, character: CharId) -> Option<Membership> {
        let state = self.0.lock();
        let group = state.group(character)?;
        let duty = group.members.get(&character)?.duty;
        let clan = &group.record;
        Some(Membership {
            clan: clan.id,
            duty,
            tier: clan.tier,
            grade: clan.grade,
            alliance: (clan.alliance != 0).then_some(clan.alliance),
        })
    }

    /// Looks up the relation between two active clans.
    pub fn relation(&self, a: ClanId, b: ClanId) -> ClanRelation {
        self.0.lock().clan_relation(a, b)
    }

    /// Assigns a configured external duty to a member and returns their former duty.
    /// The chief and duties at their configured capacity are protected.
    pub async fn set_external_duty(&self, character: CharId, duty: u8) -> Result<u8, ClanError> {
        self.edit(|state| self.change_external(state, character, duty, None))
            .await
    }

    /// Restores a regular duty only while the member holds the specified external duty.
    /// The caller supplies the prior duty returned by [`Self::set_external_duty`].
    pub async fn clear_external_duty(
        &self,
        character: CharId,
        expected_external: u8,
        restore_duty: u8,
    ) -> Result<(), ClanError> {
        self.edit(|state| self.change_external(state, character, restore_duty, Some(expected_external)))
            .await
            .map(|_| ())
    }

    fn change_external(
        &self,
        state: &State,
        id: CharId,
        duty: u8,
        expected: Option<u8>,
    ) -> Result<(Planned, u8), ClanError> {
        let group = state.group(id).ok_or(ClanError::Refused(SocialCode::NotInClan))?;
        let mut member = group
            .members
            .get(&id)
            .cloned()
            .ok_or(ClanError::Refused(SocialCode::NotMember))?;
        let old = member.duty;
        let target = self
            .0
            .settings
            .duty(duty)
            .ok_or(ClanError::Refused(SocialCode::NoPermission))?;
        if group.record.chief == id || duty == self.0.settings.chief || target.external != expected.is_none()
        {
            return Err(ClanError::Refused(SocialCode::NoPermission));
        }
        if let Some(expected) = expected
            && (old != expected || !self.0.settings.duty(expected).is_some_and(|row| row.external))
        {
            return Err(ClanError::Refused(SocialCode::Stale));
        }
        if target.max != 0 && group.duty_count(duty, id) >= usize::from(target.max) {
            return Err(ClanError::Refused(SocialCode::ClanFull));
        }
        member.duty = duty;
        let mut change = group.change();
        change.upsert.push(member.clone());
        Ok((Planned::update(None, change, ChangeReply::Duty(member)), old))
    }

    /// Debits clan points, records the caller's reason and sends the exact amount to
    /// online members in `ClanEvent::PointsUsed`. Under spec#148, an amount above
    /// `i64::MAX` returns [`ClanError::SpendAboveWireLimit`] to the server caller
    /// before any state change. This rejection produces no wire reply.
    pub async fn spend_points(&self, clan: ClanId, amount: u64, reason: &str) -> Result<(), ClanError> {
        let wire_amount = wire_spend(amount)?;
        self.edit(|state| {
            let group = state
                .clans
                .get(&clan)
                .ok_or(ClanError::Refused(SocialCode::NotFound))?;
            let mut change = group.change();
            change.clan.points = change
                .clan
                .points
                .checked_sub(amount)
                .ok_or(ClanError::Refused(SocialCode::PointsTooLow))?;
            self.regrade(&mut change.clan, group.member_count(), &self.0.rules, true);
            Ok((
                Planned::update(
                    None,
                    change,
                    ChangeReply::Points {
                        wire_amount,
                        reason: reason.to_owned(),
                    },
                ),
                (),
            ))
        })
        .await
    }

    /// Sets a clan's cloak ID and 0x00RRGGBB colour. Zero clears the respective value.
    /// The zone publishes the resulting tags on its next tick.
    pub async fn set_cloak(&self, clan: ClanId, cloak: u16, colour: u32) -> Result<(), ClanError> {
        if colour > 0x00ff_ffff {
            return Err(ClanError::Refused(SocialCode::NotAllowed));
        }
        self.edit(|state| {
            let group = state
                .clans
                .get(&clan)
                .ok_or(ClanError::Refused(SocialCode::NotFound))?;
            let mut change = group.change();
            change.clan.cloak = cloak;
            change.clan.cloak_colour = colour;
            Ok((Planned::update(None, change, ChangeReply::Cloak), ()))
        })
        .await
    }

    /// NQS-022 `clan_tier` (Q-2213, Q-2215): plans and queues the write that sets the character's
    /// clan's tier as CSS-065 changes one (stored; `ClanInfo`, `ClanEvent { tier }` and
    /// `EntitySocial` on completion; features the tier lacks stop). With `leave_alliance` the
    /// clan leaves its alliance as CSS-071's leave does, and with `clear_cloak` its cloak and
    /// cloak colour become 0, sent as a cloak change. No clan or a tier with no `clan_tiers` row
    /// (logged): nothing. While another write of the clan is in flight the change waits, and
    /// [`Self::begin_waiting_tiers`] plans it once that write has ended; only a full clan write
    /// queue drops it (logged).
    pub(crate) fn begin_tier(
        &self,
        character: CharId,
        tier: u8,
        leave_alliance: bool,
        clear_cloak: bool,
    ) -> Option<Write> {
        let mut state = self.0.lock();
        let clan = state.group(character)?.record.id;
        if !self.0.settings.tier_exists(tier) {
            tracing::warn!(clan, tier, "unknown clan tier");
            return None;
        }
        let change = super::TierChange {
            clan,
            tier,
            leave_alliance,
            clear_cloak,
        };
        if state.waiting_tiers.iter().any(|waiting| waiting.clan == clan) {
            // Keeps the event's changes to one clan in their order.
            state.waiting_tiers.push_back(change);
            return None;
        }
        self.plan_tier(&mut state, change)
    }

    /// Plans the waiting `clan_tier` changes (Q-2215) whose clan has no write in flight any more,
    /// in the order they were made; the zone completes the writes with its own clan writes.
    pub(crate) fn begin_waiting_tiers(&self) -> Vec<Write> {
        let mut state = self.0.lock();
        if state.waiting_tiers.is_empty() {
            return Vec::new();
        }
        let mut writes = Vec::new();
        let mut held = BTreeSet::new();
        for change in std::mem::take(&mut state.waiting_tiers) {
            if held.contains(&change.clan) || state.rank_clan_write || state.busy_clans.contains(&change.clan)
            {
                held.insert(change.clan);
                state.waiting_tiers.push_back(change);
            } else {
                held.insert(change.clan);
                writes.extend(self.plan_tier(&mut state, change));
            }
        }
        writes
    }

    fn plan_tier(&self, state: &mut State, change: super::TierChange) -> Option<Write> {
        let Some(group) = state.clans.get(&change.clan) else {
            tracing::debug!(clan = change.clan, "event clan tier skipped: the clan is gone");
            return None;
        };
        let mut write = group.change();
        self.retier(&mut write.clan, change.tier);
        if change.leave_alliance {
            write.alliances = state.detach_alliance(change.clan);
        }
        if change.clear_cloak {
            write.clan.cloak = 0;
            write.clan.cloak_colour = 0;
        }
        match self.begin(state, Planned::update(None, write, ChangeReply::Tier)) {
            Ok(write) => Some(write),
            Err(SocialCode::Busy) => {
                state.waiting_tiers.push_back(change);
                None
            }
            Err(code) => {
                tracing::warn!(clan = change.clan, ?code, "event clan tier dropped");
                None
            }
        }
    }

    /// Starts a war or battle and returns its persistent conflict ID.
    pub async fn start_conflict(
        &self,
        kind: ClanWarKind,
        a: ClanId,
        b: ClanId,
    ) -> Result<ClanConflictId, ClanError> {
        let write = {
            let mut state = self.0.lock();
            let conflict = state
                .prepare_conflict(kind, a, b, crate::login::now())
                .map_err(ClanError::Refused)?;
            let plan = self.start_plan(conflict, None, None);
            self.begin(&mut state, plan).map_err(ClanError::Refused)?
        };
        self.finish_api_result(write)
            .await?
            .ok_or(ClanError::Refused(SocialCode::Other))
    }

    /// Ends a conflict using its original clan order, outcome and final scores.
    pub async fn end_conflict(
        &self,
        id: ClanConflictId,
        result: ConflictResult,
        scores: ConflictScores,
        by_surrender: bool,
    ) -> Result<(), ClanError> {
        self.edit(|state| {
            let war = state
                .conflicts
                .get(&id)
                .ok_or(ClanError::Refused(SocialCode::NotInProgress))?;
            let outcome = match result {
                ConflictResult::WinA => super::store::Outcome::WinA,
                ConflictResult::WinB => super::store::Outcome::WinB,
                ConflictResult::Draw => super::store::Outcome::Draw,
            };
            let end = super::store::ConflictEnd {
                id,
                clans: war.clans,
                time: crate::login::now(),
                outcome,
                by_surrender,
            };
            Ok((Self::end_plan(war, end, None, scores), ()))
        })
        .await
    }

    /// Reports a gain in a counter and returns the portion that stays with the character.
    /// The caller should apply the returned amount to the counter it owns. The supplied
    /// character rule view follows WLD-110 and may describe an offline character.
    /// War standing reports gains when preparing the transaction that saves the award.
    ///
    /// When `clans.points_counter` is national points (WAR-074), this returns `Unavailable`: every NP
    /// gain (war rewards, the GM `points` command, rule or event grants) must go through the war standing
    /// path, which takes the clan's share inside the same storage transaction.
    pub async fn report_counter_gain(
        &self,
        character: CharId,
        counter: &str,
        gain: u64,
        character_view: &Value,
    ) -> Result<u64, ClanError> {
        if self.0.settings.points_counter.as_deref() != Some(counter) || gain == 0 {
            return Ok(gain);
        }
        if matches!(
            self.0.settings.points.counter,
            Some(super::points::Counter::NationalPoints { .. })
        ) {
            return Err(ClanError::Refused(SocialCode::Unavailable));
        }
        let write = {
            let mut state = self.0.lock();
            let Some((change, share)) = self
                .plan_share(&state, character, gain, &clan_character_view(character_view))
                .map_err(ClanError::Refused)?
            else {
                return Ok(gain);
            };
            let plan = Planned::update(None, change, ChangeReply::Donation);
            (
                self.begin(&mut state, plan).map_err(ClanError::Refused)?,
                gain - share,
            )
        };
        self.finish_api(write.0).await?;
        Ok(write.1)
    }

    pub(crate) fn ranked_chiefs(&self, nation: u8, ranking: Option<u8>, limit: usize) -> Vec<CharId> {
        let state = self.0.lock();
        let mut chiefs: Vec<_> = state
            .clans
            .values()
            .filter_map(|group| {
                let clan = &group.record;
                if clan.nation != nation {
                    return None;
                }
                let place = if let Some(ranking) = ranking {
                    if !self.0.settings.ranks.national_clan(ranking) {
                        return None;
                    }
                    state
                        .rank_place(&self.0.settings, ranking, RankingSubject::Clan(clan.id))?
                        .place
                } else {
                    u32::from(clan.ranking)
                };
                (place != 0).then_some((place, clan.id, clan.chief))
            })
            .collect();
        chiefs.sort_unstable();
        chiefs
            .into_iter()
            .take(limit)
            .map(|(_, _, chief)| chief)
            .collect()
    }

    /// Reads a subject's place in a configured ranking.
    pub fn ranking_place(&self, ranking: u8, subject: RankingSubject) -> Option<RankingPlace> {
        self.0.lock().rank_place(&self.0.settings, ranking, subject)
    }

    /// Queues a system or notice letter with optional money and an item.
    pub async fn send_system_letter(&self, letter: SystemLetter) -> Result<LetterId, ClanError> {
        let social = self.0.social.clone();
        tokio::spawn(crate::panics::handled(
            async move { social.send_system(letter).await },
        ))
        .await
        .map_err(|_| ClanError::Refused(SocialCode::Other))?
    }

    pub(crate) fn social(&self) -> &Arc<crate::social::Social> {
        &self.0.social
    }

    /// Opens a name-change ticket for an online character. An optional item serial
    /// identifies the source item to consume when a name is committed.
    pub async fn start_name_change(
        &self,
        character: CharId,
        kind: NameChangeKind,
        source_item_serial: Option<u64>,
    ) -> Result<NameChangeTicket, ClanError> {
        self.open_name_change(character, kind, source_item_serial)
            .map_err(ClanError::Refused)
    }

    pub(super) async fn edit<T>(
        &self,
        prepare: impl FnOnce(&State) -> Result<(Planned, T), ClanError>,
    ) -> Result<T, ClanError> {
        let (write, value) = {
            let mut state = self.0.lock();
            let (plan, value) = prepare(&state)?;
            (self.begin(&mut state, plan).map_err(ClanError::Refused)?, value)
        };
        self.finish_api(write).await?;
        Ok(value)
    }

    pub(super) async fn finish_api(&self, write: Write) -> Result<(), ClanError> {
        self.finish_api_result(write).await.map(|_| ())
    }

    async fn finish_api_result(&self, write: Write) -> Result<Option<u64>, ClanError> {
        self.finish_with(write, |response| match response {
            super::WorldResponse::Clan(super::store::Response::ConflictStarted(id)) => Some(*id),
            _ => None,
        })
        .await
    }

    pub(super) async fn finish_delete(
        &self,
        write: Write,
    ) -> Result<cs_storage::DeleteCharacterOutcome, ClanError> {
        self.finish_with(write, |response| match response {
            super::WorldResponse::Clan(super::store::Response::CharacterDeleted(outcome, _)) => {
                Some(*outcome)
            }
            _ => None,
        })
        .await?
        .ok_or(ClanError::Refused(SocialCode::Other))
    }

    async fn finish_with<T: Send + 'static>(
        &self,
        write: Write,
        extract: impl FnOnce(&super::WorldResponse) -> Option<T> + Send + 'static,
    ) -> Result<Option<T>, ClanError> {
        let service = self.clone();
        // Completion must survive cancellation by the subsystem that queued the write.
        let (code, value) = tokio::spawn(crate::panics::handled(async move {
            let Write { reply, plan } = write;
            let response = reply.await;
            let value = response.as_ref().ok().and_then(extract);
            let (completion, code) = service.finish(plan, response);
            completion.queue_after_tag();
            (code, value)
        }))
        .await
        .map_err(|_| ClanError::Refused(SocialCode::Other))?;
        if code == SocialCode::Ok {
            Ok(value)
        } else {
            Err(ClanError::Refused(code))
        }
    }
}

fn clan_character_view(value: &Value) -> Value {
    match value {
        Value::Record(fields) => Value::View(cs_script::View::new(fields.clone())),
        value => value.clone(),
    }
}

pub(crate) fn install_rules(signatures: &mut Vec<cs_script::RuleSignature>, service: Option<ClanService>) {
    use cs_script::ValueType;
    for signature in signatures.iter_mut().filter(|sig| {
        matches!(
            sig.name.as_str(),
            "clan_create_allowed" | "clan_donation" | "clan_auto_share" | "clan_leave_refund"
        )
    }) {
        // CSS-150 permits the WLD-110 additions to the common character fields.
        if let Some((_, input)) = signature.inputs.iter_mut().find(|(name, _)| name == "character")
            && let ValueType::Record(fields) = input
        {
            *input = ValueType::OpenView(std::mem::take(fields));
        }
    }
    signatures.push(relation_rule(service));
}

fn relation_rule(service: Option<ClanService>) -> cs_script::RuleSignature {
    use cs_script::{DefaultRule, RuleSignature, ValueType};

    let id = ValueType::int_range(0, i64::from(u32::MAX));
    RuleSignature::new(
        "clan_relation",
        &[("a", id.clone()), ("b", id)],
        ValueType::enumeration(&["none", "same", "allied", "war", "battle"]),
        DefaultRule::new(move |args| {
            let clan = |value: &Value| value.as_int().and_then(|id| u32::try_from(id).ok());
            let relation = match (args, &service) {
                ([a, b], Some(service)) => clan(a).zip(clan(b)).map(|(a, b)| service.relation(a, b)),
                _ => None,
            };
            Value::enum_name(match relation.unwrap_or(ClanRelation::None) {
                ClanRelation::None => "none",
                ClanRelation::Same => "same",
                ClanRelation::Allied => "allied",
                ClanRelation::War => "war",
                ClanRelation::Battle => "battle",
            })
        }),
    )
}

fn wire_spend(amount: u64) -> Result<i64, ClanError> {
    i64::try_from(amount).map_err(|_| ClanError::SpendAboveWireLimit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_used_wire_boundary() {
        assert_eq!(wire_spend(i64::MAX as u64), Ok(i64::MAX));
        assert_eq!(
            wire_spend(i64::MAX as u64 + 1),
            Err(ClanError::SpendAboveWireLimit)
        );
    }
}
