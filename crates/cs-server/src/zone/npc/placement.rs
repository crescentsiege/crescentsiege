use std::f64::consts::TAU;

use cs_formats::zone_server::{SpawnArea, SpawnHeading};
use cs_script::Rng;

use crate::data::{ResolvedSpawn, ServerData};

use super::super::ZoneMap;
use super::Settings;

pub(super) fn heading(heading: SpawnHeading, rng: &Rng) -> f32 {
    match heading {
        SpawnHeading::Radians(radians) => radians,
        SpawnHeading::Random => ((rng.real() * TAU) as f32).min(std::f32::consts::TAU.next_down()),
    }
}

/// Draw a new home (WLD-092). Respawn can supply the previous position for the fallback.
pub(super) fn position(
    map: &ZoneMap,
    data: &ServerData,
    settings: &Settings,
    resolved: ResolvedSpawn<'_>,
    previous: Option<[f32; 3]>,
    rng: &Rng,
) -> [f32; 3] {
    let spawn = resolved.spawn;
    if let Some(point) = spawn.position {
        return map.ground_point(point).unwrap_or(point);
    }
    let reference_y = previous.map_or(0.0, |[_, y, _]| y);
    let Some(area) = spawn.area else {
        return map.server.data.start.position;
    };
    for _ in 0..settings.placement_tries {
        let Some([x, z]) = draw(area, settings, rng) else {
            break;
        };
        let confined = spawn
            .confine
            .is_none_or(|[xmin, zmin, xmax, zmax]| (xmin..=xmax).contains(&x) && (zmin..=zmax).contains(&z));
        if confined
            && data.is_npc_walkable(map.server.id, [x, z])
            && let Some(ground) = map.ground_point([x, reference_y, z])
        {
            return ground;
        }
    }

    if let Some(previous) = previous {
        return previous;
    }
    let (SpawnArea::Rect { rect: [x, z, ..] } | SpawnArea::Circle { circle: [x, z, _] }) = area;
    let fallback = [x, reference_y, z];
    map.ground_point(fallback).unwrap_or(fallback)
}

fn draw(area: SpawnArea, settings: &Settings, rng: &Rng) -> Option<[f32; 2]> {
    match area {
        SpawnArea::Rect { rect } => rect_point(rect, settings.min_span, settings.whole_metres, rng),
        SpawnArea::Circle {
            circle: [x, z, radius],
        } => Some(disc([x, z], radius, rng)),
    }
}

pub(in crate::zone) fn disc([x, z]: [f32; 2], radius: f32, rng: &Rng) -> [f32; 2] {
    let distance = f64::from(radius) * rng.real().sqrt();
    let (sin, cos) = (rng.real() * TAU).sin_cos();
    [
        (f64::from(x) + distance * cos) as f32,
        (f64::from(z) + distance * sin) as f32,
    ]
}

pub(in crate::zone) fn rect_point(
    [x1, z1, x2, z2]: [f32; 4],
    min_span: f64,
    whole_metres: bool,
    rng: &Rng,
) -> Option<[f32; 2]> {
    Some([
        axis(x1, x2, min_span, whole_metres, rng)?,
        axis(z1, z2, min_span, whole_metres, rng)?,
    ])
}

fn axis(a: f32, b: f32, min_span: f64, whole_metres: bool, rng: &Rng) -> Option<f32> {
    let (lo, hi) = (f64::from(a.min(b)), f64::from(a.max(b)));
    if hi - lo < min_span {
        return Some(a);
    }
    // With no whole number in [min, max] the axis draws as without `whole_metres` (Q-1552).
    let (first, last) = (lo.ceil(), hi.floor());
    if whole_metres && first <= last {
        // Beyond the RNG's integer range, sample as reals and round to a whole metre.
        // f32 already has whole-metre precision at such coordinates.
        if first >= i64::MIN as f64 && last < i64::MAX as f64 {
            return rng.int_in(first as i64, last as i64).map(|draw| draw as f32);
        }
        return Some((first + (last - first) * rng.real()).round() as f32);
    }
    Some((lo + (hi - lo) * rng.real()) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WLD-092 (Q-1552): with `whole_metres` and no whole number in [min, max] an axis draws
    /// uniformly in [min, max]; one that holds whole numbers still draws only those.
    #[test]
    fn wld_092_whole_metres_without_a_whole_number_draws_uniformly_in_the_span() {
        let rng = Rng::seeded(1552);
        let draws: Vec<[f32; 2]> = (0..400)
            .filter_map(|_| rect_point([0.2, 0.2, 0.8, 0.8], 0.0, true, &rng))
            .collect();
        // Every draw succeeds, so placement never falls back to the area's first corner.
        assert_eq!(draws.len(), 400);
        assert!(!draws.contains(&[0.2, 0.2]));
        for axis in 0..2 {
            let values: Vec<f32> = draws.iter().map(|draw| draw[axis]).collect();
            assert!(values.iter().all(|v| (0.2..=0.8).contains(v)), "{values:?}");
            // Spread over the span: each third of it is drawn.
            for third in 0..3 {
                let low = 0.2 + 0.2 * third as f32;
                assert!(
                    values.iter().any(|v| (low..low + 0.2).contains(v)),
                    "axis {axis} third {third}"
                );
            }
        }
        // Mixed: x has no whole number, z holds 1 and 2 only.
        for _ in 0..100 {
            let [x, z] = rect_point([3.1, 0.6, 3.9, 2.4], 0.0, true, &rng).unwrap();
            assert!((3.1..=3.9).contains(&x), "{x}");
            assert!(z == 1.0 || z == 2.0, "{z}");
        }
    }
}
