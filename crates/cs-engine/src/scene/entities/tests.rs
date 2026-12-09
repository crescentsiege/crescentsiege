use std::time::{Duration, Instant};

use cs_pack_core::Limits;
use cs_platform::{
    config::{Player as SettingsPlayer, Registry},
    window::PixelSize,
};
use cs_profile::engine::entities::EntitySettings;
use cs_render::{
    GpuDevice, OffscreenTarget,
    settings::{RenderSettings, config_keys},
};
use cs_world::{
    animation::SpeedLimits,
    entities::{MoveSample, Outfit as WireOutfit, Player, SocialTag, Spawn, Speeds, Traits},
    movement::Mode,
};

use super::*;
use crate::{
    assets::supported_formats,
    scene::{
        WorldEntry, WorldFrame,
        camera::{Camera, CameraMode},
        zones_for_release,
    },
};

fn world() -> (tempfile::TempDir, Assets, WorldScene, Camera, OffscreenTarget) {
    world_with(|_| {})
}

/// [`world`] with `fixture` applied to the synthetic package first.
fn world_with(
    fixture: impl FnOnce(&std::path::Path),
) -> (tempfile::TempDir, Assets, WorldScene, Camera, OffscreenTarget) {
    let folder = tempfile::tempdir().unwrap();
    cs_testdata::generate_with_looks(folder.path()).unwrap();
    fixture(folder.path());
    let resolver = Arc::new(
        cs_pack::load_folder(folder.path(), None, &Limits::default(), &supported_formats()).unwrap(),
    );
    let profile = RuntimeProfile::load(
        &resolver,
        &[
            "entities.shadow.lod_offset=0".into(),
            "entities.shadow.elevation=[0.75,0.75]".into(),
            "entities.shadow.texture_size=64".into(),
            "entities.shadow.quad_size=2".into(),
            "entities.shadow.lift=0.75".into(),
            "entities.shadow.scale=1.2".into(),
        ],
    )
    .unwrap();
    let registry = Registry::<SettingsPlayer>::new(config_keys()).unwrap();
    let config = registry
        .load_with_env(Default::default(), &Default::default(), &[])
        .unwrap();
    let settings = RenderSettings::from_config(&config).unwrap();
    let options = settings.render_options(profile.render);
    let size = PixelSize::new(128, 96);
    let gpu = GpuDevice::headless().unwrap();
    let output = OffscreenTarget::with_device(&gpu, size, options).unwrap();
    let mut assets = Assets::new(gpu, resolver, profile, &settings).unwrap();
    let zones = zones_for_release(&assets.resolver, &assets.profile)
        .unwrap()
        .unwrap();
    let mut scene = None;
    let mut camera = Camera::default();
    WorldScene::enter(
        &mut scene,
        &zones,
        1,
        &mut assets,
        &mut camera,
        WorldEntry {
            options,
            size,
            preserve_camera: false,
            capture: None,
            objects: &[],
        },
    )
    .unwrap();
    camera.mode = CameraMode::Orbit;
    (folder, assets, scene.unwrap(), camera, output)
}

fn spawn(id: u32, kind: Kind, position: Vec3) -> (Spawn, Traits) {
    let player = kind == Kind::Player;
    (
        Spawn {
            id,
            kind,
            template: 0,
            name: String::new(),
            position,
            heading: 0.0,
            nation: 1,
            level: 1,
            hp_pct: 100,
            state: 0,
            outfit: WireOutfit::default(),
            player: player.then_some(Player { race: 1, class: 1 }),
            social: player.then(SocialTag::default),
            standing: None,
            companion: None,
            zone_object: None,
            arrival: None,
        },
        Traits {
            speeds: Speeds {
                walk: 2.0,
                run: 5.0,
                back: 2.0,
            },
            template_object: None,
            turns: true,
            look: Some(2),
            model: Some("looks/2.cschr".into()),
            scale: 1.0,
            height: 1.8,
            look_height: None,
            look_radius: None,
            radius: 1.0,
            reach_radius: None,
            death_effect: None,
            remove_on_death: false,
            look_opacity: 1.0,
            hostile: false,
            platform: false,
            sounds: Default::default(),
        },
    )
}

fn render(
    entities: &mut EntityScene,
    scene: &mut WorldScene,
    assets: &Assets,
    camera: &mut Camera,
    output: &mut OffscreenTarget,
    limits: WorldCharacterDraw,
) -> Vec<u8> {
    entities.with_draws(Some(1), true, Some(2), |objects, own, selected| {
        let size = PixelSize::new(128, 96);
        let frame = scene
            .prepare_with(
                size,
                assets,
                camera,
                Duration::ZERO,
                WorldFrame {
                    objects,
                    character_draw: Some(WorldCharacterDraw {
                        own,
                        selected,
                        ..limits
                    }),
                    fixed: true,
                    ..Default::default()
                },
            )
            .unwrap();
        output
            .render(cs_render::Color::BLACK, |pass| frame.present(pass))
            .unwrap();
        output.read_back().unwrap().rgba
    })
}

#[test]
fn t_ent_17_world_shadow_obeys_the_setting() {
    let (_folder, mut assets, mut scene, mut camera, mut output) = world();
    let mut store = EntityStore::new(
        EntitySettings {
            load_fade: 0.0,
            ..Default::default()
        },
        SpeedLimits::default(),
    );
    let (_, traits) = spawn(2, Kind::Npc, Vec3::ZERO);
    let mut position = Vec3::new(16.0, 0.0, 16.0);
    position.y = scene
        .movement_geometry(camera.eye(), &[], false)
        .entity_ground(position)
        .unwrap();
    let (mut npc, _) = spawn(2, Kind::Npc, position);
    // The synthetic hero is built from flat parts, so a turn gives its mask depth.
    npc.heading = std::f32::consts::FRAC_PI_2;
    store.spawn(npc, traits, 0.0).unwrap();
    let mut entities = EntityScene::new(&mut assets);
    let unloaded = entities.unloaded_pick_bounds(store.get(2).unwrap()).unwrap();
    assert_eq!(unloaded.min, position - Vec3::new(1.0, 0.0, 1.0));
    assert_eq!(unloaded.max, position + Vec3::new(1.0, 1.8, 1.0));
    camera.target = position + Vec3::Y * 0.4;
    camera.distance = 2.25;
    camera.pitch = -0.74;
    let deadline = Instant::now() + Duration::from_secs(5);
    while entities.character(2).is_none() {
        assert!(Instant::now() < deadline, "synthetic character did not load");
        entities
            .update(
                &mut store,
                &mut scene,
                &mut assets,
                EntityFrame {
                    now: 0.5,
                    dt: 0.0,
                    eye: camera.eye(),
                    selected: Some(2),
                },
                None,
            )
            .unwrap();
        std::thread::sleep(Duration::from_millis(2));
    }
    // T-INP-05 uses the LOD, transform and pose published by this live draw.
    let entity = store.get(2).unwrap();
    assert!(entities.unloaded_pick_bounds(entity).is_none());
    assert!(entities.with_pick_geometry(entity, |_| ()).is_none());
    assert_eq!(
        entities.with_collision_geometry(entity, 0.5, |part, palette, model| {
            assert!(!palette.is_empty());
            assert_eq!(
                model.transform_point3(Vec3::ZERO),
                entity.motion.displayed.position
            );
            cs_world::character_runtime::lod::part_primitives(part, 0).count()
        }),
        Some(1)
    );
    entities.with_draws(None, true, Some(2), |objects, _, _| {
        assert_eq!(objects.len(), 1);
        let object = objects.first().unwrap();
        let Preview::Character(character) = &object.preview else {
            panic!("expected a character")
        };
        let view = View::preview(
            &camera,
            PixelSize::new(128, 96),
            Duration::ZERO,
            Default::default(),
        );
        let lod = character.draw_lod(&assets, &view, object.placement).unwrap();
        assert!(lod.index < 3, "shadow caster uses LOD {}", lod.index);
        let mut distant = Camera {
            mode: CameraMode::Orbit,
            target: object.placement.position,
            yaw: 0.0,
            pitch: 0.0,
            distance: 7.0,
            far: 10.0,
            ..camera.clone()
        };
        let large = Placement {
            scale: Vec3::splat(20.0),
            ..object.placement
        };
        let view = |camera: &Camera| {
            View::preview(
                camera,
                PixelSize::new(128, 96),
                Duration::ZERO,
                Default::default(),
            )
        };
        assert!(character.draw_lod(&assets, &view(&distant), large).is_some());
        distant.far = 4.0;
        assert!(character.draw_lod(&assets, &view(&distant), large).is_none());
    });
    scene.set_shadows(false);
    let disabled = render(
        &mut entities,
        &mut scene,
        &assets,
        &mut camera,
        &mut output,
        WorldCharacterDraw::default(),
    );
    scene.set_shadows(true);
    let shadowed = render(
        &mut entities,
        &mut scene,
        &assets,
        &mut camera,
        &mut output,
        WorldCharacterDraw::default(),
    );
    entities
        .with_pick_geometry(entity, |geometry| {
            assert!(geometry.lod < 3);
            assert_eq!(geometry.model.transform_point3(Vec3::ZERO), position);
            assert!(!geometry.parts.is_empty());
            assert!(!geometry.palette.is_empty());
        })
        .expect("the live draw publishes its pick geometry");
    assert!(
        disabled != shadowed,
        "the live character should cast a visible shadow"
    );
    assert_eq!(store.get(2).unwrap().life, Life::Alive);
}

// CHR-051 (Q-1587) and GST-091 step 4 (Q-1588): the own entity's rule uses row 0 one LOD finer
// where a crowded remote is not drawn, and a slot character draws its LOD 0 parts at any distance
// inside the frustum.
#[test]
fn chr_051_gst_091_own_and_slot_lod_rules_pick_the_drawn_lod() {
    use crate::scene::{character::LodRule, debug_draw::Lines};
    let (_folder, mut assets, _scene, _camera, _output) = world();
    let id = "characters/hero/hero.cschr".parse().unwrap();
    let mut character = Character::load(&mut assets, &id).unwrap();
    // The unscaled skeleton radius r0: the synthetic hero's descriptor scales y by 1.1.
    let radius = character.motion_dimensions().1 / 1.1;
    let fov: f32 = 0.8;
    let size = PixelSize::new(128, 96);
    // A camera looking at the origin from where the CHR-051 value is v (unit placement scale).
    let view = |v: f32, yaw: f32| {
        let camera = Camera {
            mode: CameraMode::Orbit,
            target: Vec3::ZERO,
            yaw,
            pitch: 0.0,
            distance: v * radius / fov,
            fov_y_deg: fov.to_degrees(),
            near: 0.1,
            far: 10_000.0,
            ..Camera::default()
        };
        let mut view = View::preview(&camera, size, Duration::ZERO, Default::default());
        // Crowding level 1 selects the descriptor's coarser second row.
        view.crowding = vec![1];
        view.nearby_characters = 1;
        view
    };
    let placement = Placement::default();
    let lod_at = |character: &Character, view: &View, placement: Placement| {
        character.draw_lod(&assets, view, placement).map(|lod| lod.index)
    };
    let lod = |character: &Character, view: &View| lod_at(character, view, placement);
    // The synthetic hero's rows are [1.5, 4, 8, 16] and [1, 3, 6].
    assert_eq!(lod(&character, &view(5.0, 0.0)), Some(2));
    assert_eq!(lod(&character, &view(12.0, 0.0)), None);
    character.set_lod_rule(LodRule::Own { finer: 1 });
    assert_eq!(lod(&character, &view(5.0, 0.0)), Some(1));
    assert_eq!(lod(&character, &view(12.0, 0.0)), Some(2));
    assert_eq!(lod(&character, &view(40.0, 0.0)), Some(3));

    character.set_lod_rule(LodRule::Slot);
    let far = view(400.0, 0.0);
    assert_eq!(lod(&character, &far), Some(0));
    // Frustum culling still applies: here the slot is behind the camera.
    let behind = Placement {
        position: far.camera.eye * 2.0,
        ..placement
    };
    assert_eq!(lod_at(&character, &far, behind), None);
    // ENT-110's update step ignores the rule and the crowding level, and culls.
    assert!(
        character
            .update_lod(&assets, &view(5.0, 0.0), placement)
            .is_some()
    );
    assert_eq!(character.update_lod(&assets, &far, behind), None);
    let drawer = cs_render::character::CharacterDrawer::with_colour_pipeline(
        &assets.gpu,
        assets.profile.render.color_pipeline,
    )
    .unwrap();
    let mut lines = Lines::new(far.clip(), assets.gpu.device().limits().max_buffer_size);
    let draws = character
        .prepare(
            &assets,
            &drawer,
            &far,
            placement,
            Some(PoseRequest::Bind),
            crate::scene::character::CharacterDrawContext {
                lines: &mut lines,
                bench: None,
                shadow: None,
                force_visible: false,
            },
        )
        .unwrap();
    assert!(!draws.is_empty());
    assert_eq!(character.drawn_lod(), Some(0));
}

#[test]
fn t_ent_13_bundle_uses_corpse_offset_and_fades_with_its_corpse() {
    use cs_world::collision::Ray;

    let (_folder, mut assets, mut scene, camera, _output) = world();
    let mut store = EntityStore::new(
        EntitySettings {
            die_max: 0.25,
            corpse_fade: 0.25,
            ..Default::default()
        },
        SpeedLimits::default(),
    );
    let mut entities = EntityScene::new(&mut assets);
    entities.bundle_asset = Some("meshes/shape_banner.glb".into());
    entities.bundle_scale = 2.0;
    entities.bundle_offset = 2.0;
    let position = Vec3::new(16.0, 0.0, 16.0);
    let (mut corpse, mut traits) = spawn(2, Kind::Npc, position);
    corpse.heading = std::f32::consts::FRAC_PI_2;
    traits.look = None;
    traits.model = None;
    store.spawn(corpse, traits, 0.0).unwrap();
    let (mut bundle, traits) = spawn(3, Kind::Item, position + Vec3::Z * 3.0);
    bundle.heading = std::f32::consts::FRAC_PI_2;
    store.spawn(bundle, traits, 0.0).unwrap();
    store.set_bundle_corpse(3, 2);
    store.death(2, 0.0);
    let centre = position - Vec3::Z * 2.0;
    let ground = scene
        .movement_geometry(camera.eye(), &[], false)
        .terrain_height(glam::Vec2::new(centre.x, centre.z))
        .unwrap();
    let ray = Ray {
        origin: centre.with_y(ground + 1.0) - Vec3::Z * 4.0,
        direction: Vec3::Z,
    };
    let mut update = |entities: &mut EntityScene, store: &mut EntityStore, now| {
        entities
            .update(
                store,
                &mut scene,
                &mut assets,
                EntityFrame {
                    now,
                    dt: 0.0,
                    eye: camera.eye(),
                    selected: None,
                },
                None,
            )
            .unwrap();
    };
    update(&mut entities, &mut store, 0.0);
    assert_eq!(store.get(2).unwrap().life, Life::Dying);
    assert!(entities.bundle_shape_hit(store.get(3).unwrap(), ray).is_none());
    store.advance(0.25, 0.0, |_| None);
    assert_eq!(store.get(2).unwrap().life, Life::Corpse);
    let deadline = Instant::now() + Duration::from_secs(5);
    let hit = loop {
        update(&mut entities, &mut store, 0.25);
        if let Some(hit) = entities.bundle_shape_hit(store.get(3).unwrap(), ray) {
            break hit;
        }
        assert!(
            Instant::now() < deadline,
            "the bundle collision mesh did not become pickable"
        );
        std::thread::sleep(Duration::from_millis(2));
    };
    assert!(hit.distance(centre.with_y(ground + 1.0) - Vec3::Z) < 1e-5);
    let miss = Ray {
        origin: ray.origin - Vec3::X * 2.0,
        ..ray
    };
    assert!(entities.bundle_shape_hit(store.get(3).unwrap(), miss).is_none());

    store.despawn(2, cs_world::entities::Despawn::Died, 0.5);
    update(&mut entities, &mut store, 0.625);
    let object = entities.visuals[&3].object.as_ref().unwrap();
    let Preview::Geometry(shape) = &object.preview else {
        panic!("fixture bundle shape")
    };
    assert_eq!(shape.opacity(), 0.5);
    assert_eq!(entities.bundle_shape_hit(store.get(3).unwrap(), ray), Some(hit));
    store.advance(0.75, 0.0, |_| None);
    assert!(store.get(2).is_none());
    update(&mut entities, &mut store, 0.75);
    assert!(entities.bundle_shape_hit(store.get(3).unwrap(), ray).is_none());
    let (replacement, traits) = spawn(2, Kind::Npc, position);
    store.spawn(replacement, traits, 0.75).unwrap();
    update(&mut entities, &mut store, 0.75);
    assert!(entities.bundle_shape_hit(store.get(3).unwrap(), ray).is_none());
    let (bundle, traits) = spawn(3, Kind::Item, centre.with_y(ground));
    store.spawn(bundle, traits, 0.8).unwrap();
    update(&mut entities, &mut store, 0.8);
    assert_eq!(entities.bundle_shape_hit(store.get(3).unwrap(), ray), Some(hit));
}

#[test]
#[ignore = "ENT-113 GPU benchmark"]
fn ent_113_world_presentation_benchmark() {
    let (_folder, mut assets, mut scene, mut camera, mut output) = world();
    let settings = EntitySettings {
        load_fade: 0.0,
        ..Default::default()
    };
    let mut store = EntityStore::new(settings, SpeedLimits::default());
    let mut entities = EntityScene::new(&mut assets);
    let mut centre = Vec3::new(16.0, 0.0, 16.0);
    centre.y = scene
        .movement_geometry(camera.eye(), &[], false)
        .entity_ground(centre)
        .unwrap();
    camera.target = centre + Vec3::Y;
    camera.distance = 2.5;
    let (own, traits) = spawn(1, Kind::Player, centre);
    store.enter(own, traits, 0.0).unwrap();
    let plan = LoadPlan::load(
        &assets.resolver,
        &assets.profile,
        "looks/2.cschr".parse().unwrap(),
        CharacterKind::Npc,
    )
    .unwrap();
    for id in 2..=2000 {
        let position = centre + Vec3::new((id % 37) as f32 * 0.025, 0.0, (id % 41) as f32 * 0.02);
        let (record, traits) = spawn(id, Kind::Npc, position);
        store.spawn(record, traits, 0.0).unwrap();
        let revision = Revision::from(store.get(id).unwrap());
        let character = entities
            .build(&mut assets, &plan, 0.0, TaskClass::Normal)
            .unwrap();
        entities.install(
            &mut store,
            &mut scene,
            &mut assets,
            id,
            revision,
            &plan,
            character,
            0.0,
            false,
        );
        entities.loads.mark(id, revision);
        if id <= 301 {
            store
                .move_remote(
                    id,
                    MoveSample {
                        tick: 1,
                        position: position + Vec3::Z,
                        heading: 0.0,
                        mode: Mode::Walk,
                        speed: None,
                    },
                )
                .unwrap();
        }
    }
    let revision = Revision::from(store.own_entity().unwrap());
    entities.loads.mark(1, revision);
    let character = entities
        .build(&mut assets, &plan, 0.0, TaskClass::Normal)
        .unwrap();
    entities.install(
        &mut store,
        &mut scene,
        &mut assets,
        1,
        revision,
        &plan,
        character,
        0.0,
        false,
    );
    assets.textures.finish_pending(Duration::from_secs(5)).unwrap();
    let dt = 1.0 / 60.0;
    let mut times = Vec::new();
    for frame in 1..=12 {
        let now = f64::from(dt) * f64::from(frame);
        let start = Instant::now();
        store.advance(now, dt, |_| Some(centre.y));
        entities
            .update(
                &mut store,
                &mut scene,
                &mut assets,
                EntityFrame {
                    now,
                    dt,
                    eye: camera.eye(),
                    selected: Some(2),
                },
                None,
            )
            .unwrap();
        times.push(start.elapsed());
    }
    assert_eq!(store.entities().count(), 2000);
    assert_eq!(
        store
            .entities()
            .filter(|entity| entity.motion.displayed.movement != Mode::Stopped)
            .count(),
        300
    );
    let limits = WorldCharacterDraw {
        nearby: 1999,
        limit: Some(150),
        ..Default::default()
    };
    entities.with_draws(Some(1), true, Some(2), |objects, own, selected| {
        let view = View::preview(
            &camera,
            PixelSize::new(128, 96),
            Duration::ZERO,
            Default::default(),
        );
        let culled = character_culling(
            &assets,
            &view,
            objects,
            WorldCharacterDraw {
                own,
                selected,
                ..limits
            },
        );
        assert_eq!(culled.iter().filter(|&&skip| !skip).count(), 150);
        let priority = character_culling(
            &assets,
            &view,
            objects,
            WorldCharacterDraw {
                own,
                selected,
                limit: Some(1),
                ..limits
            },
        );
        assert_eq!(
            priority.iter().filter(|&&skip| !skip).count(),
            2,
            "own is {own:?}, selected is {selected:?}"
        );
    });
    scene.set_shadows(false);
    let start = Instant::now();
    let image = render(
        &mut entities,
        &mut scene,
        &assets,
        &mut camera,
        &mut output,
        limits,
    );
    let draw = start.elapsed();
    times.sort_unstable();
    eprintln!(
        "ENT-113 2,000/300/150, CPU frame median {:.3} ms, offscreen frame including readback {:.3} ms",
        times[times.len() / 2].as_secs_f64() * 1e3,
        draw.as_secs_f64() * 1e3
    );
    assert_eq!(image.len(), 128 * 96 * 4);
}

#[test]
fn t_ent_08_left_behind_body_and_replacement_spawn_draw_together() {
    let (_folder, mut assets, mut scene, camera, _output) = world();
    let mut store = EntityStore::new(
        EntitySettings {
            corpse_players: true,
            corpse_remain: 2.0,
            corpse_fade: 2.0,
            load_fade: 0.0,
            ..Default::default()
        },
        SpeedLimits::default(),
    );
    let mut entities = EntityScene::new(&mut assets);
    let old = Vec3::new(16.0, 1.0, 16.0);
    let new = old + Vec3::X * 2.0;
    let plan = LoadPlan::load(
        &assets.resolver,
        &assets.profile,
        "characters/hero/hero.cschr".parse().unwrap(),
        CharacterKind::Player,
    )
    .unwrap();
    let stage = |entities: &mut EntityScene, store: &EntityStore, assets: &mut Assets, now| {
        let revision = Revision::from(store.get(2).unwrap());
        let character = entities.build(assets, &plan, now, TaskClass::Normal).unwrap();
        entities.loads.mark(2, revision);
        entities.staged.insert(
            2,
            Staged {
                revision,
                plan: plan.clone(),
                character,
                fallback: false,
            },
        );
    };
    let (player, traits) = spawn(2, Kind::Player, old);
    store.spawn(player, traits, 0.0).unwrap();
    stage(&mut entities, &store, &mut assets, 0.0);
    let frame = |now| EntityFrame {
        now,
        dt: 0.0,
        eye: camera.eye(),
        selected: None,
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while entities.character(2).is_none() {
        entities
            .update(&mut store, &mut scene, &mut assets, frame(0.0), None)
            .unwrap();
        assert!(Instant::now() < deadline, "synthetic player did not load");
        std::thread::sleep(Duration::from_millis(2));
    }

    store.death(2, 1.0);
    store.despawn(2, cs_world::entities::Despawn::Left, 1.0);
    let (player, traits) = spawn(2, Kind::Player, new);
    store.spawn(player, traits, 1.0).unwrap();
    stage(&mut entities, &store, &mut assets, 1.0);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        entities
            .update(&mut store, &mut scene, &mut assets, frame(2.0), None)
            .unwrap();
        let both = entities.with_draws_and_ids(None, true, Some(2), |objects, _, selected, ids| {
            assert!(objects.iter().any(|object| object.placement.position == old));
            selected.is_some_and(|index| {
                assert_eq!(ids, [2]);
                assert_eq!(objects.len(), 2);
                objects[index].placement.position == new
            })
        });
        if both {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "replacement synthetic player did not load"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    store.finish_presentation(3.0);
    entities
        .update(&mut store, &mut scene, &mut assets, frame(3.0), None)
        .unwrap();
    entities.with_draws(None, true, None, |objects, _, _| {
        assert_eq!(objects.len(), 1);
        assert_eq!(objects[0].placement.position, new);
    });

    store.death(2, 4.0);
    store.finish_presentation(6.0);
    entities
        .update(&mut store, &mut scene, &mut assets, frame(6.0), None)
        .unwrap();
    let player = store.get(2).unwrap();
    assert_eq!(player.opacity(6.0), 0.0);
    assert!(entities.world_text_pose(player).is_some());
}

fn outfit_frame(camera: &Camera) -> EntityFrame {
    EntityFrame {
        now: 0.5,
        dt: 0.0,
        eye: camera.eye(),
        selected: None,
    }
}

/// ENG-040, ENG-042: a live outfit load runs as a task of the host's pool on a `cs-worker-<n>` thread; the scene
/// starts no `entity-outfit` thread.
#[test]
fn eng_040_entity_outfits_load_on_the_host_pool_without_entity_outfit_threads() {
    use crate::tasks::{CompletionSource, PoolConfig, TaskPool};

    let (_folder, mut assets, mut scene, camera, _output) = world();
    let pool = TaskPool::start(&PoolConfig::new(2, 65_536, 512).unwrap()).unwrap();
    assets.tasks = Some(pool.sender());
    let mut store = EntityStore::new(
        EntitySettings {
            load_fade: 0.0,
            ..Default::default()
        },
        SpeedLimits::default(),
    );
    let (npc, traits) = spawn(2, Kind::Npc, Vec3::new(16.0, 0.0, 16.0));
    store.spawn(npc, traits, 0.0).unwrap();
    let mut entities = EntityScene::new(&mut assets);
    let deadline = Instant::now() + Duration::from_secs(30);
    while entities.character(2).is_none() {
        assert!(Instant::now() < deadline, "synthetic character did not load");
        entities
            .update(&mut store, &mut scene, &mut assets, outfit_frame(&camera), None)
            .unwrap();
        std::thread::sleep(Duration::from_millis(2));
    }
    let ran_on = entities.tasks.ran_on.lock().unwrap().clone();
    assert_eq!(ran_on.len(), 1, "{ran_on:?}");
    assert!(
        ran_on.iter().all(|name| name.starts_with("cs-worker-")),
        "{ran_on:?}"
    );
    // The load went through the host's pool: its completion waits there for the host to take it.
    let completion = pool.try_next().expect("the outfit load's completion");
    assert_eq!(completion.owner(), loader::OWNER);
    assert_eq!(completion.description(), "entity 2 outfit");
}

/// ENT-022, ENG-046: a load whose entity was respawned (or dressed again) before it finished is dropped when it
/// arrives; the entity's current revision is loaded instead.
#[test]
fn ent_022_a_stale_outfit_load_result_is_dropped() {
    use crate::tasks::{Next, Owner, PoolConfig, Stage, Task, TaskClass, TaskPool};

    let (_folder, mut assets, mut scene, camera, _output) = world();
    let pool = TaskPool::start(&PoolConfig::new(1, 65_536, 512).unwrap()).unwrap();
    assets.tasks = Some(pool.sender());
    // The pool's one worker is held, so the outfit load waits in the queue.
    let (release, hold) = std::sync::mpsc::channel::<()>();
    let (started, holding) = std::sync::mpsc::channel();
    let stage = Stage::new(move || {
        let _ = started.send(());
        let _ = hold.recv_timeout(Duration::from_secs(30));
        Next::done(())
    });
    pool.submit(Task::new(Owner("test"), TaskClass::Blocking, "hold", stage))
        .unwrap();
    holding.recv_timeout(Duration::from_secs(30)).unwrap();

    let mut store = EntityStore::new(
        EntitySettings {
            load_fade: 0.0,
            ..Default::default()
        },
        SpeedLimits::default(),
    );
    let position = Vec3::new(16.0, 0.0, 16.0);
    let (npc, traits) = spawn(2, Kind::Npc, position);
    store.spawn(npc, traits, 0.0).unwrap();
    let mut entities = EntityScene::new(&mut assets);
    entities
        .update(&mut store, &mut scene, &mut assets, outfit_frame(&camera), None)
        .unwrap();
    assert_eq!(entities.loads.running(), 1);
    let stale = Revision::from(store.get(2).unwrap());
    // A replacement spawn of the same ID is a new generation while the old load waits.
    let (npc, traits) = spawn(2, Kind::Npc, position);
    store.spawn(npc, traits, 0.1).unwrap();
    let current = Revision::from(store.get(2).unwrap());
    assert_ne!(current, stale);
    drop(release);

    let deadline = Instant::now() + Duration::from_secs(30);
    while entities.loads.running() > 0 {
        assert!(Instant::now() < deadline, "the stale load did not finish");
        entities.prepare_outfits(&mut store, &mut assets, 0.5);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!entities.staged.contains_key(&2), "the stale plan was staged");
    assert!(!entities.visuals.contains_key(&2), "the stale plan was installed");
    // It waited in the pool's queue and ran on its worker once released.
    assert_eq!(*entities.tasks.ran_on.lock().unwrap(), ["cs-worker-0"]);

    while entities.character(2).is_none() {
        assert!(Instant::now() < deadline, "the current outfit did not load");
        entities
            .update(&mut store, &mut scene, &mut assets, outfit_frame(&camera), None)
            .unwrap();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(entities.visuals[&2].revision, current);
}

/// One frame of the world screen for the pulse test: the entity update step, then the world draw with its
/// character culling (ENT-110). Returns entity 2's drawn LOD, none while it is culled.
fn pulse_frame(
    entities: &mut EntityScene,
    store: &mut EntityStore,
    scene: &mut WorldScene,
    assets: &mut Assets,
    camera: &mut Camera,
    now: f64,
    dt: f32,
) -> Option<usize> {
    let frame = EntityFrame {
        now,
        dt,
        eye: camera.eye(),
        selected: None,
    };
    entities.update(store, scene, assets, frame, None).unwrap();
    entities.with_draws(None, true, None, |objects, own, selected| {
        drop(
            scene
                .prepare_with(
                    PixelSize::new(128, 96),
                    assets,
                    camera,
                    Duration::from_secs_f32(dt),
                    WorldFrame {
                        objects,
                        character_draw: Some(WorldCharacterDraw {
                            own,
                            selected,
                            ..WorldCharacterDraw::default()
                        }),
                        fixed: true,
                        ..Default::default()
                    },
                )
                .unwrap(),
        );
    });
    entities.character(2).unwrap().drawn_lod()
}

// ITM-087 (Q-1625): the pulse clock runs in the entity update step every frame once the look is loaded, drawn or
// not: an entity culled for 2 s and then drawn again shows the factor for t advanced by those 2 s.
#[test]
fn itm_087_the_pulse_clock_runs_while_the_entity_is_culled() {
    const DT: f32 = 0.1;
    let (_folder, mut assets, mut scene, mut camera, _output) = world();
    let mut store = EntityStore::new(
        EntitySettings {
            load_fade: 0.0,
            ..Default::default()
        },
        SpeedLimits::default(),
    );
    let mut position = Vec3::new(16.0, 0.0, 16.0);
    position.y = scene
        .movement_geometry(camera.eye(), &[], false)
        .entity_ground(position)
        .unwrap();
    let (npc, traits) = spawn(2, Kind::Npc, position);
    store.spawn(npc, traits, 0.0).unwrap();
    let mut entities = EntityScene::new(&mut assets);
    camera.target = position + Vec3::Y * 0.4;
    camera.distance = 2.25;
    camera.pitch = -0.74;
    let mut now = 0.5;
    let deadline = Instant::now() + Duration::from_secs(5);
    while entities.character(2).is_none() {
        assert!(Instant::now() < deadline, "synthetic character did not load");
        let frame = EntityFrame {
            now,
            dt: 0.0,
            eye: camera.eye(),
            selected: None,
        };
        entities
            .update(&mut store, &mut scene, &mut assets, frame, None)
            .unwrap();
        std::thread::sleep(Duration::from_millis(2));
    }
    let timing = assets.profile.items.emissive_timing();
    let mut expected = cs_world::items::emissive::PulseClock::default();
    let mut frame = |camera: &mut Camera, now: &mut f64| {
        *now += f64::from(DT);
        expected.advance(DT, timing);
        pulse_frame(
            &mut entities,
            &mut store,
            &mut scene,
            &mut assets,
            camera,
            *now,
            DT,
        )
    };
    assert!(frame(&mut camera, &mut now).is_some(), "drawn on screen");
    // The camera looks at a point 20 m away with its far plane at 10 m, so the entity is culled.
    let mut away = Camera {
        target: position + Vec3::new(20.0, 0.4, 0.0),
        far: 10.0,
        ..camera.clone()
    };
    for _ in 0..20 {
        assert!(frame(&mut away, &mut now).is_none(), "culled");
    }
    assert!(frame(&mut camera, &mut now).is_some(), "drawn again");
    let pulse = entities.character(2).unwrap().pulse();
    assert_eq!(
        pulse, expected,
        "the clock advanced by every frame's time, culled or not"
    );
    // t = 2.2 s: risen and held, where a clock paused while culled would be at t = 0.2 s.
    assert!(pulse.factor() > 0.8, "factor {}", pulse.factor());
}

// ITM-087 (Q-1625): the pulse clock is the entity's. A re-dress whose look has another clip set, and then another
// skeleton, keeps the clock where it was and runs it on; a new spawn of the same ID starts it at 0.
#[test]
fn itm_087_a_redress_keeps_the_pulse_clock_across_skeleton_and_clip_changes() {
    const DT: f32 = 0.1;
    let (_folder, mut assets, mut scene, camera, _output) = world();
    let mut store = EntityStore::new(
        EntitySettings {
            load_fade: 0.0,
            ..Default::default()
        },
        SpeedLimits::default(),
    );
    let position = Vec3::new(16.0, 0.0, 16.0);
    let (npc, traits) = spawn(2, Kind::Npc, position);
    store.spawn(npc, traits, 0.0).unwrap();
    let mut entities = EntityScene::new(&mut assets);
    let mut now = 0.5;
    let deadline = Instant::now() + Duration::from_secs(5);
    while entities.character(2).is_none() {
        assert!(Instant::now() < deadline, "synthetic character did not load");
        let frame = EntityFrame {
            now,
            dt: 0.0,
            eye: camera.eye(),
            selected: None,
        };
        entities
            .update(&mut store, &mut scene, &mut assets, frame, None)
            .unwrap();
        std::thread::sleep(Duration::from_millis(2));
    }
    let timing = assets.profile.items.emissive_timing();
    let mut expected = cs_world::items::emissive::PulseClock::default();
    // Runs entity update steps of DT each, advancing the expected clock alongside.
    let mut run = |entities: &mut EntityScene,
                   store: &mut EntityStore,
                   scene: &mut WorldScene,
                   assets: &mut Assets,
                   now: &mut f64,
                   frames: usize| {
        for _ in 0..frames {
            *now += f64::from(DT);
            expected.advance(DT, timing);
            let frame = EntityFrame {
                now: *now,
                dt: DT,
                eye: camera.eye(),
                selected: None,
            };
            entities.update(store, scene, assets, frame, None).unwrap();
        }
        expected
    };
    let before = run(&mut entities, &mut store, &mut scene, &mut assets, &mut now, 15);
    assert_eq!(entities.character(2).unwrap().pulse(), before);
    assert!(
        before.factor() > 0.8,
        "risen before the re-dress: {}",
        before.factor()
    );

    let plan = LoadPlan::load(
        &assets.resolver,
        &assets.profile,
        "looks/2.cschr".parse().unwrap(),
        CharacterKind::Npc,
    )
    .unwrap();
    // Each re-dress is a looks change of the same entity whose new look differs in its clip set, then also in
    // its skeleton, so the playback is not preserved; only the clock is carried over.
    let changes: [fn(&mut LoadPlan); 2] = [
        |plan| plan.descriptor.clips = "looks/other.csclips".into(),
        |plan| plan.descriptor.skeleton = "looks/other.skel.glb".into(),
    ];
    let mut redressed = plan.clone();
    for (index, change) in changes.into_iter().enumerate() {
        change(&mut redressed);
        let tag = SocialTag {
            mark: index as u16 + 1,
            ..SocialTag::default()
        };
        store.set_social_tag(2, tag, now);
        let revision = Revision::from(store.get(2).unwrap());
        let character = entities
            .build(&mut assets, &plan, now, TaskClass::Normal)
            .unwrap();
        assert_eq!(
            character.pulse(),
            Default::default(),
            "a built look's own clock is at 0"
        );
        entities.install(
            &mut store,
            &mut scene,
            &mut assets,
            2,
            revision,
            &redressed,
            character,
            now,
            false,
        );
        entities.loads.mark(2, revision);
        assert_eq!(
            entities.character(2).unwrap().pulse(),
            run(&mut entities, &mut store, &mut scene, &mut assets, &mut now, 0),
            "re-dress {index} kept the entity's clock"
        );
        let after = run(&mut entities, &mut store, &mut scene, &mut assets, &mut now, 3);
        assert_eq!(entities.character(2).unwrap().pulse(), after, "and it runs on");
    }

    // A new spawn of the same ID is a new entity: its look starts the clock at 0.
    let (npc, traits) = spawn(2, Kind::Npc, position);
    store.spawn(npc, traits, now).unwrap();
    let revision = Revision::from(store.get(2).unwrap());
    let character = entities
        .build(&mut assets, &plan, now, TaskClass::Normal)
        .unwrap();
    entities.install(
        &mut store,
        &mut scene,
        &mut assets,
        2,
        revision,
        &plan,
        character,
        now,
        false,
    );
    assert_eq!(
        entities.character(2).unwrap().pulse(),
        Default::default(),
        "a new entity's clock starts at 0"
    );
}

/// The item [`with_plugged_blade`] adds: the synthetic blade, wearing an effect plug that shows a ground effect on
/// joint 0.
const PLUGGED_BLADE: u32 = 1002;

/// The NPC template [`with_plugged_blade`] adds: the synthetic player look holding [`PLUGGED_BLADE`].
const WEARER_TEMPLATE: u32 = 7;

/// Adds [`PLUGGED_BLADE`] and [`WEARER_TEMPLATE`] to the synthetic package.
fn with_plugged_blade(root: &std::path::Path) {
    use cs_formats::{
        effect::{self, Effect, EffectPart, GroundPart, PartCommon, PartKind},
        mesh::BlendFactor,
    };

    let part = EffectPart {
        common: PartCommon {
            state: 0b0001_0010,
            src_factor: BlendFactor::SrcAlpha,
            dst_factor: BlendFactor::InvSrcAlpha,
            start_time: 0.0,
            life: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            hide_time: 0.0,
            show_time: 0.0,
            offset: [0.0; 3],
            velocity: [0.0; 3],
            acceleration: [0.0; 3],
            spin: [0.0; 3],
            frame_rate: 0.0,
            frame_flags: 0,
            frames: Vec::new(),
        },
        kind: PartKind::Ground(GroundPart {
            size: [1.0, 1.0],
            grow: [0.0; 2],
            lift: 0.05,
            flags: 0,
        }),
    };
    let bytes = effect::write(&Effect {
        life: 0.0,
        speed: 0.0,
        shake_delay: 0.0,
        forward: -1,
        flags: 0,
        parts: vec![part],
    })
    .unwrap();
    std::fs::create_dir_all(root.join("fx")).unwrap();
    std::fs::write(root.join("fx/plugged.cseffect"), bytes).unwrap();
    std::fs::write(
        root.join("fx/plugged.csfxplug"),
        "[[entry]]\neffect = 'fx/plugged.cseffect'\njoint = 0\n",
    )
    .unwrap();
    let items = root.join("tables/items.toml");
    let mut rows = std::fs::read_to_string(&items).unwrap();
    let blade = rows.split("[[row]]").nth(1).unwrap().to_owned();
    rows.push_str(&format!(
        "\n[[row]]{}\neffect_plug = 'fx/plugged.csfxplug'\n",
        blade.replace("id = 1001", &format!("id = {PLUGGED_BLADE}"))
    ));
    std::fs::write(items, rows).unwrap();
    std::fs::write(
        root.join("tables/npc_templates.toml"),
        format!(
            "[[row]]\nid = {WEARER_TEMPLATE}\nkind = 'npc'\nname = 'fixture.wearer'\nlook = 1\nweapon_right = {PLUGGED_BLADE}\n"
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("tables/npc_combat.toml"),
        format!("[[row]]\nid = {WEARER_TEMPLATE}\naggression = 'peaceful'\nhp_max = 10\n"),
    )
    .unwrap();
}

// ANI-050 (Q-1642), ENG-012: the effects attached to a moving character advance at this frame's pose. The entity
// update (F6.3) takes the pose the entity's motion (F6.1) and animation reached this frame, so the effect step (F6.5)
// advances the attachment where the character is now; the draw (F9) moves it no further.
#[test]
fn ani_050_an_effect_attached_to_a_moving_character_sits_at_this_frames_pose() {
    const DT: f32 = 0.05;
    let (_folder, mut assets, mut scene, mut camera, _output) = world_with(with_plugged_blade);
    let mut store = EntityStore::new(
        EntitySettings {
            load_fade: 0.0,
            ..Default::default()
        },
        SpeedLimits::default(),
    );
    let position = Vec3::new(16.0, 0.0, 16.0);
    let (mut wearer, mut traits) = spawn(2, Kind::Npc, position);
    wearer.template = WEARER_TEMPLATE;
    traits.look = Some(1);
    traits.model = Some("looks/1.cschr".into());
    store.spawn(wearer, traits, 0.0).unwrap();
    let mut entities = EntityScene::new(&mut assets);
    camera.target = position;
    camera.distance = 6.0;
    let size = PixelSize::new(128, 96);
    let mut now = 0.0;
    let mut frame = |store: &mut EntityStore, now: f64, dt: f32| {
        // F6.1, F6.3.
        store.advance(now, dt, |_| None);
        let eye = camera.eye();
        entities
            .update(
                store,
                &mut scene,
                &mut assets,
                EntityFrame {
                    now,
                    dt,
                    eye,
                    selected: None,
                },
                None,
            )
            .unwrap();
        let character = entities.character(2);
        let posed = character.and_then(Character::effect_pose);
        // F6.5.
        scene
            .settle_zone(size, &assets, &mut camera, Duration::from_secs_f32(dt))
            .unwrap();
        entities
            .with_effects(|objects| {
                scene.settle_effects(
                    size,
                    &mut assets,
                    &camera,
                    (Duration::from_secs_f32(dt), None),
                    objects,
                )
            })
            .unwrap();
        let stepped = entities.character(2).map(Character::effect_plug_positions);
        // F9.
        entities.with_draws(None, true, None, |objects, own, selected| {
            drop(
                scene
                    .prepare_with(
                        size,
                        &assets,
                        &mut camera,
                        Duration::ZERO,
                        WorldFrame {
                            objects,
                            character_draw: Some(WorldCharacterDraw {
                                own,
                                selected,
                                ..WorldCharacterDraw::default()
                            }),
                            draw_only: true,
                            ..Default::default()
                        },
                    )
                    .unwrap(),
            );
        });
        let drawn = entities.character(2).map(Character::effect_plug_positions);
        (posed, stepped, drawn)
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while !frame(&mut store, now, 0.0)
        .1
        .is_some_and(|plugs| !plugs.is_empty())
    {
        assert!(Instant::now() < deadline, "the wearer's attachment did not start");
        std::thread::sleep(Duration::from_millis(2));
    }
    store
        .move_remote(
            2,
            MoveSample {
                tick: 1,
                position: position + Vec3::X * 4.0,
                heading: 0.0,
                mode: Mode::Walk,
                speed: None,
            },
        )
        .unwrap();
    let mut last = None;
    for _ in 0..4 {
        now += f64::from(DT);
        let (posed, stepped, drawn) = frame(&mut store, now, DT);
        let at = store.get(2).unwrap().motion.displayed.position;
        let posed = posed.unwrap().w_axis.truncate();
        assert!(
            posed.abs_diff_eq(at, 1e-5),
            "the attachment advanced at the pose at {posed}, not this frame's at {at}"
        );
        assert_ne!(last, Some(at), "the character moves");
        last = Some(at);
        assert_eq!(drawn, stepped, "the draw moved the attachment");
    }
}

/// [`with_plugged_blade`], and the effect plug on look 2's character, so that a character loaded from it on its own
/// (as a stall counter is, with no outfit) shows the plug's effect.
fn with_plugged_look(root: &std::path::Path) {
    with_plugged_blade(root);
    let looks = root.join("tables/looks.toml");
    let rows = std::fs::read_to_string(&looks).unwrap().replace(
        "character = \"looks/2.cschr\"",
        "character = \"looks/2.cschr\"\neffect_plug = \"fx/plugged.csfxplug\"",
    );
    std::fs::write(looks, rows).unwrap();
}

// ENG-012 (Q-1642), FXR-072: a character drawn in the world that is no entity and wears no outfit, as a stall
// counter is, has its attached effects advanced in the effect step (F6.5) like every other: the effect starts there
// and advances once per frame by the frame's step, and the draw (F9) advances it no further.
#[test]
fn eng_012_a_counter_characters_attached_effect_advances_once_per_frame() {
    const DT: f32 = 0.05;
    let (_folder, mut assets, mut scene, mut camera, _output) = world_with(with_plugged_look);
    let id = "looks/2.cschr".parse().unwrap();
    let character = Character::load(&mut assets, &id).unwrap();
    assert!(character.outfit_effects().is_none(), "a counter wears no outfit");
    let mut objects = vec![Object {
        placement: Placement {
            position: Vec3::new(16.0, 0.0, 16.0),
            ..Placement::default()
        },
        ..Object::from(Preview::Character(Box::new(character)))
    }];
    scene.effects_mut().add_characters(&mut assets, &objects).unwrap();
    camera.target = Vec3::new(16.0, 0.0, 16.0);
    camera.distance = 6.0;
    let size = PixelSize::new(128, 96);
    let clocks = |objects: &[Object]| match &objects[0].preview {
        Preview::Character(character) => character.effect_plug_clocks(),
        Preview::Geometry(_) => unreachable!(),
    };
    for frame in 1..=3 {
        let step = Duration::from_secs_f32(DT);
        scene.settle_zone(size, &assets, &mut camera, step).unwrap();
        scene
            .settle_effects(size, &mut assets, &camera, (step, None), &mut objects)
            .unwrap();
        let stepped = clocks(&objects);
        assert_eq!(stepped.len(), 1, "frame {frame}: the look's plug effect started");
        assert!(
            (stepped[0] - DT * frame as f32).abs() < 1e-5,
            "frame {frame}: advanced to {}, not by one step a frame",
            stepped[0]
        );
        drop(
            scene
                .prepare_with(
                    size,
                    &assets,
                    &mut camera,
                    Duration::ZERO,
                    WorldFrame {
                        objects: &mut objects,
                        draw_only: true,
                        ..Default::default()
                    },
                )
                .unwrap(),
        );
        assert_eq!(clocks(&objects), stepped, "frame {frame}: the draw advanced it");
    }
}

// ANI-050 (Q-1642), CHR-041: an entity's cloak simulates in the entity update (F6.3), once per frame at the update
// LOD from this frame's camera; the draw (F9), given the frame's elapsed time as the live world gives it, only draws
// it and leaves the simulated vertices as the update left them.
#[test]
fn ani_050_a_cloak_simulates_once_per_frame_in_the_update_not_in_the_draw() {
    const DT: f32 = 0.05;
    let (_folder, mut assets, mut scene, mut camera, _output) = world_with(with_plugged_blade);
    let mut store = EntityStore::new(
        EntitySettings {
            load_fade: 0.0,
            ..Default::default()
        },
        SpeedLimits::default(),
    );
    let position = Vec3::new(16.0, 0.0, 16.0);
    let (mut wearer, mut traits) = spawn(2, Kind::Npc, position);
    wearer.template = WEARER_TEMPLATE;
    traits.look = Some(1);
    traits.model = Some("looks/1.cschr".into());
    store.spawn(wearer, traits, 0.0).unwrap();
    let mut entities = EntityScene::new(&mut assets);
    camera.target = position;
    // Near enough for the simple cloak's LODs (0 and 1) at row 0.
    camera.distance = 2.0;
    let size = PixelSize::new(128, 96);
    let cloaks = |entities: &EntityScene| entities.character(2).map(Character::cloak_positions);
    let mut now = 0.0;
    let deadline = Instant::now() + Duration::from_secs(10);
    while cloaks(&entities).is_none_or(|cloaks| cloaks.is_empty()) {
        assert!(Instant::now() < deadline, "the wearer's character did not load");
        std::thread::sleep(Duration::from_millis(2));
        store.advance(now, 0.0, |_| None);
        let frame = EntityFrame {
            now,
            dt: 0.0,
            eye: camera.eye(),
            selected: None,
        };
        entities
            .update(&mut store, &mut scene, &mut assets, frame, None)
            .unwrap();
    }
    for _ in 0..3 {
        now += f64::from(DT);
        // F6.1, F6.3: the entity update, then its cloak step from this frame's camera.
        store.advance(now, DT, |_| None);
        let frame = EntityFrame {
            now,
            dt: DT,
            eye: camera.eye(),
            selected: None,
        };
        entities
            .update(&mut store, &mut scene, &mut assets, frame, None)
            .unwrap();
        let before = cloaks(&entities).unwrap();
        let view = scene
            .character_view(&camera, size, &assets.profile.profile)
            .unwrap();
        entities
            .update_cloaks(&store, &assets, &view, Duration::from_secs_f32(DT))
            .unwrap();
        let updated = cloaks(&entities).unwrap();
        assert_ne!(updated[0], before[0], "the update did not simulate the cloak");
        // F9, with the frame's elapsed time.
        entities.with_draws(None, true, None, |objects, own, selected| {
            drop(
                scene
                    .prepare_with(
                        size,
                        &assets,
                        &mut camera,
                        Duration::ZERO,
                        WorldFrame {
                            objects,
                            elapsed: Some(Duration::from_secs_f32(DT)),
                            character_draw: Some(WorldCharacterDraw {
                                own,
                                selected,
                                ..WorldCharacterDraw::default()
                            }),
                            draw_only: true,
                            ..Default::default()
                        },
                    )
                    .unwrap(),
            );
        });
        assert_eq!(
            cloaks(&entities).unwrap(),
            updated,
            "the draw simulated the cloak again"
        );
    }
}

// ANI-050 (Q-1642), CHR-051: the cloak's update LOD uses row 0 of the thresholds; the draw's LOD uses the crowding
// row r. Where row 0 gives a LOD with a cloak grid and row r one without, the update still simulates the cloak.
#[test]
fn ani_050_the_cloak_update_uses_row_0_while_the_draw_uses_the_crowding_row() {
    let (_folder, mut assets, _scene, _camera, _output) = world();
    let id = "looks/1.cschr".parse().unwrap();
    let mut character = Character::load(&mut assets, &id).unwrap();
    let radius = character.motion_dimensions().1 / 1.1;
    let fov: f32 = 0.8;
    // CHR-051's value v = 3.5: row 0 [1.5, 4, 8, 16] gives LOD 1 and row 1 [1, 3, 6] gives LOD 2. The simple cloak's
    // grids are listed for LODs 0 and 1 only.
    let camera = Camera {
        mode: CameraMode::Orbit,
        target: Vec3::ZERO,
        yaw: 0.0,
        pitch: 0.0,
        distance: 3.5 * radius / fov,
        fov_y_deg: fov.to_degrees(),
        near: 0.1,
        far: 10_000.0,
        ..Camera::default()
    };
    let mut view = View::preview(
        &camera,
        PixelSize::new(128, 96),
        Duration::ZERO,
        Default::default(),
    );
    view.crowding = vec![1];
    view.nearby_characters = 1;
    let placement = Placement::default();
    assert_eq!(
        character.draw_lod(&assets, &view, placement).map(|lod| lod.index),
        Some(2)
    );
    let before = character.cloak_positions();
    let lod = character
        .update_cloak(
            &assets,
            &view,
            placement,
            Movement::Walk,
            Duration::from_secs_f32(0.05),
        )
        .unwrap();
    assert_eq!(lod, Some(1), "the update's LOD is row 0's");
    assert_ne!(
        character.cloak_positions()[0],
        before[0],
        "the cloak simulated at the update's LOD"
    );
}

/// ENG-100 (Q-1688): a cloak's simulation draws from the cloak stream (2⁶³ + 7) seeded with the assets'
/// presentation seed: the same seed simulates the same, another seed otherwise.
#[test]
fn eng_100_cloak_simulation_draws_from_the_cloak_stream() {
    let simulate = |seed| {
        let (_folder, mut assets, _scene, _camera, _output) = world();
        assets.presentation_seed = seed;
        let id = "looks/1.cschr".parse().unwrap();
        let mut character = Character::load(&mut assets, &id).unwrap();
        let radius = character.motion_dimensions().1 / 1.1;
        let fov: f32 = 0.8;
        let camera = Camera {
            mode: CameraMode::Orbit,
            target: Vec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
            distance: radius / fov,
            fov_y_deg: fov.to_degrees(),
            near: 0.1,
            far: 10_000.0,
            ..Camera::default()
        };
        let view = View::preview(
            &camera,
            PixelSize::new(128, 96),
            Duration::ZERO,
            Default::default(),
        );
        for _ in 0..20 {
            character
                .update_cloak(
                    &assets,
                    &view,
                    Placement::default(),
                    Movement::Walk,
                    Duration::from_secs_f32(0.05),
                )
                .unwrap();
        }
        let randoms = character.cloak_randoms();
        assert!(!randoms.is_empty(), "the character wears a cloak");
        for random in randoms {
            assert!(random.draws() > 0, "the cloak drew");
            let mut stream = Pcg32::new(seed, (1 << 63) + 7);
            for _ in 0..random.draws() {
                stream.next();
            }
            assert_eq!(random.clone().next(), stream.next(), "the cloak stream");
        }
        character.cloak_positions()
    };
    let positions = simulate(5);
    assert_eq!(simulate(5), positions);
    assert_ne!(simulate(6), positions, "the cloak follows the seed");
}

/// Q-1657, ENG-050, ENG-060: with a host's asset manager, every part a character wears is a `part` entry, `ready`
/// from the next F3 and charged to the `mesh` budget (its GPU buffers and the CPU data it keeps), referenced while
/// the character lives; a second character wearing the same parts shares their entries. Once both are gone the
/// entries are unreferenced and released, and the charge goes with them.
#[test]
fn q_1657_a_characters_parts_are_part_entries_charged_to_the_mesh_budget() {
    use crate::assets::manager::{AssetConfig, AssetManager, AssetState, Budget};
    use crate::tasks::TaskPool;
    use cs_pack_core::AssetKind;

    let folder = tempfile::tempdir().unwrap();
    cs_testdata::generate_with_looks(folder.path()).unwrap();
    let resolver = Arc::new(
        cs_pack::load_folder(folder.path(), None, &Limits::default(), &supported_formats()).unwrap(),
    );
    let profile = RuntimeProfile::load(&resolver, &[]).unwrap();
    let registry = Registry::<SettingsPlayer>::new(config_keys()).unwrap();
    let config = registry
        .load_with_env(Default::default(), &Default::default(), &[])
        .unwrap();
    let settings = RenderSettings::from_config(&config).unwrap();
    let mut assets = Assets::new(GpuDevice::headless().unwrap(), resolver, profile, &settings).unwrap();
    // The manager's loads, the parts' textures included, run on worker threads, as in the client (ENG-042).
    let pool = TaskPool::start(&crate::tasks::PoolConfig::new(2, 1_024, 64).unwrap()).unwrap();
    let manager = AssetManager::with_config(pool.sender(), AssetConfig::default());
    assets.attach_manager(manager.clone());
    let parts: Vec<AssetId> = ["upper", "lower", "head"]
        .map(|part| format!("characters/hero/{part}.part.glb").parse().unwrap())
        .into();

    let id = "characters/hero/hero.cschr".parse().unwrap();
    let character = Character::load(&mut assets, &id).unwrap();
    manager.apply(Duration::ZERO, Duration::from_secs(60));
    let stats = manager.stats();
    for part in &parts {
        assert!(manager.contains(part, AssetKind::Part), "{part} is no part entry");
        assert!(!manager.is_unreferenced(part, AssetKind::Part), "{part}");
    }
    let ready = stats.entries(AssetKind::Part, AssetState::Ready);
    assert!(ready >= parts.len(), "{ready} part entries");
    assert_eq!(stats.entries(AssetKind::Part, AssetState::Failed), 0);
    let mesh = stats.charge(Budget::Mesh);
    assert!(mesh.charge > 0, "the parts are charged to `mesh`");
    assert_eq!(mesh.referenced, mesh.charge);
    assert_eq!(stats.charge(Budget::Character).charge, 0, "not to `character`");

    let again = Character::load(&mut assets, &id).unwrap();
    manager.apply(Duration::ZERO, Duration::from_secs(60));
    assert_eq!(manager.stats().entries(AssetKind::Part, AssetState::Ready), ready);
    assert_eq!(manager.stats().charge(Budget::Mesh), mesh, "shared, charged once");

    drop((character, again));
    manager.apply(Duration::from_secs(1), Duration::from_secs(60));
    for part in &parts {
        assert!(manager.is_unreferenced(part, AssetKind::Part), "{part}");
    }
    assert!(manager.release_unreferenced() >= parts.len());
    let stats = manager.stats();
    for state in AssetState::ALL {
        assert_eq!(stats.entries(AssetKind::Part, state), 0);
    }
    assert_eq!(stats.charge(Budget::Mesh).charge, 0);
}

/// ENG-100, FXR-098: the entity scene's event effects choose on FXR-004's client generator (stream 0), seeded with
/// the assets' presentation seed.
#[test]
fn eng_100_event_choices_draw_from_the_client_generator() {
    let (_folder, mut assets, _scene, _camera, _output) = world();
    let words = |assets: &mut Assets, seed| {
        assets.presentation_seed = seed;
        let mut entities = EntityScene::new(assets);
        [entities.random.next(), entities.random.next()]
    };
    let mut client = Pcg32::new(23, 0);
    assert_eq!(words(&mut assets, 23), [client.next(), client.next()]);
    assert_ne!(
        words(&mut assets, 24),
        words(&mut assets, 23),
        "the choices follow the seed"
    );
}
