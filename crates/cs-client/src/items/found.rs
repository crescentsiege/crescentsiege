//! IWN-070A (Q-2499) and IWN-021A (Q-2538): the marks an item search puts on the item instances whose names contain
//! its text, and the picture drawn over a marked icon. The storage and inventory searches share them.

use std::collections::BTreeSet;

use cs_profile::ProfileValue;
use cs_ui::{
    draw::{UiDrawList, UiFilter, UiQuad, UiTexture},
    windows::WindowManager,
};

use super::core::{Cell, Core, Data, Place};

/// IWN-070A: `iwn.found.tint`'s default.
const FOUND_TINT: u32 = 0x46FF_FF80;

/// The item instances (serials) the last search marked.
#[derive(Debug, Default)]
pub(crate) struct Found {
    serials: BTreeSet<u64>,
    /// When the marks were made; `iwn.found.frames` play from then.
    at: f64,
    /// The time of the current frame, for the marks' frames.
    now: f64,
}

impl Found {
    /// Takes all marks off.
    pub(super) fn clear(&mut self) {
        self.serials.clear();
    }

    /// Takes all marks off, then marks every item of `areas` whose name as its tooltip shows it contains `text`,
    /// letters compared without regard to case. An empty text marks nothing. Returns the first marked place, in
    /// place order (area, then index).
    pub(super) fn search(
        &mut self,
        core: &Core,
        data: &Data<'_>,
        own_name: &str,
        text: &str,
        areas: &[u8],
    ) -> Option<Place> {
        self.serials.clear();
        self.at = self.now;
        let text = text.to_lowercase();
        if text.is_empty() {
            return None;
        }
        let mut first = None;
        for (&place, item) in core
            .copy
            .slots
            .iter()
            .filter(|(place, _)| areas.contains(&place.0))
        {
            let name = super::tooltip::display_name(data, item.item, own_name).to_lowercase();
            if name.contains(&text) {
                self.serials.insert(item.serial);
                first.get_or_insert(place);
            }
        }
        first
    }

    /// Keeps the frame's time for the marks' frames, and takes the mark off every item instance that is no longer in
    /// one of `areas`.
    pub(super) fn tick(&mut self, core: &Core, now: f64, areas: &[u8]) {
        self.now = now;
        if self.serials.is_empty() {
            return;
        }
        let kept: BTreeSet<u64> = core
            .copy
            .slots
            .iter()
            .filter(|(place, _)| areas.contains(&place.0))
            .map(|(_, item)| item.serial)
            .collect();
        self.serials.retain(|serial| kept.contains(serial));
    }

    /// A picture over each of `cells` whose item is marked, drawn after the icon and its tint: the frames of
    /// `iwn.found.frames` one after another for `iwn.found.frame_time` s each, part `iwn.found.uv` of each; with no
    /// frames, the tint `iwn.found.tint`. A held icon's cell and a hidden cell get none.
    pub(super) fn draw<'a>(
        &self,
        core: &Core,
        ui: &WindowManager,
        data: &Data<'_>,
        cells: impl IntoIterator<Item = &'a Cell>,
        list: &mut UiDrawList,
    ) {
        if self.serials.is_empty() {
            return;
        }
        let profile = data.profile;
        let frames: Vec<&str> = profile
            .list("iwn.found.frames")
            .unwrap_or_default()
            .iter()
            .filter_map(|frame| match frame {
                ProfileValue::Str(id) => Some(id.as_str()),
                _ => None,
            })
            .collect();
        let frame_time = profile.float("iwn.found.frame_time").unwrap_or(0.1);
        let frame = (frame_time > 0.0)
            .then(|| ((self.now - self.at) / frame_time).floor())
            .filter(|step| step.is_finite() && *step >= 0.0)
            .map_or(0, |step| step as usize);
        let texture = frames.get(frame.checked_rem(frames.len()).unwrap_or(0)).copied();
        let mut uv = [0.0, 0.0, 1.0, 1.0];
        if let Some(values) = profile.list("iwn.found.uv") {
            for (target, value) in uv.iter_mut().zip(values) {
                *target = match value {
                    ProfileValue::Float(value) => *value as f32,
                    ProfileValue::Int(value) => *value as f32,
                    _ => *target,
                };
            }
        }
        let tint = profile
            .int("iwn.found.tint")
            .and_then(|tint| u32::try_from(tint).ok())
            .unwrap_or(FOUND_TINT);
        for cell in cells {
            if core.icon_held(cell.node)
                || !core
                    .item(cell.source)
                    .is_some_and(|item| self.serials.contains(&item.serial))
            {
                continue;
            }
            let Some(node) = ui
                .window(cell.window)
                .filter(|window| window.tree.is_visible(cell.node))
                .and_then(|window| window.tree.node(cell.node))
            else {
                continue;
            };
            let rect = node.rect.map(|value| value as f32);
            list.quads.push(match texture {
                Some(id) => UiQuad {
                    rect,
                    texture: UiTexture::MappedAsset {
                        id: id.into(),
                        angle: 0.0,
                    },
                    uv,
                    colour: u32::MAX,
                    filter: UiFilter::Point,
                },
                None => UiQuad {
                    rect,
                    texture: UiTexture::Solid,
                    uv: [0.0; 4],
                    colour: tint,
                    filter: UiFilter::Point,
                },
            });
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::session::messages::ItemInst;

    fn instance(serial: u64) -> ItemInst {
        ItemInst {
            serial,
            item: 100,
            count: 1,
            durability: 0,
            state: 0,
            expires: None,
            props: Vec::new(),
        }
    }

    /// IWN-021A (Q-2538), IWN-070A (Q-2499): a mark belongs to the item instance. It stays while the instance moves
    /// between the searched areas, goes when it leaves them and does not come back when it returns.
    #[test]
    fn iwn_021a_q2538_a_mark_goes_when_its_instance_leaves_the_searched_areas() {
        const BAG: u8 = 1;
        const EXTRA: u8 = 3;
        const WORN: u8 = 0;
        let mut core = Core::default();
        core.copy.slots.insert((BAG, 0), instance(7));
        core.copy.slots.insert((EXTRA, 1), instance(8));
        core.copy.slots.insert((BAG, 2), instance(9));
        let mut found = Found::default();
        found.serials.extend([7, 8, 9]);
        found.tick(&core, 1.5, &[BAG, EXTRA]);
        assert!((found.now - 1.5).abs() < 1e-9, "the frame's time is kept");
        assert_eq!(found.serials, BTreeSet::from([7, 8, 9]));
        // Bag to extra area: still searched, the mark stays.
        let moved = core.copy.slots.remove(&(BAG, 0)).unwrap();
        core.copy.slots.insert((EXTRA, 0), moved);
        // Extra area to a worn place: the mark goes.
        let worn = core.copy.slots.remove(&(EXTRA, 1)).unwrap();
        core.copy.slots.insert((WORN, 1), worn);
        found.tick(&core, 1.6, &[BAG, EXTRA]);
        assert_eq!(found.serials, BTreeSet::from([7, 9]));
        // Back in the bag, it has no mark.
        let back = core.copy.slots.remove(&(WORN, 1)).unwrap();
        core.copy.slots.insert((BAG, 3), back);
        found.tick(&core, 1.7, &[BAG, EXTRA]);
        assert_eq!(found.serials, BTreeSet::from([7, 9]));
        // Gone from the copy: the mark goes too.
        core.copy.slots.remove(&(BAG, 2));
        found.tick(&core, 1.8, &[BAG, EXTRA]);
        assert_eq!(found.serials, BTreeSet::from([7]));
    }
}
