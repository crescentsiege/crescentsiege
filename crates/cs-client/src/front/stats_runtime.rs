//! The front runtime's statistics: the F10 snapshot (ENG-120), the overlay's actions and stored level (SET-070),
//! its drawing (SET-071) and the statistics file (ENG-122).

use cs_engine::{
    clock::FrameTime,
    stats::{LoopMeasure, WorldStepTimes},
};
use cs_ui::{draw::UiDrawList, text::TextError};

use super::{FrontRuntime, messages::SessionRole};
use crate::stats::{
    Connection, EntityFigures, Gauges, NetworkFigures, RenderFigures, Sources, StatsSnapshot,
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

    /// Texture bytes the cache wrote to the GPU this frame.
    pub fn record_upload_bytes(&mut self, bytes: u64) {
        self.stats.record_upload(bytes);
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
        let sources = Sources {
            network: NetworkFigures {
                connection,
                transport,
                ..NetworkFigures::default()
            },
            entities,
            voices: Some(self.audio.mixer.voice_counts()),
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
