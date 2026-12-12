//! Cursor projection, ordered hit tests and target selection (INP-050 to INP-066).

use cs_audio::game::music::BattleTrigger;
use cs_engine::{
    clock::FrameTime,
    scene::{
        camera::{Aabb, Camera},
        character::PickGeometry,
        entities::EntityScene,
    },
};
use cs_formats::{
    character::part::PartData,
    layout::WindowStyle,
    strings::format::Value as FormatValue,
    table::{KeyRef, Value},
};
use cs_platform::{
    input::{CursorPosition, KeyCode},
    window::PixelSize,
};
use cs_profile::{
    Profile, ProfileValue,
    engine::{
        controls::{TARGET_ACTIONS, TARGET_RADIUS_SHARE, targeting_miss_clears},
        front::{MessageBehaviour, MessageStyle},
        hud::{self, Relation, RelationUse},
        items,
        npcs::NPC_TEMPLATES,
        server::{COMBAT_APPROACH_MARGIN, COMBAT_PLAYER_RADIUS, COMBAT_RADIUS_SHARE, COMBAT_REACH_SLACK},
    },
};
use cs_render::{shading::Mat4, world::objects::ZoneObjects};
use cs_world::{
    character_runtime::lod,
    collision::Ray,
    entities::{Entity, EntityId, EntityStore, Kind, Life, state},
    items::{ItemRows, resolve_rows},
    movement::{Mode as MoveMode, MovementWorld, Vec2, Vec3, facing},
};

use crate::{
    front::{
        FrontRuntime, Screen,
        roles::{FrontContent, PostedBox},
    },
    hud::{
        Text as HudText,
        rules::{self, Subject},
        target::TargetView,
    },
    input::routing::RoutedInput,
    session::messages::{ClientMessage, EntityKind, ServerMessage, state_bits::PROTECTED},
    world::{
        controls::{MoveMarker, WorldControls},
        entities::{EntityGeometry, WorldEntities},
        hostility::Hostility,
    },
};

pub fn cursor_ray(camera: &Camera, cursor: CursorPosition, size: PixelSize) -> Option<Ray> {
    let [pixels, window] = cursor_pixel(cursor, size)?;
    let ndc = pixels * 2.0 / window - Vec2::ONE;
    let tangent = (camera.fov_y_deg.to_radians() * 0.5).tan();
    let direction = (camera.forward() + camera.right() * ndc.x * tangent * window.x / window.y
        - camera.up() * ndc.y * tangent)
        .try_normalize()?;
    Some(Ray {
        origin: camera.eye(),
        direction,
    })
}

pub(crate) fn near_ray(camera: &Camera, ray: Ray) -> Ray {
    let along = camera.forward().dot(ray.direction);
    Ray {
        origin: ray.origin + ray.direction * (camera.near / along),
        ..ray
    }
}

pub(crate) fn cursor_pixel(cursor: CursorPosition, size: PixelSize) -> Option<[Vec2; 2]> {
    let window = Vec2::new(size.width as f32, size.height as f32);
    if size.is_empty()
        || !(0.0..f64::from(size.width)).contains(&cursor.x)
        || !(0.0..f64::from(size.height)).contains(&cursor.y)
    {
        return None;
    }
    let pixels = Vec2::new(cursor.x.floor() as f32, cursor.y.floor() as f32) + Vec2::splat(0.5);
    Some([pixels, window])
}

/// Hit points on the displayed character geometry (INP-051 to INP-053).
#[derive(Debug, Default, Clone, Copy)]
pub struct PickHits {
    pub bounds: Option<Vec3>,
    pub has_collision: bool,
    pub collision: Option<Vec3>,
    pub detail: Option<Vec3>,
    pub base_only: bool,
}

fn model_hits(geometry: PickGeometry<'_>, ray: Ray, precise: bool) -> PickHits {
    let base_only = geometry.base_only;
    let inverse = geometry.model.inverse();
    let origin = inverse.transform_point3(ray.origin);
    let direction = inverse.transform_vector3(ray.direction);
    let bounds = ray_box(origin, direction, geometry.local_bounds).map(|t| ray.origin + t * ray.direction);
    let collision = geometry
        .collision
        .and_then(|part| part_hit(part, 0, geometry.palette, geometry.model, ray))
        .map(|hit| hit.point);
    let has_collision = geometry.collision.is_some();
    let broad = if has_collision { collision } else { bounds };
    let detail = if precise && !base_only && broad.is_some() {
        if geometry.lod < 2 {
            geometry
                .parts
                .into_iter()
                .filter_map(|part| part_hit(part, geometry.lod, geometry.palette, geometry.model, ray))
                .min_by(|a, b| a.t.total_cmp(&b.t))
                .map(|hit| hit.point)
        } else {
            bounds
        }
    } else {
        None
    };
    PickHits {
        bounds,
        has_collision,
        collision,
        detail,
        base_only,
    }
}

fn ray_box(origin: Vec3, direction: Vec3, bounds: Aabb) -> Option<f32> {
    let mut enter = 0.0_f32;
    let mut exit = f32::INFINITY;
    for (((origin, direction), low), high) in origin
        .to_array()
        .into_iter()
        .zip(direction.to_array())
        .zip(bounds.min.to_array())
        .zip(bounds.max.to_array())
    {
        if direction == 0.0 {
            if !(low..=high).contains(&origin) {
                return None;
            }
        } else {
            let a = (low - origin) / direction;
            let b = (high - origin) / direction;
            enter = enter.max(a.min(b));
            exit = exit.min(a.max(b));
        }
    }
    (enter <= exit && enter.is_finite()).then_some(enter)
}

fn part_hit(
    part: &PartData,
    lod: usize,
    palette: &[Mat4],
    model: Mat4,
    ray: cs_world::collision::Ray,
) -> Option<cs_world::collision::Hit> {
    use cs_world::collision::FaceTest;
    part_triangles(part, lod, palette, model)
        .filter_map(|triangle| ray.hit(triangle, FaceTest::TwoSided, 0.0))
        .min_by(|a, b| a.t.total_cmp(&b.t))
}

fn part_triangles<'a>(
    part: &'a PartData,
    lod: usize,
    palette: &'a [Mat4],
    model: Mat4,
) -> impl Iterator<Item = [Vec3; 3]> + 'a {
    lod::part_primitives(part, lod).flat_map(move |primitive| {
        let positions: Vec<_> = primitive
            .positions
            .iter()
            .enumerate()
            .map(|(index, &position)| {
                let position = Vec3::from(position);
                let mut skinned = Vec3::ZERO;
                let mut influenced = false;
                for (joint, weight) in primitive.influences(index) {
                    if let Some(matrix) = palette.get(usize::from(joint)) {
                        skinned += matrix.transform_point3(position) * weight;
                        influenced = true;
                    }
                }
                model.transform_point3(if influenced { skinned } else { position })
            })
            .collect();
        let indices = primitive.indices.to_u32();
        if indices.is_empty() {
            positions.as_chunks::<3>().0.to_vec()
        } else {
            indices
                .as_chunks::<3>()
                .0
                .iter()
                .filter_map(|&[a, b, c]| {
                    Some([
                        *positions.get(a as usize)?,
                        *positions.get(b as usize)?,
                        *positions.get(c as usize)?,
                    ])
                })
                .collect()
        }
    })
}

/// The rendered frame supplies its actual LOD and animated triangles. A headless
/// host can supply equivalent hits from synthetic geometry.
pub trait PickScene {
    fn character(&mut self, entity: &Entity, ray: Ray, precise: bool) -> Option<PickHits>;
    fn bundle_shape(&self, _: &Entity, _: Ray) -> Option<Vec3> {
        None
    }
    fn collision_triangles(&mut self, _: &Entity, _: f64) -> Vec<[Vec3; 3]> {
        Vec::new()
    }
    fn radius(&self, _: &Entity) -> Option<f32> {
        None
    }
    fn object(&self, ray: Ray, event: Option<u32>, events_only: bool) -> Option<EventObjectHit>;
}

pub(crate) struct NoScene;

impl PickScene for NoScene {
    fn character(&mut self, _: &Entity, _: Ray, _: bool) -> Option<PickHits> {
        None
    }
    fn object(&self, _: Ray, _: Option<u32>, _: bool) -> Option<EventObjectHit> {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    Entity(EntityId),
    Object(u32),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Precise,
    Coarse,
    Corpse,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Pick {
    pub id: EntityId,
    pub point: Vec3,
}

pub(crate) fn character(
    scene: &mut impl PickScene,
    ray: Ray,
    store: &EntityStore,
    rules: &Rules<'_>,
    mode: Mode,
) -> Option<Pick> {
    let npc_first =
        mode == Mode::Coarse && rules.content.profile.str("pick.coarse_order") != Some("distance");
    let mut entities: Vec<_> = store
        .remote()
        .filter(|entity| {
            entity.kind.is_character()
                && !rules.hidden(entity)
                && rules.look_selectable(entity)
                && if mode == Mode::Corpse {
                    entity.life == Life::Corpse
                } else {
                    entity.life == Life::Alive
                }
        })
        .collect();
    entities.sort_by(|a, b| {
        let order = |e: &Entity| npc_first && e.kind == Kind::Player;
        let distance = |e: &Entity| e.motion.displayed.position.distance_squared(ray.origin);
        order(a)
            .cmp(&order(b))
            .then_with(|| distance(a).total_cmp(&distance(b)))
            .then_with(|| a.id.cmp(&b.id))
    });
    let mut hits = Vec::new();
    for entity in entities {
        let model = scene.character(entity, ray, mode == Mode::Precise);
        let collision = model.and_then(|hit| hit.collision);
        let bounds = model.and_then(|hit| hit.bounds);
        let linked = (mode != Mode::Coarse)
            .then_some(entity.zone_object)
            .flatten()
            .and_then(|event| scene.object(ray, Some(event), true))
            .map(|object| object.point);
        let pick = |point| Pick { id: entity.id, point };
        match mode {
            Mode::Corpse => {
                if let Some(point) = collision.or(linked).or(bounds) {
                    return Some(pick(point));
                }
            }
            Mode::Coarse => {
                if let Some(point) = collision {
                    return Some(pick(point));
                }
            }
            Mode::Precise => {
                let body = model.and_then(|hit| if hit.has_collision { collision } else { bounds });
                let broad = if entity.zone_object.is_some() {
                    linked
                } else {
                    body
                };
                if let Some(point) = broad {
                    if model.is_some_and(|hit| hit.base_only) && entity.zone_object.is_none() {
                        return Some(pick(point));
                    }
                    let narrow = linked.or_else(|| model.and_then(|hit| hit.detail));
                    hits.push((pick(point), narrow));
                }
            }
        }
    }
    if let [(only, _)] = hits.as_slice() {
        Some(*only)
    } else {
        hits.into_iter()
            .find_map(|(hit, point)| Some(Pick { point: point?, ..hit }))
    }
}

pub use crate::world::hostility::ZoneRules;

pub(crate) struct Rules<'a> {
    pub content: &'a FrontContent,
    pub zone: u16,
    pub nation: u8,
    pub hide_other_characters: bool,
    pub hostility: Hostility<'a>,
}

impl Rules<'_> {
    pub fn kind(entity: &Entity) -> EntityKind {
        match entity.kind {
            Kind::Player => EntityKind::Player,
            Kind::Npc => EntityKind::Npc,
            Kind::Monster => EntityKind::Monster,
            Kind::Item => EntityKind::Item,
        }
    }

    fn template(&self, entity: &Entity) -> Option<cs_formats::table::RowRef<'_>> {
        self.content.tables.get(NPC_TEMPLATES)?.get(entity.template)
    }

    /// Q-1749: the entity's assigned type, else its template's (`crate::hud::plate_npc_type`).
    pub fn npc_type(&self, entity: &Entity) -> u8 {
        crate::hud::plate_npc_type(entity, &self.content.tables).unwrap_or_default()
    }

    pub fn marker_class(&self, entity: &Entity) -> usize {
        if entity.kind == Kind::Player {
            return 0;
        }
        match self.template(entity).and_then(|row| row.get("marker_class")) {
            Some(Value::UInt(value)) => usize::try_from(value).unwrap_or_default(),
            _ => 0,
        }
    }

    pub fn relation(&self, entity: &Entity, usage: RelationUse) -> Option<Relation> {
        rules::relation(
            Subject {
                local: false,
                kind: Self::kind(entity),
                nation: entity.nation,
                npc_type: self.npc_type(entity),
            },
            self.nation,
            self.zone,
            usage,
            &hud::neutral_nations(&self.content.profile),
            &hud::neutral_types(&self.content.profile),
        )
    }

    pub fn hidden(&self, entity: &Entity) -> bool {
        entity.hidden_enemy() || self.hide_other_characters && entity.kind.is_character()
    }

    /// INP-058, HUD-051: false for a looks row with `selectable = false`. A template key not in `npc_templates` is
    /// a null looks row (ENT-020): it draws nothing and is picked only through a linked zone object (ENT-120), so
    /// it stays selectable while linked and is refused otherwise.
    pub fn look_selectable(&self, entity: &Entity) -> bool {
        if matches!(entity.kind, Kind::Npc | Kind::Monster)
            && entity.zone_object.is_none()
            && self.template(entity).is_none()
        {
            return false;
        }
        let form_look = entity
            .outfit
            .form
            .and_then(|id| self.content.tables.get("forms")?.get(id))
            .and_then(|row| match row.get("look") {
                Some(Value::UInt(value)) => u32::try_from(value).ok(),
                _ => None,
            });
        let look = form_look.or_else(|| {
            entity
                .player
                .and_then(|player| {
                    self.content
                        .profile
                        .front_data()
                        .creation
                        .looks(u32::from(player.race), u32::from(player.class))
                })
                .or_else(|| {
                    self.template(entity).and_then(|row| match row.get("look") {
                        Some(Value::UInt(value)) => u32::try_from(value).ok(),
                        _ => None,
                    })
                })
        });
        !matches!(
            look.and_then(|id| self.content.tables.get("looks")?.get(id)?.get("selectable")),
            Some(Value::Bool(false))
        )
    }

    pub fn selectable(&self, entity: &Entity) -> bool {
        entity.life == Life::Alive && self.selectable_character(entity)
    }

    fn selectable_character(&self, entity: &Entity) -> bool {
        entity.kind.is_character()
            && entity.state & state::GM == 0
            && !self.hidden(entity)
            && self.look_selectable(entity)
    }

    fn combat_target(&self, store: &EntityStore, entity: &Entity, party: &[EntityId]) -> bool {
        self.hostility.hostile(store, entity, party)
            && (entity.kind == Kind::Player
                || self.relation(entity, RelationUse::Target) != Some(Relation::NpcNeutral))
    }

    pub fn radius(&self) -> f32 {
        cs_world::looks::LookDimensions::defaults(&self.content.profile).radius
    }

    fn hand_slot(&self, role: &str, default: u8) -> Option<u8> {
        let Some(slots) = self.content.tables.get(items::EQUIPMENT_SLOTS) else {
            return Some(default);
        };
        slots.rows().find_map(|row| match (row.key(), row.get("role")) {
            (KeyRef::U32(id), Some(Value::Enum { name, .. })) if name == role => u8::try_from(id).ok(),
            _ => None,
        })
    }

    fn item_rows(&self, item: u32) -> Option<ItemRows<'_>> {
        let tables = &self.content.tables;
        let profile = &self.content.profile;
        let divisor = profile
            .int(items::VARIANT_DIVISOR)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or_default();
        resolve_rows(
            tables.get(items::ITEMS)?,
            tables.get(items::ITEM_VARIANTS),
            divisor,
            profile.str(items::MISSING_VARIANT) == Some("base"),
            item,
        )
    }

    fn weapon(&self, store: &EntityStore) -> Option<ItemRows<'_>> {
        let player = store.own_entity()?;
        let equipped = |slot| self.item_rows(worn_item(player, slot)?);
        let right = self.hand_slot("right_hand", items::DEFAULT_RIGHT_HAND);
        equipped(right)
            .filter(|item| {
                matches!(
                    item.base.get("category"),
                    Some(Value::Enum { name: "weapon", .. })
                )
            })
            .or_else(|| {
                let right = u64::from(right?);
                let left = equipped(self.hand_slot("left_hand", items::DEFAULT_LEFT_HAND))?;
                let shield = matches!(
                    left.base.get("category"),
                    Some(Value::Enum { name: "shield", .. })
                );
                let blocks_right = matches!(left.base.get("blocks"), Some(Value::List(slots))
                    if slots.contains(&Value::UInt(right)));
                (blocks_right && !shield).then_some(left)
            })
    }

    fn automatic_skill_attack(&self, store: &EntityStore) -> bool {
        let Some(player) = store.own_entity() else {
            return false;
        };
        let (Some(appearance), Some(ProfileValue::List(rows))) =
            (player.player, self.content.profile.get("skills.auto_attack"))
        else {
            return false;
        };
        let kind = |role, default| {
            let item = worn_item(player, self.hand_slot(role, default))?;
            let Value::UInt(kind) = self.item_rows(item)?.base.get("kind")? else {
                return None;
            };
            i64::try_from(kind).ok().map(ProfileValue::Int)
        };
        let right = kind("right_hand", items::DEFAULT_RIGHT_HAND);
        let left = kind("left_hand", items::DEFAULT_LEFT_HAND);
        rows.iter().any(|row| {
            let ProfileValue::Record(fields) = row else {
                return false;
            };
            let (Some(ProfileValue::List(classes)), Some(ProfileValue::List(kinds))) =
                (fields.get("classes"), fields.get("weapon_kinds"))
            else {
                return false;
            };
            let matches = |kind: &Option<_>| kind.as_ref().is_some_and(|kind| kinds.contains(kind));
            classes.contains(&ProfileValue::Int(i64::from(appearance.class)))
                && match fields.get("hand") {
                    Some(ProfileValue::Str(hand)) if hand == "right" => matches(&right),
                    Some(ProfileValue::Str(hand)) if hand == "left" => matches(&left),
                    _ => matches(&right) || matches(&left),
                }
        })
    }
}

pub(crate) fn key_target(
    action: &str,
    rules: &Rules<'_>,
    store: &EntityStore,
    party: &[EntityId],
    current: Option<EntityId>,
    position: Vec3,
) -> Option<EntityId> {
    let eligible = |id| {
        store
            .get(id)
            .filter(|entity| Some(id) != store.own() && rules.selectable(entity))
    };
    if action == "target_next_party" {
        if party.len() < 2 {
            return None;
        }
        let start = party
            .iter()
            .position(|id| Some(*id) == current)
            .map_or(0, |i| i + 1);
        return party
            .iter()
            .cycle()
            .skip(start)
            .take(party.len())
            .find_map(|&id| (Some(id) != current && eligible(id).is_some()).then_some(id));
    }
    let distance = |e: &Entity| e.motion.displayed.position.distance_squared(position);
    if action == "target_nearest_party" {
        return party
            .iter()
            .filter(|&&id| Some(id) != store.own())
            .filter_map(|&id| store.get(id))
            .filter(|entity| rules.selectable_character(entity) && entity.life != Life::Removing)
            .min_by(|a, b| distance(a).total_cmp(&distance(b)))
            .map(|entity| entity.id);
    }
    let excluded = rules
        .content
        .profile
        .list("targeting.nearest_npc_exclude")
        .unwrap_or_default();
    store
        .remote()
        .filter(|entity| rules.selectable(entity))
        .filter(|entity| match action {
            "target_nearest_enemy" => rules.combat_target(store, entity, party),
            "target_nearest_npc" => {
                entity.kind == Kind::Npc
                    && !excluded
                        .iter()
                        .any(|kind| *kind == cs_profile::ProfileValue::Int(i64::from(rules.npc_type(entity))))
            }
            _ => false,
        })
        .min_by(|a, b| {
            distance(a)
                .total_cmp(&distance(b))
                .then_with(|| (a.kind != Kind::Player).cmp(&(b.kind != Kind::Player)))
                .then_with(|| a.id.cmp(&b.id))
        })
        .map(|entity| entity.id)
}

#[derive(Debug, Default)]
pub(crate) struct Targeting {
    pub object: Option<EventObject>,
    pub confirmation: Option<EntityId>,
    pub attacking: bool,
    /// Auto-attack was turned on against a target since the world audio last took it (AUD-052).
    battle_music: bool,
    attack_sent: Option<EntityId>,
    last_attack_change: Option<f64>,
    /// A cleared target switched auto-attack off and its `attack_stop` line is due (Q-1606).
    loss_line: bool,
    pub party: Vec<EntityId>,
    pub aim: Option<GroundAim>,
}

#[derive(Clone, Copy, Debug)]
pub struct GroundAim {
    pub effect: u32,
    pub radius: f32,
    pub point: Option<Vec3>,
    pub fixed_at: Option<f64>,
}

impl Targeting {
    pub fn stop(&mut self, effects: &mut Effects) {
        if std::mem::take(&mut self.attacking) {
            effects.lines.push(("attack_stop", None));
            self.attack_sent = None;
            effects.messages.push(ClientMessage::AttackStop);
        } else if self.attack_sent.take().is_some() {
            effects.messages.push(ClientMessage::AttackStop);
        }
    }

    fn sync_attack(&mut self, target: Option<EntityId>, now: f64, immediate: bool, effects: &mut Effects) {
        if self.attack_sent == target
            || !immediate
                && self
                    .last_attack_change
                    .is_some_and(|last| now + 1e-9 < last + 0.2)
        {
            return;
        }
        self.attack_sent = target;
        self.last_attack_change = Some(now);
        effects
            .messages
            .push(
                target.map_or(ClientMessage::AttackStop, |target| ClientMessage::AttackStart {
                    target,
                }),
            );
    }

    pub fn change_zone(&mut self) {
        *self = Self::default();
    }

    /// HUD-050: auto-attack's target was cleared (its death, despawn or corpse): auto-attack
    /// switches off without `AttackStop`, and `attack_stop` prints with
    /// `controls.attack_stop_on_loss` as INP-063's switch-off does (Q-1606).
    fn lose_target(&mut self, profile: &Profile) {
        if std::mem::take(&mut self.attacking) {
            self.attack_sent = None;
            self.loss_line |= profile.bool("controls.attack_stop_on_loss") == Some(true);
        }
    }

    /// The `attack_stop` line of a cleared target, once (HUD-050, Q-1606).
    pub(crate) fn take_loss_line(&mut self) -> bool {
        std::mem::take(&mut self.loss_line)
    }

    pub fn lifecycle(
        &mut self,
        selected: &mut Option<EntityId>,
        store: &EntityStore,
        profile: &Profile,
        message: &ServerMessage,
    ) {
        let keep_dead = profile.bool("hud.target.keep_dead").unwrap_or(false);
        // HUD-050: with `hud.target.clear_dead = corpse` an NPC selection stays through its death
        // until it becomes a corpse (`prune_corpse_selection`; Q-1606).
        let dying_kept = |id: EntityId| {
            store
                .get(id)
                .is_some_and(|entity| kept_while_dying(profile, entity))
        };
        match message {
            ServerMessage::Death { id, .. } if Some(*id) == *selected => {
                if !keep_dead && !dying_kept(*id) {
                    self.lose_target(profile);
                    *selected = None;
                } else if !dying_kept(*id) {
                    self.attacking = false;
                }
            }
            ServerMessage::Death { id, .. } if Some(*id) == store.own() => {
                self.attacking = false;
            }
            ServerMessage::EntityDespawn { id, .. } if Some(*id) == *selected => {
                self.lose_target(profile);
                *selected = None;
            }
            ServerMessage::EntityState { id, state, .. }
                if Some(*id) == store.own() && state & state::DEAD != 0 =>
            {
                self.attacking = false;
            }
            ServerMessage::EntityState { id, .. } if Some(*id) == *selected => {
                if store.get(*id).is_some_and(|entity| entity.life != Life::Alive) && !dying_kept(*id) {
                    if keep_dead {
                        self.attacking = false;
                    } else {
                        self.lose_target(profile);
                        *selected = None;
                    }
                }
            }
            ServerMessage::EntitySpawn { id, .. } if Some(*id) == *selected => {
                self.lose_target(profile);
                *selected = None;
            }
            ServerMessage::Respawn { .. } | ServerMessage::EnterWorld { .. } => {
                self.attacking = false;
                self.attack_sent = None;
                self.last_attack_change = None;
                self.object = None;
                self.aim = None;
                *selected = None;
            }
            _ => {}
        }
    }
}

/// HUD-050, HUD-052: with `hud.target.clear_dead = corpse`, a dying NPC selection is kept, and
/// shown, until it becomes a corpse (ENT-072; Q-1606).
pub(crate) fn kept_while_dying(profile: &Profile, entity: &Entity) -> bool {
    matches!(entity.kind, Kind::Npc | Kind::Monster)
        && matches!(entity.life, Life::Doomed | Life::Dying)
        && profile.str("hud.target.clear_dead") == Some("corpse")
}

#[derive(Default)]
pub(crate) struct Effects {
    pub messages: Vec<ClientMessage>,
    pub lines: Vec<(&'static str, Option<EntityId>)>,
    pub confirm: Option<String>,
    pub close_move_windows: bool,
    pub merchant_question: bool,
    pub suppress_left: bool,
    pub marker: Option<MoveMarker>,
    pub window: Option<&'static str>,
    /// An `nqp.object.far` row's text ID and colour (NQP-011).
    pub object_far: Option<(String, u32)>,
}

pub(crate) fn aim_point(
    scene: &mut impl PickScene,
    world: &impl MovementWorld,
    rules: &Rules<'_>,
    store: &EntityStore,
    party: &[EntityId],
    (ray, ground_ray): (Ray, Ray),
    middle: Vec3,
) -> Option<(Vec3, Option<EntityId>)> {
    let ground = world.ground_pick(ground_ray)?;
    let delta = ground - middle;
    if let Some(direction) = delta.try_normalize()
        && let Some(object) = scene.object(
            Ray {
                origin: middle,
                direction,
            },
            None,
            false,
        )
        && object.point.distance_squared(middle) < delta.length_squared()
    {
        let point = object.point;
        return Some((
            point.with_y(world.terrain_height(Vec2::new(point.x, point.z))?),
            None,
        ));
    }
    if let Some(hit) = character(scene, ray, store, rules, Mode::Coarse)
        && store.get(hit.id).is_some_and(|entity| {
            entity.kind == Kind::Player
                && rules.selectable(entity)
                && rules.hostility.hostile(store, entity, party)
        })
    {
        let point = hit.point;
        return Some((
            point.with_y(world.terrain_height(Vec2::new(point.x, point.z))?),
            Some(hit.id),
        ));
    }
    Some((ground, None))
}

pub(crate) struct Input<'a> {
    pub routed: &'a RoutedInput,
    pub control: bool,
    pub time: FrameTime,
    pub ray: Option<Ray>,
    pub ground_ray: Option<Ray>,
}

impl WorldEntities {
    /// What starts battle music at the next world audio update (AUD-052): auto-attack turned on
    /// against a target, else a qualifying skill cast (SKC-059). Taking it clears both.
    pub(crate) fn take_battle_trigger(&mut self) -> Option<BattleTrigger> {
        let auto_attack = std::mem::take(&mut self.targeting.battle_music);
        let skill = std::mem::take(&mut self.skills.battle_music);
        if auto_attack {
            Some(BattleTrigger::AutoAttackStarted)
        } else {
            skill.then_some(BattleTrigger::SkillFired {
                affects_enemies: true,
                no_battle_music: false,
            })
        }
    }

    pub fn prune_selection(&mut self) -> bool {
        if self.selected.is_some_and(|id| {
            self.store
                .get(id)
                .is_none_or(|entity| entity.hidden_enemy() || entity.life == Life::Removing)
        }) {
            self.selected = None;
            self.targeting.attacking = false;
            self.targeting.confirmation = None;
            return true;
        }
        false
    }

    /// HUD-050: a dying NPC selection kept with `hud.target.clear_dead = corpse` is cleared when
    /// it becomes a corpse (ENT-072), switching auto-attack off without `AttackStop` (Q-1606).
    pub(crate) fn prune_corpse_selection(&mut self, profile: &Profile) -> bool {
        if profile.str("hud.target.clear_dead") == Some("corpse")
            && self.selected.is_some_and(|id| {
                self.store.get(id).is_some_and(|entity| {
                    matches!(entity.kind, Kind::Npc | Kind::Monster)
                        && matches!(entity.life, Life::Corpse | Life::Removing)
                })
            })
        {
            self.selected = None;
            self.targeting.lose_target(profile);
            self.targeting.confirmation = None;
            return true;
        }
        false
    }

    pub fn select(&mut self, selection: Option<Selection>, effects: &mut Effects) {
        let old = self
            .selected
            .map(Selection::Entity)
            .or_else(|| self.targeting.object.map(|object| Selection::Object(object.id)));
        if old == selection {
            return;
        }
        self.targeting.stop(effects);
        self.selected = match selection {
            Some(Selection::Entity(id)) => Some(id),
            _ => None,
        };
        self.targeting.object = None;
        self.targeting.confirmation = None;
        effects.messages.push(ClientMessage::Target {
            target: self.selected,
        });
    }

    fn attack(
        &mut self,
        controls: &mut WorldControls,
        rules: &Rules<'_>,
        scene: &impl PickScene,
        now: f64,
        effects: &mut Effects,
    ) {
        let Some(entity) = self
            .selected
            .and_then(|id| self.store.get(id))
            .filter(|entity| rules.selectable(entity))
        else {
            return;
        };
        if controls.attack_locked() {
            return;
        }
        effects.close_move_windows = true;
        if !rules.combat_target(&self.store, entity, &self.targeting.party) {
            controls.face(entity.motion.displayed.position);
        } else if !self.targeting.attacking {
            let target = entity.id;
            let distance = self.attack_distance(entity, scene, rules);
            let attackable = self.attackable(entity, controls, rules, distance, true);
            self.targeting.attacking = true;
            self.targeting.battle_music = true;
            effects.lines.push(("attack_start", Some(target)));
            if !attackable {
                effects.lines.push(("attack_unreachable", None));
            }
            if rules.automatic_skill_attack(&self.store) {
                self.targeting.sync_attack(Some(target), now, true, effects);
            } else if attackable && controls.camera.click_to_move(&rules.content.profile) {
                controls.face(entity.motion.displayed.position);
            }
            self.store.judge_own_base_action();
        }
    }

    fn attack_target(&self, rules: &Rules<'_>) -> Option<&Entity> {
        self.selected
            .and_then(|id| self.store.get(id))
            .filter(|entity| rules.selectable(entity))
    }

    fn attackable(
        &self,
        target: &Entity,
        controls: &WorldControls,
        rules: &Rules<'_>,
        distance: f32,
        test_facing: bool,
    ) -> bool {
        let delta = target.motion.displayed.position - controls.mover.position;
        let direction = Vec3::new(delta.x, 0.0, delta.z);
        let threshold = rules
            .content
            .profile
            .float("controls.attack_facing_dot")
            .unwrap_or(-1.0) as f32;
        rules.selectable(target)
            && rules.combat_target(&self.store, target, &self.targeting.party)
            && !self
                .store
                .own_entity()
                .is_some_and(|player| player.state & PROTECTED != 0)
            && direction.length() <= distance
            && (!test_facing
                || threshold <= -1.0
                || direction.try_normalize().map_or(1.0, |unit| {
                    facing(controls.mover.heading).dot(unit).clamp(-1.0, 1.0)
                }) > threshold)
    }

    fn update_approach(
        &self,
        controls: &mut WorldControls,
        rules: &Rules<'_>,
        scene: &impl PickScene,
        now: f64,
    ) {
        let target = self.attack_target(rules).filter(|_| {
            self.targeting.attacking
                && controls.camera.click_to_move(&rules.content.profile)
                && !controls.attack_locked()
                && !rules.automatic_skill_attack(&self.store)
                && (rules.content.profile.bool("controls.chase_after_swing") != Some(true)
                    || self.store.own_swing_ready(now))
        });
        controls.stop_chase_except(target.map(|entity| entity.id));
        if let Some(entity) = target {
            let distance = self.attack_distance(entity, scene, rules);
            if !self.attackable(entity, controls, rules, distance, true) {
                controls.face_for_approach(entity.motion.displayed.position);
                controls.chase(entity.id, distance);
            }
        }
    }

    fn update_attack(
        &mut self,
        controls: &WorldControls,
        rules: &Rules<'_>,
        scene: &impl PickScene,
        now: f64,
        effects: &mut Effects,
    ) -> bool {
        if self
            .selected
            .and_then(|id| self.store.get(id))
            .is_some_and(|entity| {
                self.targeting.attacking && kept_while_dying(&rules.content.profile, entity)
            })
        {
            // HUD-050: auto-attack stays on, unsent, until the dying target is cleared (Q-1606).
            return false;
        }
        let target = self.attack_target(rules);
        let lost = self.targeting.attacking && target.is_none();
        let automatic = self.targeting.attacking && rules.automatic_skill_attack(&self.store);
        let target = target.filter(|entity| {
            self.targeting.attacking
                && (automatic
                    || self.attackable(
                        entity,
                        controls,
                        rules,
                        self.attack_distance(entity, scene, rules),
                        true,
                    ))
        });
        let target = target.map(|entity| entity.id);
        if lost {
            self.targeting.attacking = false;
        }
        self.targeting.sync_attack(target, now, automatic, effects);
        target.is_some() && !automatic && !controls.attack_locked()
    }

    pub fn target_input(
        &mut self,
        scene: &mut impl PickScene,
        world: &impl MovementWorld,
        rules: &Rules<'_>,
        controls: &mut WorldControls,
        input: Input<'_>,
    ) -> Effects {
        let mut effects = Effects::default();
        if !input.routed.world_handlers {
            return effects;
        }
        let left = input.routed.mouse.left;
        if let Some(aim) = self.targeting.aim {
            effects.suppress_left = true;
            if aim.fixed_at.is_none() {
                let player = controls.mover.position;
                let hit = input.ray.zip(input.ground_ray).and_then(|(ray, ground_ray)| {
                    aim_point(
                        scene,
                        world,
                        rules,
                        &self.store,
                        &self.targeting.party,
                        (ray, ground_ray),
                        player + Vec3::Y * (controls.body.height * 0.5),
                    )
                });
                if !controls.mover.locks.casting
                    && let Some(id) = hit.and_then(|(_, id)| id)
                {
                    self.select(Some(Selection::Entity(id)), &mut effects);
                }
                let point = hit.map(|(point, _)| point);
                self.targeting.aim = Some(GroundAim {
                    point,
                    fixed_at: point.filter(|_| left.press).map(|_| input.time.now),
                    ..aim
                });
            }
            return effects;
        }
        let action = |name: &str| input.routed.actions.iter().any(|action| action == name);
        let casting = controls.mover.locks.casting;
        let click_move = controls.camera.click_to_move(&rules.content.profile);
        for &name in TARGET_ACTIONS {
            if action(name)
                && !controls.blinded
                && !controls.mover.form.disables(name)
                && !casting
                && !controls.mover.locks.dead
            {
                let candidate = key_target(
                    name,
                    rules,
                    &self.store,
                    &self.targeting.party,
                    self.selected,
                    controls.mover.position,
                );
                if candidate.is_some()
                    || targeting_miss_clears(&rules.content.profile).any(|action| action == name)
                {
                    self.select(candidate.map(Selection::Entity), &mut effects);
                }
                if matches!(name, "target_nearest_enemy" | "target_nearest_party")
                    && let Some(entity) = candidate.and_then(|id| self.store.get(id))
                {
                    controls.face(entity.motion.displayed.position);
                }
            }
        }
        if action("auto_attack") && !controls.mover.form.disables("auto_attack") {
            if self.targeting.attacking {
                self.targeting.stop(&mut effects);
                controls.stop_chase();
            } else {
                self.attack(controls, rules, scene, input.time.now, &mut effects);
            }
        }
        if left.press || left.double {
            // INP-082 (Q-1573): every left press in the world begins a hold, one INP-040 ignores
            // included; a press INP-060 handles, or one ignored only because of `move_locked`,
            // times its steering (Q-1577). One ignored under `move_forward` or `auto_run` does not.
            controls.arm_left_hold();
            // INP-040: a single press is ignored while a key bound to `move_forward` or `auto_run`
            // is down, not only on its press frame (Q-1597); a double-click is not (Q-1594).
            let movement = input.routed.movement_keys();
            let keys = !left.double && (movement.forward || movement.auto_run);
            // Only the form's `move_locked` ignores the press; under the other locks INP-060
            // handles it and the lock refuses only the movement or attack it asks for (Q-1595).
            let locked = controls.mover.form.move_locked;
            if keys || locked {
                effects.suppress_left = true;
                if locked && !keys && click_move {
                    controls.consume_click(input.time.now);
                }
            } else if let Some(ray) = input.ray {
                self.left_press(
                    scene,
                    rules,
                    controls,
                    ray,
                    click_move,
                    left.double,
                    input.control,
                    input.time.now,
                    &mut effects,
                );
            }
        }
        // INP-065: no lock of INP-088 names the right press (Q-1595); the merchant's is in `interact`.
        if input.routed.mouse.right.press
            && let Some(ray) = input.ray
        {
            self.interact(scene, rules, controls, ray, &mut effects);
        }
        effects
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "a routed press and its ray in the active scene"
    )]
    fn left_press(
        &mut self,
        scene: &mut impl PickScene,
        rules: &Rules<'_>,
        controls: &mut WorldControls,
        ray: Ray,
        click_move: bool,
        double: bool,
        ctrl: bool,
        now: f64,
        effects: &mut Effects,
    ) {
        // Under the own skill action's lock too the press is handled (Q-1595): the selection is
        // refused (SKC-057, INP-055), and the lock refuses the movement it asks for (INP-088).
        if click_move {
            // INP-060 handles the press: it times a hold's steering (INP-082), whether it lands
            // on a character, a corpse or open ground (`click` times that one again).
            controls.consume_click(now);
        }
        let hit = character(scene, ray, &self.store, rules, Mode::Precise);
        let selectable = hit
            .and_then(|hit| self.store.get(hit.id))
            .is_some_and(|entity| rules.selectable(entity) && !controls.mover.locks.casting);
        if let Some(hit) = hit {
            effects.suppress_left = true;
            if !selectable {
                self.select(None, effects);
                return;
            }
            self.select(Some(Selection::Entity(hit.id)), effects);
            let Some(entity) = self.store.get(hit.id) else {
                return;
            };
            let position = entity.motion.displayed.position;
            if click_move {
                if ctrl || double {
                    let distance = self.attack_distance(entity, scene, rules);
                    if self.attackable(entity, controls, rules, distance, false) {
                        if double {
                            controls.stop_for_target();
                        } else {
                            controls.stop_click_move();
                        }
                        self.attack(controls, rules, scene, now, effects);
                    } else {
                        if ctrl
                            || !matches!(controls.mover.mode, MoveMode::Walk | MoveMode::Run)
                                && horizontal(controls.mover.position, position) > distance
                        {
                            if controls.mover.locks.merchant {
                                effects.merchant_question = true;
                            } else if !controls.attack_locked() {
                                controls.follow(entity.id, distance);
                            }
                        }
                    }
                } else {
                    if controls.mover.mode != cs_world::movement::Mode::Stopped {
                        effects.marker = Some(MoveMarker {
                            position: controls.mover.position,
                            duration: Some(
                                rules
                                    .content
                                    .profile
                                    .float("controls.marker_feet_time")
                                    .unwrap_or(2.0),
                            ),
                        });
                    }
                    controls.stop_click_move_except(entity.id);
                }
            } else if double || ctrl && rules.combat_target(&self.store, entity, &self.targeting.party) {
                self.attack(controls, rules, scene, now, effects);
            } else if ctrl {
                controls.face(position);
            }
            return;
        }
        if controls.mover.locks.casting {
            // No object target while casting (SKC-057); a corpse still opens (Q-1595).
            self.select(None, effects);
            self.loot(scene, rules, controls.mover.position, ray, effects);
            effects.suppress_left = true;
            return;
        }
        self.targeting.stop(effects);
        let object = scene.object(ray, None, true).map(|hit| hit.object);
        self.select(object.map(|object| Selection::Object(object.id)), effects);
        self.targeting.object = object;
        if object.is_none() && self.loot(scene, rules, controls.mover.position, ray, effects) {
            effects.suppress_left = true;
        }
    }

    /// Opens the corpse or bundle under the cursor (IWN-095). One `iwn.loot.client_range` or more
    /// from the player (3-D, when above 0) is not under the cursor for this press (Q-1608).
    fn loot(
        &self,
        scene: &mut impl PickScene,
        rules: &Rules<'_>,
        player: Vec3,
        ray: Ray,
        effects: &mut Effects,
    ) -> bool {
        let range = rules
            .content
            .profile
            .float("iwn.loot.client_range")
            .unwrap_or(0.0) as f32;
        let near =
            |entity: &Entity| range <= 0.0 || entity.motion.displayed.position.distance(player) < range;
        let corpse = character(scene, ray, &self.store, rules, Mode::Corpse);
        let bundle = self
            .store
            .remote()
            .filter(|entity| entity.kind == Kind::Item && entity.life == Life::Alive && !rules.hidden(entity))
            .filter_map(|entity| {
                let owner = self.store.bundle_owner(entity);
                if entity.bundle_corpse.is_some() && owner.is_none() {
                    return None;
                }
                if !near(owner.unwrap_or(entity)) {
                    return None;
                }
                let point = scene.bundle_shape(entity, ray).or_else(|| {
                    if let Some(owner) = owner {
                        return corpse.filter(|hit| hit.id == owner.id).map(|hit| hit.point);
                    }
                    let hit = scene.character(entity, ray, false)?;
                    hit.collision.or(hit.bounds)
                })?;
                Some((entity.id, point.distance_squared(ray.origin)))
            })
            .min_by(|&(a, da), &(b, db)| da.total_cmp(&db).then_with(|| a.cmp(&b)));
        let Some((bundle, _)) = bundle else { return false };
        effects.messages.push(ClientMessage::LootOpen { bundle });
        true
    }

    fn interact(
        &mut self,
        scene: &mut impl PickScene,
        rules: &Rules<'_>,
        controls: &mut WorldControls,
        ray: Ray,
        effects: &mut Effects,
    ) {
        if controls.mover.locks.merchant {
            return;
        }
        let object = scene.object(ray, None, true).map(|hit| hit.object);
        let id = character(scene, ray, &self.store, rules, Mode::Coarse)
            .map(|hit| hit.id)
            .or_else(|| {
                let event = object?.id;
                self.selected
                    .filter(|id| {
                        self.store.get(*id).is_some_and(|entity| {
                            entity.zone_object == Some(event) && rules.selectable(entity)
                        })
                    })
                    .or_else(|| self.store.object_entity(event))
            });
        let profile = &rules.content.profile;
        let player = controls.mover.position;
        let object_near = |object: EventObject| {
            player.distance(object.position)
                <= profile.float("interact.object_factor").unwrap_or(2.0) as f32
                    * (controls.body.radius + object.radius)
        };
        if let Some(id) = id
            && let Some(entity) = self.store.get(id)
            && (entity.kind != Kind::Player || self.selected == Some(id))
        {
            if self.selected != Some(id) || !rules.selectable(entity) {
                return;
            }
            if entity.kind == Kind::Player {
                effects.window = Some("player_menu");
                return;
            }
            if let Some(companion) = entity.companion {
                if Some(companion.owner) == self.store.own() {
                    effects.window = Some("companion_commands");
                }
                return;
            }
            if let Some(event) = entity.zone_object {
                let Some(object) = object.filter(|object| object.id == event) else {
                    return;
                };
                if object_near(object) {
                    effects.messages.push(ClientMessage::Interact { target: id });
                } else {
                    effects.lines.push(("too_far_object", None));
                }
            } else if !rules
                .hostility
                .hostile(&self.store, entity, &self.targeting.party)
            {
                let npc_type = rules.npc_type(entity);
                if profile.list("nqp.npc.ignore_types").unwrap_or_default().iter().any(|value| {
                    matches!(value, cs_profile::ProfileValue::Int(kind) if *kind == i64::from(npc_type))
                }) {
                    return;
                }
                let position = entity.motion.displayed.position;
                let radius = pick_radius(scene, entity);
                let limit = (profile.float("interact.npc_factor").unwrap_or(6.0) as f32
                    * (controls.body.radius + radius))
                    .min(profile.float("interact.npc_max").unwrap_or(9.5) as f32);
                if player.distance(position) > limit {
                    effects.lines.push(("too_far_npc", None));
                    return;
                }
                controls.stop_for_target();
                let delta = player - position;
                if horizontal(player, position) > 0.0 {
                    self.store.request_heading(id, delta.x.atan2(delta.z));
                }
                if let Some(text) = interact_confirmation(profile, npc_type) {
                    self.targeting.confirmation = Some(id);
                    effects.confirm = Some(text.to_owned());
                } else {
                    effects.messages.push(ClientMessage::Interact { target: id });
                }
            }
        } else if !self.loot(scene, rules, player, ray, effects)
            && let Some(object) =
                object.filter(|object| self.targeting.object.is_some_and(|target| object.id == target.id))
        {
            if object_near(object) {
                effects
                    .messages
                    .push(ClientMessage::ObjectUse { event_id: object.id });
            } else if let Some(line) = object_far_line(profile, object.kind) {
                // NQP-011: the far row for the object's kind (Q-1613).
                effects.object_far = Some(line);
            } else {
                effects.lines.push(("too_far_object", None));
            }
        }
    }

    fn attack_distance(&self, entity: &Entity, scene: &impl PickScene, rules: &Rules<'_>) -> f32 {
        let profile = &rules.content.profile;
        let attacker = self.store.own_entity();
        let attacker_radius = attacker
            .map_or_else(|| rules.radius(), |player| pick_radius(scene, player))
            .clamp(0.0, 100.0);
        let target_radius = pick_radius(scene, entity).clamp(0.0, 100.0);
        let share = profile.float(TARGET_RADIUS_SHARE).unwrap_or(0.5) as f32;
        let reach = rules
            .weapon(&self.store)
            .and_then(|weapon| match weapon.base.get("reach") {
                Some(Value::F32(reach)) => Some(reach),
                _ => None,
            })
            .unwrap_or_default();
        let default = (share * (attacker_radius + target_radius) + reach).clamp(0.0, 100.0);
        let distance = scripted_attack_distance(rules, attacker, entity, attacker_radius, target_radius)
            .unwrap_or(default);

        // Q-1231: apply the WLD-080 reach limit after either client distance rule.
        if matches!(entity.kind, Kind::Npc | Kind::Monster)
            && rules.combat_target(&self.store, entity, &self.targeting.party)
        {
            let share = profile.float(COMBAT_RADIUS_SHARE).unwrap_or(0.5);
            let player_radius = profile.float(COMBAT_PLAYER_RADIUS).unwrap_or(0.5);
            let radius = entity.traits.reach_radius.map_or(player_radius, f64::from);
            let slack = profile.float(COMBAT_REACH_SLACK).unwrap_or(0.0);
            let margin = profile.float(COMBAT_APPROACH_MARGIN).unwrap_or(0.25).max(0.0);
            let server_reach = share * (player_radius + radius) + f64::from(reach) + slack;
            distance.min((server_reach - margin).max(0.0) as f32)
        } else {
            distance
        }
    }
}

fn pick_radius(scene: &impl PickScene, entity: &Entity) -> f32 {
    scene
        .radius(entity)
        .filter(|radius| !radius.is_nan())
        .unwrap_or(entity.traits.radius)
}

fn worn_item(entity: &Entity, slot: Option<u8>) -> Option<u32> {
    entity
        .outfit
        .equipment
        .iter()
        .find_map(|&(id, item)| (Some(id) == slot && item != 0).then_some(item))
}

fn attack_form_hands(
    form: Option<cs_formats::table::RowRef<'_>>,
    inventory: [Option<u32>; 2],
) -> ([Option<u32>; 2], bool) {
    let Some(form) = form else {
        return (inventory, false);
    };
    let siege = matches!(form.get("siege"), Some(Value::Bool(true)));
    let displayed = if matches!(form.get("keep_animations"), Some(Value::Bool(true))) {
        inventory
    } else {
        ["right_hand", "left_hand"].map(|key| match form.get(key) {
            Some(Value::UInt(id)) => u32::try_from(id).ok().filter(|&id| id != 0),
            _ => None,
        })
    };
    (displayed, siege)
}

fn scripted_attack_distance(
    rules: &Rules<'_>,
    attacker: Option<&Entity>,
    target: &Entity,
    attacker_radius: f32,
    target_radius: f32,
) -> Option<f32> {
    use crate::skills::window::rules::{item_field, script_value};
    use cs_script::{Value as Script, View};

    let mut host = rules.content.rules.as_ref()?.lock().ok()?;
    let name = "attack_distance";
    if !host.is_scripted(name) || host.is_disabled(name) {
        return None;
    }
    let attacker = attacker?;
    let form_id = attacker.outfit.form;
    let form = form_id.and_then(|id| rules.content.tables.get("forms")?.get(id));
    let inventory = [
        worn_item(attacker, rules.hand_slot("right_hand", items::DEFAULT_RIGHT_HAND)),
        worn_item(attacker, rules.hand_slot("left_hand", items::DEFAULT_LEFT_HAND)),
    ];
    let (displayed, siege) = attack_form_hands(form, inventory);
    let optional = |id: Option<u32>| id.map_or(Script::Nil, |id| Script::Int(id.into()));
    let hands = |[right, left]: [Option<u32>; 2]| {
        Script::record([("right", optional(right)), ("left", optional(left))])
    };
    let equipment = attacker.outfit.equipment.iter().filter_map(|&(slot, id)| {
        let slot = rules
            .content
            .tables
            .get(items::EQUIPMENT_SLOTS)?
            .get(u32::from(slot))?;
        let Value::Str(key) = slot.get("key")? else {
            return None;
        };
        let item = rules
            .item_rows(id)?
            .view(rules.content.item_profile.as_ref()?, id);
        let values = item
            .columns()
            .filter_map(|(name, value)| Some((name, item_field(value)?)));
        Some((
            key,
            Script::View(View::new(values.chain([("id", Script::Int(id.into()))]))),
        ))
    });
    let attacker = Script::View(View::new([
        ("radius", Script::Real(attacker_radius.into())),
        ("form", optional(form_id)),
        ("hands", hands(displayed)),
        ("inventory_hands", hands(inventory)),
        ("form_siege", Script::Bool(siege)),
        ("equipment", Script::map(equipment)),
    ]));
    let template = matches!(target.kind, Kind::Npc | Kind::Monster)
        .then(|| rules.template(target))
        .flatten()
        .map_or(Script::Nil, |row| {
            let values = row
                .table()
                .schema()
                .columns()
                .iter()
                .enumerate()
                .filter_map(|(i, col)| Some((col.name.as_str(), script_value(row.value(i)?)?)));
            Script::View(View::new(values))
        });
    let target = Script::View(View::new([
        ("radius", Script::Real(target_radius.into())),
        ("template", template),
    ]));
    host.call(name, &[attacker, target])
        .ok()?
        .as_real()
        .map(|distance| distance as f32)
}

fn horizontal(a: Vec3, b: Vec3) -> f32 {
    (a.x - b.x).hypot(a.z - b.z)
}

/// NQP-011: the `nqp.object.far` row for an event kind, as its text ID and colour (Q-1613).
fn object_far_line(profile: &Profile, kind: u16) -> Option<(String, u32)> {
    profile.list("nqp.object.far")?.iter().find_map(|row| {
        let ProfileValue::Record(fields) = row else {
            return None;
        };
        if fields.get("kind") != Some(&ProfileValue::Int(i64::from(kind))) {
            return None;
        }
        let (Some(ProfileValue::Str(text)), Some(ProfileValue::Int(colour))) =
            (fields.get("text"), fields.get("colour"))
        else {
            return None;
        };
        Some((text.clone(), u32::try_from(*colour).ok()?))
    })
}

fn interact_confirmation(profile: &Profile, npc_type: u8) -> Option<&str> {
    profile
        .structured_file(cs_profile::engine::controls::CONTROLS_FILE)?
        .get("interact")?
        .get("confirm")?
        .as_array()?
        .iter()
        .find_map(|row| {
            row.get("types")?
                .as_array()?
                .iter()
                .any(|kind| kind.as_integer() == Some(i64::from(npc_type)))
                .then(|| row.get("text")?.as_str())
                .flatten()
        })
}

#[derive(Debug, Default)]
pub(crate) struct AimEffects {
    assets: std::collections::BTreeMap<u32, Option<String>>,
    marker: Option<(u32, f32, u64)>,
    circle: Vec<u64>,
    ring: AimRing,
}

#[derive(Debug, Default)]
struct AimRing {
    phase: f32,
    radius: f32,
}

impl AimRing {
    fn advance(&mut self, max_radius: f32, growth: f32, angle: f32) {
        if max_radius <= 0.0 {
            *self = Self::default();
            return;
        }
        self.phase = (self.phase + angle).rem_euclid(std::f32::consts::TAU);
        if self.radius <= max_radius {
            self.radius += growth;
        }
    }

    fn offset(&self, index: usize, count: usize) -> Vec3 {
        let angle = std::f32::consts::TAU * index as f32 / count as f32 + self.phase;
        let (sin, cos) = angle.sin_cos();
        Vec3::new(sin, 0.0, -cos) * self.radius
    }
}

#[cfg(test)]
#[test]
fn inp_066_circle_growth_rotation_and_reset() {
    let mut ring = AimRing::default();
    ring.advance(1.5, 0.75, 0.0);
    assert!(ring.offset(0, 4).abs_diff_eq(Vec3::NEG_Z * 0.75, 1e-6));
    assert!(ring.offset(1, 4).abs_diff_eq(Vec3::X * 0.75, 1e-6));
    ring.advance(1.5, 0.75, std::f32::consts::FRAC_PI_2);
    assert!(ring.offset(0, 4).abs_diff_eq(Vec3::X * 1.5, 1e-6));
    ring.advance(1.5, 0.75, 0.0);
    ring.advance(1.5, 0.75, 0.0);
    assert_eq!(ring.radius, 2.25);
    ring.advance(0.0, 0.75, 0.0);
    assert_eq!(ring.offset(0, 4), Vec3::ZERO);
    assert_eq!(ring.phase, 0.0);
}

impl AimEffects {
    pub fn update(
        &mut self,
        aim: Option<GroundAim>,
        dt: f32,
        assets: &mut cs_engine::assets::Assets,
        scene: &mut cs_engine::scene::WorldScene,
    ) -> cs_engine::assets::Result<()> {
        let aiming = aim.filter(|aim| aim.fixed_at.is_none());
        let live = aiming.and_then(|aim| Some((aim, aim.point?)));
        let profile = &assets.profile.profile;
        let shrink = profile.float("skills.aim_ring_shrink").unwrap_or(0.0) as f32;
        let id = profile.int("aim.circle_effect").unwrap_or_default() as u32;
        let count = profile.int("aim.circle_count").unwrap_or(8) as usize;
        let radius = aiming
            .filter(|_| id != 0)
            .map_or(0.0, |aim| (aim.radius - shrink).max(0.0));
        self.ring.advance(
            radius,
            profile.float("aim.circle_growth").unwrap_or(1.0) as f32,
            dt * profile.float("aim.circle_rate").unwrap_or(0.8727) as f32,
        );
        let mut positions = Vec::new();
        if radius > 0.0
            && let Some((_, point)) = live
        {
            let ground = scene.movement_geometry(Vec3::ZERO, &[], false);
            positions.extend((0..count).map(|index| {
                let at = point + self.ring.offset(index, count);
                let xz = Vec2::new(at.x, at.z);
                let height = ground.terrain_height(xz).unwrap_or(point.y);
                at.with_y(
                    ground
                        .surface_between(xz, height, height, (height + 1.0).next_up())
                        .map_or(height, |hit| hit.point.y),
                )
            }));
        }
        let effects = scene.effects_mut();
        if let Some((id, radius, serial)) = self.marker
            && live.is_none_or(|(aim, _)| aim.effect != id || aim.radius != radius)
        {
            effects.clear_ground_marker(serial);
            self.marker = None;
        }
        let Some((aim, point)) = live else {
            for serial in self.circle.drain(..) {
                effects.clear_ground_marker(serial);
            }
            return Ok(());
        };
        if aim.effect != 0
            && !self
                .marker
                .is_some_and(|(_, _, serial)| effects.move_point_effect(serial, Some(point)))
            && let Some(asset) = self.asset(aim.effect, assets, effects)?
        {
            let scale = (aim.radius - shrink).max(0.0);
            self.marker = Some((
                aim.effect,
                aim.radius,
                effects.place_scaled_point_effect(asset, point, scale)?,
            ));
        }
        for serial in self.circle.drain(positions.len().min(self.circle.len())..) {
            effects.clear_ground_marker(serial);
        }
        if !positions.is_empty()
            && let Some(asset) = self.asset(id, assets, effects)?.map(str::to_owned)
        {
            for (index, position) in positions.into_iter().enumerate() {
                if let Some(serial) = self.circle.get_mut(index) {
                    if !effects.move_point_effect(*serial, Some(position)) {
                        *serial = effects.place_point_effect(&asset, position)?;
                    }
                } else {
                    self.circle.push(effects.place_point_effect(&asset, position)?);
                }
            }
        }
        Ok(())
    }

    fn asset(
        &mut self,
        id: u32,
        assets: &mut cs_engine::assets::Assets,
        effects: &mut cs_engine::scene::WorldEffects,
    ) -> cs_engine::assets::Result<Option<&str>> {
        use std::collections::btree_map::Entry;
        let entry = match self.assets.entry(id) {
            Entry::Vacant(entry) => entry.insert(effects.load_point_effect(assets, id)?),
            Entry::Occupied(entry) => entry.into_mut(),
        };
        Ok(entry.as_deref())
    }
}

impl FrontRuntime {
    pub(in crate::front) fn world_gm(&self) -> bool {
        i64::from(self.input.world.gm_level) >= self.content.profile.int("controls.gm_level").unwrap_or(1)
    }

    pub(in crate::front) fn social_party_contains(&self, id: EntityId) -> bool {
        self.world_entities
            .as_ref()
            .is_some_and(|world| world.targeting.party.contains(&id))
    }

    pub fn world_target(&self) -> Option<Selection> {
        let entities = self.world_entities.as_ref()?;
        entities.selected.map(Selection::Entity).or_else(|| {
            entities
                .targeting
                .object
                .map(|object| Selection::Object(object.id))
        })
    }

    pub fn world_auto_attack(&self) -> bool {
        self.world_entities
            .as_ref()
            .is_some_and(|entities| entities.targeting.attacking)
    }

    /// Returns the last rules for the active zone, falling back to its authored rules.
    pub fn world_zone_rules(&self) -> Option<ZoneRules> {
        Some(self.world_entities.as_ref()?.zone_rules(&self.content))
    }

    /// Evaluates WAR-006 for the local player and a known entity.
    pub fn world_hostile(&self, target: EntityId) -> bool {
        self.world_entities.as_ref().is_some_and(|world| {
            world.store.get(target).is_some_and(|entity| {
                world
                    .hostility(&self.content)
                    .hostile(&world.store, entity, &world.targeting.party)
            })
        })
    }

    pub(crate) fn bind_hostility_areas(&mut self, zone: u16, areas: &[cs_formats::zone::Area]) {
        if let Some(world) = &mut self.world_entities {
            world.bind_hostility_areas(zone, areas);
        }
    }

    pub fn world_cursor(&self) -> cs_formats::cursor::CursorState {
        self.cursor.state()
    }

    /// INP-062 hook for the party window to supply its display order once mounted.
    /// Include the local player when listed.
    pub fn set_world_party(&mut self, members: Vec<EntityId>) {
        if let Some(entities) = &mut self.world_entities {
            entities.targeting.party = members;
        }
    }

    pub(crate) fn select_party_target(&mut self, target: Option<EntityId>) {
        if self
            .world_controls
            .as_ref()
            .is_some_and(|controls| controls.mover.locks.casting)
        {
            return;
        }
        let Some(entities) = &mut self.world_entities else {
            return;
        };
        let selection = target
            .filter(|&id| {
                entities
                    .store
                    .get(id)
                    .is_some_and(|entity| entity.life == Life::Alive && !entity.hidden_enemy())
            })
            .map(Selection::Entity);
        let mut effects = Effects::default();
        entities.select(selection, &mut effects);
        for message in effects.messages {
            self.send_input(message);
        }
        self.cursor.set_auto_attack(self.world_auto_attack());
        self.update_target_bar(true);
    }

    /// Main casts can reserve targeting while their request or cast is active.
    pub fn set_main_cast_pending(&mut self, active: bool) {
        if let Some(controls) = &mut self.world_controls {
            controls.mover.locks.casting = active;
        }
    }

    pub fn aim_at_ground(&mut self, effect: Option<u32>, radius: f32) {
        if radius.is_finite()
            && radius >= 0.0
            && let Some(entities) = &mut self.world_entities
        {
            let effect = effect
                .filter(|&id| id != 0)
                .unwrap_or_else(|| self.content.profile.int("aim.marker_effect").unwrap_or_default() as u32);
            entities.targeting.aim = Some(GroundAim {
                effect,
                radius,
                point: None,
                fixed_at: None,
            });
            self.input.world.ground_aiming = true;
        }
    }

    pub fn ground_aim(&self) -> Option<GroundAim> {
        self.world_entities.as_ref()?.targeting.aim
    }

    /// Drives the fixed frame for a headless host with synthetic ground.
    pub fn step_world(&mut self, world: &impl MovementWorld, size: PixelSize) -> Option<MoveMarker> {
        let marker = self.step_world_with_picks(world, &mut NoScene, size, None);
        self.advance_skill_casts();
        self.advance_skill_landings();
        marker
    }

    /// Steps input against the same geometry used for the displayed frame.
    pub fn step_world_with_picks(
        &mut self,
        world: &impl MovementWorld,
        scene: &mut impl PickScene,
        size: PixelSize,
        displayed_camera: Option<&Camera>,
    ) -> Option<MoveMarker> {
        if self.screen != Screen::World
            || self.pending_screen.is_some()
            || !self.world_connected
            || self.arena_lobby_active()
        {
            return None;
        }
        let zone = self.world_controls.as_ref()?.zone();
        self.ground_world_placement(u32::from(zone), world, false);
        if self.world_controls.as_ref()?.mover.placement_pending() {
            return None;
        }
        self.advance_familiar_casts(world, scene);
        self.advance_skill_checks(world, scene);
        let gm = self.world_gm();
        let merchant = self.merchant_own_open();
        let room_holds_movement = self.social_room_movement();
        let used_room_title =
            self.click_social_room_title(self.input.frame.mouse.cursor, self.input.frame.mouse.left.double);
        let mut contacts = world.characters().to_vec();
        let mut entity_contacts = Vec::new();
        let controls = self.world_controls.as_mut()?;
        controls.mover.locks.merchant = merchant;
        if let Some(entities) = &mut self.world_entities {
            let store = &mut entities.store;
            store.advance_with_corpse_ground(
                self.time.now,
                self.time.dt,
                |position| world.entity_ground(position),
                |position| world.corpse_ground(position),
            );
            if entities.prune_selection() | entities.prune_corpse_selection(&self.content.profile) {
                controls.stop_chase();
            }
            let store = &entities.store;
            if let Some(own) = store.own_entity() {
                controls.body.height = own.traits.height;
                controls.body.radius = own.traits.radius;
                controls.body.turns = own.traits.turns;
                controls.mover.locks.changing_posture = own.posture_transition();
            }
            let hostility = entities.hostility(&self.content);
            controls.set_follow_positions(store.remote().filter_map(|entity| {
                (entity.kind.is_character() && entity.life == Life::Alive && !entity.hidden_enemy())
                    .then_some((entity.id, entity.motion.displayed.position))
            }));
            entity_contacts.extend(store.remote().filter_map(|entity| {
                let mut contact = entity.contact()?;
                contact.hostile = hostility.hostile(store, entity, &entities.targeting.party);
                contact.walk_on = entity.traits.look.is_some_and(|look| {
                    self.content
                        .tables
                        .get("looks")
                        .and_then(|table| table.get(look))
                        .and_then(|row| row.get("walk_on"))
                        == Some(Value::Bool(true))
                });
                let triangles = if contact.walk_on || contact.platform {
                    scene.collision_triangles(entity, self.time.now)
                } else {
                    Vec::new()
                };
                Some((contact, triangles))
            }));
        }
        contacts.extend(entity_contacts.iter().map(|(contact, triangles)| {
            cs_world::movement::CharacterContact {
                triangles,
                ..*contact
            }
        }));
        let world = EntityGeometry { world, contacts };
        let setting = "state.camera_view";
        if !controls.view_loaded && self.settings.store.character_ready() {
            if !controls.view_dirty {
                let saved = self.settings.value(setting).and_then(toml::Value::as_str);
                controls.camera.restore_view(&self.content.profile, saved);
            }
            controls.view_loaded = true;
        }
        let old_view = controls.camera.view();
        let mut input = std::mem::take(&mut self.input.frame);
        if merchant {
            input.mouse.right = Default::default();
            input.mouse.drag_delta = [0.0; 2];
        }
        if used_room_title || room_holds_movement {
            input.mouse.left = Default::default();
        }
        if room_holds_movement {
            // The room holds the movement keys as released (CSS-134), not behind a gate.
            input.movement = None;
            input.actions.retain(|action| {
                !matches!(
                    action.as_str(),
                    "move_forward" | "move_back" | "auto_run" | "auto_attack" | "sit"
                )
            });
        }
        let mut camera = cs_engine::scene::camera::Camera::default();
        let camera = displayed_camera.unwrap_or_else(|| {
            controls.build_camera(&world, &self.content.profile, None, &mut camera);
            &camera
        });
        let ray = input
            .mouse
            .cursor
            .and_then(|cursor| cursor_ray(camera, cursor, size));
        let entities = self.world_entities.as_mut()?;
        let areas = entities.hostility_areas.clone();
        let clan_relations = entities.clan_relations.clone();
        let rules = Rules {
            content: &self.content,
            zone: entities.zone(),
            nation: controls.body.nation,
            hide_other_characters: entities.hide_other_characters,
            hostility: Hostility::new(
                &self.content,
                entities.zone(),
                entities.zone_rules(&self.content),
                areas.as_deref().unwrap_or_default(),
            )
            .with_relations(&clan_relations),
        };
        if !self.input.world.ground_aiming {
            entities.targeting.aim = None;
        }
        let control = [KeyCode::ControlLeft, KeyCode::ControlRight]
            .into_iter()
            .any(|key| self.input.keys.code(key).down);
        let loss_line = entities.targeting.take_loss_line();
        let mut effects = entities.target_input(
            scene,
            &world,
            &rules,
            controls,
            Input {
                routed: &input,
                control,
                time: self.time,
                ray,
                ground_ray: ray.map(|ray| near_ray(camera, ray)),
            },
        );
        if loss_line {
            effects.lines.push(("attack_stop", None));
        }
        let left = input.mouse.left;
        if effects.suppress_left {
            input.mouse.left = cs_ui::input::MouseButtonState {
                release: left.release,
                ..Default::default()
            };
        }
        if room_holds_movement {
            entities.targeting.stop(&mut effects);
            controls.stop_chase();
            controls.stop_click_move();
        }
        if entities.targeting.attack_sent.is_some() {
            entities.update_attack(controls, &rules, scene, self.time.now, &mut effects);
        }
        let movement_held = self.nqp.movement_held(self.time.now);
        if movement_held {
            controls.stop_chase();
        } else {
            entities.update_approach(controls, &rules, scene, self.time.now);
        }
        controls.refresh_follow_distance(|id| {
            let target = entities.store.get(id)?;
            Some(entities.attack_distance(target, scene, &rules))
        });
        let movement_input = if movement_held { None } else { Some(&input) };
        let empty_input = Default::default();
        let result = controls.step(
            &world,
            &self.content.profile,
            movement_input.unwrap_or(&empty_input),
            self.time,
            size,
            gm,
        );
        input.mouse.left = left;
        self.input.frame = input;
        self.player.as_mut()?.sync_placement(controls, Some(entities));
        if result.cancel_auto_attack {
            entities.targeting.stop(&mut effects);
            controls.stop_chase();
        }
        if let Some(id) = result.reached_follow_target
            && Some(id) == entities.selected
            && !entities.targeting.attacking
            && let Some(target) = entities.store.get(id)
            && entities.attackable(
                target,
                controls,
                &rules,
                entities.attack_distance(target, scene, &rules),
                false,
            )
        {
            entities.attack(controls, &rules, scene, self.time.now, &mut effects);
        }
        let attackable = entities.update_attack(controls, &rules, scene, self.time.now, &mut effects);
        if attackable {
            entities.store.predict_own_swing(self.time.now);
        }
        let view = controls.camera.view();
        self.input.world.free_camera = controls.camera.is_free();
        controls.view_dirty |= view != old_view;
        if controls.view_dirty && self.settings.store.can_change(setting) {
            match self
                .settings
                .store
                .commit(setting, toml::Value::String(view.name().into()))
            {
                Ok(_) => controls.view_dirty = false,
                Err(error) => tracing::warn!(%error, "camera view was not saved"),
            }
        }
        self.project_social_room_titles(camera, size);
        if result.merchant_question || effects.merchant_question {
            self.merchant_movement_question();
        }
        self.update_hud_location();
        if result.close_move_windows || effects.close_move_windows {
            self.close_social_menu();
            let windows: Vec<_> = self
                .ui
                .windows
                .visible()
                .filter_map(|(id, window)| window.has_style(WindowStyle::HideOnMove).then_some(id))
                .collect();
            for window in windows {
                self.ui.windows.hide(window);
            }
            self.close_hidden_npc_items();
            self.refresh_merchants();
        }
        if result.close_loot
            && let Some(hud) = &mut self.hud
        {
            hud.items
                .npc_windows
                .loot
                .close(&mut hud.items.core, &mut self.ui.windows, &hud.item_windows);
        }
        for message in result.messages {
            self.skill_movement(&message);
            if matches!(message, ClientMessage::Target { target: None })
                && let Some(entities) = &mut self.world_entities
            {
                entities.targeting.stop(&mut effects);
                entities.targeting.object = None;
            }
            self.send_input(message);
        }
        for message in effects.messages {
            if let ClientMessage::ObjectUse { event_id } = message
                && let Some(object) = self
                    .world_entities
                    .as_ref()
                    .and_then(|entities| entities.targeting.object)
                && event_id == object.id
                && self.nqp_confirm_object(event_id, object.kind)
            {
                continue;
            }
            self.send_input(message);
        }
        for (role, entity) in effects.lines {
            if let Some(line) = cs_profile::engine::controls::message(&self.content.profile, role) {
                let name = entity
                    .and_then(|id| self.world_entities.as_ref()?.store.get(id))
                    .map(|entity| self.content.entity_name(&self.options.language, entity));
                let args = name.as_deref().map(|name| [("name", FormatValue::Text(name))]);
                let text = self.content.format(
                    &self.options.language,
                    &line.text,
                    args.as_ref().map_or(&[], |args| &args[..]),
                );
                self.hud_line(text, line.colour);
            }
        }
        if let Some((text, colour)) = effects.object_far {
            let text = self.content.format(&self.options.language, &text, &[]);
            self.hud_line(text, colour);
        }
        if let Some(window) = effects.window {
            self.toggle_target_window(window);
        }
        if let Some(id) = effects.confirm {
            self.close_box("controls.interact");
            self.post_resolved_box(PostedBox {
                role: "controls.interact".into(),
                text_id: id.clone(),
                text: self.content.format(&self.options.language, &id, &[]),
                title_id: None,
                title: None,
                style: MessageStyle::YesNo,
                behaviour: MessageBehaviour::None,
            });
        }
        self.cursor.set_auto_attack(self.world_auto_attack());
        if self.ground_aim().is_some_and(|aim| aim.fixed_at.is_some()) {
            self.cursor.set_targeting(false);
        }
        self.advance_skill_checks(&world, scene);
        self.update_target_bar(true);
        if let Some(entities) = &mut self.world_entities {
            entities.judge_stances(&self.content);
        }
        effects
            .marker
            .or(result.marker)
            .filter(|_| !self.input.world.ground_aiming)
    }

    fn toggle_target_window(&mut self, name: &str) {
        if name == "player_menu" {
            let target = self.world_target().and_then(|selection| match selection {
                Selection::Entity(id) => Some(id),
                _ => None,
            });
            if !self.merchant_right_press(target) {
                self.toggle_social_player_menu();
            }
            return;
        }
        if name == "companion_commands" {
            self.toggle_companion_commands();
            return;
        }
        if self
            .ui
            .windows
            .named_window(name)
            .and_then(|id| self.ui.windows.window(id))
            .is_some_and(|window| window.visible())
        {
            self.close_window(name);
        } else {
            self.open_window(name, true, false);
        }
    }

    fn send_input(&mut self, message: ClientMessage) {
        if let Err(error) = self.send_world(message) {
            tracing::warn!(%error, "world input send failed");
        }
    }

    pub(in crate::front) fn answer_interact(&mut self, answer: cs_ui::BoxAnswer) {
        let target = self.world_entities.as_mut().and_then(|entities| {
            entities.targeting.confirmation.take().filter(|id| {
                entities.selected == Some(*id)
                    && entities
                        .store
                        .get(*id)
                        .is_some_and(|entity| entity.life == cs_world::entities::Life::Alive)
            })
        });
        if answer == cs_ui::BoxAnswer::Yes
            && let Some(target) = target
        {
            self.send_input(ClientMessage::Interact { target });
        }
    }

    pub(in crate::front) fn update_target_bar(&mut self, poll: bool) {
        let (Some(hud), Some(entities), Some(player)) = (&mut self.hud, &self.world_entities, &self.player)
        else {
            return;
        };
        let requests = hud.target_frame(
            &mut self.ui.windows,
            HudText {
                profile: &self.content.profile,
                catalog: &self.content.strings,
                language: &self.options.language,
            },
            TargetView {
                selected: entities.selected,
                object: entities.targeting.object,
                store: &entities.store,
                party: &entities.targeting.party,
                rules: Rules {
                    content: &self.content,
                    zone: player.zone,
                    nation: player.character.summary.nation,
                    hide_other_characters: entities.hide_other_characters,
                    hostility: entities.hostility(&self.content),
                },
                hidden: self.input.hud_hidden(),
            },
            self.time.now,
            poll,
        );
        if poll {
            for request in requests {
                self.send_input(request);
            }
        }
    }
}

pub(in crate::front) struct RenderedPicks<'a> {
    pub entities: &'a mut EntityScene,
    pub scene: &'a cs_engine::scene::WorldScene,
    pub camera: &'a cs_engine::scene::camera::Camera,
}

impl PickScene for RenderedPicks<'_> {
    fn character(
        &mut self,
        entity: &cs_world::entities::Entity,
        ray: cs_world::collision::Ray,
        precise: bool,
    ) -> Option<PickHits> {
        self.entities
            .with_pick_geometry(entity, |geometry| model_hits(geometry, ray, precise))
            .or_else(|| {
                let bounds = self.entities.unloaded_pick_bounds(entity)?;
                let t = ray_box(ray.origin, ray.direction, bounds)?;
                Some(PickHits {
                    bounds: Some(ray.origin + t * ray.direction),
                    base_only: true,
                    ..Default::default()
                })
            })
    }

    fn bundle_shape(&self, entity: &Entity, ray: Ray) -> Option<Vec3> {
        self.entities.bundle_shape_hit(entity, ray)
    }

    fn collision_triangles(&mut self, entity: &Entity, now: f64) -> Vec<[Vec3; 3]> {
        self.entities
            .with_collision_geometry(entity, now, |part, palette, model| {
                part_triangles(part, 0, palette, model).collect()
            })
            .unwrap_or_default()
    }

    fn radius(&self, entity: &cs_world::entities::Entity) -> Option<f32> {
        self.entities.radius(entity)
    }

    fn object(
        &self,
        ray: cs_world::collision::Ray,
        event: Option<u32>,
        events_only: bool,
    ) -> Option<EventObjectHit> {
        let ray = if ray.origin == self.camera.eye() {
            near_ray(self.camera, ray)
        } else {
            ray
        };
        pick_object(self.scene.zone_objects(), ray, event, events_only)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct EventObject {
    pub id: u32,
    pub kind: u16,
    pub nation: u8,
    pub position: Vec3,
    pub size: Vec3,
    pub radius: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct EventObjectHit {
    pub point: Vec3,
    pub object: EventObject,
}

fn object_target(object: &cs_world::zone::PlacedObject<'_>) -> EventObject {
    let placement = object.placement();
    let bounds = object.shape_bounds();
    let [x, y, z] = bounds.min;
    let [a, b, c] = bounds.max;
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    let root = object.root_matrix();
    for xx in [x, a] {
        for yy in [y, b] {
            for zz in [z, c] {
                let position = root.transform_point3(Vec3::new(xx, yy, zz));
                min = min.min(position);
                max = max.max(position);
            }
        }
    }
    EventObject {
        id: placement.event_id,
        kind: placement.event_kind,
        nation: placement.nation,
        position: placement.position.into(),
        size: max - min,
        radius: object.bounding_radius(),
    }
}

/// Picks the nearest visible ZON-048 face. A linked entity can restrict the
/// query to its event ID.
fn pick_object(
    objects: &ZoneObjects<'_>,
    ray: cs_world::collision::Ray,
    event: Option<u32>,
    events_only: bool,
) -> Option<EventObjectHit> {
    use cs_world::collision::FaceTest;

    let mut nearest = None;
    let mut distance = f64::INFINITY;
    for &index in objects.drawable_indices() {
        let Some(object) = objects.placements().objects().get(index) else {
            continue;
        };
        let id = object.placement().event_id;
        if !object.is_visible() || events_only && id == 0 || event.is_some_and(|event| event != id) {
            continue;
        }
        objects.for_each_object_triangle(index, |vertices, two_sided| {
            let face = if two_sided {
                FaceTest::TwoSided
            } else {
                FaceTest::Front
            };
            if let Some(hit) = ray
                .hit(vertices, face, 0.0)
                .filter(|hit| hit.t > 0.0 && hit.t < distance)
            {
                distance = hit.t;
                nearest = Some(EventObjectHit {
                    point: hit.point,
                    object: object_target(object),
                });
            }
        });
    }
    nearest
}

pub(crate) fn event_object(objects: &ZoneObjects<'_>, event: u32) -> Option<EventObject> {
    objects
        .placements()
        .objects()
        .iter()
        .find(|object| object.is_visible() && object.placement().event_id == event)
        .map(object_target)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod attack_distance_tests {
    use super::*;
    use crate::{
        session::messages::{CharState, EquippedItem, SocialTag, SpawnPlayer, Standing},
        world::controls::Entry,
    };
    use cs_formats::table::{NoResolver, RowInput, Schema, Table, TableBuilder};
    use cs_profile::{
        MANIFEST_ID, MemorySource,
        engine::{engine_tables, profile_schema},
    };
    use cs_world::{collision::Hit, movement::Mode};

    const TARGET: EntityId = 2;
    const TARGET_POSITION: Vec3 = Vec3::new(0.0, 0.0, 6.25);
    const SERVER_LIMIT: f32 = 1.75;
    const MODEL_DISTANCE: f32 = 4.0;

    struct ModelRadii;

    impl PickScene for ModelRadii {
        fn character(&mut self, entity: &Entity, _: Ray, _: bool) -> Option<PickHits> {
            Some(PickHits {
                bounds: Some(entity.motion.displayed.position),
                ..PickHits::default()
            })
        }

        fn radius(&self, _: &Entity) -> Option<f32> {
            Some(3.0)
        }

        fn object(&self, _: Ray, _: Option<u32>, _: bool) -> Option<EventObjectHit> {
            None
        }
    }

    struct FlatGround;

    impl MovementWorld for FlatGround {
        fn inside(&self, _: Vec2) -> bool {
            true
        }

        fn terrain_height(&self, _: Vec2) -> Option<f32> {
            Some(0.0)
        }

        fn terrain_allows(&self, _: Vec2, _: Vec2) -> bool {
            true
        }

        fn surface(&self, _: Vec2, _: f32) -> Option<Hit> {
            None
        }

        fn probe(&self, _: Vec3, _: Vec3, _: f32, _: Option<f32>) -> Option<Hit> {
            None
        }
    }

    fn fixture() -> (FrontContent, WorldEntities) {
        let tables = engine_tables().unwrap();
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name = 'reach-test'\nversion = '1.0.0'\nprofile_api = '1.2'\n[parts]\nvalues = ['combat']",
            )
            .with(
                "profile/combat.toml",
                "radius_share = 0.25\nplayer_radius = 1.5\nreach_slack = 0.375\napproach_margin = 0.125",
            );
        let profile = Profile::load(&source, &profile_schema().unwrap(), &tables).unwrap();
        let mut content = FrontContent::empty(profile).unwrap();
        let mut templates = TableBuilder::new(tables.get(NPC_TEMPLATES).unwrap());
        assert!(templates.push_row(RowInput::new(()).with("id", 1u32).with("body_radius", 0.5f32)));
        content.tables.insert(
            NPC_TEMPLATES.into(),
            Table::from_bytes(templates.finish(&NoResolver).unwrap().bytes()).unwrap(),
        );
        let schema = Schema::from_toml(
            "[[column]]\nname = 'id'\ntype = 'u32'\nkey = true\n\
            [[column]]\nname = 'category'\ntype = 'enum'\nvalues = ['weapon']\n\
            [[column]]\nname = 'reach'\ntype = 'f32'",
        )
        .unwrap();
        let mut weapons = TableBuilder::new(&schema);
        assert!(
            weapons.push_row(
                RowInput::new(())
                    .with("id", 1u32)
                    .with("category", "weapon")
                    .with("reach", 1.0f32)
            )
        );
        content.tables.insert(
            items::ITEMS.into(),
            Table::from_bytes(weapons.finish(&NoResolver).unwrap().bytes()).unwrap(),
        );
        let mut world = WorldEntities::new(&content.profile, 1);
        assert!(world.observe(
            &ServerMessage::EnterWorld {
                zone: 1,
                position: [0.0; 3],
                heading: 0.0,
                character: Box::new(CharState {
                    id: 1,
                    name: "Tester".into(),
                    nation: 1,
                    race: 1,
                    class: 1,
                    level: 1,
                    zone: 1,
                    appearance: vec![],
                    equipment: vec![EquippedItem {
                        slot: items::DEFAULT_RIGHT_HAND,
                        item: 1
                    }],
                    hp: 100,
                    hp_max: 100,
                    mp: 0,
                    mp_max: 0,
                    stats: vec![],
                    experience: 0,
                    experience_next: 0,
                    flags: 0,
                    social: None,
                }),
                tick: 0,
                tick_rate: 20,
                time_of_day: 12.0,
                entity: 1,
            },
            &content,
            0.0
        ));
        (content, world)
    }

    fn spawn_target(
        world: &mut WorldEntities,
        content: &FrontContent,
        kind: EntityKind,
        nation: u8,
        reach_radius: Option<f32>,
    ) {
        spawn_target_at(world, content, kind, nation, reach_radius, TARGET_POSITION);
    }

    fn spawn_target_at(
        world: &mut WorldEntities,
        content: &FrontContent,
        kind: EntityKind,
        nation: u8,
        reach_radius: Option<f32>,
        position: Vec3,
    ) {
        let player = kind == EntityKind::Player;
        assert!(world.observe(
            &ServerMessage::EntitySpawn {
                id: TARGET,
                kind,
                template: 1,
                name: String::new(),
                position: position.to_array(),
                heading: 0.0,
                nation,
                level: 1,
                hp_pct: 100,
                state: 0,
                appearance: vec![],
                equipment: vec![],
                zone_object: None,
                form: None,
                player: player.then_some(SpawnPlayer { race: 1, class: 1 }),
                wear: None,
                social: player.then_some(SocialTag {
                    clan: None,
                    mark: 0,
                    room: None
                }),
                // WAR-106 sets bits 3 and 4 for an explicitly hostile player.
                standing: player.then_some(Standing {
                    title: 0,
                    flags: 0b11000
                }),
                companion: None,
                reach_radius,
                arrival: None,
                npc_type: None,
            },
            content,
            0.0
        ));
    }

    fn rules(content: &FrontContent) -> Rules<'_> {
        Rules {
            content,
            zone: 1,
            nation: 1,
            hide_other_characters: false,
            hostility: Hostility::new(content, 1, ZoneRules::default(), &[]),
        }
    }

    #[test]
    fn t_tst_044_chase_and_attack_use_the_server_reach_limit() {
        let (content, mut world) = fixture();
        spawn_target(&mut world, &content, EntityKind::Monster, 2, Some(0.5));
        let rules = rules(&content);
        let target = world.store.get(TARGET).unwrap();
        // The model rule gives 4 m. The server limit is 0.25 × (1.5 + 0.5) + 1 + 0.375 - 0.125.
        assert_eq!(world.attack_distance(target, &ModelRadii, &rules), SERVER_LIMIT);

        let mut controls = WorldControls::new(
            &content.profile,
            Entry {
                zone: 1,
                position: [0.0; 3],
                heading: 0.0,
                tick: 0,
                tick_rate: 20,
                nation: 1,
            },
            0.0,
            None,
        );
        controls.set_entity_contacts(std::iter::once((TARGET, target.contact().unwrap())));
        let mut effects = Effects::default();
        world.left_press(
            &mut ModelRadii,
            &rules,
            &mut controls,
            Ray {
                origin: Vec3::ZERO,
                direction: Vec3::Z,
            },
            true,
            true,
            false,
            0.0,
            &mut effects,
        );
        assert_eq!(effects.messages, [ClientMessage::Target { target: Some(TARGET) }]);
        effects.messages.clear();
        let mut reached = None;
        for number in 1..=128 {
            let now = number as f64 / 64.0;
            world.update_approach(&mut controls, &rules, &ModelRadii, now);
            let result = controls.step(
                &FlatGround,
                &content.profile,
                &RoutedInput::default(),
                FrameTime {
                    number,
                    now,
                    dt: 1.0 / 64.0,
                    clamped: false,
                    fixed: true,
                },
                PixelSize {
                    width: 800,
                    height: 600,
                },
                false,
            );
            if result.reached_follow_target.is_some() {
                reached = result.reached_follow_target;
                world.attack(&mut controls, &rules, &ModelRadii, now, &mut effects);
                world.update_attack(&controls, &rules, &ModelRadii, now, &mut effects);
                break;
            }
            assert!(effects.messages.is_empty());
        }
        assert_eq!(reached, Some(TARGET));
        assert_eq!(controls.mover.mode, Mode::Stopped);
        let distance = horizontal(controls.mover.position, TARGET_POSITION);
        assert!(
            distance <= SERVER_LIMIT && distance > SERVER_LIMIT - 0.08,
            "stopped at {distance} m"
        );
        assert_eq!(effects.messages, [ClientMessage::AttackStart { target: TARGET }]);

        controls.mover.position = TARGET_POSITION - Vec3::Z * 2.0;
        world.update_attack(&controls, &rules, &ModelRadii, 2.5, &mut effects);
        assert_eq!(effects.messages.last(), Some(&ClientMessage::AttackStop));
    }

    // AUD-052: battle music starts when the player turns on auto-attack against a target, as well
    // as at a qualifying cast; facing a target that cannot be fought starts nothing.
    #[test]
    fn t_aud_052_turning_on_auto_attack_starts_battle_music() {
        let (content, mut world) = fixture();
        let rules = rules(&content);
        let mut controls = WorldControls::new(
            &content.profile,
            Entry {
                zone: 1,
                position: [0.0; 3],
                heading: 0.0,
                tick: 0,
                tick_rate: 20,
                nation: 1,
            },
            0.0,
            None,
        );
        let mut effects = Effects::default();
        spawn_target(&mut world, &content, EntityKind::Npc, 1, None);
        world.select(Some(Selection::Entity(TARGET)), &mut effects);
        world.attack(&mut controls, &rules, &ModelRadii, 0.0, &mut effects);
        assert!(!world.targeting.attacking);
        assert_eq!(world.take_battle_trigger(), None, "a friendly NPC");

        spawn_target(&mut world, &content, EntityKind::Monster, 2, None);
        world.select(Some(Selection::Entity(TARGET)), &mut effects);
        world.attack(&mut controls, &rules, &ModelRadii, 0.0, &mut effects);
        assert!(world.targeting.attacking);
        assert_eq!(
            world.take_battle_trigger(),
            Some(BattleTrigger::AutoAttackStarted)
        );
        assert_eq!(world.take_battle_trigger(), None, "once per switch-on");
        world.attack(&mut controls, &rules, &ModelRadii, 0.5, &mut effects);
        assert_eq!(world.take_battle_trigger(), None, "already attacking");

        world.targeting.stop(&mut effects);
        world.skills.battle_music = true;
        assert_eq!(
            world.take_battle_trigger(),
            Some(BattleTrigger::SkillFired {
                affects_enemies: true,
                no_battle_music: false,
            })
        );
        world.attack(&mut controls, &rules, &ModelRadii, 1.0, &mut effects);
        assert_eq!(
            world.take_battle_trigger(),
            Some(BattleTrigger::AutoAttackStarted)
        );
    }

    #[test]
    fn q_1562_the_approach_reaches_a_high_ledge_at_horizontal_reach_and_the_attackable_test_stays_horizontal()
    {
        let (content, mut world) = fixture();
        // On a ledge 20 m above the ground the player runs on.
        let raised = TARGET_POSITION + Vec3::Y * 20.0;
        spawn_target_at(&mut world, &content, EntityKind::Monster, 2, Some(0.5), raised);
        let rules = rules(&content);
        let target = world.store.get(TARGET).unwrap();
        assert_eq!(target.motion.displayed.position, raised);
        let mut controls = WorldControls::new(
            &content.profile,
            Entry {
                zone: 1,
                position: [0.0; 3],
                heading: 0.0,
                tick: 0,
                tick_rate: 20,
                nation: 1,
            },
            0.0,
            None,
        );
        controls.set_entity_contacts(std::iter::once((TARGET, target.contact().unwrap())));
        let mut effects = Effects::default();
        world.left_press(
            &mut ModelRadii,
            &rules,
            &mut controls,
            Ray {
                origin: Vec3::ZERO,
                direction: Vec3::Z,
            },
            true,
            true,
            false,
            0.0,
            &mut effects,
        );
        effects.messages.clear();
        let mut reached = None;
        for number in 1..=128 {
            let now = number as f64 / 64.0;
            world.update_approach(&mut controls, &rules, &ModelRadii, now);
            let result = controls.step(
                &FlatGround,
                &content.profile,
                &RoutedInput::default(),
                FrameTime {
                    number,
                    now,
                    dt: 1.0 / 64.0,
                    clamped: false,
                    fixed: true,
                },
                PixelSize {
                    width: 800,
                    height: 600,
                },
                false,
            );
            if result.reached_follow_target.is_some() {
                reached = result.reached_follow_target;
                world.attack(&mut controls, &rules, &ModelRadii, now, &mut effects);
                world.update_attack(&controls, &rules, &ModelRadii, now, &mut effects);
                break;
            }
        }
        assert_eq!(reached, Some(TARGET));
        assert_eq!(controls.mover.mode, Mode::Stopped);
        // The arrival is horizontal, like the attackable test (Q-1295, Q-1562): at the 1.75 m
        // reach across, though about 20 m away in 3-D.
        let across = horizontal(controls.mover.position, raised);
        assert!(
            across <= SERVER_LIMIT && across > SERVER_LIMIT - 0.08,
            "stopped {across} m away across"
        );
        assert!(controls.mover.position.distance(raised) > 19.0);
        assert_eq!(effects.messages, [ClientMessage::AttackStart { target: TARGET }]);

        // The attackable test stays horizontal: 1.7 m across and 1 m below is attackable,
        // though nearly 2 m away in 3-D, and stays so when the 3-D distance alone grows.
        effects.messages.clear();
        controls.mover.position = raised - Vec3::new(0.0, 1.0, 1.7);
        world.update_attack(&controls, &rules, &ModelRadii, 3.0, &mut effects);
        controls.mover.position.y -= 5.0;
        world.update_attack(&controls, &rules, &ModelRadii, 3.5, &mut effects);
        assert!(effects.messages.is_empty(), "{:?}", effects.messages);
        controls.mover.position = raised - Vec3::new(0.0, 1.0, 1.8);
        world.update_attack(&controls, &rules, &ModelRadii, 4.0, &mut effects);
        assert_eq!(effects.messages, [ClientMessage::AttackStop]);
    }

    #[test]
    fn t_tst_044_clamps_a_scripted_attack_distance() {
        use cs_script::{HostOptions, ScriptHost, Side, profile::engine_signatures};
        use std::sync::{Arc, Mutex};

        let (mut content, mut world) = fixture();
        let host = ScriptHost::load(
            &[(
                "reach.luau",
                "return { attack_distance = function(attacker, target) return 7 end }",
            )],
            engine_signatures().unwrap(),
            HostOptions::default().with_side(Side::Client),
        )
        .unwrap();
        content.set_skill_rule_host(Some(Arc::new(Mutex::new(host))));
        let rules = rules(&content);
        spawn_target(&mut world, &content, EntityKind::Npc, 2, Some(0.5));
        assert_eq!(
            world.attack_distance(world.store.get(TARGET).unwrap(), &ModelRadii, &rules),
            SERVER_LIMIT
        );
    }

    #[test]
    fn t_tst_044_keeps_the_model_distance_for_players() {
        let (content, mut world) = fixture();
        // Supply a radius in the synthetic spawn to exercise the player-kind guard.
        spawn_target(&mut world, &content, EntityKind::Player, 2, Some(0.5));
        let rules = rules(&content);
        let target = world.store.get(TARGET).unwrap();
        assert!(rules.combat_target(&world.store, target, &[]));
        assert_eq!(world.attack_distance(target, &ModelRadii, &rules), MODEL_DISTANCE);
    }

    #[test]
    fn t_tst_044_falls_back_to_the_server_player_radius_without_a_reach_radius() {
        let (content, mut world) = fixture();
        spawn_target(&mut world, &content, EntityKind::Monster, 2, None);
        assert_eq!(
            world.attack_distance(world.store.get(TARGET).unwrap(), &ModelRadii, &rules(&content)),
            2.0
        );
    }

    #[test]
    fn t_tst_044_keeps_the_model_distance_for_non_hostile_npcs() {
        let (content, mut world) = fixture();
        spawn_target(&mut world, &content, EntityKind::Npc, 1, Some(0.5));
        assert_eq!(
            world.attack_distance(world.store.get(TARGET).unwrap(), &ModelRadii, &rules(&content)),
            MODEL_DISTANCE
        );
    }

    #[test]
    fn displayed_hands_and_siege_follow_the_active_form() {
        let tables = cs_profile::engine::engine_tables().unwrap();
        let mut builder = TableBuilder::new(tables.get("forms").unwrap());
        for (id, keep, siege) in [
            (1u32, false, None),
            (2, false, Some(true)),
            (3, true, Some(false)),
        ] {
            let mut row = RowInput::new(());
            row.push("id", id, None);
            row.push("keep_animations", keep, None);
            row.push("right_hand", 7u32, None);
            if let Some(siege) = siege {
                row.push("siege", siege, None);
            }
            assert!(builder.push_row(row));
        }
        let compiled = builder.finish(&NoResolver).unwrap();
        let forms = cs_formats::table::Table::from_bytes(compiled.bytes()).unwrap();
        let inventory = [Some(11), Some(12)];
        assert_eq!(attack_form_hands(None, inventory), (inventory, false));
        assert_eq!(
            attack_form_hands(forms.get(1u32), inventory),
            ([Some(7), None], false)
        );
        assert_eq!(
            attack_form_hands(forms.get(2u32), inventory),
            ([Some(7), None], true)
        );
        assert_eq!(attack_form_hands(forms.get(3u32), inventory), (inventory, false));
    }

    #[test]
    fn forms_siege_requires_a_boolean() {
        let tables = cs_profile::engine::engine_tables().unwrap();
        let mut builder = TableBuilder::new(tables.get("forms").unwrap());
        let mut row = RowInput::new(());
        row.push("id", 1u32, None);
        row.push("siege", "maybe", None);
        assert!(!builder.push_row(row));
    }
}

/// Q-1573: a left press INP-040 ignores under `move_forward` begins a hold that steers once the key
/// is released (INP-040, INP-076, INP-082; T-INP-08). Each frame runs the press handling, masks
/// the left button as the world frame does when it is suppressed, then steps the controls.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod hold_steer_tests {
    use super::*;
    use crate::{session::messages::MoveMode as WireMode, world::controls::Entry};
    use cs_profile::{
        MANIFEST_ID, MemorySource,
        engine::{engine_tables, profile_schema},
    };
    use cs_ui::input::MouseButtonState;
    use cs_world::{
        collision::Hit,
        movement::{Mode, angle_delta},
    };

    struct NoCharacters;

    impl PickScene for NoCharacters {
        fn character(&mut self, _: &Entity, _: Ray, _: bool) -> Option<PickHits> {
            None
        }

        fn radius(&self, _: &Entity) -> Option<f32> {
            None
        }

        fn object(&self, _: Ray, _: Option<u32>, _: bool) -> Option<EventObjectHit> {
            None
        }
    }

    struct OpenGround;

    impl MovementWorld for OpenGround {
        fn inside(&self, _: Vec2) -> bool {
            true
        }

        fn terrain_height(&self, _: Vec2) -> Option<f32> {
            Some(0.0)
        }

        fn terrain_allows(&self, _: Vec2, _: Vec2) -> bool {
            true
        }

        fn surface(&self, _: Vec2, _: f32) -> Option<Hit> {
            None
        }

        fn probe(&self, _: Vec3, _: Vec3, _: f32, _: Option<f32>) -> Option<Hit> {
            None
        }
    }

    /// The cursor right of the screen's centre, over open ground ahead of the player.
    const CURSOR: CursorPosition = CursorPosition { x: 600.0, y: 300.0 };

    #[derive(Clone, Copy)]
    struct Left {
        press: bool,
        held: bool,
        release: bool,
    }

    const UP: Left = Left {
        press: false,
        held: false,
        release: false,
    };
    const PRESS: Left = Left {
        press: true,
        held: true,
        release: false,
    };
    const HELD: Left = Left {
        press: false,
        held: true,
        release: false,
    };
    const RELEASE: Left = Left {
        press: false,
        held: false,
        release: true,
    };

    struct Harness {
        content: FrontContent,
        entities: WorldEntities,
        controls: WorldControls,
        last: f64,
    }

    impl Harness {
        fn new(view: &str) -> Self {
            // Periodic reports 2 s apart, so a report within the test is a start, stop or mode change.
            let source = MemorySource::new()
                .with(
                    MANIFEST_ID,
                    "name = 'hold-test'\nversion = '1.0.0'\nprofile_api = '1.2'\n[parts]\nvalues = ['move']",
                )
                .with("profile/move.toml", "report_interval = 2.0");
            let profile =
                Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
            let content = FrontContent::empty(profile).unwrap();
            let entities = WorldEntities::new(&content.profile, 1);
            let controls = WorldControls::new(
                &content.profile,
                Entry {
                    zone: 1,
                    position: [0.0; 3],
                    heading: 0.0,
                    tick: 0,
                    tick_rate: 20,
                    nation: 1,
                },
                0.0,
                Some(view),
            );
            Self {
                content,
                entities,
                controls,
                last: 0.0,
            }
        }

        /// One frame; returns its `MoveInput` modes.
        fn frame(&mut self, now: f64, forward: bool, left: Left) -> Vec<WireMode> {
            let mut routed = RoutedInput {
                actions: if forward {
                    vec!["move_forward".into()]
                } else {
                    Vec::new()
                },
                world_handlers: true,
                ..RoutedInput::default()
            };
            routed.mouse.cursor = Some(CURSOR);
            routed.mouse.left.press = left.press;
            routed.mouse.left.held = left.held;
            routed.mouse.left.release = left.release;
            let time = FrameTime {
                number: (now * 100.0) as u64,
                now,
                dt: (now - self.last) as f32,
                clamped: false,
                fixed: true,
            };
            self.last = now;
            let rules = Rules {
                content: &self.content,
                zone: 1,
                nation: 1,
                hide_other_characters: false,
                hostility: Hostility::new(&self.content, 1, ZoneRules::default(), &[]),
            };
            let effects = self.entities.target_input(
                &mut NoCharacters,
                &OpenGround,
                &rules,
                &mut self.controls,
                Input {
                    routed: &routed,
                    control: false,
                    time,
                    ray: None,
                    ground_ray: None,
                },
            );
            if effects.suppress_left {
                routed.mouse.left = MouseButtonState {
                    release: left.release,
                    ..MouseButtonState::default()
                };
            }
            self.controls
                .step(
                    &OpenGround,
                    &self.content.profile,
                    &routed,
                    time,
                    PixelSize {
                        width: 800,
                        height: 600,
                    },
                    false,
                )
                .messages
                .into_iter()
                .filter_map(|message| match message {
                    ClientMessage::MoveInput { mode, .. } => Some(mode),
                    _ => None,
                })
                .collect()
        }
    }

    #[test]
    fn inp_082_a_hold_begun_under_move_forward_steers_when_it_is_released() {
        let mut test = Harness::new("orbit");
        assert_eq!(test.frame(0.05, true, UP), [WireMode::Run]);
        // INP-040: the press under `move_forward` is ignored; the key keeps walking.
        assert!(test.frame(0.10, true, PRESS).is_empty());
        assert!(test.frame(0.15, true, HELD).is_empty());
        assert!(test.controls.mover.destination.is_none());
        assert_eq!(test.controls.mover.heading, 0.0);

        // The release sends no stop: the hold steers from this frame, a start toward the cursor.
        assert_eq!(test.frame(0.20, false, HELD), [WireMode::Run]);
        let destination = test.controls.mover.destination.expect("steering to the cursor");
        let heading = test.controls.mover.heading;
        assert!(
            angle_delta(heading, 0.0).abs() > 0.1,
            "turned to the cursor: {heading}"
        );
        let to = destination - test.controls.mover.position;
        assert!(angle_delta(heading, to.x.atan2(to.z)).abs() < 0.01);
        for now in [0.25, 0.30, 0.35] {
            assert!(test.frame(now, false, HELD).is_empty(), "no stop while holding");
            assert_eq!(test.controls.mover.mode, Mode::Run);
            assert!(test.controls.mover.destination.is_some());
        }
    }

    #[test]
    fn inp_082_an_ignored_press_does_not_time_the_hold_and_a_release_keeps_the_time() {
        let mut test = Harness::new("orbit");
        // A press INP-060 handles at 0.02 s times the hold; its release keeps the time.
        assert_eq!(test.frame(0.02, false, PRESS), [WireMode::Run]);
        assert!(test.controls.mover.destination.is_some());
        test.frame(0.04, false, RELEASE);
        test.frame(0.06, true, UP);
        assert!(test.controls.mover.destination.is_none());
        // Ignored under `move_forward` at 0.08 s: it begins a hold but does not time it.
        assert!(test.frame(0.08, true, PRESS).is_empty());
        // 0.08 s after the handled press: not yet steering, and the release sends no stop.
        assert!(test.frame(0.10, false, HELD).is_empty());
        assert!(test.controls.mover.destination.is_none());
        assert_eq!(test.controls.mover.mode, Mode::Run);
        // 0.1 s after the handled press, only 0.04 s after the ignored one: steering starts.
        assert_eq!(test.frame(0.12, false, HELD), [WireMode::Run]);
        assert!(test.controls.mover.destination.is_some());
    }

    #[test]
    fn inp_082_a_press_ignored_under_a_movement_lock_times_the_hold() {
        let mut test = Harness::new("orbit");
        // A press INP-060 handles at 0.02 s; W at 0.06 s ends its travel.
        assert_eq!(test.frame(0.02, false, PRESS), [WireMode::Run]);
        test.frame(0.04, false, RELEASE);
        test.frame(0.06, true, UP);
        test.frame(0.07, false, UP);
        assert!(test.controls.mover.destination.is_none());
        // Stunned at 0.08 s: the press is ignored (INP-040), begins a hold and times it (Q-1577).
        test.controls.mover.locks.stunned = true;
        test.frame(0.08, false, PRESS);
        test.controls.mover.locks.stunned = false;
        // 0.10 s after the handled press, only 0.04 s after the locked one: no steering yet.
        test.frame(0.12, false, HELD);
        assert!(test.controls.mover.destination.is_none());
        // 0.1 s after the locked press: the hold steers.
        assert_eq!(test.frame(0.19, false, HELD), [WireMode::Run]);
        assert!(test.controls.mover.destination.is_some());
    }

    #[test]
    fn t_inp_08_without_click_to_move_the_hold_keeps_moving_along_the_facing() {
        let mut test = Harness::new("behind");
        assert_eq!(test.frame(0.05, true, UP), [WireMode::Run]);
        assert!(test.frame(0.10, true, PRESS).is_empty());
        let start = test.controls.mover.position;
        for now in [0.15, 0.20, 0.25, 0.30] {
            assert!(test.frame(now, false, HELD).is_empty(), "no stop, no steering");
            assert_eq!(test.controls.mover.mode, Mode::Run);
            assert!(test.controls.mover.destination.is_none());
            assert_eq!(test.controls.mover.heading, 0.0);
        }
        let moved = test.controls.mover.position - start;
        assert!(
            moved.z > 0.5 && moved.x.abs() < 1e-4,
            "along the facing: {moved:?}"
        );
    }
}

/// The input and combat audit (Q-1591 to Q-1613): presses under locks and held keys, loot range,
/// far objects and a target kept to its corpse.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod audit_tests {
    use super::*;
    use crate::{
        input::routing::MovementKeys,
        session::messages::{CharState, DespawnReason, MoveMode as WireMode},
        world::controls::Entry,
    };
    use cs_formats::table::{NoResolver, RowInput, Table, TableBuilder};
    use cs_profile::{
        MANIFEST_ID, MemorySource,
        engine::{engine_tables, profile_schema},
    };
    use cs_world::{collision::Hit, movement::Mode as Gait};

    const MONSTER: EntityId = 2;
    const BUNDLE: EntityId = 3;
    const RAY: Ray = Ray {
        origin: Vec3::new(0.0, 1.0, -5.0),
        direction: Vec3::Z,
    };
    const IN_REACH: Vec3 = Vec3::new(0.0, 0.0, 0.2);
    const NONE: MovementKeys = MovementKeys {
        forward: false,
        back: false,
        auto_run: false,
        gated: false,
        left: false,
    };

    /// Every character (when `characters`) and bundle is under the cursor at its own position.
    struct Picks {
        characters: bool,
        object: Option<EventObjectHit>,
    }

    fn everything() -> Picks {
        Picks {
            characters: true,
            object: None,
        }
    }

    impl PickScene for Picks {
        fn character(&mut self, entity: &Entity, _: Ray, _: bool) -> Option<PickHits> {
            let point = entity.motion.displayed.position;
            (self.characters || !entity.kind.is_character()).then_some(PickHits {
                bounds: Some(point),
                has_collision: true,
                collision: Some(point),
                detail: Some(point),
                base_only: false,
            })
        }

        fn radius(&self, _: &Entity) -> Option<f32> {
            Some(0.5)
        }

        fn object(&self, _: Ray, _: Option<u32>, _: bool) -> Option<EventObjectHit> {
            self.object
        }
    }

    struct Flat;

    impl MovementWorld for Flat {
        fn inside(&self, _: Vec2) -> bool {
            true
        }

        fn terrain_height(&self, _: Vec2) -> Option<f32> {
            Some(0.0)
        }

        fn terrain_allows(&self, _: Vec2, _: Vec2) -> bool {
            true
        }

        fn surface(&self, _: Vec2, _: f32) -> Option<Hit> {
            None
        }

        fn probe(&self, _: Vec3, _: Vec3, _: f32, _: Option<f32>) -> Option<Hit> {
            None
        }
    }

    fn fixture(parts: &[&str], files: &[(&str, &str)]) -> (FrontContent, WorldEntities) {
        let tables = engine_tables().unwrap();
        let parts: Vec<_> = parts.iter().map(|part| format!("'{part}'")).collect();
        let mut source = MemorySource::new().with(
            MANIFEST_ID,
            format!(
                "name = 'audit-test'\nversion = '1.0.0'\nprofile_api = '1.14'\n[parts]\nvalues = [{}]",
                parts.join(", ")
            ),
        );
        for &(path, text) in files {
            source.insert(path, text);
        }
        let source = source.with_deferred_references();
        let profile = Profile::load(&source, &profile_schema().unwrap(), &tables).unwrap();
        let mut content = FrontContent::empty(profile).unwrap();
        let mut templates = TableBuilder::new(tables.get(NPC_TEMPLATES).unwrap());
        assert!(templates.push_row(RowInput::new(()).with("id", 1u32).with("body_radius", 0.5f32)));
        content.tables.insert(
            NPC_TEMPLATES.into(),
            Table::from_bytes(templates.finish(&NoResolver).unwrap().bytes()).unwrap(),
        );
        let mut world = WorldEntities::new(&content.profile, 1);
        assert!(world.observe(
            &ServerMessage::EnterWorld {
                zone: 1,
                position: [0.0; 3],
                heading: 0.0,
                character: Box::new(CharState {
                    id: 1,
                    name: "Tester".into(),
                    nation: 1,
                    race: 1,
                    class: 1,
                    level: 1,
                    zone: 1,
                    appearance: vec![],
                    equipment: vec![],
                    hp: 100,
                    hp_max: 100,
                    mp: 0,
                    mp_max: 0,
                    stats: vec![],
                    experience: 0,
                    experience_next: 0,
                    flags: 0,
                    social: None,
                }),
                tick: 0,
                tick_rate: 20,
                time_of_day: 12.0,
                entity: 1,
            },
            &content,
            0.0
        ));
        (content, world)
    }

    fn spawn(
        world: &mut WorldEntities,
        content: &FrontContent,
        id: EntityId,
        kind: EntityKind,
        position: Vec3,
    ) {
        assert!(world.observe(
            &ServerMessage::EntitySpawn {
                id,
                kind,
                template: 1,
                name: String::new(),
                position: position.to_array(),
                heading: 0.0,
                nation: if kind == EntityKind::Monster { 2 } else { 1 },
                level: 1,
                hp_pct: 100,
                state: 0,
                appearance: vec![],
                equipment: vec![],
                zone_object: None,
                form: None,
                player: None,
                wear: None,
                social: None,
                standing: None,
                companion: None,
                reach_radius: None,
                arrival: None,
                npc_type: None,
            },
            content,
            0.0
        ));
    }

    fn rules(content: &FrontContent) -> Rules<'_> {
        Rules {
            content,
            zone: 1,
            nation: 1,
            hide_other_characters: false,
            hostility: Hostility::new(content, 1, ZoneRules::default(), &[]),
        }
    }

    fn controls(content: &FrontContent, view: &str) -> WorldControls {
        WorldControls::new(
            &content.profile,
            Entry {
                zone: 1,
                position: [0.0; 3],
                heading: 0.0,
                tick: 0,
                tick_rate: 20,
                nation: 1,
            },
            0.0,
            Some(view),
        )
    }

    fn time(now: f64) -> FrameTime {
        FrameTime {
            number: (now * 20.0) as u64,
            now,
            dt: 0.05,
            clamped: false,
            fixed: true,
        }
    }

    #[derive(Clone, Copy, Default)]
    struct Mouse {
        left: bool,
        double: bool,
        right: bool,
    }

    const LEFT: Mouse = Mouse {
        left: true,
        double: false,
        right: false,
    };
    const DOUBLE: Mouse = Mouse {
        left: false,
        double: true,
        right: false,
    };
    const RIGHT: Mouse = Mouse {
        left: false,
        double: false,
        right: true,
    };

    fn routed(mouse: Mouse, keys: MovementKeys) -> RoutedInput {
        let mut routed = RoutedInput {
            actions: if keys.forward {
                vec!["move_forward".into()]
            } else {
                Vec::new()
            },
            world_handlers: true,
            movement: Some(keys),
            ..RoutedInput::default()
        };
        routed.mouse.cursor = Some(CursorPosition { x: 600.0, y: 300.0 });
        routed.mouse.left.press = mouse.left;
        routed.mouse.left.held = mouse.left;
        routed.mouse.left.double = mouse.double;
        routed.mouse.right.press = mouse.right;
        routed
    }

    /// INP-040 then the frame's movement, as the world step runs them.
    struct Frame<'a> {
        content: &'a FrontContent,
        world: &'a mut WorldEntities,
        controls: &'a mut WorldControls,
    }

    impl Frame<'_> {
        fn run(
            &mut self,
            scene: &mut Picks,
            now: f64,
            mut input: RoutedInput,
            control: bool,
        ) -> (Effects, Vec<WireMode>) {
            let rules = rules(self.content);
            let mut effects = self.world.target_input(
                scene,
                &Flat,
                &rules,
                self.controls,
                Input {
                    routed: &input,
                    control,
                    time: time(now),
                    ray: Some(RAY),
                    ground_ray: Some(RAY),
                },
            );
            if effects.suppress_left {
                input.mouse.left = cs_ui::input::MouseButtonState::default();
            }
            let result = self.controls.step(
                &Flat,
                &self.content.profile,
                &input,
                time(now),
                PixelSize {
                    width: 800,
                    height: 600,
                },
                false,
            );
            self.world
                .update_attack(self.controls, &rules, scene, now, &mut effects);
            let modes = result
                .messages
                .iter()
                .filter_map(|message| match message {
                    ClientMessage::MoveInput { mode, .. } => Some(*mode),
                    _ => None,
                })
                .collect();
            (effects, modes)
        }
    }

    fn attack_start(effects: &Effects) -> bool {
        effects
            .messages
            .iter()
            .any(|message| matches!(message, ClientMessage::AttackStart { .. }))
    }

    #[test]
    fn q_1595_a_stunned_left_press_selects_and_a_ctrl_press_does_not_attack() {
        let (content, mut world) = fixture(&[], &[]);
        spawn(&mut world, &content, MONSTER, EntityKind::Monster, IN_REACH);
        let mut controls = controls(&content, "orbit");
        controls.mover.locks.stunned = true;
        let mut frame = Frame {
            content: &content,
            world: &mut world,
            controls: &mut controls,
        };
        let (effects, _) = frame.run(&mut everything(), 0.05, routed(LEFT, NONE), false);
        assert_eq!(
            effects.messages,
            [ClientMessage::Target {
                target: Some(MONSTER)
            }]
        );
        let (effects, _) = frame.run(&mut everything(), 0.10, routed(LEFT, NONE), true);
        assert!(!attack_start(&effects), "{:?}", effects.messages);
        assert!(!world.targeting.attacking);
    }

    #[test]
    fn q_1595_a_stunned_right_press_opens_a_corpse() {
        let (content, mut world) = fixture(&[], &[]);
        spawn(
            &mut world,
            &content,
            BUNDLE,
            EntityKind::Item,
            Vec3::new(0.0, 0.0, 2.0),
        );
        let mut controls = controls(&content, "orbit");
        controls.mover.locks.stunned = true;
        let (effects, _) = Frame {
            content: &content,
            world: &mut world,
            controls: &mut controls,
        }
        .run(&mut everything(), 0.05, routed(RIGHT, NONE), false);
        assert_eq!(effects.messages, [ClientMessage::LootOpen { bundle: BUNDLE }]);
    }

    #[test]
    fn q_1595_a_right_press_during_the_own_skill_action_interacts() {
        let (content, mut world) = fixture(
            &["skills"],
            &[("profile/skills.toml", "busy_through_action = true")],
        );
        spawn(
            &mut world,
            &content,
            MONSTER,
            EntityKind::Npc,
            Vec3::new(0.0, 0.0, 2.0),
        );
        world.select(Some(Selection::Entity(MONSTER)), &mut Effects::default());
        let mut controls = controls(&content, "orbit");
        controls.mover.locks.casting = true;
        let (effects, _) = Frame {
            content: &content,
            world: &mut world,
            controls: &mut controls,
        }
        .run(&mut everything(), 0.05, routed(RIGHT, NONE), false);
        assert_eq!(effects.messages, [ClientMessage::Interact { target: MONSTER }]);
    }

    /// Q-1749 (`EntitySpawn.npc_type`): the interaction rules read the type a spawn assigned the NPC before its
    /// template's: `nqp.npc.ignore_types` naming the assigned type ignores a right press, and a later spawn without
    /// it brings back the template's type, which talks.
    #[test]
    fn q_1749_interaction_prefers_the_assigned_npc_type() {
        let (content, mut world) = fixture(
            &["quests_party_ui"],
            &[("profile/ui/quests_party.toml", "[nqp.npc]\nignore_types = [7]")],
        );
        let press = |world: &mut WorldEntities| {
            world.select(Some(Selection::Entity(MONSTER)), &mut Effects::default());
            let mut controls = controls(&content, "orbit");
            Frame {
                content: &content,
                world,
                controls: &mut controls,
            }
            .run(&mut everything(), 0.05, routed(RIGHT, NONE), false)
            .0
            .messages
        };
        let at = Vec3::new(0.0, 0.0, 2.0);
        spawn(&mut world, &content, MONSTER, EntityKind::Npc, at);
        let entity = world.store.get(MONSTER).unwrap();
        assert_eq!(rules(&content).npc_type(entity), 0);
        assert_eq!(press(&mut world), [ClientMessage::Interact { target: MONSTER }]);
        world.store.set_npc_type(MONSTER, Some(7));
        let entity = world.store.get(MONSTER).unwrap();
        assert_eq!(rules(&content).npc_type(entity), 7);
        assert_eq!(press(&mut world), []);
        spawn(&mut world, &content, MONSTER, EntityKind::Npc, at);
        assert_eq!(world.store.get(MONSTER).unwrap().npc_type, None);
        assert_eq!(press(&mut world), [ClientMessage::Interact { target: MONSTER }]);
    }

    // FAM-020: a companion is never offered NPC talk. A right press on a selected companion in
    // talking range opens the command window for one of the player's own and does nothing for another's.
    #[test]
    fn fam_020_a_right_press_on_a_companion_never_talks() {
        use crate::session::messages::{CompanionRole, SpawnCompanion};

        for (owner, window) in [(1, Some("companion_commands")), (9, None)] {
            let (content, mut world) = fixture(&[], &[]);
            assert!(world.observe(
                &ServerMessage::EntitySpawn {
                    id: MONSTER,
                    kind: EntityKind::Npc,
                    template: 1,
                    name: String::new(),
                    position: [0.0, 0.0, 2.0],
                    heading: 0.0,
                    nation: 1,
                    level: 1,
                    hp_pct: 100,
                    state: 0,
                    appearance: vec![],
                    equipment: vec![],
                    zone_object: None,
                    form: None,
                    player: None,
                    wear: None,
                    social: None,
                    standing: None,
                    companion: Some(SpawnCompanion {
                        owner,
                        role: CompanionRole::Guard,
                        kind: 1,
                    }),
                    reach_radius: None,
                    arrival: None,
                    npc_type: None,
                },
                &content,
                0.0
            ));
            world.select(Some(Selection::Entity(MONSTER)), &mut Effects::default());
            let mut controls = controls(&content, "orbit");
            let (effects, _) = Frame {
                content: &content,
                world: &mut world,
                controls: &mut controls,
            }
            .run(&mut everything(), 0.05, routed(RIGHT, NONE), false);
            assert!(
                !effects
                    .messages
                    .iter()
                    .any(|message| matches!(message, ClientMessage::Interact { .. })),
                "owner {owner}: {:?}",
                effects.messages
            );
            assert_eq!(effects.confirm, None, "owner {owner}");
            assert!(effects.lines.is_empty(), "owner {owner}: {:?}", effects.lines);
            assert_eq!(effects.window, window, "owner {owner}");
        }
    }

    #[test]
    fn q_1594_a_double_click_under_w_attacks_in_each_view() {
        let w = MovementKeys {
            forward: true,
            ..NONE
        };
        for view in ["behind", "orbit"] {
            let (content, mut world) = fixture(&[], &[]);
            // Where W has run the player by the double-click's frame.
            spawn(
                &mut world,
                &content,
                MONSTER,
                EntityKind::Monster,
                Vec3::new(0.0, 0.0, 0.45),
            );
            world.select(Some(Selection::Entity(MONSTER)), &mut Effects::default());
            let mut controls = controls(&content, view);
            let mut frame = Frame {
                content: &content,
                world: &mut world,
                controls: &mut controls,
            };
            frame.run(&mut everything(), 0.05, routed(Mouse::default(), w), false);
            assert_eq!(frame.controls.mover.mode, Gait::Run);
            let (effects, modes) = frame.run(&mut everything(), 0.10, routed(DOUBLE, w), false);
            assert!(attack_start(&effects), "{view}: {:?}", effects.messages);
            if view == "orbit" {
                assert_eq!(modes.first(), Some(&WireMode::Stop), "orbit stops first");
            }
        }
    }

    #[test]
    fn q_1597_a_left_press_while_e_is_down_changes_nothing() {
        let (content, mut world) = fixture(&[], &[]);
        spawn(
            &mut world,
            &content,
            MONSTER,
            EntityKind::Monster,
            Vec3::new(0.0, 0.0, 5.0),
        );
        world.select(Some(Selection::Entity(MONSTER)), &mut Effects::default());
        let mut controls = controls(&content, "orbit");
        let mut ground = Picks {
            characters: false,
            object: None,
        };
        let e = MovementKeys {
            auto_run: true,
            ..NONE
        };
        let (effects, modes) = Frame {
            content: &content,
            world: &mut world,
            controls: &mut controls,
        }
        .run(&mut ground, 0.05, routed(LEFT, e), false);
        assert!(effects.messages.is_empty(), "{:?}", effects.messages);
        assert!(modes.is_empty(), "{modes:?}");
        assert_eq!(world.selected, Some(MONSTER));
        assert!(controls.mover.destination.is_none());
        assert_eq!(controls.mover.mode, Gait::Stopped);
    }

    #[test]
    fn q_1608_a_corpse_beyond_the_client_range_is_walked_to() {
        for (distance, opens) in [(12.0, false), (9.0, true)] {
            let (content, mut world) = fixture(
                &[],
                &[("profile/ui/items.toml", "[iwn.loot]\nclient_range = 10.0")],
            );
            spawn(
                &mut world,
                &content,
                BUNDLE,
                EntityKind::Item,
                Vec3::new(0.0, 0.0, distance),
            );
            let mut controls = controls(&content, "orbit");
            let (effects, modes) = Frame {
                content: &content,
                world: &mut world,
                controls: &mut controls,
            }
            .run(&mut everything(), 0.05, routed(LEFT, NONE), false);
            let looted = effects
                .messages
                .contains(&ClientMessage::LootOpen { bundle: BUNDLE });
            assert_eq!(looted, opens, "{distance} m: {:?}", effects.messages);
            assert_eq!(!modes.is_empty(), !opens, "{distance} m: {modes:?}");
            assert_eq!(controls.mover.mode != Gait::Stopped, !opens, "{distance} m");
        }
    }

    fn far_object(kind: u16) -> Picks {
        Picks {
            characters: false,
            object: Some(EventObjectHit {
                point: Vec3::new(0.0, 0.8, 20.0),
                object: EventObject {
                    id: 19,
                    kind,
                    nation: 0,
                    position: Vec3::new(0.0, 0.0, 20.0),
                    size: Vec3::ONE,
                    radius: 0.5,
                },
            }),
        }
    }

    #[test]
    fn q_1613_a_far_object_prints_its_kinds_far_row() {
        for (kind, far) in [(0, true), (1, false)] {
            let (content, mut world) = fixture(
                &["quests_party_ui"],
                &[(
                    "profile/ui/quests_party.toml",
                    "[nqp.object]\nfar=[{kind=0,text='fixture.far',colour=0xff112233}]",
                )],
            );
            let mut controls = controls(&content, "behind");
            let mut scene = far_object(kind);
            let mut frame = Frame {
                content: &content,
                world: &mut world,
                controls: &mut controls,
            };
            // The left press makes it the object target; the right press uses it.
            frame.run(&mut scene, 0.05, routed(LEFT, NONE), false);
            let (effects, _) = frame.run(&mut scene, 0.10, routed(RIGHT, NONE), false);
            assert!(
                !effects
                    .messages
                    .iter()
                    .any(|message| matches!(message, ClientMessage::ObjectUse { .. }))
            );
            if far {
                assert_eq!(effects.object_far, Some(("fixture.far".into(), 0xff11_2233)));
                assert!(effects.lines.is_empty());
            } else {
                assert_eq!(effects.object_far, None);
                assert_eq!(effects.lines, [("too_far_object", None)]);
            }
        }
    }

    const KEPT: [(&str, &str); 2] = [
        ("profile/hud.toml", "target.clear_dead = 'corpse'"),
        (
            cs_profile::engine::controls::CONTROLS_FILE,
            "[controls]\nattack_stop_on_loss = true",
        ),
    ];

    /// The monster selected and attacked, `AttackStart` sent.
    fn attacking() -> (FrontContent, WorldEntities, WorldControls) {
        let (content, mut world) = fixture(&["hud"], &KEPT);
        spawn(&mut world, &content, MONSTER, EntityKind::Monster, IN_REACH);
        world.select(Some(Selection::Entity(MONSTER)), &mut Effects::default());
        let mut controls = controls(&content, "behind");
        let mut effects = Effects::default();
        {
            let rules = rules(&content);
            world.attack(&mut controls, &rules, &everything(), 0.0, &mut effects);
            world.update_attack(&controls, &rules, &everything(), 0.0, &mut effects);
        }
        assert_eq!(effects.messages, [ClientMessage::AttackStart { target: MONSTER }]);
        (content, world, controls)
    }

    fn observe(world: &mut WorldEntities, content: &FrontContent, message: &ServerMessage, now: f64) {
        assert!(world.observe(message, content, now));
        world
            .targeting
            .lifecycle(&mut world.selected, &world.store, &content.profile, message);
    }

    #[test]
    fn q_1606_a_dying_target_stays_to_its_corpse_then_prints_attack_stop_once() {
        let (content, mut world, controls) = attacking();
        let rules = rules(&content);
        let death = ServerMessage::Death {
            id: MONSTER,
            killer: Some(1),
        };
        observe(&mut world, &content, &death, 1.0);
        let mut corpse_at = None;
        for step in 1..=160 {
            let now = 1.0 + f64::from(step) * 0.05;
            world.store.advance(now, 0.05, |_| Some(0.0));
            let mut effects = Effects::default();
            let cleared = world.prune_corpse_selection(&content.profile);
            world.update_attack(&controls, &rules, &everything(), now, &mut effects);
            assert!(effects.messages.is_empty(), "{now} s: {:?}", effects.messages);
            let corpse = world.store.get(MONSTER).unwrap().life == Life::Corpse;
            assert_eq!(cleared, corpse && corpse_at.is_none(), "{now} s");
            if corpse_at.is_none() && corpse {
                corpse_at = Some(now);
                assert_eq!(world.selected, None);
                assert!(!world.targeting.attacking);
                assert!(world.targeting.take_loss_line(), "one attack_stop line");
            } else if corpse_at.is_none() {
                assert_eq!(world.selected, Some(MONSTER), "{now} s");
                assert!(kept_while_dying(
                    &content.profile,
                    world.store.get(MONSTER).unwrap()
                ));
                assert!(world.targeting.attacking);
            }
            assert!(!world.targeting.take_loss_line(), "only one line");
        }
        assert!(corpse_at.is_some(), "the monster never became a corpse");
    }

    #[test]
    fn q_1606_a_despawned_living_target_prints_attack_stop_at_once() {
        let (content, mut world, controls) = attacking();
        let rules = rules(&content);
        observe(
            &mut world,
            &content,
            &ServerMessage::EntityDespawn {
                id: MONSTER,
                reason: DespawnReason::OutOfRange,
            },
            1.0,
        );
        assert_eq!(world.selected, None);
        assert!(!world.targeting.attacking);
        assert!(world.targeting.take_loss_line());
        let mut effects = Effects::default();
        world.update_attack(&controls, &rules, &everything(), 1.5, &mut effects);
        assert!(effects.messages.is_empty(), "{:?}", effects.messages);
    }
}
