//! War map controls and overlays on the existing world map and minimap.

use std::collections::BTreeMap;

use cs_formats::{
    layout::{Font, NodeKind},
    table::Value as Cell,
};
use cs_profile::ProfileValue;
use cs_ui::{NodeId, UiEvent, UiFrame, tree::UiTree};

use super::FrontRuntime;
use crate::{
    m10::{field, map, profile_str},
    m12::{integer, list, war_status::objectives},
    session::m10::ClientMessage,
};

type MapNumbers = (BTreeMap<u8, u32>, BTreeMap<u8, i32>, bool);

fn start_shown(row: &ProfileValue) -> bool {
    field(row, "start_shown") != Some(&ProfileValue::Bool(false))
}

impl FrontRuntime {
    fn war_map_row(&self, window: &str, page: Option<u16>) -> Option<(&ProfileValue, u16)> {
        let current = self.player.as_ref()?.zone;
        let page_zones = page.and_then(|id| self.content.tables.get("world_map_pages")?.get(u32::from(id)));
        self.content.profile.list("wkc.war_map")?.iter().find_map(|row| {
            if field(row, "window").and_then(profile_str) != Some(window)
                || (window == map::MAP && integer(row, "page") != page.map(i64::from))
            {
                return None;
            }
            let zone = std::iter::once(current)
                .chain(list(row, "zones").iter().filter_map(|value| match value {
                    ProfileValue::Int(zone) if page.is_some() => u16::try_from(*zone).ok(),
                    _ => None,
                }))
                .find(|&zone| {
                    list(row, "zones").contains(&i64::from(zone).into())
                        && page_zones.is_none_or(|row| map::zone_in(row, "zones", zone))
                })?;
            Some((row, zone))
        })
    }

    pub(in crate::front) fn request_war_map(&mut self, page: u16) {
        let Some((_, zone)) = self.war_map_row(map::MAP, Some(page)) else {
            return;
        };
        let Some(war) = self.war.status.war_for_zone(&self.content.profile, zone) else {
            return;
        };
        if self.war.status.waiting.is_some() {
            return;
        }
        if self.nqp_send(ClientMessage::WarInfoRequest { war }) {
            let timeout = self.content.profile.float("wkc.wait_timeout").unwrap_or(10.0);
            self.war.status.waiting = Some((war, self.time.now + timeout));
        }
    }

    pub(in crate::front) fn close_war_map(&mut self) {
        self.war.status.waiting = None;
    }

    pub(in crate::front) fn war_map_waiting(&self) -> bool {
        self.war.status.waiting.is_some()
    }

    pub(in crate::front) fn war_map_input(&mut self, frame: Option<&UiFrame>, page: Option<u16>) {
        if frame.is_some()
            && self
                .war
                .status
                .waiting
                .is_some_and(|(_, deadline)| self.time.now >= deadline)
        {
            self.war.status.waiting = None;
            let text = self.war_format("wkc.no_reply", &[]);
            self.war_line(text, u32::MAX, false);
        }
        let full_open = self
            .ui
            .windows
            .named_window(map::MAP)
            .and_then(|id| self.ui.windows.window(id))
            .is_some_and(|window| window.accepts_input());
        let action = self
            .input
            .frame
            .actions
            .iter()
            .any(|action| action == "wkc.war_map");
        for (window, page) in [(map::MAP, page), ("minimap", None)] {
            let selected = self
                .war_map_row(window, page)
                .map(|(row, zone)| (row.clone(), zone));
            let Some(id) = self.ui.windows.named_window(window) else {
                continue;
            };
            let can_toggle = window != map::MAP || !self.war_map_waiting();
            let current = self
                .war
                .status
                .maps
                .get(window)
                .copied()
                .unwrap_or_else(|| selected.as_ref().is_some_and(|(row, _)| start_shown(row)));
            let toggle = frame.zip(selected.as_ref()).is_some_and(|(frame, (row, _))| {
                self.ui
                    .windows
                    .window(id)
                    .filter(|window| window.accepts_input())
                    .is_some_and(|ui| {
                        let clicked = control(&ui.tree, row, "toggle")
                            .and_then(|node| ui.tree.node(node).map(|binding| (node, binding)))
                            .is_some_and(|(node, binding)| {
                                matches!(binding.kind, NodeKind::Button { .. })
                                    && frame.events.contains(&UiEvent::Click { node })
                            });
                        clicked || (action && full_open == (window == map::MAP))
                    })
            });
            let show = current ^ (can_toggle && toggle);
            if can_toggle && toggle {
                self.war.status.maps.insert(window, show);
            }
            let totals = selected.as_ref().map(|(_, zone)| self.war_map_totals(*zone));
            let mut full_view = None;
            if let Some(ui) = self.ui.windows.window_mut(id) {
                let tree = &mut ui.tree;
                for row in self
                    .content
                    .profile
                    .list("wkc.war_map")
                    .unwrap_or_default()
                    .iter()
                    .filter(|row| field(row, "window").and_then(profile_str) == Some(window))
                {
                    for node in layer_controls(tree, row, window == "minimap") {
                        tree.set_hidden(node, true);
                    }
                }
                if show && let Some((row, _)) = &selected {
                    for node in layer_controls(tree, row, window == "minimap") {
                        tree.set_hidden(node, false);
                    }
                    if window == "minimap" {
                        full_view = control(tree, row, "full_view").filter(|&id| {
                            tree.node(id)
                                .is_some_and(|node| matches!(node.kind, NodeKind::Image { .. }))
                        });
                    }
                    if let Some((totals, scores, known)) = totals {
                        set_numbers(tree, row, "totals", &totals, if known { "0" } else { "" });
                        set_numbers(tree, row, "scores", &scores, "");
                    }
                }
            }
            if window == "minimap"
                && let Some(hud) = &mut self.hud
            {
                hud.set_minimap_full_view(full_view);
            }
        }
    }

    fn war_map_totals(&self, zone: u16) -> MapNumbers {
        let Some(war_id) = self.war.status.war_for_zone(&self.content.profile, zone) else {
            return Default::default();
        };
        let Some(war) = self.war.status.war(war_id) else {
            return Default::default();
        };
        let mut totals = BTreeMap::new();
        if let Some(owners) = &war.objectives {
            for row in objectives(&self.content, war_id) {
                if let Some(owner) = objective_index(row.get("index")).and_then(|index| owners.get(&index)) {
                    *totals.entry(*owner).or_default() += map::number(row.get("points")).unwrap_or(0) as u32;
                }
            }
        }
        (totals, war.scores.clone(), war.objectives.is_some())
    }

    /// Owners for the objective markers in the current minimap presentation.
    #[cfg(feature = "dev")]
    #[doc(hidden)]
    pub fn war_minimap_owners(&self) -> BTreeMap<u8, u8> {
        self.war_minimap_overlay().owners
    }

    pub(in crate::front) fn war_minimap_overlay(&self) -> crate::m12::war_status::MapOverlay {
        let Some(hud) = &self.hud else {
            return Default::default();
        };
        let Some(player) = &self.player else {
            return Default::default();
        };
        let Some(tree) = self
            .ui
            .windows
            .named_window("minimap")
            .and_then(|id| self.ui.windows.window(id))
            .filter(|window| window.visible())
            .map(|window| &window.tree)
        else {
            return Default::default();
        };
        let [x, _, z] = player.position;
        let Some((bounds, whole, project)) = hud.minimap_war_geometry(tree, &self.content.profile, [x, z])
        else {
            return Default::default();
        };
        let mut overlay = self.war_map_overlay("minimap", None, tree, bounds, whole, project);
        if whole {
            for quad in &mut overlay.quads {
                quad.colour = u32::from_be_bytes([hud.minimap_opacity(), 255, 255, 255]);
            }
        }
        overlay
    }

    pub(in crate::front) fn war_map_overlay(
        &self,
        window: &'static str,
        page: Option<u16>,
        tree: &UiTree,
        bounds: [f32; 4],
        authored: bool,
        project: impl Fn([f32; 2]) -> [f32; 2],
    ) -> crate::m12::war_status::MapOverlay {
        use crate::m12::war_status::{MapLabel, MapOverlay, clip_picture};
        let mut result = MapOverlay::default();
        let Some((binding, zone)) = self.war_map_row(window, page) else {
            return result;
        };
        if !self
            .war
            .status
            .maps
            .get(window)
            .copied()
            .unwrap_or_else(|| start_shown(binding))
        {
            return result;
        }
        let Some(war_id) = self.war.status.war_for_zone(&self.content.profile, zone) else {
            return result;
        };
        let owners = self
            .war
            .status
            .war(war_id)
            .and_then(|war| war.objectives.as_ref());
        let pattern = field(binding, "area").and_then(profile_str).unwrap_or("a{n:02}");
        let group = field(binding, "group")
            .and_then(profile_str)
            .map_or_else(|| tree.root(), |path| tree.find(path.split('/')));
        for row in
            objectives(&self.content, war_id).filter(|row| map::number(row.get("zone")) == Some(zone.into()))
        {
            let Some(index) = objective_index(row.get("index")) else {
                continue;
            };
            let area = authored
                .then(|| {
                    let path = crate::m12::indexed(pattern, index, false);
                    let node = tree.find_from(group?, path.split('/'))?;
                    matches!(tree.node(node)?.kind, NodeKind::Area { .. })
                        .then(|| map::node_rect(tree, node))
                        .flatten()
                })
                .flatten()
                .or_else(|| {
                    let Cell::List(area) = row.get("area")? else {
                        return None;
                    };
                    let [Cell::F32(x), Cell::F32(z), Cell::F32(x1), Cell::F32(z1)] = area.as_slice() else {
                        return None;
                    };
                    let [l, t] = project([*x, *z]);
                    let [r, b] = project([*x1, *z1]);
                    Some([l, t, r, b])
                });
            let Some(area) = area else { continue };
            let Some((cut, _)) = clip_picture(area, bounds, [0.0, 0.0, 1.0, 1.0]) else {
                continue;
            };
            if let Some(owner) = owners.and_then(|owners| owners.get(&index))
                && let Some(picture) = list(binding, "pictures")
                    .iter()
                    .find(|pic| integer(pic, "owner") == Some(i64::from(*owner)))
                && let Some(asset) = field(picture, "texture").and_then(profile_str)
                && let [
                    ProfileValue::Float(u),
                    ProfileValue::Float(v),
                    ProfileValue::Float(u1),
                    ProfileValue::Float(v1),
                ] = list(picture, "uv")
                && let Some((rect, uv)) =
                    clip_picture(area, bounds, [*u as f32, *v as f32, *u1 as f32, *v1 as f32])
            {
                #[cfg(feature = "dev")]
                result.owners.insert(index, *owner);
                result.quads.push(cs_ui::draw::UiQuad {
                    texture: cs_ui::draw::UiTexture::Asset(asset.into()),
                    rect,
                    uv,
                    colour: u32::MAX,
                    filter: tree.scale().filter(),
                });
            }
            if let Some(style) = field(binding, "labels") {
                let role = field(style, "style").and_then(profile_str).unwrap_or("body");
                result.labels.push(MapLabel {
                    text: map::number(row.get("points")).unwrap_or_default().to_string(),
                    rect: cut,
                    font: Font {
                        role: role.into(),
                        size: 12.0,
                        bold: true,
                        italic: false,
                    },
                    colour: integer(style, "colour").unwrap_or(u32::MAX.into()) as u32,
                });
            }
        }
        result
    }
}

fn objective_index(value: Option<Cell<'_>>) -> Option<u8> {
    u8::try_from(map::number(value)?).ok()
}

fn control(tree: &UiTree, row: &ProfileValue, key: &str) -> Option<NodeId> {
    let path = field(row, key).and_then(profile_str)?;
    tree.find(path.split('/'))
}

fn layer_controls(tree: &UiTree, row: &ProfileValue, minimap: bool) -> Vec<NodeId> {
    let paths = |key| match field(row, key) {
        Some(ProfileValue::Record(values)) => values.values().filter_map(profile_str).collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    let names = list(row, "show")
        .iter()
        .filter_map(profile_str)
        .chain(paths("totals"))
        .chain(paths("scores"));
    let full_view = minimap.then(|| control(tree, row, "full_view")).flatten();
    names
        .filter_map(|path| tree.find(path.split('/')))
        .chain(full_view)
        .collect()
}

fn set_numbers(
    tree: &mut UiTree,
    row: &ProfileValue,
    key: &str,
    values: &BTreeMap<u8, impl ToString>,
    missing: &str,
) {
    if let Some(ProfileValue::Record(paths)) = field(row, key) {
        for (nation, path) in paths {
            if let (Ok(nation), Some(path)) = (nation.parse(), profile_str(path))
                && let Some(node) = tree.find(path.split('/')).and_then(|node| tree.node_mut(node))
                && matches!(node.kind, NodeKind::Text(_))
            {
                node.text = Some(
                    values
                        .get(&nation)
                        .map_or_else(|| missing.to_owned(), ToString::to_string),
                );
            }
        }
    }
}
