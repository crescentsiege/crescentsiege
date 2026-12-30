//! Zone minimap navigation and HUD-150 to HUD-157 presentation.

use std::collections::BTreeMap;

use crate::session::messages::{EntityKind, ServerMessage, state_bits};
use cs_formats::table::{RowRef, Table, Value as Column};
use cs_profile::engine::hud::{
    self, ColourRuleUse, HudSettings, HudString, Relation, RelationUse, WindowRole,
};
use cs_render::hud::minimap as paint;
use cs_ui::{
    NodeId, UiEvent, UiFrame, UiRuntime,
    controls::{ControlState, Controls},
    draw::UiDrawList,
    input::CursorPosition,
    tree::UiTree,
    windows::WindowManager,
};
use cs_world::entities::{Entity, EntityStore, Kind, Life};

use super::{
    Hud, Text, rules,
    windows::{Lookup, set_text},
};

#[derive(Debug)]
pub(super) struct Minimap {
    zoom: f32,
    alpha: i32,
    last_setting: Option<i32>,
    bounds: Option<[[f32; 2]; 2]>,
    full_view: Option<NodeId>,
    held: Option<(NodeId, f64)>,
    hover: Option<(CursorPosition, f64)>,
    party: BTreeMap<u64, PartyDot>,
    party_id: Option<u32>,
}

#[derive(Debug, Default)]
struct PartyDot {
    entity: Option<u32>,
    nation: Option<u8>,
    known_zone: Option<u16>,
    position: Option<(u16, [f32; 2])>,
}

impl PartyDot {
    fn member(&mut self, zone: u16, entity: Option<u32>) {
        if self.position.is_some_and(|(reported, _)| reported != zone) {
            self.position = None;
        }
        self.known_zone = Some(zone);
        self.entity = entity;
    }
}

impl Minimap {
    pub fn new(profile: &cs_profile::Profile, settings: &HudSettings, class: u16) -> Self {
        let mut map = Self {
            zoom: settings.minimap_zoom,
            alpha: HudSettings::minimap_alpha_steps(profile).into(),
            last_setting: None,
            bounds: None,
            full_view: None,
            held: None,
            hover: None,
            party: BTreeMap::new(),
            party_id: None,
        };
        map.reset(profile, settings, class);
        map
    }

    pub fn reset(&mut self, profile: &cs_profile::Profile, settings: &HudSettings, class: u16) {
        self.zoom = hud::minimap_zoom_by_class(profile)
            .iter()
            .find(|row| row.classes.contains(&class))
            .map_or(settings.minimap_zoom, |row| row.zoom)
            .clamp(settings.minimap_zoom_min, settings.minimap_zoom_max);
        self.bounds = None;
        self.full_view = None;
        self.held = None;
        self.hover = None;
    }

    pub fn observe_party(&mut self, own: Option<u64>, message: &ServerMessage) {
        match message {
            ServerMessage::PartyInfo { party, .. } if self.party_id != Some(*party) => {
                self.party.clear();
                self.party_id = Some(*party);
            }
            ServerMessage::PartyMember { member } if Some(member.id) != own => {
                let dot = self.party.entry(member.id).or_default();
                dot.member(member.zone, member.entity);
                dot.nation = Some(member.nation);
            }
            ServerMessage::PartyMemberInfo {
                member, zone, entity, ..
            } if Some(*member) != own => {
                self.party.entry(*member).or_default().member(*zone, *entity);
            }
            ServerMessage::PartyPositions { positions } => {
                for point in positions.iter().filter(|point| Some(point.member) != own) {
                    let dot = self.party.entry(point.member).or_default();
                    if dot.known_zone.is_none_or(|zone| zone == point.zone)
                        && point.x.is_finite()
                        && point.z.is_finite()
                    {
                        dot.position = Some((point.zone, [point.x, point.z]));
                    }
                }
            }
            ServerMessage::PartyRemoved { member, .. } => {
                if Some(*member) == own {
                    self.party.clear();
                    self.party_id = None;
                } else {
                    self.party.remove(member);
                }
            }
            ServerMessage::PartyDisbanded { .. } => {
                self.party.clear();
                self.party_id = None;
            }
            _ => {}
        }
    }

    pub fn set_bounds(&mut self, min: [f32; 2], max: [f32; 2]) {
        let valid = min
            .into_iter()
            .zip(max)
            .all(|(a, b)| (b - a).is_finite() && b > a);
        self.bounds = valid.then_some([min, max]);
    }

    fn input(
        &mut self,
        tree: &UiTree,
        lookup: &Lookup<'_>,
        settings: &HudSettings,
        frame: &UiFrame,
        now: f64,
    ) {
        let increase = lookup.find(tree, "Btn_ZoomIn");
        let decrease = lookup.find(tree, "Btn_ZoomOut");
        let slider = lookup.find(tree, "scroll_alpha");
        for event in &frame.events {
            match *event {
                UiEvent::Down { node }
                    if self.full_view.is_none() && (Some(node) == increase || Some(node) == decrease) =>
                {
                    self.step(settings, Some(node) == increase);
                    self.held = Some((node, now + f64::from(settings.minimap_repeat)));
                }
                UiEvent::Repeat { node }
                    if self.full_view.is_none()
                        && self
                            .held
                            .is_some_and(|(held, next)| node == held && now + 0.000001 >= next) =>
                {
                    self.step(settings, Some(node) == increase);
                    self.held = Some((node, now + f64::from(settings.minimap_repeat)));
                }
                UiEvent::ValueChanged { node, value } if Some(node) == slider => self.alpha = value,
                _ => {}
            }
        }
        if self.full_view.is_some() || !frame.input.left.held {
            self.held = None;
        }
    }

    fn step(&mut self, settings: &HudSettings, increase: bool) {
        let delta = settings.minimap_zoom_step;
        self.zoom = (self.zoom + if increase { delta } else { -delta })
            .clamp(settings.minimap_zoom_min, settings.minimap_zoom_max);
    }
}

pub(super) fn zone_row(zones: Option<&Table>, zone: u16) -> Option<RowRef<'_>> {
    zones?.get(u32::from(zone))
}

fn asset(row: RowRef<'_>) -> Option<&str> {
    match row.get("minimap")? {
        Column::Asset(id) => Some(id),
        _ => None,
    }
}

fn zone_text<'a>(row: RowRef<'a>, column: &str) -> Option<&'a str> {
    match row.get(column) {
        Some(Column::Text(id)) => Some(id),
        _ => None,
    }
}

pub(super) fn zone_label(row: RowRef<'_>) -> Option<&str> {
    zone_text(row, "label").or_else(|| zone_text(row, "name"))
}

pub(super) fn minimap_label(row: RowRef<'_>) -> Option<&str> {
    zone_text(row, "minimap_label").or_else(|| zone_label(row))
}

impl Hud {
    pub(crate) fn set_minimap_full_view(&mut self, image: Option<NodeId>) {
        self.minimap.full_view = image;
    }

    pub(crate) fn map_alpha(&self) -> i32 {
        self.minimap.alpha
    }

    pub(crate) fn minimap_opacity(&self) -> u8 {
        ((self.minimap.alpha + 3) * 255 / 10).clamp(0, 255) as u8
    }

    pub(crate) fn minimap_whole(&self) -> bool {
        self.minimap.full_view.is_some()
    }

    pub(crate) fn has_map(&self, zones: Option<&Table>) -> bool {
        zone_row(zones, self.zone).and_then(asset).is_some()
    }

    pub(crate) fn minimap_alpha(&mut self, ui: &mut WindowManager, text: Text<'_>, setting: Option<i32>) {
        if !self.windows.visible(ui, WindowRole::Minimap) {
            return;
        }
        let Some(tree) = self.windows.tree_mut(ui, WindowRole::Minimap) else {
            return;
        };
        let lookup = Lookup::new(text.profile, WindowRole::Minimap, tree, None);
        let max = i32::from(HudSettings::minimap_alpha_steps(text.profile));
        if let Some(value) = setting
            && self.minimap.last_setting.replace(value) != Some(value)
        {
            self.minimap.alpha = value.clamp(0, max);
        }
        let slider = lookup
            .find(tree, "scroll_alpha")
            .and_then(|id| super::windows::range_slider(tree, id));
        if let Some(node) = slider.and_then(|id| tree.node_mut(id))
            && let ControlState::Slider(slider) = &mut node.control
        {
            slider.set(0, max, self.minimap.alpha);
        }
    }

    pub(super) fn minimap_input(&mut self, ui: &WindowManager, text: Text<'_>, frame: &UiFrame, now: f64) {
        let role = WindowRole::Minimap;
        // UIS-020 (Q-2594): the minimap is hovered while it is the window under the cursor by the mouse walk's test.
        let point = frame.input.cursor.filter(|&point| {
            !frame.input.left.held
                && ui
                    .window_at(point, |_| true)
                    .is_some_and(|id| Some(id) == self.windows.id(role))
        });
        if self.minimap.hover.map(|(point, _)| point) != point {
            self.minimap.hover = point.map(|point| (point, now));
        }
        if self.windows.visible(ui, role)
            && let Some(tree) = self.windows.tree(ui, role)
        {
            self.minimap.input(
                tree,
                &Lookup::new(text.profile, role, tree, None),
                &self.settings,
                frame,
                now,
            );
        } else {
            self.minimap.held = None;
        }
    }

    pub(super) fn minimap_location(
        &self,
        ui: &mut WindowManager,
        text: Text<'_>,
        label: Option<&str>,
        position: [f32; 3],
    ) {
        let role = WindowRole::Minimap;
        if !self.windows.visible(ui, role) {
            return;
        }
        let Some(tree) = self.windows.tree_mut(ui, role) else {
            return;
        };
        let lookup = Lookup::new(text.profile, role, tree, None);
        let [x, z] = self.coordinates(position);
        set_text(
            tree,
            lookup.find(tree, "Text_Position"),
            text.hud(HudString::Coordinates, &[("x", x), ("z", z)]),
        );
        set_text(
            tree,
            lookup.find(tree, "str_zoneid"),
            label.map_or_else(String::new, |id| text.format(id, &[])),
        );
    }

    pub(super) fn draw_minimap(
        &self,
        tree: &UiTree,
        controls: &mut Controls,
        list: &mut UiDrawList,
        scene: MapDraw<'_>,
        ui: &UiRuntime,
        now: f64,
    ) -> Result<(), cs_ui::text::TextError> {
        let MapDraw {
            text,
            zones,
            npcs,
            position,
            heading,
            ..
        } = scene;
        let lookup = Lookup::new(text.profile, WindowRole::Minimap, tree, None);
        let Some(root) = tree.root() else { return Ok(()) };
        let [picture, background] = ["Img_MiniMap", "Img_MiniMapBackground"]
            .map(|name| lookup.find(tree, name).filter(|id| tree.is_visible(*id)));
        let tip = crate::m10::resolve_control_for_nation(
            text.profile,
            tree,
            "minimap",
            "grp_note_tip",
            scene.nation,
        );
        let skip: Vec<_> = [picture, background, tip, self.minimap.full_view]
            .into_iter()
            .flatten()
            .collect();
        controls.draw_control_tree(tree, root, &skip, list)?;
        let [x, _, z] = position;
        if let (Some(row), Some(bounds)) = (zone_row(zones, self.zone), self.minimap.bounds)
            && let Some(asset) = asset(row)
            && let Some(view) = self.minimap_view(tree, text.profile, [x, z])
            && heading.is_finite()
        {
            let alpha = self.minimap_opacity();
            let tint = u32::from_be_bytes([alpha, 255, 255, 255]);
            // WKC-021 (Q-1928): the whole-zone view's image draws its own texture and uv as any layout
            // image; the zone's picture fills it only when it has no texture.
            let whole = self
                .minimap
                .full_view
                .filter(|&id| tree.is_visible(id))
                .and_then(|id| tree.image_quad(id, tint));
            list.quads.push(
                whole.unwrap_or_else(|| {
                    paint::picture(asset, view.rect, view.uv, alpha, tree.scale().filter())
                }),
            );
            if let Some(quad) = background.and_then(|id| tree.image_quad(id, tint)) {
                list.quads.push(quad);
            }
            scene
                .war_minimap
                .draw(controls, list, tree.scale().factor() as f32)?;
            let other_nations = !matches!(row.get("minimap_other_nations"), Some(Column::Bool(false)));
            let dots = self.minimap_dots(scene, view, other_nations);
            let scale = tree.scale().factor() as f32;
            let dot = |list: &mut UiDrawList, point, style: rules::Appearance| {
                let (size, border, border_colour) = if self.minimap_whole() {
                    (None, None, None)
                } else {
                    (style.dot, style.border, style.border_colour)
                };
                paint::dot(
                    list,
                    point,
                    size.map_or(self.settings.minimap_dot, f32::from) * scale,
                    border.map_or(self.settings.minimap_dot_border, f32::from) * scale,
                    style.colour,
                    border_colour.unwrap_or(0xff000000),
                );
            };
            for item in dots.iter().filter(|dot| !dot.style.on_top) {
                dot(list, item.point, item.style);
            }
            let [_, top, _, bottom] = view.rect;
            let [[x0, z0], [x1, z1]] = bounds;
            paint::arrow(
                list,
                view.point([x.clamp(x0, x1), z.clamp(z0, z1)]),
                (bottom - top) / self.settings.minimap_arrow_divisor,
                heading,
                self.settings.minimap_arrow_colour,
                hud::minimap_arrow(text.profile),
            );
            if let Some(own) = scene.entities.and_then(|store| store.own_entity())
                && scene.event_player == Some(own.id)
            {
                let colours = ColourRuleUse::Minimap.colours(text.profile);
                let style = rules::appearance(
                    &colours,
                    Relation::SelfPlayer,
                    EntityKind::Player,
                    own.nation,
                    |mark| mark == "event",
                );
                if !style.hidden {
                    dot(list, view.point([x, z]), style);
                }
            }
            for item in dots.iter().filter(|dot| dot.style.on_top) {
                dot(list, item.point, item.style);
            }
            list.quads.extend(
                scene
                    .minimap_notes
                    .iter()
                    .filter_map(|note| note.quad(view.point(note.pos), view.rect, tree.scale().filter())),
            );
            for name in ["Btn_ZoomIn", "Btn_ZoomOut", "btn_globalmap", "scroll_alpha"] {
                if let Some(id) = lookup.find(tree, name).filter(|id| tree.is_visible(*id)) {
                    controls.draw_control_tree(tree, id, &[], list)?;
                }
            }
            if ui.messages.focused().is_none()
                && let Some((cursor, since)) = self.minimap.hover
                && now - since >= controls.pointer_tooltip_delay()
                && view.contains([cursor.x as f32, cursor.y as f32])
                && let Some(entity) = hovered_dot(&dots, cursor, self.settings.minimap_dot * scale)
            {
                let name = text.entity_name(entity, npcs);
                controls.draw_pointer_tooltip(&ui.windows, list, cursor, &name, None)?;
            }
        }
        if !self.minimap_whole()
            && let Some(tip) = tip.filter(|&id| tree.is_visible(id))
        {
            controls.draw_control_tree(tree, tip, &[], list)?;
        }
        Ok(())
    }

    pub(crate) fn minimap_note(
        &self,
        tree: &UiTree,
        profile: &cs_profile::Profile,
        [x, _, z]: [f32; 3],
        marker: &crate::m10::map::Marker,
    ) -> Option<([f32; 2], cs_ui::draw::UiQuad)> {
        if self.minimap_whole() {
            return None;
        }
        let view = self.minimap_view(tree, profile, [x, z])?;
        let point = view.point(marker.pos);
        Some((point, marker.quad(point, view.rect, tree.scale().filter())?))
    }

    pub(crate) fn minimap_war_geometry(
        &self,
        tree: &UiTree,
        profile: &cs_profile::Profile,
        position: [f32; 2],
    ) -> Option<crate::m12::war_status::MapGeometry<impl Fn([f32; 2]) -> [f32; 2] + use<>>> {
        let view = self.minimap_view(tree, profile, position)?;
        Some((view.rect, self.minimap.full_view.is_some(), move |point| {
            view.point(point)
        }))
    }

    fn minimap_view(&self, tree: &UiTree, profile: &cs_profile::Profile, position: [f32; 2]) -> Option<View> {
        let rect = |id| {
            tree.node(id)
                .filter(|_| tree.is_visible(id))
                .map(|node| node.rect.map(|v| v as f32))
        };
        let bounds = self.minimap.bounds?;
        if let Some(area) = self.minimap.full_view.and_then(rect) {
            return View::whole(bounds, area);
        }
        let picture = Lookup::new(profile, WindowRole::Minimap, tree, None).find(tree, "Img_MiniMap")?;
        View::new(bounds, rect(picture)?, position, self.minimap.zoom)
    }

    fn minimap_dots<'a>(&self, scene: MapDraw<'a>, view: View, other_nations: bool) -> Vec<Dot<'a>> {
        let MapDraw {
            entities,
            npcs,
            party,
            hostility,
            text,
            gm,
            ..
        } = scene;
        let Some(store) = entities else { return Vec::new() };
        let Some(own) = store.own_entity() else {
            return Vec::new();
        };
        let gm = gm || own.state & state_bits::GM != 0;
        let profile = text.profile;
        let colours = ColourRuleUse::Minimap.colours(profile);
        let neutral_nations = hud::neutral_nations(profile);
        let neutral_types = hud::neutral_types(profile);
        let hide_hidden = hud::minimap_hide_hidden_zones(profile).contains(&self.zone);
        store
            .remote()
            .filter_map(|entity| {
                let kind = match (entity.companion.is_some(), entity.kind) {
                    (_, Kind::Item) => return None,
                    (true, _) | (_, Kind::Npc) => EntityKind::Npc,
                    (_, Kind::Player) => EntityKind::Player,
                    (_, Kind::Monster) => EntityKind::Monster,
                };
                if entity.state & state_bits::GM != 0 || entity.life == Life::Removing {
                    return None;
                }
                // Q-1749: the assigned type, else the template's.
                let npc_type = super::effective_npc_type(
                    entity.npc_type,
                    npcs.and_then(|table| table.get(entity.template)),
                );
                let relation = rules::relation(
                    rules::Subject {
                        local: false,
                        kind,
                        nation: entity.nation,
                        npc_type: npc_type.unwrap_or_default(),
                    },
                    own.nation,
                    self.zone,
                    RelationUse::Name,
                    &neutral_nations,
                    if npc_type.is_some() { &neutral_types } else { &[] },
                )?;
                if enemy_hidden(relation, entity.state, gm, other_nations, hide_hidden) {
                    return None;
                }
                let style = rules::appearance(&colours, relation, kind, own.nation, |mark| {
                    (mark == "party"
                        && (party.contains(&entity.id)
                            || self
                                .minimap
                                .party
                                .values()
                                .any(|member| member.entity == Some(entity.id))))
                        || (mark == "hostile"
                            && hostility.is_some_and(|rules| rules.hostile(store, entity, party)))
                        || (mark == "event" && scene.event_player == Some(entity.id))
                        || matches_mark(mark, own, entity)
                });
                let [x, _, z] = entity.motion.displayed.position.to_array();
                let point = view.point([x, z]);
                (!style.hidden && view.contains(point)).then_some(Dot {
                    point,
                    style,
                    entity: matches!(entity.kind, Kind::Npc | Kind::Monster).then_some(entity),
                })
            })
            .chain(self.minimap.party.values().filter_map(|member| {
                let (zone, position) = member.position?;
                if zone != self.zone
                    || member
                        .entity
                        .and_then(|id| store.get(id))
                        .is_some_and(|entity| entity.life != Life::Removing)
                {
                    return None;
                }
                let relation = rules::relation(
                    rules::Subject {
                        local: false,
                        kind: EntityKind::Player,
                        nation: member.nation.unwrap_or(own.nation),
                        npc_type: 0,
                    },
                    own.nation,
                    self.zone,
                    RelationUse::Name,
                    &neutral_nations,
                    &[],
                )?;
                if enemy_hidden(relation, 0, gm, other_nations, hide_hidden) {
                    return None;
                }
                let style = rules::appearance(&colours, relation, EntityKind::Player, own.nation, |mark| {
                    mark == "party"
                });
                let point = view.point(position);
                (!style.hidden && view.contains(point)).then_some(Dot {
                    point,
                    style,
                    entity: None,
                })
            }))
            .collect()
    }
}

struct Dot<'a> {
    point: [f32; 2],
    style: rules::Appearance,
    entity: Option<&'a Entity>,
}

fn hovered_dot<'a>(dots: &[Dot<'a>], cursor: CursorPosition, size: f32) -> Option<&'a Entity> {
    dots.iter()
        .filter(|dot| {
            let [x, y] = dot.point;
            (cursor.x as f32 - x).abs() <= size * 0.5 && (cursor.y as f32 - y).abs() <= size * 0.5
        })
        .max_by_key(|dot| dot.style.on_top)
        .and_then(|dot| dot.entity)
}

/// HUD-156 for enemy players (Q-379): sitting enemies are hidden from every viewer. A GM viewer is exempt only from
/// the zone's `minimap_other_nations = false` and from `hud.minimap.hide_hidden_zones`.
fn enemy_hidden(relation: Relation, state: u32, gm: bool, other_nations: bool, hide_hidden: bool) -> bool {
    relation == Relation::PlayerEnemy
        && (state & state_bits::SITTING != 0
            || !gm && (!other_nations || hide_hidden && state & state_bits::HIDDEN != 0))
}

fn matches_mark(mark: &str, own: &Entity, entity: &Entity) -> bool {
    match mark {
        "own_clan" => {
            let clan = |entity: &Entity| entity.social.as_ref()?.clan.as_ref().map(|clan| clan.id);
            clan(entity).is_some_and(|id| clan(own) == Some(id))
        }
        "in_party" => entity.state & state_bits::IN_PARTY != 0,
        "party_leader" => entity.state & state_bits::PARTY_LEADER != 0,
        "recruiting" => entity.state & state_bits::RECRUIT_MASK != 0,
        _ => mark
            .strip_prefix("clan_duty:")
            .and_then(|value| value.parse::<u8>().ok())
            .zip(entity.social.as_ref().and_then(|tag| tag.clan.as_ref()))
            .is_some_and(|(duty, clan)| duty == clan.duty),
    }
}

#[derive(Clone, Copy)]
pub(crate) struct MapDraw<'a> {
    pub text: Text<'a>,
    pub zones: Option<&'a Table>,
    pub entities: Option<&'a EntityStore>,
    pub hostility: Option<crate::world::hostility::Hostility<'a>>,
    pub npcs: Option<&'a Table>,
    pub party: &'a [u32],
    pub position: [f32; 3],
    pub heading: f32,
    pub nation: u32,
    pub gm: bool,
    pub nqp: crate::m10::overlay::Overlay,
    pub symbol_preview: Option<&'a crate::front::clan_runtime::symbols::preview::PreviewOverlay>,
    pub party_overlay: &'a [(NodeId, cs_ui::draw::UiQuad)],
    /// UIS-065 overlays: controls drawn again, in order, after their window's `party_overlay` quads (a count over its
    /// icon), each keyed by the root of its window.
    pub overlay_controls: &'a [(NodeId, NodeId)],
    /// Character models area controls show, each drawn at its area's place in its window (LAY-002, Q-1646).
    pub area_models: &'a [crate::items::preview::AreaModel],
    pub event_player: Option<u32>,
    pub war_minimap: &'a crate::m12::war_status::MapOverlay,
    pub world_map: Option<&'a crate::m10::overlay::MapOverlay>,
    pub minimap_notes: &'a [crate::m10::map::Marker],
    pub helper: Option<&'a crate::front::screens::helper::HelpPaint>,
}

#[derive(Debug, Clone, Copy)]
struct View {
    rect: [f32; 4],
    uv: [f32; 4],
    origin: [f32; 2],
    span: [f32; 2],
}

impl View {
    fn new([[x0, z0], [x1, z1]]: [[f32; 2]; 2], rect: [f32; 4], [x, z]: [f32; 2], zoom: f32) -> Option<Self> {
        let [l, t, r, b] = rect;
        let width = x1 - x0;
        let height = z1 - z0;
        let side = (width / zoom).min(width).min(height);
        if !(l < r && t < b && side > 0.0 && x.is_finite() && z.is_finite()) {
            return None;
        }
        let left = (x - side / 2.0).clamp(x0, (x1 - side).max(x0));
        let top = (z - side / 2.0).clamp(z0, (z1 - side).max(z0));
        let u = (left - x0) / width;
        let v = (top - z0) / height;
        Some(Self {
            rect,
            uv: [u, v, (u + side / width).min(1.0), (v + side / height).min(1.0)],
            origin: [left, top],
            span: [side; 2],
        })
    }

    fn whole([origin @ [x, z], [right, bottom]]: [[f32; 2]; 2], rect: [f32; 4]) -> Option<Self> {
        let span = [right - x, bottom - z];
        let [l, t, r, b] = rect;
        (l < r && t < b && span.iter().all(|&v| v.is_finite() && v > 0.0)).then_some(Self {
            rect,
            uv: [0.0, 0.0, 1.0, 1.0],
            origin,
            span,
        })
    }

    fn point(self, [x, z]: [f32; 2]) -> [f32; 2] {
        let [l, t, r, b] = self.rect;
        let [left, top] = self.origin;
        [
            l + (x - left) / self.span[0] * (r - l),
            t + (z - top) / self.span[1] * (b - t),
        ]
    }

    fn contains(self, [x, y]: [f32; 2]) -> bool {
        let [l, t, r, b] = self.rect;
        (l..r).contains(&x.trunc()) && (t..b).contains(&y.trunc())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hud_157_minimap_label_falls_back_to_label_then_name() {
        use cs_formats::table::{NoResolver, Schema, compile_with_schema};

        let schema = Schema::from_toml(
            r#"
column = [
    { name = "id", type = "u32", key = true },
    { name = "name", type = "text" },
    { name = "label", type = "text", nullable = true },
    { name = "minimap_label", type = "text", nullable = true },
]
"#,
        )
        .unwrap();
        let source = b"
[[row]]
id = 1
name = 'fixture.zone.name'
label = 'fixture.zone.label'
minimap_label = 'fixture.zone.minimap'
[[row]]
id = 2
name = 'fixture.zone.name'
label = 'fixture.zone.label'
[[row]]
id = 3
name = 'fixture.zone.name'
";
        let compiled =
            compile_with_schema(&schema, "zones.toml", source, &NoResolver, &Default::default()).unwrap();
        let zones = Table::from_bytes_expecting(&compiled.bytes, &schema).unwrap();
        for (id, expected) in [
            (1u32, "fixture.zone.minimap"),
            (2, "fixture.zone.label"),
            (3, "fixture.zone.name"),
        ] {
            assert_eq!(zones.get(id).and_then(minimap_label), Some(expected));
        }
    }

    #[test]
    fn t_hud_15_gm_viewer_is_exempt_only_from_other_nations_and_hidden_zones() {
        let (sit, hid) = (state_bits::SITTING, state_bits::HIDDEN);
        for gm in [false, true] {
            assert!(
                enemy_hidden(Relation::PlayerEnemy, sit, gm, true, false),
                "sitting, gm {gm}"
            );
            assert_eq!(enemy_hidden(Relation::PlayerEnemy, 0, gm, false, false), !gm);
            assert_eq!(enemy_hidden(Relation::PlayerEnemy, hid, gm, true, true), !gm);
            assert!(!enemy_hidden(Relation::PlayerEnemy, hid, gm, true, false));
            assert!(!enemy_hidden(Relation::PlayerEnemy, 0, gm, true, true));
            assert!(!enemy_hidden(Relation::PlayerAlly, sit, gm, false, true));
        }
    }

    #[test]
    fn t_hud_15_view_clamps_to_all_four_edges_at_three_zooms() {
        let bounds = [[-40.0, -20.0], [80.0, 100.0]];
        let rect = [20.0, 30.0, 140.0, 150.0];
        for zoom in [1.0, 2.0, 6.0] {
            let side = 1.0 / zoom;
            let edge = 1.0 - side;
            for (world, uv, pixel) in [
                ([-40.0, -20.0], [0.0, 0.0, side, side], [20.0, 30.0]),
                ([80.0, -20.0], [edge, 0.0, 1.0, side], [140.0, 30.0]),
                ([-40.0, 100.0], [0.0, edge, side, 1.0], [20.0, 150.0]),
                ([80.0, 100.0], [edge, edge, 1.0, 1.0], [140.0, 150.0]),
            ] {
                let view = View::new(bounds, rect, world, zoom).unwrap();
                for (actual, expected) in view.uv.into_iter().zip(uv) {
                    assert!((actual - expected).abs() < 0.00001, "{actual}, {expected}");
                }
                assert_eq!(view.point(world), pixel);
                assert!(view.contains([139.99, 149.99]));
                assert!(!view.contains([140.0, 149.99]));
                assert!(!view.contains([139.99, 150.0]));
            }
        }
        let d = std::f32::consts::FRAC_1_SQRT_2;
        let vectors = [
            [0.0, 1.0],
            [d, d],
            [1.0, 0.0],
            [d, -d],
            [0.0, -1.0],
            [-d, -d],
            [-1.0, 0.0],
            [-d, d],
        ];
        for (step, [dx, dy]) in vectors.into_iter().enumerate() {
            let heading = step as f32 * std::f32::consts::FRAC_PI_4;
            let expected = [
                [dx, dy],
                [-dx / 2.0, -dy / 2.0],
                [dy - dx, -dx - dy],
                [-dy - dx, dx - dy],
            ];
            for (actual, expected) in paint::arrow_vertices([0.0; 2], 1.0, heading)
                .into_iter()
                .zip(expected)
            {
                assert!((actual[0] - expected[0]).abs() < 0.00001);
                assert!((actual[1] - expected[1]).abs() < 0.00001);
            }
        }
    }
}
