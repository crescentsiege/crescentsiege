//! World map marks, the player arrow and finder animation (HLP-065 to HLP-067).

use super::*;

impl FrontRuntime {
    pub(in crate::front) fn helper_map_overlay(&self) -> Option<crate::m10::overlay::MapOverlay> {
        let id = self.nqp_window(MAP)?;
        let window = self.ui.windows.window(id).filter(|window| window.visible())?;
        let tree = &window.tree;
        let player = self.player.as_ref()?;
        let page = self.nqp.map.page?;
        let row = self.map_page(page)?;
        let profile = &self.content.profile;
        let projection = map::projection(profile, tree, row, self.nqp_nation());
        let area_notes = self.map_rect("area_notes");
        let scale = tree.scale().factor() as f32;
        let filter = tree.scale().filter();
        let zones = map::zone_in(row, "zones", player.zone);
        let mut overlay = crate::m10::overlay::MapOverlay {
            root: tree.root()?,
            popups: POPUPS
                .iter()
                .filter_map(|role| self.nqp_control(MAP, role))
                .collect(),
            quads: Vec::new(),
            war: projection.map_or_else(Default::default, |p| {
                self.war_map_overlay(MAP, Some(page), tree, p.pixels, true, |point| p.project(point))
            }),
            tooltip: None,
        };
        let mut hovered = None;
        if let Some(proj) = projection.filter(|_| zones)
            && row.get("npc_marks") == Some(Cell::Bool(true))
            && let Some(style) = profile.get("hlp.world_map.npc_mark")
        {
            for location in self
                .content
                .tables
                .get("quest_locations")
                .into_iter()
                .flat_map(|table| table.rows())
            {
                let Some(zone) = map::number(location.get("zone")) else {
                    continue;
                };
                if location.get("map_mark") != Some(Cell::Bool(true))
                    || map::column(location.get("kind")) != Some("npc")
                    || map::number(location.get("template")).is_none()
                    || !map::zone_in(row, "zones", zone as u16)
                {
                    continue;
                }
                let Some(Cell::List(points)) = location.get("points") else {
                    continue;
                };
                let point = [player.character.summary.nation, 0]
                    .into_iter()
                    .find_map(|nation| {
                        points.iter().find_map(|point| {
                            let field = |key| {
                                point
                                    .record_fields()?
                                    .find_map(|(name, value)| (name == key).then(|| value.clone()))
                            };
                            if map::number(field("nation")) != Some(nation.into()) {
                                return None;
                            }
                            Some([map::float(field("x"))?, map::float(field("z"))?])
                        })
                    });
                let Some(point) = point.and_then(|point| proj.point(point)) else {
                    continue;
                };
                let name = map::column(location.get("name"))
                    .map(|id| self.nqp_text(id, &[]))
                    .unwrap_or_default();
                let Some(mut marker) = map::marker(style, point, scale, name) else {
                    continue;
                };
                if let Some(quad) = marker.quad(point, proj.pixels, filter) {
                    if let Some(cursor) = self
                        .nqp
                        .map
                        .cursor
                        .filter(|&cursor| map::contains(quad.rect, cursor))
                        && POPUPS.iter().all(|role| !self.map_shown(role))
                    {
                        if let Some(asset) = field(style, "hover_image").and_then(profile_str) {
                            marker.image = asset.to_owned();
                        }
                        let colour = profile
                            .int("hlp.world_map.npc_colour")
                            .unwrap_or(i64::from(u32::MAX)) as u32;
                        overlay.tooltip = Some((cursor, marker.text.clone(), colour));
                        if let Some(previous) =
                            hovered.replace(marker.quad(point, proj.pixels, filter).unwrap_or(quad))
                        {
                            overlay.quads.push(previous);
                        }
                    } else {
                        overlay.quads.push(quad);
                    }
                }
            }
        }
        overlay.quads.extend(hovered);
        if let Some(area) = area_notes {
            let editor = self.nqp.map.editor.as_ref();
            let saved = self.stored_map_notes();
            let mut notes = saved
                .iter()
                .enumerate()
                .map(|(index, note)| {
                    editor
                        .filter(|editor| editor.index == Some(index))
                        .map_or(note, |editor| &editor.note)
                })
                .chain(
                    editor
                        .filter(|editor| editor.index.is_none())
                        .map(|editor| &editor.note),
                );
            overlay.quads.extend(
                notes
                    .by_ref()
                    .filter(|note| note.page == page)
                    .filter_map(|note| self.map_note_marker(note, area, scale))
                    .filter_map(|marker| marker.quad(marker.pos, area, filter)),
            );
        }
        if let Some(proj) = projection.filter(|_| zones) {
            let [x, _, z] = player.position;
            if let Some(point) = proj
                .point([x, z])
                .filter(|&point| map::contains(proj.pixels, point))
                && player.heading.is_finite()
            {
                let [l, t, r, b] = proj.pixels;
                let divisor = profile.int("hlp.world_map.arrow_divisor").unwrap_or(60).max(1);
                let size = (b - t) / divisor as f32;
                let [tip, notch, left, right] =
                    cs_render::hud::minimap::arrow_vertices(point, size, player.heading)
                        .map(|[x, y]| [x.clamp(l, r), y.clamp(t, b)]);
                let colour = profile.int("hlp.world_map.arrow_colour").unwrap_or(0xff00ff00) as u32;
                for [[x, y], [x1, y1], [x2, y2]] in [[tip, notch, left], [tip, right, notch]] {
                    overlay.quads.push(cs_ui::draw::UiQuad {
                        texture: cs_ui::draw::UiTexture::SolidTriangle,
                        rect: [x, y, x1, y1],
                        uv: [x2, y2, 0.0, 0.0],
                        colour,
                        filter: cs_ui::draw::UiFilter::Point,
                    });
                }
            }
        }
        if let (Some(proj), Some(name), Some(arrow)) = (
            projection,
            &self.nqp.map.finder,
            profile.get("hlp.world_map.find_arrow"),
        ) && let Some(ProfileValue::Float(step)) = field(arrow, "step")
            && let Some(size) = row_int(arrow, "size")
        {
            let frames = map_list(arrow, "frames");
            let elapsed = (self.time.now - self.nqp.map.finder_at).max(0.0);
            if !frames.is_empty()
                && *step > 0.0
                && let Some(image) = frames
                    .get((elapsed / step) as usize % frames.len())
                    .and_then(profile_str)
            {
                let size = size as f32 * scale;
                for row in self.find_rows() {
                    if map::column(row.get("name")).is_none_or(|id| self.nqp_text(id, &[]) != *name) {
                        continue;
                    }
                    if let Some([x, y]) = map::float(row.get("x"))
                        .zip(map::float(row.get("z")))
                        .and_then(|(x, z)| proj.point([x, z]))
                    {
                        let marker = map::Marker {
                            pos: [x, y - size * 0.5],
                            image: image.to_owned(),
                            size,
                            text: String::new(),
                        };
                        if let Some(quad) = marker.quad(marker.pos, proj.pixels, filter) {
                            overlay.quads.push(quad);
                        }
                    }
                }
            }
        }
        Some(overlay)
    }
}
