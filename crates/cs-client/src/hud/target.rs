//! Target bar, HP requests and target combat lines (HUD-050 to HUD-058).

use cs_engine::assets::{Assets, Result as AssetResult};
use cs_formats::{layout::NodeKind, strings::format::Value, table::Table, zone::Object as ZoneObject};
use cs_profile::engine::hud::{
    self, ColourRuleUse, DamageLines, HudSettings, HudString, Relation, RelationUse, TextEffect,
    TextStyleRole, WindowRole,
};
use cs_render::{
    GpuDevice,
    hud::marker::{Marker, Placement, PreparedMarker},
    world::objects::ZoneObjects,
};
use cs_ui::{NodeId, controls::ControlState, windows::WindowManager};
use cs_world::{
    entities::{EntityId, EntityStore, Life},
    movement::{MovementWorld, Vec3},
    zone::PlacedObject,
};

use super::{
    Hud, Line, Lookup, Text,
    bars::{self, Update},
    hp_bar, rules, set_text,
};
use crate::{
    front::FrontRuntime,
    session::messages::{ClientMessage, EntityKind, ServerMessage},
    world::pick::{EventObject, Rules, Selection, event_object, kept_while_dying},
};

#[derive(Debug, Default)]
pub(super) struct TargetBar {
    selected: Option<(EntityId, u64)>,
    last_poll: Option<f64>,
    first_reply: bool,
    hp: i32,
    root: Option<NodeId>,
    /// The selection is a dying NPC kept by `hud.target.clear_dead = corpse` (HUD-052).
    dying: bool,
    /// The targeted zone object's ID, if any.
    object: Option<u32>,
    /// HUD-052A (Q-2433): the progress control taking the hp while frames are set (`None`: `pro_target`).
    bar: Option<String>,
    /// HUD-052A (Q-2433, Q-2518): the shown frame's mark area and the rank mark or nation texture drawn at its top left.
    mark: Option<(NodeId, String)>,
}

/// HUD-052A: what the frame's mark area shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Emblem {
    /// Nothing: not a player.
    None,
    /// Q-2433: a ranked player's rank mark.
    Rank(u16),
    /// Q-2518: the nation of a player without a rank mark, or of a king whatever their mark.
    Nation(u8),
}

/// HUD-052A (Q-2433): the frame for what the bar shows, its kind, and what its mark area shows.
fn frame_choice(
    setting: &hud::TargetFrame,
    entity: Option<&cs_world::entities::Entity>,
    rules: &Rules<'_>,
    profile: &cs_profile::Profile,
) -> (u8, hud::TargetKind, Emblem) {
    use cs_formats::table::Value as Column;
    let Some(entity) = entity else {
        return (setting.object, hud::TargetKind::Object, Emblem::None);
    };
    match Rules::kind(entity) {
        EntityKind::Player => {
            let mark = entity.social.as_ref().map_or(0, |tag| tag.mark);
            // The ruler's title (WAR-073) stands for kingship.
            let ruler = profile.int("ruler.title").unwrap_or(1);
            let king = entity
                .standing
                .is_some_and(|standing| standing.title != 0 && i64::from(standing.title) == ruler);
            // Q-2518: a king, whatever their mark, and a player without one show their nation.
            let emblem = if king || mark == 0 {
                Emblem::Nation(entity.nation)
            } else {
                Emblem::Rank(mark)
            };
            (
                setting.player(Some(rules.zone), king, mark),
                hud::TargetKind::Player,
                emblem,
            )
        }
        kind => {
            let kind = if kind == EntityKind::Monster {
                hud::TargetKind::Monster
            } else {
                hud::TargetKind::Npc
            };
            let row = rules
                .content
                .tables
                .get(TARGET_FRAMES)
                .and_then(|table| table.get(entity.template))
                .and_then(|row| match row.get("frame") {
                    Some(Column::UInt(frame)) => u8::try_from(frame).ok(),
                    _ => None,
                })
                .filter(|&frame| usize::from(frame) < setting.frames.len());
            let fallback = if kind == hud::TargetKind::Monster {
                setting.monster
            } else {
                setting.npc
            };
            (row.unwrap_or(fallback), kind, Emblem::None)
        }
    }
}

/// HUD-052A (Q-2433): the client table of frames by template.
pub(crate) const TARGET_FRAMES: &str = "target_frames";

impl Hud {
    pub(crate) fn target_frame(
        &mut self,
        ui: &mut WindowManager,
        text: Text<'_>,
        view: TargetView<'_>,
        now: f64,
        poll: bool,
    ) -> Vec<ClientMessage> {
        let mut requests = Vec::new();
        let entity = view.selected.and_then(|id| view.store.get(id));
        let key = entity.map(|entity| (entity.id, entity.generation));
        let changed = self.target.selected != key;
        let object = view.object.map(|object| object.id);
        // UIS-023 (Q-1739): a target other than the last frame's, including one target replacing another, is a new
        // reason to show the bar while the HUD is hidden. The same target selected again is not.
        let new_target = changed || self.target.object != object;
        self.target.object = object;
        let alive = entity.filter(|entity| entity.life == Life::Alive && !view.rules.hidden(entity));
        // HUD-052: with `hud.target.clear_dead = corpse` a dying NPC selection stays shown, its bar
        // at 0 %, until it becomes a corpse (Q-1606).
        let dying =
            entity.filter(|entity| kept_while_dying(text.profile, entity) && !view.rules.hidden(entity));
        let emptied = dying.is_some() && !self.target.dying;
        self.target.dying = dying.is_some();
        if emptied {
            self.target.hp = 0;
        }
        if changed {
            self.target.selected = key;
            self.target.first_reply = true;
            self.target.hp = 0;
            if let Some(entity) = alive {
                requests.push(ClientMessage::TargetHpRequest { target: entity.id });
            }
        }
        if let Some(entity) = alive
            && self.settings.target_hp_poll > 0.0
        {
            let last_poll = self.target.last_poll.get_or_insert(now);
            if poll && now - *last_poll + 0.000_001 >= f64::from(self.settings.target_hp_poll) {
                *last_poll = now;
                requests.push(ClientMessage::TargetHpRequest { target: entity.id });
            }
        }
        let player_level = view.store.own_entity().map_or(0, |player| player.level);
        // HUD-052 (Q-1784): a selection linked to a zone object (ENT-120) shows no bar; the selection itself stands.
        let display = alive
            .or(dying)
            .filter(|entity| entity.zone_object.is_none())
            .and_then(|entity| {
                let relation = view.rules.relation(entity, RelationUse::Target)?;
                let kind = Rules::kind(entity);
                let appearance = rules::appearance(
                    &ColourRuleUse::Target.colours(text.profile),
                    relation,
                    kind,
                    view.rules.nation,
                    |mark| {
                        rules::gm_mark(entity.state, mark)
                            || mark == "party" && view.party.contains(&entity.id)
                    },
                );
                let colour = rules::level_colour(
                    relation,
                    &hud::target_level_colour_for(text.profile),
                    &hud::target_level_colours(text.profile),
                    player_level,
                    entity.level,
                )
                .unwrap_or(appearance.colour);
                Some(Label {
                    name: view.rules.content.entity_name(text.language, entity).into_owned(),
                    level: Some(entity.level),
                    colour,
                })
            })
            .or_else(|| object_label(text, view.object?, view.rules.nation));
        // HUD-052A (Q-2433): the frame, chosen for the entity shown or else the object.
        let frames = hud::target_frame(text.profile);
        let shown = alive
            .or(dying)
            .filter(|entity| entity.zone_object.is_none())
            .filter(|entity| view.rules.relation(entity, RelationUse::Target).is_some());
        let choice = frames
            .as_ref()
            .filter(|_| display.is_some())
            .map(|setting| frame_choice(setting, shown, &view.rules, text.profile));
        if choice.is_none() {
            self.target.mark = None;
        }
        if crate::world::client_trace::on() {
            crate::world::client_trace::changed(
                "bar",
                format!(
                    "{} for selected {:?} object {:?}: life {:?} hidden {:?} zone object {:?} relation {:?}; HUD \
                     hidden {}",
                    if display.is_some() { "shown" } else { "not shown" },
                    view.selected,
                    object,
                    entity.map(|entity| entity.life),
                    entity.map(|entity| view.rules.hidden(entity)),
                    entity.and_then(|entity| entity.zone_object),
                    entity.and_then(|entity| view.rules.relation(entity, RelationUse::Target)),
                    view.hidden
                ),
            );
        }
        let role = WindowRole::TargetBar;
        let root = self.windows.tree(ui, role).and_then(|tree| tree.root());
        let replaced = self.target.root != root;
        self.target.root = root;
        if display.is_none() {
            self.windows.show(ui, role, false);
        } else if let Some(id) = self
            .windows
            .id(role)
            .filter(|_| self.windows.has_layout(ui, role))
        {
            if !view.hidden {
                ui.show_managed(id);
            } else if new_target {
                ui.show(id, true);
            }
        }
        if let Some(tree) = self.windows.tree_mut(ui, role) {
            let lookup = Lookup::new(text.profile, role, tree, None);
            for name in ["Progress_HP_slow", "Progress_HP_drop", "Progress_HP_lasting"] {
                if let Some(id) = lookup.find(tree, name) {
                    tree.set_hidden(id, true);
                }
            }
            if let Some(display) = display {
                let name = lookup.find(tree, "text_target");
                set_text(tree, name, display.name);
                if let Some(node) = name.and_then(|id| tree.node_mut(id))
                    && let (NodeKind::Text(spec), ControlState::Text(control)) =
                        (&mut node.kind, &mut node.control)
                {
                    let style = TextStyleRole::TargetName.style(text.profile);
                    spec.font.role = style.role;
                    spec.font.bold = style.bold;
                    spec.font.italic = false;
                    if style.size > 0.0 {
                        spec.font.size = style.size;
                    }
                    spec.colour = display.colour;
                    spec.shadow = style.effect == TextEffect::Drop;
                    control.effect_offsets = Some(style.effect.offsets());
                }
                let level = lookup.find(tree, "text_level");
                set_text(
                    tree,
                    level,
                    display.level.map_or_else(String::new, |level| level.to_string()),
                );
                let mut bar_changed = false;
                if let (Some(setting), Some((frame, kind, emblem))) = (&frames, choice) {
                    let bar = apply_frame(tree, &lookup, text.profile, setting, frame, kind, emblem);
                    bar_changed = self.target.bar.as_deref() != Some(bar.0.as_str());
                    self.target.bar = Some(bar.0);
                    self.target.mark = bar.1;
                }
                if changed || replaced || emptied || bar_changed || view.object.is_some() {
                    let bar = self.target.bar.as_deref().unwrap_or("pro_target");
                    bars::update(
                        tree,
                        lookup.find(tree, bar),
                        100,
                        if view.object.is_some() {
                            100
                        } else {
                            self.target.hp
                        },
                        Update::Immediate,
                    );
                }
            }
        }
        self.windows
            .place_notice_and_target(ui, hp_bar::scaled(ui, self.settings.top_notice_gap));
        requests
    }

    pub(super) fn target_message(
        &mut self,
        ui: &mut WindowManager,
        text: Text<'_>,
        message: &ServerMessage,
        store: &EntityStore,
        npcs: Option<&Table>,
    ) {
        // HUD-057 (Q-2455): the hp line comes for every living entity the client knows but the player's own (HUD-022
        // prints that), selected or not: each hit of an area skill prints one, and a burn goes on printing after the
        // selection moves. Only the bar below is the selection's (HUD-056).
        if let ServerMessage::TargetHp { id: from, change, .. } = *message
            && store.own() != Some(from)
            && let Some(entity) = store.get(from).filter(|entity| entity.life == Life::Alive)
            && let Some((string, line)) =
                hp_line(text, &self.settings, &text.entity_name(entity, npcs), change)
        {
            self.trace_damage_line(string, from);
            self.information_from(ui, string.id(), line);
        }
        let Some((id, generation)) = self.target.selected else {
            return;
        };
        if store
            .get(id)
            .is_none_or(|entity| entity.generation != generation || entity.life != Life::Alive)
        {
            return;
        }
        let (value, update) = match *message {
            ServerMessage::TargetHp {
                id: from, hp, hp_max, ..
            } if from == id => {
                if hp_max == 0 {
                    return;
                }
                let update = if std::mem::take(&mut self.target.first_reply) {
                    Update::Immediate
                } else {
                    self.target_smoothing()
                };
                (bars::ratio(hp.into(), hp_max.into(), 100), update)
            }
            ServerMessage::EntityState { id: from, hp_pct, .. }
            | ServerMessage::AttackResult {
                target: from,
                target_hp_pct: hp_pct,
                ..
            } if from == id && self.settings.target_hp_from_events => {
                (i32::from(hp_pct), self.target_smoothing())
            }
            _ => return,
        };
        self.set_target_hp(ui, text.profile, value, update);
    }

    pub(crate) fn skill_target_hp(
        &mut self,
        ui: &mut WindowManager,
        profile: &cs_profile::Profile,
        target: EntityId,
        percent: u8,
    ) {
        if self
            .target
            .selected
            .is_some_and(|(selected, _)| selected == target)
        {
            let update = if std::mem::take(&mut self.target.first_reply) {
                Update::Immediate
            } else {
                self.target_smoothing()
            };
            self.set_target_hp(ui, profile, i32::from(percent), update);
        }
    }

    fn set_target_hp(
        &mut self,
        ui: &mut WindowManager,
        profile: &cs_profile::Profile,
        value: i32,
        update: Update,
    ) {
        self.target.hp = value;
        if let Some(tree) = self.windows.tree_mut(ui, WindowRole::TargetBar) {
            let lookup = Lookup::new(profile, WindowRole::TargetBar, tree, None);
            // HUD-052A (Q-2433): the shown frame's bar takes the value while frames are set.
            let bar = lookup.find(tree, self.target.bar.as_deref().unwrap_or("pro_target"));
            // HUD-056 (Q-2514): on a bar with a trail a smooth value is set at once and the trail follows with no
            // delay at `hud.target.trail_rate`; a bar without one keeps `hud.target.rate`.
            let update = match update {
                Update::Smooth { .. } if bars::has_trail(tree, bar) => Update::Trail {
                    rate: self.settings.target_trail_rate,
                },
                update => update,
            };
            bars::update(tree, bar, 100, value, update);
        }
    }

    /// HUD-052A (Q-2433): the target bar's window, the shown frame's mark area and the rank mark texture for it.
    pub(crate) fn target_mark(&self) -> Option<(cs_ui::windows::WindowId, NodeId, &str)> {
        let (area, asset) = self.target.mark.as_ref()?;
        Some((self.windows.id(WindowRole::TargetBar)?, *area, asset.as_str()))
    }

    fn target_smoothing(&self) -> Update {
        Update::Smooth {
            delay: 0.0,
            rate: self.settings.target_rate,
        }
    }
}

/// HUD-052A (Q-2433): shows exactly the chosen frame, the bar row's control for it (hiding the other rows' controls and
/// `pro_target` unless named), and the cover for the kinds of `cover_for`; returns the bar's path and the mark to draw
/// (Q-2518: a rank mark, or a nation's texture).
fn apply_frame(
    tree: &mut cs_ui::tree::UiTree,
    lookup: &Lookup<'_>,
    profile: &cs_profile::Profile,
    setting: &hud::TargetFrame,
    frame: u8,
    kind: hud::TargetKind,
    emblem: Emblem,
) -> (String, Option<(NodeId, String)>) {
    let mut shown = None;
    for (index, path) in setting.frames.iter().enumerate() {
        if let Some(id) = lookup.find_any(tree, path) {
            let this = index == usize::from(frame);
            tree.set_hidden(id, !this);
            if this {
                shown = Some(id);
            }
        }
    }
    let bar = setting
        .bar(frame, kind)
        .map_or_else(String::new, |row| row.bar.clone());
    let others = setting
        .bars
        .iter()
        .map(|row| row.bar.as_str())
        .chain(["pro_target"])
        .filter(|path| *path != bar);
    let others: Vec<_> = others.filter_map(|path| lookup.find(tree, path)).collect();
    for id in others {
        tree.set_hidden(id, true);
    }
    if let Some(id) = Some(bar.as_str())
        .filter(|path| !path.is_empty())
        .and_then(|path| lookup.find(tree, path))
    {
        tree.set_hidden(id, false);
    }
    if let Some(cover) = setting
        .cover
        .as_deref()
        .and_then(|path| lookup.find_any(tree, path))
    {
        tree.set_hidden(cover, !setting.cover_for.contains(&kind));
    }
    let texture = match emblem {
        Emblem::None => None,
        Emblem::Rank(mark) => {
            cs_profile::engine::ui_bindings::social::records(profile, "rankings.mark_textures")
                .find(|row| {
                    cs_profile::engine::ui_bindings::social::uint_field(Some(row), "mark")
                        == Some(u32::from(mark))
                })
                .and_then(|row| cs_profile::engine::ui_bindings::social::string_field(Some(row), "texture"))
        }
        // Q-2518: the nation's texture from `nation_marks`, nothing for a nation it does not name.
        Emblem::Nation(nation) => setting.nation_mark(nation),
    }
    .filter(|asset| !asset.is_empty());
    let area = setting
        .mark
        .as_deref()
        .zip(shown)
        .and_then(|(path, frame)| tree.find_from(frame, path.split('/')));
    (bar, area.zip(texture.map(str::to_owned)))
}

pub(crate) struct TargetView<'a> {
    pub store: &'a EntityStore,
    pub rules: Rules<'a>,
    pub party: &'a [EntityId],
    pub selected: Option<EntityId>,
    pub object: Option<EventObject>,
    pub hidden: bool,
}

struct Label {
    name: String,
    level: Option<u16>,
    colour: u32,
}

fn object_label(text: Text<'_>, object: EventObject, nation: u8) -> Option<Label> {
    let row = hud::target_objects(text.profile)
        .into_iter()
        .find(|row| row.kind == object.kind && row.nation.is_none_or(|nation| nation == object.nation))?;
    let relation = if object.nation == 0 || object.nation == nation {
        Relation::NpcAlly
    } else {
        Relation::NpcEnemy
    };
    let colour = rules::appearance(
        &ColourRuleUse::Target.colours(text.profile),
        relation,
        EntityKind::Npc,
        nation,
        |_| false,
    )
    .colour;
    Some(Label {
        name: text.format(&row.name, &[]),
        level: None,
        colour,
    })
}

/// The target's hit point line and the string it is made from (HUD-109's groups, Q-2401).
fn hp_line(text: Text<'_>, settings: &HudSettings, name: &str, change: i32) -> Option<(HudString, Line)> {
    let (id, colour) = match change {
        i32::MIN..=-1 if settings.combat_damage_lines == DamageLines::TargetHp => {
            (HudString::TargetDamaged, settings.target_damaged_colour)
        }
        1..=i32::MAX => (HudString::TargetHealed, settings.target_healed_colour),
        _ => return None,
    };
    Some((
        id,
        Line {
            text: text.hud(
                id,
                &[
                    ("name", Value::Text(name)),
                    ("amount", Value::UInt(change.unsigned_abs().into())),
                ],
            ),
            colour,
        },
    ))
}

/// The marker asset belongs to the world scene. Placement follows the current
/// selection and is sampled again against the zone at draw time.
#[derive(Debug)]
pub(crate) struct TargetMarker {
    marker: Option<Marker>,
    current: Option<(Selection, Placement, f64)>,
    now: f64,
    ring_part: usize,
}

impl TargetMarker {
    pub fn load(assets: &mut Assets) -> AssetResult<Self> {
        let profile = &assets.profile.profile;
        let ring_part = usize::from(HudSettings::from_profile(profile).target_ring_part);
        let marker = hud::target_marker(profile)
            .map(str::to_owned)
            .map(|id| -> AssetResult<Marker> {
                let bytes = assets.read(&id, cs_pack_core::AssetKind::Mesh)?;
                let shape = cs_formats::shape::ShapeAsset::from_slice(&bytes)?;
                // Loaded with the zone (ENG-077): it draws nothing until its mesh is resident, or if it fails
                // (ENG-056).
                let mesh = assets.load_mesh(id.parse()?)?;
                Ok(Marker::new(shape, mesh, &mut assets.textures)?)
            })
            .transpose()?;
        Ok(Self {
            marker,
            ring_part,
            current: None,
            now: 0.0,
        })
    }

    pub fn update(&mut self, front: &FrontRuntime, objects: &ZoneObjects<'_>) {
        if self.marker.is_none() {
            return;
        }
        self.now = front.front_time().now;
        self.current = front.world_target().and_then(|selection| {
            let placement = match selection {
                Selection::Entity(id) => {
                    let world = front.world_entities.as_ref()?;
                    let entity = world.store.get(id)?;
                    let player = front.world_player()?;
                    let profile = &front.content.profile;
                    let rules = Rules {
                        content: &front.content,
                        zone: player.zone,
                        nation: player.character.summary.nation,
                        hide_other_characters: false,
                        hostility: world.hostility(&front.content),
                    };
                    if rules.hidden(entity) || !rules.look_selectable(entity) {
                        return None;
                    }
                    let classes = hud::target_marker_classes(profile);
                    let class = *classes
                        .get(rules.marker_class(entity))
                        .or_else(|| classes.first())?;
                    Placement::character(
                        marker_position(
                            entity.motion.displayed.position,
                            entity.zone_object,
                            objects.placements().objects().iter().map(PlacedObject::placement),
                        ),
                        entity.traits.radius,
                        entity.traits.height,
                        class,
                    )
                }
                Selection::Object(event) => {
                    let object = event_object(objects, event)?;
                    Placement::object(object.position, object.size)
                }
            };
            let started = self
                .current
                .filter(|(previous, _, _)| *previous == selection)
                .map_or(self.now, |(_, _, started)| started);
            Some((selection, placement, started))
        });
    }

    /// Q-2023: the selection the marker shows, when it started (front ms) and its placement, for the replay step
    /// diagnostic; `None` while it shows nothing.
    #[cfg(feature = "dev")]
    pub fn diagnostic(&self) -> Option<String> {
        let (selection, placement, started) = self.marker.as_ref().and(self.current)?;
        Some(format!(
            "{selection:?} started {:.0} ms {placement:?}",
            started * 1000.0
        ))
    }

    pub fn prepare(
        &self,
        gpu: &GpuDevice,
        eye: Vec3,
        world: &impl MovementWorld,
    ) -> AssetResult<Option<PreparedMarker<'_>>> {
        self.marker
            .as_ref()
            .zip(self.current)
            .map(|(marker, (_, placement, started))| {
                let age = std::time::Duration::from_secs_f64((self.now - started).max(0.0));
                marker
                    .prepare(gpu, placement, self.ring_part, age, eye, |point| {
                        world.entity_ground(point)
                    })
                    .map_err(Into::into)
            })
            .transpose()
    }
}

/// Where a selected entity's marker stands (HUD-059, Q-1624): a linked entity (ENT-120) is marked at its linked
/// zone object's origin, the first with its event ID in zone object order; any other entity, or a linked one whose
/// object is not in the zone, at its own position. The marker's scale stays the entity's own.
fn marker_position<'z>(
    position: Vec3,
    zone_object: Option<u32>,
    objects: impl IntoIterator<Item = &'z ZoneObject>,
) -> Vec3 {
    zone_object
        .and_then(|event| objects.into_iter().find(|object| object.event_id == event))
        .map_or(position, |object| object.position.into())
}

#[cfg(test)]
mod tests {
    use cs_formats::zone::ObjectFlags;
    use cs_profile::engine::hud::{MarkerClass, RingGround};

    use super::*;

    fn object(event_id: u32, position: [f32; 3]) -> ZoneObject {
        ZoneObject {
            shape: 0,
            home_cell: [0, 0],
            position,
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
            flags: ObjectFlags {
                server_owned: true,
                ..Default::default()
            },
            event_id,
            event_kind: 1,
            nation: 0,
            link_id: 0,
            link_state: 0,
        }
    }

    // HUD-059 (Q-1624): an object NPC standing 3 m from its linked shape is marked at the shape's origin (the
    // first object with its event ID in zone order), scaled by its own radius, height and marker class.
    #[test]
    fn hud_059_an_object_npc_is_marked_at_its_linked_shape_with_its_class_scale() {
        const EVENT: u32 = 61;
        let shape = Vec3::new(4.0, 0.5, -2.0);
        let npc = shape + Vec3::X * 3.0;
        let objects = [
            object(7, [9.0, 0.0, 9.0]),
            object(EVENT, shape.to_array()),
            object(EVENT, [-6.0, 0.0, 1.0]),
        ];
        let class = MarkerClass {
            width: 2.0,
            height: 1.3,
            lift: 0.1,
            ring_ground: RingGround::Vertex,
        };
        let (radius, height) = (0.75, 1.8);
        let placement =
            Placement::character(marker_position(npc, Some(EVENT), &objects), radius, height, class);
        assert_eq!(placement.position, shape);
        assert_eq!(
            placement.scale,
            Vec3::new(radius * 2.0, height * 1.3, radius * 2.0)
        );
        assert_eq!(placement.lift, 0.1);
        // An entity that links no object, or one whose object is not in the zone, keeps its own position.
        assert_eq!(marker_position(npc, None, &objects), npc);
        assert_eq!(marker_position(npc, Some(99), &objects), npc);
    }
}
