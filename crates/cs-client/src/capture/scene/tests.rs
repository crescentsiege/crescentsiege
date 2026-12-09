//! ENG-076, T-ENG-11: leaving the world releases the world scene, its zone and the entity store. T-ENG-01,
//! ENG-012: what a message creates mid-frame first updates at its step.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
};

use cs_engine::{
    clock::{FrameClock, FrameTime},
    frame::{FrameHost, FrameLoop, FrameStep, WorldStep},
};
use cs_profile::{
    Profile,
    engine::{engine_tables, profile_schema},
};
use cs_render::resources::CacheCounts;
use cs_testdata::front::login as fixture;
use cs_world::movement::Vec3;

use super::*;
use crate::{
    front::{
        FrontOptions, ScreenAction, StartupChecks,
        messages::{ClientMessage as FrontRequest, Credential, SessionRole},
        roles::FrontContent,
        session::{SessionError, SessionEvent, SessionPort},
        stub::{StubConfig, StubPort},
    },
    session::{
        messages::{
            ClientMessage as WorldRequest, EntityKind, MoveMode, ServerMessage, SocialTag, SpawnPlayer,
        },
        stub::WorldScript,
    },
};

const OWN: u32 = 10;
const OTHER: u32 = 11;
/// The character enters zone row 1, the synthetic package's first zone.
const CHARACTERS: &str = r#"
[[characters]]
slot = 0
id = 42
name = "Test Player"
nation = 1
race = 1
class = 1
level = 7
zone = 1
"#;

/// The stub session, with a switch that closes the world connection unasked at the next poll (GST-170), and world
/// messages a test queues, delivered first at the next poll. It records the front-end requests the session sends;
/// while `hold_returns` is set it keeps `ReturnToCharacterSelect` from the stub, so the stub's scripted
/// `CharacterList` answers only once the test lets it through.
struct Port {
    stub: StubPort,
    lose_world: Rc<Cell<bool>>,
    inject: Rc<RefCell<VecDeque<ServerMessage>>>,
    sent: Rc<RefCell<Vec<FrontRequest>>>,
    hold_returns: Rc<Cell<bool>>,
    held: Vec<FrontRequest>,
}

impl SessionPort for Port {
    fn advance(&mut self, now: f64) {
        SessionPort::advance(&mut self.stub, now);
    }

    fn notices(&self) -> &[(String, String)] {
        SessionPort::notices(&self.stub)
    }

    fn connect(&mut self, role: SessionRole, host: &str, port: u16) -> std::result::Result<(), SessionError> {
        SessionPort::connect(&mut self.stub, role, host, port)
    }

    fn send(&mut self, role: SessionRole, message: FrontRequest) -> std::result::Result<(), SessionError> {
        self.sent.borrow_mut().push(message.clone());
        if self.hold_returns.get() && matches!(message, FrontRequest::ReturnToCharacterSelect) {
            self.held.push(message);
            return Ok(());
        }
        SessionPort::send(&mut self.stub, role, message)
    }

    fn send_world(&mut self, message: WorldRequest) -> std::result::Result<(), SessionError> {
        SessionPort::send_world(&mut self.stub, message)
    }

    fn close(&mut self, role: SessionRole) {
        SessionPort::close(&mut self.stub, role);
    }

    fn poll(&mut self) -> Option<SessionEvent> {
        if self.lose_world.take() {
            SessionPort::close(&mut self.stub, SessionRole::World);
            return Some(SessionEvent::Closed(SessionRole::World));
        }
        if let Some(message) = self.inject.borrow_mut().pop_front() {
            return Some(SessionEvent::WorldMessage(message));
        }
        if !self.hold_returns.get() {
            for message in std::mem::take(&mut self.held) {
                SessionPort::send(&mut self.stub, SessionRole::World, message).unwrap();
            }
        }
        SessionPort::poll(&mut self.stub)
    }
}

fn other_player() -> ServerMessage {
    player(OTHER, [1.0, 0.0, 2.0])
}

fn player(id: u32, position: [f32; 3]) -> ServerMessage {
    ServerMessage::EntitySpawn {
        id,
        kind: EntityKind::Player,
        template: 0,
        name: format!("Player {id}"),
        position,
        heading: 0.0,
        nation: 1,
        level: 9,
        hp_pct: 100,
        state: 0,
        appearance: Vec::new(),
        equipment: Vec::new(),
        zone_object: None,
        form: None,
        player: Some(SpawnPlayer { race: 1, class: 1 }),
        wear: None,
        social: Some(SocialTag {
            clan: None,
            mark: 0,
            room: None,
        }),
        standing: None,
        companion: None,
        reach_radius: None,
        arrival: None,
    }
}

struct Session {
    _folder: tempfile::TempDir,
    /// The release store the scene reads its content from, when built from the folder ([`Self::in_world_released`]).
    store: Option<tempfile::TempDir>,
    front: FrontRuntime,
    clock: FrameLoop,
    scene: Scene,
    lose_world: Rc<Cell<bool>>,
    inject: Rc<RefCell<VecDeque<ServerMessage>>>,
    sent: Rc<RefCell<Vec<FrontRequest>>>,
    hold_returns: Rc<Cell<bool>>,
    /// The client's worker pool and asset manager, when attached as `App` attaches them.
    tasks: Option<crate::tasks::ClientTasks>,
}

impl Session {
    /// A stub session in the world with another player in view, and the host's scene drawing the zone.
    fn in_world() -> Self {
        Self::in_world_with(|_| {})
    }

    /// [`Self::in_world`] with `fixture` applied to the synthetic package first.
    fn in_world_with(fixture: impl FnOnce(&std::path::Path)) -> Self {
        Self::in_world_from(fixture, |_| {})
    }

    /// [`Self::in_world_with`], with `profile` applied to the front's profile source too.
    fn in_world_from(
        fixture: impl FnOnce(&std::path::Path),
        profile: impl FnOnce(&mut cs_profile::MemorySource),
    ) -> Self {
        Self::start(fixture, profile, None, false)
    }

    /// [`Self::in_world`], with the scene's content a release built from the synthetic package, whose blobs it reads
    /// from the store as it needs them.
    fn in_world_released() -> Self {
        Self::start(|_| {}, |_| {}, None, true)
    }

    /// [`Self::in_world_released`], stopped at character selection before the character enters the world, with the
    /// client's worker pool and asset manager attached as in [`Self::in_world_managed`], so that the loading screen
    /// preloads the world set's effects (ENG-067) and only ENG-076's release at leaving frees what it held.
    fn at_select_released() -> Self {
        let tasks = crate::tasks::ClientTasks::start(
            &cs_engine::tasks::PoolConfig::new(2, 65_536, 512).unwrap(),
            cs_engine::assets::manager::AssetConfig::default().with_keep(Duration::from_secs(3_600)),
        )
        .unwrap();
        Self::start_at_select(|_| {}, |_| {}, Some(tasks), true)
    }

    /// [`Self::in_world_with`], with the client's worker pool and asset manager attached to the front and the scene,
    /// as `App` attaches them; unreferenced entries are kept an hour (ENG-062).
    fn in_world_managed(fixture: impl FnOnce(&std::path::Path)) -> Self {
        let tasks = crate::tasks::ClientTasks::start(
            &cs_engine::tasks::PoolConfig::new(2, 65_536, 512).unwrap(),
            cs_engine::assets::manager::AssetConfig::default().with_keep(Duration::from_secs(3_600)),
        )
        .unwrap();
        Self::start(fixture, |_| {}, Some(tasks), false)
    }

    fn start(
        fixture: impl FnOnce(&std::path::Path),
        profile: impl FnOnce(&mut cs_profile::MemorySource),
        tasks: Option<crate::tasks::ClientTasks>,
        released: bool,
    ) -> Self {
        let mut session = Self::start_at_select(fixture, profile, tasks, released);
        session.front.queue_action(ScreenAction::SelectStart);
        session.until("the other player in the world", |front, scene| {
            front.screen() == Screen::World
                && scene.zones.entered().is_some()
                && front
                    .world_entities()
                    .is_some_and(|store| store.get(OTHER).is_some())
        });
        session
    }

    fn start_at_select(
        fixture: impl FnOnce(&std::path::Path),
        profile: impl FnOnce(&mut cs_profile::MemorySource),
        tasks: Option<crate::tasks::ClientTasks>,
        released: bool,
    ) -> Self {
        let folder = tempfile::tempdir().unwrap();
        cs_testdata::generate_with_looks(folder.path()).unwrap();
        fixture(folder.path());
        let store = released.then(|| tempfile::tempdir().unwrap());
        let content = match &store {
            Some(store) => Content::open(&build_release(folder.path(), store.path())).unwrap(),
            None => Content::open(folder.path()).unwrap(),
        };
        let gpu = GpuDevice::headless().unwrap();
        let scene = Scene::new(
            content,
            &gpu,
            RenderOptions::default(),
            PixelSize::new(128, 96),
            |_| None,
        )
        .unwrap();

        let script = WorldScript::new(OWN).at(0, other_player());
        let stub = StubConfig::parse(fixture::stub(CHARACTERS, "").as_bytes())
            .unwrap()
            .into_port(3, "|")
            .unwrap()
            .with_world_script(script);
        let lose_world = Rc::new(Cell::new(false));
        let inject = Rc::default();
        let sent = Rc::default();
        let hold_returns = Rc::default();
        let port = Port {
            stub,
            lose_world: Rc::clone(&lose_world),
            inject: Rc::clone(&inject),
            sent: Rc::clone(&sent),
            hold_returns: Rc::clone(&hold_returns),
            held: Vec::new(),
        };
        let mut source = fixture::source(false, false).unwrap();
        // HUD-118: with an exit_menu window, the exit action opens the menu instead of logging out.
        source.insert("profile/ui/windows.toml", "[exit_menu]\n");
        profile(&mut source);
        let schema = profile_schema().unwrap();
        let tables = engine_tables().unwrap();
        let (profile, _) = cs_engine::assets::load_item_profile(&source, &schema, &tables).unwrap();
        let content = FrontContent::load(profile.profile().clone(), &source).unwrap();
        let options = FrontOptions {
            loading_wait: Duration::ZERO,
            startup: StartupChecks {
                developer: true,
                ..FrontOptions::default().startup
            },
            ..FrontOptions::default()
        };
        let mut front = FrontRuntime::new(
            options,
            Profile::defaults(&schema, &tables),
            Ok(content),
            Box::new(port),
        )
        .unwrap();
        let mut scene = scene;
        if let Some(tasks) = &tasks {
            front.install_assets(tasks.assets());
            scene.attach_tasks(tasks.sender());
            scene.attach_assets(tasks.assets());
        }
        // A windowed loop, so that F2 and F9 run; it never waits (no pacing).
        let clock = FrameLoop::new(
            FrameClock::new(Duration::from_millis(100), Some("0.05".parse().unwrap())),
            false,
        );
        let mut session = Self {
            _folder: folder,
            store,
            front,
            clock,
            scene,
            lose_world,
            inject,
            sent,
            hold_returns,
            tasks,
        };
        session.until("login", |front, _| front.screen() == Screen::Login);
        session.front.queue_action(ScreenAction::LoginSubmit {
            account: Credential(fixture::ACCOUNT.into()),
            password: Credential(fixture::PASSWORD.into()),
        });
        session.until("world list", |front, _| !front.worlds().is_empty());
        session
            .front
            .queue_action(ScreenAction::WorldListConnect { world: 1 });
        session.until("select", |front, _| front.screen() == Screen::CharacterSelect);
        session
    }

    /// One host frame: the front runtime, then the scene (`App::tick_scene`).
    fn frame(&mut self) {
        self.clock.run(&mut self.front);
        if let Some(tasks) = &self.tasks {
            tasks.drain();
        }
        self.scene.tick(&mut self.front).unwrap();
    }

    /// One host frame step by step, in `App`'s order: each front step, with the world tick within F6 (ENG-011) and
    /// the world's draw at F9; `after` sees the session after each step.
    fn stepped_frame(&mut self, after: impl FnMut(FrameStep, &mut FrontRuntime, &mut Scene)) {
        struct Stepped<'a, F> {
            front: &'a mut FrontRuntime,
            scene: &'a mut Scene,
            after: F,
        }

        impl<F: FnMut(FrameStep, &mut FrontRuntime, &mut Scene)> FrameHost for Stepped<'_, F> {
            fn step(&mut self, step: FrameStep, time: FrameTime) {
                self.front.step(step, time);
                match step {
                    FrameStep::Screen => self.scene.tick(self.front).unwrap(),
                    FrameStep::Render => {
                        let scene = &mut *self.scene;
                        if let (Some(world), Some(assets)) = (scene.zones.entered_mut(), &scene.assets) {
                            world
                                .prepare(scene.size, assets, scene.video, &scene.omit, &[], (false, None))
                                .unwrap();
                        }
                    }
                    _ => {}
                }
                (self.after)(step, self.front, self.scene);
            }
        }

        let Self {
            front, clock, scene, ..
        } = self;
        clock.run(&mut Stepped { front, scene, after });
    }

    /// Records, after each of the world tick's sub-steps, what `read` gives for it (T-ENG-01).
    fn record_world_steps<T: 'static>(
        &mut self,
        mut read: impl FnMut(&mut PlaceholderWorld, &FrontRuntime) -> T + 'static,
    ) -> Rc<RefCell<Vec<(String, T)>>> {
        let marks = Rc::new(RefCell::new(Vec::new()));
        let recorded = Rc::clone(&marks);
        self.scene.zones.entered_mut().unwrap().step_probe =
            Some(crate::front::screens::world::StepProbe(Box::new(
                move |step: WorldStep, world: &mut PlaceholderWorld, front: &FrontRuntime| {
                    let value = read(world, front);
                    recorded.borrow_mut().push((step.label().to_owned(), value));
                },
            )));
        marks
    }

    /// Runs `frames` stepped frames and records, after each world sub-step (F6.1 to F6.6) and after each frame step,
    /// what `read` gives for the step's label (T-ENG-01). `read` may also act at a step.
    fn record_frames<T: 'static>(
        &mut self,
        frames: usize,
        read: impl FnMut(&str, &mut PlaceholderWorld, &FrontRuntime) -> T + 'static,
    ) -> Vec<(String, T)> {
        let read = Rc::new(RefCell::new(read));
        let marks = Rc::new(RefCell::new(Vec::new()));
        let (probe_read, recorded) = (Rc::clone(&read), Rc::clone(&marks));
        self.scene.zones.entered_mut().unwrap().step_probe =
            Some(crate::front::screens::world::StepProbe(Box::new(
                move |step: WorldStep, world: &mut PlaceholderWorld, front: &FrontRuntime| {
                    let value = (probe_read.borrow_mut())(step.label(), world, front);
                    recorded.borrow_mut().push((step.label().to_owned(), value));
                },
            )));
        for _ in 0..frames {
            self.stepped_frame(|step, front, scene| {
                let value = (read.borrow_mut())(label(step), scene.zones.entered_mut().unwrap(), front);
                marks.borrow_mut().push((label(step).to_owned(), value));
            });
        }
        self.scene.zones.entered_mut().unwrap().step_probe = None;
        marks.take()
    }

    /// Starts point effect row `id` at `position` once its bundle is loaded and its meshes are resident (ENG-067),
    /// and returns the bundle's asset ID with the effect's serial.
    fn started_point_effect(&mut self, id: u32, position: Vec3) -> (String, u64) {
        for _ in 0..400 {
            self.frame();
            let scene = &mut self.scene;
            let (Some(world), Some(assets)) = (scene.zones.entered_mut(), &mut scene.assets) else {
                continue;
            };
            let effects = world.world_effects();
            let Some(asset) = effects.load_point_effect(assets, id).unwrap() else {
                continue;
            };
            let serial = effects.place_point_effect(&asset, position).unwrap();
            if point_state(world, serial).is_some() {
                return (asset, serial);
            }
            world.world_effects().stop_point_effect(serial);
        }
        panic!("point effect {id} did not load");
    }

    fn until(&mut self, what: &str, ready: impl Fn(&FrontRuntime, &Scene) -> bool) {
        for _ in 0..400 {
            if ready(&self.front, &self.scene) {
                return;
            }
            self.frame();
        }
        panic!("{what} not reached: {:?}", self.front.state());
    }

    /// Live entries of cs-render's texture and mesh caches, and live GPU textures.
    fn cached(&self) -> (usize, usize, usize) {
        let total = |counts: CacheCounts| counts.loading + counts.ready + counts.failed;
        let assets = self.scene.assets.as_ref().unwrap();
        (
            total(assets.textures.counts()),
            total(assets.mesh_counts()),
            assets.textures.live_gpu_textures(),
        )
    }
}

// ENG-076: returning to character select clears the entity store and drops the world scene with its zone,
// entities and effects; cs-render's caches then hold no texture or mesh the world used.
#[test]
fn eng_076_returning_to_character_select_releases_the_world() {
    let mut session = Session::in_world();
    for _ in 0..5 {
        session.frame();
    }
    let (textures, meshes, gpu) = session.cached();
    assert!(
        textures > 0 && meshes > 0,
        "the zone is resident: {textures} textures, {meshes} meshes"
    );

    assert!(session.front.dispatch(ScreenAction::ExitMenuOpen));
    assert!(
        session
            .front
            .dispatch(ScreenAction::ExitMenuReturnToCharacterSelect)
    );
    session.until("select", |front, _| front.screen() == Screen::CharacterSelect);
    session.frame();

    assert!(
        session.front.world_entities().is_none(),
        "the entity store is cleared"
    );
    assert!(
        session.scene.zones.entered().is_none(),
        "the world scene is dropped"
    );
    assert!(session.scene.world.is_none());
    assert_eq!(
        session.cached(),
        (0, 0, 0),
        "every texture and mesh the world held is released ({gpu} GPU textures before)"
    );
}

// ENG-076, GST-170: a world connection lost in play clears the entity store at once; the world scene stays
// behind the `connection.lost` box, whose behaviour quits the client.
#[test]
fn eng_076_a_lost_world_connection_clears_the_entity_store() {
    let mut session = Session::in_world();
    session.frame();
    session.lose_world.set(true);
    session.frame();
    assert!(
        session.front.world_entities().is_none(),
        "the entity store is cleared"
    );
    assert!(
        session
            .front
            .state()
            .boxes
            .iter()
            .any(|posted| posted.role == "connection.lost")
    );
}

/// A texture of the synthetic package that the world does not use.
const PROBE: &str = "textures/probe.ktx2";

fn with_probe(root: &std::path::Path) {
    std::fs::copy(root.join("textures/rgba8_nomips.ktx2"), root.join(PROBE)).unwrap();
}

fn texture_id(asset: &str) -> cs_pack_core::AssetId {
    asset.parse().unwrap()
}

impl Session {
    fn manager(&self) -> AssetManager {
        self.tasks.as_ref().unwrap().assets()
    }

    fn texture_entries(&self, state: cs_engine::assets::manager::AssetState) -> usize {
        self.manager()
            .stats()
            .entries(cs_pack_core::AssetKind::Texture, state)
    }

    /// Loads [`PROBE`] through the world's texture cache until its entry is ready, then drops it: an unreferenced
    /// entry, kept for its keep time with its GPU texture.
    fn unreferenced_probe(&mut self) {
        let id = texture_id(PROBE);
        let texture = self
            .scene
            .assets
            .as_mut()
            .unwrap()
            .textures
            .load_asset(id.clone());
        for _ in 0..400 {
            if texture.state() == cs_render::texture::LoadState::Ready
                && self.texture_entries(cs_engine::assets::manager::AssetState::Queued) == 0
            {
                break;
            }
            self.frame();
        }
        assert_eq!(texture.state(), cs_render::texture::LoadState::Ready);
        drop(texture);
        self.frame();
        let kind = cs_pack_core::AssetKind::Texture;
        assert!(self.manager().is_unreferenced(&id, kind), "unreferenced");
        assert!(self.probe_cached(), "kept for its keep time");
    }

    /// Whether [`PROBE`] still has its manager entry or its place in the texture cache, with its GPU texture.
    fn probe_cached(&self) -> bool {
        let id = texture_id(PROBE);
        self.manager().contains(&id, cs_pack_core::AssetKind::Texture)
            || self.scene.assets.as_ref().unwrap().textures.is_cached(&id)
    }

    /// Changes the zone to zone row 2, which uses zone row 1's zone and environment, and runs frames until the scene
    /// has entered it; returns the texture entries queued or loading at that frame.
    fn change_zone(&mut self) -> usize {
        let position = self.front.world_player().unwrap().position;
        self.inject.borrow_mut().push_back(ServerMessage::ZoneChange {
            zone: 2,
            position,
            heading: 0.0,
        });
        self.until("the loading screen", |front, _| front.screen() == Screen::Loading);
        self.until("zone 2 entered", |_, scene| {
            scene.zones.entered().is_some_and(|world| world.zone() == 2)
        });
        use cs_engine::assets::manager::AssetState::{Loading, Queued};
        self.texture_entries(Queued) + self.texture_entries(Loading)
    }
}

// ENG-075 step 3: on a zone change, once the new zone set is requested, a texture no one holds is released at once,
// well within its keep time, and its GPU texture freed.
#[test]
fn eng_075_a_zone_change_releases_an_unreferenced_texture_within_its_keep_time() {
    let mut session = Session::in_world_managed(with_probe);
    session.unreferenced_probe();
    session.change_zone();
    assert!(
        !session.probe_cached(),
        "the unreferenced texture and its GPU texture are released"
    );
    assert!(session.texture_entries(cs_engine::assets::manager::AssetState::Ready) > 0);
}

// ENG-075 step 3, ZON-011: the textures both zones use are referenced by the new zone set before the old one lets go,
// so a zone change neither releases nor loads them again: at the frame the new zone is entered no texture entry is
// queued or loading, and the zone's GPU textures are the same ones.
#[test]
fn eng_075_a_texture_both_zones_use_is_kept_through_a_zone_change() {
    let mut session = Session::in_world_managed(|_| {});
    for _ in 0..5 {
        session.frame();
    }
    let ready = session.texture_entries(cs_engine::assets::manager::AssetState::Ready);
    assert!(ready > 0, "the zone's textures are entries");
    let reloading = session.change_zone();
    assert_eq!(reloading, 0, "no shared texture is loaded again");
    assert!(session.texture_entries(cs_engine::assets::manager::AssetState::Ready) > 0);
}

// ENG-076: returning to character select drops the world and zone sets; every texture no one holds, the world's and
// one unreferenced well within its keep time, is released at once and its GPU texture freed.
#[test]
fn eng_076_returning_to_character_select_releases_unreferenced_textures_at_once() {
    let mut session = Session::in_world_managed(with_probe);
    session.unreferenced_probe();
    assert!(session.front.dispatch(ScreenAction::ExitMenuOpen));
    assert!(
        session
            .front
            .dispatch(ScreenAction::ExitMenuReturnToCharacterSelect)
    );
    session.until("select", |front, _| front.screen() == Screen::CharacterSelect);
    session.frame();
    assert!(!session.probe_cached());
    use cs_engine::assets::manager::AssetState;
    let entries: usize = [
        AssetState::Queued,
        AssetState::Loading,
        AssetState::Ready,
        AssetState::Failed,
    ]
    .into_iter()
    .map(|state| session.texture_entries(state))
    .sum();
    assert_eq!(entries, 0, "no texture entry is left");
    assert_eq!(session.cached(), (0, 0, 0), "every GPU texture is freed");
}

// ENG-076, GST-170: a lost world connection clears the entity store and releases every texture no one holds at once;
// the world scene, drawn behind the quit box, keeps its own.
#[test]
fn eng_076_a_lost_connection_releases_unreferenced_textures_at_once() {
    let mut session = Session::in_world_managed(with_probe);
    session.unreferenced_probe();
    session.lose_world.set(true);
    session.frame();
    assert!(session.front.world_entities().is_none());
    assert!(!session.probe_cached());
    assert!(session.scene.zones.entered().is_some());
    assert!(session.texture_entries(cs_engine::assets::manager::AssetState::Ready) > 0);
}

/// A mesh of the synthetic package that the world does not use.
const PROBE_MESH: &str = "meshes/probe.glb";

fn with_probe_mesh(root: &std::path::Path) {
    std::fs::copy(root.join("meshes/indices_u16.glb"), root.join(PROBE_MESH)).unwrap();
}

fn mesh_id(asset: &str) -> cs_pack_core::AssetId {
    asset.parse().unwrap()
}

impl Session {
    fn mesh_entries(&self, state: cs_engine::assets::manager::AssetState) -> usize {
        self.manager()
            .stats()
            .entries(cs_pack_core::AssetKind::Mesh, state)
    }

    /// Loads [`PROBE_MESH`] through the world's mesh cache until its entry is ready, then drops it: an unreferenced
    /// entry, kept for its keep time with its GPU buffers.
    fn unreferenced_probe_mesh(&mut self) {
        let id = mesh_id(PROBE_MESH);
        let mesh = self.scene.assets.as_mut().unwrap().load_mesh(id.clone()).unwrap();
        assert_eq!(mesh.state(), cs_render::MeshLoadState::Ready);
        let kind = cs_pack_core::AssetKind::Mesh;
        for _ in 0..400 {
            if self.mesh_entries(cs_engine::assets::manager::AssetState::Queued) == 0 {
                break;
            }
            self.frame();
        }
        assert!(self.manager().contains(&id, kind), "a mesh entry");
        drop(mesh);
        self.frame();
        assert!(self.manager().is_unreferenced(&id, kind), "unreferenced");
        assert!(self.probe_mesh_cached(), "kept for its keep time");
    }

    /// Whether [`PROBE_MESH`] still has its manager entry or its place in the mesh cache, with its GPU buffers.
    fn probe_mesh_cached(&self) -> bool {
        let id = mesh_id(PROBE_MESH);
        self.manager().contains(&id, cs_pack_core::AssetKind::Mesh)
            || self.scene.assets.as_ref().unwrap().meshes.is_cached(&id)
    }
}

// ENG-075 step 3: on a zone change, once the new zone set is requested, a mesh no one holds is released at once, well
// within its keep time, and its GPU buffers freed; the new zone's meshes are entries, ready.
#[test]
fn eng_075_a_zone_change_releases_an_unreferenced_mesh_within_its_keep_time() {
    let mut session = Session::in_world_managed(with_probe_mesh);
    session.unreferenced_probe_mesh();
    session.change_zone();
    assert!(
        !session.probe_mesh_cached(),
        "the unreferenced mesh and its GPU buffers are released"
    );
    assert!(session.mesh_entries(cs_engine::assets::manager::AssetState::Ready) > 0);
}

// ENG-067, ENG-075: zone entry requests the zone set's meshes `blocking`: the zone's shape mesh is a mesh entry of that
// class, charged to the `mesh` budget.
#[test]
fn eng_067_a_zone_entry_requests_its_meshes_blocking() {
    let session = Session::in_world_managed(|_| {});
    let shape = mesh_id("meshes/shape_banner.glb");
    assert_eq!(
        session
            .manager()
            .entry_class(&shape, cs_pack_core::AssetKind::Mesh),
        Some(cs_engine::tasks::TaskClass::Blocking)
    );
    assert!(
        session
            .manager()
            .stats()
            .charge(cs_engine::assets::manager::Budget::Mesh)
            .referenced
            > 0
    );
}

/// The spec's label of a frame step (ENG-010).
fn label(step: FrameStep) -> &'static str {
    match step {
        FrameStep::Begin => "F1",
        FrameStep::Platform => "F2",
        FrameStep::Completions => "F3",
        FrameStep::Network => "F4",
        FrameStep::Ui => "F5",
        FrameStep::Screen => "F6",
        FrameStep::Audio => "F7",
        FrameStep::Send => "F8",
        FrameStep::Render => "F9",
        FrameStep::End => "F10",
    }
}

/// Effect row 2 of [`with_effect`]: a bundle of one ground part with no texture, which lives until stopped.
const EFFECT: u32 = 2;

fn with_effect(root: &std::path::Path) {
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
    std::fs::write(root.join("fx/mid-frame.cseffect"), bytes).unwrap();
    let table = root.join("tables/effects.toml");
    let mut rows = std::fs::read_to_string(&table).unwrap();
    rows.push_str(&format!(
        "\n[[row]]\nid = {EFFECT}\neffect = \"fx/mid-frame.cseffect\"\n"
    ));
    std::fs::write(table, rows).unwrap();
}

// T-ENG-01, ENG-012: an effect a message starts at F4 (a service outcome's effect, ISV-083, played on an entity in
// view) first updates at F6.5 of the same frame, by the frame's step, and nothing else advances it in that frame:
// not the sub-steps before F6.5, not the HUD at F6.6, not the draw at F9.
#[test]
fn t_eng_01_an_effect_a_message_starts_at_f4_first_updates_at_f6_5_of_the_same_frame() {
    let mut session = Session::in_world_with(with_effect);
    session.frame();
    let marks = session.record_world_steps(|world, _| world.gameplay_effect_clocks());
    let inject = Rc::clone(&session.inject);
    let recorded = Rc::clone(&marks);
    session.stepped_frame(|step, _, scene| {
        if step == FrameStep::Completions {
            inject.borrow_mut().push_back(ServerMessage::ServiceEffect {
                npc: OTHER,
                effect: EFFECT,
            });
        }
        if step == FrameStep::Network {
            assert!(inject.borrow().is_empty(), "F4 dispatched the message");
        }
        let clocks = scene.zones.entered_mut().unwrap().gameplay_effect_clocks();
        recorded.borrow_mut().push((label(step).to_owned(), clocks));
    });
    let marks = marks.borrow();
    let labels: Vec<_> = marks.iter().map(|(label, _)| label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "F1", "F2", "F3", "F4", "F5", "F6.1", "F6.2", "F6.3", "F6.4", "F6.5", "F6.6", "F6", "F7", "F8",
            "F9", "F10"
        ]
    );
    let started = labels.iter().position(|label| *label == "F6.5").unwrap();
    for (label, clocks) in &marks[..started] {
        assert!(clocks.is_empty(), "{label} started or advanced it: {clocks:?}");
    }
    let dt = session.front.front_time().dt;
    let (serial, clock) = *marks[started].1.first().expect("F6.5 started the effect");
    assert_eq!(marks[started].1.len(), 1);
    assert!(
        (clock - dt).abs() < 1e-6,
        "F6.5 advanced it by {clock}, not one step of {dt}"
    );
    for (label, clocks) in &marks[started..] {
        assert_eq!(clocks, &[(serial, clock)], "{label} advanced it again");
    }
}

/// The displayed positions of the two entities a test follows.
type Positions = (Option<cs_world::movement::Vec3>, Option<cs_world::movement::Vec3>);

/// The displayed position of entity `id`, if it exists.
fn displayed(front: &FrontRuntime, id: u32) -> Option<cs_world::movement::Vec3> {
    front
        .world_entities()
        .and_then(|store| store.get(id))
        .map(|entity| entity.motion.displayed.position)
}

/// A walk of entity `id` to `position`.
fn walk(id: u32, position: [f32; 3]) -> ServerMessage {
    ServerMessage::EntityMove {
        id,
        tick: 1,
        position,
        heading: 0.0,
        mode: MoveMode::Walk,
        speed: Some(1.0),
    }
}

// T-ENG-01, ENG-012: an entity a message creates at F4, with a walk, first updates in the same frame at the world
// tick's entity motion (F6.1, where the client advances remote motion before the player's movement), and nothing else
// moves it in that frame, the draw at F9 included. One created after that step (here at F8) stays where it was put
// until the next frame's F6.1.
#[test]
fn t_eng_01_an_entity_created_mid_frame_first_updates_at_its_next_motion_step() {
    const EARLY: u32 = 12;
    const LATE: u32 = 13;
    let early = [2.0, 0.0, 3.0];
    let late = [3.0, 0.0, 2.0];
    let mut session = Session::in_world();
    session.frame();
    let marks = session.record_world_steps(|_, front| (displayed(front, EARLY), displayed(front, LATE)));
    let inject = Rc::clone(&session.inject);
    let recorded = Rc::clone(&marks);
    for frame in 1..=3 {
        session.stepped_frame(|step, front, _| {
            if frame == 1 && step == FrameStep::Completions {
                let mut queue = inject.borrow_mut();
                queue.push_back(player(EARLY, early));
                queue.push_back(walk(EARLY, [2.5, 0.0, 3.0]));
            }
            if frame == 2 && step == FrameStep::Send {
                front.receive_world_message(player(LATE, late));
                front.receive_world_message(walk(LATE, [3.5, 0.0, 2.0]));
            }
            let positions = (displayed(front, EARLY), displayed(front, LATE));
            recorded
                .borrow_mut()
                .push((format!("{frame} {}", label(step)), positions));
        });
    }
    let marks = marks.borrow();
    // World sub-step marks carry no frame number; give them the frame of the front step that follows them.
    let mut labelled = Vec::new();
    let mut pending = Vec::new();
    for (label, positions) in marks.iter() {
        if label.starts_with("F6.") {
            pending.push((label.clone(), *positions));
        } else {
            let frame = label.split(' ').next().unwrap().to_owned();
            labelled.extend(
                pending
                    .drain(..)
                    .map(|(step, positions)| (format!("{frame} {step}"), positions)),
            );
            labelled.push((label.clone(), *positions));
        }
    }
    let changes = |pick: fn(&Positions) -> Option<cs_world::movement::Vec3>| {
        labelled
            .windows(2)
            .filter(|pair| pick(&pair[0].1) != pick(&pair[1].1))
            .map(|pair| pair[1].0.clone())
            .collect::<Vec<_>>()
    };
    let early_at = |label: &str| labelled.iter().find(|(at, _)| at == label).unwrap().1.0;
    assert_eq!(
        early_at("1 F4").map(|at| at.x),
        Some(early[0]),
        "F4 created it where it was put"
    );
    assert_eq!(
        changes(|positions| positions.0),
        ["1 F4", "1 F6.1", "2 F6.1", "3 F6.1"],
        "created at F4, then moved at each frame's F6.1 alone"
    );
    let late_at = |label: &str| labelled.iter().find(|(at, _)| at == label).unwrap().1.1;
    assert_eq!(
        late_at("2 F8").map(|at| at.x),
        Some(late[0]),
        "F8 created it where it was put"
    );
    assert_eq!(
        changes(|positions| positions.1),
        ["2 F8", "3 F6.1"],
        "created at F8, first moved at the next frame's F6.1"
    );
}

/// Effect row 3 of [`with_effects`]: a bundle of one particle part whose emitter emits one long-lived particle each
/// time it is advanced (an emit interval of 0).
const EMITTER: u32 = 3;
/// [`with_effect`] and an interval-0 emitter as effect row [`EMITTER`].
fn with_effects(root: &std::path::Path) {
    use cs_formats::{
        effect::{self, Effect, EffectPart, EmitKind, PartCommon, PartKind, ParticlePart},
        mesh::BlendFactor,
    };

    with_effect(root);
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
        kind: PartKind::Particle(ParticlePart {
            max_particles: 64,
            burst: 1,
            emit_kind: EmitKind::Spread,
            flags: 0,
            size_min: 0.5,
            size_max: 0.5,
            life_min: 100.0,
            life_max: 100.0,
            box_min: [0.0; 3],
            box_max: [0.0; 3],
            emit_interval: 0.0,
            spread: 0.0,
            gather_point: [0.0; 3],
            emit_direction: [0.0, 0.0, 1.0],
            speed: 0.0,
            particle_spin: 0.0,
            gravity: 0.0,
            texture_spin: 0.0,
            grow: [0.0; 2],
            keys: Vec::new(),
            emitter_shape: None,
            emitter_rate: 0.0,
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
    std::fs::write(root.join("fx/emitter.cseffect"), bytes).unwrap();
    let table = root.join("tables/effects.toml");
    let mut rows = std::fs::read_to_string(&table).unwrap();
    rows.push_str(&format!(
        "\n[[row]]\nid = {EMITTER}\neffect = \"fx/emitter.cseffect\"\n"
    ));
    std::fs::write(table, rows).unwrap();
}

/// Point effect `serial`'s state as its last update left it, if it has started and not ended.
fn point_state(world: &mut PlaceholderWorld, serial: u64) -> Option<cs_engine::scene::EffectState> {
    world
        .world_effects()
        .point_effect_states()
        .into_iter()
        .find(|state| state.serial == serial)
}

// T-ENG-01, ENG-012 (Q-1642): an effect started at F6.6 (after the effect step) first updates at F6.5 of the next
// frame. Until then nothing starts or advances it: not the rest of its frame, and not the draw at F9, which only
// rebuilds draw data. The effect is an interval-0 emitter, which any advance (even by 0) makes emit.
#[test]
fn t_eng_01_an_effect_started_at_f6_6_first_updates_at_f6_5_of_the_next_frame() {
    let mut session = Session::in_world_with(with_effects);
    let position = Vec3::new(1.0, 0.0, 2.0);
    let (asset, loaded) = session.started_point_effect(EMITTER, position);
    let world = session.scene.zones.entered_mut().unwrap();
    world.world_effects().stop_point_effect(loaded);
    let placed = Rc::new(Cell::new(None));
    let serial = Rc::clone(&placed);
    let marks = session.record_frames(2, move |label, world, _| {
        if label == "F6.6" && serial.get().is_none() {
            serial.set(Some(
                world
                    .world_effects()
                    .place_point_effect(&asset, position)
                    .unwrap(),
            ));
        }
        serial.get().map(|serial| point_state(world, serial))
    });
    let marks: Vec<_> = marks
        .into_iter()
        .filter_map(|(label, state)| Some((label, state?)))
        .collect();
    let labels: Vec<_> = marks.iter().map(|(label, _)| label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "F6.6", "F6", "F7", "F8", "F9", "F10", "F1", "F2", "F3", "F4", "F5", "F6.1", "F6.2", "F6.3",
            "F6.4", "F6.5", "F6.6", "F6", "F7", "F8", "F9", "F10"
        ]
    );
    let first = labels.iter().position(|label| *label == "F6.5").unwrap();
    let placed = marks[0].1.expect("placed at F6.6 and started at once");
    assert_eq!((placed.clock, placed.active_parts), (0.0, 0));
    for (label, state) in &marks[..first] {
        assert_eq!(state, &Some(placed), "{label} started or advanced it");
    }
    let dt = session.front.front_time().dt;
    let updated = marks[first].1.unwrap();
    assert!(
        (updated.clock - dt).abs() < 1e-6,
        "F6.5 advanced it by {}",
        updated.clock
    );
    assert_eq!(updated.active_parts, 1, "F6.5 started its part");
    assert!(updated.random_draws > placed.random_draws, "F6.5 emitted");
    for (label, state) in &marks[first..] {
        assert_eq!(state, &Some(updated), "{label} advanced it again");
    }
}

// T-ENG-01, ENG-012 (Q-1642): nothing is updated twice in one frame, counting the draw at F9. A running interval-0
// emitter changes once a frame, at F6.5, by one step: its clock moves by the frame's step and it emits there. No other
// step, the draw at F9 included, advances it, emits or draws a random number.
#[test]
fn t_eng_01_no_effect_updates_twice_in_a_frame_counting_f9() {
    let mut session = Session::in_world_with(with_effects);
    let (_, serial) = session.started_point_effect(EMITTER, Vec3::new(1.0, 0.0, 2.0));
    session.frame();
    let dt = session.front.front_time().dt;
    let marks = session.record_frames(3, move |_, world, _| point_state(world, serial).unwrap());
    assert_eq!(marks.iter().filter(|(label, _)| label == "F9").count(), 3);
    let mut previous: Option<&cs_engine::scene::EffectState> = None;
    for (label, state) in &marks {
        if let Some(previous) = previous {
            if label == "F6.5" {
                assert!(
                    (state.clock - previous.clock - dt).abs() < 1e-5,
                    "F6.5 advanced it by {}, not one step of {dt}",
                    state.clock - previous.clock
                );
                assert!(state.random_draws > previous.random_draws, "F6.5 emitted");
            } else {
                assert_eq!(state, previous, "{label} updated it again");
            }
        }
        previous = Some(state);
    }
}

/// An NPC template wearing look 1, whose character is drawn, so that a stall counter can stand beside it.
const MERCHANT_TEMPLATE: u32 = 7;
const MERCHANT: u32 = 12;

/// A ground effect shown by an effect plug on look 2's character, which a stall counter loads on its own (with no
/// outfit), and an NPC template for the counter's merchant.
fn with_counter_effect(root: &std::path::Path) {
    with_effect(root);
    std::fs::write(
        root.join("fx/counter.csfxplug"),
        "[[entry]]\neffect = 'fx/mid-frame.cseffect'\njoint = 0\n",
    )
    .unwrap();
    let looks = root.join("tables/looks.toml");
    let rows = std::fs::read_to_string(&looks).unwrap().replace(
        "character = \"looks/2.cschr\"",
        "character = \"looks/2.cschr\"\neffect_plug = \"fx/counter.csfxplug\"",
    );
    std::fs::write(looks, rows).unwrap();
    std::fs::write(
        root.join("tables/npc_templates.toml"),
        format!("[[row]]\nid = {MERCHANT_TEMPLATE}\nkind = 'npc'\nname = 'fixture.merchant'\nlook = 1\n"),
    )
    .unwrap();
    std::fs::write(
        root.join("tables/npc_combat.toml"),
        format!("[[row]]\nid = {MERCHANT_TEMPLATE}\naggression = 'peaceful'\nhp_max = 10\n"),
    )
    .unwrap();
}

/// The front's NPC template for [`MERCHANT_TEMPLATE`], and a stall style whose counter is look 2's character.
fn with_merchants(source: &mut cs_profile::MemorySource) {
    use cs_formats::table::{NoResolver, RowInput, TableBuilder};
    source.insert(
        cs_profile::MANIFEST_ID,
        "name = 'test-front'\nversion = '1.0.0'\nprofile_api = '1.18'\n[parts]\nvalues = ['stalls_ui']\n",
    );
    let declarations = engine_tables().unwrap();
    let mut templates = TableBuilder::new(declarations.get("npc_templates").unwrap());
    templates.push_row(
        RowInput::new(())
            .with("id", MERCHANT_TEMPLATE)
            .with("kind", "npc")
            .with("name", "fixture.merchant")
            .with("look", 1u32),
    );
    source.insert(
        "tables/npc_templates.cstbl",
        templates.finish(&NoResolver).unwrap().bytes().to_vec(),
    );
    source.insert(
        "profile/ui/stalls.toml",
        "[mch.stall]\nstyles = [{style = 1, model = 'looks/2.cschr'}]\n",
    );
}

/// [`MERCHANT`]'s spawn: an NPC of [`MERCHANT_TEMPLATE`] near the player.
fn merchant() -> ServerMessage {
    let mut spawn = player(MERCHANT, [1.0, 0.0, 3.0]);
    if let ServerMessage::EntitySpawn {
        template,
        kind,
        player,
        social,
        ..
    } = &mut spawn
    {
        (*template, *kind, *player, *social) = (MERCHANT_TEMPLATE, EntityKind::Npc, None, None);
    }
    spawn
}

// T-ENG-01, ENG-012 (Q-1642), FXR-072: a stall counter's character, drawn beside the entities, starts its attached
// effect in the effect step (F6.5) and advances it there once per frame by the frame's step; the draw (F9) advances
// it no further.
#[test]
fn t_eng_01_a_stall_counters_attached_effect_starts_and_advances_once_per_frame() {
    let mut session = Session::in_world_from(with_counter_effect, with_merchants);
    session.inject.borrow_mut().extend([
        merchant(),
        ServerMessage::StallSign {
            owner: MERCHANT,
            open: true,
            style: 1,
            title: "Wares".into(),
            board: Vec::new(),
        },
    ]);
    // The counter loads once its merchant is drawn (F6.6), and its effect starts in a later effect step.
    let mut started = false;
    for _ in 0..400 {
        session.frame();
        let world = session.scene.zones.entered_mut().unwrap();
        if world
            .stall_effect_clocks()
            .first()
            .is_some_and(|clocks| !clocks.is_empty())
        {
            started = true;
            break;
        }
    }
    assert!(started, "the counter's effect never started");
    let marks = session.record_frames(3, |_, world, _| world.stall_effect_clocks()[0][0]);
    let step = 0.05;
    let mut last = None;
    for (label, clock) in &marks {
        if let Some((previous_label, previous)) = last.replace((label.as_str(), *clock)) {
            let advanced = clock - previous;
            if label == "F6.5" {
                assert!(
                    (advanced - step).abs() < 1e-5,
                    "F6.5 advanced it by {advanced}, not one step"
                );
            } else {
                assert_eq!(advanced, 0.0, "{label} (after {previous_label}) advanced it");
            }
        }
    }
    assert_eq!(marks.iter().filter(|(label, _)| label == "F6.5").count(), 3);
}

// T-ENG-01, ANI-050 (Q-1642): a world character's cloak simulates in the entity update (F6.3), once per frame, at the
// update LOD from this frame's camera; no other step moves it, the draw (F9) included.
#[test]
fn t_eng_01_a_cloak_simulates_at_f6_3_once_per_frame() {
    let mut session = Session::in_world_from(
        |root| {
            with_counter_effect(root);
            // The merchant's character keeps its finest LOD, which has a cloak grid, at the camera's distance.
            use cs_formats::character::descriptor::{self, LodThresholds};
            let path = root.join("looks/1.cschr");
            let mut character = descriptor::parse(&std::fs::read(&path).unwrap()).unwrap();
            character.lod = Some(LodThresholds::new(vec![vec![1_000.0, 2_000.0, 4_000.0, 8_000.0]]).unwrap());
            std::fs::write(path, character.to_toml()).unwrap();
        },
        with_merchants,
    );
    session.inject.borrow_mut().push_back(merchant());
    let cloaks = |world: &PlaceholderWorld| world.entity_cloaks(MERCHANT);
    session.until("the merchant's cloak", |_, scene| {
        scene
            .zones
            .entered()
            .is_some_and(|world| !cloaks(world).is_empty())
    });
    let marks = session.record_frames(3, move |_, world, _| cloaks(world));
    let mut simulated = 0;
    for pair in marks.windows(2) {
        let [(_, previous), (label, cloak)] = pair else {
            unreachable!()
        };
        if label == "F6.3" {
            assert_ne!(cloak, previous, "F6.3 did not simulate the cloak");
            simulated += 1;
        } else {
            assert_eq!(cloak, previous, "{label} moved the cloak");
        }
    }
    assert_eq!(simulated, 3);
}

/// What a frame of the options-screen world preview advances: the zone's progress, a point effect's state, and the
/// previewed character's animation frame and cloaks.
type PreviewProgress = ((f64, u64), cs_engine::scene::EffectState, f32, Vec<Vec<[f32; 3]>>);

// ENG-012 (Q-1655), ANI-050: the options-screen world preview's F6 step is its update. Once per frame, by the frame's
// time, it advances the zone, the zone's effects and the previewed character's controllers and cloaks; the draw (F9)
// advances none of them, also before the first update. So the cloaks move over the frames with the frame's time
// (not reset to rest by the draw), and an interval-0 emitter emits once a frame, not again in the draw.
#[test]
fn eng_012_the_options_preview_advances_by_the_frame_time_in_its_update_and_its_draw_only_draws() {
    const STEP: Duration = Duration::from_millis(50);
    let folder = tempfile::tempdir().unwrap();
    cs_testdata::generate_with_looks(folder.path()).unwrap();
    with_effects(folder.path());
    {
        // The hero keeps its finest LOD, whose cloaks simulate, at the preview camera's distance.
        use cs_formats::character::descriptor::{self, LodThresholds};
        let path = folder.path().join("characters/hero/hero.cschr");
        let mut character = descriptor::parse(&std::fs::read(&path).unwrap()).unwrap();
        character.lod = Some(LodThresholds::new(vec![vec![1_000.0, 2_000.0, 4_000.0, 8_000.0]]).unwrap());
        std::fs::write(path, character.to_toml()).unwrap();
    }
    let gpu = GpuDevice::headless().unwrap();
    let mut scene = Scene::new(
        Content::open(folder.path()).unwrap(),
        &gpu,
        RenderOptions::default(),
        PixelSize::new(128, 96),
        |_| None,
    )
    .unwrap();
    scene.zone = Some("zones/synthetic.cszone".into());
    scene.options_player = Some("characters/hero/hero.cschr".into());
    // The first tick enters the zone and places the previewed character.
    scene.tick_world(STEP).unwrap();
    let serial = {
        // Within the particles' thinning distance of the camera.
        let (eye, target) = (scene.view.position, scene.view.target);
        let position = eye + (target - eye).normalize() * 5.0;
        let (world, assets) = (scene.world.as_mut().unwrap(), scene.assets.as_mut().unwrap());
        let effects = world.effects_mut();
        let asset = effects.load_point_effect(assets, EMITTER).unwrap().unwrap();
        effects.place_point_effect(&asset, position).unwrap()
    };
    let progress = |scene: &mut Scene| -> PreviewProgress {
        let world = scene.world.as_mut().unwrap();
        let point = world
            .effects_mut()
            .point_effect_states()
            .into_iter()
            .find(|state| state.serial == serial)
            .unwrap();
        let zone = world.zone_progress();
        let Preview::Character(character) = &scene.options_objects[0].preview else {
            unreachable!("a character preview")
        };
        (zone, point, character.frame(), character.cloak_positions())
    };
    let draw = |scene: &mut Scene| {
        let Scene {
            world,
            assets,
            view,
            options_objects,
            size,
            ..
        } = scene;
        let frame = WorldFrame {
            objects: options_objects,
            ..WorldFrame::default()
        };
        drop(
            draw_options_preview(
                world.as_mut().unwrap(),
                *size,
                assets.as_ref().unwrap(),
                view,
                frame,
            )
            .unwrap(),
        );
    };
    let initial = progress(&mut scene);
    assert_eq!(initial.3.len(), 2, "the hero wears two cloaks");
    draw(&mut scene);
    assert_eq!(
        progress(&mut scene),
        initial,
        "a draw before the first update advanced the preview"
    );
    // The emitter's part starts in its first update and emits from the next.
    scene.tick_world(STEP).unwrap();
    let step = STEP.as_secs_f32();
    for frame in 1..=3 {
        let before = progress(&mut scene);
        scene.tick_world(STEP).unwrap();
        let updated = progress(&mut scene);
        assert!(
            (updated.0.0 - before.0.0 - STEP.as_secs_f64()).abs() < 1e-9,
            "frame {frame}: the update advanced the zone by {}",
            updated.0.0 - before.0.0
        );
        assert!(
            (updated.1.clock - before.1.clock - step).abs() < 1e-5,
            "frame {frame}: the update advanced the effect by {}",
            updated.1.clock - before.1.clock
        );
        assert!(
            updated.1.random_draws > before.1.random_draws,
            "frame {frame}: the effect did not emit"
        );
        assert_ne!(
            updated.2, before.2,
            "frame {frame}: the update did not advance the animation"
        );
        for (index, (cloak, previous)) in updated.3.iter().zip(&before.3).enumerate() {
            assert_ne!(
                cloak, previous,
                "frame {frame}: the update did not move cloak {index}"
            );
            assert_ne!(
                cloak, &initial.3[index],
                "frame {frame}: cloak {index} is at rest"
            );
        }
        draw(&mut scene);
        assert_eq!(
            progress(&mut scene),
            updated,
            "frame {frame}: the draw advanced the preview"
        );
    }
}

/// A status row of the given HUD-023 `layer`, harmful when the instance says so.
fn layered_status(instance: u32, layer_status: u16, full: bool) -> ServerMessage {
    ServerMessage::StatusUpdate {
        full,
        set: vec![crate::session::messages::StatusEntry {
            instance,
            status: layer_status,
            skill: None,
            item: None,
            beneficial: false,
            remaining: None,
            total: None,
            cancellable: false,
            form: None,
            extended: false,
        }],
        removed: Vec::new(),
    }
}

// T-HUD-03 (HUD-023): a `hud.vitals.layers` entry with only an `effect` starts it in front of the camera, through
// the scene host, when its layer turns on; it does not start again while it plays, neither for a list that keeps
// the layer on nor for a full list that recomputes every entry.
#[test]
fn t_hud_03_a_layer_effect_starts_once_while_it_plays() {
    let mut session = Session::in_world_from(with_effect, |source| {
        use cs_formats::table::{NoResolver, RowInput, TableBuilder};
        source.insert(
            cs_profile::MANIFEST_ID,
            "name = 'test-front'\nversion = '1.0.0'\nprofile_api = '1.2'\n[parts]\nvalues = ['hud']\n",
        );
        source.insert(
            "profile/hud.toml",
            format!("vitals.layers = [{{ control = '', layer = 4, effect = {EFFECT} }}]\n"),
        );
        let declarations = engine_tables().unwrap();
        let mut statuses = TableBuilder::new(declarations.get("statuses").unwrap());
        for (id, layer) in [(1u32, 4u8), (2, 0)] {
            assert!(
                statuses.push_row(
                    RowInput::new(())
                        .with("id", id)
                        .with("key", format!("fixture_{id}"))
                        .with("layer", layer)
                )
            );
        }
        source.insert(
            "tables/statuses.cstbl",
            statuses.finish(&NoResolver).unwrap().bytes().to_vec(),
        );
        let mut effects = TableBuilder::new(declarations.get("effects").unwrap());
        assert!(effects.push_row(RowInput::new(()).with("id", EFFECT)));
        source.insert(
            "tables/effects.cstbl",
            effects.finish(&NoResolver).unwrap().bytes().to_vec(),
        );
    });
    let playing = |session: &mut Session| {
        session
            .scene
            .zones
            .entered_mut()
            .unwrap()
            .world_effects()
            .point_effect_states()
            .len()
    };
    for _ in 0..3 {
        session.frame();
    }
    let before = playing(&mut session);
    // A harmful status without a layer starts nothing.
    session.inject.borrow_mut().push_back(layered_status(7, 2, false));
    for _ in 0..3 {
        session.frame();
    }
    assert_eq!(playing(&mut session), before);
    session.inject.borrow_mut().push_back(layered_status(8, 1, false));
    for _ in 0..3 {
        session.frame();
    }
    assert_eq!(playing(&mut session), before + 1, "the layer turned on");
    session.inject.borrow_mut().push_back(layered_status(8, 1, false));
    for _ in 0..3 {
        session.frame();
    }
    assert_eq!(playing(&mut session), before + 1, "the layer stayed on");
    session.inject.borrow_mut().push_back(layered_status(8, 1, true));
    for _ in 0..3 {
        session.frame();
    }
    assert_eq!(
        playing(&mut session),
        before + 1,
        "a full list while it plays starts no second one"
    );
}

impl Session {
    /// Changes the zone to row `zone` from the world and runs frames until the world screen is back in it; returns the
    /// texture and mesh entries queued or loading at the frame the scene entered it (ENG-075).
    fn change_zone_to(&mut self, zone: u16) -> usize {
        use cs_engine::assets::manager::AssetState::{Loading, Queued};

        let position = self.front.world_player().unwrap().position;
        self.inject.borrow_mut().push_back(ServerMessage::ZoneChange {
            zone,
            position,
            heading: 0.0,
        });
        self.until("the loading screen", |front, _| front.screen() == Screen::Loading);
        self.until("the zone entered", |_, scene| {
            scene
                .zones
                .entered()
                .is_some_and(|world| world.zone() == u32::from(zone))
        });
        let reloading = [Queued, Loading]
            .into_iter()
            .map(|state| self.texture_entries(state) + self.mesh_entries(state))
            .sum();
        self.until("the world", |front, _| front.screen() == Screen::World);
        reloading
    }

    /// Bytes the asset manager charges over every budget (ENG-060).
    fn charged(&self) -> u64 {
        let stats = self.manager().stats();
        cs_engine::assets::manager::Budget::ALL
            .into_iter()
            .map(|budget| stats.charge(budget).charge)
            .sum()
    }
}

// T-ENG-11 (ENG-075, ZON-011, ENG-060): 20 zone changes between rows 1 and 2, which share their zone, terrain and
// environment. No change loads a shared texture or mesh again: none is queued or loading at the frame the new zone is
// entered. After the 20th the memory the asset manager charges is within 5 % of its value after the second, and the
// texture and mesh caches and their GPU textures hold what they held then.
#[test]
fn t_eng_11_twenty_zone_changes_between_two_zones_reload_nothing_and_keep_charged_memory() {
    let mut session = Session::in_world_managed(|_| {});
    for _ in 0..5 {
        session.frame();
    }
    let mut after_second = None;
    let mut reloading = Vec::new();
    for change in 1..=20 {
        let zone = if change % 2 == 1 { 2 } else { 1 };
        reloading.push(session.change_zone_to(zone));
        if change == 2 {
            after_second = Some((session.charged(), session.cached()));
        }
    }
    let (charged, cached) = after_second.unwrap();
    assert!(charged > 0, "the zones' assets are charged");
    let now = session.charged();
    assert!(
        now.abs_diff(charged) * 20 <= charged,
        "charged {now} bytes after 20 zone changes, {charged} after the second"
    );
    assert_eq!(session.cached(), cached);
    assert_eq!(reloading, [0; 20], "entries loaded again at each change");
}

/// Builds the folder package at `folder` into a release in `store` and returns the release file's path.
fn build_release(folder: &std::path::Path, store: &std::path::Path) -> std::path::PathBuf {
    use cs_pack_core::{ClientVersions, Limits, ReleaseIdentity, ReleaseManifest, ReleasePackage};

    let limits = Limits::default();
    let hash = cs_pack::build_folder(folder, store, limits).unwrap();
    let release = ReleaseManifest::new(
        ReleaseIdentity {
            realm: "synthetic".parse().unwrap(),
            channel: "live".parse().unwrap(),
            release: std::num::NonZeroU64::MIN,
        },
        time::OffsetDateTime::UNIX_EPOCH,
        vec![ReleasePackage {
            name: cs_testdata::PACKAGE_NAME.parse().unwrap(),
            version: semver::Version::new(1, 0, 0),
            manifest_hash: hash,
        }],
        ClientVersions {
            minimum: semver::Version::new(0, 1, 0),
            recommended: semver::Version::new(0, 1, 0),
        },
    )
    .unwrap();
    let path = store.join("channels/live.release");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, release.encode_zstd(&limits).unwrap()).unwrap();
    path
}

impl Session {
    /// Deletes the blob of `asset` from the release store, so that the next read of it fails.
    fn remove_blob(&self, asset: &str) {
        use cs_pack_core::{BlobStore, Limits, PackageManifest};

        let store = self.store.as_ref().unwrap().path();
        let blobs = BlobStore::new(store, Limits::default());
        let manifest = store.join(format!("packages/{}/1.0.0.manifest", cs_testdata::PACKAGE_NAME));
        let hash = std::fs::read_to_string(manifest).unwrap().trim().parse().unwrap();
        let manifest = PackageManifest::read(&blobs, hash).unwrap();
        let entry = manifest
            .assets()
            .iter()
            .find(|entry| entry.id.as_str() == asset)
            .unwrap();
        std::fs::remove_file(blobs.blob_path(entry.hash)).unwrap();
    }

    /// How many requests the session sent that `matches` picks.
    fn sent_count(&self, matches: impl Fn(&FrontRequest) -> bool) -> usize {
        self.sent
            .borrow()
            .iter()
            .filter(|message| matches(message))
            .count()
    }

    fn zone_box_posted(&self) -> bool {
        self.front
            .state()
            .boxes
            .iter()
            .any(|posted| posted.role == crate::front::screens::loading::ZONE_LOAD_FAILED)
    }
}

/// The terrain zone rows 1 and 2 both use.
const TERRAIN: &str = "terrain/synthetic.csterrain";

// T-ZON-11, T-ENG-11 (ZON-091, ENG-075, ENG-076, MSG-003, Q-1684): a zone change to a row whose terrain fails to load
// never enters the zone. The loading screen stands still with the error box and sends no `ZoneReady`; closing the
// box sends `ReturnToCharacterSelect` (the server holds the character in `zone_loading`) and shows character
// selection, which waits for `CharacterList`. Once the scripted list arrives the select screen takes input, and the
// world and both zone sets are released: no texture or mesh is left in the caches.
#[test]
fn t_zon_11_a_zone_whose_terrain_fails_to_load_returns_to_character_select_with_the_message() {
    use crate::front::screens::loading::ZONE_LOAD_FAILED;

    let mut session = Session::in_world_released();
    for _ in 0..5 {
        session.frame();
    }
    session.hold_returns.set(true);
    session.remove_blob(TERRAIN);
    let ready_before = session.sent_count(|message| matches!(message, FrontRequest::ZoneReady { .. }));
    let position = session.front.world_player().unwrap().position;
    session.inject.borrow_mut().push_back(ServerMessage::ZoneChange {
        zone: 2,
        position,
        heading: 0.0,
    });
    session.until("the loading screen", |front, _| front.screen() == Screen::Loading);
    session.until("the zone error box", |front, _| {
        front
            .state()
            .boxes
            .iter()
            .any(|posted| posted.role == ZONE_LOAD_FAILED)
    });
    assert!(session.front.zone_load_failed());

    // The box stays up; the zone is not entered: the loading screen goes no further and sends no `ZoneReady`.
    for _ in 0..60 {
        session.frame();
    }
    assert!(session.zone_box_posted(), "the error box is still shown");
    assert_eq!(session.front.screen(), Screen::Loading);
    assert_eq!(
        session.sent_count(|message| matches!(message, FrontRequest::ZoneReady { .. })),
        ready_before,
        "no ZoneReady for the failed zone"
    );
    let returns = |message: &FrontRequest| matches!(message, FrontRequest::ReturnToCharacterSelect);
    assert_eq!(
        session.sent_count(returns),
        0,
        "nothing is sent before the box is closed"
    );

    assert!(session.front.dispatch(ScreenAction::BoxAnswer {
        role: ZONE_LOAD_FAILED.into(),
        answer: cs_ui::BoxAnswer::Ok,
        text: None,
    }));
    session.until("character selection", |front, _| {
        front.screen() == Screen::CharacterSelect
    });
    assert_eq!(
        session.sent_count(returns),
        1,
        "ReturnToCharacterSelect is sent once"
    );

    // Character selection waits for the list.
    for _ in 0..20 {
        session.frame();
    }
    let state = session.front.state();
    assert!(
        state.slots.iter().all(Option::is_none) && !state.ui_input_enabled,
        "selection waits for CharacterList"
    );

    session.hold_returns.set(false);
    session.until("the character list", |front, _| {
        let state = front.state();
        state.screen == Screen::CharacterSelect
            && state.ui_input_enabled
            && state.slots.first().is_some_and(Option::is_some)
    });
    session.frame();
    assert!(
        session.scene.zones.entered().is_none() && session.scene.zones.leaving().is_none(),
        "the old zone set is dropped"
    );
    assert_eq!(
        session.cached(),
        (0, 0, 0),
        "every texture and mesh of the world and zone sets is released"
    );
    assert!(
        session.front.world_entities().is_none(),
        "the entity store is cleared"
    );
}

// T-ZON-11 (ZON-091, GST-190, ENG-076, MSG-003, Q-1686): the first zone after `EnterWorld`, whose terrain fails to
// load, is left the same way while the server holds the character in `entering`. The catalogue's
// `zone.load_failed` box shows the zone row; closing it sends `ReturnToCharacterSelect` once and shows character
// selection, which waits for `CharacterList` without the list shown before `EnterWorld`; the client does not quit.
// Once the list arrives the world set's effect preload and the zone set are gone, nothing is left in the caches, and
// the entity store is cleared.
#[test]
fn t_zon_11_a_first_zone_whose_terrain_fails_to_load_returns_from_entering_to_character_select() {
    use crate::front::screens::loading::ZONE_LOAD_FAILED;

    let mut session = Session::at_select_released();
    session.until("the character list", |front, _| {
        front.state().slots.first().is_some_and(Option::is_some)
    });
    session.hold_returns.set(true);
    session.remove_blob(TERRAIN);
    session.front.queue_action(ScreenAction::SelectStart);
    session.until("the loading screen", |front, _| front.screen() == Screen::Loading);
    session.until("the zone error box", |front, _| {
        front
            .state()
            .boxes
            .iter()
            .any(|posted| posted.role == ZONE_LOAD_FAILED)
    });
    assert!(session.front.zone_load_failed());
    let posted = session
        .front
        .state()
        .boxes
        .iter()
        .find(|posted| posted.role == ZONE_LOAD_FAILED)
        .cloned()
        .unwrap();
    assert_eq!(
        (
            posted.text_id.as_str(),
            posted.text.as_str(),
            posted.style,
            posted.behaviour
        ),
        (
            "front.zone.load_failed",
            "Zone 1 could not be loaded",
            cs_profile::engine::front::MessageStyle::Ok,
            cs_profile::engine::front::MessageBehaviour::None,
        ),
        "the catalogue's box, given the zone row"
    );

    for _ in 0..60 {
        session.frame();
    }
    assert!(session.zone_box_posted(), "the error box is still shown");
    assert_eq!(session.front.screen(), Screen::Loading);
    assert_eq!(
        session.sent_count(|message| matches!(message, FrontRequest::ZoneReady { .. })),
        0,
        "no ZoneReady for the failed zone"
    );
    let returns = |message: &FrontRequest| matches!(message, FrontRequest::ReturnToCharacterSelect);
    assert_eq!(
        session.sent_count(returns),
        0,
        "nothing is sent before the box is closed"
    );

    assert!(
        session.scene.world_set.effects().is_some(),
        "the world set's effect preload is held behind the box"
    );
    assert!(session.front.dispatch(ScreenAction::BoxAnswer {
        role: ZONE_LOAD_FAILED.into(),
        answer: cs_ui::BoxAnswer::Ok,
        text: None,
    }));
    session.until("character selection", |front, _| {
        front.screen() == Screen::CharacterSelect
    });
    for _ in 0..20 {
        session.frame();
    }
    let state = session.front.state();
    assert_eq!(state.exit_code, None, "the client does not quit");
    assert!(
        state.slots.iter().all(Option::is_none) && !state.ui_input_enabled,
        "selection waits for CharacterList"
    );
    assert_eq!(
        session.sent_count(returns),
        1,
        "ReturnToCharacterSelect is sent once"
    );

    session.hold_returns.set(false);
    session.until("the character list", |front, _| {
        let state = front.state();
        state.screen == Screen::CharacterSelect
            && state.ui_input_enabled
            && state.slots.first().is_some_and(Option::is_some)
    });
    session.frame();
    assert_eq!(session.front.state().exit_code, None, "the client does not quit");
    assert_eq!(session.sent_count(returns), 1, "and is not sent again");
    assert!(
        session.scene.zones.entered().is_none() && session.scene.zones.leaving().is_none(),
        "no zone set is held"
    );
    assert!(
        session.scene.world_set.effects().is_none(),
        "the world set's effect preload is dropped"
    );
    assert_eq!(
        session.cached(),
        (0, 0, 0),
        "every texture and mesh of the world and zone sets is released"
    );
    assert!(
        session.front.world_entities().is_none(),
        "the entity store is cleared"
    );
}

/// The character [`with_entity_placeholder`] draws for an entity whose model is not ready (ENT-023): one skinned part
/// whose materials name the hero's three body textures.
const PLACEHOLDER: &str = "looks/3.cschr";
/// A texture of [`PLACEHOLDER`]'s part that no zone uses.
const PLACEHOLDER_TEXTURE: &str = "textures/bc7_mips.ktx2";

/// Draws [`PLACEHOLDER`] for entities whose model is not ready (`entities.placeholder = character`, ENT-023).
fn with_entity_placeholder(root: &std::path::Path) {
    let manifest = root.join("profile/profile.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    let edited = text.replacen("values = [\"looks\"]", "values = [\"looks\", \"entities\"]", 1);
    assert_ne!(edited, text, "the package's profile lists its value groups");
    std::fs::write(manifest, edited).unwrap();
    let settings = root.join(cs_profile::engine::entities::FILE);
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(
        settings,
        format!("placeholder = \"character\"\nplaceholder_character = \"{PLACEHOLDER}\"\n"),
    )
    .unwrap();
}

impl Session {
    /// Whether the asset manager has a texture entry for `asset` that something holds.
    fn texture_held(&self, asset: &str) -> bool {
        let (id, kind) = (texture_id(asset), cs_pack_core::AssetKind::Texture);
        self.manager().contains(&id, kind) && !self.manager().is_unreferenced(&id, kind)
    }

    /// Returns to character selection through the exit menu and runs a frame there.
    fn return_to_select(&mut self) {
        assert!(self.front.dispatch(ScreenAction::ExitMenuOpen));
        assert!(self.front.dispatch(ScreenAction::ExitMenuReturnToCharacterSelect));
        self.until("select", |front, _| front.screen() == Screen::CharacterSelect);
        self.frame();
    }

    /// What the session set holds of the front's content (ENG-063): its strings catalogue, tables and layouts.
    fn session_content(&self) -> (Arc<cs_formats::strings::Catalog>, Vec<String>, Vec<String>) {
        let content = &self.front.content;
        (
            Arc::clone(&content.strings),
            content.tables.keys().cloned().collect(),
            content.layouts.keys().cloned().collect(),
        )
    }
}

// ENG-063, ENG-067, ENT-023, FXR-100, ENG-076: from entering the world until leaving it, the world set holds the
// preloaded effects and the entity placeholder, read once at the first zone entry and built `blocking`. Its textures
// stay held through a zone change, when the old zone's entities are gone and the new zone's are not built yet: at the
// frame the next zone is entered no texture is loaded again. Returning to character select drops the set, and
// ENG-076's release frees what only it held. The session set is the same throughout.
#[test]
fn eng_063_the_world_set_holds_the_preloaded_effects_and_the_entity_placeholder_until_the_world_is_left() {
    let mut session = Session::in_world_managed(with_entity_placeholder);
    let session_content = session.session_content();
    for _ in 0..5 {
        session.frame();
    }
    let set = &session.scene.world_set;
    assert!(
        set.effects().is_some(),
        "the world set holds the preloaded effects"
    );
    assert_eq!(
        set.held_placeholder()
            .map(|placeholder| placeholder.asset().as_str()),
        Some(PLACEHOLDER),
        "the world set holds the entity placeholder"
    );
    assert!(session.texture_held(PLACEHOLDER_TEXTURE));
    assert_eq!(
        session
            .manager()
            .entry_class(&texture_id(PLACEHOLDER_TEXTURE), cs_pack_core::AssetKind::Texture),
        Some(cs_engine::tasks::TaskClass::Blocking),
        "requested `blocking` at zone entry"
    );

    let reloading = session.change_zone();
    assert_eq!(reloading, 0, "no texture is loaded again");
    assert!(
        session.texture_held(PLACEHOLDER_TEXTURE),
        "the placeholder's textures are held through the zone change"
    );
    assert!(session.scene.world_set.held_placeholder().is_some());

    session.until("the world", |front, _| front.screen() == Screen::World);
    session.return_to_select();
    assert!(
        session.scene.world_set.is_empty(),
        "the world set is dropped on leaving the world"
    );
    assert!(
        !session
            .manager()
            .contains(&texture_id(PLACEHOLDER_TEXTURE), cs_pack_core::AssetKind::Texture),
        "what only the world set held is released"
    );
    assert_eq!(session.cached(), (0, 0, 0));
    let (strings, tables, layouts) = session.session_content();
    assert!(
        Arc::ptr_eq(&strings, &session_content.0)
            && tables == session_content.1
            && layouts == session_content.2,
        "the session set is unaffected"
    );
}

/// The environment of zone row [`OWN_ZONE`]: zone row 1's, with [`PROBE`] as its moon.
const OWN_ENVIRONMENT: &str = "environment/probe.csenv";
/// A zone row that shares zone row 1's zone and terrain and has an environment of its own, which uses one texture,
/// [`PROBE`], that zone row 1 does not.
const OWN_ZONE: u16 = 3;
/// Textures both zone row 1's environment and [`OWN_ENVIRONMENT`] use.
const SHARED_TEXTURES: [&str; 4] = [
    "textures/seq_frame_0.ktx2",
    "textures/seq_frame_1.ktx2",
    "textures/rgba8_mips.ktx2",
    "textures/rgba8_nomips.ktx2",
];

fn with_own_zone(root: &std::path::Path) {
    with_probe(root);
    let environment = std::fs::read_to_string(root.join("environment/synthetic.csenv")).unwrap();
    let moon = "moon = \"textures/rgba8_nomips.ktx2\"";
    assert!(environment.contains(moon));
    std::fs::write(
        root.join(OWN_ENVIRONMENT),
        environment.replacen(moon, &format!("moon = \"{PROBE}\""), 1),
    )
    .unwrap();
    let table = root.join("tables/zones.toml");
    let mut rows = std::fs::read_to_string(&table).unwrap();
    rows.push_str(&format!(
        "\n[[row]]\nid = {OWN_ZONE}\nname = \"zone.synthetic_second.name\"\nlabel = \"zone.synthetic_second.label\"\n\
         zone = \"zones/synthetic.cszone\"\nenvironment = \"{OWN_ENVIRONMENT}\"\n\
         server = \"zones/synthetic-second.cszsrv\"\n"
    ));
    std::fs::write(table, rows).unwrap();
}

// ENG-063, ENG-075 step 3, ZON-011: the zone set is the world scene of its zone. On a change to a zone with an
// environment of its own, the textures both zones use are referenced by the new set before the old one lets go: none
// is loaded again; only the new zone's own texture is requested. On the change back, the old zone's set holds its own
// texture, within its keep time, until the next zone is entered, and only then is it released.
#[test]
fn eng_063_075_the_zone_set_keeps_what_both_zones_use_and_releases_the_old_zones_own_assets_once_the_next_is_entered()
 {
    use cs_engine::assets::manager::AssetState::{Loading, Queued};

    let mut session = Session::in_world_managed(with_own_zone);
    for _ in 0..5 {
        session.frame();
    }
    let loading = |session: &Session| session.texture_entries(Queued) + session.texture_entries(Loading);
    for texture in SHARED_TEXTURES {
        assert!(session.texture_held(texture), "{texture} is zone row 1's");
    }
    assert!(!session.probe_cached(), "zone row 1 does not use the probe");

    let reloading = session.change_zone_to(OWN_ZONE);
    assert_eq!(reloading, 1, "only the new zone's own texture is requested");
    for texture in SHARED_TEXTURES {
        assert!(
            session.texture_held(texture),
            "{texture} is held through the change"
        );
    }
    assert!(session.texture_held(PROBE), "the new zone's own texture");
    assert_eq!(loading(&session), 0);

    let position = session.front.world_player().unwrap().position;
    session.inject.borrow_mut().push_back(ServerMessage::ZoneChange {
        zone: 1,
        position,
        heading: 0.0,
    });
    let mut aside = 0;
    for _ in 0..400 {
        session.frame();
        if session
            .scene
            .zones
            .entered()
            .is_some_and(|world| world.zone() == 1)
        {
            break;
        }
        if session.scene.zones.leaving().is_some() {
            aside += 1;
            assert!(
                session.texture_held(PROBE),
                "the old zone's set holds its own texture until the next zone is entered"
            );
        }
    }
    assert!(aside > 0, "the old zone set was kept aside during the change");
    assert!(
        session.scene.zones.leaving().is_none(),
        "the old zone set is dropped"
    );
    assert!(
        !session.probe_cached(),
        "the old zone's own texture is released once the next zone is entered"
    );
    assert_eq!(loading(&session), 0, "no texture both zones use is loaded again");
    for texture in SHARED_TEXTURES {
        assert!(
            session.texture_held(texture),
            "{texture} is held through the change"
        );
    }
}

// ENG-063, GST-160, GST-162 (Q-1692): the character-selection scene is the front-end set's. It is released when the
// front end is left for the loading screen `EnterWorld` starts, and on the return to character select it is
// requested again only once the screen's loading state ends: no selection scene is loaded or drawn while the screen
// is black. The session set is the same throughout.
#[test]
fn eng_063_gst_160_the_select_scene_is_released_in_the_world_and_loaded_again_behind_its_loading_state() {
    let tasks = crate::tasks::ClientTasks::start(
        &cs_engine::tasks::PoolConfig::new(2, 65_536, 512).unwrap(),
        cs_engine::assets::manager::AssetConfig::default().with_keep(Duration::from_secs(3_600)),
    )
    .unwrap();
    let mut session = Session::start_at_select(|_| {}, |_| {}, Some(tasks), false);
    let session_content = session.session_content();
    session.until("the selection scene", |_, scene| scene.select.is_some());

    session.front.queue_action(ScreenAction::SelectStart);
    session.until("the loading screen", |front, _| front.screen() == Screen::Loading);
    session.frame();
    assert!(
        session.scene.select.is_none(),
        "entering the world releases the selection scene"
    );
    session.until("the world", |front, scene| {
        front.screen() == Screen::World && scene.zones.entered().is_some()
    });
    assert!(session.scene.select.is_none());

    // The return is answered only once `hold_returns` is cleared, so the screen's loading state lasts until then.
    session.hold_returns.set(true);
    assert!(session.front.dispatch(ScreenAction::ExitMenuOpen));
    assert!(
        session
            .front
            .dispatch(ScreenAction::ExitMenuReturnToCharacterSelect)
    );
    session.until("select", |front, _| front.screen() == Screen::CharacterSelect);
    for frame in 0..5 {
        session.frame();
        assert_eq!(
            session.front.loading_context(),
            LoadingContext::SelectBlack,
            "frame {frame}"
        );
        assert!(
            session.scene.select.is_none(),
            "frame {frame}: no selection scene is loaded while the screen waits"
        );
    }
    session.hold_returns.set(false);
    session.until("the selection scene again", |front, scene| {
        front.loading_context() == LoadingContext::Play && scene.select.is_some()
    });
    let (strings, tables, layouts) = session.session_content();
    assert!(
        Arc::ptr_eq(&strings, &session_content.0)
            && tables == session_content.1
            && layouts == session_content.2,
        "the session set is unaffected"
    );
}
