use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, HashMap, VecDeque};
use std::f64::consts::TAU;

use cs_formats::walk::WalkGrid;

use super::{Npc, Settings, Tactics, Zone};
use crate::data::AttackStyle;

pub(super) fn xz([x, _, z]: [f32; 3]) -> [f32; 2] {
    [x, z]
}

pub(in crate::zone) fn distance(a: [f32; 3], b: [f32; 3]) -> f64 {
    let [ax, ay, az] = a.map(f64::from);
    let [bx, by, bz] = b.map(f64::from);
    let (x, y, z) = (ax - bx, ay - by, az - bz);
    (x * x + y * y + z * z).sqrt()
}

pub(super) fn horizontal(a: [f32; 2], b: [f32; 2]) -> f64 {
    let [ax, az] = a.map(f64::from);
    let [bx, bz] = b.map(f64::from);
    (ax - bx).hypot(az - bz)
}

fn interpolate(from: [f32; 2], to: [f32; 2], fraction: f64) -> [f32; 2] {
    let [x, z] = from.map(f64::from);
    let [tx, tz] = to.map(f64::from);
    [(x + (tx - x) * fraction) as f32, (z + (tz - z) * fraction) as f32]
}

pub(super) fn toward(from: [f32; 2], to: [f32; 2], metres: f64) -> [f32; 2] {
    let distance = horizontal(from, to);
    if distance == 0.0 {
        to
    } else {
        interpolate(from, to, metres / distance)
    }
}

pub(super) fn contains(rect: Option<[f32; 4]>, [x, z]: [f32; 2]) -> bool {
    rect.is_none_or(|[xmin, zmin, xmax, zmax]| (xmin..=xmax).contains(&x) && (zmin..=zmax).contains(&z))
}

/// WLD-057. Intersect the straight segment with the first edge it would cross.
pub(super) fn confine(from: [f32; 2], to: [f32; 2], rect: Option<[f32; 4]>) -> [f32; 2] {
    let Some([xmin, zmin, xmax, zmax]) = rect else {
        return to;
    };
    let mut fraction = 1.0_f64;
    for (((a, b), low), high) in from.into_iter().zip(to).zip([xmin, zmin]).zip([xmax, zmax]) {
        let boundary = b.clamp(low, high);
        if boundary != b {
            fraction = fraction.min((f64::from(boundary) - f64::from(a)) / (f64::from(b) - f64::from(a)));
        }
    }
    let [x, z] = interpolate(from, to, fraction.clamp(0.0, 1.0));
    [x.clamp(xmin, xmax), z.clamp(zmin, zmax)]
}

/// WLD-056. The point an unowned chaser heads for, with or without slot reservations.
pub(super) fn chase_goal(
    from: [f32; 3],
    target: [f32; 3],
    chase_slot: Option<u16>,
    body_radius: f32,
    settings: &Settings,
) -> [f32; 2] {
    let radius = settings.chase_gap + f64::from(body_radius);
    if !settings.reserve_chase_slots {
        chase_point(from, target, settings.chase_slots, radius)
    } else if let Some(slot) = chase_slot {
        chase_slot_point(target, settings.chase_slots, slot, radius)
    } else {
        chase_line_point(from, target, radius)
    }
}

/// WLD-061 with `npc.leash_from = chase_point` (Q-1456): the walk-grid cell square of half-side `leash`
/// around `from` (columns and rows clamped to the grid) does not hold the target's cell.
pub(super) fn outside_cell_square(grid: &WalkGrid, from: [f32; 3], target: [f32; 3], leash: f64) -> bool {
    let header = &grid.header;
    let side = f64::from(header.cell_size);
    if !(side > 0.0 && side.is_finite()) {
        return false;
    }
    let raw = |value: f64, origin: f32| ((value - f64::from(origin)) / side).floor();
    let [x0, z0] = header.origin;
    let [x, z] = xz(from).map(f64::from);
    let [target_x, target_z] = xz(target).map(f64::from);
    // A target off the grid has no cell inside it; its unclamped index lies outside every clamped range.
    let [i, j] = grid.cell(xz(target)).map_or_else(
        || [raw(target_x, x0), raw(target_z, z0)],
        |cell| cell.map(f64::from),
    );
    let clamp = |index: f64, count: u32| index.clamp(0.0, f64::from(count.saturating_sub(1)));
    let columns = clamp(raw(x - leash, x0), header.columns)..=clamp(raw(x + leash, x0), header.columns);
    let rows = clamp(raw(z - leash, z0), header.rows)..=clamp(raw(z + leash, z0), header.rows);
    !columns.contains(&i) || !rows.contains(&j)
}

pub(super) fn chase_point(from: [f32; 3], target: [f32; 3], slots: u16, radius: f64) -> [f32; 2] {
    let slot = nearest_chase_slot(from, target, slots, radius, 0).unwrap_or(0);
    chase_slot_point(target, slots, slot, radius)
}

pub(super) fn nearest_chase_slot(
    from: [f32; 3],
    target: [f32; 3],
    slots: u16,
    radius: f64,
    occupied: u16,
) -> Option<u16> {
    let [x, z] = xz(target).map(f64::from);
    let [from_x, from_z] = xz(from).map(f64::from);
    let mut best = f64::INFINITY;
    let mut nearest = None;
    let roundoff = 8.0 * f64::EPSILON * radius * (from_x - x).hypot(from_z - z);
    for slot in 0..slots {
        if occupied & (1 << slot) != 0 {
            continue;
        }
        let (sin, cos) = slot_direction(slots, slot);
        // Maximize the dot product, accounting for roundoff in symmetric slots.
        let score = -radius * ((from_x - x) * cos + (from_z - z) * sin);
        if score < best - roundoff {
            best = score;
            nearest = Some(slot);
        }
    }
    nearest
}

fn slot_direction(slots: u16, slot: u16) -> (f64, f64) {
    (f64::from(slot) * TAU / f64::from(slots)).sin_cos()
}

pub(super) fn chase_slot_point(target: [f32; 3], slots: u16, slot: u16, radius: f64) -> [f32; 2] {
    let (sin, cos) = slot_direction(slots, slot);
    let [x, z] = xz(target).map(f64::from);
    [(x + radius * cos) as f32, (z + radius * sin) as f32]
}

pub(super) fn chase_line_point(from: [f32; 3], target: [f32; 3], radius: f64) -> [f32; 2] {
    let [x, z] = xz(target).map(f64::from);
    let [from_x, from_z] = xz(from).map(f64::from);
    let (dx, dz) = (from_x - x, from_z - z);
    let distance = dx.hypot(dz);
    if distance == 0.0 {
        return [(x + radius) as f32, z as f32];
    }
    [
        (x + radius * dx / distance) as f32,
        (z + radius * dz / distance) as f32,
    ]
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ReachResult {
    OutsideRange,
    GiveUp,
    InReach,
    InRange,
}

pub(super) fn reach(npc: &Npc, target: [f32; 3], settings: &Settings) -> ReachResult {
    reach_at(&npc.tactics, npc.position, target, settings)
}

fn reach_at(tactics: &Tactics, from: [f32; 3], target: [f32; 3], settings: &Settings) -> ReachResult {
    let mut d = settings.distance(from, target);
    let body = f64::from(tactics.body_radius);
    if settings.reach_less_radius {
        d -= body;
    }
    if settings.reach_truncate {
        d = d.floor();
    }
    let attack_range = f64::from(tactics.attack_range);
    let threshold = match tactics.attack_style {
        AttackStyle::Ranged if settings.ranged_reach > 0.0 => settings.ranged_reach,
        AttackStyle::Ranged => attack_range,
        AttackStyle::Melee => settings.melee_reach + body,
    };
    // WLD-060: the first row that holds, so a target outside the confine gives up whatever its distance.
    if !contains(tactics.confine, xz(target)) {
        ReachResult::GiveUp
    } else if d > attack_range {
        ReachResult::OutsideRange
    } else if d < threshold {
        ReachResult::InReach
    } else {
        ReachResult::InRange
    }
}

/// SKS-081: the reach test of an NPC that acts by casting. The cast's range (`in_range`) stands
/// for the attack range and reach of WLD-060's table, whose rows keep their order: a target
/// outside the confine gives up whether or not the cast would reach it.
pub(super) fn cast_reach(
    confine: Option<[f32; 4]>,
    target: [f32; 3],
    in_range: impl FnOnce() -> bool,
) -> ReachResult {
    if !contains(confine, xz(target)) {
        ReachResult::GiveUp
    } else if !in_range() {
        ReachResult::OutsideRange
    } else {
        ReachResult::InReach
    }
}

pub(super) fn route(zone: &Zone, npc: &Npc, goal: [f32; 2]) -> Option<VecDeque<[f32; 2]>> {
    let data = &zone.simulation.data;
    let id = zone.map.server.id;
    let bounds = npc.tactics.confine;
    if !contains(bounds, goal) {
        return None;
    }
    let from = xz(npc.position);
    if let Some(grid) = data.walk_grid(id) {
        find_route(grid, from, goal, bounds, zone.simulation.npc.route_max_cells)
    } else {
        (data.is_npc_walkable(id, from) && data.is_npc_walkable(id, goal)).then(|| VecDeque::from([goal]))
    }
}

type Cell = [u32; 2];

/// Each distance is a sum of straight and diagonal hops. Evaluating the
/// components together keeps equal paths tied independently of hop order.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Cost {
    straight: u32,
    diagonal: u32,
}

impl Cost {
    fn between([i, j]: Cell, [x, z]: Cell) -> Self {
        let (dx, dz) = (i.abs_diff(x), j.abs_diff(z));
        Self {
            straight: dx.abs_diff(dz),
            diagonal: dx.min(dz),
        }
    }

    fn plus(self, other: Self) -> Self {
        Self {
            straight: self.straight + other.straight,
            diagonal: self.diagonal + other.diagonal,
        }
    }

    fn value(self) -> f64 {
        f64::from(self.straight) + f64::from(self.diagonal) * std::f64::consts::SQRT_2
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Open {
    estimate: Cost,
    cost: Cost,
    cell: Cell,
}

impl Ord for Open {
    fn cmp(&self, other: &Self) -> Ordering {
        let [i, j] = self.cell;
        let [other_i, other_j] = other.cell;
        self.estimate
            .value()
            .total_cmp(&other.estimate.value())
            .then_with(|| (j, i).cmp(&(other_j, other_i)))
            .then_with(|| self.cost.value().total_cmp(&other.cost.value()))
    }
}

impl PartialOrd for Open {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn centre(grid: &WalkGrid, cell: Cell) -> [f32; 2] {
    let [x, z] = grid.header.origin.map(f64::from);
    let [i, j] = cell.map(f64::from);
    let side = f64::from(grid.header.cell_size);
    [(x + (i + 0.5) * side) as f32, (z + (j + 0.5) * side) as f32]
}

/// WLD-059. A* with octile costs and a fixed row/column priority.
fn find_route(
    grid: &WalkGrid,
    from: [f32; 2],
    goal: [f32; 2],
    bounds: Option<[f32; 4]>,
    limit: usize,
) -> Option<VecDeque<[f32; 2]>> {
    let start = grid.cell(from).filter(|&cell| grid.is_cell_walkable(cell))?;
    let end = grid.cell(goal).filter(|&cell| grid.is_cell_walkable(cell))?;
    let cost = Cost::default();
    let mut queue = BinaryHeap::from([Reverse(Open {
        estimate: Cost::between(start, end),
        cost,
        cell: start,
    })]);
    let mut visited = HashMap::from([(start, (cost, start))]);
    let mut expanded = 0;
    while let Some(Reverse(Open {
        cost, cell: [i, j], ..
    })) = queue.pop()
    {
        let cell = [i, j];
        if visited.get(&cell).is_none_or(|(best, _)| *best != cost) {
            continue;
        }
        if cell == end {
            let mut course = VecDeque::from([goal]);
            let mut cursor = visited.get(&cell)?.1;
            while cursor != start {
                course.push_front(centre(grid, cursor));
                cursor = visited.get(&cursor)?.1;
            }
            return Some(course);
        }
        if expanded == limit {
            break;
        }
        expanded += 1;
        for di in -1..=1 {
            for dj in -1..=1 {
                let (Some(x), Some(z)) = (i.checked_add_signed(di), j.checked_add_signed(dj)) else {
                    continue;
                };
                let next = [x, z];
                if next == cell
                    || !grid.is_cell_walkable(next)
                    || (next != end && !contains(bounds, centre(grid, next)))
                    || (di != 0
                        && dj != 0
                        && !(grid.is_cell_walkable([i, z]) && grid.is_cell_walkable([x, j])))
                {
                    continue;
                }
                let next_cost = cost.plus(Cost::between(cell, next));
                if visited
                    .get(&next)
                    .is_some_and(|(best, _)| best.value() <= next_cost.value())
                {
                    continue;
                }
                visited.insert(next, (next_cost, cell));
                queue.push(Reverse(Open {
                    cost: next_cost,
                    estimate: next_cost.plus(Cost::between(next, end)),
                    cell: next,
                }));
            }
        }
    }
    None
}

/// A step ends at a bend so its single movement sample follows the route.
pub(super) fn advance(mut from: [f32; 2], points: &mut VecDeque<[f32; 2]>, mut metres: f64) -> [f32; 2] {
    let origin = from;
    while let Some(&next) = points.front() {
        let [ox, oz] = origin.map(f64::from);
        let [x, z] = from.map(f64::from);
        let [tx, tz] = next.map(f64::from);
        let (dx, dz) = (x - ox, z - oz);
        let (nx, nz) = (tx - x, tz - z);
        if dx * nz != dz * nx || dx * nx + dz * nz < 0.0 {
            break;
        }
        let distance = nx.hypot(nz);
        if metres < distance {
            return toward(from, next, metres);
        }
        metres -= distance;
        from = next;
        points.pop_front();
    }
    from
}

#[cfg(test)]
mod tests {
    use cs_formats::{walk::Flags, zone_server::SpawnMove};
    use cs_profile::{
        Profile,
        engine::{engine_tables, profile_schema},
    };

    use crate::data::Aggression;

    use super::*;

    #[test]
    fn reserved_chase_slots_exclude_occupied_slots_and_fall_back_to_the_line() {
        let target = [10.0, 0.0, 10.0];
        let from = [13.0, 4.0, 13.0];
        assert_eq!(nearest_chase_slot(from, target, 4, 5.0, 0), Some(0));
        assert_eq!(nearest_chase_slot(from, target, 4, 5.0, 1), Some(1));
        assert_eq!(nearest_chase_slot(from, target, 4, 5.0, 0b1111), None);
        assert_eq!(nearest_chase_slot([7.0, 0.0, 9.0], target, 4, 0.0, 0), Some(0));
        assert_eq!(chase_slot_point(target, 4, 1, 5.0), [10.0, 15.0]);
        assert_eq!(chase_line_point([13.0, 0.0, 14.0], target, 5.0), [13.0, 14.0]);
        assert_eq!(chase_line_point(target, target, 5.0), [15.0, 10.0]);
    }

    #[test]
    fn t_wld_07_astar_never_cuts_blocked_corners_and_breaks_ties_by_row() {
        let grid = WalkGrid::new(
            [0.0, 0.0],
            1.0,
            5,
            5,
            Flags::default(),
            vec![
                1, 1, 1, 1, 1, 1, 1, 0, 1, 1, 1, 1, 0, 1, 1, 1, 1, 0, 1, 1, 1, 1, 1, 1, 1,
            ],
        )
        .unwrap();
        let from = [0.5, 2.5];
        let goal = [4.75, 2.25];
        assert_eq!(
            find_route(&grid, from, goal, None, 64).unwrap(),
            [[1.5, 1.5], [1.5, 0.5], [2.5, 0.5], [3.5, 0.5], [3.5, 1.5], goal]
        );
        assert!(find_route(&grid, from, goal, Some([0.0, 1.0, 5.0, 4.0]), 64).is_none());
        assert!(find_route(&grid, from, goal, None, 1).is_none());
        assert_eq!(
            confine([2.0, 2.0], [8.0, 5.0], Some([0.0, 0.0, 4.0, 4.0])),
            [4.0, 3.0]
        );
    }

    /// SKS-081 and WLD-060: a caster's reach test keeps the table's row order. A target outside
    /// the confine gives up whether the cast would reach it or not (and its range is then not
    /// asked for); inside it, the cast's range decides between out of range and in reach.
    #[test]
    fn sks_081_caster_reach_tests_the_confine_before_the_cast_range() {
        let confine = Some([0.0, 0.0, 10.0, 10.0]);
        let (inside, outside) = ([5.0, 0.0, 5.0], [12.0, 0.0, 5.0]);
        for (bounds, target, in_range, reach) in [
            (confine, outside, false, ReachResult::GiveUp),
            (confine, outside, true, ReachResult::GiveUp),
            (confine, inside, false, ReachResult::OutsideRange),
            (confine, inside, true, ReachResult::InReach),
            (None, outside, false, ReachResult::OutsideRange),
            (None, outside, true, ReachResult::InReach),
        ] {
            let mut asked = false;
            let result = cast_reach(bounds, target, || {
                asked = true;
                in_range
            });
            assert_eq!(result, reach, "{bounds:?} {target:?} {in_range}");
            assert_eq!(
                asked,
                reach != ReachResult::GiveUp,
                "the first row that holds decides"
            );
        }
    }

    #[test]
    fn t_wld_09_reach_results_for_both_styles_and_nearest_chase_slots() {
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let mut settings = Settings::load(&profile).unwrap();
        settings.ranged_reach = 4.0;
        let mut tactics = Tactics {
            cast_ticks: 0,
            cast_skill: None,
            special_skill: None,
            heal_skill: None,
            attack_style: AttackStyle::Melee,
            body_radius: 1.0,
            strike_radius: 1.0,
            attack_range: 6.0,
            confine: Some([0.0, 0.0, 100.0, 100.0]),
            walk_speed: 0.0,
            run_speed: 0.0,
            move_speed_factor: 1.0,
            attack_ticks: 0,
            search_range: 0.0,
            chase_range: 0.0,
            aggression: Aggression::Peaceful,
            family: 0,
            flags: Default::default(),
            movement: SpawnMove::Stand,
        };
        let from = [1.0, 0.0, 1.0];
        for style in [AttackStyle::Melee, AttackStyle::Ranged] {
            tactics.attack_style = style;
            for less in [false, true] {
                settings.reach_less_radius = less;
                for truncate in [false, true] {
                    settings.reach_truncate = truncate;
                    for (pos, reach) in [
                        ([1.0, 9.0, 1.0], ReachResult::OutsideRange),
                        ([-1.0, 0.0, 1.0], ReachResult::GiveUp),
                        // Outside both the confine and the range: the confine row comes first.
                        ([-9.0, 0.0, 1.0], ReachResult::GiveUp),
                        ([1.0, 3.9, 1.0], ReachResult::InReach),
                        ([1.0, 5.2, 1.0], ReachResult::InRange),
                    ] {
                        assert_eq!(reach_at(&tactics, from, pos, &settings), reach);
                    }
                    let y = if less { 7.5 } else { 6.5 };
                    assert_eq!(
                        reach_at(&tactics, from, [1.0, y, 1.0], &settings),
                        if truncate {
                            ReachResult::InRange
                        } else {
                            ReachResult::OutsideRange
                        }
                    );
                }
            }
        }

        // Q-1455: with `npc.distance = horizontal` a target 5 m above is in reach or range as at its
        // horizontal distance; in 3D the height pushes it out.
        settings.reach_less_radius = false;
        settings.reach_truncate = false;
        tactics.attack_style = AttackStyle::Melee;
        for (x, level_result, above_3d) in [
            (3.0, ReachResult::InReach, ReachResult::InRange),
            (5.0, ReachResult::InRange, ReachResult::OutsideRange),
        ] {
            let level = [x, 0.0, 1.0];
            let above = [x, 5.0, 1.0];
            settings.horizontal_distance = false;
            assert_eq!(reach_at(&tactics, from, level, &settings), level_result, "{x}");
            assert_eq!(reach_at(&tactics, from, above, &settings), above_3d, "{x}");
            settings.horizontal_distance = true;
            assert_eq!(reach_at(&tactics, from, above, &settings), level_result, "{x}");
        }
        settings.horizontal_distance = false;

        let target = [10.0, 0.0, 10.0];
        assert_eq!(chase_point([2.0, 0.0, 10.0], target, 8, 7.0), [3.0, 10.0]);
        assert_eq!(chase_point([13.0, 4.0, 13.0], target, 4, 7.0), [17.0, 10.0]);
        assert_eq!(chase_point([10.0, 2.0, 10.0], target, 8, 7.0), [17.0, 10.0]);
        tactics.body_radius = 5.0;
        tactics.attack_range = 3.0;
        for style in [AttackStyle::Melee, AttackStyle::Ranged] {
            tactics.attack_style = style;
            for less in [false, true] {
                settings.reach_less_radius = less;
                assert_eq!(
                    reach_at(&tactics, [3.0, 0.0, 10.0], target, &settings),
                    if less {
                        ReachResult::InReach
                    } else {
                        ReachResult::OutsideRange
                    }
                );
            }
        }
    }
}
