//! Buff bar and status picking in the world UI.

use cs_formats::{layout::Rect, table::Value};
use cs_profile::engine::{
    hud::{self as config, HudSettings, WindowRole},
    items_ui, skills_ui,
};
use cs_ui::{NodeId, UiEvent, UiFrame, tree::UiTree};

use crate::{
    front::{FrontRuntime, Screen},
    hud::{Text, windows::Lookup},
    items::core::window_at,
    session::messages::{ClientMessage, ServerMessage, state_bits},
    skills::buffs::Icon,
    world::pick::Effects,
};

impl FrontRuntime {
    pub(super) fn observe_buffs(&mut self, message: &ServerMessage) {
        let Some(hud) = &mut self.hud else { return };
        let own = self.world_entities.as_ref().and_then(|world| world.store.own());
        let ServerMessage::StatusUpdate { full, set, removed } = message else {
            return;
        };
        let profile = &self.content.profile;
        let options = items_ui::Options::from_profile(profile);
        let data = super::item_runtime::data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let text = Text {
            profile,
            catalog: &self.content.strings,
            language: &self.options.language,
        };
        let lines = hud.buffs.update(*full, set, removed, &data, text, self.time.now);
        let (states, blind) = hud.buffs.states(&data);
        if let Some(controls) = &mut self.world_controls {
            controls.set_status_states(states, blind);
        }
        let mut effects = Effects::default();
        if let Some(world) = &mut self.world_entities
            && let Some(own) = own
        {
            world.hide_other_characters = hud.buffs.hide_others;
            world
                .store
                .set_own_status_stunned(states & state_bits::STUNNED != 0);
            world.store.set_status_visuals(
                own,
                hud.buffs.visuals(self.content.tables.get("statuses")),
                self.time.now,
            );
            if world.hide_other_characters {
                world.select(None, &mut effects);
            }
            if states & state_bits::STUNNED != 0 {
                world.targeting.stop(&mut effects);
            }
        }
        for line in lines {
            hud.information(&mut self.ui.windows, text, line);
        }
        if !effects.messages.is_empty() {
            if let Some(controls) = &mut self.world_controls {
                controls.stop_chase();
            }
            self.cursor.set_auto_attack(false);
            for message in effects.messages {
                let _ = self.send_world(message);
            }
            self.update_target_bar(false);
        }
    }

    /// The hovered buff entry's tooltip text and colour as drawn once the pointer has rested (HUD-043).
    #[doc(hidden)]
    pub fn buff_tooltip(&self) -> Option<(String, u32)> {
        let hud = self.hud.as_deref()?;
        let profile = &self.content.profile;
        let options = items_ui::Options::from_profile(profile);
        let data = super::item_runtime::data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let text = Text {
            profile,
            catalog: &self.content.strings,
            language: &self.options.language,
        };
        let (_, value, colour) = hud.buffs.tooltip(&data, text, self.time.now, 0.0)?;
        Some((value, colour))
    }

    pub(super) fn prepare_buffs(&mut self) {
        if self.screen != Screen::World {
            return;
        }
        let per_row = i32::from(self.buffs_per_row().max(1));
        let Some(hud) = &mut self.hud else { return };
        let profile = &self.content.profile;
        let ui = &mut self.ui.windows;
        hud.refresh_buff_layers(ui, profile, self.time.now);
        let Some(id) = hud
            .windows
            .id(WindowRole::BuffBar)
            .filter(|_| hud.windows.has_layout(ui, WindowRole::BuffBar))
        else {
            return;
        };
        let options = items_ui::Options::from_profile(profile);
        let data = super::item_runtime::data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let shown = hud.buffs.shown(&data).collect::<Vec<_>>();
        let bar = hud
            .windows
            .tree(ui, WindowRole::BuffBar)
            .and_then(|tree| Lookup::new(profile, WindowRole::BuffBar, tree, None).find(tree, "img_bar"));
        if shown.is_empty() {
            if let Some((tree, bar)) = hud.windows.tree_mut(ui, WindowRole::BuffBar).zip(bar) {
                place_bar(tree, bar, None);
            }
            hud.buffs.place(Vec::new());
            hud.windows.show(ui, WindowRole::BuffBar, false);
            return;
        }
        let icon =
            config::buffs_icon(profile).map(|v| (v * ui.scale().factor() as f32).round().max(1.0) as i32);
        let above =
            (HudSettings::from_profile(profile).buffs_above_mail * ui.scale().factor() as f32).round() as i32;
        let top = hud
            .windows
            .tree(ui, WindowRole::HpBar)
            .and_then(|tree| {
                Lookup::new(profile, WindowRole::HpBar, tree, None)
                    .find(tree, "img_mail_normal")
                    .and_then(|mail| tree.node(mail))
            })
            .map_or(0, |node| node.rect[1].saturating_sub(above));
        let right = config::buffs_attach_to(profile)
            .and_then(|name| ui.named_window(name))
            .filter(|&attach| attach != id)
            .and_then(|attach| ui.window(attach))
            .filter(|window| window.visible() && window.tree.root().is_some())
            .map_or(ui.viewport()[0] as i32, |window| window.rect()[0]);
        let Some(geometry) = hud
            .windows
            .tree(ui, WindowRole::BuffBar)
            .map(|tree| BarGeometry::new(tree, bar, icon, [right, top], per_row, shown.len()))
        else {
            return;
        };
        let icons = shown
            .into_iter()
            .zip(geometry.icons)
            .map(|(entry, rect)| Icon::new(entry, rect, &data))
            .collect();
        hud.buffs.place(icons);
        if ui.window(id).is_some_and(|window| !window.visible()) && !self.input.hud_hidden() {
            ui.show_managed(id);
        }
        let [left, top, _, _] = geometry.region;
        ui.move_to(id, [left, top]);
        ui.set_region(id, geometry.region);
        if let Some((tree, bar)) = hud.windows.tree_mut(ui, WindowRole::BuffBar).zip(bar) {
            place_bar(tree, bar, geometry.bar);
        }
    }

    pub(super) fn buff_input(&mut self, frame: &mut UiFrame, trade_active: bool) {
        let Some(hud) = &mut self.hud else { return };
        let hit = frame
            .input
            .cursor
            .filter(|&point| {
                !trade_active
                    && self.ui.messages.focused().is_none_or(|dialog| {
                        frame.input.left.double
                            && dialog.request().role == crate::hud::RESPAWN_PROMPT
                            && !dialog.tree.hit_root(point)
                    })
                    && self.screen == Screen::World
                    && window_at(&self.ui.windows, point, |_| true)
                        .is_some_and(|id| hud.windows.id(WindowRole::BuffBar) == Some(id))
            })
            .and_then(|point| Some((hud.buffs.entry_at(point)?, point)));
        hud.buffs.track_hover(hit, self.time.now);
        let Some((entry, _)) = hit else { return };
        frame.mouse_used = true;
        self.input.frame.mouse.left = Default::default();
        self.input.frame.mouse.right = Default::default();
        let left = std::mem::take(&mut frame.input.left);
        let right = std::mem::take(&mut frame.input.right);
        if left.double && entry.cancellable {
            let _ = self.send_world(ClientMessage::StatusCancel {
                instance: entry.instance,
            });
            return;
        }
        if right.press {
            self.pick_skill_status(entry.instance);
        }
    }

    pub(super) fn skill_ready_audio(&mut self, frame: &mut UiFrame) {
        let Some(hud) = &mut self.hud else { return };
        let profile = &self.content.profile;
        let options = skills_ui::Options::from_profile(profile);
        let count = hud.items.hotkey.cooldowns.tick(profile, &options, self.time.now);
        if let Some(Value::Asset(asset)) = options
            .ready_sound
            .and_then(|id| self.content.tables.get("sound")?.get(id)?.get("asset"))
        {
            frame.events.extend((0..count).map(|_| UiEvent::PlaySound {
                asset: asset.to_owned(),
            }));
        }
    }
}

/// HUD-041 placement of the buff bar for a number of shown icons.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct BarGeometry {
    /// The window region, widened leftward by one icon width per icon in the first row.
    pub(crate) region: Rect,
    /// Icon rects from the right edge leftward, then down one icon height per row.
    pub(crate) icons: Vec<Rect>,
    /// `img_bar` at its layout offset and size from the region's top-left corner, as a fixed cap.
    pub(crate) bar: Option<Rect>,
}

impl BarGeometry {
    /// `icon` is the scaled icon size, and `right`/`top` the edges the window keeps.
    pub(crate) fn new(
        tree: &UiTree,
        bar: Option<NodeId>,
        [w, h]: [i32; 2],
        [right, top]: [i32; 2],
        per_row: i32,
        count: usize,
    ) -> Self {
        let per_row = per_row.max(1);
        // Layout rects are scaled and relative to the authored root origin.
        let [base_width, base_height] = tree
            .root()
            .and_then(|root| tree.layout_rect(root))
            .map_or([0; 2], |[left, top, right, bottom]| {
                [right.saturating_sub(left), bottom.saturating_sub(top)]
            });
        let count = i32::try_from(count).unwrap_or(i32::MAX);
        let added_width = w.saturating_mul(count.min(per_row));
        let left = right.saturating_sub(base_width.saturating_add(added_width));
        let rows = count.saturating_add(per_row - 1) / per_row;
        let bottom = top.saturating_add(base_height.max(h.saturating_mul(rows)));
        let icons = (0..count)
            .map(|i| {
                let x = right.saturating_sub(w.saturating_mul(i % per_row));
                let y = top.saturating_add(h.saturating_mul(i / per_row));
                [x.saturating_sub(w), y, x, y.saturating_add(h)]
            })
            .collect();
        let bar = bar.and_then(|bar| tree.layout_rect(bar)).map(|[l, t, r, b]| {
            [
                left.saturating_add(l),
                top.saturating_add(t),
                left.saturating_add(r),
                top.saturating_add(b),
            ]
        });
        Self {
            region: [left, top, right, bottom],
            icons,
            bar,
        }
    }
}

/// Shows `img_bar` at `rect`, or hides it while the list is empty (HUD-041).
pub(crate) fn place_bar(tree: &mut UiTree, bar: NodeId, rect: Option<Rect>) {
    tree.set_hidden(bar, rect.is_none());
    if let Some(rect) = rect
        && let Some(node) = tree.node_mut(bar)
    {
        node.rect = rect;
    }
}

#[cfg(test)]
mod tests {
    use cs_formats::layout;
    use cs_ui::placement::UiScale;

    use super::*;

    const RIGHT: i32 = 800;
    const TOP: i32 = 100;
    const PER_ROW: i32 = 10;

    /// A synthetic buff bar: a 15 x 32 root authored away from the origin, filled by a 15 x 32 `img_bar`.
    #[allow(clippy::unwrap_used)]
    fn buff_bar(scale: f64) -> (UiTree, NodeId) {
        let layout = layout::read(
            b"format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect=[40,60,55,92]\n\
              [[root.children]]\nid='img_bar'\nkind='image'\nrect=[0,0,15,32]\n",
        )
        .unwrap();
        let tree = UiTree::new(&layout.root, UiScale::resolve(Some(scale), 1.0));
        let bar = tree.find(["img_bar"]).unwrap();
        (tree, bar)
    }

    #[test] // TST-044 playtest regression: the bar piece was stretched across the icons.
    #[allow(clippy::unwrap_used)]
    fn hud_041_img_bar_keeps_its_layout_size_as_a_cap_left_of_the_icons() {
        for scale in [1, 2] {
            let (mut tree, bar) = buff_bar(f64::from(scale));
            let [bar_width, bar_height] = [15 * scale, 32 * scale];
            let [w, h] = [24 * scale, 24 * scale];

            place_bar(&mut tree, bar, None);
            assert!(tree.node(bar).unwrap().hidden, "no buffs: img_bar is hidden");

            for count in [1, 3, 21] {
                let geometry = BarGeometry::new(&tree, Some(bar), [w, h], [RIGHT, TOP], PER_ROW, count);
                let first_row = i32::try_from(count).unwrap().min(PER_ROW);
                let [left, top, right, _] = geometry.region;
                assert_eq!(right, RIGHT, "{count} buffs: the right edge stays put");
                assert_eq!(top, TOP);
                assert_eq!(
                    left,
                    RIGHT - bar_width - w * first_row,
                    "{count} buffs: widened leftward by one icon width per first-row icon"
                );
                let rect = geometry.bar.unwrap();
                assert_eq!(
                    [rect[2] - rect[0], rect[3] - rect[1]],
                    [bar_width, bar_height],
                    "{count} buffs at scale {scale}: img_bar keeps its layout size"
                );
                assert_eq!(
                    [rect[0], rect[1]],
                    [left, top],
                    "{count} buffs: img_bar sits at the left edge"
                );
                let leftmost = geometry.icons.iter().map(|icon| icon[0]).min().unwrap();
                assert_eq!(
                    rect[2], leftmost,
                    "{count} buffs: img_bar caps the icons on their left"
                );
                assert_eq!(geometry.icons.len(), count);

                place_bar(&mut tree, bar, geometry.bar);
                let node = tree.node(bar).unwrap();
                assert!(!node.hidden, "{count} buffs: img_bar is shown");
                assert_eq!(node.rect, rect);
            }

            place_bar(&mut tree, bar, None);
            assert!(
                tree.node(bar).unwrap().hidden,
                "the list emptied: img_bar is hidden again"
            );
        }
    }
}
