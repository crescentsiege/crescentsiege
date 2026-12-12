mod party;
mod requests;
mod roll;

use std::collections::{BTreeMap, BTreeSet, HashMap};

use cs_profile::Profile;
use cs_proto::{
    EntityDespawnReason, EntityId, EntityKind, EntitySpawn, LootAvailable, LootCloseReason, LootContents,
    LootEntry, Role, ServerMessage,
};
use cs_script::{Rng, Value};
use cs_storage::{CharId, ItemInstance, ItemLogEntry, ItemLogKind, ItemParty};
use tracing::{info, warn};

use crate::inventory::{InventoryProfile, ItemError, ItemOutcome, column, initial_item};
use crate::login::now;

use super::{Resident, Zone, ZoneError, npc::navigation::distance};

pub(in crate::zone) use party::Party;
pub(crate) use requests::Request;
pub(crate) use roll::DropTables;
pub(super) use roll::GrantContext;

/// ISV-151: the most bundles a zone holds, and so the upper bound of `ground.max_bundles`.
const MAX_BUNDLES_PER_ZONE: usize = 20_000;
/// ISV-051 (Q-1694): `ground.max_bundles` when the profile leaves it out.
const DEFAULT_MAX_BUNDLES: usize = 1_000;

#[derive(Debug)]
pub(super) struct Settings {
    look: u32,
    bundle_max: usize,
    /// ISV-051 (Q-1694): `ground.max_bundles`, 1 to [`MAX_BUNDLES_PER_ZONE`].
    max_bundles: usize,
    lifetime: u32,
    with_corpse: bool,
    owner_time: u32,
    party_sees: bool,
    open_range: f64,
    party_range: f64,
    /// ISV-053 (Q-1440): `ground.party_range_from` `taker` measures the party range from the taker.
    party_range_from_taker: bool,
    player_drop: bool,
    drop_owner_time: u32,
}

impl Settings {
    pub(super) fn load(profile: &Profile) -> Self {
        let integer = |key, default| {
            profile
                .int(key)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(default)
        };
        Self {
            look: integer("ground.look", 0),
            bundle_max: integer("ground.bundle_max", 8) as usize,
            max_bundles: profile
                .int("ground.max_bundles")
                .and_then(|n| usize::try_from(n).ok())
                .unwrap_or(DEFAULT_MAX_BUNDLES)
                .clamp(1, MAX_BUNDLES_PER_ZONE),
            lifetime: integer("ground.lifetime", 180),
            with_corpse: profile.bool("ground.with_corpse").unwrap_or(false),
            owner_time: integer("ground.owner_time", 60),
            party_sees: profile.bool("ground.party_sees").unwrap_or(true),
            open_range: profile.float("ground.open_range").unwrap_or(6.0),
            party_range: profile.float("ground.party_range").unwrap_or(50.0),
            party_range_from_taker: profile.str("ground.party_range_from") == Some("taker"),
            player_drop: profile.bool("ground.player_drop").unwrap_or(false),
            drop_owner_time: integer("ground.drop_owner_time", 10),
        }
    }
}

#[derive(Default)]
pub(super) struct Ground {
    /// Keyed by entity ID, which a zone allocates in increasing order and never reuses: the
    /// first bundle is the oldest, whatever the lifetimes (ISV-051, Q-1694).
    bundles: BTreeMap<EntityId, Bundle>,
    claims: BTreeSet<(u64, EntityId)>,
    expiries: BTreeSet<(u64, EntityId)>,
    corpses: BTreeMap<EntityId, EntityId>,
    membership_version: u64,
    membership: HashMap<CharId, u32>,
    invalid_owners: u32,
}

impl Ground {
    /// ISV-051 (Q-1694): the bundles to expire, oldest first, before one more is created in a
    /// zone that holds at most `cap`, whatever their claims. Usually none or one; more only when
    /// the zone holds more than `cap` already. O(log n) per bundle named.
    fn over_cap(&self, cap: usize) -> Vec<EntityId> {
        let excess = (self.bundles.len() + 1).saturating_sub(cap.max(1));
        self.bundles.keys().take(excess).copied().collect()
    }

    fn insert(&mut self, bundle: Bundle) {
        let id = bundle.id;
        if let Some(corpse) = bundle.corpse {
            self.corpses.insert(corpse, id);
        }
        if let Some(until) = bundle.claim_until {
            self.claims.insert((until, id));
        }
        self.expiries.insert((bundle.expires, id));
        self.bundles.insert(id, bundle);
    }

    fn remove(&mut self, id: EntityId) -> Option<Bundle> {
        let bundle = self.bundles.remove(&id)?;
        if let Some(corpse) = bundle.corpse {
            self.corpses.remove(&corpse);
        }
        if let Some(until) = bundle.claim_until {
            self.claims.remove(&(until, id));
        }
        self.expiries.remove(&(bundle.expires, id));
        Some(bundle)
    }

    fn release_claim(&mut self, id: EntityId) {
        if let Some(bundle) = self.bundles.get_mut(&id) {
            bundle.owner = None;
            bundle.claim_until = None;
        }
    }

    pub(super) fn seal_locations<'a>(
        &'a self,
        serials: &'a BTreeSet<u64>,
    ) -> impl Iterator<Item = (u64, EntityId)> + 'a {
        self.bundles.iter().flat_map(move |(&bundle, contents)| {
            contents
                .entries
                .values()
                .filter_map(move |item| serials.contains(&item.serial).then_some((item.serial, bundle)))
        })
    }
}

pub(super) struct Bundle {
    id: EntityId,
    position: [f32; 3],
    corpse: Option<EntityId>,
    owner: Option<Owner>,
    claim_until: Option<u64>,
    expires: u64,
    entries: BTreeMap<u8, ItemInstance>,
    familiar: Option<cs_storage::FamiliarRecord>,
    money: u64,
}

enum Owner {
    Character(CharId),
    /// ISV-101 fixes ownership at death. ISV-051 can additionally share sight through current parties.
    Party(BTreeSet<CharId>),
}

impl Owner {
    fn visible_to(&self, viewer: CharId, parties: &HashMap<CharId, u32>, party_sees: bool) -> bool {
        let viewer_party = party_sees.then(|| parties.get(&viewer)).flatten();
        let shares_party = |owner| viewer_party.is_some_and(|party| parties.get(owner) == Some(party));
        match self {
            Self::Character(owner) => viewer == *owner || shares_party(owner),
            Self::Party(owners) => owners.contains(&viewer) || owners.iter().any(shares_party),
        }
    }
}

impl Bundle {
    fn contents(&self) -> ServerMessage {
        ServerMessage::LootContents(LootContents {
            bundle: self.id,
            money: self.money,
            entries: self
                .entries
                .iter()
                .map(|(&index, item)| LootEntry {
                    index,
                    item: item.item,
                    count: item.count,
                })
                .collect(),
        })
    }

    fn empty(&self) -> bool {
        self.entries.is_empty() && self.money == 0
    }
}

pub(in crate::zone) struct DeathSnapshot {
    pub(in crate::zone) experience: super::rules::ExperienceInput,
    pub(in crate::zone) parties: Vec<Party>,
}

impl DeathSnapshot {
    fn owner(&self, result: &Value, zone: &Zone) -> Option<(Value, Owner)> {
        let kind = result.field("kind")?;
        let id = result.field("id")?;
        let Value::List(entries) = &self.experience.damage_list else {
            return None;
        };
        let (representative, owner) = match kind.as_str()? {
            "character" => {
                let id = party::char_id(&id)?;
                if !entries
                    .iter()
                    .any(|entry| party::contributor(entry).is_some_and(|(char, _)| char == id))
                {
                    return None;
                }
                (id, Owner::Character(id))
            }
            "party" => {
                let id = u32::try_from(id.as_int()?).ok()?;
                let party = self.parties.iter().find(|party| party.id == id)?;
                let representative = party::char_id(&result.field("representative")?)?;
                if !entries.iter().any(|entry| {
                    entry.field("party").and_then(|value| value.as_int()) == Some(i64::from(id))
                        && party::contributor(entry).is_some_and(|(char, _)| char == representative)
                }) {
                    return None;
                }
                let owners = party.members.iter().map(|member| member.id).collect();
                (representative, Owner::Party(owners))
            }
            _ => return None,
        };
        let nation = zone.resident_in_zone(representative)?.character.nation;
        Some((
            Value::record([
                ("kind", kind),
                ("id", id),
                ("representative", party::char_value(representative)),
                ("nation", Value::Int(nation.into())),
            ]),
            owner,
        ))
    }
}

impl Zone {
    fn bundle_deadline(&self, seconds: u32) -> u64 {
        self.tick.saturating_add(u64::from(seconds) * u64::from(self.hz))
    }

    fn bundle_visible(&self, bundle: &Bundle, character: CharId) -> bool {
        bundle.owner.as_ref().is_none_or(|owner| {
            owner.visible_to(
                character,
                &self.ground.membership,
                self.simulation.ground.party_sees,
            )
        })
    }

    pub(super) fn refresh_party_claims(&mut self) {
        let Some((version, membership)) = self
            .simulation
            .parties(self.world)
            .and_then(|parties| parties.membership_since(self.ground.membership_version))
        else {
            return;
        };
        let previous = std::mem::replace(&mut self.ground.membership, membership);
        self.ground.membership_version = version;
        let party_sees = self.simulation.ground.party_sees;
        for (&id, bundle) in &self.ground.bundles {
            let Some(owner) = &bundle.owner else { continue };
            let viewers = self.player_regions.nearby(self.regions.at(bundle.position), id);
            for viewer in viewers {
                let Some(player) = self.residents.get(&viewer).filter(|p| !p.frozen) else {
                    continue;
                };
                let character = player.character.id;
                let before = owner.visible_to(character, &previous, party_sees);
                let after = owner.visible_to(character, &self.ground.membership, party_sees);
                if after && !before {
                    self.send_bundle_spawn(id, character, |msg| player.output.send(Role::World, msg));
                } else if before
                    && !after
                    && let Some(player) = self.residents.get_mut(&viewer)
                {
                    if player.open_loot.contains(&id) {
                        player.close_loot(id, LootCloseReason::NotAllowed);
                    }
                    player.output.send(
                        Role::World,
                        super::live::despawn(id, EntityDespawnReason::OutOfRange),
                    );
                }
            }
        }
    }

    /// Called for existing neighbours, a moving viewer, and a viewer just entering the zone.
    pub(super) fn send_bundle_spawn(
        &self,
        id: EntityId,
        character: CharId,
        send: impl Fn(ServerMessage) -> bool,
    ) -> bool {
        let Some(bundle) = self
            .ground
            .bundles
            .get(&id)
            .filter(|bundle| self.bundle_visible(bundle, character))
        else {
            return true;
        };
        send(ServerMessage::EntitySpawn(EntitySpawn {
            id,
            kind: EntityKind::Item,
            template: self.simulation.ground.look,
            name: String::new(),
            position: bundle.position,
            heading: 0.0,
            nation: 0,
            level: 0,
            hp_pct: 100,
            state: 0,
            appearance: Vec::new(),
            equipment: Vec::new(),
            zone_object: None,
            form: None,
            player: None,
            wear: None,
            social: None,
            standing: None,
            companion: None,
            reach_radius: None,
            arrival: None,
            npc_type: None,
        })) && send(ServerMessage::LootAvailable(LootAvailable {
            bundle: id,
            corpse: bundle.corpse,
        }))
    }

    pub(super) fn bundle_viewers(&self, id: EntityId, position: [f32; 3]) -> Option<BTreeSet<EntityId>> {
        let bundle = self.ground.bundles.get(&id)?;
        Some(
            self.player_regions
                .nearby(self.regions.at(position), id)
                .into_iter()
                .filter(|viewer| {
                    self.residents
                        .get(viewer)
                        .is_some_and(|player| self.bundle_visible(bundle, player.character.id))
                })
                .collect(),
        )
    }

    pub(super) fn companion_loot_bundles(
        &self,
        character: CharId,
    ) -> impl Iterator<Item = (EntityId, [f32; 3])> {
        self.ground
            .bundles
            .values()
            .filter(move |bundle| self.bundle_visible(bundle, character))
            .map(|bundle| (bundle.id, bundle.position))
    }

    pub(super) fn player_sees_bundle(&self, id: EntityId, player: &Resident) -> bool {
        self.ground
            .bundles
            .get(&id)
            .is_some_and(|bundle| self.bundle_visible(bundle, player.character.id))
    }

    /// Every bundle enters its zone here, whatever made it: an NPC's death, a player's drop or
    /// split, a GM's roll. A zone at `ground.max_bundles` first expires its oldest bundle, as if
    /// its lifetime had ended (ISV-051, Q-1694).
    fn add_bundle(&mut self, bundle: Bundle) {
        for oldest in self.ground.over_cap(self.simulation.ground.max_bundles) {
            info!(
                zone = self.map.server.id,
                bundle = oldest,
                "ground bundle limit reached: the oldest bundle expires"
            );
            self.expire_bundle(oldest, false);
        }
        let id = bundle.id;
        let position = bundle.position;
        self.ground.insert(bundle);
        self.add_interest(id, position);
    }

    /// ISV-051: a bundle's lifetime ends, at its time or (Q-1694) to make room under
    /// `ground.max_bundles`. Open viewers get `LootClosed { gone }`, viewers the despawn, and the
    /// item log an `expire` row for what it held. A familiar's bundle logs that row here unless
    /// the caller has already written it (`audited`); [`Self::remove_bundle`] logs the others.
    fn expire_bundle(&mut self, id: EntityId, audited: bool) {
        if !audited && let Some(old) = self.ground.bundles.get(&id).filter(|old| old.familiar.is_some()) {
            let _ = self.log_ground(
                old,
                ItemLogKind::Expire,
                ItemParty::Bundle(id),
                ItemParty::Discarded,
            );
        }
        self.remove_bundle(id, LootCloseReason::Gone);
    }

    fn remove_bundle(&mut self, id: EntityId, reason: LootCloseReason) {
        let Some(bundle) = self.ground.bundles.get(&id) else {
            return;
        };
        let position = bundle.position;
        if let Some(viewers) = self.bundle_viewers(id, position) {
            for viewer in viewers {
                if let Some(player) = self.residents.get_mut(&viewer)
                    && player.open_loot.contains(&id)
                {
                    player.close_loot(id, reason);
                }
            }
        }
        self.remove_interest(id, position, false, EntityDespawnReason::Left);
        if let Some(bundle) = self.ground.remove(id)
            && bundle.familiar.is_none()
        {
            let _ = self.log_ground(
                &bundle,
                ItemLogKind::Expire,
                ItemParty::Bundle(id),
                ItemParty::Discarded,
            );
        }
    }

    pub(in crate::zone) fn remove_corpse_loot(&mut self, corpse: EntityId) {
        let Some(bundle) = self.ground.corpses.remove(&corpse) else {
            return;
        };
        if self.simulation.ground.with_corpse {
            self.remove_bundle(bundle, LootCloseReason::Gone);
        } else if let Some(bundle) = self.ground.bundles.get_mut(&bundle) {
            bundle.corpse = None;
        }
    }

    /// Q-969: with `npc.corpse_time` 0 the server keeps no corpse of its own, so the bundle stays for
    /// `ground.lifetime` even when `ground.with_corpse` is true.
    pub(in crate::zone) fn detach_corpse_loot(&mut self, corpse: EntityId) {
        let Some(bundle) = self.ground.corpses.remove(&corpse) else {
            return;
        };
        if let Some(bundle) = self.ground.bundles.get_mut(&bundle) {
            bundle.corpse = None;
        }
    }

    pub(super) async fn tick_ground(&mut self) {
        self.refresh_party_claims();
        while let Some(&(due, id)) = self.ground.expiries.first().filter(|(due, _)| *due <= self.tick) {
            self.ground.expiries.remove(&(due, id));
            if let Some(bundle) = self
                .ground
                .bundles
                .get(&id)
                .filter(|bundle| bundle.familiar.is_some())
            {
                let audit = self.ground_audit(
                    bundle,
                    ItemLogKind::Expire,
                    ItemParty::Bundle(id),
                    ItemParty::Discarded,
                );
                #[cfg(feature = "test-hooks")]
                let logged = audit.clone();
                let saved = match self.simulation.storage.append_item_log(audit) {
                    Ok(write) => write.await.is_ok(),
                    Err(_) => false,
                };
                #[cfg(feature = "test-hooks")]
                if saved {
                    self.ground_log
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .extend(logged);
                }
                if !saved {
                    self.ground.expiries.insert((self.tick.saturating_add(1), id));
                    continue;
                }
            }
            self.expire_bundle(id, true);
        }
        while let Some(&(due, id)) = self.ground.claims.first().filter(|(due, _)| *due <= self.tick) {
            self.ground.claims.remove(&(due, id));
            let Some(bundle) = self.ground.bundles.get(&id) else {
                continue;
            };
            let position = bundle.position;
            let previous = self.bundle_viewers(id, position).unwrap_or_default();
            self.ground.release_claim(id);
            let nearby = self.player_regions.nearby(self.regions.at(position), id);
            for viewer in nearby.difference(&previous) {
                if let Some(player) = self.residents.get(viewer).filter(|player| !player.frozen) {
                    self.send_bundle_spawn(id, player.character.id, |msg| {
                        player.output.send(Role::World, msg)
                    });
                }
            }
        }
    }

    pub(super) fn close_distant_loot(&mut self, entity: EntityId) {
        let Some(player) = self.residents.get_mut(&entity) else {
            return;
        };
        let far: Vec<_> = player
            .open_loot
            .iter()
            .copied()
            .filter(|id| {
                self.ground.bundles.get(id).is_some_and(|bundle| {
                    !self.regions.within(
                        self.regions.at(player.spawn.position),
                        self.regions.at(bundle.position),
                    ) || distance(player.spawn.position, bundle.position) > self.simulation.ground.open_range
                })
            })
            .collect();
        for id in far {
            player.close_loot(id, LootCloseReason::TooFar);
        }
    }

    /// Rolls a dead NPC's loot and reports the outcome: a bundle, or no drop (Q-1240).
    pub(in crate::zone) fn drop_npc_loot(&mut self, victim: EntityId, snapshot: &DeathSnapshot) {
        let Some(template) = self.npcs.entities.get(&victim).map(|npc| npc.template) else {
            return;
        };
        let bundle = self.roll_npc_loot(victim, snapshot);
        self.report_drop(victim, template, bundle);
    }

    fn roll_npc_loot(&mut self, victim: EntityId, snapshot: &DeathSnapshot) -> Option<EntityId> {
        self.refresh_party_claims();
        let npc = self.npcs.entities.get(&victim)?;
        let position = npc.position;
        let template = npc.template;
        let args = snapshot.experience.args();
        let (owner_view, owner) = self.select_loot_owner(victim, snapshot, &args)?;
        let definition = self.simulation.data.npc(template)?;
        let nation = owner_view
            .field("nation")
            .and_then(|value| u8::try_from(value.as_int()?).ok());
        let rng = &self.npcs.rng;
        let roll_args = [
            snapshot.experience.victim.value(),
            owner_view,
            Value::Rng(rng.clone()),
        ];
        let money = self
            .ground_rule("drop_money", &roll_args)
            .as_int()
            .and_then(|amount| u64::try_from(amount).ok())
            .unwrap_or_default();
        let money = nation.map_or(money, |nation| {
            self.simulation.wars.ruler_gain(self.world, nation, false, money)
        });
        let mut entries = BTreeMap::new();
        if let Some(table) = definition.combat.drop_table {
            let rate = f64::from(
                self.ground_rule("drop_rate", &roll_args[..2])
                    .as_real()
                    .unwrap_or(1.0) as f32,
            );
            let profile = &self.simulation.inventory;
            let bundle_max = self.simulation.ground.bundle_max;
            let time = u64::try_from(now()).unwrap_or_default();
            let mut missing = BTreeSet::new();
            self.simulation.rule_source.drops.roll(
                table,
                rate,
                rng,
                |code| {
                    self.ground_rule(
                        "produce_item",
                        &[
                            Value::Int(code.into()),
                            roll_args[0].clone(),
                            roll_args[1].clone(),
                            roll_args[2].clone(),
                        ],
                    )
                    .as_int()
                    .and_then(|item| u32::try_from(item).ok())
                },
                |number, count| {
                    let Some(view) = profile.catalog.resolve(number) else {
                        missing.insert(number);
                        return;
                    };
                    stack_drop(&mut entries, view, count, time, bundle_max);
                },
            );
            for number in missing {
                self.simulation.rule_source.drops.warn_unresolved(number);
            }
        }
        if entries.is_empty() && money == 0 {
            return None;
        }
        let Some(id) = self
            .population
            .allocate_entities(1)
            .and_then(|mut ids| ids.next())
        else {
            warn!(victim, "could not allocate a loot bundle entity");
            return None;
        };
        let settings = &self.simulation.ground;
        let bundle = Bundle {
            id,
            position,
            corpse: Some(victim),
            owner: Some(owner),
            claim_until: (settings.owner_time != 0).then(|| self.bundle_deadline(settings.owner_time)),
            expires: self.bundle_deadline(settings.lifetime),
            entries,
            familiar: None,
            money,
        };
        let _ = self.log_ground(
            &bundle,
            ItemLogKind::Drop,
            ItemParty::Npc(template),
            ItemParty::Bundle(id),
        );
        self.add_bundle(bundle);
        Some(id)
    }

    fn report_drop(&self, victim: EntityId, template: u32, bundle: Option<EntityId>) {
        let zone = self.map.server.id;
        match bundle {
            Some(bundle) => info!(zone, victim, template, bundle, "npc drop: bundle"),
            None => info!(zone, victim, template, "npc drop: none"),
        }
        #[cfg(feature = "test-hooks")]
        let _ = self.simulation.drop_outcomes.send(crate::server::DropOutcome {
            zone,
            victim,
            template,
            bundle,
        });
    }

    pub(super) fn gm_drop(
        &mut self,
        caller: CharId,
        table: u32,
        rolls: Option<u32>,
    ) -> Result<Vec<String>, ZoneError> {
        let player = self.resident_in_zone(caller).ok_or(ZoneError::GmPlayer)?;
        let drops = &self.simulation.rule_source.drops;
        if !drops.contains(table) {
            return Err(ZoneError::GmArgument("unknown drop table"));
        }
        let owner = Value::record([
            ("kind", Value::enum_name("character")),
            ("id", party::char_value(caller)),
            ("representative", party::char_value(caller)),
            ("nation", Value::Int(player.character.nation.into())),
        ]);
        // A GM roll has no NPC. Production receives the caller's entity view.
        let source = player.inventory_rule_view();
        let rng = Rng::seeded(getrandom::u64().map_err(|_| ItemError::Other)?);
        let mut totals = BTreeMap::<u32, u64>::new();
        let mut entries = BTreeMap::new();
        let time = u64::try_from(now()).unwrap_or_default();
        let settings = &self.simulation.ground;
        let profile: &InventoryProfile = &self.simulation.inventory;
        let complete = drops.roll_gm(
            table,
            rolls.unwrap_or(1),
            &rng,
            |code| {
                self.ground_rule(
                    "produce_item",
                    &[
                        Value::Int(code.into()),
                        source.clone(),
                        owner.clone(),
                        Value::Rng(rng.clone()),
                    ],
                )
                .as_int()
                .and_then(|item| u32::try_from(item).ok())
            },
            |number, count| {
                let Some(view) = profile.catalog.resolve(number) else {
                    drops.warn_unresolved(number);
                    return;
                };
                if rolls.is_some() {
                    *totals.entry(number).or_default() += u64::from(count);
                } else {
                    stack_drop(&mut entries, view, count, time, settings.bundle_max);
                }
            },
        );
        if !complete {
            return Err(ZoneError::GmArgument("drop table exceeds the roll work limit"));
        }
        if let Some(rolls) = rolls {
            let mut report = vec![format!("table {table}, {rolls} roll(s)")];
            if totals.is_empty() {
                report.push("no items rolled".into());
            }
            report.extend(
                totals
                    .into_iter()
                    .map(|(item, count)| format!("item {item} x{count}")),
            );
            return Ok(report);
        }
        if entries.is_empty() {
            return Ok(vec![format!("table {table} rolled no items")]);
        }
        let settings = &self.simulation.ground;
        let serials = self.reserve_ground_serials(entries.len())?;
        for (item, serial) in entries.values_mut().zip(serials) {
            item.serial = serial;
        }
        let id = self
            .population
            .allocate_entities(1)
            .and_then(|mut ids| ids.next())
            .ok_or(ItemError::Other)?;
        let bundle = Bundle {
            id,
            position: player.spawn.position,
            corpse: None,
            owner: Some(Owner::Character(caller)),
            claim_until: (settings.drop_owner_time != 0)
                .then(|| self.bundle_deadline(settings.drop_owner_time)),
            expires: self.bundle_deadline(settings.lifetime),
            entries,
            familiar: None,
            money: 0,
        };
        self.log_ground(
            &bundle,
            ItemLogKind::Gm,
            ItemParty::Character {
                id: caller,
                name: player.character.name.clone(),
            },
            ItemParty::Bundle(id),
        )?;
        self.add_bundle(bundle);
        Ok(vec![format!("dropped table {table} in bundle {id}")])
    }

    fn select_loot_owner(
        &mut self,
        victim: EntityId,
        snapshot: &DeathSnapshot,
        args: &[Value],
    ) -> Option<(Value, Owner)> {
        let limit = self.simulation.rule_source.rule_failure_limit();
        if self.ground.invalid_owners < limit
            && let Some(result) = self.rules.call_override("loot_owner", args)
        {
            if matches!(result, Value::Nil) {
                self.ground.invalid_owners = 0;
                return None;
            }
            if let Some(owner) = snapshot.owner(&result, self) {
                self.ground.invalid_owners = 0;
                return Some(owner);
            }
            self.ground.invalid_owners += 1;
            warn!(victim, "loot_owner selected an owner outside the death snapshot");
            if self.ground.invalid_owners == limit {
                tracing::error!("loot_owner disabled in zone after repeated invalid owners");
            }
        }
        snapshot.owner(&party::default_owner(args), self)
    }

    fn ground_rule(&self, name: &str, args: &[Value]) -> Value {
        match self.rules.call_registered(name, args) {
            Ok(result) => result.unwrap_or(Value::Nil),
            Err(error) => {
                warn!(rule = name, %error, "ground item rule failed");
                Value::Nil
            }
        }
    }

    fn log_ground(
        &self,
        bundle: &Bundle,
        kind: ItemLogKind,
        from: ItemParty,
        to: ItemParty,
    ) -> ItemOutcome<()> {
        let audit = self.ground_audit(bundle, kind, from, to);
        #[cfg(feature = "test-hooks")]
        let logged = audit.clone();
        if !audit.is_empty()
            && let Err(error) = self.simulation.storage.append_item_log(audit)
        {
            warn!(bundle = bundle.id, %error, "could not enqueue ground item log");
            return Err(ItemError::Other);
        }
        #[cfg(feature = "test-hooks")]
        self.ground_log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(logged);
        Ok(())
    }

    fn ground_audit(
        &self,
        bundle: &Bundle,
        kind: ItemLogKind,
        from: ItemParty,
        to: ItemParty,
    ) -> Vec<ItemLogEntry> {
        let time = now();
        let row = |item, money| ItemLogEntry {
            time,
            kind,
            item,
            related_serial: None,
            from: Some(from.clone()),
            to: Some(to.clone()),
            zone: self.map.server.id,
            money,
        };
        let mut audit: Vec<_> = bundle
            .entries
            .values()
            .map(|item| row(Some(item.clone()), 0))
            .collect();
        if bundle.money != 0 {
            audit.push(row(None, bundle.money));
        }
        audit
    }
}

impl Resident {
    pub(in crate::zone) fn close_loot(&mut self, bundle: EntityId, reason: LootCloseReason) {
        self.open_loot.remove(&bundle);
        self.output.send(
            Role::World,
            ServerMessage::LootClosed(cs_proto::LootClosed { bundle, reason }),
        );
    }
}

fn stack_drop(
    entries: &mut BTreeMap<u8, ItemInstance>,
    view: cs_world::items::ItemView<'_>,
    mut count: u32,
    time: u64,
    bundle_max: usize,
) {
    let stack_max = column(view, "stack_max").max(1);
    while count > 0 && entries.len() < bundle_max {
        let mut item = initial_item(view, time);
        item.count = count.min(stack_max);
        count -= item.count;
        entries.insert(entries.len() as u8, item);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle(id: EntityId, owner: Option<Owner>) -> Bundle {
        Bundle {
            id,
            position: [0.0; 3],
            corpse: Some(id + MAX_BUNDLES_PER_ZONE as u32 + 1),
            claim_until: owner.as_ref().map(|_| 200),
            owner,
            // The oldest bundle can outlive newer bundles.
            expires: 100_000 - u64::from(id),
            entries: BTreeMap::new(),
            familiar: None,
            money: 1,
        }
    }

    /// ISV-051 (Q-1694), ISV-151: below the cap nothing expires; at it, the oldest bundle by
    /// creation goes first, claimed or not and whatever its expiry time, and removing it clears
    /// every index. A zone already above a lowered cap names the oldest down to it.
    #[test]
    fn isv_051_q_1694_bundle_cap_expires_the_oldest_whatever_its_claim() {
        let mut ground = Ground::default();
        for id in 1..=3 {
            assert!(ground.over_cap(3).is_empty());
            ground.insert(bundle(id, Some(Owner::Character(CharId(1)))));
        }
        assert_eq!(ground.over_cap(3), [1]);
        let removed = ground.remove(1).unwrap();
        assert!(!ground.expiries.contains(&(removed.expires, 1)));
        assert!(!ground.claims.contains(&(200, 1)));
        assert!(!ground.corpses.contains_key(&removed.corpse.unwrap()));
        ground.insert(bundle(4, None));
        assert_eq!(ground.bundles.keys().copied().collect::<Vec<_>>(), [2, 3, 4]);
        // An unclaimed newer bundle does not jump the queue.
        assert_eq!(ground.over_cap(3), [2]);
        assert_eq!(ground.over_cap(2), [2, 3]);
        assert!(ground.over_cap(4).is_empty());

        // The ISV-151 limit is the most the key allows.
        let mut ground = Ground::default();
        for id in 1..=20_000 {
            ground.insert(bundle(id, Some(Owner::Character(CharId(1)))));
        }
        assert_eq!(ground.over_cap(MAX_BUNDLES_PER_ZONE), [1]);
    }

    /// ISV-051 (Q-1694): `ground.max_bundles` is 1,000 when the profile leaves it out.
    #[test]
    fn isv_051_q_1694_max_bundles_defaults_to_1000() {
        let schema = cs_profile::engine::profile_schema().unwrap();
        let tables = cs_profile::engine::engine_tables().unwrap();
        let settings = Settings::load(&Profile::defaults(&schema, &tables));
        assert_eq!(settings.max_bundles, 1_000);
        assert_eq!(settings.max_bundles, DEFAULT_MAX_BUNDLES);
    }
}
