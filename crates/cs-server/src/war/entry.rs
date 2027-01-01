//! Entry admission, occupancy reservations and nation homes (WAR-005, WAR-020 to WAR-022).

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, PoisonError, Weak},
};

use cs_proto::{Role, ServerMessage, SystemMessage, SystemMessageStyle, WarpCode, WkcCode};
use cs_storage::{CharId, GmLevel, WarPhase, WorldId, ZoneId};

use crate::zone::{Placement, ZoneMaps, ZoneSession};

use super::{
    Place, State, Wars,
    data::{Definition, Home, Kind},
};

#[derive(Clone, Copy)]
pub(crate) struct Traveller<'a> {
    pub clans: Option<&'a crate::clans::api::ClanService>,
    pub id: CharId,
    pub nation: u8,
    pub level: u16,
    pub gm: GmLevel,
    pub from: ZoneId,
}

impl Traveller<'_> {
    pub(crate) fn of(character: &cs_storage::Character, gm: GmLevel) -> Self {
        Self {
            clans: None,
            id: character.id,
            nation: character.nation,
            level: character.state.level,
            gm,
            from: character.state.zone,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct EntryRefusal {
    pub(super) code: WkcCode,
    pub(super) kind: Kind,
}

impl EntryRefusal {
    fn code(self) -> &'static str {
        match self.code {
            WkcCode::NotAllowed => "not_allowed",
            WkcCode::Level => "level",
            WkcCode::Full => "full",
            WkcCode::NotEnoughMoney => "not_enough_money",
            _ => "not_open",
        }
    }

    pub(crate) fn warp(self) -> (WarpCode, Vec<String>) {
        let code = match self.kind {
            Kind::Siege => WarpCode::Siege,
            _ => WarpCode::War,
        };
        (code, vec![self.code().into()])
    }

    pub(crate) fn send(self, output: &crate::net::SessionOutput) {
        output.send(
            Role::World,
            ServerMessage::SystemMessage(SystemMessage {
                text: format!("war.entry.{}", self.code()),
                args: Vec::new(),
                style: SystemMessageStyle::Chat,
            }),
        );
    }
}

impl Definition {
    pub(super) fn eligibility(&self, nation: u8, level: u16) -> Result<(), WkcCode> {
        if !self.nations.is_empty() && !self.nations.contains(&nation) {
            return Err(WkcCode::NotAllowed);
        }
        if level < self.min_level || (self.max_level != 0 && level > self.max_level) {
            return Err(WkcCode::Level);
        }
        Ok(())
    }
}

impl Wars {
    pub(crate) fn check_entry(
        &self,
        world: WorldId,
        traveller: Traveller<'_>,
        to: ZoneId,
        sessions: &[ZoneSession],
    ) -> Result<(), EntryRefusal> {
        self.admit(world, traveller, to, sessions, false).map(|_| ())
    }

    pub(crate) fn reserve_entry(
        &self,
        world: WorldId,
        traveller: Traveller<'_>,
        to: ZoneId,
        sessions: &[ZoneSession],
    ) -> Result<Option<Arc<Place>>, EntryRefusal> {
        self.admit(world, traveller, to, sessions, true)
    }

    fn admit(
        &self,
        world: WorldId,
        traveller: Traveller<'_>,
        to: ZoneId,
        sessions: &[ZoneSession],
        reserve: bool,
    ) -> Result<Option<Arc<Place>>, EntryRefusal> {
        if self
            .detention(world, traveller.id)
            .is_some_and(|placement| placement.zone != to)
        {
            return Err(EntryRefusal {
                code: WkcCode::NotAllowed,
                kind: Kind::Nation,
            });
        }
        if traveller.gm >= GmLevel::GameMaster || traveller.from == to {
            return Ok(None);
        }
        let Some(world) = self.worlds.get(&world) else {
            return Ok(None);
        };
        let mut places = world.places.lock().unwrap_or_else(PoisonError::into_inner);
        places.retain(|_, place| place.strong_count() != 0);
        loop {
            let war = {
                let state = world.state();
                self.entry_war(&state, traveller, to)?
            };
            let Some(war) = war else {
                return Ok(None);
            };
            // Zone entry reads war rules while holding the session's phase lock.
            // Release the war state before inspecting session phases, then check it
            // again before issuing a lease. The places lock serializes admissions.
            let full = war.cap != 0
                && !war.zones.contains(&traveller.from)
                && occupancy(&places, sessions, war, traveller) >= usize::from(war.cap);
            let state = world.state();
            if !self
                .entry_war(&state, traveller, to)?
                .is_some_and(|current| std::ptr::eq(current, war))
            {
                continue;
            }
            if full {
                return Err(EntryRefusal {
                    code: WkcCode::Full,
                    kind: war.kind,
                });
            }
            return Ok(reserve.then(|| {
                let place = Arc::new(Place {
                    war: war.id,
                    nation: traveller.nation,
                    zone: to,
                });
                places.insert(traveller.id, Arc::downgrade(&place));
                place
            }));
        }
    }

    fn entry_war(
        &self,
        state: &State,
        entrant: Traveller<'_>,
        to: ZoneId,
    ) -> Result<Option<&Definition>, EntryRefusal> {
        let war = self.open_in(state, to);
        if let Some(war) = war {
            if !self.siege_admits(state, war, entrant) {
                return Err(EntryRefusal {
                    code: WkcCode::NotAllowed,
                    kind: war.kind,
                });
            }
            war.eligibility(entrant.nation, entrant.level)
                .map_err(|code| EntryRefusal { code, kind: war.kind })?;
        } else if let Some(war) = self.war_in(state, to) {
            return Err(EntryRefusal {
                code: WkcCode::NotOpen,
                kind: war.kind,
            });
        }
        if self.home_refused(state, entrant.nation, entrant.from, to) {
            return Err(EntryRefusal {
                code: WkcCode::NotOpen,
                kind: war.map_or(Kind::Nation, |war| war.kind),
            });
        }
        Ok(war)
    }

    fn war_in(&self, state: &State, zone: ZoneId) -> Option<&Definition> {
        self.data
            .definitions
            .values()
            .map(|war| {
                // The last opening's choice remains current even after the instance closes.
                state
                    .instance(war.id)
                    .map_or(war, |instance| self.active_definition(war, instance))
            })
            .find(|war| war.zones.contains(&zone))
    }

    fn siege_admits(&self, state: &State, war: &Definition, entrant: Traveller<'_>) -> bool {
        let Some(castle) = self.castle_for_war(war.id) else {
            return true;
        };
        entrant.clans.is_some_and(|clans| {
            clans.membership(entrant.id).is_some_and(|member| {
                let owner = state.castles.get(&castle.id).and_then(|row| row.owner);
                super::siege::defends(clans, member.clan, owner)
                    || state
                        .instance(war.id)
                        .is_some_and(|row| row.progress.siege_challengers.contains(&member.clan))
            })
        })
    }

    fn home_refused(&self, state: &State, nation: u8, from: ZoneId, to: ZoneId) -> bool {
        let home = self.data.zones.get(&to).map_or(0, |zone| zone.home);
        self.data.homes_closed
            && home != 0
            && home != nation
            && !self.crossing(state, nation, Some(from), home, None)
    }

    fn crossing(
        &self,
        state: &State,
        nation: u8,
        from: Option<ZoneId>,
        home: u8,
        except: Option<u16>,
    ) -> bool {
        state.wars.instances.iter().any(|instance| {
            instance.state != WarPhase::Closed
                && except != Some(instance.war)
                && self.data.definitions.get(&instance.war).is_some_and(|war| {
                    war.crossings.iter().any(|crossing| {
                        crossing.home == home
                            && (crossing.from.is_empty()
                                || from.is_none_or(|from| crossing.from.contains(&from)))
                            && match crossing.opens_on.as_str() {
                                "open" => instance.state == WarPhase::Open,
                                "victory" => instance.winner == Some(nation),
                                key => {
                                    instance.state == WarPhase::Open
                                        && key
                                            .strip_prefix("objective:")
                                            .and_then(|index| index.parse::<u8>().ok())
                                            .is_some_and(|index| {
                                                instance.progress.crossings.get(&index) == Some(&nation)
                                            })
                                }
                            }
                    })
                })
        })
    }

    pub(crate) fn releases_to_home(&self, world: WorldId, entrant: Traveller<'_>, to: ZoneId) -> bool {
        self.worlds.get(&world).is_some_and(|world| {
            let state = world.state();
            let closed_war_zone = self.war_in(&state, to).is_some()
                && self.open_in(&state, to).is_none_or(|war| {
                    entrant.gm < GmLevel::GameMaster && !self.siege_admits(&state, war, entrant)
                });
            closed_war_zone || self.home_refused(&state, entrant.nation, entrant.from, to)
        })
    }

    pub(super) fn banish_from(&self, world: WorldId, war: &Definition, nation: u8, zone: ZoneId) -> bool {
        war.zones.contains(&zone)
            || self.data.zones.get(&zone).is_some_and(|rules| {
                rules.home != 0
                    && rules.home != nation
                    && self.worlds.get(&world).is_some_and(|world| {
                        !self.crossing(&world.state(), nation, None, rules.home, Some(war.id))
                    })
            })
    }

    pub(crate) fn home(
        &self,
        world: WorldId,
        nation: u8,
        from: ZoneId,
        maps: &ZoneMaps,
    ) -> Option<Placement> {
        let homes = self
            .data
            .homes
            .get(&nation)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let runtime = self.worlds.get(&world)?;
        let draw =
            random_index(homes.len(), || runtime.placement_random()).and_then(|index| homes.get(index));
        if let Some(home) = draw.and_then(|home| draw_home(*home, maps, runtime)) {
            return Some(home);
        }
        let zone = self
            .data
            .zones
            .iter()
            .find(|(id, rules)| rules.home != 0 && rules.home == nation && maps.contains_key(id))
            .map_or(from, |(&id, _)| id);
        let map = maps.get(&zone)?;
        let start = &map.server.data.start;
        Some(Placement {
            room: None,
            zone,
            position: map.arrival(start.position, start.heading)?,
            heading: start.heading,
        })
    }

    pub(crate) fn invaded_home(
        &self,
        world: WorldId,
        nation: u8,
        zone: ZoneId,
        maps: &ZoneMaps,
    ) -> Option<Placement> {
        let world = self.worlds.get(&world)?;
        let state = world.state();
        if self.data.zones.get(&zone)?.home != nation
            || nation == 0
            || !state.wars.instances.iter().any(|instance| {
                instance.state == WarPhase::Open
                    && self.data.definitions.get(&instance.war).is_some_and(|war| {
                        war.kind == Kind::Nation
                            && war.crossings.iter().any(|crossing| {
                                crossing.home == nation
                                    && (crossing.opens_on == "open"
                                        || (crossing.opens_on == "victory" && instance.winner.is_some())
                                        || crossing
                                            .opens_on
                                            .strip_prefix("objective:")
                                            .and_then(|index| index.parse::<u8>().ok())
                                            .is_some_and(|index| {
                                                instance.progress.crossings.contains_key(&index)
                                            }))
                            })
                    })
            })
        {
            return None;
        }
        drop(state);
        let homes = self.data.homes.get(&nation)?;
        let homes = homes
            .iter()
            .filter(|home| home.zone == zone)
            .copied()
            .collect::<Vec<_>>();
        let index = random_index(homes.len(), || world.placement_random())?;
        draw_home(*homes.get(index)?, maps, world)
    }

    pub(crate) fn place_at_entry(
        &self,
        character: &mut cs_storage::Character,
        gm: GmLevel,
        clans: Option<&crate::clans::api::ClanService>,
        maps: &ZoneMaps,
    ) -> bool {
        let from = character.state.zone;
        if !self.releases_to_home(
            character.world,
            Traveller {
                clans,
                ..Traveller::of(character, gm)
            },
            from,
        ) {
            return false;
        }
        let Some(home) = self.home(character.world, character.nation, from, maps) else {
            return false;
        };
        character.state.zone = home.zone;
        character.state.position = home.position;
        character.state.heading = home.heading;
        true
    }
}

fn occupancy(
    places: &BTreeMap<CharId, Weak<Place>>,
    sessions: &[ZoneSession],
    war: &Definition,
    traveller: Traveller<'_>,
) -> usize {
    // An admitted session can become resident while this snapshot is taken. Sample
    // leases first and union the two sets so that arrival cannot create a vacancy.
    let mut players: BTreeSet<_> = places
        .iter()
        .filter(|(_, place)| {
            place.upgrade().is_some_and(|place| {
                place.war == war.id && place.nation == traveller.nation && war.zones.contains(&place.zone)
            })
        })
        .map(|(&id, _)| id)
        .collect();
    players.extend(
        sessions
            .iter()
            .filter(|session| {
                session.nation == traveller.nation
                    && session
                        .resident_zone()
                        .is_some_and(|zone| war.zones.contains(&zone))
            })
            .map(|session| session.char_id),
    );
    players.remove(&traveller.id);
    players.len()
}

fn random_index(len: usize, mut draw: impl FnMut() -> Option<u64>) -> Option<usize> {
    if len == 0 {
        return None;
    }
    // Reject the short end of the random number range so each row is equiprobable.
    let bound = len as u64;
    let threshold = bound.wrapping_neg() % bound;
    loop {
        let value = draw()?;
        if value >= threshold {
            return Some((value % bound) as usize);
        }
    }
}

impl super::World {
    fn placement_random(&self) -> Option<u64> {
        self.placement_rng
            .as_ref()
            .map_or_else(|| getrandom::u64().ok(), |rng| Some(rng.next_u64()))
    }
}

fn draw_point(area: [f32; 4], mut draw: impl FnMut() -> Option<u64>) -> Option<[f32; 3]> {
    let [xmin, zmin, xmax, zmax] = area;
    let mut unit = || draw().map(|value| ((value >> 40) as f32) / 16_777_215.0);
    Some([
        xmin + (xmax - xmin) * unit()?,
        0.0,
        zmin + (zmax - zmin) * unit()?,
    ])
}

pub(super) fn draw_home(home: Home, maps: &ZoneMaps, world: &super::World) -> Option<Placement> {
    let point = draw_point(home.area, || world.placement_random())?;
    Some(Placement {
        room: None,
        zone: home.zone,
        position: maps.get(&home.zone)?.arrival(point, home.heading)?,
        heading: home.heading,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn war_021_war_081_placement_replays_with_the_simulation_seed() {
        let draw = |seed| {
            let mut wars = Wars::with_worlds(Default::default(), Default::default(), [1]);
            let world = wars.worlds.get_mut(&1).unwrap();
            world.placement_rng = Some(cs_script::Rng::seeded(seed));
            let next = || world.placement_random();
            (0..8)
                .map(|_| {
                    (
                        random_index(3, next).unwrap(),
                        draw_point([4., 5., 9., 10.], next).unwrap(),
                    )
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(draw(123), draw(123));
        assert_ne!(draw(123), draw(124));
    }

    /// WAR-005: a home point is drawn in its area for each placement: a seeded world's points
    /// come from its seed's stream, so they spread over the rectangle instead of repeating one.
    #[test]
    fn war_005_seeded_home_points_spread_over_the_area() {
        let mut wars = Wars::with_worlds(Default::default(), Default::default(), [1]);
        let world = wars.worlds.get_mut(&1).unwrap();
        world.placement_rng = Some(cs_script::Rng::seeded(123));
        let area = [4., 5., 9., 10.];
        let first = draw_point(area, || world.placement_random()).unwrap();
        assert!(
            (0..8).any(|_| draw_point(area, || world.placement_random()) != Some(first)),
            "{first:?}"
        );
    }

    /// The draws `values` in turn, then none.
    fn draws(values: &[u64]) -> impl FnMut() -> Option<u64> + '_ {
        let mut values = values.iter().copied();
        move || values.next()
    }

    /// WAR-005: a random row of the nation, uniform: a draw is the row `draw % rows`, and a
    /// draw in the short end of the range (the 2^64 mod rows lowest values, which would favour
    /// the first rows) is drawn again. No rows draw nothing, and a failed draw places nowhere.
    #[test]
    fn war_005_a_home_row_is_drawn_uniformly() {
        assert_eq!(random_index(0, draws(&[5])), None);
        assert_eq!(random_index(3, draws(&[])), None);
        // 2^64 mod 3 is 1: the draw 0 is redrawn, the rest map to their remainder.
        assert_eq!(random_index(3, draws(&[0, 4])), Some(1));
        assert_eq!(random_index(3, draws(&[0])), None);
        assert_eq!(random_index(3, draws(&[1])), Some(1));
        assert_eq!(random_index(3, draws(&[5])), Some(2));
        assert_eq!(random_index(3, draws(&[u64::MAX])), Some(0));
        // A power of two has no short end.
        assert_eq!(random_index(2, draws(&[0])), Some(0));
        assert_eq!(random_index(2, draws(&[3])), Some(1));
    }

    /// WAR-005, WLD-092: a point drawn in a home's rectangle, uniform on each axis in the
    /// closed range between its corners: the lowest draw gives the first corner, the highest the
    /// second, the middle one the middle. y is left to the arrival check.
    #[test]
    fn war_005_wld_092_a_home_point_is_drawn_between_the_rectangle_corners() {
        let area = [4.0, 5.0, 9.0, 13.0];
        assert_eq!(draw_point(area, draws(&[0, 0])), Some([4.0, 0.0, 5.0]));
        assert_eq!(
            draw_point(area, draws(&[u64::MAX, u64::MAX])),
            Some([9.0, 0.0, 13.0])
        );
        let [x, y, z] = draw_point(area, draws(&[1 << 63, 1 << 63])).unwrap();
        assert!(
            (x - 6.5).abs() < 1e-3 && y == 0.0 && (z - 9.0).abs() < 1e-3,
            "{x} {z}"
        );
        // Each axis takes its own draw, x first.
        assert_eq!(draw_point(area, draws(&[0, u64::MAX])), Some([4.0, 0.0, 13.0]));
        assert_eq!(draw_point(area, draws(&[0])), None);
    }
}
