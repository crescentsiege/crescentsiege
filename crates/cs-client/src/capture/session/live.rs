//! Drive the real front runtime, movement, scene, and server connection on a fixed clock.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use cs_engine::{
    assets::{PrerequisiteMissing, Result},
    capture::model::Rect,
    clock::{FrameClock, FrameTime},
    frame::{FrameHost, FrameLoop, FrameStep},
};
use cs_platform::{
    clock::{SystemClock, TimeSource},
    window::PixelSize,
};
use cs_profile::{
    engine::{fonts, hud::HudSettings},
    settings_schema::Schema,
};
use cs_render::GpuDevice;
use cs_ui::placement::UiScale;
use cs_world::environment::WeatherState;
use toml::Value;

use crate::{
    front::{
        FrontOptions, FrontRuntime, Screen, ScreenAction, messages::Credential, roles::FrontContent,
        session::SessionPort, stub::find_zone,
    },
    net::{NetSessionPort, realm_tls},
    session::{
        messages::{ClientMessage, ServerMessage, state_bits},
        scenes::StripOp,
    },
    settings::{
        flags::{FlagError, SettingFlags},
        store::SettingsStore,
    },
};

use super::{
    super::{Content, fonts::FontOverride, render::Renderer, scene::Scene},
    Recorder, Target, arrive, input,
    model::{self, Action, ArrivalKind, Direction, Recording},
    report::{Report, Window},
    server::{EventContext, Placed},
    setup::{self, Event, PlacementKind, TimedEvent},
    start::{Camera, Equipment, Id, Slot, StartScreen, WeatherChange, Zone, clockwise_radians},
    traffic::{self, Connection, Link, Port},
};

const TIMEOUT: Duration = Duration::from_secs(20);

/// The longest a timed server event, or a still compared on the session's clock, holds the timeline for the world.
const WORLD_HOLD: Duration = Duration::from_secs(60);

/// The role prefix of IWN-033's status warning boxes, the National Point box among them.
use crate::items::STATUS_WARNING_BOX;
/// BLC-031's character setting of the tips already shown.
const TIPS_SEEN: &str = "state.tips_seen";

/// The pause between front-end steps while the timeline is held, as in [`Live::until`].
const HOLD_PAUSE: Duration = Duration::from_millis(3);

pub(super) struct Live<'a> {
    pub front: FrontRuntime,
    pub renderer: Renderer,
    clock: FrameLoop,
    pub link: Connection,
    rate: f64,
    pub notes: Vec<String>,
    weather: std::vec::IntoIter<WeatherChange>,
    target: Target<'a>,
    hour: Option<f64>,
    environment_set: bool,
    placed: BTreeMap<String, Placed>,
    /// Q-1726: a first session keeps what the release opens on entry.
    first_session: bool,
    /// Q-1728: the status warning boxes (IWN-033, such as the National Point box) a first session showed.
    first_session_boxes: BTreeSet<String>,
}

impl<'a> Live<'a> {
    pub fn open(
        recording: &Recording,
        source: Arc<Content>,
        target: Target<'a>,
        font_root: &Path,
        gpu: &GpuDevice,
        record: bool,
    ) -> Result<Self> {
        let mut live = Self::open_runtime(Some(recording), source, target, font_root, gpu, record)?;
        live.login(recording, target.endpoint().password.as_deref())?;
        Ok(live)
    }

    pub fn open_smoke(source: Arc<Content>, endpoint: &'a super::Endpoint, gpu: &GpuDevice) -> Result<Self> {
        Self::open_runtime(
            None,
            source,
            Target::External(endpoint),
            Path::new(""),
            gpu,
            false,
        )
    }

    fn open_runtime(
        recording: Option<&Recording>,
        source: Arc<Content>,
        target: Target<'a>,
        font_root: &Path,
        gpu: &GpuDevice,
        record: bool,
    ) -> Result<Self> {
        let server = target.endpoint();
        let profile = source.profile()?;
        let mut content = FrontContent::load(profile.clone(), source.as_ref())?;
        if let Some(recording) = recording
            && let Some(font) = FontOverride::load(font_root, recording.manifest.text_face.as_ref())?
        {
            font.apply(&mut content);
        }
        let mut store = SettingsStore::in_memory(&profile, true);
        let mut notes = match recording {
            Some(recording) => apply_settings(&mut store, &recording.manifest.settings)?,
            None => Vec::new(),
        };
        if let Target::Embedded(server) = target {
            notes.extend(server.notes.iter().cloned());
        }
        let realm = match (&server.realm, source.as_ref()) {
            (Some(realm), _) | (None, Content::Release { realm, .. }) => realm.clone(),
            (None, Content::Folder { .. }) => return Err("loose content needs --realm <server realm>".into()),
        };
        let size = PixelSize {
            width: 1024,
            height: 768,
        };
        let pins = server.pin.as_slice();
        let link = Link::new(NetSessionPort::new(realm_tls(pins, true, &server.host)?)?, record);
        let mut options = FrontOptions {
            viewport: model::VIEWPORT,
            scale: UiScale::resolve(store.applied("ui.scale").and_then(Value::as_float), 1.0),
            language: store
                .applied("interface.language")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| fonts::default_language(&profile))
                .into(),
            loading_wait: Duration::ZERO,
            content_release: source.release_number(),
            release_hash: source.release_hash(),
            realm,
            login_host: server.host.clone(),
            login_port: server.port,
            // The login role's `HelloOk` reports registration (Q-1666); this covers the login screen before it.
            // The embedded servers, the smoke run's included (an external target without a recording), start
            // with registration closed, so `register` is optional there (GST-041, Q-1662). An external server's
            // setting is taken as open until its `HelloOk`, as before.
            allow_registration: recording.is_some() && !matches!(target, Target::Embedded(_)),
            ..FrontOptions::default()
        };
        options.startup.developer = true;
        let mut front = FrontRuntime::new(options, profile, Ok(content), Box::new(Port(link.clone())))?;
        front.install_settings_store(store);
        let renderer = Renderer::new(source, gpu, &front, size, |key| front.current_setting(key))?;
        let rate = recording.map_or(super::smoke::RATE, |recording| recording.manifest.session.rate);
        let step = (1.0 / rate).to_string().parse()?;
        let clock = FrameLoop::new(FrameClock::new(Duration::from_millis(100), Some(step)), true);
        let start = recording.map(|recording| &recording.manifest.session.start);
        Ok(Self {
            front,
            renderer,
            clock,
            link,
            rate,
            notes,
            weather: start
                .map(|start| start.weather.clone())
                .unwrap_or_default()
                .into_iter(),
            target,
            hour: start
                .and_then(|start| start.time_of_day)
                .map(|seconds| f64::from(seconds) / 3600.0),
            environment_set: false,
            placed: BTreeMap::new(),
            first_session: start.is_some_and(|start| start.character.first_session == Some(true)),
            first_session_boxes: BTreeSet::new(),
        })
    }

    pub fn step(&mut self) -> Result<()> {
        self.clock.run(&mut InputFrame {
            front: &mut self.front,
            scene: &self.renderer.scene,
            input: None::<fn(&mut FrontRuntime) -> Result<()>>,
            result: Ok(()),
        });
        self.link.borrow().check_connection()?;
        self.renderer.scene.tick(&mut self.front)?;
        self.observe_first_session();
        Ok(())
    }

    fn observe_first_session(&mut self) {
        if self.first_session {
            self.first_session_boxes.extend(
                self.front
                    .state()
                    .boxes
                    .into_iter()
                    .filter(|posted| posted.role.starts_with(STATUS_WARNING_BOX))
                    .map(|posted| posted.text),
            );
        }
    }

    /// Q-1728: a first session keeps the client's first-session tips (BLC-030 to BLC-033; the replay's settings start
    /// with no tip seen) and its National Point box (IWN-033's status warning boxes); the report names those shown.
    fn note_first_session(&mut self) {
        if !self.first_session {
            return;
        }
        let tips = self
            .front
            .settings_store()
            .effective(TIPS_SEEN)
            .and_then(|setting| setting.value.as_array())
            .into_iter()
            .flatten()
            .filter_map(Value::as_integer)
            .collect::<Vec<_>>();
        self.notes.push(format!(
            "first session (Q-1728): tips seen {tips:?}; status warning boxes shown {:?}",
            self.first_session_boxes
        ));
    }

    pub fn until(&mut self, label: &str, mut ready: impl FnMut(&mut FrontRuntime) -> bool) -> Result<()> {
        let deadline = Instant::now() + TIMEOUT;
        while !ready(&mut self.front) {
            if Instant::now() >= deadline {
                // Name any message the client is showing, such as a login refusal.
                let shown = self
                    .front
                    .state()
                    .boxes
                    .iter()
                    .map(|posted| format!("{}: {}", posted.text_id, posted.text))
                    .collect::<Vec<_>>();
                let shown = if shown.is_empty() {
                    String::new()
                } else {
                    format!(" (showing {})", shown.join("; "))
                };
                let windows = self.front.state().visible_windows.join(", ");
                return Err(format!(
                    "session timed out waiting for {label} on {}{shown}; windows: {windows}",
                    self.front.screen().name()
                )
                .into());
            }
            self.step()?;
            std::thread::sleep(Duration::from_millis(3));
        }
        Ok(())
    }

    /// Q-1005 (REF-033): the replay's character is new, so a release's own entry events may open a quest pop-up,
    /// story scene or story text overlay that the recorded character had long since seen. Before the first
    /// in-world checkpoint, the replay answers or closes each one as a player would, and notes it.
    /// Q-1745: so is a status warning box that holds from entry, such as the National Point box.
    /// Q-1726: a `first_session` character keeps them; they are what its frames show.
    pub fn skip_entry_scene(&mut self, t: f64) {
        if self.first_session {
            return;
        }
        let kind = if self.front.skip_scene() {
            "story scene"
        } else if self.front.story_overlay_skippable() {
            self.front.skip_story_overlay();
            "story text overlay"
        } else if self.front.quest_popup_open() {
            self.front.close_quest_popup();
            "quest pop-up"
        } else if let Some(text) = self.front.close_status_warning_box() {
            // Q-1745: a status warning box that holds from entry (IWN-033) is an entry pop-up too.
            self.notes.push(format!(
                "closed the status warning box {text:?} shown on entry at {t:.1} s (Q-1745)"
            ));
            return;
        } else {
            return;
        };
        self.notes.push(format!(
            "closed a {kind} the release opened on the new character's entry at {t:.1} s (Q-1005)"
        ));
    }

    /// Q-1002: the HP and MP gauges and numbers, as report masks.
    fn vital_masks(&self) -> Vec<Rect> {
        let Some(hud) = self.front.hud.as_ref() else {
            return Vec::new();
        };
        hud.vital_rects(&self.front.ui.windows, &self.front.content.profile)
            .into_iter()
            .filter_map(|[left, top, right, bottom]| {
                let x = u32::try_from(left.max(0)).ok()?;
                let y = u32::try_from(top.max(0)).ok()?;
                let width = u32::try_from(right.saturating_sub(left.max(0)))
                    .ok()
                    .filter(|&w| w > 0)?;
                let height = u32::try_from(bottom.saturating_sub(top.max(0)))
                    .ok()
                    .filter(|&h| h > 0)?;
                Some(Rect([x, y, width, height]))
            })
            .collect()
    }

    fn login(&mut self, recording: &Recording, local_password: Option<&str>) -> Result<()> {
        let start = &recording.manifest.session.start;
        let (account, password, world) = start.login();
        let character = &start.character;
        let (account, character_name) = match self.target {
            Target::Embedded(server) => (server.account_name.as_str(), server.character_name.as_str()),
            Target::External(_) => (
                account.ok_or("external session server needs a preseeded session.start.account")?,
                character
                    .name
                    .as_deref()
                    .ok_or("external session server needs a preseeded character.name")?,
            ),
        };
        let password = local_password
            .or(password)
            .map(str::to_owned)
            .or_else(|| std::env::var("CS_SESSION_PASSWORD").ok())
            .filter(|password| !password.is_empty())
            .ok_or("session needs CS_SESSION_PASSWORD or a synthetic start.account.password")?;
        self.connect(account, password, world)?;
        self.until("character list", |front| {
            let state = front.state();
            state.screen == Screen::CharacterSelect
                && state.ui_input_enabled
                && state.slots.iter().any(Option::is_some)
        })?;
        let (slot, selected) = self
            .front
            .state()
            .slots
            .into_iter()
            .enumerate()
            .find_map(|(slot, entry)| {
                let entry = entry.filter(|entry| entry.name == character_name)?;
                Some((slot as u8, entry))
            })
            .ok_or_else(|| format!("session character {character_name:?} is missing"))?;
        if selected.race != character.race {
            return Err(format!(
                "character race is {}, expected {}; preseed the character",
                selected.race, character.race
            )
            .into());
        }
        self.front.queue_action(ScreenAction::SelectSkipPath);
        self.front.queue_action(ScreenAction::SelectMove { slot });
        self.until("selected character in view", |front| {
            front
                .select_camera()
                .is_none_or(|camera| camera.in_view() == Some(slot) && !camera.playing())
        })?;
        let select = start.screen.map_or_else(
            || {
                recording
                    .traffic
                    .iter()
                    .any(|row| row.direction == Direction::Out && row.message == "SelectCharacter")
                    || recording
                        .steps
                        .iter()
                        .find_map(|step| match &step.action {
                            Action::Click { control, .. }
                            | Action::Dclick { control, .. }
                            | Action::Rclick { control, .. } => control.as_deref(),
                            _ => None,
                        })
                        .is_some_and(|control| control.starts_with("character_select."))
            },
            |screen| screen == StartScreen::CharacterSelect,
        );
        if select {
            // A character-select recording drives the transition through its first input steps.
            // Setup on entry uses the same commands as a session that starts in the world.
            return Ok(());
        }
        self.front.queue_action(ScreenAction::SelectStart);
        self.until("world arrival", world_ready)?;
        self.setup(recording)?;
        let clock = arrive::Clock::new(&recording.steps, self.rate, arrive::ARRIVE_WAIT);
        self.apply_environment(0, &clock)?;
        Ok(())
    }

    pub fn connect_smoke(&mut self, account: &str) -> Result<()> {
        let password = self
            .target
            .endpoint()
            .password
            .clone()
            .ok_or("missing smoke account password")?;
        self.connect(account, password, None)
    }

    fn connect(&mut self, account: &str, password: String, world: Option<u16>) -> Result<()> {
        self.until("startup", |front| {
            matches!(front.screen(), Screen::Splash | Screen::Login)
        })?;
        if self.front.screen() == Screen::Splash {
            self.front.queue_action(ScreenAction::SplashSkip);
        }
        self.until("login screen", |front| front.screen() == Screen::Login)?;
        // The client drops a login whose fields exceed the release's limits without a message, so name them here.
        let profile = &self.front.content.profile;
        for (field, value, key, default) in [
            ("account", account, "front.login.account_max_bytes", 20),
            (
                "password",
                password.as_str(),
                "front.login.password_max_bytes",
                128,
            ),
        ] {
            let limit = profile.int(key).unwrap_or(default);
            if value.len() as i64 > limit {
                return Err(format!(
                    "session {field} is {} bytes; the release allows {limit} ({key})",
                    value.len()
                )
                .into());
            }
        }
        self.front.queue_action(ScreenAction::LoginSubmit {
            account: Credential(account.into()),
            password: Credential(password),
        });
        self.until("world list", |front| !front.worlds().is_empty())?;
        let world = self
            .front
            .worlds()
            .iter()
            .find(|entry| world.is_none_or(|id| entry.id == id))
            .ok_or("requested session world is missing")?
            .id;
        self.front.queue_action(ScreenAction::WorldListConnect { world });
        Ok(())
    }

    pub fn save_frame(&mut self, path: &Path) -> Result<()> {
        let time = self.front.front_time().now;
        let frame =
            self.renderer
                .frame_with_categories(&mut self.front, None, time, (time, 0.0), false, false)?;
        cs_engine::capture::images::write_png(path, &frame.image)?;
        Ok(())
    }

    fn setup(&mut self, recording: &Recording) -> Result<()> {
        let start = &recording.manifest.session.start;
        if let Target::Embedded(server) = self.target
            && !start.notices.is_empty()
        {
            // The replay send hook is available once the character is resident.
            server.send_entry_notices(&start.notices)?;
            self.link
                .borrow_mut()
                .wait_for_world("session.start.notices", |message| {
                    Ok(matches!(message, ServerMessage::NoticeLines { lines } if lines == &start.notices))
                })?;
            // Apply the notice before any checkpoint on this arrival frame.
            let time = self.front.front_time();
            self.renderer
                .scene
                .step_front(&mut self.front, FrameStep::Network, time);
        }
        if let Target::Embedded(server) = self.target
            && !start.strip.is_empty()
        {
            // Q-1735: the start's event strip items, as WAR-112 sends them on entry.
            server.send_entry_strip(&start.strip)?;
            let count = start.strip.len();
            self.link
                .borrow_mut()
                .wait_for_world("session.start.strip", |message| {
                    Ok(matches!(
                        message,
                        ServerMessage::StripItems { op: StripOp::Set, items, .. } if items.len() == count
                    ))
                })?;
            let time = self.front.front_time();
            self.renderer
                .scene
                .step_front(&mut self.front, FrameStep::Network, time);
        }
        let character = &start.character;
        let zone = match &character.zone {
            Zone::Row(id) => *id,
            Zone::Asset(id) => find_zone(&self.front.content, &id.parse()?)
                .ok_or_else(|| PrerequisiteMissing(format!("converted zone {id}")))?,
        };
        if matches!(self.target, Target::External(_)) {
            self.setup_external(recording, zone)?;
        }
        if let Some(hour) = self.hour {
            self.environment_command(&format!("time {hour}"))?;
        }
        let player = self
            .front
            .world_player()
            .ok_or("no world character for session setup")?;
        let own = self
            .front
            .world_entities()
            .and_then(|store| store.own_entity())
            .ok_or("no own entity for session setup")?;
        let position = own.motion.displayed.position.to_array();
        let heading = own.motion.displayed.heading;
        let angle = clockwise_radians(character.heading);
        if player.zone != zone
            || position
                .into_iter()
                .zip(character.position)
                .any(|(a, b)| (a - b).abs() > 0.05)
        {
            self.notes.push(format!(
                "wanted zone {zone} position {:?}, reached zone {} position {:?}",
                character.position, player.zone, position
            ));
        }
        if cs_world::movement::angle_delta(heading, angle).abs() > 0.01 {
            self.notes.push(format!(
                "wanted heading {}°, reached {}°",
                character.heading,
                (-heading.to_degrees()).rem_euclid(360.0)
            ));
        }
        if let Some(Camera::Pose(pose)) = &start.camera {
            let controls = self
                .front
                .world_controls
                .as_mut()
                .ok_or("camera setup needs world controls")?;
            pose.apply(&mut controls.camera, heading);
        }
        self.notes.extend(
            self.front.setup_replay_hotkeys(
                start.hotkey_page,
                start.hotkeys.iter().filter_map(|hotkey| {
                    hotkey
                        .skill
                        .as_ref()
                        .and_then(Id::number)
                        .map(|skill| (hotkey.page, hotkey.slot, skill))
                }),
                start
                    .skills
                    .iter()
                    .chain(&character.skills)
                    .filter_map(|id| id.number()),
            )?,
        );
        self.notes.extend(
            self.front.replay_inventory_differences(
                character.money.or(start.money),
                start
                    .inventory
                    .iter()
                    .chain(&character.inventory)
                    .filter_map(|item| item.item.number().map(|number| (item.slot, number, item.count))),
            ),
        );
        for id in start
            .skills
            .iter()
            .chain(&character.skills)
            .chain(start.hotkeys.iter().filter_map(|key| key.skill.as_ref()))
        {
            if id.number().is_none() {
                self.notes.push(format!("unmapped skill id {id:?}"));
            }
        }
        for hotkey in &start.hotkeys {
            if let Some(item) = &hotkey.item {
                self.notes.push(format!(
                    "hotkey page {} slot {}: item {item:?} on the bar is not seeded",
                    hotkey.page, hotkey.slot
                ));
            }
        }
        match self.target {
            Target::Embedded(server) => {
                let position = self
                    .front
                    .world_player()
                    .ok_or("placement setup needs a world character")?
                    .position;
                // NQS-061: the server ignores an invitation sent within `party.invite_interval` of the last one.
                let mut pacing = server.party_invite_pacing();
                for (id, bot) in &server.players {
                    self.placed.insert(id.clone(), Placed::player(bot));
                    if bot.party {
                        pacing.wait();
                        let request = crate::session::m10::ClientMessage::PartyInvite {
                            name: bot.name.clone(),
                        };
                        Port(self.link.clone()).send_m10(request)?;
                        self.link.borrow_mut().wait_for_world(
                            "the placed player to join the party",
                            |message| match message {
                                ServerMessage::PartyMember { member } => Ok(member.id == bot.character.0),
                                ServerMessage::PartyRefused { code, .. } => {
                                    Err(format!("replay party invitation refused: {code:?}").into())
                                }
                                _ => Ok(false),
                            },
                        )?;
                    }
                }
                for placement in start
                    .placements
                    .iter()
                    .filter(|placement| placement.kind != PlacementKind::Player)
                {
                    let npc = server
                        .spawn(placement, position, heading)
                        .map_err(|error| format!("placement {:?}: {error}", placement.id))?;
                    // REF-020A (Q-1749): a corpse is in place once the character's client has its death, which it
                    // gets only when the corpse is within the character's view range; one beyond it is noted.
                    let unseen = placement
                        .dead
                        .then(|| server.corpse_out_of_view(&placement.id, position, &npc))
                        .flatten();
                    if let Some(note) = unseen {
                        self.notes.push(note);
                    } else if placement.dead {
                        let id = npc.id;
                        self.link.borrow_mut().wait_for_world(
                            &format!("placement {:?}'s corpse", placement.id),
                            |message| {
                                Ok(match message {
                                    ServerMessage::Death { id: dead, .. } => *dead == id,
                                    ServerMessage::EntitySpawn {
                                        id: spawned, state, ..
                                    } => *spawned == id && state & state_bits::DEAD != 0,
                                    _ => false,
                                })
                            },
                        )?;
                    }
                    self.placed.insert(placement.id.clone(), npc);
                }
            }
            Target::External(_)
                if start.clan.is_some()
                    || start.party.is_some()
                    || !start.letters.is_empty()
                    || !start.placements.is_empty()
                    || !start.server_events.is_empty()
                    || start.war.is_some() =>
            {
                return Err(
                    "clan, letters, placements, server_events and war require embedded replay".into(),
                );
            }
            Target::External(_) => {}
        }
        if start.npcs.is_some() {
            self.notes
                .push("npcs scenario setup is unavailable for this replay".into());
        }
        Ok(())
    }

    // Preserve standalone recording against a caller-supplied, precreated character.
    fn setup_external(&mut self, recording: &Recording, zone: u16) -> Result<()> {
        let start = &recording.manifest.session.start;
        let c = &start.character;
        let player = self
            .front
            .world_player()
            .ok_or("no world character for session setup")?;
        let [x, _, z] = c.position;
        let [px, _, pz] = player.position;
        let mut commands = Vec::new();
        if player.zone != zone || (x - px).abs().max((z - pz).abs()) > 0.005 {
            let settings = HudSettings::from_profile(&self.front.content.profile);
            let displayed_z = z * f32::from(settings.coords_z_sign);
            commands.push(format!("goto {zone} {x} {displayed_z}"));
        }
        let summary = &player.character.summary;
        if summary.class != c.class {
            commands.push(format!("class {}", c.class));
        }
        if summary.level != c.level {
            commands.push(format!("level {}", c.level));
        }
        let mut equipment = BTreeMap::new();
        for entry in start.equipment.iter().chain(&c.equipment) {
            let (slot, id) = match entry {
                Equipment::Slotted(slot, id) => (Some(slot), id),
                Equipment::Item(id) => (None, id),
            };
            let Some(item) = id.number() else {
                self.notes.push(format!("unmapped equipment id {id:?}"));
                continue;
            };
            if item == 0 && slot.is_none() {
                continue;
            }
            let slots = self.front.content.item_slots(item);
            let slot = match slot {
                Some(Slot::Name(slot)) => Some(slot.clone()),
                Some(Slot::Index(slot)) => Some(slot.to_string()),
                None => slots
                    .iter()
                    .map(u8::to_string)
                    .find(|slot| !equipment.contains_key(slot)),
            };
            let Some(slot) = slot else {
                self.notes.push(format!("equipment {item} has no free slot"));
                continue;
            };
            if slot.is_empty() || slot.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return Err(format!("invalid equipment slot {slot:?}").into());
            }
            if equipment.insert(slot.clone(), item).is_some() {
                return Err(format!("two start items target slot {slot:?}").into());
            }
            let equipped = summary
                .equipment
                .iter()
                .find(|entry| entry.slot.to_string() == slot);
            if equipped.map_or(0, |entry| entry.item) != item {
                commands.push(format!("equip {slot} {item}"));
            }
        }
        for command in commands {
            self.gm(&command)?;
            self.until("world after GM setup", world_ready)?;
        }
        Ok(())
    }

    fn environment_command(&mut self, line: &str) -> Result<()> {
        let Target::Embedded(server) = self.target else {
            return self.gm(line);
        };
        let zone = self
            .front
            .world_player()
            .ok_or("environment setup needs a world character")?
            .zone;
        // GM accounts can be immune to damage and ignored by NPCs. Scope the elevated
        // privilege to the environment command so the script can play as a normal character.
        server.gm_level(zone, true)?;
        let sent = self.gm(line);
        let restored = server.gm_level(zone, false);
        sent.and(restored)
    }

    fn gm(&mut self, line: &str) -> Result<()> {
        self.front
            .send_world(ClientMessage::GmCommand { line: line.into() })?;
        let (ok, text) = self.link.borrow_mut().gm_result()?;
        if !ok {
            self.notes.push(format!("GM {line} refused: {text}"));
        }
        Ok(())
    }

    /// Applies the start's time of day and each weather change due by `tick` on the replay's `clock` (Q-1746).
    fn apply_environment(&mut self, tick: u64, clock: &arrive::Clock) -> Result<()> {
        if !world_ready(&mut self.front) {
            return Ok(());
        }
        if !self.environment_set && self.hour.is_some() {
            self.environment_set = self.renderer.scene.session_environment(self.hour, None)?;
        }
        while self
            .weather
            .as_slice()
            .first()
            .is_some_and(|weather| clock.tick(weather.t).is_some_and(|due| due <= tick))
        {
            let Some(weather) = self.weather.next() else { break };
            if weather.preset != 0 {
                self.environment_command(&format!("weather {} {}", weather.preset, weather.amount))?;
                self.renderer.scene.session_environment(
                    None,
                    Some(WeatherState {
                        preset: weather.preset as u8,
                        intensity: f32::from(weather.amount),
                    }),
                )?;
            }
        }
        Ok(())
    }

    fn fire(&mut self, index: usize, timed: &TimedEvent) -> Result<()> {
        let Target::Embedded(server) = self.target else {
            return Err("server_events require embedded replay".into());
        };
        let player = self
            .front
            .world_player()
            .ok_or("server event requires a world character")?;
        let progress = (player.character.summary.level, player.character.experience);
        let own = self
            .front
            .world_entities()
            .and_then(|store| store.own())
            .ok_or("server event requires a local entity")?;
        if let Event::Durability { slot, value, max } = &timed.event {
            // Q-1734: a `max` other than the release maximum is noted; the GM command uses the release maximum.
            let note = server.verify_durability(&player.character.summary.equipment, slot, *max)?;
            self.notes.extend(note);
            let zone = player.zone;
            server.gm_level(zone, true)?;
            let sent = self.front.send_world(ClientMessage::GmCommand {
                line: format!("durability {} {value}", slot.argument()),
            });
            let response = sent
                .map_err(Into::into)
                .and_then(|()| self.link.borrow_mut().gm_result());
            let restored = server.gm_level(zone, false);
            let (applied, message) = response?;
            restored?;
            if !applied {
                return Err(format!("durability setup refused: {message}").into());
            }
            return Ok(());
        }
        let bot_move = match &timed.event {
            Event::RemoteMove { entity, x, z, .. } => server
                .players
                .get(entity)
                .map(|bot| bot.enter.entity)
                .filter(|&id| {
                    self.front
                        .world_entities()
                        .is_some_and(|world| world.get(id).is_some())
                })
                .map(|id| (id, *x, *z)),
            _ => None,
        };
        let expected = match &timed.event {
            Event::Die { entity, .. } if entity.as_deref().is_none_or(setup::is_own) => Some("Death"),
            // REF-020A: a placed NPC's death, where the character's client has the NPC.
            Event::Die { entity: Some(id), .. }
                if !server.players.contains_key(id)
                    && self.placed.get(id).is_some_and(|placed| {
                        self.front
                            .world_entities()
                            .is_some_and(|world| world.get(placed.id).is_some())
                    }) =>
            {
                Some("Death")
            }
            // The member's party gets its status; the character its own status update.
            Event::PartyStatus { member, .. } => Some(if setup::is_own(member) {
                "StatusUpdate"
            } else {
                "PartyStatus"
            }),
            Event::Experience { amount, percent }
                if server.experience_change(*amount, *percent, progress)? != 0 =>
            {
                Some("SelfStats")
            }
            Event::ZoneChange { zone, .. } => Some(if server.destination(zone)? == player.zone {
                "Teleport"
            } else {
                "ZoneChange"
            }),
            Event::NoticeTop { .. } | Event::LogosShout { .. } => Some("Notice"),
            Event::Whisper { .. } => Some("ChatReceive"),
            Event::WarOpen { .. } => Some("WarState"),
            Event::WarmapFlags { .. } => Some("WarObjectives"),
            Event::WarmapScore { .. } => Some("WarScore"),
            Event::WarmapFlagChange { .. } => Some("WarObjectiveChange"),
            // A placed player's request: what the character's client gets from it.
            Event::TradeRequest { .. } => Some("TradeAsked"),
            Event::TradeOffer { .. } => Some("TradeOffers"),
            Event::TradeDecide { .. } | Event::TradeCancel { .. } => Some("TradeState"),
            Event::PartyInvite { .. } => Some("PartyInvited"),
            Event::AllianceInvite { .. } => Some("AllianceInvited"),
            Event::RoomJoin { .. } => Some("RoomEvent"),
            Event::RoomChat { .. } => Some("RoomLine"),
            _ => None,
        };
        let required = expected.map(|name| self.link.borrow().next_message(name));
        if let Event::AllianceJoin { clan, main } = &timed.event
            && main.as_deref().is_none_or(setup::is_own)
        {
            // CSS-070: joining the character's alliance takes the character's invitation, which the replay's own
            // client sends as the game client does; the clan's chief accepts it.
            let target = server.alliance_join_target(clan)?;
            Port(self.link.clone())
                .send_m11(crate::session::m11::ClientMessage::AllianceInvite { target })?;
            self.link.borrow_mut().wait_for_world(
                "the character's alliance invitation to end",
                |message| match message {
                    ServerMessage::SocialResult {
                        action: crate::session::social::SocialAction::AllianceInvite,
                        code,
                        ..
                    } if *code == crate::session::social::SocialCode::Ok => Ok(true),
                    ServerMessage::SocialResult {
                        action: crate::session::social::SocialAction::AllianceInvite,
                        code,
                        ..
                    } => Err(format!("the character's alliance invitation was refused: {code:?}").into()),
                    _ => Ok(false),
                },
            )?;
            server.alliance_joined(clan)?;
            // Q-1747: the report notes the invitation the replay's own client sent.
            self.notes.push(format!(
                "sent the character's alliance invitation to {clan:?}'s chief at {:.1} s (Q-1747)",
                timed.t
            ));
            return Ok(());
        }
        let skipped = server.fire(
            &timed.event,
            EventContext {
                zone: player.zone,
                progress,
                heading: player.heading,
                own,
                tick: player.tick,
                placed: &mut self.placed,
                index,
            },
        )?;
        // REF-020A (Q-1749): an event that changed nothing sent nothing, so it is noted and not waited for.
        if let Some(note) = skipped {
            self.notes.push(format!("{note} ({:.1} s)", timed.t));
            return Ok(());
        }
        if let Event::QuestMenu { greeting, npc } = &timed.event {
            // NQS-005: the quest list, or at an NPC with one quest and no `more`, that quest's dialogue.
            self.link.borrow_mut().wait_for_world(
                &format!("quest_menu (greeting {greeting}, NPC {npc})'s quest list"),
                |message| {
                    Ok(matches!(
                        message,
                        ServerMessage::NpcQuestList { .. } | ServerMessage::NpcDialog { .. }
                    ))
                },
            )?;
        }
        if let Some(required) = required {
            self.link.borrow_mut().wait_for(&required).map_err(|error| {
                // A placed player's request the server refused leaves the character's client without the reply.
                let refused = server.refusals(&timed.event);
                if refused.is_empty() {
                    error
                } else {
                    format!("{error} ({})", refused.join("; ")).into()
                }
            })?;
        }
        if let Some((entity, x, z)) = bot_move {
            self.link
                .borrow_mut()
                .wait_for_world("the placed player's movement update", |message| {
                    Ok(
                        matches!(message, ServerMessage::EntityMove { id, position: [px, _, pz], .. }
                    if *id == entity && (x - px).abs() < 0.01 && (z - pz).abs() < 0.01),
                    )
                })?;
        }
        Ok(())
    }

    pub fn drive(
        &mut self,
        recording: &Recording,
        mut report: Option<&mut Report<'_>>,
        mut recorder: Option<&mut Recorder<'_>>,
    ) -> Result<()> {
        let mut gestures = input::Gestures::default();
        let mut steps = recording.steps.iter().enumerate().peekable();
        let mut traffic = recording.traffic.iter().peekable();
        let mut server_events = recording
            .manifest
            .session
            .start
            .server_events
            .iter()
            .enumerate()
            .peekable();
        let mut required = BTreeMap::new();
        // REF-033 (Q-1746): recorded times after an `arrive` step count from the run's own arrival.
        let mut clock = arrive::Clock::new(&recording.steps, self.rate, arrive::ARRIVE_WAIT);
        let motion_end = recording
            .checkpoints
            .iter()
            .map(|checkpoint| {
                let tail = if checkpoint.kind == model::Kind::Motion && checkpoint.draw_rate < self.rate {
                    1.0 / checkpoint.draw_rate
                } else {
                    0.0
                };
                checkpoint.t + checkpoint.settle + tail
            })
            .fold(0.0, f64::max);
        let weather_end = self.weather.as_slice().last().map(|change| change.t);
        let mut setup_on_arrival = self.front.screen() == Screen::CharacterSelect;
        let character = &recording.manifest.session.start.character;
        let no_start_stats = character.stats.is_empty() && character.free_stat_points.is_none();
        let mut entry_scene_deadline = if setup_on_arrival {
            None
        } else {
            first_world_checkpoint(&recording.checkpoints, 0.0)
        };
        // A session that starts in the world has arrived by its first frame.
        let mut in_world = !setup_on_arrival && world_ready(&mut self.front);
        if in_world {
            self.settle(&mut clock, report.as_deref_mut(), ArrivalKind::World, 0)?;
        }
        let frame_duration = Duration::from_secs_f64(1.0 / self.rate);
        self.link.borrow_mut().start();
        for tick in 0..=u64::from(cs_engine::capture::model::MAX_TICKS) {
            let next_frame = Instant::now() + frame_duration;
            let t = tick as f64 / self.rate;
            self.link.borrow_mut().time(t);
            if entry_scene_deadline
                .is_some_and(|deadline| clock.run_time(deadline).is_none_or(|deadline| t < deadline))
            {
                self.skip_entry_scene(t);
            }
            if !setup_on_arrival {
                self.apply_environment(tick, &clock)?;
            }
            while let Some((index, event)) =
                server_events.next_if(|(_, event)| clock.tick(event.t).is_some_and(|due| due <= tick))
            {
                if setup_on_arrival || !world_ready(&mut self.front) {
                    // The session time is the replay's own: while the character is still entering the world
                    // or a zone, the timeline holds at this tick, as it does for the traffic a step waits for.
                    let initial = self.arrival(setup_on_arrival);
                    hold_for_world(
                        &SystemClock::new(),
                        WORLD_HOLD,
                        (index + 1, event.t),
                        initial,
                        || {
                            self.step()?;
                            Ok(self.arrival(setup_on_arrival))
                        },
                    )?;
                    if setup_on_arrival {
                        let arrival =
                            self.settle(&mut clock, report.as_deref_mut(), ArrivalKind::World, tick)?;
                        entry_scene_deadline =
                            self.arrive(recording, arrival.map_or(t, |arrive| arrive.t))?;
                        setup_on_arrival = false;
                        self.apply_environment(tick, &clock)?;
                    }
                }
                self.fire(index, event).map_err(|error| {
                    format!("server_events entry {} at t={}: {error}", index + 1, event.t)
                })?;
            }
            // Network responses are applied at F4, before gesture targets are resolved at F5.
            let mut due = Vec::new();
            while let Some(&(index, step)) = steps.peek() {
                if let Action::Arrive { what } = step.action {
                    // REF-033 (Q-1746): what follows waits for the run's own arrival, for at most the bound.
                    if clock.settled(index) {
                        steps.next();
                        continue;
                    }
                    if clock.overdue(tick) {
                        return Err(format!(
                            "session failed at steps.toml step {} (arrive {}, t = {}): the client drew no first {} \
                             frame within {} s",
                            index + 1,
                            what.name(),
                            step.t,
                            what.name(),
                            arrive::ARRIVE_WAIT.as_secs()
                        )
                        .into());
                    }
                    break;
                }
                if clock.input_tick(index, step.t).is_none_or(|due| due > tick) {
                    break;
                }
                while let Some(row) = traffic.next_if(|row| row.t < step.t) {
                    // Q-998: traffic before the session's zero is context only, never waited for.
                    if row.t >= 0.0 && row.direction == Direction::In && traffic::gate(&row.message) {
                        *required.entry(row.message.clone()).or_default() += 1;
                    }
                }
                if !matches!(step.action, Action::Wait {} | Action::Mark { .. }) {
                    self.link.borrow_mut().wait_for(&required)?;
                }
                if let Some(report) = report.as_mut() {
                    report.action(index, tick);
                }
                due.push((index, step));
                steps.next();
            }
            let mut reported = Vec::new();
            let mut host = InputFrame {
                front: &mut self.front,
                scene: &self.renderer.scene,
                input: Some(|front: &mut FrontRuntime| {
                    front.sync_story_windows();
                    for (index, step) in due {
                        let entity_point = |name: &str| -> Result<_> {
                            let entity = self
                                .placed
                                .get(name)
                                .and_then(|placed| front.world_entities()?.get(placed.id))
                                .ok_or_else(|| format!("placement {name:?} is outside the visible world"))?;
                            let [x, y] = self
                                .renderer
                                .scene
                                .session_entity_point(entity)
                                .ok_or_else(|| format!("placement {name:?} is outside the viewport"))?;
                            Ok(cs_platform::input::CursorPosition {
                                x: f64::from(x),
                                y: f64::from(y),
                            })
                        };
                        let hidden = gestures
                            .schedule(
                                &step.action,
                                input::Controls {
                                    windows: &front.ui.windows,
                                    messages: &front.ui.messages,
                                    ids: Some((&front.content.profile, &front.content.tables)),
                                },
                                entity_point,
                                tick,
                                self.rate,
                            )
                            .map_err(|error| {
                                let refused = window_refusal(front, &error.to_string());
                                format!("step {} ({:?}): {error}{refused}", index + 1, step.action)
                            })?;
                        // REF-033 (Q-1735): a named control not shown at the step is reported, not failed; the step
                        // pressed its window pixel.
                        for input::Hidden {
                            reason,
                            pixel: [x, y],
                        } in hidden
                        {
                            let refused = window_refusal(front, &reason);
                            reported.push(format!(
                                "step {} ({:?}): {reason}{refused}; pressed the step's pixel [{x}, {y}]",
                                index + 1,
                                step.action
                            ));
                        }
                    }
                    for event in gestures.take(tick) {
                        front.queue_input(event);
                    }
                    Ok(())
                }),
                result: Ok(()),
            };
            self.clock.run(&mut host);
            host.result?;
            self.notes.append(&mut reported);
            self.link.borrow().check_connection()?;
            let arrived = setup_on_arrival && world_ready(&mut self.front);
            if arrived {
                let arrival = self.settle(&mut clock, report.as_deref_mut(), ArrivalKind::World, tick)?;
                entry_scene_deadline = self.arrive(recording, arrival.map_or(t, |arrive| arrive.t))?;
                setup_on_arrival = false;
            }
            // Q-1746: the first frame of a new zone after its loading, while an `arrive` step awaits one.
            let ready = !setup_on_arrival && clock.pending().is_some() && world_ready(&mut self.front);
            if ready && !in_world && !arrived {
                self.settle(&mut clock, report.as_deref_mut(), ArrivalKind::Zone, tick)?;
            }
            in_world = ready;
            self.renderer.scene.tick(&mut self.front)?;
            self.observe_first_session();
            if arrived {
                self.apply_environment(tick, &clock)?;
            }
            while self.front.poll_world().is_some() {}
            let mut windows = layout_windows(&self.front);
            let compare = report
                .as_mut()
                .map(|report| report.observe(self.front.screen().name(), &windows, tick))
                .transpose()?
                .unwrap_or(false);
            if compare && let Some(report) = report.as_mut() {
                if still_holds(!setup_on_arrival, report.compares_timed_still(), || {
                    self.arrival(false)
                }) {
                    // A still is the UI and world at rest (REF-030): a zone change the replay is still loading
                    // holds the timeline at this tick, as for a timed server event. A world that does not arrive
                    // within the bound is compared as it stands, so the report shows it.
                    hold_while_entering(&SystemClock::new(), WORLD_HOLD, Arrival::Entering, || {
                        self.step()?;
                        Ok(self.arrival(false))
                    })?;
                    while self.front.poll_world().is_some() {}
                    windows = layout_windows(&self.front);
                }
                let rendered = self.image(tick, report.wants_categories())?;
                let vary = if no_start_stats {
                    self.vital_masks()
                } else {
                    Vec::new()
                };
                report.frame(
                    tick,
                    &rendered.image,
                    rendered.categories.as_ref(),
                    &windows,
                    &vary,
                )?;
            }
            if let Some(recorder) = recorder.as_mut().filter(|writer| writer.wants(tick)) {
                recorder.frame(tick, self.image(tick, false)?.image, &windows)?;
            }
            let weather_tail = weather_end.and_then(|t| clock.tick(t)).unwrap_or_default();
            if clock
                .run_time(motion_end)
                .is_some_and(|end| tick >= ((end * self.rate).ceil() as u64).max(weather_tail))
                && steps.peek().is_none()
                && server_events.peek().is_none()
                && gestures.is_empty()
                && !report
                    .as_ref()
                    .is_some_and(|report| report.has_scheduled_frames())
            {
                self.note_first_session();
                return Ok(());
            }
            // The server has its own clock. Pace the connection while the simulation always uses 1/rate.
            std::thread::sleep(next_frame.saturating_duration_since(Instant::now()));
        }
        Err("session exceeded the fixed frame limit".into())
    }

    /// REF-033 (Q-1746): the run drew its own first world or zone frame at `tick`. Settles the awaited `arrive` step of
    /// that kind, if any, on the replay's clock and in the report, and notes both arrival times.
    fn settle(
        &mut self,
        clock: &mut arrive::Clock,
        report: Option<&mut Report<'_>>,
        what: ArrivalKind,
        tick: u64,
    ) -> Result<Option<arrive::Arrive>> {
        let Some(arrive) = clock.arrive(what, tick) else {
            return Ok(None);
        };
        if let Some(report) = report {
            report.arrive(arrive.step, tick)?;
        }
        self.notes.push(format!(
            "arrive step {} ({}): the run drew its first {} frame at {} s, the recording at {} s; later steps and \
             frames follow from the run's (Q-1746)",
            arrive.step + 1,
            what.name(),
            what.name(),
            tick as f64 / self.rate,
            arrive.t
        ));
        Ok(Some(arrive))
    }

    /// A character-select recording's character has arrived in the world at `t`: apply the start state and
    /// return the deadline for closing entry scenes (Q-1005).
    fn arrive(&mut self, recording: &Recording, t: f64) -> Result<Option<f64>> {
        self.setup(recording)?;
        let deadline = first_world_checkpoint(&recording.checkpoints, t);
        if deadline.is_some_and(|deadline| t < deadline) {
            self.skip_entry_scene(t);
        }
        Ok(deadline)
    }

    /// Whether the world a timed server event needs is ready, still on its way, or out of reach.
    fn arrival(&mut self, setup_on_arrival: bool) -> Arrival {
        if world_ready(&mut self.front) {
            return Arrival::Ready;
        }
        let state = self.front.state();
        if state.exit_code.is_some() {
            return Arrival::Lost;
        }
        match state.screen {
            // A first zone or a zone change still loading its entities.
            Screen::World => Arrival::Entering,
            // A failed zone set never sends `ZoneReady` (ZON-091).
            Screen::Loading if !self.front.zone_load_failed() => Arrival::Entering,
            // A character-select recording's selection is on its way to the server.
            Screen::CharacterSelect if setup_on_arrival && !state.ui_input_enabled => Arrival::Entering,
            _ => Arrival::Lost,
        }
    }

    fn image(&mut self, tick: u64, world_categories: bool) -> Result<super::super::render::Rendered> {
        let time = tick as f64 / self.rate;
        self.renderer
            .frame_with_categories(&mut self.front, None, time, (time, 0.0), false, world_categories)
    }
}

fn apply_settings(store: &mut SettingsStore, settings: &BTreeMap<String, Value>) -> Result<Vec<String>> {
    fn flatten<'a>(
        settings: &mut BTreeMap<String, &'a Value>,
        schema: &Schema,
        key: String,
        value: &'a Value,
    ) {
        if let Value::Table(table) = value
            && !schema.contains_key(&key)
        {
            for (name, value) in table {
                flatten(settings, schema, format!("{key}.{name}"), value);
            }
        } else {
            settings.insert(key, value);
        }
    }

    let mut flat = BTreeMap::new();
    for (key, value) in settings {
        flatten(&mut flat, store.schema(), key.clone(), value);
    }
    let [width, height] = model::VIEWPORT;
    let mut flags = vec![
        "video.window_mode='windowed'".into(),
        format!("video.resolution=[{width},{height}]"),
    ];
    let mut applied = Vec::new();
    let mut notes = Vec::new();
    for (key, value) in flat {
        match key.as_str() {
            "video.window_mode" => {
                if value.as_str() != Some("windowed") {
                    notes.push(format!("Session replay uses windowed framing for {key}"));
                }
                continue;
            }
            "video.resolution" => {
                if value.as_array().is_none_or(|size| {
                    !matches!(size.as_slice(), [Value::Integer(w), Value::Integer(h)] if [*w, *h] == model::VIEWPORT.map(i64::from))
                }) {
                    notes.push(format!("Session replay fixes {key} at 1024 × 768"));
                }
                continue;
            }
            "effects.primitive_limit" => {
                notes.push(format!("The replay renderer uses the profile's {key}"));
                continue;
            }
            "custom.sound_duplicate" => {
                notes.push(format!("The client has no {key} setting"));
                continue;
            }
            _ => {}
        }
        let flag = format!("{key}={value}");
        match SettingFlags::parse([flag.as_str()]).and_then(|flags| flags.validate(store.schema())) {
            Ok(_) => {
                flags.push(flag);
                applied.push((key, value));
            }
            Err(error @ FlagError::Unknown(_)) => return Err(error.into()),
            Err(error) => notes.push(format!("Could not apply {key} ({error})")),
        }
    }
    store.set_flags(&SettingFlags::parse(flags.iter().map(String::as_str))?)?;
    store.poll();
    for (key, value) in applied {
        if store.applied(&key) != Some(value) {
            notes.push(format!("Replay uses the effective client value for {key}"));
        }
    }
    Ok(notes)
}

/// For a step whose control's window is closed, the rule by which the client last refused to open that window, if
/// it did (REF-033).
fn window_refusal(front: &FrontRuntime, reason: &str) -> String {
    front
        .capture_window_refusal
        .as_ref()
        .filter(|(window, _)| reason.starts_with(&format!("window {window:?} is closed")))
        .map(|(_, rule)| format!(" (the client refused to open it: {rule})"))
        .unwrap_or_default()
}

/// The visible registry windows drawn from a layout: the UI layer the report scores (REF-034).
fn layout_windows(front: &FrontRuntime) -> Vec<Window> {
    front
        .visible_windows()
        .filter(|(_, window)| window.layout_asset().is_some())
        .map(|(_, window)| Window {
            name: window.name().into(),
            rect: window.rect(),
        })
        .collect()
}

pub(super) fn world_ready(front: &mut FrontRuntime) -> bool {
    front.screen() == Screen::World
        && !front.changing_world_zone()
        && front.world_entities().is_some_and(|store| !store.loading())
}

/// Where the session stands relative to the world a timed server event needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Arrival {
    Ready,
    /// Entering the world or a zone; the world can still arrive.
    Entering,
    /// Out of the world with nothing on its way, so the world cannot arrive without more input.
    Lost,
}

/// Holds the session's timeline for the world `server_events` entry `entry` at `t` needs: while the world is
/// `Entering`, `advance` steps the front end once and reports the session's state again. Fails once the world can
/// no longer arrive or `bound` has passed on `clock`.
fn hold_for_world(
    clock: &impl TimeSource,
    bound: Duration,
    (entry, t): (usize, f64),
    arrival: Arrival,
    advance: impl FnMut() -> Result<Arrival>,
) -> Result<()> {
    if hold_while_entering(clock, bound, arrival, advance)? == Arrival::Ready {
        Ok(())
    } else {
        Err(format!("server_events entry {entry} at t={t} needs an active world").into())
    }
}

/// Steps the front end through `advance` while the world is `Entering`, for at most `bound` on `clock`, and
/// returns where the session then stands.
fn hold_while_entering(
    clock: &impl TimeSource,
    bound: Duration,
    mut arrival: Arrival,
    mut advance: impl FnMut() -> Result<Arrival>,
) -> Result<Arrival> {
    let deadline = clock.elapsed() + bound;
    while arrival == Arrival::Entering && clock.elapsed() < deadline {
        clock.sleep(HOLD_PAUSE);
        arrival = advance()?;
    }
    Ok(arrival)
}

/// Whether a frame compared now holds the timeline for the world: a `still` on the session's clock
/// (`timed_still`, REF-030's UI and world at rest), once the character is `in_world`, while a zone change is still
/// loading. The front end before the first arrival, motion and frames with their own `align` keep the session's
/// time, and the world is not asked about then.
fn still_holds(in_world: bool, timed_still: bool, arrival: impl FnOnce() -> Arrival) -> bool {
    in_world && timed_still && arrival() == Arrival::Entering
}

fn first_world_checkpoint(checkpoints: &[model::Checkpoint], arrival: f64) -> Option<f64> {
    checkpoints
        .iter()
        .map(|checkpoint| checkpoint.t)
        .filter(|&t| t >= arrival)
        .min_by(f64::total_cmp)
}

struct InputFrame<'a, F> {
    front: &'a mut FrontRuntime,
    scene: &'a Scene,
    input: Option<F>,
    result: Result<()>,
}

impl<F: FnOnce(&mut FrontRuntime) -> Result<()>> FrameHost for InputFrame<'_, F> {
    fn step(&mut self, step: FrameStep, time: FrameTime) {
        if step == FrameStep::Ui
            && let Some(input) = self.input.take()
        {
            self.result = input(self.front);
        }
        self.scene.step_front(self.front, step, time);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_ref_02_entry_scene_deadline_uses_first_checkpoint_in_world() {
        let checkpoints = [
            ("character-list", 0.5),
            ("loading", 1.5),
            ("arrival", 4.0),
            ("field", 6.0),
        ]
        .map(|(name, t)| model::Checkpoint {
            name: name.into(),
            t,
            kind: model::Kind::Still,
            settle: 0.0,
            draw_rate: 30.0,
            cause: None,
            image: None,
        });
        assert_eq!(first_world_checkpoint(&checkpoints, 0.0), Some(0.5));
        assert_eq!(first_world_checkpoint(&checkpoints, 2.0), Some(4.0));
        assert_eq!(first_world_checkpoint(&checkpoints, 4.0), Some(4.0));
        assert_eq!(first_world_checkpoint(&checkpoints, 7.0), None);
    }

    #[test]
    fn t_ref_02_timed_event_holds_the_timeline_for_a_late_world() {
        use cs_platform::clock::ManualClock;

        // The world arrives after 500 front-end steps, long after the event's recorded time.
        let clock = ManualClock::new();
        let mut steps = 0_u32;
        hold_for_world(&clock, WORLD_HOLD, (7, 1.4), Arrival::Entering, || {
            steps += 1;
            Ok(if steps < 500 {
                Arrival::Entering
            } else {
                Arrival::Ready
            })
        })
        .unwrap();
        assert_eq!(steps, 500);
        assert_eq!(clock.now(), HOLD_PAUSE * 500);

        // A world that is already there holds nothing.
        hold_for_world(&clock, WORLD_HOLD, (1, 0.05), Arrival::Ready, || {
            panic!("a ready world needs no step")
        })
        .unwrap();
        assert_eq!(clock.now(), HOLD_PAUSE * 500);

        // A step's own failure, such as a dropped connection, ends the hold with that error.
        let error = hold_for_world(&clock, WORLD_HOLD, (7, 1.4), Arrival::Entering, || {
            Err("session connection failed (closed)".into())
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "session connection failed (closed)");
    }

    #[test]
    fn t_ref_02_timed_still_holds_for_a_zone_change_still_loading() {
        use cs_platform::clock::ManualClock;

        // In the world, a timed still waits out a zone change still loading.
        assert!(still_holds(true, true, || Arrival::Entering));
        // A loaded world, or one that cannot arrive, is compared as it stands.
        for arrival in [Arrival::Ready, Arrival::Lost] {
            assert!(!still_holds(true, true, || arrival));
        }
        // Before the first arrival, and for other frames, the world is not asked about.
        for (in_world, timed_still) in [(false, true), (true, false)] {
            assert!(!still_holds(in_world, timed_still, || panic!("no hold asked")));
        }

        // The hold ends once the zone has loaded, and a world that never arrives ends it at the bound.
        let clock = ManualClock::new();
        let mut steps = 0_u32;
        let arrival = hold_while_entering(&clock, WORLD_HOLD, Arrival::Entering, || {
            steps += 1;
            Ok(if steps < 40 {
                Arrival::Entering
            } else {
                Arrival::Ready
            })
        })
        .unwrap();
        assert_eq!(
            (arrival, steps, clock.now()),
            (Arrival::Ready, 40, HOLD_PAUSE * 40)
        );
        let clock = ManualClock::new();
        let arrival =
            hold_while_entering(&clock, WORLD_HOLD, Arrival::Entering, || Ok(Arrival::Entering)).unwrap();
        assert_eq!((arrival, clock.now()), (Arrival::Entering, WORLD_HOLD));
    }

    #[test]
    fn t_ref_02_timed_event_fails_once_the_world_cannot_arrive() {
        use cs_platform::clock::ManualClock;

        const MESSAGE: &str = "server_events entry 7 at t=1.4 needs an active world";
        // A world that never arrives fails once the bound has passed.
        let clock = ManualClock::new();
        let mut steps = 0_u32;
        let error = hold_for_world(&clock, WORLD_HOLD, (7, 1.4), Arrival::Entering, || {
            steps += 1;
            Ok(Arrival::Entering)
        })
        .unwrap_err();
        assert_eq!(error.to_string(), MESSAGE);
        assert_eq!(clock.now(), WORLD_HOLD);
        assert_eq!(steps, 20_000);

        // A session out of the world with nothing on its way fails at once.
        let clock = ManualClock::new();
        let error = hold_for_world(&clock, WORLD_HOLD, (7, 1.4), Arrival::Lost, || {
            panic!("a lost world is not waited for")
        })
        .unwrap_err();
        assert_eq!(error.to_string(), MESSAGE);
        assert_eq!(clock.now(), Duration::ZERO);

        // Losing the way in, such as a failed zone set, ends the hold early.
        let mut steps = 0_u32;
        let error = hold_for_world(&clock, WORLD_HOLD, (7, 1.4), Arrival::Entering, || {
            steps += 1;
            Ok(if steps < 3 {
                Arrival::Entering
            } else {
                Arrival::Lost
            })
        })
        .unwrap_err();
        assert_eq!(error.to_string(), MESSAGE);
        assert_eq!(clock.now(), HOLD_PAUSE * 3);
    }
}
