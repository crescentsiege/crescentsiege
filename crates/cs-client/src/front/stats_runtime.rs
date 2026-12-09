//! The front runtime's statistics: the F10 snapshot (ENG-120), the overlay's actions and stored level (SET-070),
//! its drawing (SET-071) and the statistics file (ENG-122).

use cs_engine::{
    clock::FrameTime,
    stats::{LoopMeasure, WorldStepTimes},
};
use cs_ui::{draw::UiDrawList, text::TextError};

use super::{FrontRuntime, messages::SessionRole};
use crate::stats::{
    Connection, EffectFigures, EntityFigures, Gauges, NetworkFigures, RenderFigures, Sources, StatsSnapshot,
    file::StatsFile,
    overlay::{CORNER_SETTING, Corner, LEVEL_SETTING, Level},
};

impl FrontRuntime {
    /// The last snapshot published at F10 (ENG-120).
    pub fn stats_snapshot(&self) -> &StatsSnapshot {
        self.stats.snapshot()
    }

    /// What the frame loop measured about its last frame (ENG-111); hosts that own the loop pass it after each run.
    pub fn record_frame_loop(&mut self, measure: &LoopMeasure) {
        self.stats.record_loop(measure);
    }

    /// The world tick's time per sub-step at this frame's F6 (ENG-011, ENG-111); they join the snapshot at F10.
    pub fn record_world_steps(&mut self, times: &WorldStepTimes) {
        self.stats.record_world(times);
    }

    /// A window host uploads to its GPU: from the next F10 the snapshot carries the frame's upload bytes, 0 for a
    /// frame that uploads nothing (ENG-121). A headless client never calls it and shows no figure (Q-1653).
    pub fn count_uploads(&mut self) {
        self.stats.count_uploads();
    }

    /// The scene's counts for the frame drawn at F9.
    pub fn record_render_stats(&mut self, render: RenderFigures) {
        self.stats.record_render(render);
    }

    /// REN-051: the window's device times its passes; takes the frames read back since the last call. A host
    /// whose device has no timestamp queries never calls it, and the snapshot has no per-pass GPU times.
    pub fn record_gpu_passes(&mut self, timer: &cs_render::timing::PassTimer) {
        self.stats.gpu_passes_timed();
        timer.drain(|times| self.stats.record_gpu_passes(times));
    }

    /// Whether a window host should sample the [`Gauges`] this frame: the overlay shows or the statistics file is
    /// written, and they are older than a reformat interval. Sampling walks the texture cache and asks the device,
    /// so it is skipped while nothing shows or writes them.
    pub fn stats_gauges_due(&self) -> bool {
        (self.stats_level() != Level::Off || self.stats_file.as_ref().is_some_and(StatsFile::is_writing))
            && self.stats.gauges_due()
    }

    /// `--stats-file` (ENG-122): from the next F10, one line per second of the frame clock. Hosts install it only in
    /// developer mode; `main` refuses the flag otherwise (ENG-081).
    pub fn install_stats_file(&mut self, file: StatsFile) {
        self.stats_file = Some(file);
    }

    /// Takes the statistics file back, so a host can wait for its last lines ([`StatsFile::finish`]) or leave them to
    /// the pool's quit ([`StatsFile::report_unwritten`]).
    pub fn take_stats_file(&mut self) -> Option<StatsFile> {
        self.stats_file.take()
    }

    /// ENG-121's tasks group: from the next F10 the snapshot reads `tasks`' pool, without waiting for its lock (a
    /// frame on which a worker holds it keeps the figures read before).
    pub fn install_task_stats(&mut self, tasks: cs_engine::tasks::TaskSender) {
        self.stats_tasks = Some(tasks);
    }

    /// The counts the log group reads (ENG-121), in place of the process-wide logger's.
    pub fn install_log_counters(&mut self, counters: cs_platform::log::LogCounters) {
        self.log_counters = Some(counters);
    }

    /// The world scene's effects (ENG-121, FXR-122): `(live instances, refused requests)`. A window host's world
    /// passes them when [`Self::stats_gauges_due`]; they show until the world is left.
    pub fn record_effect_stats(&mut self, (live, refused): (usize, u64)) {
        self.stats.record_effects(Some(EffectFigures { live, refused }));
    }

    pub fn record_stats_gauges(&mut self, gauges: Gauges) {
        self.stats.record_gauges(gauges);
    }

    /// The level `interface.stats_overlay` shows (SET-070).
    pub fn stats_level(&self) -> Level {
        Level::effective(
            self.settings.value(LEVEL_SETTING).and_then(toml::Value::as_str),
            self.options.startup.developer,
        )
    }

    /// The overlay's text as last formatted (SET-071).
    pub fn stats_overlay_lines(&self) -> &[String] {
        self.stats_overlay.lines()
    }

    /// The `full` page shown (SET-070).
    pub fn stats_page(&self) -> usize {
        self.stats_overlay.page()
    }

    /// A message taken from the session port.
    pub(crate) fn count_received(&mut self) {
        self.stats.received();
    }

    /// A message handed to the session port.
    pub(crate) fn count_sent(&mut self) {
        self.stats.sent();
    }

    /// F5: the `stats_overlay` action steps the level and stores it; `stats_page` (developer mode) shows the next
    /// page of `full` (SET-070).
    pub(super) fn stats_actions(&mut self) {
        let actions = &self.input.frame.actions;
        let step = actions.iter().any(|action| action == "stats_overlay");
        let page = actions.iter().any(|action| action == "stats_page");
        let developer = self.options.startup.developer;
        if page && developer && self.stats_level() == Level::Full {
            self.stats_overlay.next_page();
        }
        if step {
            let next = self.stats_level().next(developer);
            if let Err(error) = self
                .settings
                .store
                .commit(LEVEL_SETTING, toml::Value::String(next.name().into()))
            {
                tracing::warn!(%error, "statistics overlay level was not stored");
            }
        }
    }

    /// F10: publishes the snapshot (ENG-120) and formats the overlay's text again when it is due (SET-071).
    pub(super) fn publish_stats(&mut self, time: FrameTime) {
        let connection = if self.world_connected {
            Connection::World
        } else if self.login_connected {
            Connection::Login
        } else {
            Connection::Offline
        };
        let transport = match connection {
            Connection::World => self.port.stats(SessionRole::World),
            Connection::Login => self.port.stats(SessionRole::Login),
            Connection::Offline => None,
        };
        let entities = self.world_entities.as_ref().map(|entities| {
            let store = &entities.store;
            let counts = store.counts();
            EntityFigures {
                store: store.remote().count() + usize::from(store.own_entity().is_some()),
                unknown: counts.unknown,
                refused: counts.full,
            }
        });
        if entities.is_none() {
            self.stats.record_effects(None);
        }
        if let Some(tasks) = self
            .stats_tasks
            .as_ref()
            .and_then(cs_engine::tasks::TaskSender::try_stats)
        {
            self.stats.record_tasks(tasks);
        }
        if let Some(assets) = &self.assets {
            self.stats.record_assets(assets.stats());
        }
        // ENG-121's upload bytes this frame: one total of what F3's loop, the UI texture cache and the world's texture
        // and mesh caches uploaded since F1, within the frame's one upload budget or, for a blocking load, outside it
        // (ENG-048, REN-003, Q-1650, Q-1653). Only a host that uploads to a GPU shows it (Self::count_uploads).
        self.stats
            .record_upload(u64::try_from(self.frame_upload.uploaded()).unwrap_or(u64::MAX));
        let sources = Sources {
            network: NetworkFigures {
                connection,
                transport,
                outbox: self.outbox.handed(),
                ..NetworkFigures::default()
            },
            entities,
            voices: Some(self.audio.mixer.voice_counts()),
            late_sounds: Some(self.audio.mixer.late_dropped()),
            log: self
                .log_counters
                .as_ref()
                .map(cs_platform::log::LogCounters::read),
        };
        self.stats.publish(time, sources);
        if let Some(file) = &mut self.stats_file {
            file.record(time.now, self.stats.snapshot());
        }
        let level = self.stats_level();
        self.stats_overlay.update(
            time.now,
            level,
            self.stats.snapshot(),
            cs_platform::log::recent_log_lines,
        );
    }

    /// Draws the overlay over every window and message box and beneath the image cursor (SET-071). Only a window
    /// host calls it: a headless client draws nothing.
    pub fn draw_stats_overlay(&mut self, list: &mut UiDrawList) -> Result<(), TextError> {
        if self.stats_level() == Level::Off {
            return Ok(());
        }
        let cursor = self
            .ui
            .cursor
            .drawn_image()
            .and_then(|image| list.quads.iter().rposition(|quad| quad == image));
        let start = list.quads.len();
        let corner = Corner::parse(self.settings.value(CORNER_SETTING).and_then(toml::Value::as_str));
        let viewport = self.ui.windows.viewport();
        let scale = self.ui.windows.scale().factor() as f32;
        self.stats_overlay
            .draw(&mut self.controls, list, viewport, scale, corner)?;
        if let Some(index) = cursor {
            let overlay: Vec<_> = list.quads.drain(start..).collect();
            list.quads.splice(index..index, overlay);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc, time::Duration};

    use cs_audio::{
        mixer::{ClipLoad, Group, LoadingClip, Play, VoiceTarget},
        output::NullOutput,
    };
    use cs_engine::{
        clock::FrameTime,
        tasks::{Next, Owner, PoolConfig, Stage, Task, TaskClass, TaskPool},
    };
    use cs_platform::log::{LogSettings, build_subscriber};
    use cs_profile::{
        Profile,
        engine::{engine_tables, profile_schema},
    };

    use crate::{
        front::{FrontOptions, FrontRuntime, roles::FrontContent, stub::StubConfig},
        stats::{EffectFigures, LogCounts, TaskStats},
        world::entities::WorldEntities,
    };

    const PATIENCE: Duration = Duration::from_secs(30);

    fn front() -> FrontRuntime {
        let defaults = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let content = FrontContent::empty(defaults.clone()).unwrap();
        let port = StubConfig::default().into_port(3, "|").unwrap();
        FrontRuntime::new(FrontOptions::default(), defaults, Ok(content), Box::new(port)).unwrap()
    }

    fn time(number: u64) -> FrameTime {
        FrameTime {
            number,
            now: 1.0 + number as f64 * 0.125,
            dt: 0.125,
            clamped: false,
            fixed: true,
        }
    }

    /// ENG-121, ENG-068: a sound whose clip is not ready within `engine.sound_late_max` is dropped and counted by the
    /// mixer, and F10's snapshot shows the count.
    #[test]
    fn eng_121_late_sounds_dropped_by_the_mixer_reach_the_snapshot() {
        let mut front = front();
        front.publish_stats(time(0));
        assert_eq!(front.stats_snapshot().late_sounds, Some(0));
        let mixer = front.mixer();
        mixer.set_late_max(Duration::ZERO);
        let never = LoadingClip::new();
        mixer
            .play_load(
                Play::new(1, VoiceTarget::UiOneShot, Group::Effects),
                ClipLoad::Loading(never.clone()),
            )
            .unwrap();
        NullOutput.advance(mixer, 2);
        assert_eq!(mixer.late_dropped(), 1);
        front.publish_stats(time(1));
        assert_eq!(front.stats_snapshot().late_sounds, Some(1));
    }

    /// ENG-121, ENG-048, REN-003, Q-1650, Q-1653: in a host that uploads to a GPU, F10's upload figure is the frame's
    /// one total: what F3, the UI texture cache and the world's caches together took from the frame's one upload
    /// budget, and what a blocking load wrote outside it, not one cache's part. The next frame's F1 starts it again,
    /// and a frame that uploads nothing shows 0.
    #[test]
    fn eng_121_the_upload_figure_is_what_the_whole_frame_uploaded() {
        use cs_engine::frame::{FrameHost, FrameStep};

        let mut front = front();
        front.count_uploads();
        let frame = time(1);
        front.step(FrameStep::Begin, frame);
        front.step(FrameStep::Completions, frame);
        // After F3, the UI texture cache draws from the frame's budget.
        front.frame_upload().spend(3 << 10);
        // At F6 the world's caches take what is left and hand it back, as the scene's tick does; a blocking mesh load
        // wrote outside the budget.
        let mut world = *front.frame_upload();
        world.spend(5 << 10);
        world.count_outside(7 << 10);
        *front.frame_upload() = world;
        front.step(FrameStep::End, frame);
        assert_eq!(front.stats_snapshot().upload_frame, Some(15 << 10));

        let next = time(2);
        front.step(FrameStep::Begin, next);
        front.step(FrameStep::End, next);
        assert_eq!(front.stats_snapshot().upload_frame, Some(0), "nothing uploaded");
        let line = crate::stats::file::line(1, front.stats_snapshot());
        assert_eq!(upload_cell(&line), "0");
    }

    /// The stats file's `render_upload_frame_bytes` cell of `line`.
    fn upload_cell(line: &str) -> &str {
        let column = crate::stats::file::COLUMNS
            .iter()
            .position(|column| *column == "render_upload_frame_bytes")
            .unwrap();
        line.split(',').nth(column).unwrap()
    }

    /// ENG-121, Q-1653: a headless client, which has no GPU and uploads nothing, shows no upload figure: absent from
    /// the snapshot and an empty cell in the stats file, not 0.
    #[test]
    fn eng_121_a_headless_client_shows_no_upload_figure() {
        use cs_engine::frame::{FrameHost, FrameStep};

        let mut front = front();
        for number in 1..=2 {
            let frame = time(number);
            front.step(FrameStep::Begin, frame);
            front.step(FrameStep::Completions, frame);
            front.step(FrameStep::End, frame);
        }
        assert_eq!(front.stats_snapshot().upload_frame, None);
        let line = crate::stats::file::line(1, front.stats_snapshot());
        assert_eq!(upload_cell(&line), "");
    }

    /// ENG-121, ENG-042 to ENG-047: with the pool installed, F10's snapshot shows its figures: a worker busy with a
    /// `blocking` task and two `normal` tasks queued behind it.
    #[test]
    fn eng_121_the_snapshot_reads_the_worker_pools_figures() {
        const OWNER: Owner = Owner("stats-test");
        let mut front = front();
        front.publish_stats(time(0));
        assert_eq!(front.stats_snapshot().tasks, None, "no pool installed");
        let pool = TaskPool::start(&PoolConfig::new(1, 1_024, 64).unwrap()).unwrap();
        let (started, running) = mpsc::channel();
        let (release, held) = mpsc::channel::<()>();
        let stage = Stage::new(move || {
            let _ = started.send(());
            let _ = held.recv_timeout(PATIENCE);
            Next::done(())
        });
        pool.submit(Task::new(OWNER, TaskClass::Blocking, "held", stage))
            .unwrap();
        running.recv_timeout(PATIENCE).unwrap();
        for key in 0..2 {
            let stage = Stage::new(|| Next::done(()));
            pool.submit(Task::new(OWNER, TaskClass::Normal, "queued", stage).key(key))
                .unwrap();
        }
        front.install_task_stats(pool.sender());
        front.publish_stats(time(1));
        assert_eq!(
            front.stats_snapshot().tasks,
            Some(TaskStats {
                queued: [0, 0, 2, 0],
                busy: 1,
                ..TaskStats::default()
            })
        );
        drop(release);
        drop(pool);
        // Once the pool has quit the figures read last stay.
        front.publish_stats(time(2));
        assert_eq!(front.stats_snapshot().tasks.map(|tasks| tasks.busy), Some(1));
    }

    /// ENG-121, ENG-055: with the asset manager installed, F10's snapshot reads its figures: entries per kind and
    /// state, failures by reason with the failed IDs, and charges per budget. Without it they are absent.
    #[test]
    fn eng_121_the_snapshot_reads_the_asset_managers_figures() {
        use cs_engine::{
            assets::manager::{AssetManager, AssetState, Reason, Request},
            sounds::sound_reader,
        };
        use cs_pack_core::AssetKind;

        let mut front = front();
        front.publish_stats(time(0));
        assert_eq!(front.stats_snapshot().assets, None, "no manager installed");
        let pool = TaskPool::start(&PoolConfig::new(1, 1_024, 64).unwrap()).unwrap();
        let assets = AssetManager::new(pool.sender());
        front.install_assets(assets.clone());
        front.publish_stats(time(1));
        assert_eq!(front.stats_snapshot().assets, Some(assets.stats()));
        // No release is mounted: the request fails `missing`, which the next F10 shows.
        let id = "sound/none.flac".parse().unwrap();
        let _held = assets.request(
            Request::new(id, AssetKind::Sound, TaskClass::High),
            &sound_reader(),
        );
        front.publish_stats(time(2));
        let shown = front.stats_snapshot().assets.clone().unwrap();
        assert_eq!(shown.entries(AssetKind::Sound, AssetState::Failed), 1);
        assert_eq!(shown.failures(Reason::Missing), 1);
        assert_eq!(shown.failed_ids(), ["sound/none.flac".parse().unwrap()]);
        assert_eq!(shown, assets.stats());
    }

    /// ENG-121, ENG-041: F10's snapshot shows the warnings and errors the logger has logged and the lines its queue
    /// dropped; without a logger the figures are absent.
    #[test]
    fn eng_121_the_snapshot_reads_the_loggers_counts() {
        let mut front = front();
        front.log_counters = None;
        front.publish_stats(time(0));
        assert_eq!(front.stats_snapshot().log, None);
        let settings = LogSettings {
            console: false,
            ..LogSettings::default()
        };
        let (subscriber, guard) = build_subscriber(&settings).unwrap();
        front.install_log_counters(guard.counters());
        tracing::subscriber::with_default(subscriber, || {
            tracing::warn!("a warning");
            tracing::warn!("another warning");
            tracing::error!("an error");
        });
        front.publish_stats(time(1));
        assert_eq!(
            front.stats_snapshot().log,
            Some(LogCounts {
                warnings: 2,
                errors: 1,
                dropped: 0,
            })
        );
    }

    /// ENG-121, FXR-122: the world's effect figures show from the F10 after they are recorded, and are absent
    /// outside the world.
    #[test]
    fn eng_121_effect_figures_show_in_the_world_and_are_absent_outside_it() {
        let mut front = front();
        front.record_effect_stats((3, 1));
        front.publish_stats(time(0));
        assert_eq!(front.stats_snapshot().effects, None, "not in the world");
        front.world_entities = Some(WorldEntities::new(&front.content.profile, 14));
        front.record_effect_stats((3, 1));
        front.publish_stats(time(1));
        let shown = Some(EffectFigures { live: 3, refused: 1 });
        assert_eq!(front.stats_snapshot().effects, shown);
        // Sampled with the gauges: a frame that records none keeps them.
        front.publish_stats(time(2));
        assert_eq!(front.stats_snapshot().effects, shown);
        front.world_entities = None;
        front.publish_stats(time(3));
        assert_eq!(front.stats_snapshot().effects, None);
    }
}
