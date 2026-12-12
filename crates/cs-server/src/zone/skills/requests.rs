use std::time::Duration;

use cs_formats::table::Value as Cell;
use cs_proto::{
    ClassChange, ClassChangeOffer, ClassChangeOfferCode, ClassChangeQuery, ClassChangeResult,
    ClassChangeResultCode, ClassChanged, ClientMessage, EntityId, InventoryReason, InventoryUpdate, Role,
    ServerMessage, SkillPagePoints, SkillPointSpend, SkillPoints, SkillPointsReason, SkillReset,
    SkillResetCode, SkillResetResult,
};
use cs_script::Value;
use cs_storage::{CharId, Character, ItemLogKind, ItemParty};
use tokio::time::Instant;

use super::{SkillPointValues, SpendCode, skill_point_spend};
use crate::data::{NpcTalk, skills::SkillTables};
use crate::inventory::log;
use crate::login::now;
use crate::world::Stats;
use crate::zone::{Resident, Zone, ZoneError};

#[derive(Debug)]
pub(crate) enum Request {
    Spend(SkillPointSpend),
    Reset(SkillReset),
    Query(ClassChangeQuery),
    Change(ClassChange),
}

impl Request {
    pub(crate) fn from_client(message: &ClientMessage) -> Option<Self> {
        Some(match message {
            ClientMessage::SkillPointSpend(request) => Self::Spend(request.clone()),
            ClientMessage::SkillReset(request) => Self::Reset(request.clone()),
            ClientMessage::ClassChangeQuery(request) => Self::Query(request.clone()),
            ClientMessage::ClassChange(request) => Self::Change(request.clone()),
            _ => return None,
        })
    }
}

impl Zone {
    pub(in crate::zone) fn point_and_class_request(&mut self, character: CharId, request: Request) {
        let Some(player) = self.resident_in_zone(character) else {
            return;
        };
        let entity = player.spawn.id;
        match request {
            Request::Spend(request) => self.spend_skill_points(entity, request),
            Request::Reset(request) => self.reset_skills(entity, request),
            Request::Query(request) => self.send_class_offer(entity, request.npc),
            Request::Change(request) => self.change_class(entity, request),
        }
    }

    fn spend_skill_points(&mut self, entity: EntityId, request: SkillPointSpend) {
        let Some(player) = self.residents.get_mut(&entity) else {
            return;
        };
        let stats = &self.simulation.stats;
        let tables = &self.simulation.data.skills;
        if player.inventory.transfer_pending {
            player.send_skill_points(stats, tables, SkillPointsReason::Refused);
            return;
        }
        let current = SkillPointValues {
            free: stats.free_skill_points(&player.character.state),
            pages: player.character.state.skill_points.clone(),
        };
        let result = skill_point_spend(
            &player.inventory_rule_view(),
            &current,
            tables,
            request.page,
            request.points,
            |name, args| self.rules.call_override(name, args),
        );
        let reason = match result.code {
            SpendCode::Spend => {
                let state = &mut player.character.state;
                stats.set_free_skill_points(state, result.points.free);
                state.skill_points = result.points.pages;
                player.publish_skill_points(stats);
                SkillPointsReason::Spend
            }
            SpendCode::Refused => SkillPointsReason::Refused,
        };
        player.send_skill_points(stats, tables, reason);
    }

    fn reset_skills(&mut self, entity: EntityId, request: SkillReset) {
        let Some(player) = self.residents.get(&entity) else {
            return;
        };
        let stats = &self.simulation.stats;
        let character = player.inventory_rule_view();
        let args = std::slice::from_ref(&character);
        let price = self
            .rules
            .call_override("skill_reset_price", args)
            .and_then(|value| u64::try_from(value.as_int()?).ok())
            .unwrap_or_default();
        let template = self.skill_npc(player, request.npc, "skill_reset");
        let mut code = if template.is_none()
            || self
                .rules
                .call_override("skill_reset_allowed", args)
                .is_some_and(|value| value.as_str() == Some("not_allowed"))
        {
            SkillResetCode::NotAllowed
        } else if player
            .character
            .state
            .skill_points
            .values()
            .all(|&points| points == 0)
        {
            SkillResetCode::Nothing
        } else if player.character.state.money < price {
            SkillResetCode::Money
        } else if !request.query && request.price != price {
            SkillResetCode::PriceChanged
        } else {
            SkillResetCode::Ok
        };

        if !request.query && code == SkillResetCode::Ok {
            let total = self.reset_skill_total(player);
            let mut next = player.character.state.clone();
            next.money -= price;
            next.skill_points.clear();
            if !stats.set_free_skill_points(&mut next, total)
                || !self.log_skill_payment(&player.character, template, price)
            {
                code = SkillResetCode::NotAllowed;
            } else if let Some(player) = self.residents.get_mut(&entity) {
                player.character.state = next;
                player.publish_skill_points(stats);
                player.send_skill_payment();
                player.send_skill_points(stats, &self.simulation.data.skills, SkillPointsReason::Reset);
            }
        }

        if let Some(player) = self.residents.get(&entity) {
            player.output.send(
                Role::World,
                ServerMessage::SkillResetResult(SkillResetResult {
                    query: request.query,
                    code,
                    price,
                    free: stats.free_skill_points(&player.character.state),
                }),
            );
        }
    }

    pub(in crate::zone) fn send_class_offer(&mut self, entity: EntityId, npc: EntityId) {
        let Some(player) = self.residents.get(&entity) else {
            return;
        };
        let (code, classes) = if self.skill_npc(player, npc, "class_change").is_some() {
            self.class_offer(player)
        } else {
            (ClassChangeOfferCode::NotAllowed, Vec::new())
        };
        self.send_offer(entity, ClassChangeOffer { npc, code, classes });
    }

    pub(in crate::zone) fn send_script_class_offer(&mut self, entity: EntityId, npc: EntityId) {
        let Some(player) = self.residents.get(&entity) else {
            return;
        };
        let (code, classes) = self.class_offer(player);
        self.send_offer(entity, ClassChangeOffer { npc, code, classes });
    }

    /// NQS-022 (Q-1527): an event's `open { window = "class_change" }` without an NPC answers as
    /// SKS-024's query, naming no NPC. No NPC session opens. The offer stands in for the NPC
    /// check of a later `ClassChange` (SKS-024, Q-1529; see [`NpclessOffer`]).
    pub(in crate::zone) fn send_npcless_class_offer(&mut self, entity: EntityId) {
        self.send_script_class_offer(entity, no_npc());
    }

    /// Every `ClassChangeOffer` goes out here, so each one replaces a standing NPC-less offer:
    /// an NPC-less offer starts a new one, any other ends it (SKS-024, Q-1529).
    fn send_offer(&mut self, entity: EntityId, offer: ClassChangeOffer) {
        let until = self.protection_clock() + NPCLESS_OFFER_STANDS;
        let Some(player) = self.residents.get_mut(&entity) else {
            return;
        };
        player.npcless_class_offer = (offer.npc == no_npc()).then(|| NpclessOffer {
            until,
            classes: offer.classes.clone(),
        });
        player
            .output
            .send(Role::World, ServerMessage::ClassChangeOffer(offer));
    }

    fn class_offer(&self, player: &Resident) -> (ClassChangeOfferCode, Vec<u16>) {
        if let Some(offer) = self
            .rules
            .call_override("class_change_offer", &[player.inventory_rule_view()])
            .and_then(decode_class_offer)
        {
            return offer;
        }
        let mut offered = false;
        let mut classes: Vec<_> = self
            .simulation
            .data
            .skills
            .class_changes
            .iter()
            .flat_map(|rows| rows.from_class(player.character.class))
            .filter(|row| row.offered)
            .filter_map(|row| {
                offered = true;
                (row.level <= player.character.state.level)
                    .then(|| u16::try_from(row.to).ok())
                    .flatten()
            })
            .take(8)
            .collect();
        classes.sort_unstable();
        let code = if !classes.is_empty() {
            ClassChangeOfferCode::Offer
        } else if offered {
            ClassChangeOfferCode::TooLow
        } else {
            ClassChangeOfferCode::None
        };
        (code, classes)
    }

    fn change_class(&mut self, entity: EntityId, request: ClassChange) {
        let Some(player) = self.residents.get(&entity) else {
            return;
        };
        let change = self.checked_class_change(player, &request);
        let code = match change {
            Ok((template, price, pages_reset)) => {
                let mut next = player.character.clone();
                next.class = request.class;
                next.state.money -= price;
                if pages_reset {
                    let total = self.skill_points_sum(player);
                    if !self
                        .simulation
                        .stats
                        .set_free_skill_points(&mut next.state, total)
                    {
                        self.send_class_result(entity, ClassChangeResultCode::Refused);
                        return;
                    }
                    next.state.skill_points.clear();
                }
                match self.install_class(entity, next, Some((template, price)), SkillPointsReason::Class) {
                    Ok(()) => ClassChangeResultCode::Ok,
                    Err(error) => {
                        tracing::warn!(%entity, %error, "class change failed");
                        ClassChangeResultCode::Refused
                    }
                }
            }
            Err(code) => code,
        };
        self.send_class_result(entity, code);
        if code == ClassChangeResultCode::Ok {
            self.publish_class(entity);
        }
    }

    fn checked_class_change(
        &self,
        player: &Resident,
        request: &ClassChange,
    ) -> Result<(Option<u32>, u64, bool), ClassChangeResultCode> {
        use ClassChangeResultCode as Code;
        // SKS-024 (Q-1529): a request naming no NPC passes the NPC check while an NPC-less offer
        // stands; the other checks are unchanged, and inclusion is in that offer.
        let (template, standing) = if request.npc == no_npc() {
            let now = self.protection_clock();
            let standing = player
                .npcless_class_offer
                .as_ref()
                .filter(|offer| offer.until > now && skill_services_usable(player))
                .ok_or(Code::NotAllowed)?;
            (None, Some(standing))
        } else {
            let template = self
                .skill_npc(player, request.npc, "class_change")
                .ok_or(Code::NotAllowed)?;
            (Some(template), None)
        };
        let row = self
            .simulation
            .data
            .skills
            .class_changes
            .as_ref()
            .and_then(|rows| rows.get(player.character.class, request.class))
            .filter(|row| row.offered)
            .ok_or(Code::NotAllowed)?;
        if player.character.state.level < row.level {
            return Err(Code::TooLow);
        }
        let included = match standing {
            Some(offer) => offer.classes.contains(&request.class),
            None => self.class_offer(player).1.contains(&request.class),
        };
        if !included {
            return Err(Code::NotAllowed);
        }
        if player.character.state.money < row.money {
            return Err(Code::Money);
        }
        match self
            .rules
            .call_override(
                "class_change_allowed",
                &[player.inventory_rule_view(), Value::Int(request.class.into())],
            )
            .as_ref()
            .and_then(Value::as_str)
        {
            Some("money") => Err(Code::Money),
            Some("too_low") => Err(Code::TooLow),
            Some("not_allowed") => Err(Code::NotAllowed),
            Some("refused") => Err(Code::Refused),
            _ => Ok((template, row.money, row.pages_reset)),
        }
    }

    fn skill_npc(&self, player: &Resident, id: EntityId, action: &str) -> Option<u32> {
        if !skill_services_usable(player) || !self.npc_in_range(player, id) {
            return None;
        }
        let npc = self.npcs.entities.get(&id)?;
        // Q-1749: the NPC's talk and menu follow its effective type.
        let definition = self.simulation.data.npc(self.routing_template(id)?)?;
        if action == "class_change" && definition.combat.talk == NpcTalk::ClassChange {
            return Some(npc.template);
        }
        let menu = self
            .simulation
            .data
            .npc_menus
            .as_ref()?
            .get(u32::from(definition.combat.menu?))?;
        let Some(Cell::List(choices)) = menu.get("choices") else {
            return None;
        };
        choices
            .into_iter()
            .any(|choice| {
                let field = |key| {
                    choice
                        .record_fields()?
                        .find(|(name, _)| *name == key)
                        .map(|(_, value)| value)
                };
                field("shown") == Some(&Cell::Bool(true))
                    && field("enabled") == Some(&Cell::Bool(true))
                    && matches!(field("action"), Some(Cell::Enum { name, .. }) if *name == action)
            })
            .then_some(npc.template)
    }

    fn skill_points_sum(&self, player: &Resident) -> u16 {
        player.character.state.skill_points.values().copied().fold(
            self.simulation.stats.free_skill_points(&player.character.state),
            u16::saturating_add,
        )
    }

    pub(in crate::zone) fn reset_skill_total(&self, player: &Resident) -> u16 {
        self.rules
            .call_override("skill_points_total", &[player.inventory_rule_view()])
            .and_then(|value| u16::try_from(value.as_int()?).ok())
            .unwrap_or_else(|| self.skill_points_sum(player))
    }

    pub(in crate::zone) fn log_skill_payment(
        &self,
        character: &Character,
        template: Option<u32>,
        price: u64,
    ) -> bool {
        let mut row = log(character, ItemLogKind::Skill, None, price, false, now());
        row.to = template.map(ItemParty::Npc);
        self.simulation
            .storage
            .append_item_log(vec![row])
            .inspect_err(|error| tracing::warn!(%error, "could not queue skill payment log"))
            .is_ok()
    }

    pub(in crate::zone) fn install_class(
        &mut self,
        entity: EntityId,
        next: Character,
        payment: Option<(Option<u32>, u64)>,
        reason: SkillPointsReason,
    ) -> Result<(), ZoneError> {
        let player = self.residents.get(&entity).ok_or(ZoneError::GmPlayer)?;
        let stats = &self.simulation.stats;
        let view = stats
            .live_view(
                &next,
                entity,
                player.spawn.form,
                player.spawn.state,
                &self.rules,
                &player.status_effects,
            )
            .map_err(|_| ZoneError::GmArgument("could not derive stats for that class"))?;
        if let Some((template, price)) = payment
            && !self.log_skill_payment(&player.character, template, price)
        {
            return Err(ZoneError::GmArgument("could not log the class change payment"));
        }
        let player = self.residents.get_mut(&entity).ok_or(ZoneError::GmPlayer)?;
        player.character = next;
        player.install_stats(view);
        if let Some(looks) = player.spawn.player.as_mut() {
            looks.class = player.character.class;
        }
        player.publish_snapshot();
        if payment.is_some() {
            player.send_skill_payment();
        }
        player.send_skill_points(stats, &self.simulation.data.skills, reason);
        player.send_stats();
        Ok(())
    }

    fn send_class_result(&self, entity: EntityId, code: ClassChangeResultCode) {
        if let Some(player) = self.residents.get(&entity) {
            player.output.send(
                Role::World,
                ServerMessage::ClassChangeResult(ClassChangeResult {
                    code,
                    class: player.character.class,
                }),
            );
        }
    }

    pub(in crate::zone) fn publish_class(&self, entity: EntityId) {
        if let Some(player) = self.residents.get(&entity) {
            let message = ServerMessage::ClassChanged(ClassChanged {
                id: entity,
                class: player.character.class,
            });
            player.output.send(Role::World, message.clone());
            self.send_entity_update(entity, &self.neighbours(entity), &message);
        }
    }
}

fn decode_class_offer(value: Value) -> Option<(ClassChangeOfferCode, Vec<u16>)> {
    let kind = value.field("kind")?;
    let kind = kind.as_str()?;
    let classes = match value.field("classes") {
        Some(Value::List(classes)) => classes
            .iter()
            .map(|value| u16::try_from(value.as_int()?).ok())
            .collect::<Option<Vec<_>>>()?,
        _ => Vec::new(),
    };
    if !cs_profile::rules::check_class_change_offer_shape(kind, Some(&classes)) {
        return None;
    }
    let code = match kind {
        "offer" => ClassChangeOfferCode::Offer,
        "too_low" => ClassChangeOfferCode::TooLow,
        "none" => ClassChangeOfferCode::None,
        "not_allowed" => ClassChangeOfferCode::NotAllowed,
        _ => return None,
    };
    Some((code, classes))
}

pub(super) fn skill_points_message(
    character: &Character,
    stats: &Stats,
    tables: &SkillTables,
    reason: SkillPointsReason,
) -> ServerMessage {
    let pages = (1..=15)
        .filter_map(|page| {
            let points = character
                .state
                .skill_points
                .get(&page)
                .copied()
                .unwrap_or_default();
            (points != 0
                || tables
                    .page(page)
                    .is_some_and(|row| row.classes.iter().any(|class| class == character.class)))
            .then_some(SkillPagePoints { page, points })
        })
        .collect();
    ServerMessage::SkillPoints(SkillPoints {
        reason,
        free: stats.free_skill_points(&character.state),
        pages,
    })
}

impl Resident {
    pub(in crate::zone) fn send_skill_points(
        &self,
        stats: &Stats,
        tables: &SkillTables,
        reason: SkillPointsReason,
    ) {
        self.output.send(
            Role::World,
            skill_points_message(&self.character, stats, tables, reason),
        );
    }

    pub(in crate::zone) fn publish_skill_points(&mut self, stats: &Stats) {
        stats.refresh_point_stats(&self.character, &mut self.rule_stats, &mut self.stats);
        self.publish_snapshot();
    }

    fn send_skill_payment(&mut self) {
        let money = self.character.state.money;
        self.inventory.summary.money = money;
        self.output.send(
            Role::World,
            ServerMessage::InventoryUpdate(InventoryUpdate {
                reason: InventoryReason::Skill,
                changes: Vec::new(),
                money: Some(money),
                weight: None,
                areas: None,
                notice: None,
            }),
        );
    }
}

/// `ClassChangeOffer.npc` 0 is the defined "none", an NPC-less offer (specs/32 0x081A, SKS-024;
/// Q-1529). Entity IDs start at 1, so 0 names no entity. A `ClassChange` naming it asks under a
/// standing NPC-less offer.
fn no_npc() -> EntityId {
    0
}

/// How long an NPC-less offer stands at most (SKS-024, Q-1529).
const NPCLESS_OFFER_STANDS: Duration = Duration::from_secs(300);

/// An NPC-less class-change offer (SKS-024, Q-1529): it stands in for the NPC check of a
/// `ClassChange` until the next offer, a zone change, logout or 300 s, whichever is first. The
/// next offer replaces it ([`Zone::send_offer`]); a zone change or logout drops the resident
/// that holds it; `until` ends it on the zone's clock.
#[derive(Debug)]
pub(in crate::zone) struct NpclessOffer {
    until: Instant,
    /// The classes that offer listed: a request must be included in that offer.
    classes: Vec<u16>,
}

/// SKS-024's living check and ISV-060's trade and transfer checks, shared by NPC-backed requests
/// and those under an NPC-less offer.
fn skill_services_usable(player: &Resident) -> bool {
    player.alive() && !player.inventory.trading() && !player.inventory.transfer_pending
}
