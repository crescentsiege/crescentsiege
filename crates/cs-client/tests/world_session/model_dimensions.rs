use std::{fs, path::Path, sync::Arc, time::Instant};

use cs_client::front::screens::world::PlaceholderWorld;
use cs_engine::{
    assets::{Assets, ReleaseProfile, RuntimeProfile, supported_formats},
    scene::camera::Camera,
};
use cs_formats::character::{Skeleton, descriptor};
use cs_platform::{
    config::{Player, Registry},
    window::PixelSize,
};
use cs_render::{
    GpuDevice,
    settings::{RenderSettings, config_keys},
};
use cs_world::{entities::anim::Bindings, movement::Vec3};

use super::*;

const SIZE: PixelSize = PixelSize {
    width: 128,
    height: 96,
};
const BASE_SCALE: Vec3 = Vec3::new(0.9, 1.2, 1.1);
const FORM_TRIGGER: ClientMessage = ClientMessage::Emote { action: 5 };

struct ModelWorld {
    world: PlaceholderWorld,
    assets: Assets,
    front: FrontRuntime,
    clock: FrameLoop,
    base_box: Vec3,
}

impl ModelWorld {
    fn new(script: WorldScript) -> Self {
        Self::with_fixture(script, |_, _, _| {})
    }

    fn with_fixture(
        script: WorldScript,
        configure: impl FnOnce(&Path, &descriptor::Character, &Skeleton),
    ) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        cs_testdata::front::settings::capture_content(root).unwrap();
        let mut base = read_descriptor(root, "looks/1.cschr");
        let skeleton = Skeleton::from_slice(&fs::read(root.join(&base.skeleton)).unwrap()).unwrap();
        let bounds = skeleton.bounds();
        assert_close(bounds.max[1], 1.75);
        let base_box = Vec3::from(bounds.max) - Vec3::from(bounds.min);
        base.scale = BASE_SCALE.to_array();
        fs::write(root.join("looks/1.cschr"), base.to_toml()).unwrap();
        let mut joints = skeleton.joints().to_vec();
        // Move only the head's bind position. Its rest translation is unchanged.
        let head = joints
            .iter_mut()
            .find(|joint| joint.name.as_deref() == Some("head"))
            .unwrap();
        head.inverse_bind[13] = -2.3;
        let form_skeleton = Skeleton::new(joints).unwrap();
        fs::write(root.join("looks/form.skel.glb"), form_skeleton.to_glb().unwrap()).unwrap();
        let mut form = read_descriptor(root, "looks/2.cschr");
        form.skeleton = "looks/form.skel.glb".into();
        form.scale = [1.25; 3];
        fs::write(root.join("looks/2.cschr"), form.to_toml()).unwrap();
        let looks = root.join("tables/looks.toml");
        let mut rows = fs::read_to_string(&looks).unwrap();
        rows.push_str("\nheight = 1.4\nradius = 0.3\n");
        fs::write(looks, rows).unwrap();
        fs::write(
            root.join("tables/forms.toml"),
            "[[row]]\nid = 1\nlook = 2\nscale = 1.5\ngrow_from = 0.75\ngrow_rate = 1.0\n\n\
             [[row]]\nid = 2\nlook = 3\nscale = 2.0\n\n\
             [[row]]\nid = 3\nscale = 0.5\n",
        )
        .unwrap();
        configure(root, &base, &skeleton);
        let resolver = Arc::new(
            cs_pack::load_folder(root, None, &cs_pack_core::Limits::default(), &supported_formats()).unwrap(),
        );
        let profile = RuntimeProfile::load(&resolver, &[]).unwrap();
        let content = FrontContent::load(profile.profile.clone(), &ReleaseProfile(&resolver)).unwrap();
        let row = content.tables.get("forms").unwrap().get(1).unwrap();
        assert_eq!(row.get("grow_from"), Some(cs_formats::table::Value::F32(0.75)));
        assert_eq!(row.get("grow_rate"), Some(cs_formats::table::Value::F32(1.0)));
        let registry = Registry::<Player>::new(config_keys()).unwrap();
        let config = registry
            .load_with_env(Default::default(), &Default::default(), &[])
            .unwrap();
        let settings = RenderSettings::from_config(&config).unwrap();
        let options = settings.render_options(profile.render);
        let mut assets = Assets::new(GpuDevice::headless().unwrap(), resolver, profile, &settings).unwrap();
        let characters = CHARACTERS
            .replace("nation = 1", "nation = 7")
            .replace("race = 1", "race = 31")
            .replace("class = 1", "class = 44")
            .replace("zone = 14", "zone = 1");
        let port = StubConfig::parse(fixture::stub(&characters, "").as_bytes())
            .unwrap()
            .into_port(3, "|")
            .unwrap()
            .with_world_script(script);
        let source = fixture::source(false, false).unwrap();
        let (front, clock, _) = movement_session_with_port(port, &source, "0.05", |front| *front = content);
        let world = PlaceholderWorld::load_zone(
            front.world_player().unwrap(),
            &mut assets,
            options,
            SIZE,
            Default::default(),
        )
        .unwrap()
        .unwrap();
        Self {
            world,
            assets,
            front,
            clock,
            base_box,
        }
    }

    fn tick(&mut self) {
        self.world.tick(&mut self.front, &mut self.assets, SIZE).unwrap();
    }

    fn wait_for_height(&mut self, height: f32) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            // Keep the simulation clock fixed while the outfit worker finishes.
            self.tick();
            let entity = store(&self.front).own_entity().unwrap();
            if (entity.traits.height - height).abs() < 1e-5 {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "synthetic outfit for form {:?} has height {}, expected {height}",
                entity.outfit.form,
                entity.traits.height,
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Ticks, with the simulation clock fixed, until the own entity's model with the clip `name` is attached. The
    /// outfit's dimensions are published as soon as its plan is read, while its textures may still be loading; the
    /// model attaches only once they are resident, so a height alone does not show it. A posture change asked for
    /// before the model attaches plays no transition clip: the model attaches in the posture the entity already has.
    fn wait_for_clip(&mut self, name: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let entity = store(&self.front).own_entity().unwrap();
            if (0..)
                .map_while(|clip| Bindings::loaded_clip_name(entity, clip))
                .any(|clip| clip == name)
            {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the own model with clip {name} did not attach"
            );
            std::thread::sleep(Duration::from_millis(2));
            self.tick();
        }
    }

    fn receive_form(&mut self, form: Option<u32>) {
        self.front.send_world(FORM_TRIGGER).unwrap();
        run_until(&mut self.front, &mut self.clock, |front| {
            store(front).own_entity().unwrap().outfit.form == form
        });
    }

    fn assert_camera(&self, height: f32, radius: f32) {
        let controls = self.front.world_controls().unwrap();
        assert_close(controls.body.height, height);
        assert_close(controls.body.radius, radius);
        let traits = &store(&self.front).own_entity().unwrap().traits;
        assert_close(traits.height, height);
        assert_close(traits.radius, radius);
        let mut camera = Camera::default();
        controls.build_camera(&FlatWorld, &self.assets.profile.profile, None, &mut camera);
        let expected = controls.mover.position + Vec3::Y * (0.8 * height);
        assert!(camera.target.distance(expected) < 1e-5);
    }
}

/// A session whose own character's root joint is at 0.9 standing and sinks to 0.4 over its 1 s sit-down clip.
fn sitting_session() -> ModelWorld {
    use cs_formats::character::{
        Clip, ClipTable,
        timeline::{Channel, ChannelKeys, Timeline},
    };
    ModelWorld::with_fixture(WorldScript::new(OWN), |root, model, skeleton| {
        let timeline = Timeline::for_skeleton(
            skeleton,
            30.0,
            vec![Channel {
                node: skeleton.joint_node(0).unwrap(),
                times: vec![0.0, 1.0, 2.0],
                keys: ChannelKeys::Translation(vec![[0.0, 0.9, 0.0], [0.0, 0.4, 0.0], [0.0, 0.9, 0.0]]),
                keys_per_second: None,
            }],
        )
        .unwrap();
        fs::write(root.join(&model.timeline), timeline.to_glb().unwrap()).unwrap();
        let clips = ClipTable::new(vec![
            Clip::new("idle", 0.0, 0.0),
            Clip::new("sit_down", 0.0, 30.0),
            Clip::new("sitting", 30.0, 30.0),
            Clip::new("stand_up", 30.0, 60.0),
        ])
        .unwrap();
        fs::write(root.join(&model.clips), clips.to_toml()).unwrap();
        let bindings = root.join(cs_profile::engine::entities::BINDINGS_FILE);
        fs::create_dir_all(bindings.parent().unwrap()).unwrap();
        let rows: String = ["idle", "sit_down", "sitting", "stand_up"]
            .map(|action| {
                format!("[[binding]]\nkind = ['player']\naction = '{action}'\nclips = ['{action}']\n")
            })
            .concat();
        fs::write(bindings, rows).unwrap();
    })
}

#[test]
fn t_inp_11_sitting_camera_uses_the_current_unscaled_root_until_stand() {
    let mut session = sitting_session();
    let height = 1.75 * BASE_SCALE.y;
    session.wait_for_height(height);
    session.wait_for_clip("sit_down");
    let baseline =
        |session: &ModelWorld| session.front.world_controls().unwrap().mover.position.y + 0.8 * height;
    let target = |session: &ModelWorld| session.world.camera().target.y;
    assert_close(target(&session), baseline(&session));

    key(&mut session.front, KeyCode::KeyC, true);
    session.clock.run(&mut session.front);
    session.tick();
    let own = store(&session.front).own_entity().unwrap();
    assert!(own.sitting() && own.posture_transition());
    let first_root = target(&session) - baseline(&session) + 0.5 * height;
    assert!(
        (0.86..=0.901).contains(&first_root),
        "first sit-down root {first_root}"
    );

    key(&mut session.front, KeyCode::KeyC, false);
    for _ in 0..8 {
        session.clock.run(&mut session.front);
        session.tick();
    }
    assert!(store(&session.front).own_entity().unwrap().posture_transition());
    let lower_root = target(&session) - baseline(&session) + 0.5 * height;
    assert!(
        (0.65..=0.701).contains(&lower_root),
        "later sit-down root {lower_root}"
    );
    for _ in 0..18 {
        session.clock.run(&mut session.front);
        session.tick();
    }
    assert!(!store(&session.front).own_entity().unwrap().posture_transition());
    assert_close(target(&session), baseline(&session) + 0.4 - 0.5 * height);

    key(&mut session.front, KeyCode::KeyC, true);
    session.clock.run(&mut session.front);
    session.tick();
    let own = store(&session.front).own_entity().unwrap();
    assert!(!own.sitting() && own.posture_transition());
    assert_close(target(&session), baseline(&session));
}

/// T-ENG-01, ENG-011: with the sub-steps recorded as they run, every world tick runs F6.1 to F6.6 once each, in
/// ENG-011's order. ENG-111, ENG-121: the next F10 publishes each sub-step's CPU time in the frame statistics.
#[test]
fn t_eng_01_world_tick_runs_f6_1_to_f6_6_in_order_and_the_statistics_time_each() {
    use cs_engine::frame::WorldStep;

    let mut session = ModelWorld::new(WorldScript::new(OWN));
    assert_eq!(session.front.stats_snapshot().frame.world_ms, [None; 6]);
    for _ in 0..3 {
        session.clock.run(&mut session.front);
        session.tick();
        let ran: Vec<_> = session
            .world
            .world_steps()
            .iter()
            .map(|&(step, _)| step)
            .collect();
        assert_eq!(ran, WorldStep::ALL);
    }
    session.clock.run(&mut session.front);
    let world = session.front.stats_snapshot().frame.world_ms;
    assert!(
        world.iter().all(|time| time.is_some_and(|ms| ms >= 0.0)),
        "{world:?}"
    );
    let line = cs_client::stats::file::line(1, session.front.stats_snapshot());
    let cells: Vec<&str> = line.split(',').collect();
    for step in WorldStep::ALL {
        let column = format!("frame_cpu_f6_{}_ms", step.name());
        let index = cs_client::stats::file::COLUMNS
            .iter()
            .position(|name| *name == column)
            .unwrap_or_else(|| panic!("no {column} column"));
        assert!(!cells[index].is_empty(), "{column} is empty in {line}");
    }
}

/// ENG-011 step 2: the camera runs before the entities, so a sitting player's anchor uses the pose drawn in the
/// previous frame. The first sitting frame's camera still has the standing root (0.9), not the sit-down clip's
/// first step.
#[test]
fn eng_011_sitting_camera_uses_the_pose_drawn_in_the_previous_frame() {
    let mut session = sitting_session();
    let height = 1.75 * BASE_SCALE.y;
    session.wait_for_height(height);
    session.wait_for_clip("sit_down");
    let root = |session: &ModelWorld| {
        let baseline = session.front.world_controls().unwrap().mover.position.y + 0.8 * height;
        session.world.camera().target.y - baseline + 0.5 * height
    };
    key(&mut session.front, KeyCode::KeyC, true);
    session.clock.run(&mut session.front);
    session.tick();
    let own = store(&session.front).own_entity().unwrap();
    assert!(own.sitting() && own.posture_transition());
    let first = root(&session);
    assert!((first - 0.9).abs() < 1e-4, "first sitting frame's root {first}");
    key(&mut session.front, KeyCode::KeyC, false);
    session.clock.run(&mut session.front);
    session.tick();
    let second = root(&session);
    assert!(
        second < 0.9 - 1e-3,
        "the second frame uses the first frame's sit-down pose: {second}"
    );
}

fn read_descriptor(root: &Path, id: &str) -> descriptor::Character {
    descriptor::parse(&fs::read(root.join(id)).unwrap()).unwrap()
}

fn change_form(form: u32) -> ServerMessage {
    ServerMessage::EntityLooks {
        id: OWN,
        appearance: vec![],
        equipment: vec![],
        form,
        wear: None,
    }
}

/// ENG-077: zone entry hands the loading screen every texture it requested (terrain tiles, the water's texture
/// and caustics sequence among them), each once and with its manifest size, so `ZoneReady` can wait for them.
#[test]
fn eng_077_zone_entry_hands_the_loading_screen_the_textures_it_requested() {
    let mut session = ModelWorld::new(WorldScript::new(OWN));
    let textures = session.world.take_zone_textures();
    let ids: std::collections::BTreeSet<_> = textures
        .iter()
        .map(|(texture, _)| texture.id().as_str())
        .collect();
    assert_eq!(ids.len(), textures.len(), "each texture is handed over once");
    for id in [
        "textures/rgba8_mips.ktx2",
        "textures/rgba8_nomips.ktx2",
        "textures/anim_loop.cstexseq",
    ] {
        assert!(ids.contains(id), "{id} is missing from {ids:?}");
    }
    for (texture, size) in &textures {
        let manifest = session.assets.resolver.get(texture.id()).unwrap().entry().size;
        assert!(manifest > 0);
        assert_eq!(*size, manifest, "{}", texture.id());
    }
    assert!(session.world.take_zone_textures().is_empty());
}

/// ENG-077: zone entry also hands the loading screen every mesh it requested (the objects' shapes among them),
/// each once and with its manifest size.
#[test]
fn eng_077_zone_entry_hands_the_loading_screen_the_meshes_it_requested() {
    let mut session = ModelWorld::new(WorldScript::new(OWN));
    let meshes = session.world.take_zone_meshes();
    let ids: std::collections::BTreeSet<_> = meshes.iter().map(|(mesh, _)| mesh.id().as_str()).collect();
    assert_eq!(ids.len(), meshes.len(), "each mesh is handed over once");
    assert!(ids.contains(ZONE_MESH), "{ZONE_MESH} is missing from {ids:?}");
    for (mesh, size) in &meshes {
        let manifest = session.assets.resolver.get(mesh.id()).unwrap().entry().size;
        assert!(manifest > 0);
        assert_eq!(*size, manifest, "{}", mesh.id());
    }
    assert!(session.world.take_zone_meshes().is_empty());
}

/// The object shape of the test zone.
const ZONE_MESH: &str = "meshes/shape_banner.glb";

/// A session at the loading screen's phase `zone`, where the scene enters the zone (ENG-077). The scene's
/// textures and meshes read from the content, except that the asset `held` waits until the returned senders are
/// dropped and the asset `fails` cannot be read.
fn loading_zone_session(
    held: &'static str,
    fails: &'static str,
) -> (
    FrontRuntime,
    FrameLoop,
    Assets,
    cs_render::RenderOptions,
    Vec<std::sync::mpsc::Sender<()>>,
) {
    let folder = tempfile::tempdir().unwrap();
    cs_testdata::front::settings::capture_content(folder.path()).unwrap();
    let resolver = Arc::new(
        cs_pack::load_folder(
            folder.path(),
            None,
            &cs_pack_core::Limits::default(),
            &supported_formats(),
        )
        .unwrap(),
    );
    let profile = RuntimeProfile::load(&resolver, &[]).unwrap();
    let content = FrontContent::load(profile.profile.clone(), &ReleaseProfile(&resolver)).unwrap();
    let config = Registry::<Player>::new(config_keys())
        .unwrap()
        .load_with_env(Default::default(), &Default::default(), &[])
        .unwrap();
    let settings = RenderSettings::from_config(&config).unwrap();
    let options = settings.render_options(profile.render);
    let gpu = GpuDevice::headless().unwrap();
    let mut assets = Assets::new(gpu.clone(), resolver, profile, &settings).unwrap();
    let mut open = Vec::new();
    let mut gated = |kind: cs_pack_core::AssetKind| {
        let (sender, gate) = std::sync::mpsc::channel::<()>();
        open.push(sender);
        let gate = std::sync::Mutex::new(gate);
        let source = Arc::clone(&assets.resolver);
        move |id: &cs_pack_core::AssetId| {
            if id.as_str() == fails {
                return Err(format!("{id} is unreadable"));
            }
            if id.as_str() == held {
                // Returns once the sender is dropped.
                let _ = gate.lock().unwrap().recv();
            }
            cs_engine::assets::read_kind(&source, id, kind).map_err(|error| error.to_string())
        }
    };
    let (textures, meshes) = (
        gated(cs_pack_core::AssetKind::Texture),
        gated(cs_pack_core::AssetKind::Mesh),
    );
    assets.textures = cs_render::TextureCache::new(gpu.clone(), assets.textures.config(), textures).unwrap();
    assets.meshes = cs_render::MeshCache::with_colour_pipeline(
        gpu,
        assets.meshes.config(),
        assets.profile.render.color_pipeline,
        meshes,
    )
    .unwrap();
    let characters = CHARACTERS
        .replace("nation = 1", "nation = 7")
        .replace("race = 1", "race = 31")
        .replace("class = 1", "class = 44")
        .replace("zone = 14", "zone = 1");
    let port = StubConfig::parse(fixture::stub(&characters, "").as_bytes())
        .unwrap()
        .into_port(3, "|")
        .unwrap()
        .with_world_script(WorldScript::new(OWN));
    let source = fixture::source(false, false).unwrap();
    let (mut front, mut clock, _) = prepare_movement_session(port, &source, "0.05", |front| *front = content);
    select_stub_character(&mut front, &mut clock);
    run_until(&mut front, &mut clock, |front| {
        front.loading_phase() == Some(cs_engine::loading::LoadingPhase::Zone)
    });
    (front, clock, assets, options, open)
}

/// ENG-070 and ENG-077: behind the loading screen, zone entry returns without waiting for its textures, so the
/// screen keeps animating, and the screen holds `ZoneReady` until each is ready or failed. ENG-056 and ENG-075:
/// a texture that cannot load does not fail the entry; it draws its stand-in (REN-024's pass-through).
#[test]
fn eng_077_zone_entry_streams_its_textures_behind_the_loading_screen() {
    use cs_engine::loading::LoadingPhase;
    use cs_render::{LoadState, TextureAsset, material::MaterialTexture};

    const HELD: &str = "textures/rgba8_nomips.ktx2";
    const FAILS: &str = "textures/rgba8_mips.ktx2";
    let (mut front, mut clock, mut assets, options, open) = loading_zone_session(HELD, FAILS);
    let started = Instant::now();
    let mut world = assets
        .with_streamed_loads(|assets| {
            PlaceholderWorld::load_zone(
                front.world_player().unwrap(),
                assets,
                options,
                SIZE,
                Default::default(),
            )
        })
        .unwrap()
        .unwrap();
    assert!(started.elapsed() < Duration::from_secs(10));
    let textures = world.take_zone_textures();
    let texture = |id: &str| {
        textures
            .iter()
            .find(|(texture, _)| texture.id().as_str() == id)
            .unwrap_or_else(|| panic!("{id} was not requested"))
            .0
            .clone()
    };
    let (held, fails) = (texture(HELD), texture(FAILS));
    assert_eq!(held.state(), LoadState::Loading);
    front.wait_for_zone_assets(textures);
    for _ in 0..40 {
        assets.upload_textures().unwrap();
        clock.run(&mut front);
    }
    assert_eq!(held.state(), LoadState::Loading);
    assert!(front.zone_assets_pending());
    assert_eq!(front.screen(), Screen::Loading);
    assert_ne!(front.loading_phase(), Some(LoadingPhase::WorldData));

    drop(open);
    let deadline = Instant::now() + Duration::from_secs(10);
    while [&held, &fails]
        .iter()
        .any(|texture| texture.state() == LoadState::Loading)
    {
        assert!(Instant::now() < deadline, "the zone textures never settled");
        assets.upload_textures().unwrap();
        assets.textures.wait_for_worker(Duration::from_millis(100)).ok();
    }
    run_until(&mut front, &mut clock, |front| front.screen() == Screen::World);
    assert!(!front.zone_assets_pending());
    assert!(held.is_ready());
    assert_eq!(fails.state(), LoadState::Failed);
    let TextureAsset::Static(failed) = &fails else {
        panic!("{FAILS} is a still texture");
    };
    assert!(MaterialTexture::from_handle(failed).is_none());
    world.tick(&mut front, &mut assets, SIZE).unwrap();
}

/// Enters the session's zone behind the loading screen as the scene does, with its loads streamed, and checks
/// that this returned without waiting for the asset the session holds (it would wait 30 s otherwise).
fn enter_streamed(
    front: &FrontRuntime,
    assets: &mut Assets,
    options: cs_render::RenderOptions,
) -> PlaceholderWorld {
    let started = Instant::now();
    let world = assets
        .with_streamed_loads(|assets| {
            PlaceholderWorld::load_zone(
                front.world_player().unwrap(),
                assets,
                options,
                SIZE,
                Default::default(),
            )
        })
        .unwrap()
        .unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "zone entry took {:?}",
        started.elapsed()
    );
    world
}

/// Hands the loading screen what zone entry requested and runs 40 frames, uploading as the scene does; returns
/// the zone's object mesh.
fn wait_for_zone(
    world: &mut PlaceholderWorld,
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    assets: &mut Assets,
) -> cs_render::MeshHandle {
    let meshes = world.take_zone_meshes();
    let mesh = meshes
        .iter()
        .find(|(mesh, _)| mesh.id().as_str() == ZONE_MESH)
        .map(|(mesh, _)| mesh.clone());
    assert!(mesh.is_some(), "{ZONE_MESH} was not requested");
    front.wait_for_zone_assets(world.take_zone_textures());
    front.wait_for_zone_assets(meshes);
    for _ in 0..40 {
        assets.upload_pending().unwrap();
        clock.run(front);
    }
    mesh.unwrap()
}

/// Uploads until `mesh` is no longer loading, as the scene's per-frame uploads do.
fn settle_mesh(assets: &mut Assets, mesh: &cs_render::MeshHandle) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while mesh.state() == cs_render::MeshLoadState::Loading {
        assert!(Instant::now() < deadline, "{} never settled", mesh.id());
        assets.upload_pending().unwrap();
        assets.meshes.wait_for_worker(Duration::from_millis(100)).ok();
    }
}

/// ENG-070 and ENG-077 for meshes: behind the loading screen, zone entry returns without waiting for its
/// meshes, so the screen keeps animating, and the screen holds `ZoneReady` until each is resident.
#[test]
fn eng_077_zone_entry_streams_its_meshes_behind_the_loading_screen() {
    use cs_engine::loading::LoadingPhase;
    use cs_render::MeshLoadState;

    let (mut front, mut clock, mut assets, options, open) = loading_zone_session(ZONE_MESH, "");
    let mut world = enter_streamed(&front, &mut assets, options);
    let mesh = wait_for_zone(&mut world, &mut front, &mut clock, &mut assets);
    assert_eq!(mesh.state(), MeshLoadState::Loading);
    assert!(front.zone_assets_pending());
    assert_eq!(front.screen(), Screen::Loading);
    assert_ne!(front.loading_phase(), Some(LoadingPhase::WorldData));

    drop(open);
    settle_mesh(&mut assets, &mesh);
    run_until(&mut front, &mut clock, |front| front.screen() == Screen::World);
    assert!(!front.zone_assets_pending());
    assert!(mesh.asset().is_some());
    world.tick(&mut front, &mut assets, SIZE).unwrap();
}

/// ENG-056 and ENG-075 for meshes: a zone mesh that cannot load does not fail the entry and does not hold the
/// loading screen once failed; it draws nothing.
#[test]
fn eng_077_a_zone_mesh_that_fails_does_not_fail_the_entry() {
    use cs_render::MeshLoadState;

    let (mut front, mut clock, mut assets, options, _open) = loading_zone_session("", ZONE_MESH);
    let mut world = enter_streamed(&front, &mut assets, options);
    let mesh = wait_for_zone(&mut world, &mut front, &mut clock, &mut assets);
    settle_mesh(&mut assets, &mesh);
    assert_eq!(mesh.state(), MeshLoadState::Failed);
    run_until(&mut front, &mut clock, |front| front.screen() == Screen::World);
    assert!(!front.zone_assets_pending());
    assert!(mesh.asset().is_none());
    world.tick(&mut front, &mut assets, SIZE).unwrap();
}

#[test]
fn chr_004_bind_pose_bounds_reach_the_player_body_and_camera() {
    let mut session = ModelWorld::new(WorldScript::new(OWN));
    session.tick();
    session.assert_camera(1.8, 1.0);
    let height = 1.75 * BASE_SCALE.y;
    session.wait_for_height(height);
    session.assert_camera(height, session.base_box.length() * 0.5 * BASE_SCALE.y);
}

#[test]
fn inp_102_form_model_growth_and_looks_overrides_reach_the_camera() {
    let mut script = WorldScript::new(OWN);
    for form in [1, 2, 3, 0] {
        script = script.on_send(FORM_TRIGGER, [(0, change_form(form))]);
    }
    let mut session = ModelWorld::new(script);
    let base_height = 1.75 * BASE_SCALE.y;
    let base_radius = session.base_box.length() * 0.5 * BASE_SCALE.y;
    session.wait_for_height(base_height);
    session.receive_form(Some(1));
    let entity = store(&session.front).own_entity().unwrap();
    assert_close(entity.form_scale(session.front.front_time().now), 0.75);
    let form_height = 2.3 * 1.25;
    let form_box = session.base_box.with_y(2.3);
    let form_radius = form_box.length() * 0.5 * 1.25;
    session.wait_for_height(form_height * 0.75);
    session.assert_camera(form_height * 0.75, form_radius * 0.75);
    for _ in 0..16 {
        session.clock.run(&mut session.front);
    }
    session.tick();
    session.assert_camera(form_height * 1.5, form_radius * 1.5);

    session.receive_form(Some(2));
    let override_scale = 1.1 * 2.0;
    let override_height = 1.4 * override_scale;
    session.wait_for_height(override_height);
    session.assert_camera(override_height, 0.3 * override_scale);

    session.receive_form(Some(3));
    session.wait_for_height(base_height * 0.5);
    session.assert_camera(base_height * 0.5, base_radius * 0.5);

    session.receive_form(None);
    session.wait_for_height(base_height);
    session.assert_camera(base_height, base_radius);
}
