//! NQS-022 (Q-2193): `take_item` and `teleport` for the runner's party or clan. The runner's own
//! part is staged in its run; each other member's part goes, once the run is committed, to the zone
//! that member is resident in, which applies it through its own inventory edit or event placement.

use cs_storage::{CharId, ItemInstance, ItemPlace, ZoneId};
use toml::Table;
use tracing::debug;

use super::{Run, integer, text, values};
use crate::inventory::{AreaKind, InventoryProfile, ItemError, ItemOutcome, Places, take};
use crate::zone::{Placement, Zone, inventory::Edit};

/// The areas `take_item` takes from (`areas`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TakeAreas {
    Bag,
    Worn,
    Carried,
}

/// One `take_item`, for the runner or for another member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ScriptTake {
    item: u32,
    count: u32,
    areas: TakeAreas,
    whole_place: bool,
}

impl ScriptTake {
    pub(super) fn of(op: &Table) -> Self {
        Self {
            item: integer(op, "item").unwrap_or_default(),
            count: integer(op, "count").unwrap_or(1),
            areas: match text(op, "areas") {
                Some("worn") => TakeAreas::Worn,
                Some("carried") => TakeAreas::Carried,
                _ => TakeAreas::Bag,
            },
            whole_place: op
                .get("whole_place")
                .and_then(toml::Value::as_bool)
                .unwrap_or_default(),
        }
    }

    /// The places after the take and the units taken from each place. `count` comes from the
    /// latest places first; `whole_place` empties the first place holding the item (Q-2193), its
    /// count whatever it is. Fewer held, or a place that may not be emptied (ISV-010), takes nothing.
    pub(crate) fn plan(
        &self,
        profile: &InventoryProfile,
        places: &Places,
        locked: impl Fn(ItemPlace) -> bool,
    ) -> ItemOutcome<(Places, Vec<ItemInstance>)> {
        let held: Vec<(ItemPlace, u64, u32)> = places
            .iter()
            .filter(|&(&place, entry)| {
                profile
                    .areas
                    .get(&place.area)
                    .is_some_and(|area| match self.areas {
                        TakeAreas::Bag => area.kind == AreaKind::Bag,
                        TakeAreas::Worn => area.kind == AreaKind::Worn,
                        TakeAreas::Carried => area.kind.carried(),
                    })
                    && entry.item == self.item
                    && profile.exists(place, places, false)
            })
            .map(|(&place, entry)| (place, entry.serial, entry.count))
            .collect();
        let order: Vec<_> = if self.whole_place {
            held.first().copied().into_iter().collect()
        } else {
            held.into_iter().rev().collect()
        };
        let mut count = if self.whole_place {
            order.first().map_or(1, |&(_, _, units)| units)
        } else {
            self.count
        };
        let mut after = places.clone();
        let mut removed = Vec::new();
        for (place, serial, units) in order {
            if locked(place) {
                return Err(ItemError::Busy);
            }
            let units = count.min(units);
            if after.get(&place).is_some_and(|item| item.count == units) && !profile.can_remove(place, &after)
            {
                return Err(ItemError::NotAllowed);
            }
            removed.push(take(&mut after, place, serial, units)?);
            count -= units;
            if count == 0 {
                break;
            }
        }
        if count != 0 {
            return Err(ItemError::NotAllowed);
        }
        Ok((after, removed))
    }
}

/// What another member's zone applies for a run (Q-2193).
#[derive(Clone)]
pub(crate) enum MemberWork {
    Take(ScriptTake),
    Place(Placement),
}

#[derive(Clone)]
pub(crate) struct MemberAction {
    /// Only while the member is alive (`party`; not `party_all` or `clan`).
    living: bool,
    /// Only while the member is resident in one of these zones (`teleport`'s `for_zones`).
    zones: Option<Vec<ZoneId>>,
    work: MemberWork,
}

impl Run<'_> {
    /// The other members of the runner's party; none outside one.
    fn party_others(&self) -> Vec<CharId> {
        let id = self.character.id;
        self.zone
            .simulation
            .parties(self.zone.world)
            .and_then(|parties| parties.snapshot(id))
            .map_or_else(Vec::new, |party| {
                party
                    .members
                    .iter()
                    .map(|member| CharId(member.id))
                    .filter(|&member| member != id)
                    .collect()
            })
    }

    /// NQS-022 `take_item` with `for` (Q-2193). `self` fails as before; `party` and `party_all`
    /// take from the runner (when alive, for `party`) in the run, and send the take to every other
    /// member, and never fail.
    pub(super) fn take_item(&mut self, op: &Table) -> ItemOutcome<()> {
        let take = ScriptTake::of(op);
        let target = text(op, "for").unwrap_or("self");
        if target == "self" {
            return self.take_own(&take);
        }
        let living = target == "party";
        if !living || self.player.alive() {
            let _ = self.take_own(&take);
        }
        let others = self.party_others();
        self.send_members(others, living, None, &MemberWork::Take(take));
        Ok(())
    }

    fn take_own(&mut self, take: &ScriptTake) -> ItemOutcome<()> {
        let player = self.player;
        let (places, removed) = take.plan(&self.zone.simulation.inventory, &self.places, |place| {
            player.inventory.place_locked(place)
        })?;
        let now = crate::login::now();
        self.item_log.extend(removed.into_iter().map(|item| {
            crate::inventory::log(
                &self.character,
                cs_storage::ItemLogKind::Script,
                Some(item),
                0,
                false,
                now,
            )
        }));
        self.places = places;
        self.refresh_items();
        Ok(())
    }

    /// NQS-022 `teleport` with `for` and `for_zones` (Q-2193). Only `self` fails when the arrival
    /// check fails; for `party` and `clan` a failed arrival skips that member.
    pub(super) fn teleport(&mut self, op: &Table) -> bool {
        let target = text(op, "for").unwrap_or("self");
        if target == "self" {
            return self.teleport_own(op);
        }
        let (others, own, living, zones) = if target == "party" {
            (self.party_others(), self.player.alive(), true, None)
        } else {
            let zones: Option<Vec<ZoneId>> = op.get("for_zones").map(|_| {
                values(op, "for_zones")
                    .filter_map(|zone| zone.as_integer()?.try_into().ok())
                    .collect()
            });
            let id = self.character.id;
            let clan = self
                .zone
                .simulation
                .clans(self.zone.world)
                .map(|clans| clans.online_members(id))
                .unwrap_or_default();
            let here = self.zone.map.server.id;
            let own = clan.contains(&id) && zones.as_ref().is_none_or(|zones| zones.contains(&here));
            let others = clan.into_iter().filter(|&member| member != id).collect();
            (others, own, false, zones)
        };
        if own {
            let _ = self.teleport_own(op);
        }
        for member in others {
            // Each member's own spread; a destination that fails its arrival check skips the member.
            if let Some(destination) = self.destination(op) {
                self.send_members(
                    vec![member],
                    living,
                    zones.clone(),
                    &MemberWork::Place(destination),
                );
            }
        }
        true
    }

    fn send_members(
        &mut self,
        members: Vec<CharId>,
        living: bool,
        zones: Option<Vec<ZoneId>>,
        work: &MemberWork,
    ) {
        if members.is_empty() {
            return;
        }
        self.effects.push(super::Effect::Members(
            members
                .into_iter()
                .map(|member| {
                    (
                        member,
                        MemberAction {
                            living,
                            zones: zones.clone(),
                            work: work.clone(),
                        },
                    )
                })
                .collect(),
        ));
    }
}

impl Zone {
    /// Sends each committed member action to the zone its member is resident in now. A member
    /// changing zones, or offline, is skipped.
    pub(super) fn send_member_actions(&self, actions: Vec<(CharId, MemberAction)>) {
        let sessions = self.simulation.world_sessions(self.world);
        for (member, action) in actions {
            let zone = sessions
                .iter()
                .find(|session| session.char_id == member)
                .and_then(|session| session.resident_key())
                .and_then(|zone| self.simulation.zone_at(self.world, zone));
            match zone {
                Some(zone) => zone.script_member(member, action),
                None => debug!(%member, "script member action skipped: not resident in a zone"),
            }
        }
    }

    /// Applies another zone's (or this zone's) run action to a resident member (Q-2193): a take
    /// through the inventory edit path, a placement through the event placement path with the
    /// member's own war admission. A member who no longer qualifies, or whose take or arrival
    /// fails, is skipped.
    pub(in crate::zone) async fn script_member(&mut self, character: CharId, action: MemberAction) {
        let Ok(entity) = self.entity(character) else {
            return;
        };
        let Some(player) = self.residents.get(&entity).filter(|player| !player.frozen) else {
            return;
        };
        if (action.living && !player.alive())
            || action
                .zones
                .as_ref()
                .is_some_and(|zones| !zones.contains(&self.map.server.id))
        {
            return;
        }
        match action.work {
            MemberWork::Take(take) => {
                if let Err(error) = self.edit_inventory(character, Edit::Script(take)) {
                    debug!(%character, ?error, "script member take skipped");
                }
            }
            MemberWork::Place(destination) => {
                let place = match self.war_reserve(player, destination.zone) {
                    Ok(place) => place,
                    Err(refusal) => {
                        refusal.send(&player.output);
                        return;
                    }
                };
                if let Err(error) = self.place_from_event(entity, destination, place).await {
                    debug!(%character, %error, "script member placement skipped");
                }
            }
        }
    }
}
