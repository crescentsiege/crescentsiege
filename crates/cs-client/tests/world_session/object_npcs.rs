//! Object NPCs (MAP-553, Q-1610): an NPC whose template has no look and whose spawn links a server-owned zone
//! object is shown, picked, named and used through that object (ZON-031, ZON-032, ENT-020, ENT-120, INP-051,
//! INP-065).

use std::collections::BTreeMap;

use cs_formats::{shape::ShapeAsset, zone::Zone};
use cs_world::{
    entities::{EntityStore, Pick},
    zone::PlacedObjects,
};

use super::*;

/// The synthetic object NPC template (MAP-553 numbers them 100,000 + the record's index).
pub(super) const TEMPLATE: u32 = 100_042;
const NPC: u32 = 20;
const EVENT: u32 = 61;
const SHAPE: &str = "meshes/shape_banner.glb";
/// Clear of the fixture HUD's windows, which take presses at the screen centre.
const CURSOR: CursorPosition = CursorPosition { x: 720.0, y: 400.0 };

fn camera() -> Camera {
    Camera {
        target: Vec3::new(0.0, 0.0, 2.0),
        distance: 7.0,
        yaw: 0.0,
        pitch: -0.4,
        ..Camera::default()
    }
}

/// One server-owned gate shape (event kind 1) with event ID 61 at `position`.
fn zone(position: Vec3) -> Zone {
    use cs_formats::zone::{CellType, Grid, GridLists, Header, Object, ObjectFlags};
    let cell_types = vec![CellType::Normal];
    let lists = GridLists::from_lists(&cell_types, 1, [[]]).unwrap();
    Zone {
        header: Header {
            grid_origin: [-32.0; 2],
            sub_cell_size: 64.0,
            sub_cells_per_cell: 1,
            cells_x: 1,
            cells_z: 1,
            map_min: [-32.0; 2],
            map_max: [32.0; 2],
            ray_top: 64.0,
            terrain: "terrain/fixture.csterrain".into(),
        },
        shapes: vec![SHAPE.into()],
        objects: vec![Object {
            shape: 0,
            home_cell: [0, 0],
            position: position.to_array(),
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
            flags: ObjectFlags {
                server_owned: true,
                ..Default::default()
            },
            event_id: EVENT,
            event_kind: 1,
            nation: 0,
            link_id: 0,
            link_state: 0,
        }],
        object_effects: vec![],
        grid: Grid { cell_types, lists },
        faces: vec![],
        arrival: None,
        areas: vec![],
        sound_sets: vec![],
        sound_areas: vec![],
        lights: vec![],
        flags: vec![],
        birds: vec![],
    }
}

fn world_bounds(object: &cs_world::zone::PlacedObject<'_>) -> (Vec3, Vec3) {
    let bounds = object.shape_bounds();
    let root = object.root_matrix();
    let (mut min, mut max) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
    for x in [bounds.min[0], bounds.max[0]] {
        for y in [bounds.min[1], bounds.max[1]] {
            for z in [bounds.min[2], bounds.max[2]] {
                let corner = root.transform_point3(Vec3::new(x, y, z));
                min = min.min(corner);
                max = max.max(corner);
            }
        }
    }
    (min, max)
}

fn ray_box(ray: Ray, (min, max): (Vec3, Vec3)) -> Option<f32> {
    let inverse = ray.direction.recip();
    let a = (min - ray.origin) * inverse;
    let b = (max - ray.origin) * inverse;
    let near = a.min(b).max_element().max(0.0);
    let far = a.max(b).min_element();
    (near <= far).then_some(near)
}

/// Places the shape so the cursor ray passes through the middle of its bounds.
fn shape_position(shape: &ShapeAsset) -> Vec3 {
    let at_origin = zone(Vec3::ZERO);
    let objects = PlacedObjects::new(&at_origin, |_| Some(shape)).unwrap();
    let (min, max) = world_bounds(objects.objects().first().unwrap());
    let centre = (min + max) * 0.5;
    let ray = cursor_ray(&camera(), CURSOR, VIEWPORT).unwrap();
    let along = (centre.y - ray.origin.y) / ray.direction.y;
    let through = ray.origin + ray.direction * along;
    Vec3::new(through.x - centre.x, 0.0, through.z - centre.z)
}

/// The scene side of picking for this test: placed objects shown and hidden by their links (ZON-031, ZON-032),
/// as `sync_links` and the zone scene do, and a body only for an entity with a character model (ENT-023).
struct ShapePicks<'z> {
    objects: PlacedObjects<'z>,
    linked: BTreeMap<u32, u64>,
}

impl ShapePicks<'_> {
    fn sync(&mut self, store: &EntityStore) {
        let links = store.object_links();
        for (&event, &entity) in &self.linked {
            if !links.contains_key(&event) {
                self.objects.unlink(event, entity);
            }
        }
        for (&event, link) in &links {
            self.objects
                .link(event, link.entity, link.state, |_, _| None)
                .unwrap();
        }
        self.linked = links.iter().map(|(&event, link)| (event, link.entity)).collect();
    }
}

impl PickScene for ShapePicks<'_> {
    fn character(&mut self, entity: &Entity, ray: Ray, _: bool) -> Option<PickHits> {
        entity.traits.model.as_ref()?;
        Some(PickHits {
            collision: Some(ray.origin),
            bounds: Some(ray.origin),
            has_collision: true,
            detail: Some(ray.origin),
            base_only: false,
        })
    }

    fn object(&self, ray: Ray, event: Option<u32>, events_only: bool) -> Option<EventObjectHit> {
        self.objects
            .objects()
            .iter()
            .filter(|object| {
                let id = object.placement().event_id;
                object.is_visible() && !(events_only && id == 0) && event.is_none_or(|event| event == id)
            })
            .filter_map(|object| {
                let bounds = world_bounds(object);
                let t = ray_box(ray, bounds)?;
                let placement = object.placement();
                Some((
                    t,
                    EventObjectHit {
                        point: ray.origin + ray.direction * t,
                        object: EventObject {
                            id: placement.event_id,
                            kind: placement.event_kind,
                            nation: placement.nation,
                            position: placement.position.into(),
                            size: bounds.1 - bounds.0,
                            radius: object.bounding_radius(),
                        },
                    },
                ))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, hit)| hit)
    }
}

fn step(front: &mut FrontRuntime, clock: &mut FrameLoop, picks: &mut ShapePicks<'_>) {
    clock.run(front);
    front.step_world_with_picks(&FlatWorld, picks, VIEWPORT, Some(&camera()));
    picks.sync(store(front));
}

fn press(front: &mut FrontRuntime, clock: &mut FrameLoop, picks: &mut ShapePicks<'_>, button: MouseButton) {
    for state in [ButtonState::Pressed, ButtonState::Released] {
        front.queue_input(InputEvent::MouseButton {
            button,
            state,
            position: CURSOR,
            synthetic: false,
        });
        step(front, clock, picks);
    }
}

// ZON-031, ZON-032, ENT-020, ENT-120, INP-051, INP-060, INP-065, MAP-553 (Q-1610): the shape stays hidden and
// unpickable until the object NPC's spawn links it; then it is shown, no character model or placeholder stands
// for the NPC, a left press on the shape targets the NPC by its template name, and a right press within
// interact.object_factor × (r_player + r_object) sends `Interact` for it.
#[test]
fn zon_031_object_npc_with_a_null_look_is_drawn_named_and_used_through_its_linked_shape() {
    let source = cs_testdata::hud::source("", false).unwrap().with(
        "strings/en/npc.toml",
        "'npc.fixture.object_gate' = 'Synthetic Gate'",
    );
    let files = cs_testdata::build_files().unwrap();
    let shape = ShapeAsset::from_slice(&files[SHAPE]).unwrap();
    let position = shape_position(&shape);
    // The NPC stands at its map record, away from the shape (records lie metres from their shapes, Q-1574).
    let mut spawn = target_spawn(NPC, EntityKind::Npc, position.x + 3.0, position.z, 1, 0);
    if let ServerMessage::EntitySpawn {
        template,
        zone_object,
        ..
    } = &mut spawn
    {
        *template = TEMPLATE;
        *zone_object = Some(EVENT);
    }
    let script = WorldScript::new(OWN).at(40, spawn);
    let (mut front, mut clock, log) = movement_session_from(script, &source, npc_templates);
    let zone = zone(position);
    let mut picks = ShapePicks {
        objects: PlacedObjects::new(&zone, |_| Some(&shape)).unwrap(),
        linked: BTreeMap::new(),
    };

    step(&mut front, &mut clock, &mut picks);
    assert!(store(&front).get(NPC).is_none());
    assert!(
        !picks.objects.objects()[0].is_visible(),
        "server-owned shapes start hidden"
    );
    press(&mut front, &mut clock, &mut picks, MouseButton::Left);
    assert_eq!(front.world_target(), None, "a hidden shape is not picked");

    for _ in 0..250 {
        if store(&front).get(NPC).is_some() {
            break;
        }
        step(&mut front, &mut clock, &mut picks);
    }
    let entity = store(&front).get(NPC).expect("the object NPC spawned");
    assert_eq!(entity.traits.look, None);
    assert!(
        entity.traits.model.is_none() && entity.drawn_through_object(),
        "no character model or placeholder stands for an object NPC"
    );
    assert_eq!(entity.pick(), Some(Pick::Object(EVENT)));
    assert!(
        picks.objects.objects()[0].is_visible(),
        "the linked shape is shown"
    );
    assert_eq!(
        picks.objects.objects()[0].link().map(|link| link.entity),
        Some(u64::from(NPC))
    );
    assert!(
        picks
            .object(
                cursor_ray(&camera(), CURSOR, VIEWPORT).unwrap(),
                Some(EVENT),
                true
            )
            .is_some()
    );

    press(&mut front, &mut clock, &mut picks, MouseButton::Left);
    assert_eq!(front.world_target(), Some(Selection::Entity(NPC)));
    assert!(target_bar(&front).visible());
    assert_eq!(
        target_control(&front, "text_target").text.as_deref(),
        Some("Synthetic Gate")
    );

    let own = store(&front).own_entity().unwrap().motion.displayed.position;
    let reach = 2.0
        * (store(&front).own_entity().unwrap().traits.radius + picks.objects.objects()[0].bounding_radius());
    assert!(
        own.distance(position) <= reach,
        "the player stands within the object range"
    );
    press(&mut front, &mut clock, &mut picks, MouseButton::Right);
    assert!(target_messages(&log).contains(&ClientMessage::Interact { target: NPC }));
    assert!(
        !target_messages(&log)
            .iter()
            .any(|message| matches!(message, ClientMessage::ObjectUse { .. })),
        "the linked shape is used through its NPC"
    );
}

// ENT-020, ENT-120, INP-051 step 2, INP-058, INP-060, INP-065, HUD-051: an NPC whose template key is not in
// `npc_templates` has a null looks row, not one with `selectable = false`; when its spawn links a zone object, a
// left press on that object targets it (the player does not walk there) and a right press within the object
// range sends `Interact` for it, not `ObjectUse`.
#[test]
fn ent_120_npc_with_an_unlisted_template_is_picked_and_used_through_its_linked_shape() {
    const UNLISTED: u32 = 100_099;
    let source = cs_testdata::hud::source("", false).unwrap();
    let files = cs_testdata::build_files().unwrap();
    let shape = ShapeAsset::from_slice(&files[SHAPE]).unwrap();
    let position = shape_position(&shape);
    let mut spawn = target_spawn(NPC, EntityKind::Npc, position.x + 3.0, position.z, 1, 0);
    if let ServerMessage::EntitySpawn {
        template,
        zone_object,
        ..
    } = &mut spawn
    {
        *template = UNLISTED;
        *zone_object = Some(EVENT);
    }
    let script = WorldScript::new(OWN).at(40, spawn);
    let (mut front, mut clock, log) = movement_session_from(script, &source, npc_templates);
    let zone = zone(position);
    let mut picks = ShapePicks {
        objects: PlacedObjects::new(&zone, |_| Some(&shape)).unwrap(),
        linked: BTreeMap::new(),
    };
    for _ in 0..250 {
        if store(&front).get(NPC).is_some() {
            break;
        }
        step(&mut front, &mut clock, &mut picks);
    }
    step(&mut front, &mut clock, &mut picks);
    let entity = store(&front).get(NPC).expect("the NPC spawned");
    assert_eq!((entity.template, entity.traits.look), (UNLISTED, None));
    assert_eq!(entity.pick(), Some(Pick::Object(EVENT)));
    assert!(
        picks.objects.objects()[0].is_visible(),
        "the linked shape is shown"
    );
    let start = store(&front).own_entity().unwrap().motion.displayed.position;

    press(&mut front, &mut clock, &mut picks, MouseButton::Left);
    assert_eq!(front.world_target(), Some(Selection::Entity(NPC)));
    assert!(target_messages(&log).contains(&ClientMessage::Target { target: Some(NPC) }));
    for _ in 0..10 {
        step(&mut front, &mut clock, &mut picks);
    }
    let now = store(&front).own_entity().unwrap().motion.displayed.position;
    assert!(
        now.distance(start) < 0.01,
        "the press walked the player from {start} to {now}"
    );

    press(&mut front, &mut clock, &mut picks, MouseButton::Right);
    assert!(target_messages(&log).contains(&ClientMessage::Interact { target: NPC }));
    assert!(
        !target_messages(&log)
            .iter()
            .any(|message| matches!(message, ClientMessage::ObjectUse { .. })),
        "the linked shape is used through its NPC"
    );
}
