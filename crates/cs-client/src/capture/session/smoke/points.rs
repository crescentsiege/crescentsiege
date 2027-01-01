//! TST-042 step 1 (#252): the create screen's stat points, spent as a player spends them before `create`.
//!
//! GST-121's `points_left` check refuses `create` while the row in use has points left, so the step presses the
//! stats' `stat_up.{key}` buttons first (GST-117). The stats come from the profile's `creation_stats` in `order`
//! (GST-110), each within the least and most points `creation_stat_limits` allow it (the server refuses any other
//! split, GST-112). The points go one at a time to each stat in turn, as a player spreading them would; a stat at its
//! limit takes no more and the next one takes them. Every press is checked against the points the screen still shows.
//! A button whose stat is below its limit and whose press spends nothing, at each of a few places on it, fails the step
//! (Q-2642): a player would meet the same button. The failure names the button, the places pressed and the controls
//! over them, rather than pressing `create` into the refusal box.

use cs_engine::assets::Result;
use cs_formats::layout::NodeKind;
use cs_platform::input::{CursorPosition, MouseButton};
use cs_profile::{Profile, engine::server::CREATION_STAT_LIMITS};
use cs_ui::{NodeId, tree::UiTree};
use serde_json::{Value as Json, json};

use super::{CREATE, click, id, string, uint};
use crate::{capture::session::live::Live, front::FrontRuntime};

/// How many places on one button a press is tried at before the button counts as spending nothing.
const PRESS_TRIES: usize = 3;

/// A creation stat the create screen shows (GST-110): its `ui_key`, and the fewest and most points the profile's
/// creation limits let it take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Stat {
    pub key: String,
    pub min: u16,
    pub max: u16,
}

/// GST-110, GST-112: the profile's creation stats in `order`, with their limits for a row of `points` (none without
/// a `creation_stat_limits` row: from 0 to all of them).
pub(super) fn stats(profile: &Profile, points: u16) -> Vec<Stat> {
    let tables = &profile.front_data().creation;
    let limits = tables.table(CREATION_STAT_LIMITS);
    let mut stats: Vec<_> = tables
        .table("creation_stats")
        .into_iter()
        .flat_map(|table| table.rows())
        .filter_map(|row| {
            let limit = limits.and_then(|table| table.get(id(row)?));
            let bound = |name| {
                limit
                    .and_then(|row| uint(row, name))
                    .map(|value| u16::try_from(value).unwrap_or(u16::MAX))
            };
            let stat = Stat {
                key: string(row, "ui_key")?.to_owned(),
                min: bound("min_points").unwrap_or(0),
                max: bound("max_points").unwrap_or(points).min(points),
            };
            Some((uint(row, "order")?, stat))
        })
        .collect();
    stats.sort_by_key(|(order, _)| *order);
    stats.into_iter().map(|(_, stat)| stat).collect()
}

/// The points each stat ends with when `points` in all are shared from `floor` (what each must keep at least) up
/// to `ceiling` (the most each may take): one point at a time to each stat in turn below its ceiling, round after
/// round. `None` when a floor lies above its ceiling, the floors already take more than `points`, or the ceilings
/// cannot take them all.
pub(super) fn share(floor: &[u16], ceiling: &[u16], points: u16) -> Option<Vec<u16>> {
    if floor.len() != ceiling.len() || floor.iter().zip(ceiling).any(|(least, most)| least > most) {
        return None;
    }
    let mut shared = floor.to_vec();
    let mut left = points.checked_sub(
        floor
            .iter()
            .try_fold(0u16, |sum, &value| sum.checked_add(value))?,
    )?;
    while left > 0 {
        let mut placed = false;
        for (value, &most) in shared.iter_mut().zip(ceiling) {
            if left > 0 && *value < most {
                *value += 1;
                left -= 1;
                placed = true;
            }
        }
        if !placed {
            return None;
        }
    }
    Some(shared)
}

/// What one button did with a press.
enum Press {
    Spent,
    /// The press, at each place tried, spent nothing: the places and why, for the report.
    Nothing(Json),
}

/// GST-117, GST-121, Q-2642: spends the row's `points` with the stats' `stat_up` buttons until the screen shows none
/// left, and reports the points put on each stat. A button that spends nothing below its stat's limit fails.
pub(super) fn spend(live: &mut Live<'_>, stats: &[Stat], points: u16) -> Result<Json> {
    let shown = live.front.create_points_left();
    if shown != Some(points) {
        return Err(format!(
            "the create screen shows {shown:?} points left, but the profile's creation row gives {points}"
        )
        .into());
    }
    if points == 0 {
        return Ok(json!({"points": 0}));
    }
    let floor: Vec<_> = stats.iter().map(|stat| stat.min).collect();
    let ceiling: Vec<_> = stats.iter().map(|stat| stat.max).collect();
    let plan = share(&floor, &ceiling, points).ok_or_else(|| {
        format!(
            "the profile's creation stats and their limits allow no split of the row's {points} points: {}",
            json!(stats_json(stats))
        )
    })?;
    let mut spent = vec![0u16; stats.len()];
    loop {
        let left = live
            .front
            .create_points_left()
            .ok_or("the create screen closed while its stat points were spent")?;
        if left == 0 {
            break;
        }
        // The first stat in order short of its share, so below its limit; with none, the screen shows points the
        // shares do not account for.
        let Some((stat, index)) = spent
            .iter()
            .zip(&plan)
            .position(|(now, planned)| now < planned)
            .and_then(|index| Some((stats.get(index)?, index)))
        else {
            return Err(format!(
                "{left} of the row's {points} stat points remain though every stat has its share; limits {}, spent {}",
                json!(stats_json(stats)),
                spent_json(stats, &spent)
            )
            .into());
        };
        match press_stat_up(live, &stat.key, left)? {
            Press::Spent => {
                if let Some(now) = spent.get_mut(index) {
                    *now += 1;
                }
            }
            // Q-2642: no share moves to another stat; a player would meet the same button.
            Press::Nothing(tried) => {
                return Err(format!(
                    "stat_up.{key} spent nothing while {key} was below its limit and {left} of the row's {points} \
                     stat points remained, so create would be refused (GST-121 points_left, Q-2642); button {tried}, \
                     limits {}, spent {}",
                    json!(stats_json(stats)),
                    spent_json(stats, &spent),
                    key = stat.key,
                )
                .into());
            }
        }
    }
    Ok(json!({"points": points, "spent": spent_json(stats, &spent)}))
}

fn stats_json(stats: &[Stat]) -> Vec<Json> {
    stats
        .iter()
        .map(|stat| json!({"stat": stat.key, "min": stat.min, "max": stat.max}))
        .collect()
}

/// The points put on each stat, by its `ui_key`.
fn spent_json(stats: &[Stat], spent: &[u16]) -> Json {
    Json::Object(
        stats
            .iter()
            .zip(spent)
            .map(|(stat, &points)| (stat.key.clone(), json!(points)))
            .collect(),
    )
}

/// Presses `stat_up.{key}` and reports whether the screen then shows fewer than `left` points. A press that spends
/// nothing is tried again at another place on the button, those not under another control first, up to
/// [`PRESS_TRIES`] places.
fn press_stat_up(live: &mut Live<'_>, key: &str, left: u16) -> Result<Press> {
    let role = format!("stat_up.{key}");
    match shown(&mut live.front, &role) {
        None => {
            return Ok(Press::Nothing(
                json!({"role": role, "reason": "the create window has no such button"}),
            ));
        }
        Some(false) => {
            return Ok(Press::Nothing(
                json!({"role": role, "button": button_state(&mut live.front, &role), "reason": "the button is hidden"}),
            ));
        }
        // The create window may still slide in (GST-116): wait for a place on the button inside the viewport.
        Some(true) => live.until(&format!("{CREATE}.{role} on screen"), |front| {
            !press_places(front, &role).is_empty()
        })?,
    }
    let mut tried = Vec::new();
    for attempt in 0..PRESS_TRIES {
        let Some(place) = press_places(&mut live.front, &role).into_iter().nth(attempt) else {
            break;
        };
        click(live, place.point, MouseButton::Left)?;
        if let Some(posted) = live.front.state().boxes.first() {
            return Err(format!(
                "pressing {role} posted the {:?} box: {:?}",
                posted.role, posted.text
            )
            .into());
        }
        if live.front.create_points_left().is_some_and(|now| now < left) {
            return Ok(Press::Spent);
        }
        tried.push(json!({"x": place.point.x, "y": place.point.y, "under": place.under}));
    }
    let node = button_state(&mut live.front, &role);
    Ok(Press::Nothing(
        json!({"role": role, "button": node, "presses": tried}),
    ))
}

/// Whether the create window's `role` button is shown; `None` when the window has no such control.
fn shown(front: &mut FrontRuntime, role: &str) -> Option<bool> {
    let window = front.ui.windows.named_window(CREATE)?;
    let button = front.control(window, role)?;
    Some(
        front
            .ui
            .windows
            .window(window)
            .is_some_and(|window| window.tree.is_visible(button)),
    )
}

/// A place to press a button, and the controls laid over it there that take presses (by control ID).
struct Place {
    point: CursorPosition,
    under: Vec<String>,
}

/// The places on the create window's `role` button a player may press: the centre and the centres of its quarters,
/// each inside the button's hit area and the viewport, those with no other control over them first. None when the
/// button does not resolve or is hidden.
fn press_places(front: &mut FrontRuntime, role: &str) -> Vec<Place> {
    let [width, height] = front.ui.windows.viewport();
    let Some(window) = front.ui.windows.named_window(CREATE) else {
        return Vec::new();
    };
    let Some(button) = front.control(window, role) else {
        return Vec::new();
    };
    let Some(tree) = front.ui.windows.window(window).map(|window| &window.tree) else {
        return Vec::new();
    };
    let Some(node) = tree.node(button).filter(|_| tree.is_visible(button)) else {
        return Vec::new();
    };
    let [left, top, right, bottom] = node.hit.unwrap_or(node.rect);
    let across = |from: i32, to: i32| {
        let span = to.saturating_sub(from);
        [from + span / 2, from + span / 4, from + span - span / 4]
    };
    let mut seen = Vec::new();
    let mut places = Vec::new();
    for y in across(top, bottom) {
        for x in across(left, right) {
            if seen.contains(&(x, y)) {
                continue;
            }
            seen.push((x, y));
            let point = CursorPosition {
                x: f64::from(x),
                y: f64::from(y),
            };
            if (0.0..f64::from(width)).contains(&point.x)
                && (0.0..f64::from(height)).contains(&point.y)
                && node.hit_test(point)
            {
                places.push(Place {
                    point,
                    under: over(tree, button, point),
                });
            }
        }
    }
    places.sort_by_key(|place| !place.under.is_empty());
    places
}

/// The visible controls after `button` in its window's tree, so laid over it, that take a press at `point` (UIS-031:
/// buttons, areas, statics, entries, lists, sliders and trees; a text passes presses on), by control ID.
fn over(tree: &UiTree, button: NodeId, point: CursorPosition) -> Vec<String> {
    let inside_button = |mut id: NodeId| {
        while let Some(parent) = tree.node(id).and_then(|node| node.parent()) {
            if parent == button {
                return true;
            }
            id = parent;
        }
        false
    };
    tree.visible_nodes()
        .filter(|&(id, node)| {
            id > button
                && !inside_button(id)
                && !node.disabled
                && !node.ignores_input
                && matches!(
                    node.kind,
                    NodeKind::Button { .. }
                        | NodeKind::Area { .. }
                        | NodeKind::Static
                        | NodeKind::Entry(_)
                        | NodeKind::List { .. }
                        | NodeKind::Slider { .. }
                        | NodeKind::Tree
                )
                && node.hit_test(point)
        })
        .map(|(_, node)| node.control_id.clone())
        .collect()
}

/// The button's placed rectangles and input state, for a report of a button that spent nothing.
fn button_state(front: &mut FrontRuntime, role: &str) -> Json {
    let Some(window) = front.ui.windows.named_window(CREATE) else {
        return Json::Null;
    };
    let Some(button) = front.control(window, role) else {
        return Json::Null;
    };
    let Some(tree) = front.ui.windows.window(window).map(|window| &window.tree) else {
        return Json::Null;
    };
    tree.node(button).map_or(Json::Null, |node| {
        json!({
            "control": node.control_id,
            "rect": node.rect,
            "hit": node.hit,
            "visible": tree.is_visible(button),
            "disabled": node.disabled,
            "ignores_input": node.ignores_input,
            "look": format!("{:?}", node.button_visual),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // GST-117, GST-112 (#252): the points go one at a time to each stat in turn from its least, never past its most.
    #[test]
    fn tst_042_stat_points_are_shared_in_turn_within_the_limits() {
        assert_eq!(share(&[0, 0], &[9, 9], 3), Some(vec![2, 1]));
        assert_eq!(share(&[1, 0, 0], &[9, 1, 9], 6), Some(vec![3, 1, 2]));
        assert_eq!(share(&[0, 0], &[0, 4], 3), Some(vec![0, 3]));
        assert_eq!(share(&[], &[], 0), Some(vec![]));
    }

    // GST-112 (#252): floors above the points, or ceilings too low to take them all, leave no split.
    #[test]
    fn tst_042_stat_points_without_a_split_give_none() {
        assert_eq!(share(&[2, 2], &[9, 9], 3), None);
        assert_eq!(share(&[0, 0], &[1, 1], 3), None);
        assert_eq!(share(&[], &[], 1), None);
        // A least above its most leaves no split.
        assert_eq!(share(&[2, 0], &[1, 9], 3), None);
    }
}
