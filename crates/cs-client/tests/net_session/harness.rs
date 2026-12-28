//! A CPU-only scene host for the real client session.

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, VecDeque},
    path::Path,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use cs_client::{
    front::{
        FrontOptions, FrontRuntime, Screen, ScreenAction, StartupChecks,
        messages::{ClientMessage, Credential, SessionRole},
        roles::FrontContent,
        session::{SessionError, SessionEvent, SessionPort},
    },
    net::NetSessionPort,
    session::{
        m10, m11, m13,
        messages::{ClientMessage as WorldRequest, EntityId, ServerMessage as WorldMessage},
    },
    settings::store::SettingsStore,
    world::pick::{EventObjectHit, PickHits, PickScene},
};
use cs_engine::{
    clock::{FrameClock, FrameTime},
    frame::{FrameHost, FrameLoop, FrameStep},
};
use cs_formats::character::{
    Channel, ChannelKeys, Clip, ClipEvent, ClipTable, EventKind, Joint, JointTransform, Skeleton, Timeline,
    descriptor::Layers, skeleton::IDENTITY,
};
use cs_net::ClientTls;
use cs_platform::{
    clock::{SystemClock, TimeSource},
    input::{
        ButtonState, CursorPosition, InputEvent, KeyCode, KeyEvent, LogicalKey, MouseButton, PhysicalKey,
    },
    window::{PixelSize, rendering_allowed},
};
use cs_profile::{MemorySource, Profile, engine};
use cs_server::server::Server;
use cs_world::{
    animation::{Animation, SpeedLimits},
    collision::{Hit, Ray},
    entities::{Entity, anim::Model, strike::Impact},
    movement::{MovementWorld, Vec2, Vec3},
    terrain::Terrain,
};
use tokio::time::{Instant, sleep};

use super::fixture::{PASSWORD, WAIT, WORLD};

pub const VIEWPORT: PixelSize = PixelSize::new(1024, 768);
const FRAME: Duration = Duration::from_millis(20);

struct Ground<'a>(Option<&'a Terrain>);

impl MovementWorld for Ground<'_> {
    fn inside(&self, point: Vec2) -> bool {
        self.0.map_or_else(
            || point.cmpge(Vec2::ZERO).all() && point.cmple(Vec2::splat(96.0)).all(),
            |terrain| terrain.is_inside(point),
        )
    }

    fn terrain_height(&self, point: Vec2) -> Option<f32> {
        self.0.map_or(Some(0.0), |terrain| terrain.height_at(point))
    }

    fn terrain_allows(&self, from: Vec2, to: Vec2) -> bool {
        self.0.map_or_else(
            || self.inside(to),
            |terrain| terrain.allows_move(from, to, true, false),
        )
    }

    fn surface(&self, _: Vec2, _: f32) -> Option<Hit> {
        None
    }

    fn probe(&self, _: Vec3, _: Vec3, _: f32, _: Option<f32>) -> Option<Hit> {
        None
    }
}

pub struct Presentation {
    skeleton: Skeleton,
    timeline: Timeline,
    clips: Arc<ClipTable>,
}

impl Presentation {
    pub fn new() -> Self {
        let skeleton = Skeleton::new(vec![Joint {
            name: Some("root".into()),
            parent: None,
            rest: JointTransform::IDENTITY,
            scale_in_parent_space: false,
            inverse_bind: IDENTITY,
        }])
        .unwrap();
        let timeline = Timeline::for_skeleton(
            &skeleton,
            30.0,
            vec![Channel {
                node: 0,
                times: vec![0.0, 18.0],
                keys: ChannelKeys::Translation(vec![[0.0; 3]; 2]),
                keys_per_second: None,
            }],
        )
        .unwrap();
        let strikes = [("attack", 6.0), ("npc_special", 9.0), ("npc_cast", 15.0)].map(|(name, frame)| {
            let mut clip = Clip::new(name, 0.0, 18.0);
            clip.events.push(ClipEvent {
                kind: EventKind::Hit0,
                frame,
            });
            clip
        });
        let clips = [
            "idle",
            "walk",
            "run",
            "walk_back",
            "sitting",
            "sit_down",
            "stand_up",
            "hit",
            "stance_idle",
            "die",
        ]
        .map(|action| Clip::new(action, 0.0, 12.0))
        .into_iter()
        .chain(strikes)
        .collect();
        Self {
            skeleton,
            timeline,
            clips: Arc::new(ClipTable::new(clips).unwrap()),
        }
    }
}

struct TracedPort {
    port: NetSessionPort,
    requests: Rc<RefCell<Vec<WorldRequest>>>,
    m10_requests: Rc<RefCell<Vec<m10::ClientMessage>>>,
    zone_ready: Rc<RefCell<Vec<u16>>>,
    hold_zone_entered: Rc<Cell<bool>>,
    held: Rc<RefCell<VecDeque<SessionEvent>>>,
}

impl SessionPort for TracedPort {
    fn connect(&mut self, role: SessionRole, host: &str, port: u16) -> Result<(), SessionError> {
        self.port.connect(role, host, port)
    }

    fn send(&mut self, role: SessionRole, message: ClientMessage) -> Result<(), SessionError> {
        let ready = match message {
            ClientMessage::ZoneReady { zone } => Some(zone),
            _ => None,
        };
        self.port.send(role, message)?;
        self.zone_ready.borrow_mut().extend(ready);
        Ok(())
    }

    fn send_world(&mut self, request: WorldRequest) -> Result<(), SessionError> {
        self.requests.borrow_mut().push(request.clone());
        self.port.send_world(request)
    }

    fn send_m10(&mut self, request: m10::ClientMessage) -> Result<(), SessionError> {
        self.port.send_m10(request.clone())?;
        self.m10_requests.borrow_mut().push(request);
        Ok(())
    }

    fn send_m11(&mut self, request: m11::ClientMessage) -> Result<(), SessionError> {
        self.port.send_m11(request)
    }

    fn send_m13(&mut self, request: m13::ClientMessage) -> Result<(), SessionError> {
        self.port.send_m13(request)
    }

    fn close(&mut self, role: SessionRole) {
        self.port.close(role);
    }

    fn poll(&mut self) -> Option<SessionEvent> {
        assert_eq!(self.port.wrong_state_requests(), 0);
        let mut held = self.held.borrow_mut();
        if !self.hold_zone_entered.get() {
            return held.pop_front().or_else(|| self.port.poll());
        }
        let event = self.port.poll()?;
        if !held.is_empty()
            || matches!(
                event,
                SessionEvent::WorldMessage(WorldMessage::ZoneEntered { .. })
            )
        {
            held.push_back(event);
            None
        } else {
            Some(event)
        }
    }
}

pub struct LiveSession<'a> {
    pub front: FrontRuntime,
    pub received: Vec<WorldMessage>,
    pub impacts: Vec<Impact>,
    pub sent: Rc<RefCell<Vec<WorldRequest>>>,
    pub sent_m10: Rc<RefCell<Vec<m10::ClientMessage>>>,
    pub zone_ready: Rc<RefCell<Vec<u16>>>,
    pub hold_zone_entered: Rc<Cell<bool>>,
    pub held: Rc<RefCell<VecDeque<SessionEvent>>>,
    pub window_minimised: Option<bool>,
    pub presented_frames: u64,
    frames: FrameLoop<Box<dyn TimeSource>>,
    presentation: &'a Presentation,
    ground: Ground<'a>,
    animations: BTreeMap<EntityId, (u64, Animation<'a>)>,
}

pub fn client_source(hud: &str, strings: &str) -> MemorySource {
    let mut source = cs_testdata::hud::source_with_strings(hud, false, strings).unwrap();
    // The HUD fixture replaces the entire bindings file. Use the default world and chat keys.
    source.remove(engine::controls::BINDINGS_FILE);
    source
}

impl<'a> LiveSession<'a> {
    pub async fn enter(
        server: &Server,
        source: &MemorySource,
        presentation: &'a Presentation,
        account: &str,
    ) -> Self {
        let schema = engine::profile_schema().unwrap();
        let tables = engine::engine_tables().unwrap();
        let profile = Profile::load(source, &schema, &tables).unwrap();
        let content = FrontContent::load(profile, source).unwrap();
        Self::enter_with_content(server, content, presentation, None, account).await
    }

    pub async fn enter_with_content(
        server: &Server,
        content: FrontContent,
        presentation: &'a Presentation,
        terrain: Option<&'a Terrain>,
        account: &str,
    ) -> Self {
        Self::enter_with_settings(server, content, presentation, terrain, account, None).await
    }

    pub fn enter_with_settings(
        server: &Server,
        content: FrontContent,
        presentation: &'a Presentation,
        terrain: Option<&'a Terrain>,
        account: &str,
        settings_dir: Option<&Path>,
    ) -> impl Future<Output = Self> {
        Self::enter_with_transport(
            server,
            content,
            presentation,
            terrain,
            account,
            settings_dir,
            (ClientTls::dev_plaintext(), Box::new(SystemClock::new())),
        )
    }

    pub fn enter_with_transport(
        server: &Server,
        content: FrontContent,
        presentation: &'a Presentation,
        terrain: Option<&'a Terrain>,
        account: &str,
        settings_dir: Option<&Path>,
        transport: (ClientTls, Box<dyn TimeSource>),
    ) -> impl Future<Output = Self> {
        Self::enter_prepared(
            server,
            content,
            presentation,
            (terrain, settings_dir),
            account,
            transport,
            |_| {},
        )
    }

    /// [`Self::enter`] with the PLAT-031 symbol folders installed before the session starts, as the client installs
    /// them before it logs in: `settings` holds the realm's `symbols/` source files and `cache` the symbol cache.
    pub async fn enter_with_symbols(
        server: &Server,
        source: &MemorySource,
        presentation: &'a Presentation,
        account: &str,
        [settings, cache]: [&Path; 2],
    ) -> Self {
        let schema = engine::profile_schema().unwrap();
        let tables = engine::engine_tables().unwrap();
        let profile = Profile::load(source, &schema, &tables).unwrap();
        let content = FrontContent::load(profile, source).unwrap();
        Self::enter_prepared(
            server,
            content,
            presentation,
            (None, None),
            account,
            (ClientTls::dev_plaintext(), Box::new(SystemClock::new())),
            |front| front.install_symbol_directories(settings, cache),
        )
        .await
    }

    async fn enter_prepared(
        server: &Server,
        content: FrontContent,
        presentation: &'a Presentation,
        (terrain, settings_dir): (Option<&'a Terrain>, Option<&Path>),
        account: &str,
        (tls, clock): (ClientTls, Box<dyn TimeSource>),
        prepare: impl FnOnce(&mut FrontRuntime),
    ) -> Self {
        let login = server.login_addr().unwrap();
        let release = &server.content().release;
        let identity = release.identity();
        let options = FrontOptions {
            startup: StartupChecks {
                developer: true,
                ..FrontOptions::default().startup
            },
            loading_wait: Duration::ZERO,
            language: engine::fonts::default_language(&content.profile).into(),
            realm: identity.realm.to_string(),
            content_release: identity.release.get(),
            release_hash: super::release::stored_release_hash(&server.config().content, &identity.channel),
            build: release.client().recommended.to_string(),
            login_host: login.ip().to_string(),
            login_port: login.port(),
            ..FrontOptions::default()
        };
        let sent = Rc::default();
        let sent_m10 = Rc::default();
        let zone_ready = Rc::default();
        let hold_zone_entered = Rc::default();
        let held = Rc::default();
        let port = TracedPort {
            port: NetSessionPort::new(tls).unwrap(),
            requests: Rc::clone(&sent),
            m10_requests: Rc::clone(&sent_m10),
            zone_ready: Rc::clone(&zone_ready),
            hold_zone_entered: Rc::clone(&hold_zone_entered),
            held: Rc::clone(&held),
        };
        let defaults = Profile::defaults(
            &engine::profile_schema().unwrap(),
            &engine::engine_tables().unwrap(),
        );
        let settings = settings_dir.map(|dir| SettingsStore::open(dir, &defaults, true).unwrap());
        let mut front = FrontRuntime::new(options, defaults, Ok(content), Box::new(port))
            .unwrap_or_else(|_| panic!("could not initialize the front runtime"));
        if let Some(settings) = settings {
            front.install_settings_store(settings);
        }
        prepare(&mut front);
        let mut session = Self {
            front,
            received: Vec::new(),
            impacts: Vec::new(),
            sent,
            sent_m10,
            zone_ready,
            hold_zone_entered,
            held,
            window_minimised: None,
            presented_frames: 0,
            frames: FrameLoop::new(
                FrameClock::with_source(clock, Duration::from_millis(100), None),
                false,
            ),
            presentation,
            ground: Ground(terrain),
            animations: BTreeMap::new(),
        };
        step_until(&mut [&mut session], "startup", |[client]| {
            matches!(client.front.screen(), Screen::Splash | Screen::Login)
        })
        .await;
        if session.front.screen() == Screen::Splash {
            session.action(ScreenAction::SplashSkip);
        }
        step_until(&mut [&mut session], "login screen", |[client]| {
            client.front.screen() == Screen::Login
        })
        .await;
        session.action(ScreenAction::LoginSubmit {
            account: Credential(account.into()),
            password: Credential(PASSWORD.into()),
        });
        step_until(&mut [&mut session], "world list", |[client]| {
            !client.front.worlds().is_empty()
        })
        .await;
        session.action(ScreenAction::WorldListConnect { world: WORLD });
        step_until(&mut [&mut session], "character list", |[client]| {
            let state = client.front.state();
            state.screen == Screen::CharacterSelect
                && state.ui_input_enabled
                && state.slots.iter().any(Option::is_some)
        })
        .await;
        let slot = session
            .front
            .state()
            .slots
            .iter()
            .position(Option::is_some)
            .unwrap();
        let slot = u8::try_from(slot).unwrap();
        session.action(ScreenAction::SelectSkipPath);
        session.action(ScreenAction::SelectMove { slot });
        step_until(&mut [&mut session], "character in view", |[client]| {
            client
                .front
                .select_camera()
                .is_none_or(|camera| camera.in_view() == Some(slot) && !camera.playing())
        })
        .await;
        session.action(ScreenAction::SelectStart);
        step_until(&mut [&mut session], "loaded world", |[client]| {
            client.front.screen() == Screen::World && !client.front.world_entities().unwrap().loading()
        })
        .await;
        session
    }

    pub fn action(&mut self, action: ScreenAction) {
        self.front.queue_action(action);
    }

    pub fn entity(&self, id: EntityId) -> &Entity {
        self.front.world_entities().unwrap().get(id).unwrap()
    }

    pub fn own(&self) -> EntityId {
        self.front.world_entities().unwrap().own().unwrap()
    }

    pub fn clip(&self, id: EntityId) -> Option<&str> {
        let (_, animation) = self.animations.get(&id)?;
        Some(&self.presentation.clips.get(animation.main().clip)?.name)
    }

    pub fn holds_death_pose(&self, id: EntityId) -> bool {
        self.animations.get(&id).is_some_and(|(_, animation)| {
            let main = animation.main();
            let clip = self.presentation.clips.get(main.clip);
            main.once_and_hold && clip.is_some_and(|clip| clip.name == "die" && main.frame == clip.end)
        })
    }

    pub fn key(&mut self, code: KeyCode, logical: LogicalKey, state: ButtonState) {
        self.front.queue_input(InputEvent::Key(KeyEvent {
            physical: PhysicalKey::Code(code),
            logical,
            state,
            location: Default::default(),
            repeat: false,
            synthetic: false,
        }));
    }

    pub fn letter(&mut self, code: KeyCode, state: ButtonState) {
        self.key(code, LogicalKey::Unidentified, state);
    }

    pub fn step(&mut self) {
        self.step_with_pick(None);
    }

    fn step_with_pick(&mut self, pick: Option<EntityId>) {
        self.frames.run(&mut LiveFrame {
            front: &mut self.front,
            ground: &self.ground,
            pick,
            minimised: !rendering_allowed(VIEWPORT, self.window_minimised, false),
            presented_frames: &mut self.presented_frames,
        });
        while let Some(message) = self.front.poll_world() {
            self.received.push(message);
        }
        let FrameTime { now, dt, .. } = self.front.front_time();
        let Some(store) = self.front.world_entities_mut() else {
            self.animations.clear();
            return;
        };
        self.animations.retain(|id, (generation, _)| {
            store
                .get(*id)
                .is_some_and(|entity| entity.generation == *generation)
        });
        let models: Vec<_> = store
            .entities()
            .filter(|entity| entity.kind.is_character())
            .map(|entity| (entity.id, entity.generation))
            .collect();
        for (id, generation) in models {
            let (_, animation) = self.animations.entry(id).or_insert_with(|| {
                let assets = self.presentation;
                store.attach_model(
                    id,
                    Model {
                        asset: "fixture".into(),
                        clips: Arc::clone(&assets.clips),
                        look: None,
                        weapon: "none".into(),
                        upper: false,
                        placeholder: false,
                        turns: true,
                        scale: 1.0,
                        remove_on_death: false,
                    },
                    None,
                    false,
                    now,
                );
                let animation = Animation::new(
                    &assets.skeleton,
                    &assets.timeline,
                    &assets.clips,
                    0,
                    &Layers::default(),
                    SpeedLimits::default(),
                )
                .unwrap();
                (generation, animation)
            });
            store.animate(id, animation, now, dt).unwrap();
        }
        store.finish_presentation(now);
        self.impacts.extend(store.drain_impacts());
    }

    pub fn click_entity(&mut self, id: EntityId, button: MouseButton) {
        // The CPU host has no presented meshes. Supply the hit on the live entity
        // and let the normal pointer router decide what the click means.
        let position = CursorPosition { x: 750.0, y: 360.0 };
        self.front.queue_input(InputEvent::CursorMoved(position));
        for state in [ButtonState::Pressed, ButtonState::Released] {
            self.front.queue_input(InputEvent::MouseButton {
                button,
                state,
                position,
                synthetic: false,
            });
            self.step_with_pick(Some(id));
        }
    }
}

struct PickedEntity(EntityId);

impl PickScene for PickedEntity {
    fn character(&mut self, entity: &Entity, _: Ray, _: bool) -> Option<PickHits> {
        // INP-051 (Q-2476): the broad test is the bounding box for every character, so the hit is given there too.
        let point = entity.motion.displayed.position;
        (self.0 == entity.id).then_some(PickHits {
            bounds: Some(point),
            collision: Some(point),
            detail: Some(point),
            has_collision: true,
            base_only: true,
        })
    }

    fn object(&self, _: Ray, _: Option<u32>, _: bool) -> Option<EventObjectHit> {
        None
    }
}

struct LiveFrame<'a> {
    front: &'a mut FrontRuntime,
    ground: &'a Ground<'a>,
    pick: Option<EntityId>,
    minimised: bool,
    presented_frames: &'a mut u64,
}

impl FrameHost for LiveFrame<'_> {
    fn step(&mut self, step: FrameStep, time: FrameTime) {
        self.front.step(step, time);
        match step {
            FrameStep::Screen => {
                if let Some(id) = self.pick {
                    self.front
                        .step_world_with_picks(self.ground, &mut PickedEntity(id), VIEWPORT, None);
                } else {
                    self.front.step_world(self.ground, VIEWPORT);
                }
            }
            FrameStep::Render => {
                self.front.draw_ui(&mut cs_ui::draw::UiDrawList::default());
                *self.presented_frames += 1;
            }
            _ => {}
        }
    }

    fn minimised(&self) -> bool {
        self.minimised
    }
}

/// Advances the normal frame loop while allowing the socket and zone tasks to make progress.
pub async fn step_until<const N: usize>(
    clients: &mut [&mut LiveSession<'_>; N],
    stage: &str,
    condition: impl FnMut(&[&mut LiveSession<'_>; N]) -> bool,
) {
    step_until_within(clients, stage, WAIT, condition).await;
}

pub async fn step_until_within<const N: usize>(
    clients: &mut [&mut LiveSession<'_>; N],
    stage: &str,
    wait: Duration,
    condition: impl FnMut(&[&mut LiveSession<'_>; N]) -> bool,
) {
    step_until_with_dialogs(clients, stage, wait, &[], condition).await;
}

pub async fn step_until_with_dialogs<const N: usize>(
    clients: &mut [&mut LiveSession<'_>; N],
    stage: &str,
    wait: Duration,
    dialog_roles: &[&str],
    mut condition: impl FnMut(&[&mut LiveSession<'_>; N]) -> bool,
) {
    let deadline = Instant::now() + wait;
    loop {
        for client in clients.iter_mut() {
            client.step();
            let state = client.front.state();
            assert!(
                state.boxes.iter().all(|dialog| {
                    dialog.style == engine::front::MessageStyle::Wait
                        || (dialog.role == "hud.death.respawn_prompt"
                            && dialog.style == engine::front::MessageStyle::Ok)
                        || dialog_roles.contains(&dialog.role.as_str())
                }) && state.exit_code.is_none(),
                "{stage}: unexpected front-end dialog or exit on {:?}: {:?}",
                state.screen,
                state.boxes
            );
        }
        if condition(clients) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{stage}: {:?}",
            clients.each_ref().map(|client| {
                let tail = |length: usize| length.saturating_sub(6);
                let sent = client.sent.borrow();
                if client.ground.0.is_some() {
                    // Release messages may contain authored text.
                    return format!(
                        "{:?}: {} world requests, {} world replies",
                        client.front.screen(),
                        sent.len(),
                        client.received.len()
                    );
                }
                format!(
                    "{:?}",
                    (
                        client.front.screen(),
                        sent.get(tail(sent.len())..).unwrap_or_default().to_vec(),
                        client
                            .received
                            .get(tail(client.received.len())..)
                            .unwrap_or_default()
                            .to_vec(),
                    )
                )
            }),
        );
        sleep(FRAME).await;
    }
}
