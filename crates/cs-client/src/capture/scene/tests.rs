//! ENG-076, T-ENG-11: leaving the world releases the world scene, its zone and the entity store.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::{cell::Cell, rc::Rc};

use cs_engine::{clock::FrameClock, frame::FrameLoop};
use cs_profile::{
    Profile,
    engine::{engine_tables, profile_schema},
};
use cs_render::resources::CacheCounts;
use cs_testdata::front::login as fixture;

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
        messages::{ClientMessage as WorldRequest, EntityKind, ServerMessage, SocialTag, SpawnPlayer},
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

/// The stub session, with a switch that closes the world connection unasked at the next poll (GST-170).
struct Port {
    stub: StubPort,
    lose_world: Rc<Cell<bool>>,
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
        SessionPort::poll(&mut self.stub)
    }
}

fn other_player() -> ServerMessage {
    ServerMessage::EntitySpawn {
        id: OTHER,
        kind: EntityKind::Player,
        template: 0,
        name: "Other".into(),
        position: [1.0, 0.0, 2.0],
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
}

impl Session {
    /// A stub session in the world with another player in view, and the host's scene drawing the zone.
    fn in_world() -> Self {
        let folder = tempfile::tempdir().unwrap();
        cs_testdata::generate_with_looks(folder.path()).unwrap();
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
        let port = Port {
            stub,
            lose_world: Rc::clone(&lose_world),
        };
        let mut source = fixture::source(false, false).unwrap();
        // HUD-118: with an exit_menu window, the exit action opens the menu instead of logging out.
        source.insert("profile/ui/windows.toml", "[exit_menu]\n");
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
        let clock = FrameLoop::new(
            FrameClock::new(Duration::from_millis(100), Some("0.05".parse().unwrap())),
            true,
        );
        let mut session = Self {
            _folder: folder,
            front,
            clock,
            scene,
            lose_world,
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
