//! Castle content, ownership, and transactions shared by siege and administration.

use std::{collections::BTreeMap, sync::Arc};

use cs_formats::table::{Table, Value};

use cs_proto::{
    CastleOwner, EntityId, EntityStanding, ServerMessage, SiegeOpen, SiegeWindow, Standing, WkcCode,
};
use cs_storage::{
    CharId, WarPhase, WorldId, ZoneId,
    castles::{Castle, CastleCommit},
};
use serde::Deserialize;

use crate::{clans::api::ClanService, content::ContentError, zone::Simulation};

use super::{
    Context, Error, State, Wars, World,
    data::{self, Kind, Objective, ObjectiveKind, toml_value},
};

#[derive(Default)]
pub(super) struct Settings {
    pub(super) definitions: BTreeMap<u8, Definition>,
    pub(super) war_castles: BTreeMap<u16, u8>,
    pub(super) assault: bool,
    strip_cloak: bool,
    pub(super) hostility: Option<u8>,
}

#[derive(Debug, Deserialize)]
pub(super) struct Definition {
    pub id: u8,
    pub name: String,
    pub war: u16,
    pub objective: Option<u8>,
    #[serde(default)]
    pub towns: Vec<Vec<ZoneId>>,
    #[serde(default)]
    pub fee: u64,
    pub challengers: u8,
    pub rate_max: u8,
    pub tax_max: u64,
    pub fee_step: u64,
    pub rate_default: u8,
    pub fee_zones: Vec<ZoneId>,
}

impl Settings {
    pub(super) fn load(
        profile: &cs_profile::Profile,
        tables: &BTreeMap<String, Arc<Table>>,
        wars: &BTreeMap<u16, data::Definition>,
        objectives: &BTreeMap<u16, BTreeMap<u8, Objective>>,
    ) -> Result<Self, ContentError> {
        let mut settings = Self {
            assault: profile.bool("castle.assault").unwrap_or(false),
            strip_cloak: profile.bool("castle.strip_cloak").unwrap_or(false),
            hostility: tables
                .get("hostility")
                .iter()
                .flat_map(|table| table.rows())
                .find_map(|row| {
                    matches!(
                        row.get("players"),
                        Some(Value::Enum {
                            name: "not_alliance",
                            ..
                        })
                    )
                    .then(|| super::data::key(row))
                    .flatten()
                }),
            ..Self::default()
        };
        for war in wars.values().filter(|war| war.kind == Kind::Siege) {
            if war.max_minutes == 0 {
                return Err(ContentError::Profile(format!(
                    "siege war {} requires max_minutes",
                    war.id
                )));
            }
        }
        for value in profile.list("castle.definitions").unwrap_or_default() {
            let castle: Definition = toml_value(value)
                .try_into()
                .map_err(|error| ContentError::Profile(format!("castle.definitions: {error}")))?;
            let invalid =
                |field: &str| ContentError::Profile(format!("castle {}: invalid {field}", castle.id));
            let war = wars
                .get(&castle.war)
                .filter(|war| war.kind == Kind::Siege)
                .ok_or_else(|| invalid("siege war"))?;
            if castle.objective.is_some_and(|index| {
                objectives
                    .get(&war.id)
                    .and_then(|rows| rows.get(&index))
                    .is_none_or(|row| row.kind != ObjectiveKind::Monument || !war.zones.contains(&row.zone))
            }) {
                return Err(invalid("monument index"));
            }
            if castle.rate_default > castle.rate_max || castle.fee_step == 0 {
                return Err(invalid("rate_default or fee_step"));
            }
            if war
                .zones
                .iter()
                .chain(castle.towns.iter().flatten())
                .chain(&castle.fee_zones)
                .any(|&zone| {
                    tables
                        .get("zones")
                        .and_then(|table| table.get(u32::from(zone)))
                        .is_none()
                })
            {
                return Err(invalid("zone"));
            }
            // WAR-106: Each siege war has one castle, roster, and holder.
            if settings.war_castles.insert(castle.war, castle.id).is_some()
                || settings.definitions.contains_key(&castle.id)
            {
                return Err(invalid("duplicate castle or siege war"));
            }
            settings.definitions.insert(castle.id, castle);
        }
        Ok(settings)
    }
}

impl Definition {
    fn defaults(&self) -> Castle {
        Castle {
            id: self.id,
            rates: vec![self.rate_default; self.towns.len()],
            ..Castle::default()
        }
    }

    pub(super) fn state(&self, state: &State) -> Castle {
        state
            .castles
            .get(&self.id)
            .cloned()
            .unwrap_or_else(|| self.defaults())
    }
}

impl Wars {
    pub(super) async fn restore_castles(&self, ctx: &Context<'_>, world: &World) -> Result<(), Error> {
        if !self.data.castles.definitions.is_empty() {
            let rows = ctx.storage.castles(ctx.world)?.await?;
            let mut state = world.state();
            for mut row in rows {
                if let Some(castle) = self.data.castles.definitions.get(&row.id) {
                    row.rates.resize(castle.towns.len(), castle.rate_default);
                    for rate in &mut row.rates {
                        *rate = (*rate).min(castle.rate_max);
                    }
                    state.castles.insert(row.id, row);
                }
            }
        }
        Ok(())
    }

    pub(super) fn castle_for_war(&self, war: u16) -> Option<&Definition> {
        self.data
            .castles
            .definitions
            .get(self.data.castles.war_castles.get(&war)?)
    }

    fn castle_has_zone(&self, state: &State, castle: &Definition, zone: ZoneId) -> bool {
        castle.towns.iter().any(|town| town.contains(&zone))
            || self.data.definitions.get(&castle.war).is_some_and(|war| {
                state
                    .instance(war.id)
                    .map_or(war, |row| self.active_definition(war, row))
                    .zones
                    .contains(&zone)
            })
    }

    pub(crate) fn is_castle_monument(&self, war: u16, index: u8) -> bool {
        self.castle_for_war(war)
            .is_some_and(|castle| castle.objective == Some(index))
    }

    pub(crate) fn castle_monument_location(&self, war: u16) -> Option<(ZoneId, u32)> {
        let castle = self.castle_for_war(war)?;
        let row = self.data.objectives.get(&war)?.get(&castle.objective?)?;
        Some((row.zone, row.link))
    }

    fn monument_holder(&self, state: &State, castle: &Definition) -> Option<Option<u32>> {
        let war = state
            .instance(castle.war)
            .filter(|row| row.state == WarPhase::Open)?;
        Some(
            war.progress
                .siege_holder
                .or_else(|| state.castles.get(&castle.id)?.owner),
        )
    }

    pub(crate) fn castle_monument_opposed(
        &self,
        character: &cs_storage::Character,
        zone: ZoneId,
        link: u32,
        clans: Option<&ClanService>,
    ) -> Option<bool> {
        let state = self.worlds.get(&character.world)?.state();
        let war = self.open_in(&state, zone)?;
        if self.castle_monument_location(war.id)? != (zone, link) {
            return None;
        }
        let holder = self.monument_holder(&state, self.castle_for_war(war.id)?)?;
        drop(state);
        Some(monument_opposed(holder, clans, character.id))
    }

    pub(super) async fn refresh_siege_standings(&self, ctx: &Context<'_>, war: u16, clear: bool) {
        if let Some((zone, _)) = self.castle_monument_location(war)
            && let Some(handle) = ctx.simulation.zone(ctx.world, zone)
            && let Err(error) = handle.refresh_siege_standings(war, clear).await
        {
            tracing::warn!(war, zone, %error, "siege monument standing update could not reach zone");
        }
    }

    pub(crate) fn broadcast_siege_standings(
        &self,
        simulation: &Simulation,
        world: WorldId,
        war: u16,
        monuments: &[EntityId],
        clear: bool,
    ) {
        let Some(castle) = self.castle_for_war(war) else {
            return;
        };
        let Some(realm) = self.worlds.get(&world) else {
            return;
        };
        let holder = if clear {
            None
        } else {
            let state = realm.state();
            let Some((zone, _)) = self.castle_monument_location(war) else {
                return;
            };
            if self
                .open_in(&state, zone)
                .is_none_or(|definition| definition.id != war)
            {
                return;
            }
            let Some(holder) = self.monument_holder(&state, castle) else {
                return;
            };
            Some(holder)
        };
        let clans = simulation.clans(world);
        for player in simulation.world_sessions(world).into_iter().filter(|player| {
            player
                .resident_zone()
                .is_some_and(|zone| self.castle_has_zone(&realm.state(), castle, zone))
        }) {
            let opposed = holder.map(|holder| monument_opposed(holder, clans, player.char_id));
            for &monument in monuments {
                player.send_war(monument_standing(monument, opposed));
            }
        }
    }

    pub(crate) fn siege_open_in(&self, world: WorldId, zone: ZoneId) -> bool {
        self.worlds
            .get(&world)
            .and_then(|world| self.open_in(&world.state(), zone))
            .is_some_and(|war| war.kind == Kind::Siege)
    }

    pub(crate) fn castle_at_npc(&self, world: WorldId, zone: ZoneId, arg: u32) -> Option<u8> {
        // WAR-106: A nonzero menu arg selects the castle. Otherwise use the unique local or realm castle.
        let castles = &self.data.castles.definitions;
        if arg != 0 {
            return u8::try_from(arg).ok().filter(|id| castles.contains_key(id));
        }
        let state = self.worlds.get(&world)?.state();
        let mut local = castles
            .values()
            .filter(|castle| self.castle_has_zone(&state, castle, zone));
        match (local.next(), local.next()) {
            (Some(castle), None) => Some(castle.id),
            (None, _) if castles.len() == 1 => castles.keys().next().copied(),
            _ => None,
        }
    }

    pub(crate) fn castle_open(
        &self,
        world: WorldId,
        npc: EntityId,
        id: u8,
        window: SiegeWindow,
        chief_clan: Option<u32>,
    ) -> Option<ServerMessage> {
        let castle = self.data.castles.definitions.get(&id)?;
        let realm = self.worlds.get(&world)?;
        let tax = (window == SiegeWindow::Administration)
            .then(|| {
                let current = castle.state(&realm.state());
                chief_clan
                    .filter(|&clan| current.owner == Some(clan))
                    .map(|_| current.collected)
            })
            .flatten();
        Some(ServerMessage::SiegeOpen(SiegeOpen {
            npc,
            window,
            castle: id,
            tax,
        }))
    }

    pub(crate) fn castle_owners(
        &self,
        simulation: &Simulation,
        world: WorldId,
        zone: ZoneId,
        send: impl Fn(ServerMessage) -> bool,
    ) -> bool {
        let Some(realm) = self.worlds.get(&world) else {
            return true;
        };
        let clans = simulation.clans(world);
        self.data.castles.definitions.values().all(|castle| {
            let state = realm.state();
            if !self.castle_has_zone(&state, castle, zone) {
                return true;
            }
            let owner = state.castles.get(&castle.id).and_then(|row| row.owner);
            drop(state);
            send(owner_message(castle.id, owner, clans))
        })
    }

    pub(super) async fn set_castle_owner(
        &self,
        ctx: &Context<'_>,
        world: &World,
        castle: &Definition,
        owner: u32,
    ) -> Result<(), Error> {
        let guard = world.castle_writer.lock().await;
        let mut state = castle.state(&world.state());
        if state.owner == Some(owner) {
            return Ok(());
        }
        let previous = state.owner.replace(owner);
        state.rates.fill(castle.rate_default);
        let clans = ctx.simulation.clans(ctx.world);
        let strip = if self.data.castles.strip_cloak
            && let (Some(previous), Some(clans)) = (previous, clans)
            && !world
                .state()
                .castles
                .values()
                .any(|row| row.id != castle.id && row.owner == Some(previous))
        {
            clans
                .reserve_cloak_strip(previous, |cloak| self.data.cloaks.owner_only(cloak))?
                .map(|plan| (clans.clone(), plan))
        } else {
            None
        };
        let commit = CastleCommit {
            world: ctx.world,
            castles: vec![state.clone()],
            clan: strip.as_ref().and_then(|(_, plan)| plan.change().cloned()),
            ..CastleCommit::default()
        };
        super::points::finish_award(ctx.storage.commit_castle(commit), strip).await?;
        world.state().castles.insert(castle.id, state);
        drop(guard);
        self.broadcast(ctx, owner_message(castle.id, Some(owner), clans), |_| true);
        self.castle_rates_changed(ctx.simulation, castle.id).await;
        self.refresh_siege_standings(ctx, castle.war, false).await;
        Ok(())
    }

    pub(crate) async fn gm_castle_owner(
        &self,
        ctx: &Context<'_>,
        id: u8,
        name: &str,
    ) -> Result<WkcCode, Error> {
        let Some((castle, world, clan)) = self
            .data
            .castles
            .definitions
            .get(&id)
            .zip(self.worlds.get(&ctx.world))
            .and_then(|(castle, world)| {
                Some((
                    castle,
                    world,
                    ctx.simulation.clans(ctx.world)?.admin_clan_id(name)?,
                ))
            })
        else {
            return Ok(WkcCode::NotFound);
        };
        self.set_castle_owner(ctx, world, castle, clan).await?;
        Ok(WkcCode::Ok)
    }
}

fn monument_opposed(holder: Option<u32>, clans: Option<&ClanService>, viewer: CharId) -> bool {
    // WAR-106: Use the holding or defending alliance so same-nation rivals can attack.
    !clans.is_some_and(|clans| {
        clans
            .membership(viewer)
            .is_some_and(|member| super::siege::defends(clans, member.clan, holder))
    })
}

pub(crate) fn monument_standing(id: EntityId, opposed: Option<bool>) -> ServerMessage {
    // WAR-106: These bits describe only this monument and this recipient.
    let flags = opposed.map_or(0, |opposed| (1 << 3) | (u8::from(opposed) << 4));
    ServerMessage::EntityStanding(EntityStanding {
        id,
        standing: Standing { title: 0, flags },
    })
}

fn owner_message(castle: u8, owner: Option<u32>, clans: Option<&ClanService>) -> ServerMessage {
    ServerMessage::CastleOwner(CastleOwner {
        castle,
        owner: owner
            .and_then(|owner| clans?.siege_clan(owner))
            .map(|clan| clan.clan),
    })
}

impl Wars {
    fn fees(
        &self,
        state: &State,
        clans: Option<&ClanService>,
        character: &cs_storage::Character,
        zone: ZoneId,
    ) -> Vec<(u64, Castle)> {
        if character.state.zone == zone {
            return Vec::new();
        }
        let clan = clans.and_then(|clans| clans.membership(character.id));
        self.data
            .castles
            .definitions
            .values()
            .filter(|castle| castle.fee_zones.contains(&zone))
            .filter_map(|castle| {
                let mut row = castle.state(state);
                if row.fee == 0
                    || clans
                        .zip(clan)
                        .is_some_and(|(clans, member)| super::siege::defends(clans, member.clan, row.owner))
                {
                    return None;
                }
                row.collected = row.collected.saturating_add(row.fee).min(castle.tax_max);
                Some((row.fee, row))
            })
            .collect()
    }

    pub(crate) fn check_castle_fee(
        &self,
        clans: Option<&ClanService>,
        character: &cs_storage::Character,
        zone: ZoneId,
        money: u64,
    ) -> Result<(), super::EntryRefusal> {
        if self.castle_fee_zone(zone)
            && let Some(world) = self.worlds.get(&character.world)
        {
            let fees = self.fees(&world.state(), clans, character, zone);
            if fees
                .iter()
                .try_fold(money, |left, (fee, _)| left.checked_sub(*fee))
                .is_none()
            {
                return Err(fee_refusal());
            }
        }
        Ok(())
    }

    pub(crate) fn castle_fee_zone(&self, zone: ZoneId) -> bool {
        self.data
            .castles
            .definitions
            .values()
            .any(|castle| castle.fee_zones.contains(&zone))
    }

    /// WAR-103 (Q-2398): the entry fee checked with a zone change's other checks, before anything
    /// is written or ended: `not_enough_money` when the carried money, less `warp_charge`, does
    /// not cover the fees of the destination's castles. Nothing is paid here; the change pays
    /// last with [`Self::pay_castle_entry`], which checks again.
    pub(crate) fn check_castle_entry(
        &self,
        clans: Option<&ClanService>,
        character: &cs_storage::Character,
        destination: ZoneId,
        warp_charge: Option<u64>,
    ) -> Result<(), WkcCode> {
        if !self.castle_fee_zone(destination) {
            return Ok(());
        }
        let Some(world) = self.worlds.get(&character.world) else {
            return Ok(());
        };
        let fees = self.fees(&world.state(), clans, character, destination);
        entry_balance(character.state.money, warp_charge, &fees).map(drop)
    }

    /// WAR-103: pays the entry fee (and a castle warp's charge) once every check of the zone change
    /// has passed (Q-2398: after the familiar's dismissal is recorded). The fee is checked again
    /// under the castle writer: money no longer enough by then refuses `not_enough_money`.
    /// ISV-110 (Q-2417): in the same write as the payment, each castle's fee has its own `war`
    /// row, from the character to the castle, and a warp's charge its `fee` row.
    pub(crate) async fn pay_castle_entry(
        &self,
        storage: &cs_storage::StorageHandle,
        clans: Option<&ClanService>,
        character: &cs_storage::Character,
        destination: crate::zone::Placement,
        warp_charge: Option<u64>,
        familiar_area: Option<u8>,
    ) -> Result<Option<u64>, WkcCode> {
        if !self.castle_fee_zone(destination.zone) {
            return Ok(None);
        }
        let Some(world) = self.worlds.get(&character.world) else {
            return Ok(None);
        };
        let _guard = world.castle_writer.lock().await;
        let fees = self.fees(&world.state(), clans, character, destination.zone);
        if fees.is_empty() && warp_charge.is_none() {
            return Ok(None);
        }
        let balance = entry_balance(character.state.money, warp_charge, &fees)?;
        let now = self.wall_time();
        let charge = warp_charge.filter(|&charge| charge != 0).map(|charge| {
            crate::inventory::log(character, cs_storage::ItemLogKind::Fee, None, charge, false, now)
        });
        let entry = fees.iter().map(|(fee, castle)| cs_storage::ItemLogEntry {
            to: Some(cs_storage::ItemParty::Castle(castle.id)),
            ..crate::inventory::log(character, cs_storage::ItemLogKind::War, None, *fee, false, now)
        });
        let item_log = charge.into_iter().chain(entry).collect();
        let rows: Vec<_> = fees.into_iter().map(|(_, row)| row).collect();
        let commit = CastleCommit {
            world: character.world,
            castles: rows.clone(),
            item_log,
            money: Some(cs_storage::castles::MoneyChange {
                character: character.id,
                revision: character.state.item_revision,
                money: balance,
                arrival: Some((destination.zone, destination.position, destination.heading)),
                pending: crate::zone::pending_state(character, familiar_area),
            }),
            ..CastleCommit::default()
        };
        storage
            .commit_castle(commit)
            .map_err(super::siege::storage_failed)?
            .await
            .map_err(super::siege::storage_failed)?;
        let mut state = world.state();
        state.castles.extend(rows.into_iter().map(|row| (row.id, row)));
        Ok(Some(balance))
    }

    pub(super) fn castle_rate(&self, world: WorldId, castle: u8, town: u8, zone: ZoneId) -> Option<u8> {
        if castle == 0 {
            return None;
        }
        let castle = self.data.castles.definitions.get(&castle)?;
        let state = self.worlds.get(&world)?.state();
        let index = usize::from(town);
        if !castle.towns.get(index)?.contains(&zone) {
            return None;
        }
        Some(
            state
                .castles
                .get(&castle.id)
                .and_then(|row| row.rates.get(index).copied())
                .unwrap_or(castle.rate_default),
        )
    }

    pub(crate) async fn castle_rates_changed(&self, simulation: &Simulation, castle: u8) {
        for (&zone, data) in &self.data.zones {
            if castle != 0 && data.tax_castle == castle {
                simulation.rules_changed(zone).await;
            }
        }
    }
}

/// What `money` leaves after a castle warp's charge and every castle's entry fee, or
/// `not_enough_money` (WAR-103).
fn entry_balance(money: u64, warp_charge: Option<u64>, fees: &[(u64, Castle)]) -> Result<u64, WkcCode> {
    let available = money
        .checked_sub(warp_charge.unwrap_or_default())
        .ok_or(WkcCode::NotEnoughMoney)?;
    fees.iter()
        .try_fold(available, |left, (fee, _)| left.checked_sub(*fee))
        .ok_or(WkcCode::NotEnoughMoney)
}

pub(crate) fn fee_refusal() -> super::EntryRefusal {
    super::EntryRefusal {
        code: WkcCode::NotEnoughMoney,
        kind: Kind::Siege,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::war::{
        Settings as WarSettings,
        tests::{definition, instance},
    };

    #[test]
    fn q_1191_castle_zones_follow_the_vote_and_keep_towns() {
        let castle: Definition = toml::from_str(
            r#"
            id = 1
            name = "war.castle"
            war = 7
            towns = [[5]]
            challengers = 1
            rate_max = 20
            tax_max = 100
            fee_step = 1
            rate_default = 0
            fee_zones = []
        "#,
        )
        .unwrap();
        let mut base = definition();
        base.kind = Kind::Siege;
        let mut voted = base.clone();
        voted.zones = vec![4, 3];
        let wars = Wars::with_worlds(
            data::Data {
                definitions: BTreeMap::from([(7, base)]),
                voted_definitions: BTreeMap::from([(4, voted)]),
                ..Default::default()
            },
            WarSettings::default(),
            [1],
        );
        let mut state = wars.worlds[&1].state();
        let zones = |state: &State| {
            (2..=5)
                .filter(|&zone| wars.castle_has_zone(state, &castle, zone))
                .collect::<Vec<_>>()
        };
        assert_eq!(zones(&state), [2, 3, 5]);
        for phase in [WarPhase::Open, WarPhase::Closed] {
            let mut row = instance(phase);
            row.progress.first_zone = Some(4);
            state.set_instance(row);
            assert_eq!(zones(&state), [3, 4, 5]);
        }
    }
}
