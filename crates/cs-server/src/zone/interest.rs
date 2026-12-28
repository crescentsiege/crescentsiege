use std::collections::{BTreeMap, BTreeSet};

use cs_proto::EntityId;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Region(i64, i64);

pub(super) struct Regions {
    size: f64,
    radius: i64,
    members: BTreeMap<Region, BTreeSet<EntityId>>,
}

impl Regions {
    pub(super) fn new(size: f64, radius: i64) -> Self {
        Self {
            size,
            radius,
            members: BTreeMap::new(),
        }
    }

    pub(super) fn at(&self, [x, _, z]: [f32; 3]) -> Region {
        Region(
            (f64::from(x) / self.size).floor() as i64,
            (f64::from(z) / self.size).floor() as i64,
        )
    }

    /// WLD-063. The current square and its three neighbours toward the origin's quarter.
    pub(super) fn in_quarter_block(&self, origin: [f32; 3], point: [f32; 3]) -> bool {
        let Region(rx, rz) = self.at(origin);
        let Region(px, pz) = self.at(point);
        let [x, _, z] = origin.map(f64::from);
        let neighbour = |coordinate: f64, region: i64| {
            if coordinate.rem_euclid(self.size) >= self.size / 2.0 {
                region.saturating_add(1)
            } else {
                region.saturating_sub(1)
            }
        };
        (px == rx || px == neighbour(x, rx)) && (pz == rz || pz == neighbour(z, rz))
    }

    /// WLD-067. Test the point's region against the caller's horizontal search square.
    pub(super) fn intersects_square(&self, origin: [f32; 3], half_side: f64, point: [f32; 3]) -> bool {
        let [x, _, z] = origin.map(f64::from);
        let Region(rx, rz) = self.at(point);
        let regions = |centre: f64| {
            let min = ((centre - half_side) / self.size).floor() as i64;
            let max = ((centre + half_side) / self.size).floor() as i64;
            min..=max
        };
        regions(x).contains(&rx) && regions(z).contains(&rz)
    }

    pub(super) fn within(&self, Region(x, z): Region, Region(tx, tz): Region) -> bool {
        x.abs_diff(tx) <= self.radius as u64 && z.abs_diff(tz) <= self.radius as u64
    }

    /// Each region that has members, with them.
    pub(super) fn members(&self) -> impl Iterator<Item = (Region, &BTreeSet<EntityId>)> {
        self.members.iter().map(|(&region, members)| (region, members))
    }

    pub(super) fn insert(&mut self, region: Region, entity: EntityId) {
        self.members.entry(region).or_default().insert(entity);
    }

    pub(super) fn remove(&mut self, region: Region, entity: EntityId) {
        if let Some(members) = self.members.get_mut(&region) {
            members.remove(&entity);
            if members.is_empty() {
                self.members.remove(&region);
            }
        }
    }

    /// Whether [`Self::nearby`] of `region` and `exclude` holds `entity`, without collecting it.
    pub(super) fn near(&self, Region(x, z): Region, entity: EntityId, exclude: EntityId) -> bool {
        entity != exclude
            && (x.saturating_sub(self.radius)..=x.saturating_add(self.radius)).any(|ix| {
                (z.saturating_sub(self.radius)..=z.saturating_add(self.radius)).any(|iz| {
                    self.members
                        .get(&Region(ix, iz))
                        .is_some_and(|members| members.contains(&entity))
                })
            })
    }

    pub(super) fn nearby(&self, Region(x, z): Region, exclude: EntityId) -> BTreeSet<EntityId> {
        let mut result = BTreeSet::new();
        for ix in x.saturating_sub(self.radius)..=x.saturating_add(self.radius) {
            for iz in z.saturating_sub(self.radius)..=z.saturating_add(self.radius) {
                if let Some(members) = self.members.get(&Region(ix, iz)) {
                    result.extend(members.iter().copied().filter(|&entity| entity != exclude));
                }
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_wld_02_two_hundred_entities_receive_only_their_regions() {
        let mut regions = Regions::new(48.0, 1);
        let position = |n| [(n as f32 - 100.0) * 48.0 - 0.25, 0.0, -0.01];
        assert_eq!(regions.at([-0.01, 0.0, 47.99]).0, -1);
        assert_eq!(regions.at([-0.01, 0.0, 47.99]).1, 0);
        for n in 0..200 {
            regions.insert(regions.at(position(n)), n);
        }
        for n in 0u32..200 {
            let expected: BTreeSet<_> = (n.saturating_sub(1)..=(n + 1).min(199))
                .filter(|&id| id != n)
                .collect();
            assert_eq!(regions.nearby(regions.at(position(n)), n), expected);
        }
    }

    /// SRV-010A: `near` answers whether `nearby` holds an entity without collecting the set, and
    /// `members` lists each occupied region with its entities.
    #[test]
    fn srv_010a_near_agrees_with_nearby_and_members_lists_the_occupied_regions() {
        let mut regions = Regions::new(16.0, 1);
        let at = |n: u32| [n as f32 * 10.0, 0.0, (n % 3) as f32 * 20.0];
        for n in 0..12 {
            regions.insert(regions.at(at(n)), n);
        }
        for origin in 0..12 {
            let region = regions.at(at(origin));
            let nearby = regions.nearby(region, origin);
            for entity in 0..14 {
                assert_eq!(
                    regions.near(region, entity, origin),
                    nearby.contains(&entity),
                    "{origin} {entity}"
                );
            }
        }
        let listed: BTreeSet<EntityId> = regions
            .members()
            .flat_map(|(_, members)| members.iter().copied())
            .collect();
        assert_eq!(listed, (0..12).collect());
        assert!(
            regions
                .members()
                .all(|(region, members)| members.iter().all(|&n| regions.at(at(n)) == region))
        );
    }

    /// ARCH-083: the zone is cut into squares of the configured size, and a player is sent
    /// the entities of the squares within the configured radius of its own: 3×3 at radius 1.
    #[test]
    fn arch_083_square_regions_of_the_configured_size_and_a_three_by_three_interest_area() {
        // Every square of a 7×7 block holds one entity at its centre.
        let centre = |ix: i64, iz: i64| [ix as f32 * 32.0 + 16.0, 5.0, iz as f32 * 32.0 + 16.0];
        let id = |ix: i64, iz: i64| ((ix + 3) * 7 + (iz + 3)) as EntityId;
        let filled = |size, radius| {
            let mut regions = Regions::new(size, radius);
            for ix in -3..=3 {
                for iz in -3..=3 {
                    regions.insert(regions.at(centre(ix, iz)), id(ix, iz));
                }
            }
            regions
        };
        let mut regions = filled(32.0, 1);
        let own = regions.at(centre(0, 0));
        let expected: BTreeSet<EntityId> = (-1..=1)
            .flat_map(|ix| (-1..=1).map(move |iz| (ix, iz)))
            .filter(|&at| at != (0, 0))
            .map(|(ix, iz)| id(ix, iz))
            .collect();
        assert_eq!(expected.len(), 8);
        assert_eq!(regions.nearby(own, id(0, 0)), expected);

        // Squares are half-open on their size, and height does not matter.
        assert!(regions.at([31.99, 900.0, 0.0]) == own);
        assert!(regions.at([32.0, 0.0, 0.0]) != own);
        assert!(regions.at([-0.01, 0.0, 0.0]) != own);
        assert!(regions.within(own, regions.at(centre(1, -1))));
        assert!(!regions.within(own, regions.at(centre(2, 0))));

        // Leaving a square removes the entity from its neighbours' interest.
        regions.remove(regions.at(centre(1, 1)), id(1, 1));
        assert!(!regions.nearby(own, id(0, 0)).contains(&id(1, 1)));

        // The size and the radius are configuration: 16 m squares split what one 32 m square
        // held, and radius 2 widens the area to 5×5.
        let small = Regions::new(16.0, 1);
        assert!(small.at([20.0, 0.0, 20.0]) == small.at([16.0, 0.0, 16.0]));
        assert!(small.at([20.0, 0.0, 20.0]) != small.at([15.9, 0.0, 16.0]));
        let wide = filled(32.0, 2);
        assert_eq!(wide.nearby(wide.at(centre(0, 0)), id(0, 0)).len(), 24);
    }
}
