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
    /// Front-end messages a test queues, delivered on the world connection at the next poll.
    inject_front: Rc<RefCell<VecDeque<crate::front::messages::ServerMessage>>>,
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
        if let Some(message) = self.inject_front.borrow_mut().pop_front() {
            return Some(SessionEvent::Message {
                role: SessionRole::World,
                message,
            });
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
        npc_type: None,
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
    inject_front: Rc<RefCell<VecDeque<crate::front::messages::ServerMessage>>>,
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
        Self::start_at_select(|_| {}, |_| {}, Some(tasks), true, CHARACTERS)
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
        let mut session = Self::start_at_select(fixture, profile, tasks, released, CHARACTERS);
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

    /// A stub session at character selection, whose `CharacterList` holds `characters` (the stub's
    /// `[[characters]]` rows), shown: its loading context has ended (ENG-067).
    fn start_at_select(
        fixture: impl FnOnce(&std::path::Path),
        profile: impl FnOnce(&mut cs_profile::MemorySource),
        tasks: Option<crate::tasks::ClientTasks>,
        released: bool,
        characters: &str,
    ) -> Self {
        let mut session = Self::start_at_world_list(fixture, profile, tasks, released, characters);
        session.connect_to_select();
        session.until("select shown", |front, _| {
            front.loading_context() == LoadingContext::Play
        });
        session
    }

    /// Connects from the world list to character selection, until its screen shows.
    fn connect_to_select(&mut self) {
        self.front
            .queue_action(ScreenAction::WorldListConnect { world: 1 });
        self.until("select", |front, _| front.screen() == Screen::CharacterSelect);
    }

    /// As [`Self::start_at_select`], at the world list before connecting.
    fn start_at_world_list(
        fixture: impl FnOnce(&std::path::Path),
        profile: impl FnOnce(&mut cs_profile::MemorySource),
        tasks: Option<crate::tasks::ClientTasks>,
        released: bool,
        characters: &str,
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
        let stub = StubConfig::parse(fixture::stub(characters, "").as_bytes())
            .unwrap()
            .into_port(3, "|")
            .unwrap()
            .with_world_script(script);
        let lose_world = Rc::new(Cell::new(false));
        let inject = Rc::default();
        let inject_front = Rc::default();
        let sent = Rc::default();
        let hold_returns = Rc::default();
        let port = Port {
            stub,
            lose_world: Rc::clone(&lose_world),
            inject: Rc::clone(&inject),
            inject_front: Rc::clone(&inject_front),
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
            inject_front,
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

/// The front's profile with nations 1 and 2 naming no select scene (GST-110 `select_scene` null, MAP-191), and no
/// scene file.
fn without_select_scenes(source: &mut cs_profile::MemorySource) {
    use cs_formats::table::{NoResolver, RowInput, TableBuilder};
    let tables = engine_tables().unwrap();
    let mut nations = TableBuilder::new(tables.get("nations").unwrap());
    for id in [1_u32, 2] {
        nations.push_row(
            RowInput::new(())
                .with("id", id)
                .with("name", "front.fixture.first")
                .with("history", "front.fixture.first")
                .with("king_label", "front.fixture.king"),
        );
    }
    source.insert(
        "tables/nations.cstbl",
        nations.finish(&NoResolver).unwrap().bytes().to_vec(),
    );
    source.remove("profile/front/scenes/fixture.toml");
}

impl Session {
    /// The frame `App::render` draws, without UI: cleared to the front's backdrop, then the scene the host prepares,
    /// if any; its pixels as RGBA.
    fn drawn_pixels(&mut self) -> Vec<[u8; 4]> {
        let (gpu, options, size) = (self.scene.gpu.clone(), self.scene.options, self.scene.size);
        let mut ui = cs_render::ui::UiRenderer::new(&gpu, options).unwrap();
        let prepared = ui
            .prepare_with_textures(size, &cs_ui::draw::UiDrawList::default(), |_| {
                UiTextureView::Pending
            })
            .unwrap();
        let scene = self
            .scene
            .prepare_with_categories(&self.front, false, &prepared)
            .unwrap();
        let [a, r, g, b] = self
            .front
            .backdrop()
            .to_be_bytes()
            .map(|channel| f64::from(channel) / 255.0);
        let mut output = cs_render::OffscreenTarget::with_device(&gpu, size, options).unwrap();
        output
            .render_with_ui(
                options
                    .color_pipeline
                    .decode_clear(cs_render::Color { r, g, b, a }),
                |pass| {
                    if let Some(scene) = scene {
                        scene.present(pass);
                    }
                },
                &prepared,
            )
            .unwrap();
        output.read_back().unwrap().rgba.as_chunks::<4>().0.to_vec()
    }
}

// GST-080, GST-110, MAP-191 (Q-2111): with no nation naming a select scene, the scene host stages none at character
// selection and the frame clears to the default backdrop 0xFF000000 with nothing drawn over it. The character in view
// starts and enters the world, whose zone the frame draws; back at selection the frame is the backdrop again.
#[test]
fn gst_080_q2111_selection_without_a_scene_clears_to_the_backdrop() {
    let backdrop = |pixels: &[[u8; 4]]| pixels.iter().all(|pixel| *pixel == [0, 0, 0, 255]);
    let mut session = Session::start_at_select(|_| {}, without_select_scenes, None, false, CHARACTERS);
    session.until("selection loaded", |front, _| front.state().ui_input_enabled);
    session.frame();
    assert!(session.front.select_camera().is_none());
    assert!(session.scene.select.is_none(), "no select scene is staged");
    assert!(
        backdrop(&session.drawn_pixels()),
        "selection clears to 0xFF000000"
    );

    session.front.queue_action(ScreenAction::SelectStart);
    session.until("the world", |front, scene| {
        front.screen() == Screen::World && scene.zones.entered().is_some()
    });
    session.frame();
    assert!(!backdrop(&session.drawn_pixels()), "the world draws its zone");

    assert!(session.front.dispatch(ScreenAction::ExitMenuOpen));
    assert!(
        session
            .front
            .dispatch(ScreenAction::ExitMenuReturnToCharacterSelect)
    );
    session.until("selection loaded again", |front, _| {
        front.screen() == Screen::CharacterSelect && front.state().ui_input_enabled
    });
    session.frame();
    assert!(session.front.select_camera().is_none());
    assert!(session.scene.select.is_none());
    assert!(session.scene.zones.entered().is_none());
    assert!(
        backdrop(&session.drawn_pixels()),
        "selection clears to 0xFF000000 again, with nothing of the world left"
    );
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
            thin_near: 0.0,
            thin_far: 0.0,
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
        "name = 'test-front'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['stalls_ui']\n",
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
            "name = 'test-front'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['hud']\n",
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
    let mut session = Session::start_at_select(|_| {}, |_| {}, Some(tasks), false, CHARACTERS);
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

/// The entered world's two cloud UV offsets (ENV-043).
fn cloud_offsets(session: &Session) -> [[f64; 2]; 2] {
    session.scene.zones.entered().unwrap().cloud_offsets()
}

/// The time each offset has scrolled for since `from`, as ENV-043 scrolls it: one accumulated time for all four
/// components, each times its UV set's `cloud_scroll` (the synthetic package keeps ENV's default scroll rates).
fn scrolled_for(offsets: [[f64; 2]; 2], from: [[f64; 2]; 2]) -> f64 {
    const SCROLL: [f64; 4] = [0.005, 0.015, 0.015, 0.025];
    let moved = offsets
        .as_flattened()
        .iter()
        .zip(from.as_flattened())
        .map(|(o, f)| o - f);
    let times = moved
        .zip(SCROLL)
        .map(|(moved, scroll)| moved / scroll)
        .collect::<Vec<_>>();
    assert_eq!(times.len(), SCROLL.len(), "every cloud layer scrolls");
    let first = times.first().copied().unwrap_or_default();
    assert!(
        times.iter().all(|time| (time - first).abs() < 1e-6),
        "the offsets did not scroll together from {from:?}: {offsets:?}"
    );
    first
}

// REF-030 `[session.start]` (Q-1880): the replay sets both cloud UV offsets at its t = 0 after however many setup
// frames ran first: the stated `cloud_offset`, or [0, 0, 0, 0] without one; the clouds then scroll from them by
// ENV-043.
#[test]
fn q1880_replay_cloud_offsets_at_t0_do_not_depend_on_the_setup_time() {
    let mut session = Session::in_world();
    for (setup_frames, start) in [(40, [[0.25, 1.5], [3.75, 9.5]]), (7, [[0.0; 2]; 2])] {
        // The setup's frames: the clouds scroll with the frame time while it runs.
        let before = cloud_offsets(&session);
        for _ in 0..setup_frames {
            session.frame();
        }
        let set_up = cloud_offsets(&session);
        assert!(
            scrolled_for(set_up, before) > 0.0,
            "the setup scrolled the clouds"
        );

        // The t = 0 tick: its world update, then the start's offsets, which its frame shows.
        session.frame();
        assert!(session.scene.session_cloud_offsets(start));
        assert_eq!(
            cloud_offsets(&session),
            start,
            "after {setup_frames} setup frames"
        );

        // The next ticks scroll from them, the accumulator having restarted at t = 0.
        let frames = 4;
        for _ in 0..frames {
            session.frame();
        }
        let scrolled = scrolled_for(cloud_offsets(&session), start);
        assert!(
            scrolled > 0.0 && scrolled <= f64::from(frames) * 0.05 + 1e-6,
            "scrolled for {scrolled} s in {frames} frames"
        );
    }
}

/// The front fixture's select scene, with three slots and clips the synthetic hero has.
const SELECT_SCENE: &str = "profile/front/scenes/fixture.toml";

/// Race 1 of the synthetic package, shown in the select scene by the synthetic hero with looks row 1. The names of
/// races 1 and 2 are defined (GST-110), for the fixtures that add race 2.
fn with_select_race(root: &std::path::Path) {
    std::fs::write(
        root.join("tables/races.toml"),
        "[[row]]\nid = 1\nnation = 1\nname = 'race.one'\ndefault_class = 1\nlooks = 1\n\
         select_character = 'characters/hero/hero.cschr'\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join("strings/en")).unwrap();
    std::fs::write(
        root.join("strings/en/race.toml"),
        "'race.one' = 'Race one'\n'race.two' = 'Race two'\n",
    )
    .unwrap();
}

fn with_select_clips(source: &mut cs_profile::MemorySource) {
    let mut scene = String::from("clips = { waiting = 'idle', in_view = 'walk', chosen = 'attack' }\n");
    for index in 0..3 {
        scene.push_str(&format!(
            "[[slots]]\nindex = {index}\nposition = [{index}, 0, 0]\nheading = 0\ncreate_heading = 0\n\
             spot_from = [0, 1, 0]\n"
        ));
    }
    source.insert(SELECT_SCENE, scene);
}

// GST-091, T-GST-10 (engine#121): the select scene builds each listed character from its `CharSummary`: one whose
// summary lists equipment wears it (the blade of slot 0 `right_hand` in its right hand), and one whose summary lists
// none stays in the bare default outfit.
#[test]
fn gst_091_the_select_scene_dresses_each_character_from_its_summary_equipment() {
    const LISTED: &str = r#"
[[characters]]
slot = 0
id = 42
name = "Dressed"
nation = 1
race = 1
class = 1
level = 7
zone = 1
equipment = [[0, 1001], [1, 2001]]
[[characters]]
slot = 1
id = 43
name = "Bare"
nation = 1
race = 1
class = 1
level = 3
zone = 1
"#;
    let mut session = Session::start_at_select(with_select_race, with_select_clips, None, false, LISTED);
    session.until("both slot characters", |_, scene| {
        scene
            .select
            .as_ref()
            .is_some_and(|select| select.character(0).is_some() && select.character(1).is_some())
    });
    let select = session.scene.select.as_ref().unwrap();
    let right = |slot| {
        select
            .character(slot)
            .unwrap()
            .plug_slots()
            .find(|(name, _)| *name == "right")
            .and_then(|(_, plug)| plug.map(|(id, _)| id.to_owned()))
    };
    assert_eq!(right(0).as_deref(), Some("characters/hero/sword.csplug"));
    assert_eq!(right(1), None);
}

/// The select scene's `chosen_blend` for [`with_long_chosen_clip_scene`].
const CHOSEN_BLEND: f64 = 0.6;
/// The seconds [`with_long_chosen_clip`]'s `select_chosen` plays: frames 40 to 112 at 25 per second.
const CHOSEN_SECONDS: f64 = 2.88;

/// The in-view clip [`with_long_chosen_clip`] gives the synthetic hero.
const IN_VIEW: &str = "select_in_view";
/// The chosen clip [`with_long_chosen_clip`] gives the synthetic hero.
const CHOSEN: &str = "select_chosen";

/// [`with_select_race`], with the synthetic hero given two more clips that wrap: [`IN_VIEW`], frames 0 to 120 at 30
/// per second, and [`CHOSEN`], frames 40 to 112 at 25 per second ([`CHOSEN_SECONDS`]), whose frames lie inside the
/// other's.
fn with_long_chosen_clip(root: &std::path::Path) {
    use cs_formats::character::clips::{self, Clip, ClipTable, LoopMode};

    with_select_race(root);
    let path = root.join("characters/hero/hero.csclips");
    let table = clips::parse(&std::fs::read(&path).unwrap()).unwrap();
    let mut list = table.clips().to_vec();
    for (name, start, end, rate) in [(IN_VIEW, 0.0, 120.0, 30.0), (CHOSEN, 40.0, 112.0, 25.0)] {
        let mut clip = Clip::new(name, start, end);
        clip.rate = rate;
        clip.blend_time = 0.25;
        clip.loop_mode = LoopMode::Wrap;
        list.push(clip);
    }
    std::fs::write(&path, ClipTable::new(list).unwrap().to_toml()).unwrap();
}

/// The front fixture's select scene, playing [`with_long_chosen_clip`]'s clips in view and when chosen, blended in
/// over [`CHOSEN_BLEND`].
fn with_long_chosen_clip_scene(source: &mut cs_profile::MemorySource) {
    let mut scene = format!(
        "chosen_blend = {CHOSEN_BLEND}\nfade_per_second = 0.258824\n\
         clips = {{ waiting = 'idle', in_view = '{IN_VIEW}', chosen = '{CHOSEN}' }}\n"
    );
    for index in 0..3 {
        scene.push_str(&format!(
            "[[slots]]\nindex = {index}\nposition = [{index}, 0, 0]\nheading = 0\ncreate_heading = 0\n\
             spot_from = [0, 1, 0]\n"
        ));
    }
    source.insert(SELECT_SCENE, scene);
}

// GST-140, GST-141, GST-093, ANI-004, ANI-005: with this host's select scene, as the app and a replay draw it, the
// hand-over waits for the chosen clip. The chosen character plays `chosen` once from its start, whatever frame and
// loop count its `in_view` clip had reached; the clip's frame stands still while it blends in over `chosen_blend`,
// then plays its 2.88 s, so it has not ended, and the loading screen has not come, before `chosen_blend` + 2.88 s
// after `EnterWorld`. It has ended within two frames of then, the fade near its full alpha, and the loading screen
// comes a frame or two later.
#[test]
fn gst_141_ani_005_the_hand_over_waits_for_the_chosen_clip_played_once_after_its_blend() {
    let mut session = Session::start_at_select(
        with_long_chosen_clip,
        with_long_chosen_clip_scene,
        None,
        false,
        CHARACTERS,
    );
    let playing = |scene: &Scene| {
        let character = scene.select.as_ref()?.character(0)?;
        let clip = character.clips().get(character.main())?.name.clone();
        Some((clip, character.main_frame()))
    };
    // The in-view clip has wrapped once and stands past where the chosen clip's frames end.
    session.until("the in-view clip played for a while", |_, scene| {
        let (clip, (frame, loops)) = playing(scene).unwrap_or_default();
        clip == IN_VIEW && loops >= 1 && frame > 112.0
    });

    session.front.queue_action(ScreenAction::SelectStart);
    session.until("EnterWorld", |front, _| front.handover_alpha().is_some());
    let began = session.front.front_time().now;
    assert_eq!(
        playing(&session.scene),
        Some((CHOSEN.to_owned(), (40.0, 0))),
        "the chosen clip starts at its own start, its loop counter at 0"
    );
    assert!(!session.scene.select.as_ref().unwrap().chosen_clip_ended());

    let played = CHOSEN_BLEND + CHOSEN_SECONDS;
    let step = f64::from(session.front.front_time().dt);
    let mut ended_at = None;
    let mut handed_at = None;
    let mut alpha = 0.0;
    for _ in 0..200 {
        session.frame();
        let elapsed = session.front.front_time().now - began;
        if session.front.screen() != Screen::CharacterSelect {
            handed_at = Some(elapsed);
            break;
        }
        alpha = session.front.handover_alpha().unwrap();
        let ended = session.scene.select.as_ref().unwrap().chosen_clip_ended();
        assert!(
            !ended || elapsed >= played - 1e-9,
            "the chosen clip counts as ended {elapsed} s after EnterWorld, before {played} s"
        );
        if ended && ended_at.is_none() {
            ended_at = Some(elapsed);
        }
    }
    let ended_at = ended_at.expect("the chosen clip never counted as ended");
    assert!(
        ended_at <= played + 2.0 * step + 1e-9,
        "the chosen clip counts as ended only {ended_at} s after EnterWorld"
    );
    let handed_at = handed_at.expect("the loading screen never came");
    assert!(
        handed_at > ended_at && handed_at <= ended_at + 2.0 * step + 1e-9,
        "the loading screen came {handed_at} s after EnterWorld, the chosen clip ended at {ended_at} s"
    );
    assert_eq!(session.front.screen(), Screen::Loading);
    assert!(alpha > 0.85, "the fade had risen to {alpha}");
}

/// REF-035 (Q-1993): the developer facing fit finds, to within its 5° step, the heading an NPC is drawn at. An NPC of
/// [`MERCHANT_TEMPLATE`] stands in view 4 m ahead of the player and 1.5 m to its side, spawned at 68.75° (1.2 CS
/// radians); the frame drawn with it at its own heading is the recording. The fit picks it by its template and place,
/// turns only its drawn heading and draws the same frame again at each step, so the step nearest its heading (70°)
/// matches best; the frame is drawn the same again afterwards.
#[test]
fn q1993_facing_fit_recovers_the_heading_an_npc_is_drawn_at() {
    use crate::capture::session::fit;
    const HEADING: f32 = 1.2;
    let mut session = Session::in_world_from(with_counter_effect, with_merchants);
    let own = session.front.world_entities().unwrap().own_entity().unwrap();
    let ahead = own.motion.displayed.heading;
    let place = own.motion.displayed.position
        + 4.0 * Vec3::new(ahead.sin(), 0.0, ahead.cos())
        + 1.5 * Vec3::new(ahead.cos(), 0.0, -ahead.sin());
    let mut spawn = merchant();
    let ServerMessage::EntitySpawn {
        heading, position, ..
    } = &mut spawn
    else {
        unreachable!()
    };
    (*heading, *position) = (HEADING, place.to_array());
    session.inject.borrow_mut().push_back(spawn);
    session.until("the NPC drawn in view with its look", |front, scene| {
        scene.entity_clips(MERCHANT).is_some()
            && front
                .world_entities()
                .and_then(|store| store.get(MERCHANT))
                .is_some_and(|entity| scene.session_entity_point(entity).is_some())
    });
    let store = session.front.world_entities().unwrap();
    let held = fit::of_template(
        store.entities().map(|entity| {
            let at = entity.motion.displayed.position;
            (entity.id, entity.kind, entity.template, [at.x, at.z])
        }),
        MERCHANT_TEMPLATE,
    );
    assert_eq!(
        fit::pick(MERCHANT_TEMPLATE, &held, Some([place.x, place.z])),
        Ok(MERCHANT)
    );
    let content = Content::open(session._folder.path()).unwrap();
    let gpu = session.scene.gpu.clone();
    // Drawn larger than the session's frames, so that the NPC covers more pixels.
    let size = PixelSize::new(512, 384);
    let mut renderer =
        crate::capture::render::Renderer::new(content, &gpu, &session.front, size, |_| None).unwrap();
    std::mem::swap(&mut *renderer.scene, &mut session.scene);
    renderer.scene.resize(size);
    let time = session.front.front_time().now;
    let recording = renderer
        .frame_with_categories(
            &mut session.front,
            None,
            time,
            time,
            false,
            crate::capture::render::ReportPasses::default(),
        )
        .unwrap()
        .image;
    let swept = fit::sweep(
        &mut session.front,
        &mut renderer,
        MERCHANT,
        time,
        &recording,
        fit::STEP_DEGREES,
    )
    .unwrap()
    .expect("the NPC's draw changes with its heading");
    assert!((swept.drawn - HEADING).abs() < 1e-6, "{}", swept.drawn);
    assert!(swept.repeatable);
    assert!(
        swept.region.width < 512 && swept.region.height < 384,
        "{:?}",
        swept.region
    );
    let ranking = fit::Ranking::of(&swept.scores).unwrap();
    let error = (f64::from(ranking.best.0) - f64::from(HEADING).to_degrees()).abs();
    assert!(error <= 5.0, "{} of {:?}", ranking.line(), swept.scores);
    assert_eq!(ranking.best.0, 70, "{}", ranking.line());
    assert!(ranking.margin().unwrap() > 0.0, "{}", ranking.line());
}

/// Q-2029 (REF-033): one session tick of a replay with `[[npc_pose]]` pins, in the replay's order: the front step,
/// the pins scheduled and applied, the world update, the pins scheduled again on the frames the report now compares
/// (`compared`, by checkpoint and whether the tick's update has run, else the checkpoint's time `nominal` on the
/// replay's clock), the pinned NPCs whose checkpoint is compared at `tick` drawn at their frames, and the notes of the
/// poses they show.
fn pose_tick(
    session: &mut Session,
    poses: &mut crate::capture::session::pose::Poses,
    tick: u64,
    compared: impl Fn(&str, bool) -> Option<u64>,
    nominal: impl Fn(f64) -> Option<u64>,
) -> Vec<String> {
    session.clock.run(&mut session.front);
    poses.schedule(tick, |name| compared(name, false), &nominal);
    poses.apply(&mut session.front).unwrap();
    session.scene.tick(&mut session.front).unwrap();
    poses.schedule(tick, |name| compared(name, true), &nominal);
    let scene = &session.scene;
    let shown = poses.show(tick, session.front.world_entities(), |id| scene.session_main(id));
    for (id, main) in shown {
        session.scene.session_draw_main(id, main).unwrap().unwrap();
    }
    let scene = &session.scene;
    poses.observe(tick, session.front.world_entities(), |id| scene.session_main(id))
}

/// Q-2029 (REF-033): a replay's `[[npc_pose]]` pin holds its NPC's idle on the pinned clip through every loop, with
/// no variant draws, and phases it so that the NPC shows the pinned frame at the checkpoint's tick. Two NPCs of
/// [`MERCHANT_TEMPLATE`] stand near the player; their `idle` binding draws at random among the clips `idle`, `walk`
/// and `upper_wave`. The pins are applied as a replay applies them, before each world update, on the session's clock
/// at 20 ticks a second: the pinned NPC shows `walk` (table clip 1, frames 30 to 60) throughout, and frame 12 of it at
/// the checkpoint's tick, 6 s; the other NPC still draws among the clips.
#[test]
fn q2029_a_pinned_npc_keeps_its_idle_clip_and_shows_its_frame_at_the_checkpoint() {
    use crate::capture::session::pose::{Pin, Poses};
    const OTHER_MERCHANT: u32 = 13;
    const RATE: f64 = 20.0;
    let mut session = Session::in_world_from(with_counter_effect, |source| {
        with_merchants(source);
        source.insert(
            "profile/entities/bindings.toml",
            "[[binding]]\nkind = ['npc']\naction = 'idle'\nclips = ['idle', 'walk', 'upper_wave']\nchoice = 'random'\n",
        );
    });
    let mut other = merchant();
    if let ServerMessage::EntitySpawn { id, position, .. } = &mut other {
        (*id, *position) = (OTHER_MERCHANT, [-2.0, 0.0, 3.0]);
    }
    session.inject.borrow_mut().extend([merchant(), other]);
    let mut poses = Poses::new(
        vec![Pin {
            name: "session.start.npc_pose entry 1 (template 7 at [1, 3])".into(),
            template: MERCHANT_TEMPLATE,
            point: [1.2, 3.1],
            variant: 1,
            frame: 12.0,
            checkpoint: "bought".into(),
            t: 6.0,
        }],
        RATE,
    );
    let mut pinned = Vec::new();
    let mut drawn = std::collections::BTreeSet::new();
    let mut notes = Vec::new();
    for tick in 0..=200_u64 {
        // The report schedules the checkpoint, a still on the session clock, at its time from the start.
        notes.extend(pose_tick(
            &mut session,
            &mut poses,
            tick,
            |_, _| Some(120),
            |t| Some((t * RATE).round() as u64),
        ));
        if let Some(main) = session.scene.session_main(MERCHANT) {
            pinned.push((tick, main.clip, main.frame));
        }
        if let Some(main) = session.scene.session_main(OTHER_MERCHANT) {
            drawn.insert(main.clip);
        }
    }
    assert!(
        pinned.first().is_some_and(|&(tick, _, _)| tick < 20),
        "the pinned NPC's look loads at once: {:?}",
        pinned.first()
    );
    assert!(
        pinned.iter().all(|&(_, clip, _)| clip == 1),
        "the pinned NPC plays `walk` alone: {pinned:?}"
    );
    let at = pinned.iter().find(|&&(tick, _, _)| tick == 120).unwrap();
    assert_eq!(at.2, 42.0, "frame 12 of `walk` at the checkpoint's tick");
    // Half a second on, the clip has played on by 15 frames.
    let later = pinned.iter().find(|&&(tick, _, _)| tick == 130).unwrap();
    assert!((later.2 - 57.0).abs() < 1e-3, "{later:?}");
    assert!(
        drawn.len() > 1,
        "the other NPC draws among its idle clips: {drawn:?}"
    );
    // The replay notes the pose shown at the checkpoint's tick, once.
    assert_eq!(
        notes,
        [format!(
            "session.start.npc_pose entry 1 (template 7 at [1, 3]): NPC {MERCHANT} shows clip 1 of its idle binding \
             (table clip 1, \"walk\") at frame 12 (timeline frame 42) at checkpoint \"bought\" (6 s) (Q-2029)"
        )]
    );
}

/// Q-2029 (REF-033): a pin shows its frame in the frame the report compares at its checkpoint, not at the
/// checkpoint's time on the replay's clock. The checkpoint's time, 6 s, falls on tick 120; the report compares it at
/// tick 121, where an event it is aligned to falls, and learns so only after that tick's world update, as for an event
/// the update itself raises. The NPC shows exactly frame 12 of `walk` (table clip 1, frames 30 to 60, 30 frames a
/// second) in that compared frame, and plays on from it at the clip's rate.
#[test]
fn q2029_a_pin_shows_its_frame_in_the_frame_its_checkpoint_compares() {
    use crate::capture::session::pose::{Pin, Poses};
    const RATE: f64 = 20.0;
    const COMPARED: u64 = 121;
    let mut session = Session::in_world_from(with_counter_effect, |source| {
        with_merchants(source);
        source.insert(
            "profile/entities/bindings.toml",
            "[[binding]]\nkind = ['npc']\naction = 'idle'\nclips = ['idle', 'walk', 'upper_wave']\nchoice = 'random'\n",
        );
    });
    session.inject.borrow_mut().push_back(merchant());
    let mut poses = Poses::new(
        vec![Pin {
            name: "session.start.npc_pose entry 1 (template 7 at [1, 3])".into(),
            template: MERCHANT_TEMPLATE,
            point: [1.2, 3.1],
            variant: 1,
            frame: 12.0,
            checkpoint: "bought".into(),
            t: 6.0,
        }],
        RATE,
    );
    let mut pinned = Vec::new();
    let mut notes = Vec::new();
    for tick in 0..=140_u64 {
        // The report schedules the checkpoint's frame on the tick its event shows, after that tick's update.
        let compared = |name: &str, updated: bool| {
            (name == "bought" && (tick > COMPARED || tick == COMPARED && updated)).then_some(COMPARED)
        };
        notes.extend(pose_tick(&mut session, &mut poses, tick, compared, |t| {
            Some((t * RATE).round() as u64)
        }));
        if let Some(main) = session.scene.session_main(MERCHANT) {
            pinned.push((tick, main.clip, main.frame));
        }
    }
    let at = |wanted: u64| *pinned.iter().find(|&&(tick, _, _)| tick == wanted).unwrap();
    assert!(
        pinned.iter().all(|&(_, clip, _)| clip == 1),
        "the pinned NPC plays `walk` alone: {pinned:?}"
    );
    assert_eq!(
        at(COMPARED),
        (COMPARED, 1, 42.0),
        "frame 12 of `walk` in the compared frame"
    );
    assert_eq!(
        at(COMPARED - 1).2,
        42.0,
        "until the report scheduled the frame, the pin was phased to the checkpoint's time"
    );
    // Half a second on, the clip has played on by 15 frames from the compared frame.
    assert!(
        (at(COMPARED + 10).2 - 57.0).abs() < 1e-3,
        "{:?}",
        at(COMPARED + 10)
    );
    assert_eq!(
        notes,
        [format!(
            "session.start.npc_pose entry 1 (template 7 at [1, 3]): NPC {MERCHANT} shows clip 1 of its idle binding \
             (table clip 1, \"walk\") at frame 12 (timeline frame 42) at checkpoint \"bought\" (6.05 s) (Q-2029)"
        )]
    );
}

/// Q-2029 (REF-035): the developer pose fit finds the idle clip and the whole frame an NPC is drawn at. An NPC of
/// [`MERCHANT_TEMPLATE`] stands in view 4 m ahead of the player; its `idle` binding draws among `idle`, `walk` and
/// `upper_wave`. The recording is the frame drawn with the NPC at frame 12 of `walk` (the binding's clip 1); the fit
/// draws every whole frame of each of the three clips and scores each against it, posing only the NPC, which is drawn
/// as before afterwards. The pose drawn for the recording scores best, clearly ahead of any pose of another clip.
#[test]
fn q2029_pose_fit_recovers_the_idle_clip_and_frame_an_npc_is_drawn_at() {
    use crate::capture::session::{fit, pose};
    let mut session = Session::in_world_from(with_counter_effect, |source| {
        with_merchants(source);
        source.insert(
            "profile/entities/bindings.toml",
            "[[binding]]\nkind = ['npc']\naction = 'idle'\nclips = ['idle', 'walk', 'upper_wave']\nchoice = 'random'\n",
        );
    });
    let own = session.front.world_entities().unwrap().own_entity().unwrap();
    let ahead = own.motion.displayed.heading;
    let place = own.motion.displayed.position + 4.0 * Vec3::new(ahead.sin(), 0.0, ahead.cos());
    let mut spawn = merchant();
    let ServerMessage::EntitySpawn {
        heading, position, ..
    } = &mut spawn
    else {
        unreachable!()
    };
    (*heading, *position) = (ahead + std::f32::consts::FRAC_PI_2, place.to_array());
    session.inject.borrow_mut().push_back(spawn);
    session.until("the NPC drawn in view with its look", |front, scene| {
        scene.entity_clips(MERCHANT).is_some()
            && front
                .world_entities()
                .and_then(|store| store.get(MERCHANT))
                .is_some_and(|entity| scene.session_entity_point(entity).is_some())
    });
    let (table, clips) = session
        .front
        .world_entities()
        .unwrap()
        .idle_clips(MERCHANT)
        .unwrap();
    assert_eq!(clips, [Some(0), Some(1), Some(3)]);
    let all = pose::candidates(&table, &clips);
    assert_eq!(all.len(), 31 + 31 + 26);
    let content = Content::open(session._folder.path()).unwrap();
    let gpu = session.scene.gpu.clone();
    let size = PixelSize::new(512, 384);
    let mut renderer =
        crate::capture::render::Renderer::new(content, &gpu, &session.front, size, |_| None).unwrap();
    std::mem::swap(&mut *renderer.scene, &mut session.scene);
    renderer.scene.resize(size);
    let time = session.front.front_time().now;
    let mut draw = |renderer: &mut crate::capture::render::Renderer| {
        renderer
            .frame_with_categories(
                &mut session.front,
                None,
                time,
                time,
                false,
                crate::capture::render::ReportPasses::default(),
            )
            .unwrap()
            .image
    };
    let own_pose = renderer.scene.session_main(MERCHANT).unwrap();
    let posed = cs_world::animation::Controller {
        clip: 1,
        frame: 42.0,
        previous_frame: 42.0,
        blend: None,
        ..own_pose
    };
    renderer
        .scene
        .session_draw_main(MERCHANT, posed)
        .unwrap()
        .unwrap();
    let recording = draw(&mut renderer);
    renderer
        .scene
        .session_draw_main(MERCHANT, own_pose)
        .unwrap()
        .unwrap();
    let swept = pose::sweep(
        &mut session.front,
        &mut renderer,
        (MERCHANT, &table),
        time,
        &recording,
        &all,
    )
    .unwrap()
    .expect("the NPC's draw changes with its pose");
    assert_eq!(swept.drawn, own_pose);
    assert!(swept.repeatable);
    assert_eq!(renderer.scene.session_main(MERCHANT), Some(own_pose));
    assert!(
        swept.region.width < 512 && swept.region.height < 384,
        "{:?}",
        swept.region
    );
    let ranking = fit::Ranking::of(&swept.scores).unwrap();
    let best = all[ranking.best.0 as usize];
    assert_eq!(
        (best.variant, best.clip, best.frame),
        (1, 1, 12),
        "{}",
        pose::line(ranking, &all)
    );
    assert_eq!(ranking.best.1, 0.0, "{}", pose::line(ranking, &all));
    let (_, _, margin) = pose::other_clip(ranking, &all, &swept.scores).unwrap();
    assert!(margin > 0.0, "{}", pose::line(ranking, &all));
}

/// Q-2023 (REF-030): in a replay on its virtual clock, a texture and a mesh the world asked for without waiting are
/// resident once the replay finishes the world's loads, though nothing else has uploaded them: their workers' results
/// reach the caches there, not at whichever later upload they happened to be ready for.
#[test]
fn ref_q2023_finishing_the_loads_makes_every_requested_texture_and_mesh_resident() {
    use cs_render::{mesh::MeshLoadState, texture::LoadState};

    let mut session = Session::in_world();
    let assets = session.scene.assets.as_mut().unwrap();
    let texture = assets
        .textures
        .load_asset("textures/bc7_nomips.ktx2".parse().unwrap());
    let mesh = assets
        .with_streamed_loads(|assets| assets.load_mesh("meshes/attrs_uv1_color.glb".parse()?))
        .unwrap();
    // The workers have long decoded both; nothing has taken their results yet.
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        (texture.state(), mesh.state()),
        (LoadState::Loading, MeshLoadState::Loading)
    );
    crate::capture::settle_finish_loads(assets).unwrap();
    assert_eq!(
        (texture.state(), mesh.state()),
        (LoadState::Ready, MeshLoadState::Ready)
    );
    assert!(!assets.textures.has_pending_work() && !assets.meshes.has_pending_work());
}

/// [`MERCHANT_TEMPLATE`] in look 3, which no one else wears, whose effect plug turns a textured ring on the ground under it from the look's
/// install, and an NPC template for it.
fn with_ringed_merchant(root: &std::path::Path) {
    use cs_formats::{
        effect::{self, Effect, EffectPart, GroundPart, PartCommon, PartKind},
        mesh::BlendFactor,
    };

    let ring = EffectPart {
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
            spin: [0.0, 3.0, 0.0],
            frame_rate: 3.0,
            frame_flags: 1,
            frames: vec![Some("textures/a4r4g4b4_mips.ktx2".into())],
        },
        kind: PartKind::Ground(GroundPart {
            size: [1.6, 1.6],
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
        parts: vec![ring],
    })
    .unwrap();
    std::fs::create_dir_all(root.join("fx")).unwrap();
    std::fs::write(root.join("fx/ring.cseffect"), bytes).unwrap();
    std::fs::write(
        root.join("fx/ring.csfxplug"),
        "[[entry]]\neffect = 'fx/ring.cseffect'\njoint = 0\n",
    )
    .unwrap();
    let looks = root.join("tables/looks.toml");
    let rows = std::fs::read_to_string(&looks).unwrap().replacen(
        "character = \"looks/3.cschr\"",
        "character = \"looks/3.cschr\"\neffect_plug = \"fx/ring.csfxplug\"",
        1,
    );
    std::fs::write(looks, rows).unwrap();
    std::fs::write(
        root.join("tables/npc_templates.toml"),
        format!("[[row]]\nid = {MERCHANT_TEMPLATE}\nkind = 'npc'\nname = 'fixture.merchant'\nlook = 3\n"),
    )
    .unwrap();
    std::fs::write(
        root.join("tables/npc_combat.toml"),
        format!("[[row]]\nid = {MERCHANT_TEMPLATE}\naggression = 'peaceful'\nhp_max = 10\n"),
    )
    .unwrap();
}

/// Q-2023 (REF-030): a scene settled by step ([`Scene::settle_loads_by_step`]), as a replay on its virtual clock is,
/// leaves no texture or mesh load pending after any world update, and an NPC that comes into view is drawn in its
/// look, its ring effect started, from the next update on, though its load threads stop 300 ms before the loads of a
/// step (many updates of this session): the step boundary waits for its outfit load, and the update that takes the
/// outfit finishes its textures and meshes before the entities look at them.
#[test]
fn ref_q2023_a_settled_scene_draws_a_look_the_update_after_it_is_asked_for() {
    let mut session = Session::start_at_select(with_ringed_merchant, with_merchants, None, false, CHARACTERS);
    session
        .scene
        .settle_loads_held(Duration::from_millis(300))
        .unwrap();
    session.front.queue_action(ScreenAction::SelectStart);
    session.until("the other player in the world", |front, scene| {
        front.screen() == Screen::World
            && scene.zones.entered().is_some()
            && front
                .world_entities()
                .is_some_and(|store| store.get(OTHER).is_some())
    });
    session.inject.borrow_mut().push_back(merchant());
    let mut seen = None;
    let mut drawn = None;
    for frame in 0..40 {
        session.frame();
        let assets = session.scene.assets.as_ref().unwrap();
        assert_eq!(
            (
                assets.textures.has_pending_work(),
                assets.meshes.has_pending_work()
            ),
            (false, false),
            "frame {frame}: texture and mesh work pending after the update"
        );
        if seen.is_none()
            && session
                .front
                .world_entities()
                .is_some_and(|store| store.get(MERCHANT).is_some())
        {
            seen = Some(frame);
        }
        if drawn.is_none() && session.scene.entity_clips(MERCHANT).is_some() {
            drawn = Some(frame);
        }
    }
    let seen = seen.expect("the NPC never came into view");
    assert_eq!(drawn, Some(seen + 1), "the NPC came into view at frame {seen}");
}

/// The front's profile with `render.pixel_center_offset = 0.5` (REN-028).
fn with_half_pixel_shift(source: &mut cs_profile::MemorySource) {
    source.insert(
        cs_profile::MANIFEST_ID,
        "name = 'test-front'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['render']\n",
    );
    source.insert("profile/render.toml", "pixel_center_offset = 0.5\n");
}

/// HUD-014's whole-pixel screen point of `point` through `camera`: x = ⌊(ndc x + 1) × W ÷ 2⌋,
/// y = ⌊(1 − ndc y) × H ÷ 2⌋.
fn floored_pixel(camera: cs_render::shading::Camera, size: PixelSize, point: Vec3) -> [f32; 2] {
    let clip = camera.projection * camera.view * point.extend(1.0);
    let (x, y) = (clip.x / clip.w, clip.y / clip.w);
    [
        ((x + 1.0) * size.width as f32 / 2.0).floor(),
        ((1.0 - y) * size.height as f32 / 2.0).floor(),
    ]
}

// HUD-014, REN-028 (Q-2034): with `render.pixel_center_offset = 0.5`, the world screen's HUD step leaves a view for
// world-space text (plates, balloons, floating numbers) that projects an anchor through the world's view and
// projection without the shift and floors it; the 3D view, and the points a replay presses through the pick (REF-033),
// keep the shift. Anchors are chosen where the half-pixel shift crosses a pixel boundary on both axes.
#[test]
fn hud_014_world_text_anchors_are_projected_without_the_pixel_centre_shift() {
    let mut session = Session::in_world_from(|_| {}, with_half_pixel_shift);
    assert_eq!(
        cs_render::settings::pixel_center_offset(&session.front.content.profile),
        0.5
    );
    let size = session.scene.size;
    let unshifted_profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
    assert_eq!(cs_render::settings::pixel_center_offset(&unshifted_profile), 0.0);
    let marks = session.record_world_steps(move |world, front| {
        let (text, drawn, shifted) = world.frame_views(size, &front.content.profile);
        let (_, _, unshifted) = world.frame_views(size, &unshifted_profile);
        let camera = world.camera();
        let (eye, forward, right, up) = (camera.eye(), camera.forward(), camera.right(), camera.up());
        let anchors = (1..=8)
            .flat_map(|depth| {
                (-6..=6).flat_map(move |across| (-4..=4).map(move |high| (depth, across, high)))
            })
            .map(|(depth, across, high)| {
                eye + forward * (2.0 + depth as f32 * 0.73)
                    + right * (across as f32 * 0.137)
                    + up * (high as f32 * 0.111)
            })
            .collect::<Vec<_>>();
        (text, drawn, shifted, unshifted, anchors)
    });
    session.frame();
    let (_, (text, drawn, shifted, unshifted, anchors)) = marks
        .borrow_mut()
        .drain(..)
        .find(|(step, _)| step == "F6.6")
        .expect("the HUD step ran");
    let text = text.expect("the HUD step left a world-text view");
    let drawn = drawn.expect("the HUD step left a drawn view");
    let (shifted, unshifted) = (shifted.unwrap(), unshifted.unwrap());
    let drawn_3d = cs_render::hud::world_text::View::new(shifted, size);
    let mut crossing = 0;
    for anchor in anchors {
        let expected = floored_pixel(unshifted, size, anchor);
        let as_drawn = floored_pixel(shifted, size, anchor);
        assert_eq!(
            text.project(anchor),
            Some(expected),
            "{anchor}: world text is placed at the floored unshifted projection"
        );
        assert_eq!(
            drawn.project(anchor),
            drawn_3d.project(anchor),
            "{anchor}: a replay's press point keeps the projection as drawn"
        );
        assert_eq!(drawn.project(anchor), Some(as_drawn));
        if expected[0] != as_drawn[0] && expected[1] != as_drawn[1] {
            crossing += 1;
        }
    }
    assert!(
        crossing > 0,
        "no anchor where the half-pixel shift crosses a pixel boundary on both axes"
    );
}

/// Two characters for the select scene's slots 0 and 1: slot 0 wears the blade in its right hand, slot 1 nothing.
const TWO_LISTED: &str = r#"
[[characters]]
slot = 0
id = 42
name = "Dressed"
nation = 1
race = 1
class = 1
level = 7
zone = 1
equipment = [[0, 1001], [1, 2001]]
[[characters]]
slot = 1
id = 43
name = "Bare"
nation = 1
race = 1
class = 1
level = 3
zone = 1
"#;

/// A stub session at the world list with `characters` and the client's worker pool of two workers and asset
/// manager attached as `App` attaches them; then the pool held and character selection entered, its list arrived and
/// its scene loaded behind the character-select context, the slot loads queued behind the hold. Also the sender that
/// releases the hold.
fn pooled_select_held(
    fixture: impl FnOnce(&std::path::Path),
    characters: &str,
) -> (Session, std::sync::mpsc::Sender<()>) {
    let tasks = crate::tasks::ClientTasks::start(
        &cs_engine::tasks::PoolConfig::new(2, 65_536, 512).unwrap(),
        cs_engine::assets::manager::AssetConfig::default(),
    )
    .unwrap();
    let sender = tasks.sender();
    let mut session = Session::start_at_world_list(
        |root| {
            with_select_race(root);
            fixture(root);
        },
        with_select_clips,
        Some(tasks),
        false,
        characters,
    );
    let release = hold_workers(&sender);
    session.connect_to_select();
    for _ in 0..1_000 {
        if session.scene.select.is_some() {
            break;
        }
        session.timed_frame();
    }
    assert!(
        session.scene.select.is_some(),
        "the select scene did not load behind the character-select context"
    );
    session.assert_select_loading();
    (session, release)
}

/// Holds both of the pool's workers, for at most 30 s, until the returned sender is dropped.
fn hold_workers(tasks: &cs_engine::tasks::TaskSender) -> std::sync::mpsc::Sender<()> {
    use std::sync::{Mutex, mpsc};

    use cs_engine::tasks::{Next, Owner, Stage, Task, TaskClass};

    let (release, wait) = mpsc::channel::<()>();
    let wait = Arc::new(Mutex::new(wait));
    let (started, running) = mpsc::channel();
    for _ in 0..2 {
        let (wait, started) = (Arc::clone(&wait), started.clone());
        let stage = Stage::new(move || {
            started.send(()).unwrap();
            let _ = wait.lock().unwrap().recv_timeout(Duration::from_secs(30));
            Next::done(())
        });
        let task = Task::new(Owner("test hold"), TaskClass::Blocking, "hold", stage).detached();
        tasks.submit(task).unwrap();
    }
    for _ in 0..2 {
        running.recv_timeout(Duration::from_secs(30)).unwrap();
    }
    release
}

impl Session {
    /// One host frame, which must not wait.
    fn timed_frame(&mut self) {
        let started = std::time::Instant::now();
        self.frame();
        let took = started.elapsed();
        assert!(took < Duration::from_secs(5), "the frame waited {took:?}");
    }

    /// The character-select context still loading: its loading screen draws, not the select scene.
    fn assert_select_loading(&mut self) {
        assert_eq!(
            self.front.loading_context(),
            LoadingContext::SelectBlack,
            "the character-select context ended"
        );
        assert!(!self.draws_scene(), "the select scene was drawn");
    }

    /// Whether the host prepares a scene to draw this frame (`App::render`).
    fn draws_scene(&mut self) -> bool {
        let (gpu, options, size) = (self.scene.gpu.clone(), self.scene.options, self.scene.size);
        let mut ui = cs_render::ui::UiRenderer::new(&gpu, options).unwrap();
        let prepared = ui
            .prepare_with_textures(size, &cs_ui::draw::UiDrawList::default(), |_| {
                UiTextureView::Pending
            })
            .unwrap();
        self.scene
            .prepare_with_categories(&self.front, false, &prepared)
            .unwrap()
            .is_some()
    }

    /// Frames, none waiting, until the character-select context ends; then the select scene is shown, with a model
    /// in each of `built` and none in `empty`, on that first frame.
    fn until_select_shown(&mut self, built: &[u8], empty: &[u8]) {
        for _ in 0..1_000 {
            if self.front.loading_context() == LoadingContext::Play {
                break;
            }
            self.timed_frame();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(
            self.front.loading_context(),
            LoadingContext::Play,
            "the character-select context never ended"
        );
        let select = self.scene.select.as_ref().unwrap();
        for slot in built {
            assert!(select.character(*slot).is_some(), "slot {slot} was shown unbuilt");
            assert!(
                select.slot_failed_pieces(*slot).is_some(),
                "slot {slot} was shown with its textures or plug meshes still loading"
            );
        }
        for slot in empty {
            assert!(select.character(*slot).is_none(), "slot {slot} has a model");
        }
        assert!(
            !select.effect_table_loading(),
            "the select scene was shown with its effect table still loading"
        );
        assert!(self.draws_scene(), "the select scene is not drawn");
    }
}

/// The right hand plug of the select scene's slot `slot`.
fn right_plug(scene: &Scene, slot: u8) -> Option<String> {
    scene
        .select
        .as_ref()?
        .character(slot)?
        .plug_slots()
        .find(|(name, _)| *name == "right")
        .and_then(|(_, plug)| plug.map(|(id, _)| id.to_owned()))
}

/// ENG-041, ENG-067, ENG-070, GST-091 (Q-2154): with the client's worker pool the select scene's slot models are
/// read on the pool as `blocking` tasks (the tables, then each model), never on the frame thread. The character-select
/// context waits for them, not the frame: while they load its loading screen keeps drawing, frames keep running and
/// the scene is not shown; it shows with every slot built, each dressed by its summary.
#[test]
fn eng_041_eng_067_with_the_pool_the_select_scene_shows_once_every_slot_read_off_the_frame_thread_is_built() {
    let (mut session, release) = pooled_select_held(|_| {}, TWO_LISTED);
    for _ in 0..5 {
        session.timed_frame();
        session.assert_select_loading();
    }
    let select = session.scene.select.as_ref().unwrap();
    assert!(
        select.character(0).is_none() && select.character(1).is_none(),
        "a slot showed a model before it was read"
    );
    assert!(session.scene.slot_models.log.threads().is_empty());

    // The reads run; their textures and plug meshes, requested once the models are built (from the frame after the
    // reads started), are held in turn.
    drop(release);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while session.scene.slot_models.reading() < 2 {
        assert!(
            std::time::Instant::now() < deadline,
            "the slot reads did not start"
        );
        session.timed_frame();
        std::thread::sleep(Duration::from_millis(2));
    }
    while session.scene.slot_models.log.threads().len() < 3 {
        assert!(std::time::Instant::now() < deadline, "the slot reads did not run");
        std::thread::sleep(Duration::from_millis(2));
    }
    let release = hold_workers(&session.tasks.as_ref().unwrap().sender());
    for _ in 0..5 {
        session.timed_frame();
        session.assert_select_loading();
    }
    assert_eq!(
        session.scene.slot_models.staged(),
        2,
        "the slot model reads were not built"
    );
    let select = session.scene.select.as_ref().unwrap();
    assert!(
        select.character(0).is_none() && select.character(1).is_none(),
        "a slot model was shown before its textures and plug meshes finished"
    );

    drop(release);
    session.until_select_shown(&[0, 1], &[]);
    assert_eq!(
        right_plug(&session.scene, 0).as_deref(),
        Some("characters/hero/sword.csplug")
    );
    assert_eq!(right_plug(&session.scene, 1), None);
    let threads = session.scene.slot_models.log.threads();
    assert_eq!(threads.len(), 3, "the tables and two models: {threads:?}");
    assert!(
        threads.iter().all(|thread| thread.starts_with("cs-worker-")),
        "loads ran on {threads:?}"
    );
    let classes = session.scene.slot_models.log.classes();
    assert!(
        classes.iter().all(|class| *class == TaskClass::Blocking),
        "loads ran as {classes:?}"
    );
}

/// One character, whose race names no select character: the select scene has no slot model to build.
const UNSHOWN: &str = r#"
[[characters]]
slot = 0
id = 44
name = "Unshown"
nation = 1
race = 2
class = 1
level = 2
zone = 1
"#;

/// ENG-067 (Q-2154): the select scene's effect table, read on the pool as a `blocking` task, is waited for by the
/// character-select context with its slot characters: with none to build, the scene still shows only once the table
/// has loaded.
#[test]
fn eng_067_with_the_pool_the_character_select_context_waits_for_the_select_scenes_effect_table() {
    let (mut session, release) = pooled_select_held(
        |root| {
            std::fs::write(
                root.join("tables/races.toml"),
                "[[row]]\nid = 1\nnation = 1\nname = 'race.one'\ndefault_class = 1\nlooks = 1\n\
                 select_character = 'characters/hero/hero.cschr'\n\
                 [[row]]\nid = 2\nnation = 1\nname = 'race.two'\ndefault_class = 1\nlooks = 1\n",
            )
            .unwrap();
        },
        UNSHOWN,
    );
    for _ in 0..5 {
        session.timed_frame();
        session.assert_select_loading();
    }
    assert!(session.scene.select.as_ref().unwrap().effect_table_loading());

    drop(release);
    session.until_select_shown(&[], &[0]);
    assert!(session.scene.slot_models.log.threads().is_empty());
}

/// ENG-056, GST-091 (Q-2154): a slot whose model fails to load is left without one, with a warning: the
/// character-select context still ends, and the scene shows with the other slots built.
#[test]
fn eng_067_gst_091_a_slot_model_that_fails_leaves_its_slot_empty_and_the_scene_still_shows() {
    let (mut session, release) = pooled_select_held(
        |root| {
            // Race 2's select character passes the load-time checks (a character asset whose clips the scene's
            // names are in, Q-2250), but its skeleton is missing, so its slot model fails on the worker.
            let hero = std::fs::read(root.join("characters/hero/hero.cschr")).unwrap();
            let mut broken = cs_formats::character::descriptor::parse(&hero).unwrap();
            broken.skeleton = "characters/hero/missing.csskel".into();
            std::fs::write(root.join("characters/hero/broken.cschr"), broken.to_toml()).unwrap();
            std::fs::write(
                root.join("tables/races.toml"),
                "[[row]]\nid = 1\nnation = 1\nname = 'race.one'\ndefault_class = 1\nlooks = 1\n\
             select_character = 'characters/hero/hero.cschr'\n\
             [[row]]\nid = 2\nnation = 1\nname = 'race.two'\ndefault_class = 1\nlooks = 1\n\
             select_character = 'characters/hero/broken.cschr'\n",
            )
            .unwrap();
        },
        TWO_LISTED,
    );
    let mut slots = session.scene.slots.clone();
    slots[1].as_mut().unwrap().race = 2;
    session
        .inject_front
        .borrow_mut()
        .push_back(crate::front::messages::ServerMessage::CharacterList {
            slots: slots.clone(),
            last_winner: 0,
        });
    for _ in 0..400 {
        if session.scene.slots == slots {
            break;
        }
        session.timed_frame();
    }
    assert_eq!(
        session.scene.slots, slots,
        "the list with the failing slot did not arrive"
    );
    session.assert_select_loading();

    drop(release);
    session.until_select_shown(&[0], &[1]);
    assert_eq!(session.scene.slot_models.log.threads().len(), 3);
}

/// ENG-046, GST-091: a newer character list makes the scene again and drops the older list's slot loads, which
/// cancels those still queued: they never run, and the slots show the newer list's characters.
#[test]
fn eng_046_gst_091_a_newer_character_list_cancels_the_older_lists_slot_loads() {
    use crate::front::messages::EquippedItem;

    let (mut session, release) = pooled_select_held(|_| {}, TWO_LISTED);
    let older = session.scene.slot_models.log.clone();
    let mut slots = session.scene.slots.clone();
    let newer = slots[1].as_mut().unwrap();
    newer.equipment = vec![EquippedItem { slot: 0, item: 1001 }];
    slots[0] = None;
    session
        .inject_front
        .borrow_mut()
        .push_back(crate::front::messages::ServerMessage::CharacterList {
            slots: slots.clone(),
            last_winner: 0,
        });
    for _ in 0..400 {
        if session.scene.slots == slots {
            break;
        }
        session.timed_frame();
    }
    assert_eq!(session.scene.slots, slots, "the newer list did not arrive");
    session.assert_select_loading();

    drop(release);
    session.until_select_shown(&[1], &[0]);
    assert_eq!(
        right_plug(&session.scene, 1).as_deref(),
        Some("characters/hero/sword.csplug")
    );
    assert!(
        older.threads().is_empty(),
        "the older list's loads ran: {:?}",
        older.threads()
    );
    assert_eq!(session.scene.slot_models.log.threads().len(), 2);
}

/// Each of the select scene's three slots' shown model, by identity.
fn shown_models(scene: &Scene) -> Vec<Option<*const cs_engine::scene::Character>> {
    let select = scene.select.as_ref().unwrap();
    (0..3)
        .map(|slot| select.character(slot).map(std::ptr::from_ref))
        .collect()
}

impl Session {
    /// Sends the front a newer `CharacterList` of `slots`, and runs frames until the scene has it.
    fn receive_list(&mut self, slots: &[Option<CharacterSummary>]) {
        self.inject_front
            .borrow_mut()
            .push_back(crate::front::messages::ServerMessage::CharacterList {
                slots: slots.to_vec(),
                last_winner: 0,
            });
        for _ in 0..400 {
            if self.scene.slots == slots {
                return;
            }
            self.timed_frame();
        }
        panic!("the newer list did not arrive");
    }

    /// Frames, none waiting, the select scene shown with `models` throughout.
    fn assert_slots_kept(&mut self, models: &[Option<*const cs_engine::scene::Character>]) {
        for frame in 0..5 {
            self.timed_frame();
            assert_eq!(
                self.front.loading_context(),
                LoadingContext::Play,
                "frame {frame}"
            );
            assert!(self.draws_scene(), "frame {frame}: the select scene is not drawn");
            assert_eq!(
                shown_models(&self.scene),
                models,
                "frame {frame}: the shown slots changed before every new slot was built (loads ran on {:?}, {} staged)",
                self.scene.slot_models.log.threads(),
                self.scene.slot_models.staged(),
            );
        }
    }

    /// Frames, none waiting, until the select scene's slots change from `old`; then, on that frame, the slots of
    /// `slots` all show new models, finished, and the others none.
    fn until_slots_swap(
        &mut self,
        old: &[Option<*const cs_engine::scene::Character>],
        slots: &[Option<CharacterSummary>],
    ) {
        for _ in 0..1_000 {
            if shown_models(&self.scene) != old {
                break;
            }
            self.timed_frame();
            std::thread::sleep(Duration::from_millis(2));
        }
        let shown = shown_models(&self.scene);
        let select = self.scene.select.as_ref().unwrap();
        for (slot, ((model, listed), old)) in (0_u8..).zip(shown.iter().zip(slots).zip(old)) {
            if listed.is_some() {
                assert!(
                    model.is_some() && model != old,
                    "slot {slot} did not change with the others"
                );
                assert!(
                    select.slot_failed_pieces(slot).is_some(),
                    "slot {slot} was shown with its textures or plug meshes still loading"
                );
            } else {
                assert!(model.is_none(), "slot {slot} kept a model");
            }
        }
    }
}

/// The newer list of the in-place swap tests: slot 0 bare, slot 1 wearing the blade, slot 2 a new character wearing
/// it too.
fn newer_list(slots: &[Option<CharacterSummary>]) -> Vec<Option<CharacterSummary>> {
    use crate::front::messages::EquippedItem;

    let mut slots = slots.to_vec();
    let slot = |index: usize| slots.get(index).cloned().flatten().unwrap();
    let mut bare = slot(0);
    bare.equipment.clear();
    let mut armed = slot(1);
    armed.equipment = vec![EquippedItem { slot: 0, item: 1001 }];
    let mut created = armed.clone();
    created.id = 45;
    created.name = "Created".into();
    for (index, character) in [bare, armed, created].into_iter().enumerate() {
        *slots.get_mut(index).unwrap() = Some(character);
    }
    slots
}

/// ENG-067, ENG-071 (Q-2161): a newer character list while the select scene shows builds in place, with no loading
/// screen: frames keep running and the shown slot models stay drawn, no new one appearing, while the new models are
/// read, and while one of them is still being read when the others are built; then every new model shows on the same
/// frame.
#[test]
fn eng_067_a_newer_list_while_select_shows_keeps_its_slots_until_every_new_slot_is_built_then_swaps_them_at_once()
 {
    let (mut session, release) = pooled_select_held(|_| {}, TWO_LISTED);
    drop(release);
    session.until_select_shown(&[0, 1], &[]);
    let old = shown_models(&session.scene);
    let sender = session.tasks.as_ref().unwrap().sender();

    // The newer list's tables and model reads are held.
    let release = hold_workers(&sender);
    let slots = newer_list(&session.scene.slots);
    session.receive_list(&slots);
    session.assert_slots_kept(&old);
    assert!(session.scene.slot_models.log.threads().is_empty());

    // Then slot 2's read is slow: slots 0 and 1 are built and finished, and still not shown.
    let open = session.scene.slot_models.gate_slot(2);
    drop(release);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while session.scene.slot_models.staged() < 2 {
        assert!(
            std::time::Instant::now() < deadline,
            "slots 0 and 1 were not built"
        );
        session.timed_frame();
        assert_eq!(shown_models(&session.scene), old, "a new slot showed on its own");
        std::thread::sleep(Duration::from_millis(2));
    }
    session.assert_slots_kept(&old);
    let select = session.scene.select.as_ref().unwrap();
    assert_eq!(
        right_plug(&session.scene, 0).as_deref(),
        Some("characters/hero/sword.csplug")
    );
    assert!(select.character(2).is_none());

    drop(open);
    session.until_slots_swap(&old, &slots);
    assert_eq!(right_plug(&session.scene, 0), None);
    for slot in [1, 2] {
        assert_eq!(
            right_plug(&session.scene, slot).as_deref(),
            Some("characters/hero/sword.csplug")
        );
    }
    assert_eq!(session.scene.slot_models.log.threads().len(), 4);
}

/// ENG-046, ENG-067 (Q-2161): a still newer list while a newer one's slot models load drops those loads, which cancels
/// them, and starts over: the shown slots stay until the still newer list's models are all built, then swap at once.
#[test]
fn eng_046_eng_067_a_still_newer_list_cancels_the_pending_slot_loads_and_the_shown_slots_stay() {
    let (mut session, release) = pooled_select_held(|_| {}, TWO_LISTED);
    drop(release);
    session.until_select_shown(&[0, 1], &[]);
    let old = shown_models(&session.scene);
    let sender = session.tasks.as_ref().unwrap().sender();

    let release = hold_workers(&sender);
    let newer = newer_list(&session.scene.slots);
    session.receive_list(&newer);
    let pending = session.scene.slot_models.log.clone();
    let mut still_newer = newer.clone();
    *still_newer.get_mut(2).unwrap() = None;
    session.receive_list(&still_newer);
    session.assert_slots_kept(&old);

    drop(release);
    session.until_slots_swap(&old, &still_newer);
    assert!(
        pending.threads().is_empty(),
        "the newer list's loads ran: {:?}",
        pending.threads()
    );
    assert_eq!(session.scene.slot_models.log.threads().len(), 3);
    assert_eq!(right_plug(&session.scene, 0), None);
    assert_eq!(
        right_plug(&session.scene, 1).as_deref(),
        Some("characters/hero/sword.csplug")
    );
}

/// GST-040A: a solid white texture for the login scene's image.
const LOGIN_TEXTURE: &str = "textures/login_moon.ktx2";

fn with_login_texture(root: &std::path::Path) {
    std::fs::write(root.join(LOGIN_TEXTURE), solid_texture(64, 48, [255; 4])).unwrap();
}

/// An opaque RGBA8 texture of `width` × `height` texels, each `rgba`.
fn solid_texture(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
    use cs_formats::texture::{
        self, AlphaHint, ColorSpace, Metadata, Payload, PixelFormat, Supercompression, TextureInfo,
        TextureShape, WriteTexture,
    };
    let pixels = rgba.repeat(width as usize * height as usize);
    texture::write(&WriteTexture {
        info: TextureInfo {
            width,
            height,
            shape: TextureShape::D2,
            payload: Payload::Native(PixelFormat::Rgba8),
            color_space: ColorSpace::Srgb,
            color_primaries: 1,
            premultiplied_alpha: false,
            metadata: Metadata {
                alpha: Some(AlphaHint::Opaque),
                ..Metadata::default()
            },
        },
        supercompression: Supercompression::None,
        levels: &[pixels.as_slice()],
        global_data: &[],
    })
    .unwrap()
}

/// GST-040A: the front's login scene `intro`: a black backdrop, a fixed view of the synthetic hero walking at the
/// origin, and the white image at the top-left corner at twice its size.
fn with_login_scene(source: &mut cs_profile::MemorySource) {
    source.insert(
        cs_profile::engine::front::FRONT_FILE,
        format!("login.scene = 'intro'\n{}", fixture::FRONT),
    );
    source.insert(
        "profile/front/scenes/intro.toml",
        format!(
            "
            backdrop = 0xFF000000
            view = {{ eye = [0, 1, 4], at = [0, 1, 0] }}
            lights = [{{ kind = 'directional', direction = [0, -1, -1], diffuse = [1, 1, 1, 1], ambient = [0.5, 0.5, 0.5, 1] }}]
            images = [{{ texture = '{LOGIN_TEXTURE}', at = [0, 0], scale = 2 }}]
            figures = [{{ model = 'characters/hero/hero.cschr', clip = 'walk' }}]
            "
        ),
    );
}

// GST-040A: with `front.login.scene` the scene host draws the login scene behind the login screen's windows from the
// first frame: the image covers (0, 0) to (64 · 128 ÷ 1024 · 2, 48 · 96 ÷ 768 · 2) in its texture's colour and the
// figure is drawn and plays its clip. Without it the host stages nothing and the frame is the backdrop, as before.
#[test]
fn gst_040a_the_login_screen_draws_its_scene_behind_the_windows_and_none_without_one() {
    let mut session =
        Session::start_at_world_list(with_login_texture, with_login_scene, None, false, CHARACTERS);
    assert_eq!(session.front.screen(), Screen::Login);
    assert!(session.front.login_camera().is_some());
    session.frame();
    let scene = session.scene.login.as_ref().expect("the login scene is staged");
    let start = scene.figure(0).expect("the figure is loaded").frame();
    let pixels = session.drawn_pixels();
    let pixel = |x: usize, y: usize| pixels[y * 128 + x];
    for y in 0..24 {
        for x in 0..32 {
            let inside = x < 16 && y < 12;
            assert_eq!(
                pixel(x, y),
                if inside { [255; 4] } else { [0, 0, 0, 255] },
                "({x}, {y})"
            );
        }
    }
    let lit = pixels
        .iter()
        .enumerate()
        .filter(|(i, pixel)| (i % 128 >= 32 || i / 128 >= 24) && **pixel != [0, 0, 0, 255])
        .count();
    assert!(lit > 0, "the figure is drawn");
    session.frame();
    session.frame();
    let scene = session.scene.login.as_ref().unwrap();
    assert!(
        scene.figure(0).unwrap().frame() > start,
        "the figure's clip advances"
    );

    let mut session = Session::start_at_world_list(with_login_texture, |_| {}, None, false, CHARACTERS);
    assert_eq!(session.front.screen(), Screen::Login);
    session.frame();
    assert!(session.front.login_camera().is_none());
    assert!(session.scene.login.is_none(), "no login scene is staged");
    assert!(
        session
            .drawn_pixels()
            .iter()
            .all(|pixel| *pixel == [0, 0, 0, 255]),
        "the frame is the login screen's backdrop 0xFF000000, as before"
    );
}

/// GST-114A: the front's profile with create as its own screen: a 100 × 80 `character_create` window whose `model`
/// area is `preview_area`, race 1 of nation 1 in look 1 (the synthetic package's character) with class 1 and a creation
/// row for the pair.
fn create_screen(source: &mut cs_profile::MemorySource) {
    use cs_formats::{
        layout::{self, Layout, LayoutNode, NodeKind},
        table::{NoResolver, RowInput, TableBuilder},
    };
    let node = |id: &str, rect, kind| LayoutNode {
        id: id.to_owned(),
        rect,
        kind,
        drag: None,
        role: 0,
        tooltip: None,
        sounds: Default::default(),
        resident: Default::default(),
        hidden: false,
        children: Vec::new(),
    };
    let button = |id: &str, rect| {
        node(
            id,
            rect,
            NodeKind::Button {
                mode: Default::default(),
                hit: None,
            },
        )
    };
    let window = |id: &str, rect, children| LayoutNode {
        children,
        ..node(id, rect, NodeKind::Window { styles: vec![] })
    };
    let layout = Layout {
        format: layout::FORMAT_VERSION,
        design_size: [1024, 768],
        root: window(
            "root",
            [0, 0, 100, 80],
            vec![
                node(
                    "model",
                    CREATE_MODEL,
                    NodeKind::Area {
                        area_kind: layout::AreaKind::Number(0),
                    },
                ),
                window(
                    "races",
                    [62, 0, 100, 80],
                    vec![
                        button("race_1", [64, 2, 98, 20]),
                        button("cancel", [64, 60, 98, 78]),
                    ],
                ),
            ],
        ),
    };
    source.insert("ui/create-screen.cslayout", layout::write(&layout).unwrap());
    source.insert(
        "profile/ui/windows.toml",
        "[exit_menu]\n[character_create]\nlayout = 'ui/create-screen.cslayout'\nplace = 'full_viewport'\n",
    );
    source.insert(
        "profile/ui/screens.toml",
        "[character_create]\npreview_area = 'model'\n",
    );
    source.insert(
        cs_profile::engine::front::FRONT_FILE,
        format!("{}\n[create]\nform = 'screen'\n", fixture::FRONT),
    );
    let tables = engine_tables().unwrap();
    let mut table = |name: &str, row: RowInput<()>| {
        let mut builder = TableBuilder::new(tables.get(name).unwrap());
        assert!(builder.push_row(row));
        source.insert(
            format!("tables/{name}.cstbl"),
            builder.finish(&NoResolver).unwrap().bytes().to_vec(),
        );
    };
    // The front's own looks row; the scene dresses the model by the package's.
    table(
        "looks",
        RowInput::new(())
            .with("id", 1_u32)
            .with("character", "looks/1.cschr"),
    );
    table(
        "races",
        RowInput::new(())
            .with("id", 1_u16)
            .with("nation", 1_u8)
            .with("name", "front.fixture.first")
            .with("default_class", 1_u16)
            .with("looks", 1_u32),
    );
    table(
        "classes",
        RowInput::new(())
            .with("id", 1_u16)
            .with("name", "front.fixture.first")
            .with("create_slot", 1_u8),
    );
    table(
        "creation",
        RowInput::new(())
            .with("id", 1_u32)
            .with("race", 1_u16)
            .with("class", 1_u16)
            .with("base", Vec::<i32>::new())
            .with("points", 0_u16)
            .with("right_hand", 0_u32)
            .with("left_hand", 0_u32)
            .with("parts", Vec::<u32>::new()),
    );
}

/// GST-114A: the create layout's `preview_area`, before the window is centred.
const CREATE_MODEL: cs_formats::layout::Rect = [10, 10, 60, 70];

impl Session {
    /// The frame `App::render` draws, with the front's UI and its dynamic textures: its pixels as RGBA, and whether the
    /// host prepared a scene behind the UI.
    fn drawn_frame(&mut self) -> (Vec<[u8; 4]>, bool) {
        let (gpu, options, size) = (self.scene.gpu.clone(), self.scene.options, self.scene.size);
        let mut draw = cs_ui::draw::UiDrawList::default();
        self.front.draw_ui(&mut draw);
        self.scene.prepare_dynamic_ui(&self.front, &mut draw).unwrap();
        let mut ui = cs_render::ui::UiRenderer::new(&gpu, options).unwrap();
        let scene = &self.scene;
        let prepared = ui
            .prepare_with_textures(size, &draw, |id| {
                scene.dynamic_ui_view(id).unwrap_or(UiTextureView::Pending)
            })
            .unwrap();
        let scene = self
            .scene
            .prepare_with_categories(&self.front, false, &prepared)
            .unwrap();
        let drew_scene = scene.is_some();
        let mut output = cs_render::OffscreenTarget::with_device(&gpu, size, options).unwrap();
        output
            .render_with_ui(
                options.color_pipeline.decode_clear(cs_render::Color::BLACK),
                |pass| {
                    if let Some(scene) = scene {
                        scene.present(pass);
                    }
                },
                &prepared,
            )
            .unwrap();
        (
            output.read_back().unwrap().rgba.as_chunks::<4>().0.to_vec(),
            drew_scene,
        )
    }
}

// GST-114A (Q-2272): the create screen's model needs nothing of the select scene. With no nation naming one, character
// selection stages no scene of its own and draws none, yet after a race is chosen the create screen draws the race's
// model inside its `preview_area`, at its own origin.
#[test]
fn gst_114a_q2272_the_create_screen_draws_its_model_with_no_select_scene() {
    let profile = |source: &mut cs_profile::MemorySource| {
        use cs_formats::table::{NoResolver, RowInput, TableBuilder};
        create_screen(source);
        without_select_scenes(source);
        // One nation, as `create_screen`'s, so the new account goes straight to character selection.
        let tables = engine_tables().unwrap();
        let mut nations = TableBuilder::new(tables.get("nations").unwrap());
        nations.push_row(
            RowInput::new(())
                .with("id", 1_u32)
                .with("name", "front.fixture.first")
                .with("history", "front.fixture.first")
                .with("king_label", "front.fixture.king"),
        );
        source.insert(
            "tables/nations.cstbl",
            nations.finish(&NoResolver).unwrap().bytes().to_vec(),
        );
    };
    let mut session = Session::start_at_select(|_| {}, profile, None, false, "");
    session.until("selection loaded", |front, _| front.state().ui_input_enabled);
    session
        .front
        .resize_ui([128, 96], cs_ui::placement::UiScale::default());
    session.frame();
    assert!(session.front.select_camera().is_none());
    let (pixels, drew_scene) = session.drawn_frame();
    assert!(!drew_scene, "no select scene draws");
    let black = [0, 0, 0, 255];
    assert!(pixels.iter().all(|pixel| *pixel == black));

    session.front.queue_action(ScreenAction::SelectCreate);
    session.until("create", |front, _| front.create_screen_open());
    session
        .front
        .queue_action(ScreenAction::CreateChooseRace { race: 1 });
    session.frame();
    session.frame();
    assert!(session.front.create_screen_preview().is_some());
    let [l, t, r, b] = CREATE_MODEL;
    let area = [l + 14, t + 8, r + 14, b + 8];
    let inside = |index: usize| {
        let (x, y) = ((index % 128) as i32, (index / 128) as i32);
        (area[0]..area[2]).contains(&x) && (area[1]..area[3]).contains(&y)
    };
    let (pixels, drew_scene) = session.drawn_frame();
    assert!(!drew_scene, "the stand-in scene is never drawn");
    let drawn: Vec<_> = pixels
        .iter()
        .enumerate()
        .filter(|(_, pixel)| **pixel != black)
        .map(|(index, _)| index)
        .collect();
    assert!(
        drawn.len() > 50,
        "the model fills part of its area: {} pixels",
        drawn.len()
    );
    assert!(
        drawn.iter().all(|&index| inside(index)),
        "nothing outside the area: {:?}",
        drawn.iter().find(|&&index| !inside(index))
    );
}

// GST-114A, GST-120, IWN-023: the create screen draws no scene: the frame is black but for the window, whose
// `preview_area` shows nothing before a race is chosen and then the chosen race's model, drawn into the area alone.
#[test]
fn gst_114a_the_create_screen_draws_the_chosen_race_in_its_preview_area_and_no_scene() {
    let mut session = Session::start_at_select(|_| {}, create_screen, None, false, "");
    session.until("selection loaded", |front, _| front.state().ui_input_enabled);
    session
        .front
        .resize_ui([128, 96], cs_ui::placement::UiScale::default());
    session.frame();
    let (_, drew_scene) = session.drawn_frame();
    assert!(drew_scene, "character select draws its scene");
    session.front.queue_action(ScreenAction::SelectCreate);
    session.until("create", |front, _| front.create_screen_open());
    session.frame();
    // The 100 × 80 window centred in 128 × 96: its area at (14, 8) + the layout's.
    let [l, t, r, b] = CREATE_MODEL;
    let area = [l + 14, t + 8, r + 14, b + 8];
    let inside = |index: usize| {
        let (x, y) = ((index % 128) as i32, (index / 128) as i32);
        (area[0]..area[2]).contains(&x) && (area[1]..area[3]).contains(&y)
    };
    let black = [0, 0, 0, 255];
    let (pixels, drew_scene) = session.drawn_frame();
    assert!(!drew_scene, "the create screen draws no scene");
    assert!(
        pixels.iter().all(|pixel| *pixel == black),
        "nothing before a race is chosen"
    );

    session
        .front
        .queue_action(ScreenAction::CreateChooseRace { race: 1 });
    session.frame();
    session.frame();
    assert!(session.front.create_screen_preview().is_some());
    let (pixels, drew_scene) = session.drawn_frame();
    assert!(!drew_scene);
    let drawn: Vec<_> = pixels
        .iter()
        .enumerate()
        .filter(|(_, pixel)| **pixel != black)
        .map(|(index, _)| index)
        .collect();
    assert!(
        drawn.len() > 50,
        "the model fills part of its area: {} pixels",
        drawn.len()
    );
    assert!(
        drawn.iter().all(|&index| inside(index)),
        "nothing outside the area: {:?}",
        drawn.iter().find(|&&index| !inside(index))
    );

    session.front.queue_action(ScreenAction::CreateCancel);
    session.frame();
    assert!(!session.front.create_screen_open());
    let (_, drew_scene) = session.drawn_frame();
    assert!(drew_scene, "back at character select the scene draws again");
}

/// BLC-042: the backdrop story scene 24 assigns, solid red, and the `story_top` layout's own image, solid blue.
const STORY_BACKDROP: &str = "ui/story/backdrop.ktx2";
const STORY_LAYOUT_IMAGE: &str = "ui/story/layout.ktx2";
/// Scene 24's `backdrop_uv`: a crop of the 64 × 48 backdrop, as a 1024 × 624 crop of a larger one.
const STORY_CROP: [f32; 4] = [0.0, 0.0, 64.0, 39.0];

fn with_story_textures(root: &std::path::Path) {
    std::fs::create_dir_all(root.join("ui/story")).unwrap();
    std::fs::write(root.join(STORY_BACKDROP), solid_texture(64, 48, [255, 0, 0, 255])).unwrap();
    std::fs::write(
        root.join(STORY_LAYOUT_IMAGE),
        solid_texture(64, 48, [0, 0, 255, 255]),
    )
    .unwrap();
}

/// BLC-040: the story windows, `story_top` filled by its `img_background` image, and two scenes: 23 without a
/// backdrop, which ends by itself, and 24 with [`STORY_BACKDROP`] cropped to [`STORY_CROP`] and two captions; the
/// fades of a second and no fade back.
fn with_story_scenes(source: &mut cs_profile::MemorySource) {
    use cs_formats::table::{KeyRef, Lookup, source as table_source};
    use cs_profile::ProfileSource;
    source.insert(
        cs_profile::MANIFEST_ID,
        "name = 'test-front'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['boards_ui']\n",
    );
    source.insert(
        "profile/ui/boards.toml",
        "[blc.story]\nfade_out = 0.5\nhold = 0.5\nfade_in = 0.0\n",
    );
    let registry = cs_formats::layout::registry::ASSET_ID;
    let mut entries = String::from_utf8(source.read(registry, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    let top = format!(
        "rect=[0,0,1024,300]\n[[root.children]]\nkind='image'\nid='img_background'\nrect=[0,0,1024,300]\n\
         texture='{STORY_LAYOUT_IMAGE}'\nuv=[0,0,64,48]\n"
    );
    for (name, layout) in [
        ("story_top", top.as_str()),
        ("story_bottom", "rect=[0,0,1024,100]\n"),
    ] {
        let asset = format!("ui/story/{name}.cslayout");
        entries.push_str(&format!("[{name}]\nlayout = {asset:?}\n"));
        source.insert(
            asset,
            format!("format=1\ndesign_size=[1024,768]\n[root]\nid='root'\nkind='window'\n{layout}"),
        );
    }
    source.insert(registry, entries);
    let rows = format!(
        "[[row]]\nid=23\ncaptions=[{{text='fixture.first',start=0.1,end=0.2}}]\nclose_after=0.0\n\
         [[row]]\nid=24\nbackdrop='{STORY_BACKDROP}'\nbackdrop_uv={STORY_CROP:?}\n\
         captions=[{{text='fixture.one',start=0.5,end=1.0}},{{text='fixture.two',start=1.0,end=2.0}}]\n"
    );
    let tables = engine_tables().unwrap();
    let compiled = table_source::compile_with_schema(
        tables.get("story_scenes").unwrap(),
        "tables/story_scenes.toml",
        rows.as_bytes(),
        &|_: &str, _: KeyRef<'_>| Lookup::Found,
        &Default::default(),
    )
    .unwrap();
    source.insert("tables/story_scenes.cstbl", compiled.bytes);
}

/// BLC-042, ENG-067 (T-BLC-06): the capture session's frame host answers a story scene's backdrop load at F5, as the
/// window host does. The session's second scene, 24, assigns its own backdrop: the scene opens when its fade out and
/// hold end (1 s), not when the wait for its backdrop gives up (3 s), and `story_top`'s `img_background` is drawn
/// with the backdrop's red and its `backdrop_uv` crop, not the layout's blue image; skipping the scene gives the
/// layout's image back.
#[test]
fn t_blc_06_the_capture_session_draws_a_later_scenes_own_backdrop_from_its_opening() {
    use crate::capture::{render::Renderer, session::live};
    let mut session = Session::in_world_from(with_story_textures, with_story_scenes);
    let content = Content::open(session._folder.path()).unwrap();
    let gpu = session.scene.gpu.clone();
    // Drawn at the front's viewport, as a capture is, so the windows' pixels are the frame's.
    let [width, height] = session.front.ui.windows.viewport();
    let size = PixelSize::new(width, height);
    let mut renderer = Renderer::new(content, &gpu, &session.front, size, |_| None).unwrap();
    std::mem::swap(&mut *renderer.scene, &mut session.scene);
    renderer.scene.resize(size);
    let frame = |session: &mut Session, renderer: &mut Renderer| {
        live::run_frame(&mut session.clock, &mut session.front, renderer);
        renderer.scene.tick(&mut session.front).unwrap();
    };
    let story_top = session.front.ui.windows.named_window("story_top").unwrap();
    let background = |front: &FrontRuntime| {
        let tree = &front.ui.windows.window(story_top).unwrap().tree;
        tree.image_quad(tree.find(["img_background"]).unwrap(), !0)
            .unwrap()
    };

    session
        .inject
        .borrow_mut()
        .push_back(ServerMessage::StoryScene { scene: 23 });
    frame(&mut session, &mut renderer);
    assert!(session.front.scene_active());
    for _ in 0..100 {
        if !session.front.scene_active() {
            break;
        }
        frame(&mut session, &mut renderer);
    }
    assert!(!session.front.scene_active(), "the first scene ends by itself");

    session
        .inject
        .borrow_mut()
        .push_back(ServerMessage::StoryScene { scene: 24 });
    frame(&mut session, &mut renderer);
    assert!(session.front.scene_active());
    let started = session.front.front_time().now;
    for _ in 0..100 {
        if session.front.scene_open() {
            break;
        }
        frame(&mut session, &mut renderer);
    }
    assert!(session.front.scene_open());
    let opened = session.front.front_time().now - started;
    assert!(
        (opened - 1.0).abs() < 1e-6,
        "the scene opens when its fade out and hold end, not after waiting for its backdrop: {opened} s"
    );
    let quad = background(&session.front);
    assert_eq!(quad.texture.asset_id(), Some(STORY_BACKDROP));
    assert_eq!(quad.uv, STORY_CROP);
    let mut list = cs_ui::draw::UiDrawList::default();
    session.front.draw_ui(&mut list);
    assert!(
        list.quads
            .iter()
            .any(|quad| quad.texture.asset_id() == Some(STORY_BACKDROP) && quad.uv == STORY_CROP)
    );
    assert!(
        list.quads
            .iter()
            .all(|quad| quad.texture.asset_id() != Some(STORY_LAYOUT_IMAGE))
    );
    let now = session.front.front_time().now;
    let image = renderer
        .frame(&mut session.front, None, now, now, false)
        .unwrap()
        .image;
    let [left, top, right, bottom] = session.front.ui.windows.window(story_top).unwrap().rect();
    let x = ((left + right) / 2) as usize;
    let y = ((top + bottom) / 2) as usize;
    let at = (y * image.width as usize + x) * 4;
    assert_eq!(
        image.rgba[at..at + 4],
        [255, 0, 0, 255],
        "story_top's background at ({x}, {y}) is the backdrop"
    );

    assert!(session.front.skip_scene());
    for _ in 0..100 {
        if !session.front.scene_active() {
            break;
        }
        frame(&mut session, &mut renderer);
    }
    assert!(!session.front.scene_active());
    assert_eq!(
        background(&session.front).texture.asset_id(),
        Some(STORY_LAYOUT_IMAGE)
    );
}
