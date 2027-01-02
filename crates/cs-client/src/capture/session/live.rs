//! Drive the real front runtime, movement, scene, and server connection on a fixed clock.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use cs_engine::{
    assets::{PrerequisiteMissing, Result},
    capture::{
        front::{Loading, State},
        model::{CaptureDate, ChaseStop},
    },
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
use cs_proto::EntityId;
use cs_render::GpuDevice;
use cs_ui::{
    placement::UiScale,
    windows::{UiWindow, WindowManager},
};
use cs_world::environment::WeatherState;
use toml::Value;

use crate::{
    front::{
        FrontOptions, FrontRuntime, LoadingOverride, Screen, ScreenAction, messages::Credential,
        roles::FrontContent, session::SessionPort, stub::find_zone,
    },
    items::hotkey::ReplayKey,
    net::{NetConfig, NetSessionPort, realm_tls},
    session::{
        messages::{ClientMessage, ServerMessage, state_bits},
        npc::WarpSource,
        scenes::StripOp,
    },
    settings::{
        flags::{FlagError, SettingFlags},
        store::SettingsStore,
    },
    world::pick::Selection,
};

use super::{
    super::{
        Content,
        fonts::FontOverride,
        render::{Renderer, ReportPasses, UiTextures, loading_override},
        scene::Scene,
    },
    Recorder, Target, arrive,
    bots::PlayerBot,
    input,
    model::{self, Action, ArrivalKind, Direction, Recording},
    report::{Report, Run, Window},
    server::{Embedded, EventContext, InvitePacing, Placed, ZoneObject},
    setup::{self, Event, PlacementKind, SelectedWindow, TimedEvent},
    start::{Camera, Equipment, Hotkey, Slot, Start, WeatherChange, Zone, clockwise_radians},
    traffic::{self, Connection, Deadline, EntryScene, HiddenPlayers, Link, Port},
    walk::WalkStep,
};

const TIMEOUT: Duration = Duration::from_secs(20);
/// REF-020A (Q-2349): the frames after the start's selection in which the own figure's weapon stance starts its blend.
const STANCE_FRAMES: usize = 4;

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
    /// Q-1996: the run's `NO_ARRIVE` warnings, for the capture's report entry (a capture without `setup = "shared"`).
    pub warnings: Vec<String>,
    weather: std::vec::IntoIter<WeatherChange>,
    target: Target<'a>,
    hour: Option<f64>,
    environment_set: bool,
    /// Q-1880: the cloud offsets still to set at the session's t = 0 ([`Live::fix_start_clouds`]); `None` once set, and
    /// for a run without a recording.
    start_clouds: Option<[[f64; 2]; 2]>,
    /// Q-2071: the start's `object_effect_time`, set at the session's t = 0 ([`Live::fix_start_effects`]), and the
    /// object effects' clocks just after, for the developer object effect time fit.
    start_effects: super::object_effect::StartEffects,
    placed: BTreeMap<String, Placed>,
    /// Q-2210 (REF-020A): the zone object each `object` placement names, by placement ID, which its steps act on.
    objects: BTreeMap<String, ZoneObject>,
    /// REF-020A (Q-1764): the `dead` placements still alive, by the recorded time the replay kills each, in setup
    /// order.
    corpses: Vec<(f64, String)>,
    /// Q-2645 (REF-020A): the walking placements' steps not yet sent, by placement ID, in time order.
    walks: Vec<(String, WalkStep)>,
    /// Q-1898 (REF-030): the recorded time at which the replay sends the start's `notices`, while they wait for a
    /// `notices_at` after entry; `None` once sent, and for a start that sends them at entry or has none.
    notices_due: Option<f64>,
    /// Q-1726: a first session keeps what the release opens on entry.
    first_session: bool,
    /// Q-1728: the status warning boxes (IWN-033, such as the National Point box) a first session showed.
    first_session_boxes: BTreeSet<String>,
    /// REF-035 (Q-1993, Q-2029): the developer facing or pose fit the replay runs at its checkpoint's frame, then
    /// ends.
    pub fit: Option<super::fit::Fit>,
    /// REF-017 (Q-2100): a larger capture's listed windows, checked open at each of its marks.
    pub listed: Option<ListedWindows>,
    /// TST-050: a played sequence's event line, recorded each frame, and the recorded time the play runs to.
    pub events: Option<(super::sequence::record::EventRecorder, f64)>,
    /// TST-050 (`--run-sequences --frames`): the frames a played sequence writes as PNGs.
    pub frame_dump: Option<FrameDump>,
    /// TST-050: a played sequence draws every frame, as the client does in play: drawing loads the figures' models
    /// (and with them the CHR-004 radii INP-064's attack distance reads) and sets their pick detail, so an event line
    /// read from a replay that draws only some frames could differ from play.
    pub draws_every_frame: bool,
    /// TST-051A item 1 (Q-2539): a played sequence's frame at T takes the steps with `t` ≤ T, as a live frame takes the
    /// input that is waiting; a capture's takes them from the next frame (REF-033, Q-1003). Only a played sequence
    /// sets it.
    pub steps_at_their_time: bool,
    /// Q-2029 (REF-033): the start's `[[npc_pose]]` pins, which the client's NPCs hold from world entry.
    poses: Option<super::pose::Poses>,
    /// Q-2037 (REF-033): the capture's `[[cloud_phase]]` pins, each drawn in its checkpoint's first compared frame.
    clouds: super::cloud::CloudPins,
    /// Q-2040 (REF-033): the capture's `[[preview_phase]]` pins, each drawn in its checkpoint's first compared frame.
    previews: super::preview_phase::PreviewPins,
    /// The client steps played so far; the next one's time on the replay's clock is this many fixed steps.
    frames: u64,
    /// The steps played while the client loaded a zone's assets, which run in real time: the embedded server's clock
    /// stands still for them (Q-2023), so it is this many steps behind the client's.
    held_frames: u64,
    /// The fixed step of the front's clock, in seconds (the f32 step `FrameClock` uses).
    frame_step: f64,
    /// `--world-rate` (Q-2673): the client steps per recorded frame, 1 without the option; all but the last run before
    /// the recorded frame's inputs and server events.
    substeps: u32,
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
        Self::open_at(recording, source, target, font_root, gpu, record, None)
    }

    /// As [`Self::open`], with the world run at least `world_rate` steps a second (`--world-rate`, Q-2673): each
    /// recorded frame of 1 ÷ `rate` seconds is split into [`world_substeps`] equal client steps.
    pub fn open_at(
        recording: &Recording,
        source: Arc<Content>,
        target: Target<'a>,
        font_root: &Path,
        gpu: &GpuDevice,
        record: bool,
        world_rate: Option<f64>,
    ) -> Result<Self> {
        let mut live = Self::open_runtime(
            Some(recording),
            source,
            target,
            font_root,
            gpu,
            (record, world_rate),
        )?;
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
            (false, None),
        )
    }

    fn open_runtime(
        recording: Option<&Recording>,
        source: Arc<Content>,
        target: Target<'a>,
        font_root: &Path,
        gpu: &GpuDevice,
        (record, world_rate): (bool, Option<f64>),
    ) -> Result<Self> {
        let server = target.endpoint();
        let profile = source.profile()?;
        let mut content = FrontContent::load_shared(profile.clone(), Arc::clone(&source) as _)?;
        if let Some(recording) = recording
            && let Some(font) = FontOverride::load(font_root, recording.manifest.text_face.as_ref())?
        {
            font.apply(&mut content);
        }
        let mut store = SettingsStore::in_memory(&profile, true);
        let viewport = replay_viewport(recording);
        let mut notes = match recording {
            Some(recording) => apply_settings(&mut store, &recording.manifest.settings, viewport)?,
            None => Vec::new(),
        };
        if let Target::Embedded(server) = target {
            notes.extend(server.notes.iter().cloned());
        }
        let realm = match (&server.realm, source.as_ref()) {
            (Some(realm), _) | (None, Content::Release { realm, .. }) => realm.clone(),
            (None, Content::Folder { .. }) => return Err("loose content needs --realm <server realm>".into()),
        };
        let [width, height] = viewport;
        let size = PixelSize { width, height };
        let pins = server.pin.as_slice();
        // Q-2023 (REF-030): the embedded server keeps the replay's virtual clock, which the client's steps run.
        let pump = match target {
            Target::Embedded(server) => server.pump(),
            Target::External(_) => None,
        };
        let tls = realm_tls(pins, true, &server.host)?;
        // Q-2028 (NET-031): so does the client's network thread, whose timers then count the same time as the server's.
        let port = if pump.is_some() {
            NetSessionPort::on_virtual_clock(tls, NetConfig::default())?
        } else {
            NetSessionPort::new(tls)?
        };
        let link = Link::new(port, record);
        link.borrow_mut().pump = pump;
        // Q-2002 (REF-035): a held quest's record reaching the client fails the run, but for the one the start seeds
        // (Q-2228, Q-2229).
        if let Some(recording) = recording {
            let start = &recording.manifest.session.start;
            let mut link = link.borrow_mut();
            link.held.hold_start(start);
            // Q-2212, Q-2224 (REF-030): only a first session's client gets the server's entry story scene; the
            // embedded server sends none, and an external server's is held back on the link.
            link.entry_scene = EntryScene::of(
                matches!(target, Target::External(_)),
                start.character.first_session,
            );
        }
        // Q-2312 (REF-020A): the placed players with no position stand out of view: the client is never shown them.
        if let Target::Embedded(server) = target {
            link.borrow_mut().hidden = HiddenPlayers::new(server.hidden_players.iter().copied());
        }
        let mut options = FrontOptions {
            viewport,
            scale: UiScale::resolve(store.applied("ui.scale").and_then(Value::as_float), 1.0),
            language: store
                .applied("interface.language")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| fonts::default_language(&profile))
                .into(),
            loading_wait: Duration::ZERO,
            content_release: source.release_number(),
            // Q-1905 (REF-020A): a start's `[server]` values run the replay's server on a copy of the release.
            release_hash: match target {
                Target::Embedded(server) => server.release_hash.unwrap_or_else(|| source.release_hash()),
                Target::External(_) => source.release_hash(),
            },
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
        // GM-015: the runner's own GM commands and a replay's typed ones show no answer.
        front.set_gm_replies_shown(false);
        if let Some(recording) = recording {
            // Q-1793, Q-1794: the client-side start fields are checked against the release before the replay logs in.
            // NQP-049A: up to 100 with `nqp.tracker.per_page`.
            let max = front.nqp_tracker_max();
            recording
                .manifest
                .session
                .start
                .validate_client(max, |name| front.ui.windows.registered(name))?;
            // Q-2234 (REF-020A): a held quest's NQP-050 strip item is left out, as the recorded frames show none.
            front.set_replay_held_quests(recording.manifest.session.start.quests_held.iter().copied());
        }
        front.install_settings_store(store);
        // Q-2157 (REF-030): the client reads its symbol source files (CSC-083) from the realm's settings folder the
        // replay's server wrote the start's `[[symbol_files]]` to; without them the client has no symbol folders.
        if let Target::Embedded(server) = target
            && let Some(folders) = &server.client_folders
        {
            front.install_symbol_directories(folders.settings(), folders.cache());
        }
        let mut renderer = Renderer::new(source, gpu, &front, size, |key| front.current_setting(key))?;
        // Q-2023 (REF-030): on the virtual clock the world's loads finish by the next step, however long they take.
        if link.borrow().virtual_clock() {
            renderer.scene.settle_loads_by_step()?;
        }
        let rate = recording.map_or(super::smoke::RATE, |recording| recording.manifest.session.rate);
        let substeps = world_substeps(rate, world_rate)?;
        if substeps > 1 {
            notes.push(format!(
                "world rate (--world-rate, Q-2673): {substeps} client steps per recorded frame of 1/{rate} s, {} steps \
                 a second; inputs, server events, checkpoints and grabs stay on the recorded frames",
                rate * f64::from(substeps)
            ));
        }
        let step_text = (1.0 / (rate * f64::from(substeps))).to_string();
        let frame_step = f64::from(step_text.parse::<f32>()?);
        let step = step_text.parse()?;
        let clock = FrameLoop::new(FrameClock::new(Duration::from_millis(100), Some(step)), true);
        // Q-2029: the pins find their NPCs at the spawn rows the embedded server's setup matched, else at their `at`.
        let points = match target {
            Target::Embedded(server) => Some(server.npc_pose_points.as_slice()),
            Target::External(_) => None,
        };
        let poses = recording
            .map(|recording| super::pose::Poses::of(recording, points))
            .transpose()?
            .flatten();
        let clouds = recording.map(super::cloud::CloudPins::of).unwrap_or_default();
        let previews = recording
            .map(super::preview_phase::PreviewPins::of)
            .unwrap_or_default();
        let start = recording.map(|recording| &recording.manifest.session.start);
        let hour = start_hour(start, &mut notes);
        let start_clouds = start_clouds(start, &mut notes);
        Ok(Self {
            front,
            renderer,
            clock,
            link,
            rate,
            notes,
            warnings: Vec::new(),
            weather: start_weather(start).into_iter(),
            target,
            hour,
            environment_set: false,
            start_clouds,
            start_effects: super::object_effect::StartEffects::of(start),
            placed: BTreeMap::new(),
            objects: BTreeMap::new(),
            corpses: Vec::new(),
            walks: Vec::new(),
            notices_due: None,
            first_session: start.is_some_and(|start| start.character.first_session == Some(true)),
            first_session_boxes: BTreeSet::new(),
            fit: None,
            listed: None,
            events: None,
            frame_dump: None,
            draws_every_frame: false,
            steps_at_their_time: false,
            poses,
            clouds,
            previews,
            frames: 0,
            held_frames: 0,
            frame_step,
            substeps,
        })
    }

    /// Q-2023 (REF-030): before a client step, the embedded server runs its simulation to the step's time on the
    /// replay's clock, and the step sees what it sent by then.
    ///
    /// While the client loads a zone's assets, which takes real time and so a different number of steps run to run,
    /// the server's clock stands still: the server sees the client's `ZoneReady` at the same time on every run.
    fn sync_server(&mut self) -> Result<()> {
        let loading = self
            .front
            .loading_phase()
            .is_some_and(|phase| phase != cs_engine::loading::LoadingPhase::WorldData);
        if loading {
            self.held_frames += 1;
        }
        let steps = self.frames.saturating_sub(self.held_frames);
        let front = Duration::from_secs_f64(steps as f64 * self.frame_step);
        crate::capture::load_log::set_step(self.frames);
        let synced = self.link.borrow_mut().sync(self.frames, front);
        self.note_held_scenes();
        synced
    }

    /// Q-2212 (REF-030): the report names each entry story scene held back from the client.
    fn note_held_scenes(&mut self) {
        let notes = self.link.borrow_mut().entry_scene.take_notes();
        self.notes.extend(notes);
        // Q-2305: and each HP a kept death held from it.
        let notes = self.link.borrow_mut().kept_hp.take_notes();
        self.notes.extend(notes);
    }

    /// Q-2023: before the harness acts on the embedded server for the character, the server takes what the client
    /// sent and settles, so the act finds the server where the client's steps left it.
    fn flush_server(&self) -> Result<()> {
        self.link.borrow_mut().flush()
    }

    pub fn step(&mut self) -> Result<()> {
        self.sync_server()?;
        // Q-2157 (REF-030): the symbol file jobs queued by the last step have run, so their answers reach this step on
        // every run; without symbol folders there are none.
        self.front.wait_symbol_jobs();
        run_frame(&mut self.clock, &mut self.front, &mut self.renderer);
        self.frames += 1;
        self.link.borrow().check_connection()?;
        self.pin_poses()?;
        self.renderer.scene.tick(&mut self.front)?;
        self.observe_first_session();
        Ok(())
    }

    /// Q-2029 (REF-033): before the client's world update, the start's `[[npc_pose]]` NPCs take their pins.
    fn pin_poses(&mut self) -> Result<()> {
        match &mut self.poses {
            Some(poses) => poses.apply(&mut self.front),
            None => Ok(()),
        }
    }

    /// Q-2029 (REF-035): the start's pins, for the developer pose fit.
    pub(super) fn poses(&self) -> Option<&super::pose::Poses> {
        self.poses.as_ref()
    }

    /// Q-2037 (REF-035): the capture's cloud phase pins, for the developer cloud phase fit.
    pub(super) fn cloud_pins(&self) -> &super::cloud::CloudPins {
        &self.clouds
    }

    /// Q-2040 (REF-035): the capture's preview phase pins, for the developer preview phase fit.
    pub(super) fn preview_pins(&self) -> &super::preview_phase::PreviewPins {
        &self.previews
    }

    /// Q-2071 (REF-035): the start's `object_effect_time` and the object effects' clocks at t = 0, for the developer
    /// object effect time fit.
    pub(super) fn start_effects(&self) -> &super::object_effect::StartEffects {
        &self.start_effects
    }

    /// The replay's frame step, 1 ÷ its rate, in seconds.
    pub(super) fn frame_step(&self) -> f64 {
        self.frame_step
    }

    /// Q-2040 (REF-033): before the frame the report compares at this tick is drawn: for each pin whose checkpoint is
    /// compared in it, for the first time, the inventory preview shows its `idle` clip at the pin's `seconds` (IWN-023,
    /// wrapped by the clip's length), whatever its clock had added up; the clock goes on from there, so a later frame of
    /// the checkpoint plays on. A pin whose frame draws no inventory preview (the window closed) is a setup error.
    fn show_preview_phase(&mut self, report: &Report<'_>) -> Result<()> {
        for (checkpoint, seconds) in self.previews.due(|name| report.compared_frame(name).is_some()) {
            self.renderer
                .scene
                .session_preview_phase(&self.front, seconds)
                .ok_or_else(|| {
                    format!(
                        "preview_phase for checkpoint {checkpoint:?}: the frame the report compares draws no \
                         inventory preview (the inventory window or its area_char is not shown) (Q-2040)"
                    )
                })?;
            self.notes.push(format!(
                "preview phase (Q-2040): checkpoint {checkpoint:?} draws the inventory preview's idle clip at {seconds} s"
            ));
        }
        Ok(())
    }

    /// Q-2037 (REF-033): before the frame the report compares at this tick is drawn: the drawn sky of each pin whose
    /// checkpoint is compared in it, for the first time, shows its clouds at the pin's `seconds` of scroll (ENV-043,
    /// wrapped), whatever the sky's own accumulator held; the accumulator restarts, so a later frame of the checkpoint
    /// scrolls on from there. A pin whose frame draws no sky is a setup error.
    fn show_cloud_phase(&mut self, report: &Report<'_>) -> Result<()> {
        for (checkpoint, seconds) in self.clouds.due(|name| report.compared_frame(name).is_some()) {
            let offsets = self.renderer.scene.session_cloud_phase(seconds).ok_or_else(|| {
                format!(
                    "cloud_phase for checkpoint {checkpoint:?}: the frame the report compares draws no sky (Q-2037)"
                )
            })?;
            self.notes.push(format!(
                "cloud phase (Q-2037): checkpoint {checkpoint:?} draws the clouds at {seconds} s of scroll, offsets \
                 {offsets:?}"
            ));
        }
        Ok(())
    }

    /// Q-2029: the replay's timeline stands at `tick` on `clock`; the pins' checkpoints are compared at the ticks
    /// `report` has scheduled them at, else, until it has, at their times on `clock`.
    fn schedule_poses(&mut self, tick: u64, clock: &arrive::Clock, report: Option<&Report<'_>>) {
        if let Some(poses) = &mut self.poses {
            poses.schedule(
                tick,
                |checkpoint| report.and_then(|report| report.compared_tick(checkpoint)),
                |t| clock.tick(t),
            );
        }
    }

    /// Q-2029: after the client's world update at `tick` and the report's scheduling of the frames it compares then,
    /// before that frame is drawn: each pinned NPC whose checkpoint is compared at `tick` is drawn at its entry's
    /// frame ([`super::pose::Poses::show`]), and the pose it shows is noted.
    fn show_poses(&mut self, tick: u64) -> Result<()> {
        let Some(poses) = &mut self.poses else {
            return Ok(());
        };
        let scene = &self.renderer.scene;
        let shown = poses.show(tick, self.front.world_entities(), |id| scene.session_main(id));
        for (id, main) in shown {
            if let Some(drawn) = self.renderer.scene.session_draw_main(id, main) {
                drawn?;
            }
        }
        let scene = &self.renderer.scene;
        let notes = poses.observe(tick, self.front.world_entities(), |id| scene.session_main(id));
        self.notes.extend(notes);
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
        let deadline = Deadline::new(&self.link.borrow(), TIMEOUT);
        while !ready(&mut self.front) {
            if deadline.passed() {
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
            if !self.link.borrow().virtual_clock() {
                std::thread::sleep(Duration::from_millis(3));
            }
        }
        Ok(())
    }

    /// Q-1005 (REF-033): the replay's character is new, so a release's own entry events may open a quest pop-up,
    /// story scene or story text overlay that the recorded character had long since seen. Before the first
    /// in-world checkpoint, the replay answers or closes each one as a player would, and notes it.
    /// Q-1745: so is a status warning box that holds from entry, such as the National Point box.
    /// Q-2136 (REF-030): `first_session` is client side only. Such a character keeps the client's first-session
    /// tips and the National Point box, but the replay still closes what the server opens on a new character's
    /// entry (the story scene, its text overlay and quest pop-ups), which the recorded character had not seen.
    ///
    /// Closes at most one of them, and returns whether it closed one.
    pub fn skip_entry_scene(&mut self, t: f64) -> bool {
        let closes = |item| closes_on_entry(item, self.first_session);
        let kind = if closes(EntryItem::StoryScene) && self.front.skip_scene() {
            "story scene"
        } else if closes(EntryItem::StoryOverlay) && self.front.story_overlay_skippable() {
            self.front.skip_story_overlay();
            "story text overlay"
        } else if closes(EntryItem::QuestPopup) && self.front.quest_popup_open() {
            self.front.close_quest_popup();
            "quest pop-up"
        } else if closes(EntryItem::WarningBox)
            && let Some(text) = self.front.close_status_warning_box()
        {
            // Q-1745: a status warning box that holds from entry (IWN-033) is an entry pop-up too.
            self.notes.push(format!(
                "closed the status warning box {text:?} shown on entry at {t:.1} s (Q-1745)"
            ));
            return true;
        } else {
            return false;
        };
        let reason = if self.first_session {
            "Q-1005, Q-2136"
        } else {
            "Q-1005"
        };
        self.notes.push(format!(
            "closed a {kind} the release opened on the new character's entry at {t:.1} s ({reason})"
        ));
        true
    }

    /// TST-050 (Q-1005, Q-1745, Q-2136): a played sequence's event line and frames start at t = 0, so what the entry
    /// has opened by then is closed before it, through [`Self::skip_entry_scene`] and with its notes (at 0.0 s): the
    /// capture replay closes it on the frames before its first checkpoint, which it compares none of, and the frames
    /// before a played sequence's t = 0 are the ones it records nothing of. Each pass closes all that is open; the
    /// client then steps on while a closed story scene or overlay still fades, or until the next queued pop-up shows.
    /// What opens after t = 0 is closed on the frames before the first acting step ([`Self::entry_deadline`]).
    pub fn close_entry_before_play(&mut self) -> Result<()> {
        let deadline = Deadline::new(&self.link.borrow(), TIMEOUT);
        loop {
            let mut closed = false;
            while self.skip_entry_scene(0.0) {
                closed = true;
            }
            // A story dialogue, which only its choices end, is no entry item the replay closes.
            let fading = self.front.scene_active()
                || (self.front.story_windows_shown() && !self.front.story_dialogue_shown());
            if !closed && !fading {
                return Ok(());
            }
            if deadline.passed() {
                return Err(
                    "a played start's entry pop-ups were still closing after the session timeout (Q-1005, TST-050)"
                        .into(),
                );
            }
            self.step()?;
        }
    }

    /// Q-1005, Q-1745, Q-2136: the recorded time before which the entry pop-ups are closed, for a character in the world
    /// from `arrival` ([`entry_deadline`]).
    fn entry_deadline(&self, recording: &Recording, arrival: f64) -> Option<f64> {
        entry_deadline(recording, self.events.is_some(), arrival)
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
        let at_select = model::starts_at_select(start, &recording.steps, &recording.traffic);
        if at_select {
            // A character-select recording drives the transition through its first input steps.
            // Setup on entry uses the same commands as a session that starts in the world.
            return Ok(());
        }
        self.front.queue_action(ScreenAction::SelectStart);
        self.until("world arrival", world_ready)?;
        self.setup(recording, 0.0)?;
        let clock = arrive::Clock::new(&recording.steps, self.rate, arrive::ARRIVE_WAIT);
        self.apply_environment(0, &clock)?;
        self.select_start_placement(recording)?;
        Ok(())
    }

    /// REF-020A (Q-2349): the start's `selected` placement becomes the character's selection once the character is in
    /// the world and the client knows the placement, before t = 0, through the client's own selection (as a pick's):
    /// the target ring and bar show from the first frame, and auto-attack stays off. For an attackable one the
    /// character's weapon stance (KOP-105) is already blended in: the blend its main controller starts into it is
    /// completed at once.
    fn select_start_placement(&mut self, recording: &Recording) -> Result<()> {
        let Some(placement) = recording
            .manifest
            .session
            .start
            .placements
            .iter()
            .find(|placement| placement.selected())
        else {
            return Ok(());
        };
        let name = placement.id.clone();
        let id = self
            .placed
            .get(&name)
            .map(|placed| placed.id)
            .ok_or_else(|| format!("selected placement {name:?} was not placed (REF-020A, Q-2349)"))?;
        let own = |front: &FrontRuntime| front.world_entities().and_then(|store| store.own());
        let deadline = Deadline::new(&self.link.borrow(), TIMEOUT);
        // In view: the client has the placement, alive, and the own figure's model is loaded.
        while !(self
            .front
            .world_entities()
            .and_then(|store| store.get(id))
            .is_some_and(|entity| entity.life == cs_world::entities::Life::Alive)
            && own(&self.front).is_some_and(|own| self.renderer.scene.session_main(own).is_some()))
        {
            if deadline.passed() {
                return Err(format!(
                    "session timed out waiting for the selected placement {name:?} in view (REF-020A, Q-2349)"
                )
                .into());
            }
            // The figures' models load for what is drawn.
            let now = self.front.front_time().now;
            self.draw_for_press(now)?;
            self.step()?;
        }
        self.front.select_party_target(Some(id));
        if self.front.world_target() != Some(Selection::Entity(id)) {
            return Err(format!("the client did not select placement {name:?} (REF-020A, Q-2349)").into());
        }
        if !self.front.world_hostile(id) {
            return Ok(());
        }
        // The weapon stance starts on the next frames, with the blend its binding gives; it is completed here.
        for _ in 0..STANCE_FRAMES {
            self.step()?;
            let Some(own) = own(&self.front) else { break };
            let Some(mut main) = self.renderer.scene.session_main(own) else {
                break;
            };
            if main.blend.take().is_some() {
                if let Some(replaced) = self.renderer.scene.session_draw_main(own, main) {
                    replaced?;
                }
                return Ok(());
            }
        }
        self.notes.push(format!(
            "selected placement {name:?}: the character's main controller started no blend into its weapon stance in \
             {STANCE_FRAMES} frames, so none was completed (REF-020A, Q-2349)"
        ));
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
        let frame = self.render(self.front.front_time().now, ReportPasses::default())?;
        cs_engine::capture::images::write_png(path, &frame.image)?;
        Ok(())
    }

    /// Applies the start state when the character is in the world at recorded time `t`.
    fn setup(&mut self, recording: &Recording, t: f64) -> Result<()> {
        let start = &recording.manifest.session.start;
        // Q-1972: the start's `notice_tip` replaces the client's random tip pick, before any notice arrives.
        if let Some(id) = start.notice_tip {
            self.front
                .hud
                .as_mut()
                .ok_or("session.start.notice_tip needs the client's HUD")?
                .replay_notice_tip(&self.front.content.profile, id)
                .map_err(|error| format!("session.start.{error}"))?;
        }
        if let Target::Embedded(server) = self.target
            && !start.notices.is_empty()
        {
            // Q-1898: with `notices_at`, the notices wait on the replay's clock ([`Live::drive`]); the entry check
            // does not wait for them.
            self.notices_due = notices_time(t, start.notices_at());
            if self.notices_due.is_none() {
                self.send_notices(server, &start.notices)?;
            }
        }
        if let Target::Embedded(server) = self.target
            && !start.strip.is_empty()
        {
            // Q-1735: the start's event strip items, as WAR-112 sends them on entry.
            self.flush_server()?;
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
        // REF-033 (Q-1888): the server sends a start in a war zone with no war open home at login (WAR-022); the
        // replay logs in there and reaches the start with the GM zone move before the first step.
        let released = match self.target {
            Target::Embedded(server) => server.releases_home(zone),
            Target::External(_) => super::server::released_home(&self.front.content.profile, zone, None),
        };
        if released {
            self.reach_start_zone(zone, character.position)?;
            self.turn_to_start_heading(character.heading)?;
        }
        if matches!(self.target, Target::External(_)) {
            self.setup_external(recording, zone)?;
        }
        if let Some((line, date)) = start.start_clock() {
            self.set_start_date(&line, date)?;
        }
        if let Some(hour) = self.hour {
            self.environment_command(&format!("time {hour}"))?;
        }
        // Q-1761: a `gm` character enters visible, unless the start keeps its entry invisibility. The setup runs once
        // in the world, before the first server event fires.
        if let Some((line, note)) = character.entry_visibility() {
            self.environment_command(line)?;
            self.notes.push(note);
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
        // Q-2239: the client takes its height by INP-097 from the start's, so only x and z are the start's.
        let [x, _, z] = position;
        let [wanted_x, _, wanted_z] = character.position;
        if player.zone != zone || (x - wanted_x).abs() > 0.05 || (z - wanted_z).abs() > 0.05 {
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
        // Q-2239 (REF-020A): after a GM zone move the turn to the start heading reported the client's height already.
        if matches!(self.target, Target::Embedded(_)) && !released {
            self.report_start_height(character.position[1])?;
        }
        if let Some(Camera::Pose(pose)) = &start.camera {
            let controls = self
                .front
                .world_controls
                .as_mut()
                .ok_or("camera setup needs world controls")?;
            let height = controls.body.height;
            pose.apply(&mut controls.camera, &self.front.content.profile, heading, height);
            // Q-1871 (REF-030, INP-101): the pose sets the view the start is in, so the remembered view is not
            // restored over it. It is not the player's change either, so it is not saved.
            controls.view_loaded = true;
        }
        self.notes.extend(
            self.front.setup_replay_hotkeys(
                start.hotkey_page,
                start.hotkeys.iter().filter_map(replay_key),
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
            if let Some(item) = hotkey.item.as_ref().filter(|item| item.number().is_none()) {
                self.notes.push(format!(
                    "hotkey page {} slot {}: unmapped item id {item:?}; left off (Q-1803)",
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
                // Q-1805: the start's party is start state; forming it does not open NQP-066's recruit dialog.
                let party = server.players.values().filter(|bot| bot.party).count();
                if party > 0 {
                    self.front.hold_replay_recruit(true);
                }
                for (id, bot) in &server.players {
                    self.placed.insert(id.clone(), Placed::player(bot));
                }
                // NQP-066: the client lists the leader first and each member who joins after it last.
                let wanted: Vec<(String, bool)> = match server.party_leader.as_deref() {
                    Some(leader) if !server.party_character => {
                        // Q-1975: the placements' party without the character, which joins it through an invitation
                        // in its steps or server events; until then its client lists no party.
                        self.flush_server()?;
                        server.form_placed_party(&mut pacing)?;
                        self.front.hold_replay_recruit(false);
                        self.notes.push(format!(
                            "party.leader {leader:?} leads the start's party of {party} placements, without the \
                             character (Q-1975)"
                        ));
                        Vec::new()
                    }
                    None => {
                        // Q-1894: the character invites in the setup's placement order, as a placed leader does.
                        for bot in server.party_invitees() {
                            pacing.wait()?;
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
                        std::iter::once((server.character_name.clone(), true))
                            .chain(
                                server
                                    .party_invitees()
                                    .into_iter()
                                    .map(|bot| (bot.name.clone(), false)),
                            )
                            .collect()
                    }
                    Some(leader) => {
                        self.form_led_party(server, &mut pacing)?;
                        let leader = &server
                            .players
                            .get(leader)
                            .ok_or("the start party's leader is not in the world")?
                            .name;
                        [(leader.clone(), true), (server.character_name.clone(), false)]
                            .into_iter()
                            .chain(
                                server
                                    .led_party_invitees()
                                    .into_iter()
                                    .map(|bot| (bot.name.clone(), false)),
                            )
                            .collect()
                    }
                };
                if party > 0 && server.party_character {
                    // The client has the party once it lists every member and itself. It takes the queued party
                    // messages on network steps, which play no frame.
                    let formed = self.receive_until(|front| front.hud_party().0 > party)?;
                    self.front.hold_replay_recruit(false);
                    if !formed {
                        return Err("session timed out waiting for the start's party in the client".into());
                    }
                    // Q-1890: the report says what the client lists when a placed member leads, and any
                    // difference from the start's party.
                    let rows = self.front.replay_party_rows();
                    if rows != wanted {
                        self.notes.push(format!(
                            "party: wanted the rows {}, the client lists {} (Q-1890)",
                            party_rows(&wanted),
                            party_rows(&rows)
                        ));
                    } else if let Some(leader) = &server.party_leader {
                        self.notes.push(format!(
                            "party.leader {leader:?} leads the start's party; the client lists {} (Q-1890)",
                            party_rows(&rows)
                        ));
                    }
                    self.bars_note(server, &start.placements);
                }
                // REF-020A (Q-1764): a `dead` placement is killed as late as it can be, so the client's own corpse
                // time (`entities.corpse.remain`) has not removed it by the first step that names it.
                let remain = self
                    .front
                    .world_entities()
                    .map(|store| store.settings().corpse_remain)
                    .unwrap_or(0.0);
                // Q-2210: an `object` placement spawns nothing; its steps act on the zone object the server named.
                self.objects.clone_from(&server.objects);
                for placement in start
                    .placements
                    .iter()
                    .filter(|placement| matches!(placement.kind, PlacementKind::Npc | PlacementKind::Monster))
                {
                    let npc = server
                        .spawn(placement, position, heading)
                        .map_err(|error| format!("placement {:?}: {error}", placement.id))?;
                    // Q-2645: a walking placement's steps, on the clock of the steps and server events; Q-2681: and
                    // a placement's `moves`, each row a step at its own time.
                    let steps = server.walk(placement, position, &npc)?;
                    self.walks
                        .extend(steps.into_iter().map(|step| (placement.id.clone(), step)));
                    self.placed.insert(placement.id.clone(), npc);
                    if placement.dead {
                        match corpse_kill_time(&placement.id, &recording.steps, remain, t) {
                            Some(kill) => self.corpses.push((kill, placement.id.clone())),
                            None => self.kill_corpse(server, &placement.id)?,
                        }
                    }
                }
                self.walks.sort_by(|(_, a), (_, b)| a.t.total_cmp(&b.t));
                // REF-014 (Q-2063): the watcher's chase of the capture's `chase_stop` target ends at its distance.
                if let Some(stop) = chase_stop_entity(recording.chase_stop.as_ref(), |id| {
                    self.placed.get(id).map(|placed| placed.id)
                })? {
                    self.front
                        .world_controls
                        .as_mut()
                        .ok_or("chase_stop needs world controls")?
                        .set_chase_stop(Some(stop));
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
        // Q-1818 (REF-020A): unread letters raise CSC-131's entry alarm; the capture operators closed it with its
        // `btn_ok` before the steps, so the replay does too unless the start keeps it open.
        if matches!(self.target, Target::Embedded(_)) && start.closes_mail_alarm() {
            if !self.receive_until(FrontRuntime::replay_mail_counted)? {
                self.notes.push(
                    "mail_alarm: the client had no mail count before the first step, so no entry alarm was closed \
                     (Q-1818)"
                        .into(),
                );
            } else if !self.front.replay_close_mail_alarm() {
                self.notes.push(
                    "mail_alarm: the start's unread letters raised no entry alarm to close (Q-1818)".into(),
                );
            }
        }
        if start.npcs.is_some() {
            self.notes
                .push("npcs scenario setup is unavailable for this replay".into());
        }
        if let Some(tracker) = &start.tracker {
            // Q-1793 (NQP-049): the tracker as the per-character restore leaves it.
            self.front
                .restore_replay_tracker(&tracker.quests, tracker.minimized);
        }
        // Q-1794: the saved window order, after the start-up restore and before the first step.
        self.notes.extend(apply_window_order(
            &mut self.front.ui.windows,
            &start.window_order,
        ));
        Ok(())
    }

    /// Q-1906 (REF-020A): for each placed party member given `hp_fraction` or `mp_fraction`, a note with the HP and MP
    /// the client's party row for it has, so the report shows the part-full bars the capture is compared with.
    fn bars_note(&mut self, server: &Embedded, placements: &[setup::Placement]) {
        for placement in placements
            .iter()
            .filter(|placement| placement.fractions().is_some())
        {
            let Some(bot) = server.players.get(&placement.id).filter(|bot| bot.party) else {
                continue;
            };
            let note = match self.front.replay_party_vitals(&bot.name) {
                Some([hp, hp_max, mp, mp_max]) => format!(
                    "placement {:?}: the client's party row has HP {hp}/{hp_max} and MP {mp}/{mp_max} (Q-1906)",
                    placement.id
                ),
                None => format!(
                    "placement {:?}: the client lists no party row for it (Q-1906)",
                    placement.id
                ),
            };
            self.notes.push(note);
        }
    }

    /// Q-1890 (REF-020A): forms the start's party with a placed member leading, as its players would: the leader
    /// invites the character, whose client answers the invitation box Yes as its Yes button does (NQP-065), and then
    /// each other member in the setup's order, who accepts. The client builds its party copy from the server's
    /// messages: the leader first, then the members in the order they join, and no lead changes hands.
    fn form_led_party(&mut self, server: &Embedded, pacing: &mut InvitePacing) -> Result<()> {
        let refusals = |leader: &PlayerBot| {
            let refusals = leader.refusals();
            if refusals.is_empty() {
                String::new()
            } else {
                format!(" ({})", refusals.join("; "))
            }
        };
        pacing.wait()?;
        self.flush_server()?;
        let leader = server.leader_invite(&server.character_name)?;
        // NQP-065: in a zone of `nqp.party.accept_zones` the client answers yes itself and the party forms at once.
        if !self.receive_until(|front| front.replay_party_invited() || front.hud_party().0 > 0)? {
            return Err(format!(
                "the character's client got no party invitation from the start party's leader{}",
                refusals(leader)
            )
            .into());
        }
        if self.front.hud_party().0 == 0 && !self.front.replay_accept_party_invite() {
            return Err("the character's client could not accept the start party leader's invitation".into());
        }
        if !self.receive_until(|front| front.hud_party().0 >= 2)? {
            return Err(format!(
                "session timed out waiting for the character to join the start party's leader{}",
                refusals(leader)
            )
            .into());
        }
        for bot in server.led_party_invitees() {
            pacing.wait()?;
            self.flush_server()?;
            server.leader_invite(&bot.name)?;
            // The character, a member now, gets each joiner's `PartyMember` (NQS-062).
            self.link
                .borrow_mut()
                .wait_for_world("the placed player to join the party", |message| {
                    Ok(matches!(message, ServerMessage::PartyMember { member } if member.id == bot.character.0))
                })
                .map_err(|error| format!("{error}{}", refusals(leader)))?;
        }
        Ok(())
    }

    /// Lets the client take the server messages it has, on network steps that play no frame, until `ready` holds;
    /// `false` when it does not within [`TIMEOUT`].
    fn receive_until(&mut self, mut ready: impl FnMut(&FrontRuntime) -> bool) -> Result<bool> {
        let deadline = Deadline::new(&self.link.borrow(), TIMEOUT);
        let mut stalled = false;
        while !ready(&self.front) {
            if deadline.passed() {
                return Ok(false);
            }
            let time = self.front.front_time();
            self.renderer
                .scene
                .step_front(&mut self.front, FrameStep::Network, time);
            // Q-2023: on the virtual clock the server's time runs on only while the wait finds nothing.
            self.link.borrow_mut().idle(&mut stalled)?;
        }
        Ok(true)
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
        let (ok, text) = self.environment_reply(line)?;
        if !ok {
            self.notes.push(format!("GM {line} refused: {text}"));
        }
        Ok(())
    }

    /// REF-030 `[session.start]` (Q-1986): sets the start's game date on the server with the GM `clock` line, as the
    /// start's hour is set with `time`. The server sends its new time to the client; the replay waits for it and runs
    /// one more update, so the client scene takes the date (moon phase, ENV-002, ENV-041) before the replay fixes the
    /// scene's clock, after which server times no longer reach it. A refused line is noted, as a refused `time` is.
    fn set_start_date(&mut self, line: &str, date: CaptureDate) -> Result<()> {
        let before = self.front.world_clock().map(|clock| clock.serial);
        let (ok, text) = self.environment_reply(line)?;
        if !ok {
            self.notes.push(format!("GM {line} refused: {text}"));
            return Ok(());
        }
        let CaptureDate { year, month, day } = date;
        let wanted = cs_world::environment::Date { year, month, day };
        self.until(
            &format!("the start date {year:04}-{month:02}-{day:02}"),
            |front| {
                front
                    .world_clock()
                    .is_some_and(|clock| Some(clock.serial) != before && clock.date == wanted)
            },
        )?;
        self.step()
    }

    /// Sends an environment GM line (the embedded server's character briefly a GM) and returns the server's reply.
    fn environment_reply(&mut self, line: &str) -> Result<(bool, String)> {
        let Target::Embedded(server) = self.target else {
            return self.gm_reply(line);
        };
        let zone = self
            .front
            .world_player()
            .ok_or("environment setup needs a world character")?
            .zone;
        // GM accounts can be immune to damage and ignored by NPCs. Scope the elevated
        // privilege to the environment command so the script can play as a normal character.
        self.flush_server()?;
        server.gm_level(zone, true)?;
        let sent = self.gm_reply(line);
        self.flush_server()?;
        let restored = server.gm_level(zone, false);
        sent.and_then(|reply| restored.map(|()| reply))
    }

    fn gm(&mut self, line: &str) -> Result<()> {
        let (ok, text) = self.gm_reply(line)?;
        if !ok {
            self.notes.push(format!("GM {line} refused: {text}"));
        }
        Ok(())
    }

    /// Sends the GM command `line` and returns the server's reply: whether it was carried out, and its text.
    fn gm_reply(&mut self, line: &str) -> Result<(bool, String)> {
        self.front
            .send_world(ClientMessage::GmCommand { line: line.into() })?;
        self.link.borrow_mut().gm_result()
    }

    /// REF-033 (Q-1888): moves the character the server sent home at login to the start's `zone` and `position` with
    /// the GM zone move, `goto <zone> <x> <z>` (z as the HUD shows it, GM-002; WAR-020 exempts it from the war zone
    /// entry check; it keeps the character's heading). Waits for the client's first world frame in `zone`, as the
    /// world arrival does, and notes the move. A refused move, or one that does not bring the character into `zone`
    /// within the setup's wait, is a setup error.
    fn reach_start_zone(&mut self, zone: u16, [x, _, z]: [f32; 3]) -> Result<()> {
        let from = self
            .front
            .world_player()
            .ok_or("no world character for session setup")?
            .zone;
        let settings = HudSettings::from_profile(&self.front.content.profile);
        let line = format!("goto {zone} {x} {}", z * f32::from(settings.coords_z_sign));
        // The embedded server's character is a game master for the move only, as for the environment commands.
        let server = match self.target {
            Target::Embedded(server) => Some(server),
            Target::External(_) => None,
        };
        if let Some(server) = server {
            self.flush_server()?;
            server.gm_level(from, true)?;
        }
        let reached = match self.gm_reply(&line) {
            Ok((true, _)) => self.until(&format!("the start zone {zone} after the GM move"), |front| {
                world_ready(front) && front.world_player().is_some_and(|player| player.zone == zone)
            }),
            Ok((false, text)) => Err(format!("GM {line} refused: {text}").into()),
            Err(error) => Err(error),
        };
        let now = self.front.world_player().map_or(from, |player| player.zone);
        self.flush_server()?;
        let restored = server.map_or(Ok(()), |server| server.gm_level(now, false));
        reached.map_err(|error| {
            format!(
                "session.start.character.zone {zone} is unreachable (Q-1888): {error}; the character is in zone {now}"
            )
        })?;
        restored?;
        self.notes.push(format!(
            "start zone {zone}: the server sent the character home to zone {from} at login (a war zone with no war \
             open, WAR-022); reached by the GM move `{line}` before the first step (Q-1888)"
        ));
        Ok(())
    }

    /// Q-2239 (REF-020A): the embedded server entered the character at the start's position as given (`given` its
    /// height), and the client placed itself once by INP-097. Before any placement or step, the setup puts the server's
    /// character at the height the client took with the stop report the client's first move report would be: its own
    /// controls report where it stands, and the server takes it at its next tick, which the setup waits for: a GM level
    /// the setup restores later (a scoped GM command) drops the reports the server has not taken yet. Nothing is sent
    /// when the client kept the given height.
    fn report_start_height(&mut self, given: f32) -> Result<()> {
        let now = self.front.time.now;
        let controls = self
            .front
            .world_controls
            .as_mut()
            .ok_or("the start height report needs world controls")?;
        if controls.mover.position.y == given {
            return Ok(());
        }
        let tick = Duration::from_secs_f64(1.0 / f64::from(controls.tick_rate().max(1)));
        let mut messages = Vec::new();
        controls.stop_with_report(now, &mut messages);
        for message in messages {
            self.front
                .send_world(message)
                .map_err(|error| format!("the start height report: {error}"))?;
        }
        // Two tick periods take in the server's next tick wherever its clock stands.
        self.link.borrow_mut().run_server(tick * 2)
    }

    /// REF-033 (Q-1924): after the GM zone move ([`Self::reach_start_zone`]), which keeps the heading the character had
    /// at home, turns the character in place to the start's `heading` (degrees clockwise) as a player turns: the
    /// client's own controls face it there and report the heading to the server in their `MoveInput`, so the server,
    /// and every other client, learns it. Waits until the client shows the heading and has reported it, then notes the
    /// turn. A turn that does not get there within the setup's wait is noted instead, and the setup's own heading
    /// check reports where the character stands.
    fn turn_to_start_heading(&mut self, degrees: f32) -> Result<()> {
        let heading = clockwise_radians(degrees);
        let controls = self
            .front
            .world_controls
            .as_mut()
            .ok_or("the start heading turn needs world controls")?;
        controls.face(controls.mover.position + cs_world::movement::facing(heading));
        let link = Rc::clone(&self.link);
        let close = |angle: f32| cs_world::movement::angle_delta(angle, heading).abs() <= 0.01;
        let turned = self.until(
            &format!("the start heading {degrees}° after the GM move"),
            |front| {
                front
                    .world_entities()
                    .and_then(|store| store.own_entity())
                    .is_some_and(|own| close(own.motion.displayed.heading))
                    && link.borrow().sent_heading().is_some_and(close)
            },
        );
        self.link.borrow().check_connection()?;
        self.notes.push(match turned {
            Ok(()) => format!(
                "start heading {degrees}°: the replay turned the character in place to it after the GM move, with the \
                 client's own heading update (Q-1924)"
            ),
            Err(error) => format!("start heading {degrees}°: the turn after the GM move failed (Q-1924): {error}"),
        });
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
            if weather.preset == 0 {
                self.clear_weather()?;
            } else {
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

    /// REF-030 `[session.start]` (Q-1880): sets both cloud UV sets' offsets to the start's, and restarts their scroll
    /// accumulator (ENV-043), once, after the world update of the first tick the replay is in the world with its
    /// setup done and before that tick's frame is drawn: the frame at the session's t = 0 (or at a character-select
    /// recording's arrival) shows the start's offsets whatever real time the setup took, and the clouds scroll on
    /// from them.
    fn fix_start_clouds(&mut self) {
        if let Some(offsets) = self.start_clouds
            && world_ready(&mut self.front)
            && self.renderer.scene.session_cloud_offsets(offsets)
        {
            self.start_clouds = None;
        }
    }

    /// REF-030 `[session.start]` (Q-2071): sets every object effect's time to the start's `object_effect_time`, if it
    /// states one, once, when [`Self::fix_start_clouds`] sets the clouds (after the world update of the first tick the
    /// replay is in the world with its setup done, before that tick's frame is drawn): each object effect then running
    /// is built again and run that many seconds in updates of the replay's frame step, whatever `objects.effect_clock`
    /// says, so the frame at t = 0 shows it as if it had run so long whatever real time the setup took. Its clocks
    /// are then kept for the fit. Object effects that load later start at 0.
    fn fix_start_effects(&mut self) -> Result<()> {
        if self.start_effects.clocks().is_some() || !world_ready(&mut self.front) {
            return Ok(());
        }
        let step = self.frame_step as f32;
        let scene = &mut self.renderer.scene;
        self.start_effects.fix(|time| {
            if let Some(seconds) = time
                && !scene.session_object_effect_times(|_| Some(seconds), step)?
            {
                return Ok(None);
            }
            Ok(scene.session_object_effect_clocks())
        })
    }

    /// REF-020A (Q-1802): the clear weather a start without `weather` (or with type 0) gets at t = 0: the entered
    /// zone's base preset at intensity 0, on the server (the GM `weather` command) and the scene. A zone whose weather
    /// is locked keeps its lock, which is noted.
    fn clear_weather(&mut self) -> Result<()> {
        let Some((presets, locked)) = self.renderer.scene.session_weather_presets()? else {
            self.notes
                .push("clear weather (Q-1802): no zone entered to set it in".into());
            return Ok(());
        };
        match clear_weather(&presets, locked) {
            Ok(weather) => {
                self.environment_command(&format!("weather {} 0", weather.preset))?;
                self.renderer.scene.session_environment(None, Some(weather))?;
            }
            Err(note) => self.notes.push(note),
        }
        Ok(())
    }

    /// Q-2645 (REF-020A): sends the walk step `step` of the placement `id`. A placement that is no longer alive has
    /// ended its walk: its other steps are dropped, with a note, and this returns false.
    fn walk_step(&mut self, server: &Embedded, id: &str, step: &WalkStep) -> Result<bool> {
        if !self.placed.contains_key(id) {
            return Err(format!("placement {id:?} was not placed").into());
        }
        self.flush_server()?;
        let placed = self
            .placed
            .get_mut(id)
            .ok_or_else(|| format!("placement {id:?} was not placed"))?;
        if server.walk_step(placed, step)? {
            return Ok(true);
        }
        self.walks.retain(|(walker, _)| walker != id);
        self.notes.push(format!(
            "placement {id:?}'s walk ends at its death ({:.1} s) (Q-2645)",
            step.t
        ));
        Ok(false)
    }

    /// REF-020A (Q-1764): kills the `dead` placement `id`. Q-1749: the corpse is in place once the character's client
    /// has its death, which it gets only when the corpse is within the character's view range; one beyond it is
    /// noted.
    fn kill_corpse(&mut self, server: &Embedded, id: &str) -> Result<()> {
        let corpse = self
            .placed
            .get(id)
            .ok_or_else(|| format!("placement {id:?} was not placed"))?;
        let character = world_ready(&mut self.front)
            .then(|| self.front.world_player())
            .flatten()
            .map(|player| (player.zone, player.position));
        self.flush_server()?;
        let Some(note) = server.kill_corpse(id, corpse, character)? else {
            let npc = corpse.id;
            return self
                .link
                .borrow_mut()
                .wait_for_world(&format!("placement {id:?}'s corpse"), |message| {
                    Ok(match message {
                        ServerMessage::Death { id: dead, .. } => *dead == npc,
                        ServerMessage::EntitySpawn {
                            id: spawned, state, ..
                        } => *spawned == npc && state & state_bits::DEAD != 0,
                        _ => false,
                    })
                });
        };
        self.notes.push(note);
        Ok(())
    }

    fn fire(&mut self, index: usize, timed: &TimedEvent) -> Result<()> {
        // REF-020A (Q-1828): a quest list addressed to no NPC shows the setup's portrait, in the replay only (no wire
        // field); a `quest_menu` without one shows none.
        if let Event::QuestMenu { npc, portrait, .. } = &timed.event {
            let portrait = portrait.filter(|_| *npc == 0);
            self.front.set_replay_list_portrait(portrait);
        }
        // An external server has no way in for any server event, `warmap_flags`, `warmap_score` and
        // `warmap_flag_change` included: their war state (Q-1926) is set only on the embedded server.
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
            self.flush_server()?;
            server.gm_level(zone, true)?;
            let sent = self.front.send_world(ClientMessage::GmCommand {
                line: format!("durability {} {value}", slot.argument()),
            });
            let response = sent
                .map_err(Into::into)
                .and_then(|()| self.link.borrow_mut().gm_result());
            self.flush_server()?;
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
            // Q-2343: a placed monster leaving the world, where the character's client has it.
            Event::Despawn { entity: id }
                if self.placed.get(id).is_some_and(|placed| {
                    self.front
                        .world_entities()
                        .is_some_and(|world| world.get(placed.id).is_some())
                }) =>
            {
                Some("EntityDespawn")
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
            Event::WarTimer { .. } => Some("Timer"),
            Event::WarmapFlags { .. } => Some("WarObjectives"),
            Event::WarmapScore { .. } => Some("WarScore"),
            Event::WarmapFlagChange { .. } => Some("WarObjectiveChange"),
            // Q-2187: the server's opening of the window.
            Event::SelectWindow { .. } => timed.event.selected_window().and_then(SelectedWindow::opened),
            Event::ShowIcon { .. } => Some("ItemShowcase"),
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
            self.flush_server()?;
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
            self.flush_server()?;
            server.alliance_joined(clan)?;
            // Q-1747: the report notes the invitation the replay's own client sent.
            self.notes.push(format!(
                "sent the character's alliance invitation to {clan:?}'s chief at {:.1} s (Q-1747)",
                timed.t
            ));
            return Ok(());
        }
        self.flush_server()?;
        // Q-2305: from a `die { hp = "kept" }`, the link keeps the character's HP out of what the client is told,
        // until its respawn.
        if timed.event.keeps_hp() {
            self.link.borrow_mut().kept_hp.keep(timed.t);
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
        if let Event::QuestMenu { greeting, npc, .. } = &timed.event {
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

    /// REF-030: sends the start's `notices` as `NoticeLines` through the replay send hook, available once the character
    /// is resident, and waits for them, so the notice is applied before any checkpoint on this frame.
    fn send_notices(&mut self, server: &Embedded, notices: &[String]) -> Result<()> {
        self.flush_server()?;
        server.send_entry_notices(notices)?;
        self.link
            .borrow_mut()
            .wait_for_world("session.start.notices", |message| {
                Ok(matches!(message, ServerMessage::NoticeLines { lines } if lines == notices))
            })?;
        let time = self.front.front_time();
        self.renderer
            .scene
            .step_front(&mut self.front, FrameStep::Network, time);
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
        // REF-030 (Q-1766): the selecting clicks the replay plays before `rclick` steps on NPCs; not steps of their own.
        let selecting = selecting_clicks(&recording.steps, &recording.manifest.session.start.placements);
        let mut selecting = selecting.iter().peekable();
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
        // REF-033 (Q-1746): recorded times after an `arrive` step count from the run's own arrival. Q-1996: an entry
        // without its `arrive` step refuses a shared-setup capture only.
        // TST-051A item 1 (Q-2539): a played sequence's steps take effect on the frame at their time.
        let mut clock = arrive::Clock::new(&recording.steps, self.rate, arrive::ARRIVE_WAIT)
            .played(self.steps_at_their_time);
        if !recording.shared {
            clock = clock.warning(&recording.arrivals);
        }
        let motion_end = recording
            .checkpoints
            .iter()
            .map(|checkpoint| checkpoint_end(checkpoint, self.rate))
            .fold(0.0, f64::max);
        let weather_end = self.weather.as_slice().last().map(|change| change.t);
        let mut setup_on_arrival = self.front.screen() == Screen::CharacterSelect;
        let mut entry_scene_deadline = if setup_on_arrival {
            None
        } else {
            self.entry_deadline(recording, 0.0)
        };
        // A session that starts in the world has arrived by its first frame.
        let mut in_world = !setup_on_arrival && world_ready(&mut self.front);
        // Q-1994: the zone the run's client was last in the world in, once it is.
        let mut world_zone = None;
        if in_world {
            self.settle(&mut clock, report.as_deref_mut(), ArrivalKind::World, 0)?;
        }
        // REF-014 (Q-1920): the marks compared held at a loading state, in time order; the first is armed (its loading
        // screen held) once its opening time has played.
        let mut loading_marks = if report.is_some() {
            loading_marks(recording)?
        } else {
            Vec::new()
        };
        let mut armed = false;
        let frame_duration = Duration::from_secs_f64(1.0 / self.rate);
        self.link.borrow_mut().start();
        // TST-057, STR-013: a raw placeholder the run reports carries the run time it was first seen at.
        let run_time = super::smoke::warnings::RunTime::start();
        for tick in 0..=u64::from(cs_engine::capture::model::MAX_TICKS) {
            let next_frame = Instant::now() + frame_duration;
            // `--world-rate` (Q-2673): the client steps between the last recorded frame and this one, with no input.
            for t in substep_times(tick, self.rate, self.substeps) {
                self.link.borrow_mut().time(t);
                self.step()?;
                while self.front.poll_world().is_some() {}
            }
            let t = tick as f64 / self.rate;
            run_time.at(t);
            self.link.borrow_mut().time(t);
            self.schedule_poses(tick, &clock, report.as_deref());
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
                        // Q-1994: the steps' Start press entered the world.
                        let arrival =
                            self.enter(&mut clock, report.as_deref_mut(), ArrivalKind::World, tick)?;
                        entry_scene_deadline =
                            self.arrive(recording, arrival.map_or(t, |arrive| arrive.t))?;
                        setup_on_arrival = false;
                        self.apply_environment(tick, &clock)?;
                    }
                }
                // Q-2212 (REF-030): what the server sends from a timed event on is not the entry's.
                self.link.borrow_mut().entry_scene.end();
                self.fire(index, event).map_err(|error| {
                    format!("server_events entry {} at t={}: {error}", index + 1, event.t)
                })?;
            }
            // REF-020A (Q-1764): a corpse due at this tick, on the clock of the steps and server events.
            if let Target::Embedded(server) = self.target {
                for (t, id) in due_corpses(&mut self.corpses, &clock, tick) {
                    self.kill_corpse(server, &id)
                        .map_err(|error| format!("the corpse kill at t={t}: {error}"))?;
                }
                // Q-2645 (REF-020A): the walking placements' steps due at this tick, on the same clock.
                let mut ended = BTreeSet::new();
                for (id, step) in due_walk_steps(&mut self.walks, &clock, tick) {
                    if ended.contains(&id) {
                        continue;
                    }
                    let walking = self
                        .walk_step(server, &id, &step)
                        .map_err(|error| format!("placement {id:?}'s walk step at t={}: {error}", step.t))?;
                    if !walking {
                        ended.insert(id);
                    }
                }
                // Q-1898 (REF-030): the start's notices `notices_at` after entry, on the same clock. A zone change
                // still loading holds the timeline at this tick, as for a timed server event.
                if let Some(t) = due_notices(&mut self.notices_due, &clock, tick) {
                    let initial = self.arrival(false);
                    let arrival = hold_while_entering(&SystemClock::new(), WORLD_HOLD, initial, || {
                        self.step()?;
                        Ok(self.arrival(false))
                    })?;
                    if arrival != Arrival::Ready {
                        return Err(format!("session.start.notices at t={t} needs an active world").into());
                    }
                    let notices = &recording.manifest.session.start.notices;
                    self.send_notices(server, notices)
                        .map_err(|error| format!("session.start.notices at t={t}: {error}"))?;
                }
            }
            // REF-014: from its opening time, any loading screen the run shows is held at the mark's state (the loader
            // advances no phase and sends no `ZoneReady`), so the screen is still up when the mark is taken.
            if let Some(mark) = loading_marks.first()
                && !armed
                && clock.tick(mark.open).is_some_and(|due| due <= tick)
            {
                self.front.set_loading_override(Some(mark.state));
                armed = true;
            }
            // Network responses are applied at F4, before gesture targets are resolved at F5.
            let due = due_inputs(&mut steps, &mut selecting, &clock, tick, |index, step| {
                while let Some(row) = traffic.next_if(|row| row.t < step.t) {
                    // Q-998: traffic before the session's zero is context only, never waited for.
                    if row.t >= 0.0 && row.direction == Direction::In && traffic::gate(&row.message) {
                        *required.entry(row.message.clone()).or_default() += 1;
                    }
                }
                if acts(&step.action) {
                    self.link.borrow_mut().wait_for(&required)?;
                }
                if let Some(report) = report.as_mut() {
                    report.action(index, tick);
                }
                Ok(())
            })?;
            // Q-2212 (REF-030): the first step in the world that acts ends the entry, before it plays.
            if !setup_on_arrival && ends_entry(&due) {
                self.link.borrow_mut().entry_scene.end();
            }
            // REF-030 (Q-1903, Q-1931): the menus of the due `rclick` and `click` steps with `menu = "server"`, sent
            // once their clicks play.
            let menus: Vec<_> = due
                .iter()
                .filter_map(|due| match *due {
                    Due::Step(index, step) => step
                        .action
                        .server_menu()
                        .map(|entity| (index, &step.action, entity)),
                    Due::Select(_) => None,
                })
                .collect();
            let mut reported = Vec::new();
            // REF-033: a press acts on the frame the client displays. The replay draws only the frames it compares or
            // records, and a character's pick detail is set where it is drawn, so on a tick whose input presses a
            // pointer button the world is drawn first, once, as it stands after the previous tick's update and this
            // tick's server events: the frame the window would show when the press arrives. The image is discarded.
            on_displayed_frame(
                self,
                tick_presses(&due, &gestures, tick),
                |session| session.draw_for_press(tick as f64 / session.rate),
                |session| session.play_input(due, &mut gestures, &mut reported, tick),
            )?;
            self.notes.append(&mut reported);
            for (index, action, entity) in menus {
                self.server_menu(index, action, entity)?;
            }
            self.link.borrow().check_connection()?;
            let arrived = setup_on_arrival && world_ready(&mut self.front);
            if arrived {
                // Q-1994: the steps' Start press entered the world.
                let arrival = self.enter(&mut clock, report.as_deref_mut(), ArrivalKind::World, tick)?;
                entry_scene_deadline = self.arrive(recording, arrival.map_or(t, |arrive| arrive.t))?;
                setup_on_arrival = false;
            }
            // Q-1746: the first frame of a new zone after its loading, while an `arrive` step awaits one.
            let world = !setup_on_arrival && world_ready(&mut self.front);
            let ready = world && clock.pending().is_some();
            let mut zoned = false;
            if ready && !in_world && !arrived {
                zoned = self
                    .settle(&mut clock, report.as_deref_mut(), ArrivalKind::Zone, tick)?
                    .is_some();
            }
            in_world = ready;
            // Q-1994: the run's first frame in a zone other than the one it was in is a zone change, which an awaited
            // `arrive` step with what = "zone" settles; without one the capture is refused as NO_ARRIVE.
            if world {
                let now = self.front.world_player().map(|player| player.zone);
                if let (Some(was), Some(now)) = (world_zone, now)
                    && was != now
                    && !arrived
                    && !zoned
                {
                    self.enter(&mut clock, report.as_deref_mut(), ArrivalKind::Zone, tick)?;
                }
                world_zone = now.or(world_zone);
            }
            // Q-2029: the arrival may have placed the pins' checkpoints at this tick.
            self.schedule_poses(tick, &clock, report.as_deref());
            self.pin_poses()?;
            self.renderer.scene.tick(&mut self.front)?;
            self.observe_first_session();
            if arrived {
                self.apply_environment(tick, &clock)?;
            }
            if !setup_on_arrival {
                self.fix_start_clouds();
                self.fix_start_effects()?;
            }
            while self.front.poll_world().is_some() {}
            // TST-050: the event line takes this frame's lines and the own figure as the client stands after it.
            if let Some((recorder, _)) = self.events.as_mut() {
                let own = self.front.world_entities().and_then(|store| store.own());
                let drawn = own.and_then(|id| self.renderer.scene.entity_clips(id));
                recorder.observe(&self.front, t, drawn);
                recorder.hotkey_lines(t, self.front.take_hotkey_trace());
                // TST-051A item 4 (Q-2386): the frame's own blows, a `miss` for each that did nothing unprinted.
                let blows = self.front.take_own_blows();
                recorder.own_blows(t, &blows);
                // TST-051A item 10 (Q-2540): the frame's `damage` of a periodic tick is marked, and item 12 (Q-2554)
                // one that answers a `ProjectileHit`.
                let damage_lines = self.front.take_damage_lines();
                recorder.periodic_ticks(t, &blows, &damage_lines);
                recorder.projectile_hits(t, &blows, &damage_lines);
                // TST-051A: how long the own figure's main controller still blends into its clip.
                let left = own
                    .and_then(|id| self.renderer.scene.session_main(id))
                    .and_then(|main| main.blend)
                    .map(|blend| f64::from(blend.time - blend.elapsed));
                recorder.blend(t, left);
            }
            // REF-014 (Q-1920): the armed mark is taken on the run's first frame of its held loading screen, whatever
            // its `t`; a run that shows none within the world bound after the mark's time fails at the mark.
            let mut held = None;
            if armed && let Some(mark) = loading_marks.first() {
                if self.front.screen() == Screen::Loading {
                    if let Some(report) = report.as_mut() {
                        report.hold_loading(mark.checkpoint, tick);
                    }
                    held = Some(loading_marks.remove(0));
                } else if let Some(due) = clock.tick(mark.t)
                    && tick > due.saturating_add((WORLD_HOLD.as_secs_f64() * self.rate).ceil() as u64)
                {
                    return Err(format!(
                        "mark {:?} (t = {}) holds a loading state (REF-014), but the run showed no loading screen \
                         from t = {} to {} s after the mark",
                        mark.name,
                        mark.t,
                        mark.open,
                        WORLD_HOLD.as_secs()
                    )
                    .into());
                }
            }
            let mut windows = layout_windows(&self.front);
            if let Some(listed) = self.listed.as_mut() {
                listed.check(&clock, tick, &windows)?;
            }
            let compare = report
                .as_mut()
                .map(|report| report.observe(self.front.screen().name(), &windows, tick))
                .transpose()?
                .unwrap_or(false);
            // Q-2029: the report has now scheduled the frames it compares at this tick, which the pins' checkpoints
            // may fall on only now (an event this tick's update raised).
            self.schedule_poses(tick, &clock, report.as_deref());
            if compare
                && let Some(report) = report.as_mut()
                && still_holds(!setup_on_arrival, report.compares_timed_still(), || {
                    self.arrival(false)
                })
            {
                // A still is the UI and world at rest (REF-030): a zone change the replay is still loading holds the
                // timeline at this tick, as for a timed server event. A world that does not arrive within the bound
                // is compared as it stands, so the report shows it.
                hold_while_entering(&SystemClock::new(), WORLD_HOLD, Arrival::Entering, || {
                    self.step()?;
                    Ok(self.arrival(false))
                })?;
                while self.front.poll_world().is_some() {}
                windows = layout_windows(&self.front);
            }
            // Q-2029: a pin whose checkpoint is compared at this tick shows its frame in the frame drawn for it.
            self.show_poses(tick)?;
            if compare && let Some(report) = report.as_mut() {
                // Q-2037: a cloud phase pin whose checkpoint is compared at this tick draws its clouds in this frame.
                self.show_cloud_phase(report)?;
                // Q-2040: a preview phase pin whose checkpoint is compared at this tick draws the preview in this frame.
                self.show_preview_phase(report)?;
                // REF-035 (Q-1993, Q-2029): the recorded frame the developer fit is run on, when its checkpoint is
                // compared at this tick.
                let fit_frame = self
                    .fit
                    .as_ref()
                    .filter(|fit| !fit.done)
                    .and_then(|fit| report.compared_frame(&fit.checkpoint));
                let rendered = self.image(
                    tick,
                    report.held_loading(),
                    ReportPasses {
                        world_categories: report.wants_categories(),
                        // Q-2044: the window regions hold only the pixels their windows drew.
                        window_masks: report.wants_categories(),
                    },
                )?;
                report.frame(
                    tick,
                    Run {
                        image: &rendered.image,
                        categories: rendered.categories.as_ref(),
                        windows: &windows,
                        drawn: rendered.windows.as_ref(),
                    },
                )?;
                // The fit runs after the comparison, on the same frame, and ends the replay.
                if let Some(frame) = fit_frame {
                    let mut fit = self.fit.take().ok_or("missing developer fit")?;
                    // Q-2029: the frame a pin of the checkpoint shows its frame in, as drawn.
                    let fitted = super::fit::run(self, &fit, tick as f64 / self.rate, &frame);
                    fit.done = true;
                    self.fit = Some(fit);
                    return fitted;
                }
            }
            if let Some(mark) = held {
                // The mark is taken: the loading screen goes on from where the loader stood.
                self.front.set_loading_override(None);
                armed = false;
                self.notes.push(format!(
                    "mark {:?} (REF-014): compared held at its loading state on the run's loading screen at {} s; \
                     its t = {} is informative only",
                    mark.name,
                    tick as f64 / self.rate,
                    mark.t
                ));
            }
            // TST-050: a played sequence draws each frame, as the client does; the dump writes some of those frames,
            // so the event line is the same with it and without it.
            let dump = self.frame_dump.as_mut().and_then(|dump| dump.due(t));
            if self.draws_every_frame || dump.is_some() {
                let image = self.image(tick, None, ReportPasses::default())?.image;
                if let Some(path) = dump {
                    if let Some(parent) = path.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    cs_engine::capture::images::write_png(&path, &image)?;
                }
            }
            if let Some(recorder) = recorder.as_mut().filter(|writer| writer.wants(tick)) {
                recorder.frame(
                    tick,
                    self.image(tick, None, ReportPasses::default())?.image,
                    &windows,
                )?;
            }
            let weather_tail = weather_end.and_then(|t| clock.tick(t)).unwrap_or_default();
            if clock
                .run_time(motion_end)
                .is_some_and(|end| tick >= ((end * self.rate).ceil() as u64).max(weather_tail))
                && steps.peek().is_none()
                && server_events.peek().is_none()
                && loading_marks.is_empty()
                && self.corpses.is_empty()
                && self.notices_due.is_none()
                && gestures.is_empty()
                && self
                    .events
                    .as_ref()
                    .is_none_or(|(_, end)| clock.run_time(*end).is_some_and(|end| t + 1e-9 >= end))
                && !report
                    .as_ref()
                    .is_some_and(|report| report.has_scheduled_frames())
            {
                self.note_held_scenes();
                self.note_first_session();
                return Ok(());
            }
            // A server on its own clock (an external one) is paced in real time while the simulation always uses
            // 1/rate; the embedded server keeps the replay's virtual clock and needs no pacing (Q-2023).
            if !self.link.borrow().virtual_clock() {
                std::thread::sleep(next_frame.saturating_duration_since(Instant::now()));
            }
        }
        Err("session exceeded the fixed frame limit".into())
    }

    /// REF-033: plays the input `due` at `tick` through the front's frame: each step's gesture is scheduled at F5,
    /// against the front as it stands, and what `gestures` holds for the tick is queued. A named control not shown
    /// is pushed to `reported` (Q-1735).
    fn play_input(
        &mut self,
        due: Vec<Due<'_>>,
        gestures: &mut input::Gestures,
        reported: &mut Vec<String>,
        tick: u64,
    ) -> Result<()> {
        self.sync_server()?;
        let mut host = InputFrame {
            front: &mut self.front,
            scene: &self.renderer.scene,
            textures: &mut self.renderer.textures,
            input: Some(|front: &mut FrontRuntime| {
                front.sync_story_windows();
                for due in due {
                    // REF-030 (Q-1766): the selecting click plays only while its NPC is not the character's
                    // target, as it stands at the click's own tick.
                    if let Due::Select(click) = due
                        && !selecting_plays(
                            front.world_target(),
                            self.placed.get(&click.entity).map(|placed| placed.id),
                        )
                    {
                        continue;
                    }
                    let entity_point = |name: &str| -> Result<_> {
                        let pointed = pointed(&self.objects, name, || {
                            self.placed.get(name).map(|placed| placed.id)
                        });
                        let [x, y] = match pointed {
                            // Q-2210: where CS draws the object's shape.
                            Some(Pointed::Object(object)) => self
                                .renderer
                                .scene
                                .session_object_point(object.event_id, object.position)
                                .ok_or_else(|| {
                                    format!(
                                        "object placement {name:?} (event id {}) is not drawn in the viewport",
                                        object.event_id
                                    )
                                })?,
                            Some(Pointed::Entity(id)) => {
                                let entity = front
                                    .world_entities()
                                    .and_then(|world| world.get(id))
                                    .ok_or_else(|| format!("placement {name:?} is outside the visible world"))?;
                                self.renderer
                                    .scene
                                    .session_entity_point(entity)
                                    .ok_or_else(|| format!("placement {name:?} is outside the viewport"))?
                            }
                            None => return Err(format!("placement {name:?} is outside the visible world").into()),
                        };
                        Ok(cs_platform::input::CursorPosition {
                            x: f64::from(x),
                            y: f64::from(y),
                        })
                    };
                    let hidden = gestures
                        .schedule(
                            due.action(),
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
                            format!("{}: {error}{refused}", due.label())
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
                            "{}: {reason}{refused}; pressed the step's pixel [{x}, {y}]",
                            due.label()
                        ));
                    }
                }
                for event in gestures.take(tick, front.input.cursor_hold()) {
                    // TST-050: each key and button the frame takes, on the sequence's clock.
                    if tracing::enabled!(target: crate::net::SEQUENCE_TRACE, tracing::Level::DEBUG) {
                        tracing::debug!(
                            target: crate::net::SEQUENCE_TRACE,
                            "frame {tick}: sequence {:.4} s: takes {event:?}",
                            tick as f64 / self.rate,
                        );
                    }
                    front.queue_input(event);
                }
                Ok(())
            }),
            result: Ok(()),
        };
        self.clock.run(&mut host);
        self.frames += 1;
        host.result
    }

    /// REF-030 (Q-1903, Q-1931): the `rclick` or `click` step `index` (`action`) with `menu = "server"` has played
    /// its click on the npc placement `entity`, which selected nothing: a right press interacts only with the current
    /// target (51i §3.5), and such a `click` presses nothing (it only moves the pointer there). The replay asks the
    /// server to interact with the NPC, as talking to it does, so the server sends what talking sends and keeps the
    /// menu open on its side, and waits for what talking answers ([`talk_answer`]): the NPC's menu, an event dialogue,
    /// its quest list or the window its talk opens. It notes the step with what arrived and the character's target
    /// after the click. An NPC that already was the target was talked to by an `rclick`'s right press itself, as a plain
    /// `rclick` is: the replay then asks for nothing and notes that.
    fn server_menu(&mut self, index: usize, action: &Action, entity: &str) -> Result<()> {
        let right = matches!(action, Action::Rclick { .. });
        let label = format!(
            "steps.toml step {} ({}, menu = \"server\", {})",
            index + 1,
            if right { "rclick" } else { "click" },
            if right { "Q-1903" } else { "Q-1903, Q-1931" }
        );
        let npc = self
            .placed
            .get(entity)
            .map(|placed| placed.id)
            .ok_or_else(|| format!("{label}: placement {entity:?} is not in the world"))?;
        let target = self.front.world_target();
        let named = match target {
            None => "none".to_owned(),
            Some(Selection::Entity(id)) => self
                .placed
                .iter()
                .find(|(_, placed)| placed.id == id)
                .map_or_else(
                    || format!("entity {id}"),
                    |(name, _)| format!("placement {name:?}"),
                ),
            Some(Selection::Object(id)) => format!("object {id}"),
        };
        if right && !selecting_plays(target, Some(npc)) {
            self.notes.push(format!(
                "{label}: placement {entity:?} was the character's target, so the right press talked to it; the \
                 replay asked for no menu"
            ));
            return Ok(());
        }
        self.front
            .send_world(ClientMessage::Interact { target: npc })
            .map_err(|error| format!("{label}: {error}"))?;
        // What talking sends: the NPC's menu, an event dialogue, its quest list or the window it opens.
        let mut sent = None;
        self.link.borrow_mut().wait_for_world(
            &format!("{label}: placement {entity:?}'s menu"),
            |message| {
                sent = talk_answer(message)
                    .filter(|(id, _)| *id == npc)
                    .map(|(_, what)| what);
                Ok(sent.is_some())
            },
        )?;
        self.notes.push(format!(
            "{label}: no selecting click; the server sent placement {entity:?}'s {}; the character's target after \
             the click: {named}",
            sent.unwrap_or_default()
        ));
        Ok(())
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
        self.arrived(arrive, report, tick)?;
        Ok(Some(arrive))
    }

    /// Q-1994 (REF-033): as [`Self::settle`], for an arrival the run's steps made (a Start press, a zone change):
    /// without an awaited `arrive` step of that kind the capture is refused as `NO_ARRIVE`. Q-1996: in a capture
    /// without `setup = "shared"` the run goes on unaligned instead, and the warning is recorded once.
    fn enter(
        &mut self,
        clock: &mut arrive::Clock,
        report: Option<&mut Report<'_>>,
        what: ArrivalKind,
        tick: u64,
    ) -> Result<Option<arrive::Arrive>> {
        match clock.entered(what, tick)? {
            arrive::Entered::Settled(arrive) => {
                self.arrived(arrive, report, tick)?;
                Ok(Some(arrive))
            }
            arrive::Entered::Unawaited(warning) => {
                if let Some(warning) = warning {
                    self.notes.push(warning.clone());
                    self.warnings.push(warning);
                }
                Ok(None)
            }
        }
    }

    /// Settles `arrive` in the report and notes both arrival times.
    fn arrived(&mut self, arrive: arrive::Arrive, report: Option<&mut Report<'_>>, tick: u64) -> Result<()> {
        let what = arrive.what;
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
        Ok(())
    }

    /// A character-select recording's character has arrived in the world at `t`: apply the start state and
    /// return the deadline for closing entry scenes (Q-1005).
    fn arrive(&mut self, recording: &Recording, t: f64) -> Result<Option<f64>> {
        self.setup(recording, t)?;
        self.select_start_placement(recording)?;
        let deadline = self.entry_deadline(recording, t);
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

    /// REF-033: draws the world as it stands at `time` for a press to pick against, and discards the image. Picking
    /// a character tests the detail it was last drawn at, which only a draw sets. Nothing is drawn off the world
    /// screen, where a press picks no character; the report and the recorder get no frame from it. The replay draws
    /// at a tick's time; the smoke run (TST-042) at the front's own time, before a click on a world character.
    pub(super) fn draw_for_press(&mut self, time: f64) -> Result<()> {
        if self.front.screen() == Screen::World {
            drop(self.render(time, ReportPasses::default())?);
        }
        Ok(())
    }

    /// The frame at `tick`; with `held`, the loading screen drawn held at that state (REF-014).
    fn image(
        &mut self,
        tick: u64,
        held: Option<Loading>,
        passes: ReportPasses,
    ) -> Result<super::super::render::Rendered> {
        let time = tick as f64 / self.rate;
        self.renderer.frame_with_categories(
            &mut self.front,
            held.map(State::Loading),
            time,
            time,
            false,
            passes,
        )
    }

    fn render(&mut self, time: f64, passes: ReportPasses) -> Result<super::super::render::Rendered> {
        self.renderer
            .frame_with_categories(&mut self.front, None, time, time, false, passes)
    }
}

/// TST-050: how long after each step's `t` the frame dump takes a frame, so the frame after each key is there.
pub(super) const AFTER_STEP: f64 = 0.1;

/// TST-050 (`--run-sequences --frames <seconds>`): the frames a played sequence writes into `dir` as PNGs, named by
/// their `t` to 3 decimals ([`frame_name`]): one every `every` seconds of script time from 0 to the play's end, and one
/// at each step's `t` plus [`AFTER_STEP`]; each is the first frame of the run at or after its time, and times that
/// fall on one frame write it once.
#[derive(Debug)]
pub struct FrameDump {
    dir: PathBuf,
    times: Vec<f64>,
    next: usize,
}

impl FrameDump {
    pub fn new(dir: PathBuf, every: f64, steps: &[f64], end: f64) -> Self {
        let count = if every > 0.0 && every.is_finite() {
            (end.max(0.0) / every + 1e-9).floor() as u64 + 1
        } else {
            0
        };
        let mut times: Vec<f64> = (0..count).map(|n| n as f64 * every).collect();
        times.extend(steps.iter().map(|t| t + AFTER_STEP));
        times.sort_by(f64::total_cmp);
        Self { dir, times, next: 0 }
    }

    /// The file the frame at `t` goes to, when a time of the dump is due by it.
    fn due(&mut self, t: f64) -> Option<PathBuf> {
        let start = self.next;
        while self.times.get(self.next).is_some_and(|at| *at <= t + 1e-9) {
            self.next += 1;
        }
        (self.next > start).then(|| self.dir.join(frame_name(t)))
    }
}

/// TST-050: the file name of the dump's frame at `t`.
pub fn frame_name(t: f64) -> String {
    format!("{t:.3}.png")
}

/// The replay window's size: the recording's viewport (1024 × 768 for a REF-030 play session, a setup capture's own
/// `viewport` for REF-020A), or 1024 × 768 for a run without a recording.
fn replay_viewport(recording: Option<&Recording>) -> [u32; 2] {
    recording.map_or(model::VIEWPORT, |recording| recording.manifest.viewport())
}

/// Applies a recording's `[settings]` to the replay's store, windowed at `viewport`; returns the setup notes.
fn apply_settings(
    store: &mut SettingsStore,
    settings: &BTreeMap<String, Value>,
    viewport: [u32; 2],
) -> Result<Vec<String>> {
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
    let [width, height] = viewport;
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
                    !matches!(size.as_slice(), [Value::Integer(w), Value::Integer(h)] if [*w, *h] == viewport.map(i64::from))
                }) {
                    notes.push(format!("Session replay fixes {key} at {width} × {height}"));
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

/// A party copy's rows for a setup note: each name quoted, the leader's marked.
fn party_rows(rows: &[(String, bool)]) -> String {
    let rows: Vec<_> = rows
        .iter()
        .map(|(name, leader)| {
            if *leader {
                format!("{name:?} (leader)")
            } else {
                format!("{name:?}")
            }
        })
        .collect();
    format!("[{}]", rows.join(", "))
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

/// Q-1794 (REF-020A): a start's `window_order`, front first: the listed windows go in front of the others in that
/// order, without a focus change. `always_on_top` windows stay in front of them (UIS-022, UIS-024 keep them there at
/// every raise); the notes name a listed window that is not shown, and a listed order those windows change.
fn apply_window_order(windows: &mut WindowManager, names: &[String]) -> Vec<String> {
    let mut notes = Vec::new();
    let mut ids = Vec::new();
    for name in names {
        match windows
            .named_window(name)
            .filter(|&id| windows.window(id).is_some_and(UiWindow::visible))
        {
            Some(id) => ids.push(id),
            None => notes.push(format!(
                "window_order: {name:?} is not shown before the first step, so its place is not set (Q-1794)"
            )),
        }
    }
    windows.bring_to_front(&ids);
    let placed: Vec<_> = windows
        .visible()
        .filter(|(id, _)| ids.contains(id))
        .map(|(id, _)| id)
        .collect();
    if placed != ids {
        let placed: Vec<_> = placed
            .iter()
            .filter_map(|&id| windows.window(id).map(UiWindow::name))
            .collect();
        notes.push(format!(
            "window_order: always_on_top windows stay in front of the others (UIS-022); the listed windows stand \
             {placed:?}, front first (Q-1794)"
        ));
    }
    notes
}

/// The visible registry windows drawn from a layout: the UI regions the report scores (REF-034).
/// REF-017 (Q-2100): a larger capture's `windows` list, every entry of which is open at each checkpoint's mark; the
/// marks still to check, in time order.
pub(super) struct ListedWindows {
    names: Vec<String>,
    marks: std::collections::VecDeque<(String, f64)>,
}

impl ListedWindows {
    pub fn new(recording: &Recording) -> Self {
        let mut marks: Vec<_> = recording
            .checkpoints
            .iter()
            .map(|checkpoint| (checkpoint.name.clone(), checkpoint.t))
            .collect();
        marks.sort_by(|a, b| a.1.total_cmp(&b.1));
        Self {
            names: recording.manifest.windows.clone().unwrap_or_default(),
            marks: marks.into(),
        }
    }

    /// Checks the windows `open` at `tick` against the list at each mark due by then on `clock`.
    fn check(&mut self, clock: &arrive::Clock, tick: u64, open: &[Window]) -> Result<()> {
        while let Some((mark, t)) = self.marks.front()
            && clock.tick(*t).is_some_and(|due| due <= tick)
        {
            if let Some(name) = self
                .names
                .iter()
                .find(|name| !open.iter().any(|window| &window.name == *name))
            {
                return Err(
                    format!("listed window {name:?} is not open at mark {mark:?} (REF-017, Q-2100)").into(),
                );
            }
            self.marks.pop_front();
        }
        Ok(())
    }

    /// Fails for a mark the replay ended before reaching.
    pub fn finish(&self) -> Result<()> {
        match self.marks.front() {
            Some((mark, t)) => Err(format!("the replay ended before mark {mark:?} (t = {t})").into()),
            None => Ok(()),
        }
    }
}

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

/// The recorded time up to which the run must go for `checkpoint`. REF-030 (Q-1847): a still is the frame at its row's
/// `t`, its `settle` adding no delay; a motion sequence runs on from there for `settle` seconds, and one more drawn
/// frame where the capture drew slower than the session's `rate` (REF-014's `within`).
/// `--world-rate` (Q-2673): the client steps per recorded frame at `rate` frames a second, the fewest that make at
/// least `world_rate` steps a second; 1 without it. A step shorter than 1 ms (ENG-024) is refused.
pub(super) fn world_substeps(rate: f64, world_rate: Option<f64>) -> std::result::Result<u32, String> {
    let Some(world_rate) = world_rate else {
        return Ok(1);
    };
    let substeps = (world_rate / rate - 1e-9).ceil().max(1.0);
    if !substeps.is_finite() || rate * substeps > super::MAX_WORLD_RATE {
        return Err(format!(
            "--world-rate {world_rate}: {substeps} steps per recorded frame at rate {rate} make steps shorter than 1 ms"
        ));
    }
    Ok(substeps as u32)
}

/// `--world-rate` (Q-2673): the times on the replay's clock of the client steps that run, with no input, before
/// recorded frame `tick` at `rate`: `substeps` − 1 of them, evenly after the previous recorded frame. None before the
/// first.
fn substep_times(tick: u64, rate: f64, substeps: u32) -> impl Iterator<Item = f64> {
    let previous = tick.checked_sub(1);
    (1..substeps)
        .filter(move |_| previous.is_some())
        .map(move |step| (previous.unwrap_or_default() as f64 + f64::from(step) / f64::from(substeps)) / rate)
}

fn checkpoint_end(checkpoint: &model::Checkpoint, rate: f64) -> f64 {
    match checkpoint.kind {
        model::Kind::Still => checkpoint.t,
        model::Kind::Motion if checkpoint.draw_rate < rate => {
            checkpoint.t + checkpoint.settle + 1.0 / checkpoint.draw_rate
        }
        model::Kind::Motion => checkpoint.t + checkpoint.settle,
    }
}

/// Whether a frame compared now holds the timeline for the world: a `still` on the session's clock
/// (`timed_still`, REF-030's UI and world at rest), once the character is `in_world`, while a zone change is still
/// loading. The front end before the first arrival, motion and frames with their own `align` keep the session's
/// time, and the world is not asked about then.
fn still_holds(in_world: bool, timed_still: bool, arrival: impl FnOnce() -> Arrival) -> bool {
    in_world && timed_still && arrival() == Arrival::Entering
}

/// REF-014 (Q-2063): the capture's `chase_stop` as the client's controls take it: the entity the replay placed for its
/// target, found by `placed`, and the distance in metres. `None` without one; an error when the target was not placed.
fn chase_stop_entity(
    stop: Option<&ChaseStop>,
    placed: impl Fn(&str) -> Option<EntityId>,
) -> Result<Option<(EntityId, f32)>> {
    let Some(stop) = stop else {
        return Ok(None);
    };
    let id = placed(&stop.target).ok_or_else(|| {
        format!(
            "chase_stop.target {:?} was not placed (REF-014, Q-2063)",
            stop.target
        )
    })?;
    Ok(Some((id, stop.distance as f32)))
}

/// REF-020A (Q-1764): the recorded time at which the replay kills the `dead` placement `id`, set up at recorded time
/// `setup`: `remain` (the client's `entities.corpse.remain`) / 2 seconds before the first step that names it. None,
/// a kill at setup, when no step names it or that time is not after setup.
fn corpse_kill_time(id: &str, steps: &[model::Step], remain: f32, setup: f64) -> Option<f64> {
    let first = steps
        .iter()
        .find(|step| step.action.entities().any(|entity| entity == id))?;
    let kill = first.t - f64::from(remain) / 2.0;
    (kill > setup).then_some(kill)
}

/// REF-020A (Q-1764): takes from `corpses` those due at `tick`, on the clock of the steps and server events.
fn due_corpses(corpses: &mut Vec<(f64, String)>, clock: &arrive::Clock, tick: u64) -> Vec<(f64, String)> {
    let (due, later) = std::mem::take(corpses)
        .into_iter()
        .partition(|(t, _)| clock.tick(*t).is_some_and(|due| due <= tick));
    *corpses = later;
    due
}

/// Q-2645 (REF-020A): takes from `walks` (in time order) the steps due at `tick`, on the clock of the steps and server
/// events, as a timed server event at the same time would be.
fn due_walk_steps(
    walks: &mut Vec<(String, WalkStep)>,
    clock: &arrive::Clock,
    tick: u64,
) -> Vec<(String, WalkStep)> {
    let due = walks
        .iter()
        .take_while(|(_, step)| clock.tick(step.t).is_some_and(|due| due <= tick))
        .count();
    walks.drain(..due).collect()
}

/// Q-1898 (REF-030): the recorded time at which the start's notices are sent for an entry at recorded time `entry`:
/// `notices_at` seconds later, or `None` for a `notices_at` of 0, which sends them at entry.
fn notices_time(entry: f64, notices_at: f64) -> Option<f64> {
    (notices_at > 0.0).then_some(entry + notices_at)
}

/// Q-1898 (REF-030): takes the notices' recorded time from `due` when it is due at `tick`, on the clock of the steps
/// and server events, so they are sent once.
fn due_notices(due: &mut Option<f64>, clock: &arrive::Clock, tick: u64) -> Option<f64> {
    due.take_if(|t| clock.tick(*t).is_some_and(|due| due <= tick))
}

/// REF-030 (Q-1766): how long before an `rclick` on an NPC its selecting click plays, in recorded seconds.
const SELECT_LEAD: f64 = 0.3;

/// REF-030 (Q-1766): the selecting `click` the replay plays before an `rclick` step that names an `npc` placement.
/// It is internal: it has no step index, no report step record and no checkpoint label of its own, and `steps.toml`'s
/// steps (with what they name, such as Q-1764's first naming step) stay as written.
#[derive(Debug)]
struct Selecting {
    /// The `rclick` step's index in `steps.toml`.
    step: usize,
    /// The recorded time the click plays at.
    t: f64,
    /// The `npc` placement the `rclick` names.
    entity: String,
    /// A left `click` on the `rclick`'s point (`x`, `y` and `entity`) with the `rclick`'s `hold`, the default one tick
    /// when it has none.
    action: Action,
}

/// REF-030 (Q-1766): the selecting clicks for `steps`, in step order: one for each `rclick` that names an `npc`
/// placement of `placements`, no `control` and no `menu` (Q-1903), [`SELECT_LEAD`] before it. Where that falls before the previous
/// step's recorded time (an `arrive` step's included, so never before a recorded arrival or the setup made at it) or
/// before the session's zero, the click plays at that time instead: it never moves ahead of a step the script plays
/// before the `rclick`, and never after the `rclick`. It may then share the tick of the previous step or the `rclick`;
/// it is played after the one and before the other.
fn selecting_clicks(steps: &[model::Step], placements: &[setup::Placement]) -> Vec<Selecting> {
    let npc = |id: &str| {
        placements
            .iter()
            .any(|placement| placement.id == id && placement.kind == PlacementKind::Npc)
    };
    let mut previous = 0.0_f64;
    let mut clicks = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        // Q-1903: an `rclick` with `menu = "server"` stands for a menu opened by command, and gets none (as does a
        // `click` with it, which is not an `rclick`, Q-1931).
        if let Action::Rclick {
            x,
            y,
            control: None,
            entity: Some(entity),
            hold,
            menu: None,
        } = &step.action
            && npc(entity)
        {
            clicks.push(Selecting {
                step: index,
                t: (step.t - SELECT_LEAD).max(previous).min(step.t),
                entity: entity.clone(),
                action: Action::Click {
                    x: *x,
                    y: *y,
                    control: None,
                    entity: Some(entity.clone()),
                    hold: *hold,
                    menu: None,
                },
            });
        }
        previous = step.t;
    }
    clicks
}

/// REF-030 (Q-1766): whether the selecting click plays: only while its placement, the entity `placed`, is not the
/// character's `target`.
/// REF-030 (Q-1903, Q-1931): the NPC a server message answers talking to with, and what it is in plain words. Talking
/// to an NPC answers with its menu, an event dialogue or prompt, its quest list, or the window or offer its talk opens
/// (the server's NPC talk dispatch); other messages, an NPC window's close among them, are no answer.
fn talk_answer(message: &ServerMessage) -> Option<(EntityId, String)> {
    let (npc, what) = match message {
        ServerMessage::NpcMenu { npc, menu, .. } => return Some((*npc, format!("menu {menu}"))),
        ServerMessage::NpcDialog { npc, .. } => ((*npc)?, "dialogue"),
        ServerMessage::NpcPrompt { npc, .. } => ((*npc)?, "prompt"),
        ServerMessage::NpcQuestList { npc, .. } => (*npc, "quest list"),
        ServerMessage::ShopOpen { npc, .. } => (*npc, "shop"),
        ServerMessage::RepairOpen { npc, .. } => (*npc, "repair window"),
        ServerMessage::StorageOpen { npc, .. } => (*npc, "storage"),
        ServerMessage::ServiceOpen { npc, .. } => (*npc, "service window"),
        ServerMessage::ClassChangeOffer { npc, .. } => (*npc, "class change offer"),
        ServerMessage::WarpList {
            source: WarpSource::Npc,
            source_id,
            ..
        } => (*source_id, "warp list"),
        ServerMessage::Board { npc, .. } => (*npc, "war board"),
        ServerMessage::ArenaList { npc, .. } => (*npc, "arena list"),
        ServerMessage::RulerOpen { npc, .. } => (*npc, "ruler window"),
        ServerMessage::MapVoteReply { npc, .. } => (*npc, "map vote"),
        ServerMessage::SiegeOpen { npc, .. } => (*npc, "siege window"),
        ServerMessage::CloakList { npc, .. } => (*npc, "cloak list"),
        ServerMessage::FortuneOpen { npc, .. } => ((*npc)?, "fortune"),
        ServerMessage::FeatureOpen { npc, .. } => ((*npc)?, "feature window"),
        ServerMessage::SaleBoardList { npc, .. } => ((*npc)?, "sale board"),
        _ => return None,
    };
    Some((npc, what.to_owned()))
}

/// What a pointer step's `entity` names: a placed character's entity, or (Q-2210) an object placement's zone object.
#[derive(Debug, PartialEq)]
enum Pointed {
    Entity(EntityId),
    Object(ZoneObject),
}

/// The target of a pointer step's `entity` `name`: the zone object of `objects` it names (Q-2210), else the entity
/// `placed` gives it; `None` when it names neither.
fn pointed(
    objects: &BTreeMap<String, ZoneObject>,
    name: &str,
    placed: impl FnOnce() -> Option<EntityId>,
) -> Option<Pointed> {
    match objects.get(name) {
        Some(object) => Some(Pointed::Object(*object)),
        None => placed().map(Pointed::Entity),
    }
}

fn selecting_plays(target: Option<Selection>, placed: Option<EntityId>) -> bool {
    placed.is_none_or(|id| target != Some(Selection::Entity(id)))
}

/// What a tick plays, in order: a step of `steps.toml`, or the selecting click before an `rclick` (Q-1766).
enum Due<'s> {
    Step(usize, &'s model::Step),
    Select(&'s Selecting),
}

impl Due<'_> {
    fn action(&self) -> &Action {
        match self {
            Self::Step(_, step) => &step.action,
            Self::Select(click) => &click.action,
        }
    }

    /// The name errors and notes give it: the selecting click goes by its `rclick` step's number.
    fn label(&self) -> String {
        match self {
            Self::Step(index, step) => format!("step {} ({:?})", index + 1, step.action),
            Self::Select(click) => format!(
                "step {} (the selecting click before it, Q-1766: {:?})",
                click.step + 1,
                click.action
            ),
        }
    }
}

/// Takes from `steps` what is due at `tick` on `clock`, in order, with each due selecting click of `selecting` just
/// before its `rclick`. `take` runs for each step taken (not for a selecting click), as it is taken. REF-033
/// (Q-1746): a settled `arrive` step is passed over; an awaited one holds what follows it, and fails the session past
/// its bound.
fn due_inputs<'s>(
    steps: &mut std::iter::Peekable<std::iter::Enumerate<std::slice::Iter<'s, model::Step>>>,
    selecting: &mut std::iter::Peekable<std::slice::Iter<'s, Selecting>>,
    clock: &arrive::Clock,
    tick: u64,
    mut take: impl FnMut(usize, &'s model::Step) -> Result<()>,
) -> Result<Vec<Due<'s>>> {
    let mut due = Vec::new();
    while let Some(&(index, step)) = steps.peek() {
        if let Action::Arrive { what, .. } = step.action {
            // REF-033 (Q-1746): what follows waits for the run's own arrival, for at most the bound.
            if clock.settled(index) {
                steps.next();
                continue;
            }
            if clock.overdue(tick) {
                return Err(format!(
                    "session failed at steps.toml step {} (arrive {}, t = {}): the client drew no first {} frame \
                     within {} s",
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
        // Q-1766: the step before the `rclick` has played, so its selecting click may, on the `rclick`'s clock.
        if let Some(click) = selecting.next_if(|click| {
            click.step == index && clock.input_tick(index, click.t).is_some_and(|due| due <= tick)
        }) {
            due.push(Due::Select(click));
        }
        if clock.input_tick(index, step.t).is_none_or(|due| due > tick) {
            break;
        }
        take(index, step)?;
        due.push(Due::Step(index, step));
        steps.next();
    }
    Ok(due)
}

/// REF-020A `[session.start]` (Q-1768): the game hour the replay sets at the session's start (the setup's `time {hour}`
/// command and the scene's clock), the stated `time_of_day` or 12:00, with a defaulted time noted. A run without a
/// recording (the smoke run) sets none.
fn start_hour(start: Option<&Start>, notes: &mut Vec<String>) -> Option<f64> {
    let (seconds, note) = start?.start_time();
    notes.extend(note);
    Some(f64::from(seconds) / 3600.0)
}

/// REF-030 `[session.start]` (Q-1880): both cloud UV sets' offsets the replay sets at the session's t = 0, the stated
/// `cloud_offset` or [0, 0, 0, 0], with a defaulted offset noted. A run without a recording (the smoke run) sets none.
fn start_clouds(start: Option<&Start>, notes: &mut Vec<String>) -> Option<[[f64; 2]; 2]> {
    let (offsets, note) = start?.start_clouds();
    notes.extend(note);
    Some(offsets)
}

/// REF-020A `[session.start]` `hotkeys`: the bar entry a start's hotkey gives, a skill or (Q-1803) an item, by its
/// converted id's number; `None` for an id without one, which the setup notes.
fn replay_key(hotkey: &Hotkey) -> Option<(u8, u8, ReplayKey)> {
    let key = match (&hotkey.skill, &hotkey.item) {
        (Some(skill), _) => ReplayKey::Skill(skill.number()?),
        (None, Some(item)) => ReplayKey::Item(item.number()?),
        (None, None) => return None,
    };
    Some((hotkey.page, hotkey.slot, key))
}

/// REF-020A `[session.start]` (Q-1802): the weather changes the replay applies: the start's, or, without `weather`,
/// one clear change at t = 0 (type 0, which [`Live::apply_environment`] sets as the zone's base preset at intensity
/// 0). A run without a recording (the smoke run) sets none.
fn start_weather(start: Option<&Start>) -> Vec<WeatherChange> {
    match start {
        Some(start) if start.weather.is_empty() => vec![WeatherChange {
            t: 0.0,
            preset: 0,
            amount: 0,
        }],
        Some(start) => start.weather.clone(),
        None => Vec::new(),
    }
}

/// REF-020A (Q-1802): clear weather in a zone with weather `presets`: its base preset at intensity 0. The reason it
/// cannot be set, as a report note, when the zone's weather is `locked` or it has no base preset.
fn clear_weather(
    presets: &[cs_formats::environment::Preset],
    locked: bool,
) -> std::result::Result<WeatherState, String> {
    if locked {
        return Err("clear weather (Q-1802): the zone's weather is locked; it keeps the lock".into());
    }
    presets
        .iter()
        .find(|preset| preset.role == cs_formats::environment::Role::Base)
        .map(|preset| WeatherState {
            preset: preset.id,
            intensity: 0.0,
        })
        .ok_or_else(|| "clear weather (Q-1802): the zone's environment has no base weather preset".into())
}

/// REF-033: whether playing `action` presses a pointer button, a press that may pick a character in the world. A
/// `click` with `menu = "server"` presses none (Q-1931).
fn press_needs_frame(action: &Action) -> bool {
    matches!(
        action,
        Action::Click { menu: None, .. }
            | Action::Dclick { .. }
            | Action::Rclick { .. }
            | Action::Drag { .. }
    )
}

/// REF-033: whether the input played at `tick` presses a pointer button: a due step or selecting click (Q-1766) that
/// presses one, or a press `gestures` holds for the tick from an earlier step (a `dclick`'s second press).
fn tick_presses(due: &[Due<'_>], gestures: &input::Gestures, tick: u64) -> bool {
    due.iter().any(|due| press_needs_frame(due.action())) || gestures.presses_at(tick)
}

/// REF-033: plays a tick's `input` on the frame the client displays: when the tick `presses` a pointer button,
/// `draw` runs first, once, so that the press picks against the world as drawn; otherwise nothing is drawn.
fn on_displayed_frame<S: ?Sized>(
    session: &mut S,
    presses: bool,
    draw: impl FnOnce(&mut S) -> Result<()>,
    input: impl FnOnce(&mut S) -> Result<()>,
) -> Result<()> {
    if presses {
        draw(session)?;
    }
    input(session)
}

/// REF-014 (Q-1920): a mark compared held at a loading state.
struct LoadingMark<'r> {
    checkpoint: usize,
    name: &'r str,
    /// The mark's recorded time, informative only.
    t: f64,
    /// The recorded time from which the run's loading screen is held for the mark: the latest of the input steps
    /// before it in the script, the `zone_change` server events at or before its `t` and the other checkpoints before
    /// its `t`, else the session's start.
    open: f64,
    state: LoadingOverride,
}

/// The marks of `recording` that hold a loading state, in checkpoint (time) order.
fn loading_marks(recording: &Recording) -> Result<Vec<LoadingMark<'_>>> {
    let mut marks = Vec::new();
    for (index, checkpoint) in recording.checkpoints.iter().enumerate() {
        let Some(state) = checkpoint.state else {
            continue;
        };
        let step = recording
            .steps
            .iter()
            .position(|step| matches!(&step.action, Action::Mark { name, .. } if *name == checkpoint.name))
            .ok_or_else(|| format!("checkpoint {:?} has no mark", checkpoint.name))?;
        let steps = recording
            .steps
            .iter()
            .take(step)
            .filter(|step| {
                !matches!(
                    step.action,
                    Action::Mark { .. } | Action::Wait {} | Action::Arrive { .. }
                )
            })
            .map(|step| step.t);
        let zone_changes = recording
            .manifest
            .session
            .start
            .server_events
            .iter()
            .filter(|timed| matches!(timed.event, Event::ZoneChange { .. }) && timed.t <= checkpoint.t)
            .map(|timed| timed.t);
        let checkpoints = recording
            .checkpoints
            .iter()
            .filter(|other| other.t < checkpoint.t)
            .map(|other| other.t);
        marks.push(LoadingMark {
            checkpoint: index,
            name: &checkpoint.name,
            t: checkpoint.t,
            open: steps.chain(zone_changes).chain(checkpoints).fold(0.0, f64::max),
            state: loading_override(state)?,
        });
    }
    Ok(marks)
}

/// Q-1005, Q-1745, Q-2136: the recorded time before which the entry pop-ups are closed, for a character in the world
/// from `arrival`: a capture's first in-world checkpoint; for a `played` sequence (TST-050), which has no checkpoints
/// and records every frame from t = 0, its first acting step.
fn entry_deadline(recording: &Recording, played: bool, arrival: f64) -> Option<f64> {
    if played {
        recording
            .steps
            .iter()
            .filter(|step| acts(&step.action) && step.t >= arrival)
            .map(|step| step.t)
            .min_by(f64::total_cmp)
    } else {
        first_world_checkpoint(&recording.checkpoints, arrival)
    }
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
    textures: &'a mut UiTextures,
    input: Option<F>,
    result: Result<()>,
}

impl<F: FnOnce(&mut FrontRuntime) -> Result<()>> FrameHost for InputFrame<'_, F> {
    fn step(&mut self, step: FrameStep, time: FrameTime) {
        if step == FrameStep::Ui {
            // BLC-042 (ENG-067): as the window host does at F5, before the front's UI step opens the scene.
            self.textures.answer_story_backdrop(self.front, time.now);
            if let Some(input) = self.input.take() {
                self.result = input(self.front);
            }
        }
        self.scene.step_front(self.front, step, time);
    }
}

/// One frame of the session's front on `clock`, with no input, through the session's frame host.
pub(in crate::capture) fn run_frame(
    clock: &mut FrameLoop,
    front: &mut FrontRuntime,
    renderer: &mut Renderer,
) {
    clock.run(&mut InputFrame {
        front,
        scene: &renderer.scene,
        textures: &mut renderer.textures,
        input: None::<fn(&mut FrontRuntime) -> Result<()>>,
        result: Ok(()),
    });
}

/// Whether a step's `action` acts: anything but a `wait` or a `mark`.
fn acts(action: &Action) -> bool {
    !matches!(action, Action::Wait {} | Action::Mark { .. })
}

/// Q-2212 (REF-030): whether a tick's `due` input, played in the world, ends the entry: a step or selecting click that
/// acts.
fn ends_entry(due: &[Due<'_>]) -> bool {
    due.iter().any(|due| acts(due.action()))
}

/// What a new character's entry may open that the replay closes before the first in-world checkpoint (Q-1005).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EntryItem {
    /// The server's story scene (BLC-041).
    StoryScene,
    /// The story text overlay (NQP-051).
    StoryOverlay,
    /// A quest pop-up.
    QuestPopup,
    /// A status warning box that holds from entry, such as the National Point box (IWN-033, Q-1745).
    WarningBox,
}

/// Q-1005, Q-1745, Q-2136 (REF-030): what the server opens on entry is closed for every start; a `first_session`
/// start keeps only the client side's warning boxes (the National Point box), with its first-session tips.
fn closes_on_entry(item: EntryItem, first_session: bool) -> bool {
    match item {
        EntryItem::StoryScene | EntryItem::StoryOverlay | EntryItem::QuestPopup => true,
        EntryItem::WarningBox => !first_session,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// FXR-094 (Q-2673), `--world-rate`: a capture at 10 frames a second replayed at 30 or more steps a second runs
    /// three client steps per recorded frame, two of them before the recorded frame at a third of its interval each;
    /// without the option, or at the capture's own rate or below, one; steps under 1 ms are refused.
    #[test]
    fn q_2673_world_rate_splits_each_recorded_frame_into_equal_steps() {
        assert_eq!(world_substeps(10.0, None), Ok(1));
        assert_eq!(world_substeps(10.0, Some(5.0)), Ok(1));
        assert_eq!(world_substeps(10.0, Some(10.0)), Ok(1));
        assert_eq!(world_substeps(10.0, Some(30.0)), Ok(3));
        assert_eq!(world_substeps(10.0, Some(31.0)), Ok(4));
        assert_eq!(world_substeps(30.0, Some(60.0)), Ok(2));
        assert_eq!(world_substeps(10.0, Some(1000.0)), Ok(100));
        assert!(
            world_substeps(30.0, Some(1000.0)).is_err(),
            "34 steps of 1/30 s are under 1 ms"
        );

        assert_eq!(
            substep_times(0, 10.0, 3).count(),
            0,
            "nothing before the first recorded frame"
        );
        assert_eq!(substep_times(5, 10.0, 1).count(), 0);
        let times: Vec<f64> = substep_times(5, 10.0, 3).collect();
        assert_eq!(times.len(), 2);
        for (time, expected) in times.iter().zip([0.4 + 0.1 / 3.0, 0.4 + 0.2 / 3.0]) {
            assert!((time - expected).abs() < 1e-12, "{times:?}");
        }
    }

    /// TST-050 (`--frames`): the dump takes the first frame at or after each of its times, every 0.5 s here to the
    /// end and 0.1 s after the step at 1.0 s, each frame once, named by its `t` to 3 decimals.
    #[test]
    fn tst_050_the_frame_dump_takes_each_due_frame_once() {
        let mut dump = FrameDump::new(PathBuf::from("frames"), 0.5, &[1.0, 1.02], 2.0);
        let written: Vec<String> = (0..=75)
            .filter_map(|tick| dump.due(f64::from(tick) / 30.0))
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            written,
            [
                "0.000.png",
                "0.500.png",
                "1.000.png",
                "1.100.png",
                "1.133.png",
                "1.500.png",
                "2.000.png"
            ]
        );
        assert_eq!(frame_name(1.0 / 3.0), "0.333.png");
    }

    /// Q-2136 (REF-030): `first_session = true` keeps only the client side's entry boxes; the server's story scene,
    /// overlay and quest pop-ups are closed for every start, and the warning boxes only without a first session.
    #[test]
    fn q2136_first_session_keeps_only_the_client_sides_entry_boxes() {
        for item in [
            EntryItem::StoryScene,
            EntryItem::StoryOverlay,
            EntryItem::QuestPopup,
        ] {
            assert!(closes_on_entry(item, true), "{item:?}");
            assert!(closes_on_entry(item, false), "{item:?}");
        }
        assert!(!closes_on_entry(EntryItem::WarningBox, true));
        assert!(closes_on_entry(EntryItem::WarningBox, false));
    }

    /// REF-030 (Q-2212, Q-2224): on an external server, a start whose `first_session` is false or absent gets no
    /// entry `StoryScene`: the link holds the server's back from the client and notes it as standing in for the
    /// server-side skip, while the rest of the entry's traffic reaches the client. The first step in the world that
    /// acts ends the entry (a `wait` or `mark` does not), so a step's scene does reach the client. The embedded
    /// server sends no entry scene for such a start, so its link holds nothing back and notes nothing. A
    /// `first_session = true` start's entry scene reaches the client on either target, and the replay closes it
    /// (Q-2136).
    #[test]
    fn ref_030_q2212_q2224_only_an_external_servers_entry_story_scene_is_held_back() {
        use crate::front::session::SessionEvent;

        let scene = |scene| SessionEvent::WorldMessage(ServerMessage::StoryScene { scene });
        let notice = || {
            SessionEvent::WorldMessage(ServerMessage::NoticeLines {
                lines: vec!["entry notice".into()],
            })
        };
        let step = |toml: &str| toml::from_str::<model::Step>(toml).unwrap();
        let (wait, mark) = (
            step("t = 0.5\naction = \"wait\""),
            step("t = 0.5\naction = \"mark\"\nname = \"still\""),
        );
        let click = step("t = 1.0\naction = \"click\"\nx = 10\ny = 20");
        assert!(!ends_entry(&[Due::Step(0, &wait), Due::Step(1, &mark)]));
        assert!(ends_entry(&[Due::Step(0, &wait), Due::Step(2, &click)]));
        for external in [true, false] {
            for first_session in [None, Some(false), Some(true)] {
                let case = format!("external {external}, first_session {first_session:?}");
                let link = Link::new(
                    NetSessionPort::new(realm_tls(&[[7; 32]], false, "127.0.0.1").unwrap()).unwrap(),
                    false,
                );
                let mut link = link.borrow_mut();
                link.entry_scene = EntryScene::of(external, first_session);
                let held = external && first_session != Some(true);
                // Before the session's zero, as on a character's entry from the start.
                assert_eq!(link.admit(scene(4)).is_none(), held, "{case}");
                link.start();
                assert_eq!(link.admit(scene(5)).is_none(), held, "{case}");
                assert!(link.admit(notice()).is_some(), "{case}");
                let notes = link.entry_scene.take_notes();
                if held {
                    let note = |scene, at| {
                        format!(
                            "held back the entry StoryScene (scene {scene}) the external server sent {at}: the start \
                             is no first session, so the recorded character has seen it; the hold stands in for the \
                             login's own scenes an external server cannot be set to skip (Q-2212, Q-2224)"
                        )
                    };
                    assert_eq!(
                        notes,
                        [note(4, "before the session started"), note(5, "at 0.0 s")],
                        "{case}"
                    );
                } else {
                    assert!(notes.is_empty(), "{case}: {notes:?}");
                }
                if first_session == Some(true) {
                    assert!(closes_on_entry(EntryItem::StoryScene, true));
                }
                // The first step in the world that acts: its scene reaches the client.
                link.entry_scene.end();
                link.time(1.0);
                assert!(link.admit(scene(6)).is_some(), "{case}");
                assert!(link.entry_scene.take_notes().is_empty());
            }
        }
    }

    /// REF-020A: a setup capture's replay window is its own `viewport`, the `video.resolution` the replay's store
    /// runs at, whatever the capture's `[settings]` give; a run without a recording keeps 1024 × 768 (REF-030).
    #[test]
    fn ref_020a_replay_window_is_the_capture_viewport() -> Result<()> {
        let profile = cs_profile::Profile::defaults(
            &cs_profile::engine::profile_schema()?,
            &cs_profile::engine::engine_tables()?,
        );
        let settings: BTreeMap<String, Value> = toml::from_str("[video]\nresolution = [800, 600]\n")?;
        for viewport in [[1920, 1080], model::VIEWPORT] {
            let mut store = SettingsStore::in_memory(&profile, true);
            let notes = apply_settings(&mut store, &settings, viewport)?;
            let [width, height] = viewport;
            assert_eq!(
                store.applied("video.resolution"),
                Some(&Value::Array(vec![
                    i64::from(width).into(),
                    i64::from(height).into()
                ])),
                "{viewport:?}"
            );
            let fixed = format!("Session replay fixes video.resolution at {width} × {height}");
            assert!(notes.contains(&fixed), "{notes:?}");
        }
        assert_eq!(replay_viewport(None), model::VIEWPORT);
        let folder = tempfile::tempdir()?;
        std::fs::write(
            folder.path().join("start.toml"),
            "character = { race = 1, class = 1, level = 1, zone = 1, position = [5, 0, 5], heading = 0 }\n",
        )?;
        std::fs::write(
            folder.path().join("steps.toml"),
            "[[step]]\nt = 0.5\naction = 'mark'\nname = 'image'\n",
        )?;
        let capture: cs_engine::capture::model::Capture =
            toml::from_str("kind = 'screenshot'\nviewport = { width = 1920, height = 1080 }\n")?;
        let recording = Recording::read_sidecars(
            folder.path(),
            capture,
            "setup".into(),
            Some("image.png".into()),
            vec![],
        )?;
        assert_eq!(replay_viewport(Some(&recording)), [1920, 1080]);
        Ok(())
    }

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
            state: None,
        });
        assert_eq!(first_world_checkpoint(&checkpoints, 0.0), Some(0.5));
        assert_eq!(first_world_checkpoint(&checkpoints, 2.0), Some(4.0));
        assert_eq!(first_world_checkpoint(&checkpoints, 4.0), Some(4.0));
        assert_eq!(first_world_checkpoint(&checkpoints, 7.0), None);
    }

    /// TST-050 (Q-1005, Q-1745, Q-2136): a played sequence has no checkpoints; what opens after its t = 0 is closed on
    /// the frames before its first acting step (a `wait` or `mark` acts on nothing), at or after the arrival. A capture
    /// keeps its first in-world checkpoint.
    #[test]
    fn tst_050_a_played_sequence_closes_the_entry_pop_ups_before_its_first_acting_step() -> Result<()> {
        let temp = tempfile::tempdir()?;
        std::fs::write(
            temp.path().join("start.toml"),
            "[session.start.character]\nrace = 1\nclass = 1\nlevel = 2\nzone = 1\nposition = [12, 0, 12]\n\
             heading = 0\n",
        )?;
        std::fs::write(
            temp.path().join("steps.toml"),
            "[[step]]\nt = 0.2\naction = 'wait'\n[[step]]\nt = 0.4\naction = 'mark'\nname = 'still'\n\
             [[step]]\nt = 0.6\naction = 'key'\nname = '1'\n[[step]]\nt = 1.5\naction = 'key'\nname = '2'\n",
        )?;
        let (recording, _) = Recording::read_sequence(temp.path(), "played".into())?;
        assert!(recording.checkpoints.is_empty());
        assert_eq!(entry_deadline(&recording, true, 0.0), Some(0.6));
        assert_eq!(entry_deadline(&recording, true, 1.0), Some(1.5));
        assert_eq!(entry_deadline(&recording, true, 2.0), None);
        assert_eq!(entry_deadline(&recording, false, 0.0), None);
        Ok(())
    }

    /// REF-030 (Q-1847): the run goes on to a still's row `t` only, its `settle` adding no delay; a motion sequence
    /// runs `settle` seconds from its `t`, and one drawn frame more when the capture drew slower than the session.
    #[test]
    fn q1847_run_ends_at_a_stills_t_and_after_a_motion_sequence() {
        let mut checkpoint = model::Checkpoint {
            name: "rest".into(),
            t: 2.0,
            kind: model::Kind::Still,
            settle: 1.0,
            draw_rate: 10.0,
            cause: None,
            image: None,
            state: None,
        };
        assert_eq!(checkpoint_end(&checkpoint, 20.0), 2.0);
        checkpoint.kind = model::Kind::Motion;
        assert_eq!(checkpoint_end(&checkpoint, 20.0), 3.1);
        assert_eq!(checkpoint_end(&checkpoint, 10.0), 3.0);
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

    fn script(steps: &str) -> Vec<model::Step> {
        #[derive(serde::Deserialize)]
        struct Script {
            step: Vec<model::Step>,
        }
        toml::from_str::<Script>(steps).unwrap().step
    }

    /// REF-014 (Q-1920): a mark holding a loading state holds the run's loading screen from the latest input step
    /// before it, `zone_change` server event at or before its `t` or earlier checkpoint (other server events start no
    /// loading screen), and draws it at the mark's state.
    #[test]
    fn q1920_loading_mark_holds_from_the_latest_step_zone_change_or_checkpoint() -> Result<()> {
        use cs_engine::loading::LoadingPhase;

        let folder = tempfile::tempdir()?;
        std::fs::write(
            folder.path().join("start.toml"),
            "character = { race = 1, class = 1, level = 1, zone = 1, position = [5, 0, 5], heading = 0 }\n\
             [[server_events]]\nt = 1.0\nevent = 'zone_change'\nzone = 2\nposition = [15, 0, 15]\nheading = 180\n\
             [[server_events]]\nt = 1.1\nevent = 'notice_top'\ntext = 'Synthetic notice'\n",
        )?;
        std::fs::write(
            folder.path().join("steps.toml"),
            "[[step]]\nt = 0.2\naction = 'key'\nname = 'W'\n\
             [[step]]\nt = 0.5\naction = 'mark'\nname = 'before'\n\
             [[step]]\nt = 1.25\naction = 'mark'\nname = 'image'\n\
             state = { loading = { phase = 'objects', percent = 56 } }\n\
             [[step]]\nt = 2.0\naction = 'mark'\nname = 'late'\n\
             state = { loading = { phase = 'world_data', page = 1, count = 3 } }\n\
             [[step]]\nt = 2.5\naction = 'arrive'\nwhat = 'zone'\n",
        )?;
        let capture: cs_engine::capture::model::Capture = toml::from_str(
            "kind = 'sequence'\nviewport = { width = 1024, height = 768 }\n\
             [[frames]]\nfile = 'before.png'\n[[frames]]\nfile = 'image.png'\n[[frames]]\nfile = 'late.png'\n",
        )?;
        let recording = Recording::read_sidecars(folder.path(), capture, "setup".into(), None, vec![])?;
        let marks = loading_marks(&recording)?;
        let found: Vec<_> = marks
            .iter()
            .map(|mark| {
                (
                    recording.checkpoints[mark.checkpoint].name.as_str(),
                    mark.name,
                    mark.t,
                    mark.open,
                    mark.state,
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                (
                    "image",
                    "image",
                    1.25,
                    1.0,
                    LoadingOverride::Progress {
                        phase: LoadingPhase::Objects,
                        percent: 56
                    }
                ),
                (
                    "late",
                    "late",
                    2.0,
                    1.25,
                    LoadingOverride::WorldData { page: 1, count: 3 }
                ),
            ]
        );
        Ok(())
    }

    /// REF-014 (Q-2063): the replay gives the client's controls the entity it placed for `chase_stop`'s target, with
    /// its distance; a capture without one gives none, and a target the replay did not place is an error.
    #[test]
    fn q2063_chase_stop_takes_the_placed_targets_entity() {
        let placed = |id: &str| match id {
            "prey" => Some(41),
            "guard" => Some(7),
            _ => None,
        };
        let stop = |target: &str| ChaseStop {
            target: target.into(),
            distance: 2.11,
        };
        assert_eq!(chase_stop_entity(None, placed).unwrap(), None);
        assert_eq!(
            chase_stop_entity(Some(&stop("prey")), placed).unwrap(),
            Some((41, 2.11))
        );
        assert_eq!(
            chase_stop_entity(Some(&stop("guard")), placed).unwrap(),
            Some((7, 2.11))
        );
        let error = chase_stop_entity(Some(&stop("wolf")), placed)
            .unwrap_err()
            .to_string();
        assert!(error.contains("\"wolf\" was not placed"), "{error}");
    }

    /// REF-020A (Q-1764): with no step naming the placement, it is killed at setup.
    #[test]
    fn q1764_corpse_no_step_names_is_killed_at_setup() {
        let steps = script(
            "[[step]]\nt = 30.0\naction = 'click'\nx = 1\ny = 1\nentity = 'other'\n\
             [[step]]\nt = 31.0\naction = 'key'\nname = 'W'\n",
        );
        assert_eq!(corpse_kill_time("corpse", &steps, 20.0, 0.0), None);
        assert_eq!(corpse_kill_time("corpse", &[], 20.0, 0.0), None);
    }

    /// REF-020A (Q-1764): a naming step late enough kills the placement `corpse.remain` / 2 seconds before it; a drag
    /// that names it counts too.
    #[test]
    fn q1764_corpse_is_killed_half_the_corpse_time_before_its_step() {
        let click = script("[[step]]\nt = 30.0\naction = 'click'\nx = 1\ny = 1\nentity = 'corpse'\n");
        assert_eq!(corpse_kill_time("corpse", &click, 20.0, 0.0), Some(20.0));
        // Set up on arrival at 5 s.
        assert_eq!(corpse_kill_time("corpse", &click, 20.0, 5.0), Some(20.0));
        let drag = script(
            "[[step]]\nt = 12.0\naction = 'drag'\nx1 = 1\ny1 = 1\nx2 = 2\ny2 = 2\nto_entity = 'corpse'\n",
        );
        assert_eq!(corpse_kill_time("corpse", &drag, 4.0, 0.0), Some(10.0));
    }

    /// REF-020A (Q-1764): a naming step too early for half the corpse time kills the placement at setup.
    #[test]
    fn q1764_corpse_step_too_early_is_killed_at_setup() {
        let steps = script("[[step]]\nt = 8.0\naction = 'rclick'\nx = 1\ny = 1\nentity = 'corpse'\n");
        assert_eq!(corpse_kill_time("corpse", &steps, 20.0, 0.0), None);
        // Half the corpse time before the step falls before a setup on arrival at 5 s.
        assert_eq!(corpse_kill_time("corpse", &steps, 8.0, 5.0), None);
        assert_eq!(corpse_kill_time("corpse", &steps, 4.0, 5.0), Some(6.0));
    }

    /// REF-020A (Q-1764): of several naming steps, the first counts.
    #[test]
    fn q1764_corpse_first_naming_step_counts() {
        let steps = script(
            "[[step]]\nt = 10.0\naction = 'key'\nname = 'W'\n\
             [[step]]\nt = 25.0\naction = 'click'\nx = 1\ny = 1\nentity = 'corpse'\n\
             [[step]]\nt = 40.0\naction = 'dclick'\nx = 1\ny = 1\nentity = 'corpse'\n",
        );
        assert_eq!(corpse_kill_time("corpse", &steps, 20.0, 0.0), Some(15.0));
    }

    /// REF-020A (Q-1764): with a corpse time of 0 (a client that keeps corpses), the kill is at the first naming step.
    #[test]
    fn q1764_corpse_time_zero_kills_at_the_step() {
        let steps = script("[[step]]\nt = 30.0\naction = 'click'\nx = 1\ny = 1\nentity = 'corpse'\n");
        assert_eq!(corpse_kill_time("corpse", &steps, 0.0, 0.0), Some(30.0));
    }

    /// REF-020A (Q-1764): a pending corpse stays alive until its kill time on the replay's clock, and is due from
    /// then; after an `arrive` step the kill time follows the run's own arrival, as the steps and server events do.
    #[test]
    fn q1764_corpse_is_alive_until_its_kill_tick() {
        let steps = script("[[step]]\nt = 30.0\naction = 'click'\nx = 1\ny = 1\nentity = 'corpse'\n");
        let clock = arrive::Clock::new(&steps, 20.0, arrive::ARRIVE_WAIT);
        let mut corpses = vec![(20.0, "corpse".to_owned()), (25.0, "later".to_owned())];
        assert!(due_corpses(&mut corpses, &clock, 399).is_empty());
        assert_eq!(corpses.len(), 2);
        assert_eq!(
            due_corpses(&mut corpses, &clock, 400),
            [(20.0, "corpse".to_owned())]
        );
        assert_eq!(corpses, [(25.0, "later".to_owned())]);
        assert!(due_corpses(&mut corpses, &clock, 401).is_empty());

        // The recording arrives at 5 s; the run arrives at tick 12, so 20 s is 15 s (300 ticks) later.
        let steps = script(
            "[[step]]\nt = 5.0\naction = 'arrive'\nwhat = 'world'\n\
             [[step]]\nt = 30.0\naction = 'click'\nx = 1\ny = 1\nentity = 'corpse'\n",
        );
        let mut clock = arrive::Clock::new(&steps, 20.0, arrive::ARRIVE_WAIT);
        let mut corpses = vec![(20.0, "corpse".to_owned())];
        // Waiting for the arrival, nothing is due.
        assert!(due_corpses(&mut corpses, &clock, 1000).is_empty());
        clock.arrive(ArrivalKind::World, 12).unwrap();
        assert!(due_corpses(&mut corpses, &clock, 311).is_empty());
        assert_eq!(
            due_corpses(&mut corpses, &clock, 312),
            [(20.0, "corpse".to_owned())]
        );
    }

    /// Q-2645 (REF-020A): a walk step is due at the first tick at or after its time on the replay's clock, in time
    /// order, as a timed server event is; after an `arrive` step its time follows the run's own arrival.
    #[test]
    fn ref_020a_q2645_a_walk_step_is_due_at_its_time_on_the_replay_clock() {
        let step = |t: f64| WalkStep {
            t,
            to: [1.0, 0.0, 2.0],
            speed: 2.0,
            stop: false,
        };
        let steps = script("[[step]]\nt = 30.0\naction = 'key'\nname = 'W'\n");
        let clock = arrive::Clock::new(&steps, 20.0, arrive::ARRIVE_WAIT);
        let mut walks = vec![
            ("mob".to_owned(), step(0.0)),
            ("mob".to_owned(), step(1.5)),
            ("902d".to_owned(), step(1.5)),
            ("mob".to_owned(), step(2.0)),
        ];
        assert_eq!(
            due_walk_steps(&mut walks, &clock, 0),
            [("mob".to_owned(), step(0.0))]
        );
        assert!(due_walk_steps(&mut walks, &clock, 29).is_empty());
        assert_eq!(
            due_walk_steps(&mut walks, &clock, 30),
            [("mob".to_owned(), step(1.5)), ("902d".to_owned(), step(1.5))]
        );
        assert_eq!(walks, [("mob".to_owned(), step(2.0))]);

        // The recording arrives at 5 s; the run arrives at tick 12, so 20 s is 15 s (300 ticks) later.
        let steps = script(
            "[[step]]\nt = 5.0\naction = 'arrive'\nwhat = 'world'\n\
             [[step]]\nt = 30.0\naction = 'key'\nname = 'W'\n",
        );
        let mut clock = arrive::Clock::new(&steps, 20.0, arrive::ARRIVE_WAIT);
        let mut walks = vec![("mob".to_owned(), step(20.0))];
        assert!(due_walk_steps(&mut walks, &clock, 1000).is_empty());
        clock.arrive(ArrivalKind::World, 12).unwrap();
        assert!(due_walk_steps(&mut walks, &clock, 311).is_empty());
        assert_eq!(
            due_walk_steps(&mut walks, &clock, 312),
            [("mob".to_owned(), step(20.0))]
        );
    }

    /// Q-1898 (REF-030): with `notices_at = 26`, nothing is sent at entry; the notices are due once, at the first tick
    /// at or after entry + 26 s on the replay's clock (after an `arrive` step, counted from the run's own arrival), and
    /// never again.
    #[test]
    fn q1898_notices_at_sends_the_notices_once_at_entry_plus_its_seconds() {
        let steps = script("[[step]]\nt = 30.0\naction = 'mark'\nname = 'image'\n");
        let clock = arrive::Clock::new(&steps, 20.0, arrive::ARRIVE_WAIT);
        let mut due = notices_time(0.0, 26.0);
        assert_eq!(due, Some(26.0));
        for tick in [0, 1, 480, 519] {
            assert_eq!(due_notices(&mut due, &clock, tick), None, "tick {tick}");
        }
        assert_eq!(due_notices(&mut due, &clock, 520), Some(26.0));
        assert_eq!(due, None);
        for tick in [520, 521, 600] {
            assert_eq!(due_notices(&mut due, &clock, tick), None, "tick {tick}");
        }

        // An entry on a recorded `arrive` at 5 s that the run makes at tick 12: due 26 s (520 ticks) later.
        let steps = script(
            "[[step]]\nt = 5.0\naction = 'arrive'\nwhat = 'world'\n\
             [[step]]\nt = 40.0\naction = 'mark'\nname = 'image'\n",
        );
        let mut clock = arrive::Clock::new(&steps, 20.0, arrive::ARRIVE_WAIT);
        let mut due = notices_time(5.0, 26.0);
        assert_eq!(due_notices(&mut due, &clock, 10_000), None);
        clock.arrive(ArrivalKind::World, 12).unwrap();
        assert_eq!(due_notices(&mut due, &clock, 531), None);
        assert_eq!(due_notices(&mut due, &clock, 532), Some(31.0));
        assert_eq!(due_notices(&mut due, &clock, 533), None);
    }

    /// Q-1898 (REF-030): the default `notices_at` of 0 keeps the send at entry: nothing waits on the clock.
    #[test]
    fn q1898_notices_at_zero_sends_at_entry() {
        assert_eq!(notices_time(0.0, 0.0), None);
        assert_eq!(notices_time(5.0, 0.0), None);
        let steps = script("[[step]]\nt = 1.0\naction = 'mark'\nname = 'image'\n");
        let clock = arrive::Clock::new(&steps, 20.0, arrive::ARRIVE_WAIT);
        let mut due = notices_time(0.0, 0.0);
        assert_eq!(due_notices(&mut due, &clock, 0), None);
    }

    fn placements() -> Vec<setup::Placement> {
        [
            ("guard", PlacementKind::Npc),
            ("wolf", PlacementKind::Monster),
            ("ally", PlacementKind::Player),
        ]
        .into_iter()
        .map(|(id, kind)| setup::Placement {
            id: id.into(),
            kind,
            ..setup::Placement::default()
        })
        .collect()
    }

    /// REF-030 (Q-1766): an `rclick` naming an `npc` placement gets a selecting left `click` 0.3 s earlier on the same
    /// point, with the `rclick`'s `hold`; one naming a monster or a player, naming nothing, or naming a control gets
    /// none. A click that would fall before the previous step (here an `arrive`) plays at that step's time.
    #[test]
    fn q1766_selecting_click_is_scheduled_earlier_at_the_rclick_point_for_npcs_only() -> Result<()> {
        let steps = script(
            "[[step]]\nt = 1.0\naction = 'key'\nname = 'W'\n\
             [[step]]\nt = 5.0\naction = 'rclick'\nx = 100\ny = 200\nentity = 'guard'\nhold = 0.1\n\
             [[step]]\nt = 6.0\naction = 'rclick'\nx = 1\ny = 1\nentity = 'wolf'\n\
             [[step]]\nt = 7.0\naction = 'rclick'\nx = 1\ny = 1\nentity = 'ally'\n\
             [[step]]\nt = 8.0\naction = 'rclick'\nx = 1\ny = 1\n\
             [[step]]\nt = 9.0\naction = 'rclick'\nx = 1\ny = 1\ncontrol = 'bag.slot'\nentity = 'guard'\n\
             [[step]]\nt = 9.5\naction = 'click'\nx = 1\ny = 1\nentity = 'guard'\n\
             [[step]]\nt = 12.0\naction = 'arrive'\nwhat = 'zone'\n\
             [[step]]\nt = 12.1\naction = 'rclick'\nx = 5\ny = 6\nentity = 'guard'\n",
        );
        let clicks = selecting_clicks(&steps, &placements());
        assert_eq!(clicks.len(), 2, "{clicks:?}");
        assert_eq!((clicks[0].step, clicks[0].entity.as_str()), (1, "guard"));
        assert!((clicks[0].t - 4.7).abs() < 1e-9, "{}", clicks[0].t);
        assert!(matches!(
            &clicks[0].action,
            Action::Click {
                x: 100, y: 200, control: None, entity: Some(entity), hold: Some(hold), menu: None
            }
                if entity == "guard" && *hold == 0.1
        ));
        // After the arrive step at 12 s, the click plays at the arrival's time, with the default hold.
        assert_eq!((clicks[1].step, clicks[1].t), (8, 12.0));
        assert!(matches!(
            &clicks[1].action,
            Action::Click { x: 5, y: 6, control: None, entity: Some(entity), hold: None, menu: None }
                if entity == "guard"
        ));

        // The click presses the left button where the `rclick` presses the right one, from 0.3 s earlier.
        let windows = cs_ui::windows::WindowManager::new(
            cs_formats::layout::registry::read(b"")?,
            model::VIEWPORT,
            UiScale::default(),
        )?;
        let messages = cs_ui::message_box::MessageBoxes::default();
        let controls = || input::Controls {
            windows: &windows,
            messages: &messages,
            ids: None,
        };
        let resolve = |name: &str| -> Result<cs_platform::input::CursorPosition> {
            assert_eq!(name, "guard");
            Ok(cs_platform::input::CursorPosition { x: 140.0, y: 220.0 })
        };
        let rate = 20.0;
        let click_tick = model::input_tick(clicks[0].t, rate).ok_or("click tick")?;
        let rclick_tick = model::input_tick(steps[1].t, rate).ok_or("rclick tick")?;
        assert_eq!(rclick_tick - click_tick, 6);
        let mut gestures = input::Gestures::default();
        gestures.schedule(&clicks[0].action, controls(), resolve, click_tick, rate)?;
        gestures.schedule(&steps[1].action, controls(), resolve, rclick_tick, rate)?;
        let press = |events: Vec<cs_platform::input::InputEvent>| {
            events.into_iter().find_map(|event| match event {
                cs_platform::input::InputEvent::MouseButton {
                    button,
                    state: cs_platform::input::ButtonState::Pressed,
                    position,
                    ..
                } => Some((button, position)),
                _ => None,
            })
        };
        let left = press(gestures.take(click_tick, None)).ok_or("no selecting press")?;
        let right = press(gestures.take(rclick_tick, None)).ok_or("no rclick press")?;
        assert_eq!(left.0, cs_platform::input::MouseButton::Left);
        assert_eq!(right.0, cs_platform::input::MouseButton::Right);
        assert_eq!(left.1, right.1);
        Ok(())
    }

    /// REF-030 (Q-1903, Q-1766): an `rclick` with `menu = "server"` on an npc placement gets no selecting click; the
    /// same `rclick` without `menu` still gets one, 0.3 s earlier.
    #[test]
    fn q1903_server_menu_rclick_gets_no_selecting_click() {
        let steps = script(
            "[[step]]\nt = 2.0\naction = 'rclick'\nx = 1\ny = 1\nentity = 'guard'\nmenu = 'server'\n\
             [[step]]\nt = 4.0\naction = 'rclick'\nx = 1\ny = 1\nentity = 'guard'\n",
        );
        assert_eq!(steps[0].action.server_menu(), Some("guard"));
        let clicks = selecting_clicks(&steps, &placements());
        assert_eq!(clicks.len(), 1, "{clicks:?}");
        assert_eq!((clicks[0].step, clicks[0].entity.as_str()), (1, "guard"));
        assert!((clicks[0].t - 3.7).abs() < 1e-9, "{}", clicks[0].t);
    }

    /// REF-030 (Q-1931): a `click` with `menu = "server"` on an npc placement gets no selecting click and presses no
    /// button, so it selects nothing: it only moves the pointer to its point, and its tick needs no frame drawn for a
    /// press. The same `click` without `menu` presses the left button there.
    #[test]
    fn q1931_server_menu_click_presses_nothing() -> Result<()> {
        let steps = script(
            "[[step]]\nt = 2.0\naction = 'click'\nx = 1\ny = 1\nentity = 'guard'\nmenu = 'server'\n\
             [[step]]\nt = 4.0\naction = 'click'\nx = 1\ny = 1\nentity = 'guard'\n",
        );
        assert_eq!(steps[0].action.server_menu(), Some("guard"));
        assert_eq!(steps[1].action.server_menu(), None);
        assert!(selecting_clicks(&steps, &placements()).is_empty());
        assert!(!press_needs_frame(&steps[0].action));
        assert!(press_needs_frame(&steps[1].action));

        let windows = cs_ui::windows::WindowManager::new(
            cs_formats::layout::registry::read(b"")?,
            model::VIEWPORT,
            UiScale::default(),
        )?;
        let messages = cs_ui::message_box::MessageBoxes::default();
        let controls = || input::Controls {
            windows: &windows,
            messages: &messages,
            ids: None,
        };
        let point = cs_platform::input::CursorPosition { x: 140.0, y: 220.0 };
        let resolve = |name: &str| -> Result<cs_platform::input::CursorPosition> {
            assert_eq!(name, "guard");
            Ok(point)
        };
        let mut gestures = input::Gestures::default();
        gestures.schedule(&steps[0].action, controls(), resolve, 40, 20.0)?;
        gestures.schedule(&steps[1].action, controls(), resolve, 80, 20.0)?;
        assert!(!gestures.presses_at(40));
        let server: Vec<_> = (40..80).flat_map(|tick| gestures.take(tick, None)).collect();
        assert!(
            matches!(
                server.as_slice(),
                [cs_platform::input::InputEvent::CursorMoved(position)] if *position == point
            ),
            "{server:?}"
        );
        assert!(gestures.presses_at(80));
        let plain = gestures.take(80, None);
        assert!(plain.iter().any(|event| matches!(
            event,
            cs_platform::input::InputEvent::MouseButton {
                button: cs_platform::input::MouseButton::Left,
                state: cs_platform::input::ButtonState::Pressed,
                ..
            }
        )));
        Ok(())
    }

    /// REF-020A (Q-2210): a pointer step's `entity` naming an `object` placement acts on the zone object the replay
    /// named for it, not on a placed entity, and an `rclick` on it gets no selecting click; a step naming an npc
    /// keeps its entity.
    #[test]
    fn ref_020a_q2210_step_entity_names_the_object_with_no_selecting_click() {
        let gate = ZoneObject {
            event_id: 31,
            position: [12.0, 0.0, 5.0],
        };
        let objects = BTreeMap::from([("gate".to_owned(), gate)]);
        assert_eq!(pointed(&objects, "gate", || Some(5)), Some(Pointed::Object(gate)));
        assert_eq!(pointed(&objects, "guard", || Some(7)), Some(Pointed::Entity(7)));
        assert_eq!(pointed(&objects, "absent", || None), None);
        let mut placements = placements();
        placements.push(setup::Placement {
            id: "gate".into(),
            kind: PlacementKind::Object,
            service: Some("warp".into()),
            ..setup::Placement::default()
        });
        let steps = script(
            "[[step]]\nt = 1.0\naction = 'rclick'\nx = 1\ny = 1\nentity = 'gate'\n\
             [[step]]\nt = 2.0\naction = 'rclick'\nx = 1\ny = 1\nentity = 'guard'\n",
        );
        let clicks = selecting_clicks(&steps, &placements);
        assert_eq!(clicks.len(), 1, "{clicks:?}");
        assert_eq!((clicks[0].step, clicks[0].entity.as_str()), (1, "guard"));
    }

    /// REF-030 (Q-1766): the selecting click is skipped while the NPC is already the character's target, and plays
    /// for any other target or none.
    #[test]
    fn q1766_selecting_click_is_skipped_when_the_npc_is_the_target() {
        assert!(!selecting_plays(Some(Selection::Entity(7)), Some(7)));
        assert!(selecting_plays(Some(Selection::Entity(8)), Some(7)));
        assert!(selecting_plays(Some(Selection::Object(7)), Some(7)));
        assert!(selecting_plays(None, Some(7)));
    }

    /// TST-051A item 1 (Q-2539): on a played sequence's clock the frame at a step's time takes it (t ≤ T): a key at
    /// exactly 1 s at 30 frames a second is due at tick 30, one at 1.01 s at tick 31 (the next frame, not the nearest),
    /// and an `rclick`'s selecting click likewise. A capture's clock keeps Q-1003: both keys at tick 31.
    #[test]
    fn tst_051a_q_2539_a_played_sequence_takes_a_step_on_the_frame_at_its_time() -> Result<()> {
        let steps = script(
            "[[step]]\nt = 1.0\naction = 'key'\nname = 'W'\n\
             [[step]]\nt = 1.01\naction = 'key'\nname = 'R'\n\
             [[step]]\nt = 2.0\naction = 'rclick'\nx = 1\ny = 1\nentity = 'guard'\n",
        );
        let rate = 30.0;
        let selecting = selecting_clicks(&steps, &placements());
        // What played, by label and tick.
        let play = |clock: &arrive::Clock| -> Result<Vec<(String, u64)>> {
            let mut queue = steps.iter().enumerate().peekable();
            let mut clicks = selecting.iter().peekable();
            let mut order = Vec::new();
            for tick in 0..=90 {
                let due = due_inputs(&mut queue, &mut clicks, clock, tick, |_, _| Ok(()))?;
                order.extend(due.iter().map(|due| {
                    let label = due.label();
                    let head = label.split(" (").next().unwrap_or_default();
                    let select = if label.contains("Q-1766") { " select" } else { "" };
                    (format!("{head}{select}"), tick)
                }));
            }
            assert!(queue.peek().is_none() && clicks.peek().is_none());
            Ok(order)
        };
        let owned = |order: &[(&str, u64)]| -> Vec<(String, u64)> {
            order
                .iter()
                .map(|&(label, tick)| (label.to_owned(), tick))
                .collect()
        };
        let played = arrive::Clock::new(&steps, rate, arrive::ARRIVE_WAIT).played(true);
        assert_eq!(
            play(&played)?,
            owned(&[
                ("step 1", 30),
                ("step 2", 31),
                ("step 3 select", 51),
                ("step 3", 60)
            ])
        );
        let capture = arrive::Clock::new(&steps, rate, arrive::ARRIVE_WAIT);
        assert_eq!(
            play(&capture)?,
            owned(&[
                ("step 1", 31),
                ("step 2", 31),
                ("step 3 select", 52),
                ("step 3", 61)
            ])
        );
        assert_eq!(
            play(&arrive::Clock::new(&steps, rate, arrive::ARRIVE_WAIT).played(false))?,
            play(&capture)?
        );
        Ok(())
    }

    /// REF-030 (Q-1766): the selecting clicks leave the steps' indices, their ticks and report records, what they name
    /// and Q-1764's corpse time as they are without them; each click plays just before its `rclick`, under its number.
    #[test]
    fn q1766_selecting_click_keeps_step_indices_and_labels() -> Result<()> {
        let steps = script(
            "[[step]]\nt = 1.0\naction = 'key'\nname = 'W'\n\
             [[step]]\nt = 2.0\naction = 'rclick'\nx = 1\ny = 1\nentity = 'guard'\n\
             [[step]]\nt = 2.5\naction = 'mark'\nname = 'after'\n\
             [[step]]\nt = 3.0\naction = 'rclick'\nx = 1\ny = 1\nentity = 'wolf'\n\
             [[step]]\nt = 3.1\naction = 'rclick'\nx = 1\ny = 1\nentity = 'guard'\n",
        );
        let rate = 20.0;
        let clock = arrive::Clock::new(&steps, rate, arrive::ARRIVE_WAIT);
        // The steps taken, by index and tick, and what played, by label and tick.
        type Played = (Vec<(usize, u64)>, Vec<(String, u64)>);
        let play = |selecting: &[Selecting]| -> Result<Played> {
            let mut queue = steps.iter().enumerate().peekable();
            let mut clicks = selecting.iter().peekable();
            let mut taken = Vec::new();
            let mut order = Vec::new();
            for tick in 0..=80 {
                let due = due_inputs(&mut queue, &mut clicks, &clock, tick, |index, _| {
                    taken.push((index, tick));
                    Ok(())
                })?;
                order.extend(due.iter().map(|due| (due.label(), tick)));
            }
            assert!(queue.peek().is_none() && clicks.peek().is_none());
            Ok((taken, order))
        };
        let selecting = selecting_clicks(&steps, &placements());
        let (taken, order) = play(&selecting)?;
        let (plain, _) = play(&[])?;
        let tick = |t: f64| model::input_tick(t, rate).unwrap_or(u64::MAX);
        assert_eq!(
            taken,
            [
                (0, tick(1.0)),
                (1, tick(2.0)),
                (2, tick(2.5)),
                (3, tick(3.0)),
                (4, tick(3.1))
            ]
        );
        assert_eq!(taken, plain);
        let order = order
            .iter()
            .map(|(label, tick)| {
                (
                    label.split(" (").next().unwrap_or_default(),
                    label.contains("Q-1766"),
                    *tick,
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            order,
            [
                ("step 1", false, tick(1.0)),
                ("step 2", true, tick(1.7)),
                ("step 2", false, tick(2.0)),
                ("step 3", false, tick(2.5)),
                ("step 4", false, tick(3.0)),
                // 0.3 s before 3.1 s falls before step 4: the click plays at 3.0 s, after step 4.
                ("step 5", true, tick(3.0)),
                ("step 5", false, tick(3.1)),
            ]
        );
        // What the steps name, and the corpse time from the first step naming a placement, are the written steps'.
        let named = steps
            .iter()
            .flat_map(|step| step.action.entities())
            .collect::<Vec<_>>();
        assert_eq!(named, ["guard", "wolf", "guard"]);
        assert_eq!(corpse_kill_time("guard", &steps, 1.0, 0.0), Some(1.5));
        Ok(())
    }

    /// Q-1768 (REF-020A `[session.start]`): the replay's start hour is the stated `time_of_day`, or 12:00 with a
    /// setup note; a run without a recording sets no hour.
    #[test]
    fn q1768_replay_start_hour_is_noon_unless_stated() -> Result<()> {
        const CHARACTER: &str =
            "[character]\nrace = 1\nclass = 1\nlevel = 1\nzone = 21\nposition = [0, 0, 0]\nheading = 0\n";
        let mut notes = vec!["earlier note".to_owned()];
        let unstated: Start = model::parse_toml(CHARACTER.as_bytes())?;
        assert_eq!(start_hour(Some(&unstated), &mut notes), Some(12.0));
        assert_eq!(
            notes,
            [
                "earlier note",
                "time_of_day not given: the replay sets 12:00 (Q-1768)"
            ]
        );

        let mut notes = Vec::new();
        let stated: Start = model::parse_toml(format!("time_of_day = \"06:30\"\n{CHARACTER}").as_bytes())?;
        assert_eq!(start_hour(Some(&stated), &mut notes), Some(6.5));
        assert!(notes.is_empty(), "{notes:?}");

        assert_eq!(start_hour(None, &mut notes), None);
        assert!(notes.is_empty(), "{notes:?}");
        Ok(())
    }

    /// Q-1880 (REF-030 `[session.start]`): the replay's t = 0 cloud offsets are the stated `cloud_offset`, or
    /// [0, 0, 0, 0] with a setup note; a run without a recording sets none.
    #[test]
    fn q1880_replay_start_clouds_are_zero_unless_stated() -> Result<()> {
        const CHARACTER: &str =
            "[character]\nrace = 1\nclass = 1\nlevel = 1\nzone = 21\nposition = [0, 0, 0]\nheading = 0\n";
        let mut notes = vec!["earlier note".to_owned()];
        let unstated: Start = model::parse_toml(CHARACTER.as_bytes())?;
        assert_eq!(start_clouds(Some(&unstated), &mut notes), Some([[0.0; 2]; 2]));
        assert_eq!(
            notes,
            [
                "earlier note",
                "cloud_offset not given: the replay sets [0, 0, 0, 0] at t = 0 (Q-1880)"
            ]
        );

        let mut notes = Vec::new();
        let stated: Start =
            model::parse_toml(format!("cloud_offset = [0.5, 2, 7.25, 0]\n{CHARACTER}").as_bytes())?;
        assert_eq!(
            start_clouds(Some(&stated), &mut notes),
            Some([[0.5, 2.0], [7.25, 0.0]])
        );
        assert!(notes.is_empty(), "{notes:?}");

        assert_eq!(start_clouds(None, &mut notes), None);
        assert!(notes.is_empty(), "{notes:?}");
        Ok(())
    }

    /// Q-1802 (REF-020A): a start without `weather` gets one clear change at t = 0 (type 0), which sets the entered
    /// zone's base preset at intensity 0; a start's own weather is kept, and the smoke run sets none. A locked zone,
    /// or one without a base preset, keeps its weather with a note.
    #[test]
    fn q1802_start_without_weather_sets_the_base_preset_at_intensity_zero() -> Result<()> {
        const CHARACTER: &str =
            "[character]\nrace = 1\nclass = 1\nlevel = 1\nzone = 21\nposition = [0, 0, 0]\nheading = 0\n";
        let changes = |start: &Start| {
            start_weather(Some(start))
                .iter()
                .map(|change| (change.t, change.preset, change.amount))
                .collect::<Vec<_>>()
        };
        let unstated: Start = model::parse_toml(CHARACTER.as_bytes())?;
        assert_eq!(changes(&unstated), [(0.0, 0, 0)]);
        let stated: Start = model::parse_toml(
            format!("weather = [{{ t = 0, type = 4, amount = 30 }}]\n{CHARACTER}").as_bytes(),
        )?;
        assert_eq!(changes(&stated), [(0.0, 4, 30)]);
        assert!(start_weather(None).is_empty());

        let preset = |id, role| cs_formats::environment::Preset {
            id,
            role,
            intensity: [10.0, 100.0],
            scale: 1.0,
            visibility: [1.0, 1.0],
            rain: None,
            snow: None,
            petals: None,
            lightning: None,
        };
        use cs_formats::environment::Role;
        let presets = [
            preset(2, Role::Wet),
            preset(5, Role::Base),
            preset(7, Role::Clear),
        ];
        assert_eq!(
            clear_weather(&presets, false),
            Ok(WeatherState {
                preset: 5,
                intensity: 0.0
            })
        );
        assert_eq!(
            clear_weather(&presets, true),
            Err("clear weather (Q-1802): the zone's weather is locked; it keeps the lock".into())
        );
        assert_eq!(
            clear_weather(&presets[..1], false),
            Err("clear weather (Q-1802): the zone's environment has no base weather preset".into())
        );
        Ok(())
    }

    /// Q-1803 (REF-020A): a `hotkeys` entry gives a skill or an item for the bar, by its converted id's number; an
    /// id without a number gives none.
    #[test]
    fn q1803_hotkey_entries_give_a_skill_or_an_item() -> Result<()> {
        let start: Start = model::parse_toml(
            b"hotkeys = [{ page = 1, slot = 2, item = 1001 }, { page = 2, slot = 3, skill = 300 }, \
              { page = 1, slot = 4, item = 'unmapped' }]\n\
              [character]\nrace = 1\nclass = 1\nlevel = 1\nzone = 21\nposition = [0, 0, 0]\nheading = 0\n",
        )?;
        assert_eq!(
            start.hotkeys.iter().map(replay_key).collect::<Vec<_>>(),
            [
                Some((1, 2, ReplayKey::Item(1001))),
                Some((2, 3, ReplayKey::Skill(300))),
                None
            ]
        );
        Ok(())
    }

    /// REF-033: a press picks against the world as drawn, so a step or a selecting click (Q-1766) that presses a
    /// pointer button needs a frame drawn first; a move, key, wheel, type, wait or mark step does not.
    #[test]
    fn ref_033_only_a_pointer_press_needs_a_drawn_frame() -> Result<()> {
        let steps = script(
            "[[step]]\nt = 1.0\naction = 'click'\nx = 1\ny = 1\n\
             [[step]]\nt = 1.0\naction = 'dclick'\nx = 1\ny = 1\n\
             [[step]]\nt = 1.0\naction = 'rclick'\nx = 1\ny = 1\n\
             [[step]]\nt = 1.0\naction = 'drag'\nx1 = 1\ny1 = 1\nx2 = 5\ny2 = 5\n\
             [[step]]\nt = 1.0\naction = 'move'\nx = 1\ny = 1\n\
             [[step]]\nt = 1.0\naction = 'key'\nname = 'W'\n\
             [[step]]\nt = 1.0\naction = 'wheel'\nx = 1\ny = 1\nclicks = 1\n\
             [[step]]\nt = 1.0\naction = 'type'\ntext = 'a'\n\
             [[step]]\nt = 1.0\naction = 'wait'\n\
             [[step]]\nt = 1.0\naction = 'mark'\nname = 'here'\n",
        );
        let needs = steps
            .iter()
            .map(|step| press_needs_frame(&step.action))
            .collect::<Vec<_>>();
        assert_eq!(
            needs,
            [true, true, true, true, false, false, false, false, false, false]
        );
        let gestures = input::Gestures::default();
        let step = |index: usize| Due::Step(index, &steps[index]);
        let others = [step(4), step(5), step(6), step(7), step(8), step(9)];
        assert!(!tick_presses(&others, &gestures, 20));
        assert!(tick_presses(&[step(4), step(0)], &gestures, 20));
        // The selecting click before an `rclick` on an NPC presses the left button of its own.
        let rclick = script("[[step]]\nt = 5.0\naction = 'rclick'\nx = 1\ny = 1\nentity = 'guard'\n");
        let selecting = selecting_clicks(&rclick, &placements());
        let click = selecting.first().ok_or("no selecting click")?;
        assert!(tick_presses(&[Due::Select(click)], &gestures, 20));
        Ok(())
    }

    /// REF-033: a replayed tick draws the world once, before the input it plays, when that input presses a pointer
    /// button: a `click`, both presses of a `dclick` (the second from an earlier step), an `rclick` and the selecting
    /// click before it (Q-1766), and a `drag`'s start; two presses on one tick draw once. Ticks that only move, key,
    /// wheel, type, wait or release draw nothing.
    #[test]
    fn ref_033_a_tick_draws_once_before_a_due_pointer_press_and_never_without_one() -> Result<()> {
        use cs_platform::input::{ButtonState, CursorPosition, InputEvent};

        let steps = script(
            "[[step]]\nt = 0.5\naction = 'move'\nx = 3\ny = 3\n\
             [[step]]\nt = 1.0\naction = 'key'\nname = 'W'\n\
             [[step]]\nt = 1.5\naction = 'wheel'\nx = 3\ny = 3\nclicks = 1\n\
             [[step]]\nt = 2.0\naction = 'type'\ntext = 'a'\n\
             [[step]]\nt = 2.5\naction = 'wait'\n\
             [[step]]\nt = 3.0\naction = 'click'\nx = 10\ny = 10\n\
             [[step]]\nt = 4.0\naction = 'dclick'\nx = 10\ny = 10\n\
             [[step]]\nt = 5.0\naction = 'rclick'\nx = 1\ny = 1\nentity = 'guard'\n\
             [[step]]\nt = 6.0\naction = 'drag'\nx1 = 1\ny1 = 1\nx2 = 9\ny2 = 9\nduration = 0.2\n\
             [[step]]\nt = 7.0\naction = 'click'\nx = 10\ny = 10\n\
             [[step]]\nt = 7.0\naction = 'rclick'\nx = 20\ny = 20\n",
        );
        let rate = 20.0;
        let clock = arrive::Clock::new(&steps, rate, arrive::ARRIVE_WAIT);
        let selecting = selecting_clicks(&steps, &placements());
        let mut queue = steps.iter().enumerate().peekable();
        let mut clicks = selecting.iter().peekable();
        let windows = cs_ui::windows::WindowManager::new(
            cs_formats::layout::registry::read(b"")?,
            model::VIEWPORT,
            UiScale::default(),
        )?;
        let messages = cs_ui::message_box::MessageBoxes::default();
        let controls = || input::Controls {
            windows: &windows,
            messages: &messages,
            ids: None,
        };
        let resolve = |_: &str| -> Result<CursorPosition> { Ok(CursorPosition { x: 1.0, y: 1.0 }) };
        let mut gestures = input::Gestures::default();
        // What each tick did, in order: `draw`, or each input event it queued, a `press` or other `input`.
        let mut log: Vec<(u64, &str)> = Vec::new();
        for tick in 0..=200 {
            let due = due_inputs(&mut queue, &mut clicks, &clock, tick, |_, _| Ok(()))?;
            on_displayed_frame(
                &mut log,
                tick_presses(&due, &gestures, tick),
                |log| {
                    log.push((tick, "draw"));
                    Ok(())
                },
                |log| {
                    for due in &due {
                        gestures.schedule(due.action(), controls(), resolve, tick, rate)?;
                    }
                    for event in gestures.take(tick, None) {
                        let press = matches!(
                            event,
                            InputEvent::MouseButton {
                                state: ButtonState::Pressed,
                                ..
                            }
                        );
                        log.push((tick, if press { "press" } else { "input" }));
                    }
                    Ok(())
                },
            )?;
        }
        assert!(queue.peek().is_none() && clicks.peek().is_none() && gestures.is_empty());
        let tick = |t: f64| model::input_tick(t, rate).unwrap_or(u64::MAX);
        let logged = |what: &str| {
            log.iter()
                .filter(|(_, logged)| *logged == what)
                .map(|(tick, _)| *tick)
                .collect::<Vec<_>>()
        };
        // The `dclick` presses again two ticks on (a one-tick hold, then one tick released).
        let dclick = tick(4.0);
        let draws = [
            tick(3.0),
            dclick,
            dclick + 2,
            tick(4.7),
            tick(5.0),
            tick(6.0),
            tick(7.0),
        ];
        assert_eq!(logged("draw"), draws, "{log:?}");
        let mut presses = logged("press");
        assert_eq!(presses.len(), draws.len() + 1, "{log:?}");
        presses.dedup();
        assert_eq!(presses, draws, "{log:?}");
        for draw in draws {
            assert_eq!(
                log.iter().find(|(tick, _)| *tick == draw),
                Some(&(draw, "draw")),
                "the draw at tick {draw} comes before its input: {log:?}"
            );
        }
        for t in [0.5, 1.0, 1.5, 2.0] {
            assert!(log.contains(&(tick(t), "input")), "{t}: {log:?}");
        }
        for t in [0.5, 1.0, 1.5, 2.0, 2.5] {
            assert!(!log.contains(&(tick(t), "draw")), "{t}: {log:?}");
        }
        Ok(())
    }

    /// Q-1794 (REF-020A): a start's `window_order` puts the listed windows in front of the others in its order, front
    /// first, and leaves focus alone; an `always_on_top` window stays in front, and a window not shown is noted.
    #[test]
    fn q1794_window_order_puts_the_listed_windows_in_front_in_order() -> Result<()> {
        let registry = cs_formats::layout::registry::read(
            b"[chat]\nlayout = 'ui/chat.cslayout'\n[hotkeys]\nlayout = 'ui/hotkeys.cslayout'\n\
              [task_bar]\nlayout = 'ui/task_bar.cslayout'\n[tip]\nlayout = 'ui/tip.cslayout'\n\
              styles = ['always_on_top', 'never_focus']\n[map]\nlayout = 'ui/map.cslayout'\n",
        )?;
        let mut windows = WindowManager::new(registry, model::VIEWPORT, UiScale::default())?;
        for name in ["chat", "hotkeys", "task_bar", "tip", "map"] {
            let layout = "format = 1\ndesign_size = [1024, 768]\n[root]\nid = 'root'\nkind = 'window'\n\
                          rect = [0, 0, 100, 40]\n";
            windows.insert_layout(
                format!("ui/{name}.cslayout"),
                cs_formats::layout::read(layout.as_bytes())?,
            );
            windows.create(name, 1).ok_or(name)?;
        }
        let id = |windows: &WindowManager, name: &str| windows.named_window(name).unwrap();
        // The start-up order: each silent show in front of the last.
        for name in ["task_bar", "chat", "hotkeys"] {
            assert!(windows.show_silently(id(&windows, name)));
        }
        let task_bar = id(&windows, "task_bar");
        windows.focus(task_bar);
        let order = |windows: &WindowManager| -> Vec<String> {
            windows
                .visible()
                .map(|(_, window)| window.name().to_owned())
                .collect()
        };
        assert_eq!(order(&windows), ["task_bar", "hotkeys", "chat"]);
        let names = |list: &[&str]| list.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
        assert!(apply_window_order(&mut windows, &names(&["chat", "hotkeys"])).is_empty());
        assert_eq!(order(&windows), ["chat", "hotkeys", "task_bar"]);
        assert_eq!(windows.focused(), Some(task_bar));

        // `map` is not shown: noted, the others still placed.
        let notes = apply_window_order(&mut windows, &names(&["hotkeys", "map", "task_bar"]));
        assert_eq!(order(&windows), ["hotkeys", "task_bar", "chat"]);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("\"map\" is not shown"), "{notes:?}");

        // An always_on_top window stays in front of the listed ones; the note gives the order they stand in.
        assert!(windows.show_silently(id(&windows, "tip")));
        let notes = apply_window_order(&mut windows, &names(&["chat", "tip"]));
        assert_eq!(order(&windows), ["tip", "chat", "hotkeys", "task_bar"]);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(
            notes[0].contains("always_on_top") && notes[0].contains("[\"tip\", \"chat\"]"),
            "{notes:?}"
        );
        assert_eq!(windows.focused(), Some(task_bar));
        Ok(())
    }
}
