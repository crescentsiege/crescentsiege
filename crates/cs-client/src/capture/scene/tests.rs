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
/// messages a test queues, delivered first at the next poll.
struct Port {
    stub: StubPort,
    lose_world: Rc<Cell<bool>>,
    inject: Rc<RefCell<VecDeque<ServerMessage>>>,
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
    front: FrontRuntime,
    clock: FrameLoop,
    scene: Scene,
    lose_world: Rc<Cell<bool>>,
    inject: Rc<RefCell<VecDeque<ServerMessage>>>,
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
        let folder = tempfile::tempdir().unwrap();
        cs_testdata::generate_with_looks(folder.path()).unwrap();
        fixture(folder.path());
        let gpu = GpuDevice::headless().unwrap();
        let scene = Scene::new(
            Content::open(folder.path()).unwrap(),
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
        let port = Port {
            stub,
            lose_world: Rc::clone(&lose_world),
            inject: Rc::clone(&inject),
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
        let front = FrontRuntime::new(
            options,
            Profile::defaults(&schema, &tables),
            Ok(content),
            Box::new(port),
        )
        .unwrap();
        // A windowed loop, so that F2 and F9 run; it never waits (no pacing).
        let clock = FrameLoop::new(
            FrameClock::new(Duration::from_millis(100), Some("0.05".parse().unwrap())),
            false,
        );
        let mut session = Self {
            _folder: folder,
            front,
            clock,
            scene,
            lose_world,
            inject,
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
        session.front.queue_action(ScreenAction::SelectStart);
        session.until("the other player in the world", |front, scene| {
            front.screen() == Screen::World
                && scene.placeholder.is_some()
                && front
                    .world_entities()
                    .is_some_and(|store| store.get(OTHER).is_some())
        });
        session
    }

    /// One host frame: the front runtime, then the scene (`App::tick_scene`).
    fn frame(&mut self) {
        self.clock.run(&mut self.front);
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
                        if let (Some(world), Some(assets)) = (&mut scene.placeholder, &scene.assets) {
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
        self.scene.placeholder.as_mut().unwrap().step_probe =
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
        self.scene.placeholder.as_mut().unwrap().step_probe =
            Some(crate::front::screens::world::StepProbe(Box::new(
                move |step: WorldStep, world: &mut PlaceholderWorld, front: &FrontRuntime| {
                    let value = (probe_read.borrow_mut())(step.label(), world, front);
                    recorded.borrow_mut().push((step.label().to_owned(), value));
                },
            )));
        for _ in 0..frames {
            self.stepped_frame(|step, front, scene| {
                let value = (read.borrow_mut())(label(step), scene.placeholder.as_mut().unwrap(), front);
                marks.borrow_mut().push((label(step).to_owned(), value));
            });
        }
        self.scene.placeholder.as_mut().unwrap().step_probe = None;
        marks.take()
    }

    /// Starts point effect row `id` at `position` once its bundle is loaded and its meshes are resident (ENG-067),
    /// and returns the bundle's asset ID with the effect's serial.
    fn started_point_effect(&mut self, id: u32, position: Vec3) -> (String, u64) {
        for _ in 0..400 {
            self.frame();
            let scene = &mut self.scene;
            let (Some(world), Some(assets)) = (&mut scene.placeholder, &mut scene.assets) else {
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
    assert!(session.scene.placeholder.is_none(), "the world scene is dropped");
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
        let clocks = scene.placeholder.as_mut().unwrap().gameplay_effect_clocks();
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
    let world = session.scene.placeholder.as_mut().unwrap();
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
        let world = session.scene.placeholder.as_mut().unwrap();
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
            .placeholder
            .as_ref()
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
