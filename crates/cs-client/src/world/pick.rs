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
        server::{
            COMBAT_APPROACH_MARGIN, COMBAT_PLAYER_RADIUS, COMBAT_RADIUS_SHARE, COMBAT_REACH_SLACK,
            COMBAT_STALL_INTERVALS,
        },
        skills_ui::AimFollow,
    },
};
use cs_render::{shading::Mat4, world::objects::ZoneObjects};
use cs_world::{
    character_runtime::lod,
    collision::Ray,
    entities::{
        Entity, EntityId, EntityStore, Kind, Life, state,
        strike::{OwnSwingFrame, SwingCommand},
    },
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
        client_trace::client_trace,
        controls::{MoveMarker, WorldControls},
        entities::{EntityGeometry, WorldEntities},
        hostility::Hostility,
    },
};

/// The cursor ray (INP-050): from the camera through the centre of the cursor's pixel in the 3D view as drawn.
/// The view is drawn with its projection shifted `pixel_offset` pixels right and down (REN-028, the profile's
/// `render.pixel_center_offset`), so the ray uses that shifted projection (Q-2034); pass 0 for an unshifted view.
pub fn cursor_ray(
    camera: &Camera,
    cursor: CursorPosition,
    size: PixelSize,
    pixel_offset: f32,
) -> Option<Ray> {
    let [pixels, window] = cursor_pixel(cursor, size, pixel_offset)?;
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

/// The centre of the cursor's pixel as the unshifted lens sees it, and the window size, both in window pixels; None
/// outside the window. The drawn view shifts the lens's image `pixel_offset` pixels right and down (REN-028), so
/// the pixel centre `p + 0.5` shows the lens's point `p + 0.5 - pixel_offset`.
pub(crate) fn cursor_pixel(cursor: CursorPosition, size: PixelSize, pixel_offset: f32) -> Option<[Vec2; 2]> {
    let window = Vec2::new(size.width as f32, size.height as f32);
    if size.is_empty()
        || !(0.0..f64::from(size.width)).contains(&cursor.x)
        || !(0.0..f64::from(size.height)).contains(&cursor.y)
    {
        return None;
    }
    let pixels =
        Vec2::new(cursor.x.floor() as f32, cursor.y.floor() as f32) + Vec2::splat(0.5 - pixel_offset);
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
    // INP-051 step 2 (Q-2476): the broad test is the bounding box for every character, a base-only body that step 1
    // missed included, so the narrow test follows it.
    let detail = if precise && bounds.is_some() {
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
    /// Developer diagnostics: the zone's placed object `index` in a few words, where the scene can tell.
    fn describe_object(&self, _: usize) -> Option<String> {
        None
    }
    /// Developer diagnostics: the placed objects whose bounding sphere holds `point`, described: the objects a zone
    /// collision face there may have been built from.
    fn objects_around(&self, _: Vec3) -> Vec<String> {
        Vec::new()
    }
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
        let linked = entity
            .zone_object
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
                // INP-052 (Q-2476): every character, player, NPC or monster, is tested against its bounding box
                // (CHR-004), whether or not its look has a collision part, and a linked entity against its object.
                let point = if entity.zone_object.is_some() {
                    linked
                } else {
                    bounds
                };
                if let Some(point) = point {
                    return Some(pick(point));
                }
            }
            Mode::Precise => {
                // INP-051: step 1 tests a base-only body against its collision part (or its box without one), and
                // its first hit wins; step 2 tests every candidate, one step 1 missed included, against its bounding
                // box (Q-2476).
                if model.is_some_and(|hit| hit.base_only)
                    && entity.zone_object.is_none()
                    && let Some(point) =
                        model.and_then(|hit| if hit.has_collision { collision } else { bounds })
                {
                    return Some(pick(point));
                }
                let broad = if entity.zone_object.is_some() {
                    linked
                } else {
                    bounds
                };
                if let Some(point) = broad {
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
        hand_slot(self.content, role, default)
    }

    fn item_rows(&self, item: u32) -> Option<ItemRows<'_>> {
        item_rows(self.content, item)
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
        auto_attack_row_matches(self.content, store)
    }
}

fn hand_slot(content: &FrontContent, role: &str, default: u8) -> Option<u8> {
    let Some(slots) = content.tables.get(items::EQUIPMENT_SLOTS) else {
        return Some(default);
    };
    slots.rows().find_map(|row| match (row.key(), row.get("role")) {
        (KeyRef::U32(id), Some(Value::Enum { name, .. })) if name == role => u8::try_from(id).ok(),
        _ => None,
    })
}

fn item_rows(content: &FrontContent, item: u32) -> Option<ItemRows<'_>> {
    let tables = &content.tables;
    let profile = &content.profile;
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

/// SKS-039, SKC-035 (Q-1131, Q-2385): whether a `skills.auto_attack` row matches the own player: its class is listed
/// and the item worn in the row's `hand` (in either hand for `either`, the default) has a listed kind. While one
/// matches, auto-attack's swings are casts of the row's skill, and a main skill pressed while busy may be queued for
/// the next of them.
pub(crate) fn auto_attack_row_matches(content: &FrontContent, store: &EntityStore) -> bool {
    auto_attack_skill(content, store).is_some()
}

/// SKS-039: the skill of the first `skills.auto_attack` row that matches the own player, as
/// [`auto_attack_row_matches`] tests it.
pub(crate) fn auto_attack_skill(content: &FrontContent, store: &EntityStore) -> Option<u32> {
    let player = store.own_entity()?;
    let (Some(appearance), Some(ProfileValue::List(rows))) =
        (player.player, content.profile.get("skills.auto_attack"))
    else {
        return None;
    };
    let kind = |role, default| {
        let item = worn_item(player, hand_slot(content, role, default))?;
        let Value::UInt(kind) = item_rows(content, item)?.base.get("kind")? else {
            return None;
        };
        i64::try_from(kind).ok().map(ProfileValue::Int)
    };
    let right = kind("right_hand", items::DEFAULT_RIGHT_HAND);
    let left = kind("left_hand", items::DEFAULT_LEFT_HAND);
    rows.iter().find_map(|row| {
        let ProfileValue::Record(fields) = row else {
            return None;
        };
        let (Some(ProfileValue::List(classes)), Some(ProfileValue::List(kinds))) =
            (fields.get("classes"), fields.get("weapon_kinds"))
        else {
            return None;
        };
        let matches = |kind: &Option<_>| kind.as_ref().is_some_and(|kind| kinds.contains(kind));
        let matched = classes.contains(&ProfileValue::Int(i64::from(appearance.class)))
            && match fields.get("hand") {
                Some(ProfileValue::Str(hand)) if hand == "right" => matches(&right),
                Some(ProfileValue::Str(hand)) if hand == "left" => matches(&left),
                _ => matches(&right) || matches(&left),
            };
        match fields.get("skill") {
            Some(ProfileValue::Int(skill)) if matched => u32::try_from(*skill).ok(),
            _ => None,
        }
    })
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
    nearest_key_target(action, rules, store, party, position, |_| true)
}

/// INP-062: what the nearest-target key `action` (`target_nearest_enemy`, `target_nearest_npc`) selects from
/// `position` among its candidates that `keep` accepts: the nearest by the 3-D distance, at equal distances a player
/// first, then the smaller `EntityId`.
pub(crate) fn nearest_key_target(
    action: &str,
    rules: &Rules<'_>,
    store: &EntityStore,
    party: &[EntityId],
    position: Vec3,
    keep: impl Fn(&Entity) -> bool,
) -> Option<EntityId> {
    let distance = |e: &Entity| e.motion.displayed.position.distance_squared(position);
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
        .filter(|entity| keep(entity))
        .min_by(|a, b| {
            distance(a)
                .total_cmp(&distance(b))
                .then_with(|| (a.kind != Kind::Player).cmp(&(b.kind != Kind::Player)))
                .then_with(|| a.id.cmp(&b.id))
        })
        .map(|entity| entity.id)
}

/// The developer client trace: the remote characters nearest to `position` (at most 8), each with its 3-D distance and
/// whether the nearest-target key `action` may choose it (INP-062), or why not.
fn nearest_candidates(
    action: &str,
    rules: &Rules<'_>,
    store: &EntityStore,
    party: &[EntityId],
    position: Vec3,
) -> String {
    let excluded = rules
        .content
        .profile
        .list("targeting.nearest_npc_exclude")
        .unwrap_or_default();
    let mut near: Vec<_> = store
        .remote()
        .filter(|entity| entity.kind.is_character())
        .map(|entity| (entity.motion.displayed.position.distance(position), entity))
        .collect();
    near.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.id.cmp(&b.1.id)));
    let lines: Vec<_> = near
        .iter()
        .take(8)
        .map(|(distance, entity)| {
            let why = if entity.life != Life::Alive {
                Some(format!("life {:?}", entity.life))
            } else if entity.state & state::GM != 0 {
                Some("gm".to_owned())
            } else if rules.hidden(entity) {
                Some("hidden".to_owned())
            } else if !rules.look_selectable(entity) {
                Some("look not selectable".to_owned())
            } else {
                match action {
                    "target_nearest_enemy" if !rules.combat_target(store, entity, party) => {
                        Some("not hostile".to_owned())
                    }
                    "target_nearest_npc" if entity.kind != Kind::Npc => Some("not an npc".to_owned()),
                    "target_nearest_npc"
                        if excluded.iter().any(|kind| {
                            *kind == cs_profile::ProfileValue::Int(i64::from(rules.npc_type(entity)))
                        }) =>
                    {
                        Some("excluded npc type".to_owned())
                    }
                    _ => None,
                }
            };
            format!(
                "{} {:?} at {distance:.2} m hp {}% {}",
                entity.id,
                entity.kind,
                entity.hp_pct,
                why.map_or_else(|| "candidate".to_owned(), |why| format!("not a candidate: {why}"))
            )
        })
        .collect();
    if lines.is_empty() {
        "none near".to_owned()
    } else {
        format!("[{}]", lines.join("; "))
    }
}

/// The developer client trace: the automatic skill's sight gate (INP-063, SKC-043), logged when its answer changes.
fn trace_sight(answer: std::fmt::Arguments<'_>) {
    if crate::world::client_trace::on() {
        crate::world::client_trace::changed("sight", answer.to_string());
    }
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
    /// INP-063 (Q-1753): the start of the current stall span, while `AttackStart` is in force on a target the client
    /// judges attackable: that `AttackStart`, the last own `AttackResult` or the last resend.
    stall_since: Option<f64>,
    /// A cleared target switched auto-attack off and its `attack_stop` line is due (Q-1606).
    loss_line: bool,
    /// ENT-060 (Q-2316): auto-attack went off, whatever the cause, or switched on against an attackable target since
    /// the own swings last took it: the playing swing is cut.
    swing_cut: bool,
    /// SKC-057 (Q-2319): auto-attack went off by a cause that acts on it since the frame last took it: the own skill
    /// action ends on that frame.
    action_cut: bool,
    /// SKC-057 (Q-2319, Q-2328): the target vanished (died, despawned, turned hidden, left the range of the updates)
    /// while the own skill action played, so auto-attack stays on until the action has ended; `true` when the loss is
    /// HUD-050's clear ([`Self::lose_target`]), `false` a plain switch-off.
    vanished: Option<bool>,
    /// How many times switching auto-attack on reported the target cannot be reached (INP-063's
    /// `attack_unreachable`), whether or not the profile prints a line for it; tools watching an attack read it.
    unreachable_reports: usize,
    pub party: Vec<EntityId>,
    pub aim: Option<GroundAim>,
    /// How many ground aims have begun, so that each aim has its own [`GroundAim::serial`].
    aims: u32,
    /// INP-066 (Q-2580): the cursor position of the frame before, so that a frame whose cursor moved is told apart.
    cursor: Option<CursorPosition>,
    /// INP-066 (Q-2580): the point the last ground aim in this zone had, whether or not it was fixed; with
    /// `aim.follow = cursor` the next aim begins there. A zone change clears it ([`Self::change_zone`]).
    last_aim_point: Option<Vec3>,
    /// INP-063, SKC-043 (Q-2441): the frame's sight test of the automatic skill's shot, made before its input.
    pub(crate) sight: Option<AutomaticSight>,
    /// INP-063 (Q-2441): while the automatic skill's way is blocked, the time of the next try; `AttackStart` waits.
    sight_retry: Option<f64>,
}

/// INP-063, SKC-043, SKS-039 (Q-2441): the sight test of the matching `skills.auto_attack` row's skill at the selected
/// target, as a pressed skill's, made before the frame's input ([`FrontRuntime::automatic_sight`]).
#[derive(Clone, Copy, Debug)]
pub(crate) struct AutomaticSight {
    /// The target tested: the one selected before the frame's input.
    pub target: Option<EntityId>,
    /// SKC-043's test failed: the way to the target is blocked.
    pub blocked: bool,
    /// SKS-039's interval: the skill's cast time + `skills.auto_attack_gap`, divided by the attack speed, in seconds.
    pub interval: f64,
    /// When the last automatic cast the server announced started.
    pub last_shot: Option<f64>,
}

#[derive(Clone, Copy, Debug)]
pub struct GroundAim {
    pub effect: u32,
    pub radius: f32,
    /// SKC-044 (Q-2395): the marker is drawn scaled to the aim radius; `false` for a nation's `aim.marker_effects`
    /// row, drawn at the effect's own size.
    pub scaled: bool,
    /// The aim's own number: an aim begun anew (SKC-044's `restart`, Q-2396) starts its marker and circle effects
    /// again, φ and ρ from 0.
    pub serial: u32,
    pub point: Option<Vec3>,
    pub fixed_at: Option<f64>,
    /// INP-066 (Q-2580): the aim has had its first frame's input. With `aim.follow = cursor` an aim without a point
    /// to begin at picks on its first frame, and later only when the cursor moves.
    pub begun: bool,
}

impl GroundAim {
    /// SKC-044: the marker's scale, the radius `aim_radius` − `skills.aim_ring_shrink`, or `None` when it is drawn at
    /// the effect's own size (a nation's ring, Q-2395).
    pub fn marker_scale(&self, shrink: f32) -> Option<f32> {
        self.scaled.then(|| (self.radius - shrink).max(0.0))
    }
}

impl Targeting {
    /// Auto-attack goes off, whatever the cause; the own swing is cut on this frame (ENT-060, Q-2316). Returns
    /// whether it was on.
    fn switch_off(&mut self) -> bool {
        let was = std::mem::take(&mut self.attacking);
        if was {
            client_trace!(
                "auto",
                "auto-attack goes off (AttackStop in force on {:?})",
                self.attack_sent
            );
        }
        self.swing_cut |= was;
        self.action_cut |= was;
        self.vanished = None;
        self.sight_retry = None;
        was
    }

    /// INP-063, SKS-039 (Q-2441): the target the automatic skill's `AttackStart` may be in force on now, held back while
    /// the shot's way is blocked (SKC-043). The client tries at the switch-on and then once per interval: a try that
    /// finds the way blocked prints SKC-043's line (`sight_refused`) and the next comes an interval later; the first
    /// that finds it free sends `AttackStart`. When the way becomes blocked while it is in force, `AttackStop` goes out
    /// at once without a line, auto-attack stays on, and the tries come when the next casts would have fallen due.
    /// A test made for another target (one selected by this frame's input) waits for the next frame's.
    fn sight_gate(&mut self, target: EntityId, now: f64, effects: &mut Effects) -> Option<EntityId> {
        let Some(sight) = self.sight else {
            return Some(target);
        };
        if sight.target != Some(target) {
            trace_sight(format_args!(
                "AttackStart on {target} waits: this frame's sight test was for {:?}",
                sight.target
            ));
            return None;
        }
        let interval = sight.interval.max(0.0);
        let due = self.sight_retry.is_none_or(|at| now + 1e-9 >= at);
        if !sight.blocked {
            if self.attack_sent == Some(target) || due {
                self.sight_retry = None;
                trace_sight(format_args!("the way to {target} is free"));
                return Some(target);
            }
            trace_sight(format_args!(
                "AttackStart on {target} waits for the next try at {:?}",
                self.sight_retry
            ));
            return None;
        }
        if self.attack_sent.is_some() {
            let next = match sight.last_shot {
                Some(last) if interval > 0.0 => last + ((now - last) / interval).ceil().max(1.0) * interval,
                _ => now + interval,
            };
            self.sight_retry = Some(next);
        } else if due {
            effects.sight_refused = true;
            self.sight_retry = Some(now + interval);
        }
        trace_sight(format_args!(
            "the way to {target} is blocked (SKC-043): AttackStart held, next try at {:?}",
            self.sight_retry
        ));
        None
    }

    /// ENT-060 (Q-2316): whether the own swing is cut on this frame, once.
    fn take_swing_cut(&mut self) -> bool {
        std::mem::take(&mut self.swing_cut)
    }

    /// SKC-057 (Q-2319): whether auto-attack went off by a cause that acts on it, so the own skill action ends, once.
    fn take_action_cut(&mut self) -> bool {
        std::mem::take(&mut self.action_cut)
    }

    /// SKC-057 (Q-2319, Q-2328): auto-attack's target vanished (died, despawned, turned hidden, left the range of the
    /// updates). While the own skill action plays (`playing`, under `busy_through_action` also a cast's action before
    /// its fire) with auto-attack on, auto-attack stays on and the loss waits for the action's end
    /// ([`WorldEntities::notice_vanished`]), so nothing cancels the cast; otherwise it acts now: HUD-050's clear with
    /// `clear`, else a plain switch-off.
    fn vanish(&mut self, profile: &Profile, playing: bool, clear: bool) {
        client_trace!(
            "auto",
            "the target vanished (clear {clear}, own skill action playing {playing}, auto-attack on {})",
            self.attacking
        );
        if playing && self.attacking {
            self.vanished = Some(self.vanished.unwrap_or(false) | clear);
            if clear {
                self.attack_sent = None;
            }
        } else if clear {
            self.lose_target(profile);
        } else {
            self.switch_off();
        }
    }

    pub fn stop(&mut self, effects: &mut Effects) {
        client_trace!(
            "auto",
            "stop (on {}, AttackStart in force on {:?})",
            self.attacking,
            self.attack_sent
        );
        if self.switch_off() {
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
        client_trace!(
            "auto",
            "{} (was in force on {:?}, immediate {immediate})",
            target.map_or_else(
                || "AttackStop goes out".to_owned(),
                |id| format!("AttackStart on {id} goes out")
            ),
            self.attack_sent
        );
        self.attack_sent = target;
        self.last_attack_change = Some(now);
        self.stall_since = None;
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

    /// The developer client trace: auto-attack's state and queue. The automatic shot is next due an interval after the
    /// last automatic cast's start (SKS-039).
    pub(crate) fn trace_view(&self) -> String {
        let sight = self.sight.map(|sight| {
            let due = sight.last_shot.map(|last| last + sight.interval);
            format!(
                "sight target {:?} blocked {} interval {:.3} s last shot {:?} next due {:?}",
                sight.target,
                sight.blocked,
                sight.interval,
                sight.last_shot.map(|at| (at * 1000.0).round()),
                due.map(|at| (at * 1000.0).round())
            )
        });
        format!(
            "on {} AttackStart in force on {:?} last change {:?} stall since {:?} sight retry {:?} vanished {:?} \
             object {:?} confirmation {:?}; {}",
            self.attacking,
            self.attack_sent,
            self.last_attack_change.map(|at| (at * 1000.0).round()),
            self.stall_since.map(|at| (at * 1000.0).round()),
            self.sight_retry.map(|at| (at * 1000.0).round()),
            self.vanished,
            self.object.map(|object| object.id),
            self.confirmation,
            sight.unwrap_or_else(|| "no automatic skill".to_owned())
        )
    }

    /// INP-063 (Q-1753): an `AttackResult` with the player as attacker restarts the stall span.
    pub(crate) fn own_attack_result(&mut self, now: f64) {
        self.stall_since = Some(now);
    }

    /// INP-063 (Q-1753): with `AttackStart` in force on `target`, which the client judges attackable, resends it
    /// once `intervals` × the last `attack_interval` passed with no own `AttackResult`, at most once per span;
    /// `None` (or `intervals` 0) ends the span. True when it resent.
    fn stall(
        &mut self,
        target: Option<EntityId>,
        interval: Option<f32>,
        intervals: i64,
        now: f64,
        effects: &mut Effects,
    ) -> bool {
        let Some(target) = target.filter(|&target| intervals > 0 && self.attack_sent == Some(target)) else {
            self.stall_since = None;
            return false;
        };
        let since = *self.stall_since.get_or_insert(now);
        let Some(interval) = interval else {
            return false;
        };
        if now + 1e-9 < since + intervals as f64 * f64::from(interval) {
            return false;
        }
        self.stall_since = Some(now);
        client_trace!("auto", "stall: AttackStart on {target} goes out again (INP-063)");
        effects.messages.push(ClientMessage::AttackStart { target });
        true
    }

    /// HUD-050: auto-attack's target was cleared (its death, despawn or corpse): auto-attack
    /// switches off without `AttackStop`, and `attack_stop` prints with
    /// `controls.attack_stop_on_loss` as INP-063's switch-off does (Q-1606).
    fn lose_target(&mut self, profile: &Profile) {
        client_trace!(
            "auto",
            "the target is lost (HUD-050): auto-attack on {}",
            self.attacking
        );
        if self.switch_off() {
            self.attack_sent = None;
            self.loss_line |= profile.bool("controls.attack_stop_on_loss") == Some(true);
        }
    }

    /// The `attack_stop` line of a cleared target, once (HUD-050, Q-1606).
    pub(crate) fn take_loss_line(&mut self) -> bool {
        std::mem::take(&mut self.loss_line)
    }

    /// HUD-050, INP-063: what `message` does to the selection and auto-attack. `action_playing` says the own skill
    /// action plays, which a target that only vanishes waits for (SKC-057, Q-2319).
    pub fn lifecycle(
        &mut self,
        selected: &mut Option<EntityId>,
        store: &EntityStore,
        profile: &Profile,
        message: &ServerMessage,
        action_playing: bool,
    ) {
        let keep_dead = profile.bool("hud.target.keep_dead").unwrap_or(false);
        // HUD-050: with `hud.target.clear_dead = corpse` an NPC selection stays through its death
        // until it becomes a corpse (`prune_corpse_selection`; Q-1606).
        let dying_kept = |id: EntityId| {
            store
                .get(id)
                .is_some_and(|entity| kept_while_dying(profile, entity))
        };
        let before = *selected;
        self.lifecycle_message(
            selected,
            store,
            profile,
            message,
            action_playing,
            keep_dead,
            dying_kept,
        );
        if *selected != before {
            client_trace!(
                "select",
                "{before:?} -> {selected:?} by the server message {} (HUD-050)",
                crate::world::client_trace::message_name(message)
            );
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the lifecycle's message and the rules it reads"
    )]
    fn lifecycle_message(
        &mut self,
        selected: &mut Option<EntityId>,
        store: &EntityStore,
        profile: &Profile,
        message: &ServerMessage,
        action_playing: bool,
        keep_dead: bool,
        dying_kept: impl Fn(EntityId) -> bool,
    ) {
        match message {
            // SKC-057 (Q-2328): while the own skill action plays, the target's death clears the selection at once,
            // but auto-attack notices it only when the action has ended.
            ServerMessage::Death { id, .. } if Some(*id) == *selected => {
                if !keep_dead && !dying_kept(*id) {
                    self.vanish(profile, action_playing, true);
                    *selected = None;
                } else if !dying_kept(*id) {
                    self.vanish(profile, action_playing, false);
                }
            }
            ServerMessage::Death { id, .. } if Some(*id) == store.own() => {
                self.switch_off();
            }
            ServerMessage::EntityDespawn { id, .. } if Some(*id) == *selected => {
                self.vanish(profile, action_playing, true);
                *selected = None;
            }
            ServerMessage::EntityState { id, state, .. }
                if Some(*id) == store.own() && state & state::DEAD != 0 =>
            {
                self.switch_off();
            }
            ServerMessage::EntityState { id, .. } if Some(*id) == *selected => {
                if store.get(*id).is_some_and(|entity| entity.life != Life::Alive) && !dying_kept(*id) {
                    if keep_dead {
                        self.vanish(profile, action_playing, false);
                    } else {
                        self.vanish(profile, action_playing, true);
                        *selected = None;
                    }
                }
            }
            ServerMessage::EntitySpawn { id, .. } if Some(*id) == *selected => {
                self.vanish(profile, action_playing, true);
                *selected = None;
            }
            ServerMessage::Respawn { .. } | ServerMessage::EnterWorld { .. } => {
                self.switch_off();
                self.attack_sent = None;
                self.last_attack_change = None;
                self.stall_since = None;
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
    /// SKC-057 (Q-2289, Q-2384): the own cast with a cast time that switching auto-attack off, or on, failed before its
    /// fire; its aim ends
    /// after the frame's input ([`crate::front::FrontRuntime::finish_own_cast_cancel`]).
    pub cancelled_cast: Option<u32>,
    /// INP-063, SKC-043 (Q-2441): a try of the automatic skill found its way blocked: SKC-043's line is printed.
    pub sight_refused: bool,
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

    /// HUD-050: a selection that is gone, fading out or hidden is cleared; auto-attack goes off, or, while the own
    /// skill action plays, once it has ended (SKC-057, Q-2319).
    pub fn prune_selection(&mut self, profile: &Profile) -> bool {
        if self.selected.is_some_and(|id| {
            self.store
                .get(id)
                .is_none_or(|entity| entity.hidden_enemy() || entity.life == Life::Removing)
        }) {
            let playing = self.own_action_playing(profile);
            client_trace!(
                "select",
                "{:?} -> None: gone, hidden or removing (HUD-050), life {:?}",
                self.selected,
                self.selected
                    .and_then(|id| self.store.get(id))
                    .map(|entity| entity.life)
            );
            self.selected = None;
            self.targeting.vanish(profile, playing, false);
            self.targeting.confirmation = None;
            return true;
        }
        false
    }

    /// SKC-057 (Q-2319): the own main skill's action plays where a cause that acts on auto-attack would end it.
    pub(crate) fn own_action_playing(&self, profile: &Profile) -> bool {
        self.skills.own_action_playing(&self.store, profile)
    }

    /// SKC-057 (Q-2319): on the first frame after the own skill action has ended, a target that vanished while it
    /// played switches auto-attack off, with that loss's `attack_stop` line and the swing's cut (ENT-060). Returns
    /// whether it did.
    pub(crate) fn notice_vanished(&mut self, profile: &Profile) -> bool {
        if self.targeting.vanished.is_none() || self.own_action_playing(profile) {
            return false;
        }
        let clear = self.targeting.vanished.take() == Some(true);
        self.targeting.vanish(profile, false, clear);
        true
    }

    /// SKC-057 (Q-2319, Q-2328, Q-2384, Q-2391): auto-attack went off, whatever the cause (the action, a movement
    /// key in a click-to-move view, a stun, the own death, a lost target once the action has ended): the own skill
    /// action ends on this frame, and before the fire of the own main cast with a cast time that cast fails
    /// ([`Self::cancel_own_cast_before_fire`], `busy_through_action` only). Its `SkillCancel` goes out besides the
    /// movement key's step, which interrupts it on the server as well (`moved`, SKS-035): what reaches the server
    /// first ends the cast, a cancel without a cast is ignored (SKS-041), and the failure line prints once
    /// (SKC-056). Every switch-off comes here, so no cause sends a cancel of its own; a movement command's press fails
    /// the cast by itself too (Q-2399), and a cast already failed on the frame leaves nothing to cancel again.
    fn end_cut_skill_action(
        &mut self,
        controls: &mut WorldControls,
        profile: &Profile,
        now: f64,
        effects: &mut Effects,
    ) {
        if self.targeting.take_action_cut()
            && !self.end_own_skill_action(controls, profile, now)
            && let Some(token) = self.cancel_own_cast_before_fire(controls, profile, &mut effects.messages)
        {
            effects.cancelled_cast = Some(token);
        }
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
            let playing = self.own_action_playing(profile);
            client_trace!(
                "select",
                "{:?} -> None: a corpse (HUD-050, clear_dead = corpse)",
                self.selected
            );
            self.selected = None;
            self.targeting.vanish(profile, playing, true);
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
            client_trace!("select", "{selection:?} again: unchanged, nothing sent");
            return;
        }
        client_trace!(
            "select",
            "{old:?} -> {selection:?}: Target goes out, auto-attack stops (INP-061)"
        );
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
            controls.face_from(
                entity.motion.displayed.position,
                "auto-attack on a non-hostile target (INP-063)",
            );
        } else if !self.targeting.attacking {
            let target = entity.id;
            let distance = self.attack_distance(entity, scene, rules);
            let attackable = self.attackable(entity, controls, rules, distance, true);
            self.targeting.attacking = true;
            // ENT-060 (Q-2316): switching on against an attackable target cuts the playing swing.
            self.targeting.swing_cut |= attackable;
            // SKC-035 (Q-2319, Q-2385): switching auto-attack on empties the skill queue.
            self.skills.empty_queue();
            self.targeting.battle_music = true;
            client_trace!(
                "auto",
                "auto-attack switches on against {target} (attackable {attackable}, automatic skill {:?}, distance \
                 limit {distance:.2})",
                auto_attack_skill(rules.content, &self.store)
            );
            effects.lines.push(("attack_start", Some(target)));
            if !attackable {
                self.targeting.unreachable_reports += 1;
                effects.lines.push(("attack_unreachable", None));
            }
            if rules.automatic_skill_attack(&self.store) {
                // INP-063 (Q-2441): the switch-on is the first try of the shot's way.
                let sent = self.targeting.sight_gate(target, now, effects);
                self.targeting.sync_attack(sent, now, true, effects);
            } else if attackable && controls.camera.click_to_move(&rules.content.profile) {
                controls.face_from(
                    entity.motion.displayed.position,
                    "auto-attack switching on in a click-to-move view (INP-063)",
                );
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
        // INP-085, SKC-057 (Q-2337): with `skills.busy_through_action` a run-up under way goes on through an own instant
        // main cast, INP-084 steering it, and arriving ends the cast's action; a new one doesn't start until the cast
        // no longer holds the lock. A cast with a cast time stops the player first (SKC-051), which ends the run-up;
        // so no run-up starts before its fire, and none fails it (Q-2399).
        let profile = &rules.content.profile;
        let through_cast = |entity: &Entity| {
            controls.chasing() == Some(entity.id) && self.skills.instant_main_lock(&self.store, profile)
        };
        let target = self.attack_target(rules).filter(|entity| {
            self.targeting.attacking
                && controls.camera.click_to_move(profile)
                && !controls.attack_locked_but_casting()
                && (!controls.mover.locks.casting || through_cast(entity))
                && !rules.automatic_skill_attack(&self.store)
                && (rules.content.profile.bool("controls.chase_after_swing") != Some(true)
                    || self.store.own_swing_ready(now))
        });
        // REF-014 (Q-2073): a capture replay's `chase_stop` keeps its chase whatever INP-085's conditions say.
        controls.stop_chase_except(target.map(|entity| entity.id).or(controls.kept_chase()));
        if let Some(entity) = target {
            let distance = self.attack_distance(entity, scene, rules);
            if !self.attackable(entity, controls, rules, distance, true) {
                controls.face_for_approach(entity.motion.displayed.position);
                controls.chase(entity.id, distance);
            }
        }
    }

    /// ENT-060 (Q-2289): auto-attack is on against the selected target and the own entity may swing at it:
    /// auto-attack is not the automatic skill's, and no lock (a main cast among them, SKC-057) forbids attacking. A
    /// dying target kept selected (HUD-050) keeps it armed, so the standing repeats run on until the loss cuts the
    /// swing (Q-2379).
    fn own_swing_armed(&self, controls: &WorldControls, rules: &Rules<'_>) -> bool {
        self.targeting.attacking
            && !controls.attack_locked()
            && !rules.automatic_skill_attack(&self.store)
            && (self.attack_target(rules).is_some()
                || self
                    .selected
                    .and_then(|id| self.store.get(id))
                    .is_some_and(|entity| kept_while_dying(&rules.content.profile, entity)))
    }

    /// ENT-060, INP-063 (Q-2381): a dying target kept selected (HUD-050) is not attackable, so on the frame the
    /// interval next passes the chain ends and the playing swing is cut, and the figure goes to its stance.
    fn dying_target_cuts_swing(&self, rules: &Rules<'_>, now: f64) -> bool {
        self.selected
            .and_then(|id| self.store.get(id))
            .is_some_and(|entity| kept_while_dying(&rules.content.profile, entity))
            && self.store.own_swing_ready(now)
            && self
                .store
                .own_entity()
                .and_then(|own| own.animation_layers().1)
                .is_some_and(|(name, _)| matches!(name, "attack" | "attack_moving"))
    }

    fn update_attack(
        &mut self,
        controls: &mut WorldControls,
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
        // SKC-057 (Q-2319): a target lost while the own skill action plays is noticed when it has ended.
        if lost && !self.own_action_playing(&rules.content.profile) {
            self.targeting.switch_off();
        }
        // INP-063 (Q-2441): the automatic skill's `AttackStart` waits for a free way.
        let sent = match target {
            Some(id) if automatic => self.targeting.sight_gate(id, now, effects),
            other => other,
        };
        self.targeting.sync_attack(sent, now, automatic, effects);
        let swinging = target.is_some() && !automatic && !controls.attack_locked();
        let profile = &rules.content.profile;
        let stalled = target.filter(|_| swinging);
        let intervals = profile.int(COMBAT_STALL_INTERVALS).unwrap_or(2);
        if self
            .targeting
            .stall(stalled, self.attack_interval, intervals, now, effects)
            && let Some(id) = stalled
            && controls.camera.click_to_move(profile)
        {
            // INP-063 (Q-1753): in a click-to-move view the resend steps in by `combat.approach_margin`.
            let margin = profile.float(COMBAT_APPROACH_MARGIN).unwrap_or(0.25).max(0.0);
            controls.step_in(id, margin as f32);
        }
        swinging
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
        // INP-066 (Q-2580): every frame's cursor is kept, so that the next frame can tell whether it moved.
        let cursor = input.routed.mouse.cursor;
        let moved = std::mem::replace(&mut self.targeting.cursor, cursor) != cursor;
        if !input.routed.world_handlers {
            return effects;
        }
        let left = input.routed.mouse.left;
        if let Some(aim) = self.targeting.aim {
            effects.suppress_left = true;
            if aim.fixed_at.is_none() {
                // INP-066 (Q-2580): with `aim.follow = frame` the point is picked every frame. With `cursor` it is
                // picked only on a frame whose cursor position differs from the frame before (or on the first frame
                // of an aim with no point to begin at); while the cursor rests the point stays where it is in the
                // world, however the player or the camera moves, and the target under the cursor is looked for on
                // the picking frames only. The fixing press takes the point as it stands.
                let follow = cs_profile::engine::skills_ui::aim_follow(&rules.content.profile);
                let pick = follow == AimFollow::Frame || moved || (!aim.begun && aim.point.is_none());
                let point = if pick {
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
                    hit.map(|(point, _)| point)
                } else {
                    aim.point
                };
                if point.is_some() {
                    self.targeting.last_aim_point = point;
                }
                // INP-066 (Q-2397): with `aim.ordinary_press` the fixing press is also INP-060's steps 1 and 3,
                // without the movement, and "a press INP-040 ignores for a held movement key is ignored here too,
                // and aiming goes on". INP-040: "The left press is ignored while a key bound to `move_forward` or
                // `auto_run` is down" (Q-1597); "A left double-click is not ignored under `move_forward` or
                // `auto_run`" (Q-1594).
                let ordinary = left.press
                    && cs_profile::engine::skills_ui::Settings::from_profile(&rules.content.profile)
                        .aim_ordinary_press;
                let movement = input.routed.movement_keys();
                let ignored = ordinary && !left.double && (movement.forward || movement.auto_run);
                let fixed = left.press && point.is_some() && !ignored;
                if fixed
                    && ordinary
                    && let Some(ray) = input.ray
                {
                    self.aim_press(scene, rules, controls, ray, &mut effects);
                }
                // INP-066 (Q-2395): the press arms no hold, so however long the button is held it never steers.
                self.targeting.aim = Some(GroundAim {
                    point,
                    fixed_at: fixed.then_some(input.time.now),
                    begun: true,
                    ..aim
                });
            }
            return effects;
        }
        let action = |name: &str| input.routed.actions.iter().any(|action| action == name);
        let casting = controls.mover.locks.casting;
        let click_move = controls.camera.click_to_move(&rules.content.profile);
        for &name in TARGET_ACTIONS {
            if action(name) && crate::world::client_trace::on() {
                let refused = [
                    (controls.blinded, "blinded"),
                    (controls.mover.form.disables(name), "the form disables it"),
                    (
                        casting,
                        "the own main cast holds the cast lock (HUD-051, SKC-057): the selection is refused, the \
                         nearest-enemy and nearest-party keys still turn (Q-2644)",
                    ),
                    (controls.mover.locks.dead, "dead"),
                ]
                .into_iter()
                .filter_map(|(refused, why)| refused.then_some(why))
                .collect::<Vec<_>>();
                crate::world::client_trace::line(
                    "nearest",
                    format_args!(
                        "{name} pressed; selected {:?}; {}; candidates from {:.2?}: {}",
                        self.selected,
                        if refused.is_empty() {
                            "not refused".to_owned()
                        } else {
                            format!("refused: {}", refused.join(", "))
                        },
                        controls.mover.position.to_array(),
                        nearest_candidates(
                            name,
                            rules,
                            &self.store,
                            &self.targeting.party,
                            controls.mover.position
                        )
                    ),
                );
            }
            // INP-062, HUD-051, SKC-057 (Q-2644): the own main cast's lock refuses the key's selection, but the
            // nearest-enemy and nearest-party keys still look for their candidate and turn the player smoothly toward
            // it; the selection stays as it was. Blindness, the form and death refuse the key whole.
            if action(name)
                && !controls.blinded
                && !controls.mover.form.disables(name)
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
                let miss_clears = targeting_miss_clears(&rules.content.profile).any(|action| action == name);
                client_trace!(
                    "nearest",
                    "{name} chose {candidate:?} (INP-062){}",
                    match (candidate, miss_clears) {
                        _ if casting => ": the cast lock keeps the selection as it was (Q-2644)",
                        (Some(_), _) => "",
                        (None, true) => ": none found, the selection is cleared (targeting.miss_clears)",
                        (None, false) => ": none found, the selection is kept",
                    }
                );
                if !casting && (candidate.is_some() || miss_clears) {
                    self.select(candidate.map(Selection::Entity), &mut effects);
                }
                if matches!(name, "target_nearest_enemy" | "target_nearest_party")
                    && let Some(entity) = candidate.and_then(|id| self.store.get(id))
                {
                    controls.face_from(
                        entity.motion.displayed.position,
                        if casting {
                            "the nearest-target key under the cast lock (INP-062, Q-2644)"
                        } else {
                            "the nearest-target key (INP-062)"
                        },
                    );
                }
            }
        }
        if action("auto_attack") && !controls.mover.form.disables("auto_attack") {
            let profile = &rules.content.profile;
            if self.targeting.attacking {
                self.targeting.stop(&mut effects);
                controls.stop_chase();
                // SKC-057 (Q-2289, Q-2384, Q-2391): switching auto-attack off ends the own skill action after its
                // fire, and fails the own cast with a cast time before it, also an item's cast still in its request
                // and the bow's automatic shot; at once, so the rest of this frame's input finds it ended.
                self.end_cut_skill_action(controls, profile, input.time.now, &mut effects);
            } else {
                // SKC-057 (Q-2289): switching it on against an attackable target ends the own skill action first, or
                // fails the own cast with a cast time before its fire, so its cast lock does not refuse the switch.
                let ends_action = controls.mover.locks.casting
                    && self.attack_target(rules).is_some_and(|entity| {
                        rules.combat_target(&self.store, entity, &self.targeting.party)
                            && self.attackable(
                                entity,
                                controls,
                                rules,
                                self.attack_distance(entity, scene, rules),
                                true,
                            )
                    });
                if ends_action && !self.end_own_skill_action(controls, profile, input.time.now) {
                    effects.cancelled_cast =
                        self.cancel_own_cast_before_fire(controls, profile, &mut effects.messages);
                }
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

    /// The character a left press along `ray` lands on (INP-050 to INP-053), and whether the press selects it: a
    /// character that is not selectable lands the press but clears the selection; while the own skill action holds
    /// the cast lock (`casting`, SKC-057) none is selected, and the selection is not cleared either (Q-2328).
    fn press_character(
        &self,
        scene: &mut impl PickScene,
        rules: &Rules<'_>,
        ray: Ray,
        casting: bool,
    ) -> (Option<Pick>, bool) {
        let hit = character(scene, ray, &self.store, rules, Mode::Precise);
        let selectable = hit
            .and_then(|hit| self.store.get(hit.id))
            .is_some_and(|entity| rules.selectable(entity) && !casting);
        (hit, selectable)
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
        // refused (SKC-057, INP-055), and the movement it asks for acts (INP-088, Q-2289).
        if click_move {
            // INP-060 handles the press: it times a hold's steering (INP-082), whether it lands
            // on a character, a corpse or open ground (`click` times that one again).
            controls.consume_click(now);
        }
        let (hit, selectable) = self.press_character(scene, rules, ray, controls.mover.locks.casting);
        if let Some(hit) = hit {
            effects.suppress_left = true;
            if !selectable {
                // SKC-057 (Q-2328): under the cast lock the press neither selects nor clears the selection.
                if !controls.mover.locks.casting {
                    self.select(None, effects);
                }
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
        self.press_nothing(scene, rules, controls, ray, effects);
    }

    /// INP-060 step 3, a left press on no character: auto-attack stops, an event object becomes the object target
    /// or the target is cleared, and a corpse under the cursor opens. The movement is the caller's.
    fn press_nothing(
        &mut self,
        scene: &mut impl PickScene,
        rules: &Rules<'_>,
        controls: &WorldControls,
        ray: Ray,
        effects: &mut Effects,
    ) {
        if controls.mover.locks.casting {
            // INP-060 step 3, SKC-057 (Q-2384, Q-2404): in a view where the press is no movement command, a press on
            // nothing before the fire of the own main cast with a cast time (a pressed skill's, or the bow's automatic
            // shot) still stops auto-attack, and going off fails that cast on this frame with its line, as R does
            // (`end_cut_skill_action` after the input); the selection stays (Q-2328). In a click-to-move view the
            // press is a movement command, whose step does both (Q-2391, Q-2399). After the fire, while the skill's
            // action plays, auto-attack stays on (Q-2328).
            if !controls.camera.click_to_move(&rules.content.profile)
                && self
                    .skills
                    .own_timed_before_fire(&self.store, &rules.content.profile)
                    .is_some()
            {
                self.targeting.stop(effects);
            }
            // No object target while casting, and the selection is not cleared either (SKC-057, Q-2328); a corpse
            // still opens (Q-1595), and open ground takes the press to the movement it asks for (INP-080; no lock,
            // Q-2289).
            if self.loot(scene, rules, controls.mover.position, ray, effects) {
                effects.suppress_left = true;
            }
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

    /// INP-066 (Q-2397): the press that fixes a ground aim, with `aim.ordinary_press`, does to the selection what a
    /// left press does (INP-060 steps 1 and 3), without the movement, the move marker or an attack: a character under
    /// the cursor becomes the target, and open ground clears the target and stops auto-attack.
    fn aim_press(
        &mut self,
        scene: &mut impl PickScene,
        rules: &Rules<'_>,
        controls: &WorldControls,
        ray: Ray,
        effects: &mut Effects,
    ) {
        let casting = controls.mover.locks.casting;
        match self.press_character(scene, rules, ray, casting) {
            (Some(hit), true) => self.select(Some(Selection::Entity(hit.id)), effects),
            // SKC-057 (Q-2328): under the cast lock the press neither selects nor clears the selection.
            (Some(_), false) if !casting => self.select(None, effects),
            (Some(_), false) => {}
            (None, _) => self.press_nothing(scene, rules, controls, ray, effects),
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
            // Q-1753: the last `SelfStats.attack_reach` in place of the weapon's once one has arrived.
            let reach = self.attack_reach.unwrap_or(reach);
            let server_reach = share * (player_radius + radius) + f64::from(reach) + slack;
            let mut limit = server_reach - margin;
            // Q-1780: a positive `SelfStats.attack_centre_limit` also caps it at that limit less the margin, as the
            // server refuses a centre distance at or beyond the limit however large the target's reach term.
            if let Some(centre) = self.attack_centre_limit.filter(|centre| *centre > 0.0) {
                limit = limit.min(f64::from(centre) - margin);
            }
            distance.min(limit.max(0.0) as f32)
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
    /// The aim's [`GroundAim::serial`] and the marker effect placed for it.
    marker: Option<(u32, u64)>,
    circle: Vec<u64>,
    ring: AimRing,
    /// The serial of the aim the ring last turned for: a new aim starts it from φ = ρ = 0 (Q-2396).
    serial: Option<u32>,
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
fn skc_044_q2395_a_nations_ring_is_drawn_at_its_own_size() {
    let aim = |scaled| GroundAim {
        effect: 7,
        radius: 3.0,
        scaled,
        serial: 1,
        point: None,
        fixed_at: None,
        begun: false,
    };
    assert_eq!(aim(true).marker_scale(1.0), Some(2.0));
    assert_eq!(aim(true).marker_scale(4.0), Some(0.0));
    assert_eq!(aim(false).marker_scale(1.0), None);
}

#[cfg(test)]
#[test]
fn inp_066_circle_growth_rotation_and_reset() {
    // Q-2396: an aim begun anew starts the circle from φ = ρ = 0; the same aim keeps turning it.
    let mut effects = AimEffects::default();
    effects.follow(Some(1));
    effects.ring.advance(1.5, 0.75, 0.5);
    effects.follow(Some(1));
    assert_eq!((effects.ring.phase, effects.ring.radius), (0.5, 0.75));
    effects.follow(Some(2));
    assert_eq!((effects.ring.phase, effects.ring.radius), (0.0, 0.0));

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
        self.follow(aiming.map(|aim| aim.serial));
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
        if let Some((aim_serial, serial)) = self.marker
            && live.is_none_or(|(aim, _)| aim.serial != aim_serial)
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
                .is_some_and(|(_, serial)| effects.move_point_effect(serial, Some(point)))
            && let Some(asset) = self.asset(aim.effect, assets, effects)?
        {
            // SKC-044 (Q-2395): a nation's ring at its own size (scale 1), otherwise the skill's effect scaled to the
            // radius.
            let scale = aim.marker_scale(shrink).unwrap_or(1.0);
            self.marker = Some((
                aim.serial,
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

    /// Q-2396: an aim begun anew, the same skill's included, turns its circle effects from φ = ρ = 0.
    fn follow(&mut self, serial: Option<u32>) {
        if serial != self.serial {
            self.ring = AimRing::default();
            self.serial = serial;
        }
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

    /// How many times switching auto-attack on has reported the target cannot be reached (INP-063's
    /// `attack_unreachable`) in this world; 0 outside one.
    pub fn world_unreachable_reports(&self) -> usize {
        self.world_entities
            .as_ref()
            .map_or(0, |entities| entities.targeting.unreachable_reports)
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

    /// SKC-044: ground aiming begins, or begins anew (Q-2396), with the skill's `target_effect` as `effect`. The marker
    /// is the effect of the first `aim.marker_effects` row with the player's nation, at its own size (Q-2395); without
    /// one, `effect` or `aim.marker_effect`, scaled to the radius.
    pub fn aim_at_ground(&mut self, effect: Option<u32>, radius: f32) {
        if radius.is_finite()
            && radius >= 0.0
            && let Some(entities) = &mut self.world_entities
        {
            let options = cs_profile::engine::skills_ui::Options::from_profile(&self.content.profile);
            let nation = entities.store.own_entity().map(|own| own.nation);
            let ring = options
                .aim_marker_effects
                .iter()
                .find(|row| Some(row.nation) == nation);
            let (effect, scaled) = match ring {
                Some(row) => (row.effect, false),
                None => (
                    effect
                        .filter(|&id| id != 0)
                        .or(options.aim_marker_effect)
                        .unwrap_or_default(),
                    true,
                ),
            };
            entities.targeting.aims = entities.targeting.aims.wrapping_add(1);
            // INP-066 (Q-2580): with `aim.follow = cursor` the aim begins at the point the last aim had in this zone,
            // fixed or not; without one it picks on its first frame. With `frame` it picks on every frame anyway.
            let point = entities
                .targeting
                .last_aim_point
                .filter(|_| options.aim_follow == AimFollow::Cursor);
            entities.targeting.aim = Some(GroundAim {
                effect,
                radius,
                scaled,
                serial: entities.targeting.aims,
                point,
                fixed_at: None,
                begun: false,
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
        self.drop_target_for_placed_cast();
        // INP-063, SKC-043 (Q-2441): the automatic skill's sight test, for this frame's attack decisions.
        let sight = self.automatic_sight(world, &*scene);
        if let Some(entities) = &mut self.world_entities {
            entities.targeting.sight = sight;
        }
        let gm = self.world_gm();
        let merchant = self.merchant_own_open();
        let room_holds_movement = self.social_room_movement();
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
            let profile = &self.content.profile;
            if entities.notice_vanished(profile)
                | entities.prune_selection(profile)
                | entities.prune_corpse_selection(profile)
            {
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
            // REF-014 (Q-2073): a capture replay's `chase_stop` chase keeps its target's position after it dies.
            let kept = controls.kept_chase();
            controls.set_follow_positions(store.remote().filter_map(|entity| {
                (entity.kind.is_character()
                    && (entity.life == Life::Alive || Some(entity.id) == kept)
                    && !entity.hidden_enemy())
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
        if room_holds_movement {
            input.mouse.left = Default::default();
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
        let pixel_offset = cs_render::settings::pixel_center_offset(&self.content.profile);
        let ray = input
            .mouse
            .cursor
            .and_then(|cursor| cursor_ray(camera, cursor, size, pixel_offset));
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
        // SKC-057 (Q-2319, Q-2391): auto-attack gone off since the last frame (a cleared target, a stun, the own death)
        // or by this frame's input ends the own skill action before the movement step, or fails the cast before its
        // fire.
        entities.end_cut_skill_action(controls, &self.content.profile, self.time.now, &mut effects);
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
        if result.movement_changed {
            // SKC-057 (Q-2289, Q-2330, Q-2334): a movement command that changed the movement state ends the own skill
            // action, and so does any other change of it in the movement step: a blocked step (also each held key's
            // blocked command against an obstacle, INP-093), the arrival at a click-to-move destination, a follow's
            // start or reach, a stun's stop and `toggle_run` between walking and running.
            entities.end_own_skill_action(controls, &self.content.profile, self.time.now);
        }
        self.player.as_mut()?.sync_placement(controls, Some(entities));
        // INP-093 (Q-2330): a held key's command against an obstacle starts the moving clip before the stopped one.
        entities.store.pass_own_movement(controls.passed_moving());
        if result.cancel_auto_attack {
            entities.targeting.stop(&mut effects);
            controls.stop_chase();
        }
        // SKC-057 (Q-2319, Q-2391): a movement key in a click-to-move view, a stun or the own death switched
        // auto-attack off in the movement step: the own skill action ends on this frame too, or the cast before its
        // fire fails, its `SkillCancel` going out after the step.
        entities.end_cut_skill_action(controls, &self.content.profile, self.time.now, &mut effects);
        // SKC-057 (Q-2399): under `busy_through_action` a movement command's press (a movement key, `auto_run`, a
        // ground click) fails the own main cast with a cast time before its fire, in every view and whether or not
        // auto-attack is on, also when its step is blocked (INP-093) and no `MoveInput` goes out: `SkillCancel` goes
        // out after the step. A cast auto-attack's switch-off already failed on this frame is left alone, so one
        // cancel goes out. From the fire on the press changes nothing here (Q-2330). A run-up, the third such command,
        // cannot start before the fire: the cast holds `locks.casting`, under which `update_approach` starts none
        // (INP-085, Q-2337).
        if result.movement_press
            && let Some(token) =
                entities.cancel_own_cast_before_fire(controls, &self.content.profile, &mut effects.messages)
        {
            effects.cancelled_cast = Some(token);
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
        // ENT-060 (Q-2289): the interval's swing, its repeats and the swings of forward, backward, click-to-move
        // and stop commands; `auto_run` starts none. Auto-attack going off or on cuts the playing swing (Q-2316), and
        // so does the interval passing against a dying target (Q-2381).
        let armed = entities.own_swing_armed(controls, &rules);
        let dying_cut = armed && entities.dying_target_cuts_swing(&rules, self.time.now);
        let swing = OwnSwingFrame {
            armed,
            attackable,
            cut: entities.targeting.take_swing_cut() || dying_cut,
            command: result
                .movement
                .filter(|command| !command.auto_run)
                .map(|command| SwingCommand {
                    changed: command.changed,
                }),
        };
        entities.update_own_swing(self.time.now, swing);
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
                client_trace!(
                    "select",
                    "the movement step sends Target {{ none }} (a teleport's clear); selected {:?}, object {:?}",
                    entities.selected,
                    entities.targeting.object.map(|object| object.id)
                );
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
        self.target_lines(effects.lines);
        if effects.sight_refused {
            self.automatic_sight_refused();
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
        if let Some(token) = effects.cancelled_cast {
            self.finish_own_cast_cancel(token);
        }
        self.cursor.set_auto_attack(self.world_auto_attack());
        if self.ground_aim().is_some_and(|aim| aim.fixed_at.is_some()) {
            self.cursor.set_targeting(false);
        }
        self.advance_skill_checks(&world, scene);
        self.drop_target_for_placed_cast();
        self.update_target_bar(true);
        if let Some(entities) = &mut self.world_entities {
            entities.judge_stances(&self.content);
        }
        let marker = effects
            .marker
            .or(result.marker)
            .filter(|_| !self.input.world.ground_aiming);
        // INP-081, INP-093 (Q-2339): the marker on show, replaced by this frame's and gone when its time is up.
        if let Some(controls) = &mut self.world_controls {
            controls.show_marker(&self.content.profile, marker, self.time.now);
        }
        marker
    }

    /// The developer client trace at the end of a world frame, after its skill casts: the player's position and heading
    /// with the drawn `camera`'s yaw, the selection and the other held targets, auto-attack's state and queue, the
    /// own casts and queued uses, and the carried ammunition; each group logged when it changed.
    pub(crate) fn trace_client_frame(&mut self, camera: &Camera) {
        use crate::world::client_trace as trace;

        if !trace::on() {
            return;
        }
        let (Some(entities), Some(controls)) = (&self.world_entities, &self.world_controls) else {
            return;
        };
        trace::heading(
            controls.mover.heading,
            format_args!("a change after the movement step that no traced site saw"),
        );
        let own = entities.store.own_entity();
        trace::changed(
            "player",
            format!(
                "position {:.2?} heading {:.4} ({:.1} deg) mode {:?}; own figure heading {:?} goal {:?}; camera {:?} \
                 yaw {:.4} ({:.1} deg); facing {}; locks casting {} dead {} stunned {}",
                controls.mover.position.to_array(),
                controls.mover.heading,
                controls.mover.heading.to_degrees(),
                controls.mover.mode,
                own.map(|own| (own.motion.displayed.heading * 10_000.0).round() / 10_000.0),
                own.map(|own| (own.motion.goal_heading * 10_000.0).round() / 10_000.0),
                controls.camera.view(),
                camera.yaw,
                camera.yaw.to_degrees(),
                controls.trace_facing(),
                controls.mover.locks.casting,
                controls.mover.locks.dead,
                controls.mover.locks.stunned
            ),
        );
        let selected = entities.selected.map(|id| {
            entities.store.get(id).map_or_else(
                || format!("{id} (not known)"),
                |entity| {
                    format!(
                        "{id} {:?} life {:?} hp {}% hidden {} zone object {:?} at {:.2?} ({:.2} m)",
                        entity.kind,
                        entity.life,
                        entity.hp_pct,
                        entity.hidden_enemy(),
                        entity.zone_object,
                        entity.motion.displayed.position.to_array(),
                        entity.motion.displayed.position.distance(controls.mover.position)
                    )
                },
            )
        });
        trace::changed(
            "target",
            format!(
                "selected {}; world target {:?}; chase {:?}; {}",
                selected.unwrap_or_else(|| "none".to_owned()),
                self.world_target(),
                controls.chasing(),
                entities.skills.trace_targets()
            ),
        );
        trace::changed(
            "attack",
            format!(
                "{}; automatic skill {:?}; attack interval {:?}; automatic cast started {:?}",
                entities.targeting.trace_view(),
                auto_attack_skill(&self.content, &entities.store),
                entities.attack_interval,
                entities.skills.automatic_started.map(|at| (at * 1000.0).round())
            ),
        );
        trace::changed("skills", entities.skills.trace_view(&entities.store));
        if let Some(skill) = auto_attack_skill(&self.content, &entities.store) {
            trace::watch_ammo(self.trace_skill_items(skill));
        }
        let counts: Vec<_> = trace::ammo_items()
            .into_iter()
            .map(|item| (item, self.trace_carried(item)))
            .collect();
        trace::ammo_counts(counts);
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

    /// The targeting lines of a frame's [`Effects`] (`controls.messages`), with the entity's name.
    fn target_lines(&mut self, lines: Vec<(&'static str, Option<EntityId>)>) {
        for (role, entity) in lines {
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
    }

    /// INP-066 (Q-2564): an own ground cast with a cast time started (`aim.cast_clears_target`), on this frame's skill
    /// checks: the target is dropped at once and auto-attack stops with it. That switch-off does not cut the cast
    /// that caused it (SKC-057).
    fn drop_target_for_placed_cast(&mut self) {
        let Some(entities) = &mut self.world_entities else {
            return;
        };
        if !std::mem::take(&mut entities.skills.drops_target) {
            return;
        }
        let mut effects = Effects::default();
        let cut = entities.targeting.action_cut;
        entities.select(None, &mut effects);
        entities.targeting.action_cut = cut;
        if effects.messages.is_empty() {
            return;
        }
        if let Some(controls) = &mut self.world_controls {
            controls.stop_chase();
        }
        for message in effects.messages {
            self.send_input(message);
        }
        self.target_lines(effects.lines);
        self.cursor.set_auto_attack(self.world_auto_attack());
    }

    /// HUD-050, ENT-072, ENT-060 (Q-1606, Q-2379): the frame's selection after its entities were animated, which is
    /// where a dying character whose death clip has ended becomes a corpse (ENT-072). A selection that became a corpse
    /// (`hud.target.clear_dead = corpse`), vanished or turned hidden in that animation is cleared on this frame, not
    /// the next, and when that loss switched auto-attack off it is finished on this frame too: the playing own swing
    /// is cut, with a repeat this animation started as the last one ended (a corpse isn't attackable, so no swing
    /// goes on against it), and the `attack_stop` line of `controls.attack_stop_on_loss` prints. A loss the own skill
    /// action holds back (SKC-057) waits for it as before. Returns whether the selection was cleared.
    pub fn finish_entity_frame(&mut self) -> bool {
        let Some(entities) = &mut self.world_entities else {
            return false;
        };
        let profile = &self.content.profile;
        if !(entities.prune_selection(profile) | entities.prune_corpse_selection(profile)) {
            return false;
        }
        if let Some(controls) = &mut self.world_controls {
            controls.stop_chase();
        }
        if entities.targeting.take_swing_cut() {
            entities.update_own_swing(
                self.time.now,
                OwnSwingFrame {
                    cut: true,
                    ..OwnSwingFrame::default()
                },
            );
        }
        if entities.targeting.take_loss_line() {
            self.target_lines(vec![("attack_stop", None)]);
        }
        self.cursor.set_auto_attack(self.world_auto_attack());
        true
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

    fn describe_object(&self, index: usize) -> Option<String> {
        describe_placed_object(self.scene, index)
    }

    fn objects_around(&self, point: Vec3) -> Vec<String> {
        placed_objects_around(self.scene, point)
    }
}

/// A zone's placed objects, named for the developer sight check's report; no character, and no object pick: the
/// sight test tests no drawn object (ZON-049, Q-2646).
#[cfg(feature = "dev")]
pub(crate) struct SceneObjects<'a> {
    pub scene: &'a cs_engine::scene::WorldScene,
}

#[cfg(feature = "dev")]
impl PickScene for SceneObjects<'_> {
    fn character(&mut self, _: &Entity, _: Ray, _: bool) -> Option<PickHits> {
        None
    }

    fn object(&self, _: Ray, _: Option<u32>, _: bool) -> Option<EventObjectHit> {
        None
    }

    fn describe_object(&self, index: usize) -> Option<String> {
        describe_placed_object(self.scene, index)
    }

    fn objects_around(&self, point: Vec3) -> Vec<String> {
        placed_objects_around(self.scene, point)
    }
}

/// Developer diagnostics: the zone's placed object `index` in a few words: its shape resource, placement, event and
/// flags, and whether it is shown.
pub(crate) fn describe_placed_object(scene: &cs_engine::scene::WorldScene, index: usize) -> Option<String> {
    let zone = scene.zone_asset();
    let object = zone.objects.get(index)?;
    let shape = zone.shapes.get(object.shape as usize).map_or("?", String::as_str);
    let objects = scene.zone_objects();
    let placed = objects.placements().objects().get(index);
    Some(format!(
        "placed object #{index} shape {shape:?} at {:.2?} event {} kind {} nation {} part collision {} never culled \
         {} shown {:?} radius {:.2?}",
        object.position,
        object.event_id,
        object.event_kind,
        object.nation,
        object.flags.part_collision,
        object.flags.never_culled,
        placed.map(cs_world::zone::PlacedObject::is_visible),
        placed.map(cs_world::zone::PlacedObject::bounding_radius),
    ))
}

/// Developer diagnostics: the placed objects whose bounding sphere holds `point`, described, nearest first.
pub(crate) fn placed_objects_around(scene: &cs_engine::scene::WorldScene, point: Vec3) -> Vec<String> {
    let mut around: Vec<_> = scene
        .zone_objects()
        .placements()
        .objects()
        .iter()
        .enumerate()
        .filter_map(|(index, object)| {
            let distance = Vec3::from_array(object.placement().position).distance(point);
            (distance <= object.bounding_radius()).then_some((distance, index))
        })
        .collect();
    around.sort_by(|a, b| a.0.total_cmp(&b.0));
    around
        .into_iter()
        .filter_map(|(_, index)| describe_placed_object(scene, index))
        .collect()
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

/// REF-033 (ENT-120, INP-051): the window point where a replay step presses a character linked to the zone object
/// `event`. The world's press tests a linked character through its object (ZON-048), never at its own place, which
/// may be away from the object or out of view, so the point lies on the object as last drawn: on the vertical line
/// through the drawn box's centre, from the middle outwards, the first point in `view` whose ray from the eye lands
/// on the object, else the first point in `view`. None when no object of `event` was drawn in view.
#[cfg(feature = "dev")]
pub(in crate::front) fn linked_object_point(
    view: cs_render::hud::world_text::View,
    objects: &ZoneObjects<'_>,
    event: u32,
) -> Option<[f32; 2]> {
    event_shape_point(view, objects, event, None)
}

/// Q-2210 (REF-020A): the window point where a replay step acts on the zone object `event` that an `object`
/// placement names, at `near` (its zone object's position): as [`linked_object_point`], with the drawn shapes of
/// `event` taken nearest `near` first (by their drawn box's centre, on the ground), so of several shapes carrying one
/// event id the step acts on the one nearest the object the placement chose.
#[cfg(feature = "dev")]
pub(in crate::front) fn object_shape_point(
    view: cs_render::hud::world_text::View,
    objects: &ZoneObjects<'_>,
    event: u32,
    near: Vec3,
) -> Option<[f32; 2]> {
    event_shape_point(view, objects, event, Some(near))
}

/// The point [`linked_object_point`] finds on the drawn shapes of `event`, in drawing order or, with `near`, nearest
/// `near` first.
#[cfg(feature = "dev")]
fn event_shape_point(
    view: cs_render::hud::world_text::View,
    objects: &ZoneObjects<'_>,
    event: u32,
    near: Option<Vec3>,
) -> Option<[f32; 2]> {
    const SAMPLES: u16 = 32;
    let mut boxes = Vec::new();
    for &index in objects.drawable_indices() {
        let Some(object) = objects.placements().objects().get(index) else {
            continue;
        };
        if !object.is_visible() || object.placement().event_id != event {
            continue;
        }
        let (mut low, mut high) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
        objects.for_each_object_triangle(index, |vertices, _| {
            for vertex in vertices.into_iter().filter(|vertex| vertex.is_finite()) {
                low = low.min(vertex);
                high = high.max(vertex);
            }
        });
        if low.x <= high.x {
            boxes.push((low, high));
        }
    }
    if let Some(near) = near {
        let ground = |(low, high): &(Vec3, Vec3)| ((*low + *high) * 0.5 - near).with_y(0.0).length();
        boxes.sort_by(|a, b| ground(a).total_cmp(&ground(b)));
    }
    let mut first = None;
    for (low, high) in boxes {
        let centre = (low + high) * 0.5;
        let middle = SAMPLES / 2;
        let steps = (0..=middle).flat_map(|offset| [middle + offset, middle - offset]);
        for step in steps {
            let point = centre.with_y(low.y + (high.y - low.y) * f32::from(step) / f32::from(SAMPLES));
            let Some(pixel) = view.contains(point).then(|| view.project(point)).flatten() else {
                continue;
            };
            first.get_or_insert(pixel);
            let ray = Ray {
                origin: view.eye(),
                direction: (point - view.eye()).normalize_or_zero(),
            };
            if pick_object(objects, ray, Some(event), true).is_some() {
                return Some(pixel);
            }
        }
    }
    first
}

pub(crate) fn event_object(objects: &ZoneObjects<'_>, event: u32) -> Option<EventObject> {
    objects
        .placements()
        .objects()
        .iter()
        .find(|object| object.is_visible() && object.placement().event_id == event)
        .map(object_target)
}

#[cfg(feature = "dev")]
#[path = "press_point.rs"]
pub(crate) mod press_point;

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
                "name = 'reach-test'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['combat']",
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
                world.update_attack(&mut controls, &rules, &ModelRadii, now, &mut effects);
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
        world.update_attack(&mut controls, &rules, &ModelRadii, 2.5, &mut effects);
        assert_eq!(effects.messages.last(), Some(&ClientMessage::AttackStop));
    }

    /// REF-014 (Q-2073): a capture replay's `chase_stop` keeps the chase of its target until the stop point, inside
    /// the reach, when INP-085's conditions stop holding (here auto-attack turned off after the first frame). Without
    /// one, the approach drops the chase on the next frame and the player stands where it was.
    #[cfg(feature = "dev")]
    #[test]
    fn q2073_chase_stop_keeps_its_chase_whatever_inp_085_says() {
        const STOP: f32 = 1.0;
        for kept in [false, true] {
            let (content, mut world) = fixture();
            spawn_target(&mut world, &content, EntityKind::Monster, 2, Some(0.5));
            let rules = rules(&content);
            let target = world.store.get(TARGET).unwrap();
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
            if kept {
                controls.set_chase_stop(Some((TARGET, STOP)));
            }
            let mut effects = Effects::default();
            // INP-085: auto-attack on a target out of reach starts a chase (a click's INP-064 approach is a follow).
            world.select(Some(Selection::Entity(TARGET)), &mut effects);
            world.attack(&mut controls, &rules, &ModelRadii, 0.0, &mut effects);
            assert!(world.targeting.attacking);
            let mut reached = None;
            let mut stood = None;
            for number in 1..=256 {
                let now = number as f64 / 64.0;
                world.update_approach(&mut controls, &rules, &ModelRadii, now);
                if number == 1 {
                    assert_eq!(controls.kept_chase(), kept.then_some(TARGET));
                }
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
                if number == 1 {
                    assert_ne!(controls.mover.mode, Mode::Stopped, "the chase did not start");
                    world.targeting.attacking = false;
                    stood = Some(controls.mover.position);
                }
                if result.reached_follow_target.is_some() {
                    reached = result.reached_follow_target;
                    break;
                }
            }
            let distance = horizontal(controls.mover.position, TARGET_POSITION);
            if kept {
                assert_eq!(reached, Some(TARGET));
                assert!((distance - STOP).abs() <= 0.002, "stopped at {distance} m");
            } else {
                assert_eq!(reached, None);
                assert_eq!(controls.mover.mode, Mode::Stopped);
                let moved = horizontal(controls.mover.position, stood.unwrap());
                assert!(moved < 0.5, "moved {moved} m after the chase was dropped");
                assert!(distance > SERVER_LIMIT, "stopped at {distance} m");
            }
        }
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
                world.update_attack(&mut controls, &rules, &ModelRadii, now, &mut effects);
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
        world.update_attack(&mut controls, &rules, &ModelRadii, 3.0, &mut effects);
        controls.mover.position.y -= 5.0;
        world.update_attack(&mut controls, &rules, &ModelRadii, 3.5, &mut effects);
        assert!(effects.messages.is_empty(), "{:?}", effects.messages);
        controls.mover.position = raised - Vec3::new(0.0, 1.0, 1.8);
        world.update_attack(&mut controls, &rules, &ModelRadii, 4.0, &mut effects);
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

    fn attack_reach(attack_reach: Option<f32>) -> ServerMessage {
        reach_stats(attack_reach, None)
    }

    fn reach_stats(attack_reach: Option<f32>, attack_centre_limit: Option<f32>) -> ServerMessage {
        ServerMessage::SelfStats {
            hp: 100,
            hp_max: 100,
            mp: 0,
            mp_max: 0,
            stats: vec![],
            experience: 0,
            hp_source: None,
            attack_interval: None,
            attack_reach,
            attack_centre_limit,
        }
    }

    /// INP-064 (Q-1753): the server reach clamp uses the weapon's `reach` until a `SelfStats.attack_reach` arrives,
    /// then the last one received, which a `SelfStats` without one keeps.
    #[test]
    fn q_1753_the_reach_clamp_uses_the_last_self_stats_attack_reach() {
        let (content, mut world) = fixture();
        spawn_target(&mut world, &content, EntityKind::Monster, 2, Some(0.5));
        let rules = rules(&content);
        let distance = |world: &WorldEntities| {
            world.attack_distance(world.store.get(TARGET).unwrap(), &ModelRadii, &rules)
        };
        // 0.25 × (1.5 + 0.5) + the weapon's 1 m + 0.375 - 0.125.
        assert_eq!(distance(&world), SERVER_LIMIT);
        assert!(world.observe(&attack_reach(None), &content, 0.5));
        assert_eq!(distance(&world), SERVER_LIMIT, "no attack_reach yet");
        // 0.25 × (1.5 + 0.5) + 2 m + 0.375 - 0.125.
        assert!(world.observe(&attack_reach(Some(2.0)), &content, 1.0));
        assert_eq!(distance(&world), 2.75);
        assert!(world.observe(&attack_reach(None), &content, 1.5));
        assert_eq!(distance(&world), 2.75, "kept through a SelfStats without one");
        assert!(world.observe(&attack_reach(Some(0.5)), &content, 2.0));
        assert_eq!(distance(&world), 1.25);
    }

    /// A scene whose characters are 30 m wide, so the model rule (31 m) never limits the approach.
    struct HugeRadii;

    impl PickScene for HugeRadii {
        fn character(&mut self, entity: &Entity, ray: Ray, coarse: bool) -> Option<PickHits> {
            ModelRadii.character(entity, ray, coarse)
        }

        fn radius(&self, _: &Entity) -> Option<f32> {
            Some(30.0)
        }

        fn object(&self, _: Ray, _: Option<u32>, _: bool) -> Option<EventObjectHit> {
            None
        }
    }

    /// A huge target: 0.25 × (1.5 + 53.7) = a 13.8 m radii term.
    const HUGE_REACH_RADIUS: f32 = 53.7;
    /// Its reach edge less the margin: 13.8 + the weapon's 1 m + 0.375 − 0.125.
    const HUGE_REACH_STOP: f32 = 15.05;
    /// A centre limit of 15 less the 0.125 m margin.
    const CENTRE_STOP: f32 = 14.875;

    /// INP-064 (Q-1780): a positive `SelfStats.attack_centre_limit` caps the server reach clamp at that limit less
    /// `combat.approach_margin`; one without it keeps the last, 0 turns it off, the cap is floored at 0, and the
    /// limit does not touch a player target.
    #[test]
    fn inp_064_q_1780_the_reach_clamp_stays_inside_the_centre_limit() {
        let (content, mut world) = fixture();
        spawn_target(
            &mut world,
            &content,
            EntityKind::Monster,
            2,
            Some(HUGE_REACH_RADIUS),
        );
        let monster_rules = rules(&content);
        let distance = |world: &WorldEntities| {
            world.attack_distance(world.store.get(TARGET).unwrap(), &HugeRadii, &monster_rules)
        };
        let near = |value: f32, expected: f32| (value - expected).abs() < 1e-4;
        assert!(near(distance(&world), HUGE_REACH_STOP), "{}", distance(&world));
        assert!(world.observe(&reach_stats(None, Some(15.0)), &content, 0.5));
        assert!(near(distance(&world), CENTRE_STOP), "{}", distance(&world));
        assert!(world.observe(&reach_stats(Some(1.0), None), &content, 1.0));
        assert!(
            near(distance(&world), CENTRE_STOP),
            "kept through a SelfStats without one"
        );
        // A reach edge already inside the limit is not moved by it.
        assert!(world.observe(&reach_stats(Some(0.5), Some(30.0)), &content, 1.5));
        assert!(
            near(distance(&world), HUGE_REACH_STOP - 0.5),
            "{}",
            distance(&world)
        );
        assert!(world.observe(&reach_stats(Some(1.0), Some(0.0)), &content, 2.0));
        assert!(near(distance(&world), HUGE_REACH_STOP), "0 turns it off");
        assert!(world.observe(&reach_stats(None, Some(0.1)), &content, 2.5));
        assert_eq!(distance(&world), 0.0, "floored at 0");

        // Player targets keep the model distance.
        let (content, mut world) = fixture();
        spawn_target(
            &mut world,
            &content,
            EntityKind::Player,
            2,
            Some(HUGE_REACH_RADIUS),
        );
        assert!(world.observe(&reach_stats(None, Some(15.0)), &content, 0.5));
        assert_eq!(
            world.attack_distance(world.store.get(TARGET).unwrap(), &HugeRadii, &rules(&content)),
            31.0
        );
    }

    /// Runs auto-attack on a huge monster 19 m ahead from the origin with the centre limit `limit` and returns
    /// the horizontal centre distance the approach stopped at, checking that `AttackStart` went out there.
    fn huge_target_approach(limit: Option<f32>) -> (f32, FrontContent, WorldEntities, WorldControls) {
        let (content, mut world) = fixture();
        let at = Vec3::new(0.0, 0.0, 19.0);
        spawn_target_at(
            &mut world,
            &content,
            EntityKind::Monster,
            2,
            Some(HUGE_REACH_RADIUS),
            at,
        );
        assert!(world.observe(&reach_stats(Some(1.0), limit), &content, 0.0));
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
        let target = world.store.get(TARGET).unwrap();
        controls.set_entity_contacts(std::iter::once((TARGET, target.contact().unwrap())));
        let mut effects = Effects::default();
        {
            let rules = rules(&content);
            world.left_press(
                &mut HugeRadii,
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
            for number in 1..=256 {
                let now = number as f64 / 64.0;
                world.update_approach(&mut controls, &rules, &HugeRadii, now);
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
                    world.attack(&mut controls, &rules, &HugeRadii, now, &mut effects);
                    world.update_attack(&mut controls, &rules, &HugeRadii, now, &mut effects);
                    break;
                }
                assert!(effects.messages.is_empty());
            }
            assert_eq!(reached, Some(TARGET));
            assert_eq!(controls.mover.mode, Mode::Stopped);
            assert_eq!(effects.messages, [ClientMessage::AttackStart { target: TARGET }]);
        }
        let stopped = horizontal(controls.mover.position, at);
        (stopped, content, world, controls)
    }

    /// INP-064, INP-063 (Q-1780): against a target whose reach term is 13.8 m, the approach with a 15 m centre
    /// limit stops inside 15 − the margin rather than at the reach edge (15.05 m), where every swing is refused;
    /// standing at the limit itself is out of reach, so `AttackStart` is withdrawn. Without the limit the stop is
    /// the reach edge, as before.
    #[test]
    fn inp_064_q_1780_the_approach_stops_inside_the_centre_limit() {
        let (stopped, _, _, _) = huge_target_approach(None);
        assert!(
            stopped <= HUGE_REACH_STOP && stopped > HUGE_REACH_STOP - 0.08,
            "stopped at {stopped} m without a limit"
        );

        let (stopped, content, mut world, mut controls) = huge_target_approach(Some(15.0));
        assert!(
            stopped <= CENTRE_STOP && stopped > CENTRE_STOP - 0.08,
            "stopped at {stopped} m with a 15 m limit"
        );
        let rules = rules(&content);
        let mut effects = Effects::default();
        controls.mover.position = Vec3::new(0.0, 0.0, 4.0);
        world.update_attack(&mut controls, &rules, &HugeRadii, 2.5, &mut effects);
        assert_eq!(
            effects.messages,
            [ClientMessage::AttackStop],
            "15 m from the centre"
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
                    "name = 'hold-test'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['move']",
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
        session::messages::{
            CharState, DespawnReason, MoveMode as WireMode, SocialTag, SpawnPlayer, Standing,
        },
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
        /// Whether the characters have a collision part (CHR-050); without one only their bounds are hit.
        collision: bool,
        /// Whether the ray misses the collision part while it hits the bounding box (Q-2476).
        misses_collision: bool,
        /// Whether the characters are drawn by their base body only (INP-051 step 1).
        base_only: bool,
        object: Option<EventObjectHit>,
    }

    fn everything() -> Picks {
        Picks {
            characters: true,
            collision: true,
            misses_collision: false,
            base_only: false,
            object: None,
        }
    }

    impl PickScene for Picks {
        fn character(&mut self, entity: &Entity, _: Ray, _: bool) -> Option<PickHits> {
            let point = entity.motion.displayed.position;
            (self.characters || !entity.kind.is_character()).then_some(PickHits {
                bounds: Some(point),
                has_collision: self.collision,
                collision: (self.collision && !self.misses_collision).then_some(point),
                detail: Some(point),
                base_only: self.base_only,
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
                "name = 'audit-test'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = [{}]",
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
                player: (kind == EntityKind::Player).then_some(SpawnPlayer { race: 1, class: 1 }),
                wear: None,
                social: (kind == EntityKind::Player).then_some(SocialTag {
                    clan: None,
                    mark: 0,
                    room: None,
                }),
                standing: (kind == EntityKind::Player).then_some(Standing { title: 0, flags: 0 }),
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

    /// INP-052 and INP-065: a right press on the selected NPC talks to it when its look has no collision part
    /// (CHR-050 makes the part optional): the coarse pick tests such a character against its bounding box.
    #[test]
    fn inp_052_a_right_press_talks_to_an_npc_without_a_collision_part() {
        let (content, mut world) = fixture(&[], &[]);
        spawn(
            &mut world,
            &content,
            MONSTER,
            EntityKind::Npc,
            Vec3::new(0.0, 0.0, 2.0),
        );
        world.select(Some(Selection::Entity(MONSTER)), &mut Effects::default());
        let mut controls = controls(&content, "orbit");
        let mut bounds_only = Picks {
            collision: false,
            ..everything()
        };
        let (effects, _) = Frame {
            content: &content,
            world: &mut world,
            controls: &mut controls,
        }
        .run(&mut bounds_only, 0.05, routed(RIGHT, NONE), false);
        assert_eq!(effects.messages, [ClientMessage::Interact { target: MONSTER }]);
    }

    /// INP-052 (Q-2476): the coarse pick tests a character against its bounding box even when its look has a
    /// collision part, so a right press that misses the part but hits the box still finds the NPC or player.
    #[test]
    fn inp_052_q2476_a_right_press_tests_the_box_not_the_collision_part() {
        for kind in [EntityKind::Npc, EntityKind::Player] {
            let (content, mut world) = fixture(&[], &[]);
            spawn(&mut world, &content, MONSTER, kind, Vec3::new(0.0, 0.0, 2.0));
            world.select(Some(Selection::Entity(MONSTER)), &mut Effects::default());
            let mut controls = controls(&content, "orbit");
            let mut box_only = Picks {
                misses_collision: true,
                ..everything()
            };
            let (effects, _) = Frame {
                content: &content,
                world: &mut world,
                controls: &mut controls,
            }
            .run(&mut box_only, 0.05, routed(RIGHT, NONE), false);
            if kind == EntityKind::Npc {
                assert_eq!(effects.messages, [ClientMessage::Interact { target: MONSTER }]);
            } else {
                assert_eq!(effects.window, Some("player_menu"));
            }
        }
    }

    /// INP-051 step 2 (Q-2476): the precise pick's broad test is the bounding box even when the look has a collision
    /// part, so a left press that misses the part but hits the box selects the character.
    #[test]
    fn inp_051_q2476_a_left_press_tests_the_box_not_the_collision_part() {
        for kind in [EntityKind::Monster, EntityKind::Player] {
            let (content, mut world) = fixture(&[], &[]);
            spawn(&mut world, &content, MONSTER, kind, IN_REACH);
            let mut controls = controls(&content, "orbit");
            let mut box_only = Picks {
                misses_collision: true,
                ..everything()
            };
            let (effects, _) = Frame {
                content: &content,
                world: &mut world,
                controls: &mut controls,
            }
            .run(&mut box_only, 0.05, routed(LEFT, NONE), false);
            assert_eq!(
                effects.messages,
                [ClientMessage::Target {
                    target: Some(MONSTER)
                }],
                "{kind:?}"
            );
        }
    }

    /// INP-051 (Q-2476): a body drawn base-only whose collision part step 1 misses is still a candidate of step 2,
    /// which tests every candidate against its bounding box, so a left press on its box selects it.
    #[test]
    fn inp_051_q2476_a_base_only_body_that_step_1_misses_is_found_by_its_box() {
        for kind in [EntityKind::Monster, EntityKind::Player] {
            let (content, mut world) = fixture(&[], &[]);
            spawn(&mut world, &content, MONSTER, kind, IN_REACH);
            let mut controls = controls(&content, "orbit");
            let mut base_body = Picks {
                misses_collision: true,
                base_only: true,
                ..everything()
            };
            let (effects, _) = Frame {
                content: &content,
                world: &mut world,
                controls: &mut controls,
            }
            .run(&mut base_body, 0.05, routed(LEFT, NONE), false);
            assert_eq!(
                effects.messages,
                [ClientMessage::Target {
                    target: Some(MONSTER)
                }],
                "{kind:?}"
            );
        }
    }

    /// INP-051 step 2 (Q-2476): the narrow test of the drawn triangles runs wherever the bounding box is hit, for a
    /// body drawn base-only too, whether or not the ray meets the collision part: here it misses the part.
    #[test]
    fn inp_051_q2476_the_narrow_test_follows_the_bounding_box() {
        use cs_formats::character::part::PartPrimitive;

        let part = |x: f32| {
            let mut part = PartData::new(Vec::new());
            part.lods[0] = Some(vec![PartPrimitive::new(
                vec![[x - 1.0, 0.0, 0.0], [x + 1.0, 0.0, 0.0], [x, 2.0, 0.0]],
                vec![[0; 4]; 3],
                vec![[0.0; 4]; 3],
                0,
            )]);
            part
        };
        let drawn = part(0.0);
        let collision = part(10.0);
        for base_only in [false, true] {
            let hits = model_hits(
                PickGeometry {
                    local_bounds: Aabb::new(Vec3::new(-1.0, 0.0, -0.5), Vec3::new(1.0, 2.0, 0.5)),
                    model: Mat4::IDENTITY,
                    lod: 0,
                    base_only,
                    collision: Some(&collision),
                    parts: vec![&drawn],
                    palette: &[],
                },
                RAY,
                true,
            );
            assert!(hits.bounds.is_some() && hits.collision.is_none());
            assert!(
                hits.detail
                    .is_some_and(|point| point.distance(Vec3::new(0.0, 1.0, 0.0)) < 1e-5),
                "base only: {base_only}, {hits:?}"
            );
        }
    }

    /// INP-052 (Q-2476, in place of Q-1782): players are tested against their bounding box too, so a right press on
    /// a selected player opens the player menu whether or not the look has a collision part.
    #[test]
    fn inp_052_q2476_a_right_press_finds_a_player_by_its_bounding_box() {
        for collision in [false, true] {
            let (content, mut world) = fixture(&[], &[]);
            spawn(
                &mut world,
                &content,
                MONSTER,
                EntityKind::Player,
                Vec3::new(0.0, 0.0, 2.0),
            );
            world.select(Some(Selection::Entity(MONSTER)), &mut Effects::default());
            let mut controls = controls(&content, "orbit");
            let mut scene = Picks {
                collision,
                ..everything()
            };
            let (effects, _) = Frame {
                content: &content,
                world: &mut world,
                controls: &mut controls,
            }
            .run(&mut scene, 0.05, routed(RIGHT, NONE), false);
            assert_eq!(effects.window, Some("player_menu"), "collision part: {collision}");
        }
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
            ..everything()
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
            collision: true,
            misses_collision: false,
            base_only: false,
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
            world.update_attack(&mut controls, &rules, &everything(), 0.0, &mut effects);
        }
        assert_eq!(effects.messages, [ClientMessage::AttackStart { target: MONSTER }]);
        (content, world, controls)
    }

    fn observe(world: &mut WorldEntities, content: &FrontContent, message: &ServerMessage, now: f64) {
        assert!(world.observe(message, content, now));
        world.targeting.lifecycle(
            &mut world.selected,
            &world.store,
            &content.profile,
            message,
            false,
        );
    }

    #[test]
    fn q_1606_a_dying_target_stays_to_its_corpse_then_prints_attack_stop_once() {
        let (content, mut world, mut controls) = attacking();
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
            world.update_attack(&mut controls, &rules, &everything(), now, &mut effects);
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
        let (content, mut world, mut controls) = attacking();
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
        world.update_attack(&mut controls, &rules, &everything(), 1.5, &mut effects);
        assert!(effects.messages.is_empty(), "{:?}", effects.messages);
    }

    /// The monster 0.5 m ahead: the 0.5 m model distance, inside the server's 0.5 × (1.5 + 1.5) - 0.25 m.
    const STALL_AT: Vec3 = Vec3::new(0.0, 0.0, 0.5);
    const STALL_COMBAT: &str = "player_radius = 1.5\napproach_margin = 0.25";

    fn swing_stats(attack_interval: Option<f32>) -> ServerMessage {
        ServerMessage::SelfStats {
            hp: 100,
            hp_max: 100,
            mp: 0,
            mp_max: 0,
            stats: vec![],
            experience: 0,
            hp_source: None,
            attack_interval,
            attack_reach: None,
            attack_centre_limit: None,
        }
    }

    /// Auto-attack on the monster at `at` in `view`, with a 1 s `attack_interval` and `combat` values; its
    /// `AttackStart` (when in reach) went out at 0 s.
    fn stall_fixture(view: &str, combat: &str, at: Vec3) -> (FrontContent, WorldEntities, WorldControls) {
        let (content, mut world) = fixture(&["combat"], &[("profile/combat.toml", combat)]);
        spawn(&mut world, &content, MONSTER, EntityKind::Monster, at);
        assert!(world.observe(&swing_stats(Some(1.0)), &content, 0.0));
        world.select(Some(Selection::Entity(MONSTER)), &mut Effects::default());
        let mut controls = controls(&content, view);
        controls.set_follow_positions(std::iter::once((MONSTER, at)));
        let mut effects = Effects::default();
        let rules = rules(&content);
        world.attack(&mut controls, &rules, &everything(), 0.0, &mut effects);
        world.update_attack(&mut controls, &rules, &everything(), 0.0, &mut effects);
        assert!(world.targeting.attacking);
        assert_eq!(attack_start(&effects), at == STALL_AT, "{:?}", effects.messages);
        (content, world, controls)
    }

    /// 0.05 s frames to `until`, with an own `AttackResult` at each of `results`: the times of the
    /// `AttackStart`s sent, and whether the player moved; nothing prints.
    fn run_stall(
        content: &FrontContent,
        world: &mut WorldEntities,
        controls: &mut WorldControls,
        until: f64,
        results: &[f64],
    ) -> (Vec<f64>, bool) {
        let mut starts = Vec::new();
        let mut moved = false;
        for number in 1..=(until * 20.0).round() as u32 {
            let now = f64::from(number) * 0.05;
            if results.iter().any(|at| (at - now).abs() < 1e-6) {
                let result = ServerMessage::AttackResult {
                    attacker: 1,
                    target: MONSTER,
                    result: crate::session::messages::AttackOutcome::Miss,
                    damage: 0,
                    target_hp_pct: 100,
                    kind: None,
                };
                observe(world, content, &result, now);
            }
            let (effects, modes) = Frame {
                content,
                world,
                controls,
            }
            .run(&mut everything(), now, routed(Mouse::default(), NONE), false);
            assert!(effects.lines.is_empty(), "{now} s: {:?}", effects.lines);
            moved |= !modes.is_empty();
            for message in &effects.messages {
                assert_eq!(
                    message,
                    &ClientMessage::AttackStart { target: MONSTER },
                    "{now} s"
                );
                starts.push((now * 100.0).round() / 100.0);
            }
        }
        (starts, moved)
    }

    /// INP-063 (Q-1753): two intervals without an own result resend `AttackStart` once, silently; in a
    /// click-to-move view the player steps `combat.approach_margin` toward the target, in another it stays.
    #[test]
    fn q_1753_a_stall_resends_attack_start_once_and_steps_in_by_the_margin() {
        for (view, step) in [("orbit", 0.25), ("behind", 0.0)] {
            let (content, mut world, mut controls) = stall_fixture(view, STALL_COMBAT, STALL_AT);
            let (starts, moved) = run_stall(&content, &mut world, &mut controls, 3.0, &[]);
            assert_eq!(starts, [2.0], "{view}");
            assert_eq!(moved, step > 0.0, "{view}");
            let travelled = controls.mover.position.z;
            assert!(
                (travelled - step).abs() < 0.01 && controls.mover.position.x.abs() < 1e-4,
                "{view}: {:?}",
                controls.mover.position
            );
            assert_eq!(controls.mover.mode, Gait::Stopped, "{view}");
        }
    }

    /// INP-063 (Q-1753): an own `AttackResult` within the span restarts it, so no resend goes out.
    #[test]
    fn q_1753_an_own_attack_result_within_the_span_holds_the_resend() {
        let (content, mut world, mut controls) = stall_fixture("orbit", STALL_COMBAT, STALL_AT);
        let (starts, moved) = run_stall(&content, &mut world, &mut controls, 4.4, &[1.5, 3.0]);
        assert_eq!(starts, Vec::<f64>::new());
        assert!(!moved);
    }

    /// INP-063 (Q-1753): `combat.stall_intervals = 0` turns the resend off.
    #[test]
    fn q_1753_zero_stall_intervals_never_resend() {
        let combat = format!("{STALL_COMBAT}\nstall_intervals = 0");
        let (content, mut world, mut controls) = stall_fixture("orbit", &combat, STALL_AT);
        let (starts, moved) = run_stall(&content, &mut world, &mut controls, 10.0, &[]);
        assert_eq!(starts, Vec::<f64>::new());
        assert!(!moved);
    }

    /// INP-063 (Q-1753): the resend restarts the span; a second span without results resends once more.
    #[test]
    fn q_1753_a_second_stalled_span_resends_once_more() {
        let combat = format!("{STALL_COMBAT}\nstall_intervals = 3");
        let (content, mut world, mut controls) = stall_fixture("behind", &combat, STALL_AT);
        let (starts, _) = run_stall(&content, &mut world, &mut controls, 7.0, &[]);
        assert_eq!(starts, [3.0, 6.0]);
    }

    /// INP-063 (Q-1753): a target out of reach gets no resend; the approach handles it.
    #[test]
    fn q_1753_an_unattackable_target_gets_no_resend() {
        let (content, mut world, mut controls) =
            stall_fixture("behind", STALL_COMBAT, Vec3::new(0.0, 0.0, 3.0));
        let (starts, moved) = run_stall(&content, &mut world, &mut controls, 5.0, &[]);
        assert_eq!(starts, Vec::<f64>::new());
        assert!(!moved);
    }
}

/// INP-050, REN-028 (Q-2034): the cursor ray passes through what the drawn view shows at the centre of the cursor's
/// pixel, the view drawn with cs-render's pixel-centre shift of the camera's projection.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod cursor_ray_tests {
    use super::*;
    use cs_engine::scene::camera::CameraMode;

    const SIZE: PixelSize = PixelSize {
        width: 1024,
        height: 768,
    };
    /// Pixels across the window, corners included.
    const PIXELS: [[u32; 2]; 5] = [[0, 0], [1023, 767], [512, 384], [100, 600], [900, 37]];
    /// Clip depths of the drawn points, about 5 m and 25 m from the camera.
    const DEPTHS: [f32; 2] = [0.99, 0.998];

    fn camera() -> Camera {
        Camera {
            mode: CameraMode::FreeFly,
            position: Vec3::new(3.0, 2.0, -3.0),
            yaw: 0.4,
            pitch: -0.2,
            ..Camera::default()
        }
    }

    /// The world point the view drawn with `offset` shows at the centre of `pixel`, at clip depth `depth`: the
    /// inverse of the renderer's own shifted projection.
    fn drawn_point(camera: &Camera, offset: f32, [x, y]: [u32; 2], depth: f32) -> Vec3 {
        let aspect = SIZE.width as f32 / SIZE.height as f32;
        let drawn = cs_render::shading::Camera {
            eye: camera.eye(),
            view: camera.view_matrix(),
            projection: camera.projection_matrix(aspect),
            far: camera.far,
        }
        .with_pixel_center_offset(SIZE, offset);
        let centre = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
        let ndc = Vec2::new(
            centre.x * 2.0 / SIZE.width as f32 - 1.0,
            1.0 - centre.y * 2.0 / SIZE.height as f32,
        );
        (drawn.projection * drawn.view)
            .inverse()
            .project_point3(Vec3::new(ndc.x, ndc.y, depth))
    }

    /// How far the cursor ray at a point inside `pixel` passes from `point`, in pixels at the point's depth (the
    /// drawn point comes through an f32 matrix inverse, good to a few hundredths of a pixel).
    fn miss(camera: &Camera, offset: f32, [x, y]: [u32; 2], point: Vec3) -> f32 {
        let cursor = CursorPosition {
            x: f64::from(x) + 0.3,
            y: f64::from(y) + 0.8,
        };
        let ray = cursor_ray(camera, cursor, SIZE, offset).unwrap();
        let to = point - ray.origin;
        let along = to.dot(ray.direction);
        let depth = to.dot(camera.forward());
        assert!(
            along > 0.0 && depth > camera.near,
            "{point} is not in front of the camera"
        );
        let pixel = depth * 2.0 * (camera.fov_y_deg.to_radians() * 0.5).tan() / SIZE.height as f32;
        (to - ray.direction * along).length() / pixel
    }

    /// With the real profile's half-pixel shift (and the range's other values), the point the drawn view shows at a
    /// pixel's centre is on the cursor ray in that pixel; the unshifted lens's ray misses it.
    #[test]
    fn ren_028_cursor_ray_passes_through_the_drawn_pixel_centre() {
        let camera = camera();
        for offset in [0.5, -0.25, 1.0, -1.0] {
            for pixel in PIXELS {
                for depth in DEPTHS {
                    let point = drawn_point(&camera, offset, pixel, depth);
                    let miss = miss(&camera, offset, pixel, point);
                    assert!(miss < 0.05, "offset {offset}, {pixel:?}: missed by {miss} px");
                    let unshifted = self::miss(&camera, 0.0, pixel, point);
                    assert!(
                        unshifted > 0.2,
                        "offset {offset}, {pixel:?}: the unshifted ray passes {unshifted} px off"
                    );
                }
            }
        }
    }

    /// Without a shift the ray is the lens's own through the pixel centre, as before REN-028's offset.
    #[test]
    fn inp_050_cursor_ray_without_an_offset_passes_through_the_lens_pixel_centre() {
        let camera = camera();
        for pixel in PIXELS {
            for depth in DEPTHS {
                let point = drawn_point(&camera, 0.0, pixel, depth);
                let miss = miss(&camera, 0.0, pixel, point);
                assert!(miss < 0.05, "{pixel:?}: missed by {miss} px");
            }
        }
        assert!(cursor_ray(&camera, CursorPosition { x: 1024.0, y: 0.0 }, SIZE, 0.5).is_none());
        assert_eq!(
            cursor_pixel(CursorPosition { x: 10.9, y: 20.2 }, SIZE, 0.5),
            Some([Vec2::new(10.0, 20.0), Vec2::new(1024.0, 768.0)])
        );
    }
}
