//! `--stats-file <path>` (ENG-122): one CSV line per second with the 1 s window's values, for the benchmarks of §8.
//!
//! The frame thread only compares the frame clock with the next whole second and, once a second, formats one line
//! from the snapshot published at F10 and queues it. Jobs on the shared worker pool (ENG-040, ENG-042), run one at a
//! time and in order, create the file, write the header and each line, and flush after each one, so no file I/O runs
//! on the frame thread (ENG-041) and the file has no thread of its own. The first I/O error is logged once; later
//! lines are dropped and no more are queued.

use std::{
    fmt::{self, Write as _},
    fs::File,
    io::{self, Write},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

use cs_engine::tasks::{Owner, QUIT_GRACE, Serial, TaskClass, TaskSender};

use cs_engine::assets::manager::{AssetState, Reason};

use super::{MANAGED_BUDGETS, MANAGED_KINDS, StatsSnapshot, overlay::state_name};

/// The columns in ENG-121's order: frame, render, memory, assets, tasks, network, entities, effects, audio, log.
/// Figures the client has no source for yet (ENG-121's trace note) have no column; a column whose figure is not
/// measured this session is empty.
pub const COLUMNS: &[&str] = &[
    "second",
    "frame_fps",
    "frame_last_ms",
    "frame_mean_ms",
    "frame_p99_ms",
    "frame_max_ms",
    "frame_cpu_f1_ms",
    "frame_cpu_f2_ms",
    "frame_cpu_f3_ms",
    "frame_cpu_f4_ms",
    "frame_cpu_f5_ms",
    "frame_cpu_f6_ms",
    "frame_cpu_f7_ms",
    "frame_cpu_f8_ms",
    "frame_cpu_f9_ms",
    "frame_cpu_f10_ms",
    "frame_cpu_f6_player_ms",
    "frame_cpu_f6_camera_ms",
    "frame_cpu_f6_entities_ms",
    "frame_cpu_f6_zone_ms",
    "frame_cpu_f6_effects_ms",
    "frame_cpu_f6_hud_ms",
    "frame_clamped",
    "frame_long",
    "frame_wait_ms",
    "frame_window_state",
    "render_draw_calls",
    "render_triangles",
    "render_characters_lod0",
    "render_characters_lod1",
    "render_characters_lod2",
    "render_characters_lod3",
    "render_upload_frame_bytes",
    "render_upload_pending_bytes",
    "render_sorted_primitives_dropped",
    "render_gpu_sky_ms",
    "render_gpu_terrain_ms",
    "render_gpu_shapes_ms",
    "render_gpu_characters_ms",
    "render_gpu_water_ms",
    "render_gpu_transparent_ms",
    "render_gpu_effects_ms",
    "render_gpu_weather_ms",
    "render_gpu_worldui_ms",
    "render_gpu_screenui_ms",
    "render_gpu_display_ms",
    "memory_sound_charge_bytes",
    "memory_sound_referenced_bytes",
    "memory_sound_budget_bytes",
    "memory_sound_over_budget",
    "memory_stream_charge_bytes",
    "memory_stream_referenced_bytes",
    "memory_stream_budget_bytes",
    "memory_stream_over_budget",
    "memory_texture_charge_bytes",
    "memory_texture_referenced_bytes",
    "memory_texture_budget_bytes",
    "memory_texture_over_budget",
    "memory_mesh_charge_bytes",
    "memory_mesh_referenced_bytes",
    "memory_mesh_budget_bytes",
    "memory_mesh_over_budget",
    "memory_gpu_allocated_bytes",
    "assets_texture_loading",
    "assets_texture_ready",
    "assets_texture_failed",
    "assets_sound_queued",
    "assets_sound_loading",
    "assets_sound_ready",
    "assets_sound_failed",
    "assets_music_queued",
    "assets_music_loading",
    "assets_music_ready",
    "assets_music_failed",
    "assets_texture_entries_queued",
    "assets_texture_entries_loading",
    "assets_texture_entries_ready",
    "assets_texture_entries_failed",
    "assets_mesh_queued",
    "assets_mesh_loading",
    "assets_mesh_ready",
    "assets_mesh_failed",
    "assets_part_queued",
    "assets_part_loading",
    "assets_part_ready",
    "assets_part_failed",
    "assets_failures_missing",
    "assets_failures_kind",
    "assets_failures_read",
    "assets_failures_size",
    "assets_failures_hash",
    "assets_failures_invalid",
    "assets_failures_dependency",
    "assets_failures_limit",
    "assets_failures_queue_full",
    "assets_failures_internal",
    "assets_evictions",
    "assets_late_sounds_dropped",
    "tasks_queued_blocking",
    "tasks_queued_high",
    "tasks_queued_normal",
    "tasks_queued_low",
    "tasks_busy_workers",
    "tasks_results_waiting",
    "tasks_inflight_bytes",
    "tasks_refusals",
    "network_connection",
    "network_messages_in_per_s",
    "network_messages_out_per_s",
    "network_receive_queue",
    "network_receive_oldest_ms",
    "network_outbox_bytes",
    "network_outbox_messages",
    "network_rtt_last_ms",
    "network_rtt_mean_ms",
    "entities_store_size",
    "entities_unknown_ignored",
    "entities_refused_spawns",
    "effects_live_instances",
    "effects_refused",
    "audio_playing_voices",
    "audio_stolen_voices",
    "log_warnings",
    "log_errors",
    "log_dropped_lines",
];

/// The header line, without its line end.
pub fn header() -> String {
    COLUMNS.join(",")
}

/// One line, without its line end, for `second` from the snapshot's 1 s window and current gauges.
pub fn line(second: u64, snapshot: &StatsSnapshot) -> String {
    let mut cells = Cells(String::with_capacity(512));
    cells.int(Some(second));
    let frame = &snapshot.frame;
    let short = &frame.short;
    cells.float(Some(short.fps));
    cells.float(frame.last_ms);
    cells.float(short.mean_ms);
    cells.float(short.p99_ms);
    cells.float(short.max_ms);
    for step in frame.steps_ms {
        cells.float(step);
    }
    // ENG-011: F6.1 to F6.6, empty for a sub-step no frame of the window ran.
    for step in frame.world_ms {
        cells.float(step);
    }
    cells.int(Some(frame.clamped));
    cells.int(frame.long_frames);
    cells.float(frame.wait_ms);
    cells.text(frame.state.map(state_name));
    let render = snapshot.render;
    cells.int(render.map(|render| render.draw_calls));
    cells.int(render.map(|render| render.triangles));
    for lod in 0..4 {
        cells.int(render.and_then(|render| render.characters_by_lod.get(lod).copied()));
    }
    cells.int(snapshot.upload_frame);
    let gauges = &snapshot.gauges;
    cells.int(gauges.upload_pending);
    cells.int(render.map(|render| render.sorted_dropped));
    // REN-051: the 1 s mean per pass, empty without timestamp queries or for a pass not timed.
    let passes = snapshot
        .gpu_passes
        .unwrap_or([None; cs_render::timing::GPU_PASSES]);
    for time in passes {
        cells.float(time);
    }
    // ENG-060, ENG-061, ENG-065: the managed kinds' budgets (MANAGED_BUDGETS): charge, referenced charge, size and
    // over-budget flag (1 or 0).
    let assets = snapshot.assets.as_ref();
    for budget in MANAGED_BUDGETS {
        let charge = assets.map(|assets| assets.charge(budget));
        cells.int(charge.map(|charge| charge.charge));
        cells.int(charge.map(|charge| charge.referenced));
        cells.int(assets.map(|assets| assets.budget(budget)));
        cells.int(assets.map(|assets| u64::from(assets.over_budget(budget))));
    }
    cells.int(gauges.gpu_memory);
    cells.int(gauges.textures.map(|textures| textures.loading));
    cells.int(gauges.textures.map(|textures| textures.ready));
    cells.int(gauges.textures.map(|textures| textures.failed));
    // ENG-051: the managed kinds' entries per state (MANAGED_KINDS). Texture entries are `assets_texture_entries_*`:
    // `assets_texture_*` are the UI texture cache's own counts, as in the viewer's stats file.
    for kind in MANAGED_KINDS {
        for state in AssetState::ALL {
            cells.int(assets.map(|assets| assets.entries(kind, state)));
        }
    }
    // ENG-055: failures by reason. The last failed IDs are a list, which the overlay shows and a CSV cell does not.
    for reason in Reason::ALL {
        cells.int(assets.map(|assets| assets.failures(reason)));
    }
    // ENG-064: entries released over budget.
    cells.int(assets.map(cs_engine::assets::manager::AssetStats::evictions));
    cells.int(snapshot.late_sounds);
    let tasks = snapshot.tasks;
    for class in 0..4 {
        cells.int(tasks.and_then(|tasks| tasks.queued.get(class).copied()));
    }
    cells.int(tasks.map(|tasks| tasks.busy));
    cells.int(tasks.map(|tasks| tasks.results));
    cells.int(tasks.map(|tasks| tasks.inflight_bytes));
    cells.int(tasks.map(|tasks| tasks.refusals));
    let network = &snapshot.network;
    let transport = network.transport;
    cells.text(Some(network.connection.name()));
    cells.int(Some(network.messages_in));
    cells.int(Some(network.messages_out));
    cells.int(transport.map(|transport| transport.recv_depth));
    let ms = |time: Option<std::time::Duration>| time.map(|time| time.as_secs_f64() * 1_000.0);
    cells.float(ms(transport.and_then(|transport| transport.oldest_age)));
    cells.int(transport.map(|transport| transport.send_bytes));
    cells.int(Some(network.outbox));
    cells.float(ms(transport.and_then(|transport| transport.rtt_last)));
    cells.float(ms(transport.and_then(|transport| transport.rtt_mean)));
    let entities = snapshot.entities;
    cells.int(entities.map(|entities| entities.store));
    cells.int(entities.map(|entities| entities.unknown));
    cells.int(entities.map(|entities| entities.refused));
    cells.int(snapshot.effects.map(|effects| effects.live));
    cells.int(snapshot.effects.map(|effects| effects.refused));
    cells.int(snapshot.voices.map(|(playing, _)| playing));
    cells.int(snapshot.voices.map(|(_, stolen)| stolen));
    let log = snapshot.log;
    cells.int(log.map(|log| log.warnings));
    cells.int(log.map(|log| log.errors));
    cells.int(log.map(|log| log.dropped));
    cells.0
}

struct Cells(String);

impl Cells {
    fn separate(&mut self) {
        if !self.0.is_empty() {
            self.0.push(',');
        }
    }

    fn int(&mut self, value: Option<impl std::fmt::Display>) {
        self.separate();
        if let Some(value) = value {
            let _ = write!(self.0, "{value}");
        }
    }

    fn float(&mut self, value: Option<f64>) {
        self.separate();
        if let Some(value) = value.filter(|value| value.is_finite()) {
            let _ = write!(self.0, "{value:.6}");
        }
    }

    fn text(&mut self, value: Option<&str>) {
        self.separate();
        if let Some(value) = value {
            self.0.push_str(value);
        }
    }
}

/// The owner of the statistics file's jobs (ENG-043). Nothing waits for its lines, but it shares `normal` with
/// settings saves and screenshots (ENG-044) so that a busy pool does not hold them back until quit.
const OWNER: Owner = Owner("stats-file");

type Sink = Box<dyn Write + Send>;
type Open = Box<dyn FnOnce() -> io::Result<Sink> + Send>;

/// The file, as the pool's jobs see it.
enum Output {
    /// Not created yet: the first job creates it and writes the header.
    Unopened(Open),
    Open(Sink),
    /// Failed once and logged; later lines are dropped.
    Stopped,
}

/// What the statistics file's jobs share, run one at a time and in order on the pool (ENG-040, ENG-042).
struct Writer {
    output: Output,
    /// How the log names the file.
    name: String,
    /// The creating thread's dispatcher, so an error reaches the same log from a worker (ENG-041).
    dispatch: tracing::Dispatch,
    progress: Arc<Progress>,
}

/// What the frame side reads back from the jobs.
#[derive(Debug, Default)]
struct Progress {
    /// Lines written, or dropped after a failure.
    handled: AtomicU64,
    failed: AtomicBool,
}

impl Writer {
    fn open(&mut self) {
        let Output::Unopened(open) = std::mem::replace(&mut self.output, Output::Stopped) else {
            return;
        };
        let opened = open().and_then(|mut sink| {
            put(&mut sink, &header())?;
            Ok(sink)
        });
        match opened {
            Ok(sink) => self.output = Output::Open(sink),
            Err(error) => self.fail(&error),
        }
    }

    fn write(&mut self, line: &str) {
        if let Output::Open(sink) = &mut self.output
            && let Err(error) = put(sink, line)
        {
            self.fail(&error);
        }
        self.progress.handled.fetch_add(1, Ordering::Release);
    }

    fn fail(&mut self, error: &io::Error) {
        self.output = Output::Stopped;
        self.progress.failed.store(true, Ordering::Release);
        tracing::dispatcher::with_default(&self.dispatch, || {
            tracing::error!(file = %self.name, %error, "statistics file failed; no further lines are written");
        });
    }
}

/// Writes one line and its line end, then flushes, so a reader sees every finished second.
fn put(sink: &mut Sink, line: &str) -> io::Result<()> {
    sink.write_all(line.as_bytes())?;
    sink.write_all(b"\n")?;
    sink.flush()
}

/// The frame thread's side of the statistics file. It formats a line once a second and queues it as a job on the
/// shared pool (ENG-040, ENG-042); the jobs create the file, write and flush, so no file I/O runs on the frame
/// thread (ENG-041).
pub struct StatsFile {
    jobs: Serial<Writer>,
    progress: Arc<Progress>,
    name: String,
    /// Lines queued so far.
    queued: u64,
    /// The frame clock's time of the first snapshot.
    start: Option<f64>,
    /// The next second to write, counted from `start`.
    next: u64,
}

impl fmt::Debug for StatsFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StatsFile")
            .field("file", &self.name)
            .field("writing", &self.is_writing())
            .field("queued", &self.queued)
            .field("progress", &self.progress)
            .finish_non_exhaustive()
    }
}

impl StatsFile {
    /// Creates (or truncates) `path` in a job on `tasks`' pool. A failure there is logged once and no line is
    /// written.
    pub fn create(path: PathBuf, tasks: &TaskSender) -> Self {
        let name = path.display().to_string();
        Self::with_sink(move || File::create(&path), name, tasks)
    }

    /// Writes to the sink `open` returns, in jobs on `tasks`' pool; `name` is how the log names it.
    pub fn with_sink<W, O>(open: O, name: String, tasks: &TaskSender) -> Self
    where
        W: Write + Send + 'static,
        O: FnOnce() -> io::Result<W> + Send + 'static,
    {
        let progress = Arc::new(Progress::default());
        let writer = Writer {
            output: Output::Unopened(Box::new(move || open().map(|sink| Box::new(sink) as Sink))),
            name: name.clone(),
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            progress: Arc::clone(&progress),
        };
        let jobs = Serial::new(OWNER, TaskClass::Normal, "statistics file", writer);
        jobs.attach(tasks.clone());
        jobs.push(Writer::open);
        Self {
            jobs,
            progress,
            name,
            queued: 0,
            start: None,
            next: 1,
        }
    }

    /// F10, after the snapshot of the frame stamped `now` is published: queues one line when a whole second has
    /// passed since the first snapshot. After a stall longer than a second, one line is written for the second
    /// reached and the seconds skipped have none.
    pub fn record(&mut self, now: f64, snapshot: &StatsSnapshot) {
        if !self.is_writing() {
            return;
        }
        let start = *self.start.get_or_insert(now);
        let elapsed = now - start;
        if elapsed < self.next as f64 {
            return;
        }
        let second = elapsed.floor() as u64;
        self.next = second.saturating_add(1);
        let line = line(second, snapshot);
        self.queued += 1;
        self.jobs.push(move |writer: &mut Writer| writer.write(&line));
    }

    /// Whether lines are still being written: false once a job has failed, and logged it.
    pub fn is_writing(&self) -> bool {
        !self.progress.failed.load(Ordering::Acquire)
    }

    /// Queued lines not yet written (or dropped after a failure).
    pub fn unwritten(&self) -> u64 {
        self.queued
            .saturating_sub(self.progress.handled.load(Ordering::Acquire))
    }

    /// Stops queuing and waits until every queued line is written, for at most ENG-131's two seconds: for the
    /// headless runner and tests, while the pool still runs. Returns whether every line was written.
    pub fn finish(self) -> bool {
        self.finish_within(QUIT_GRACE)
    }

    fn finish_within(self, limit: Duration) -> bool {
        let (done, written) = mpsc::channel();
        self.jobs.push(move |_: &mut Writer| {
            let _ = done.send(());
        });
        let finished = written.recv_timeout(limit).is_ok();
        if !finished {
            self.report_unwritten();
        }
        finished
    }

    /// For a host that quits its pool with the lines still queued (ENG-131): the pool gives the running job, which
    /// writes until its queue is empty, at most two seconds, and cancels a job that had not started. Called after
    /// the pool's quit, this logs the lines that were not written, if any.
    pub fn report_unwritten(self) {
        let unwritten = self.unwritten();
        if unwritten > 0 {
            tracing::warn!(file = %self.name, unwritten, "statistics file lines were not written before quit");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    use cs_engine::{
        pacing::LoopState,
        stats::WindowFigures,
        tasks::{PoolConfig, TaskPool},
    };

    use super::*;
    use crate::stats::{Connection, EntityFigures, Gauges, RenderFigures};

    const PATIENCE: Duration = Duration::from_secs(30);

    fn pool() -> TaskPool {
        TaskPool::start(&PoolConfig::new(2, 65_536, 512).unwrap()).unwrap()
    }

    /// A sink the test reads back, failing every write after `fail_after` lines when set.
    #[derive(Clone, Default)]
    struct Sink {
        bytes: Arc<Mutex<Vec<u8>>>,
        writes: Arc<AtomicUsize>,
        fail_after: Option<usize>,
    }

    impl Write for Sink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let lines = self.writes.fetch_add(1, Ordering::SeqCst);
            if self.fail_after.is_some_and(|limit| lines >= limit) {
                return Err(io::Error::other("disk full"));
            }
            self.bytes.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Sink {
        fn text(&self) -> String {
            String::from_utf8(self.bytes.lock().unwrap().clone()).unwrap()
        }
    }

    /// Counts the error events this module logs, on any thread that uses the dispatcher.
    struct Errors(Arc<AtomicUsize>);

    impl tracing::Subscriber for Errors {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            let metadata = event.metadata();
            if *metadata.level() == tracing::Level::ERROR
                && metadata.target() == module_path!().trim_end_matches("::tests")
            {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    /// A snapshot whose 1 s window holds `frames` frames of `ms` each, with every group filled.
    fn window(frames: usize, ms: f64) -> StatsSnapshot {
        let mut snapshot = StatsSnapshot::default();
        snapshot.frame.last_ms = Some(ms);
        snapshot.frame.short = WindowFigures {
            frames,
            fps: 1_000.0 / ms,
            mean_ms: Some(ms),
            p99_ms: Some(ms + 1.0),
            max_ms: Some(ms + 2.0),
        };
        snapshot.frame.steps_ms[0] = Some(0.25);
        snapshot.frame.clamped = 3;
        snapshot.frame.long_frames = Some(1);
        snapshot.frame.wait_ms = Some(0.5);
        snapshot.frame.state = Some(LoopState::Focused);
        snapshot.render = Some(RenderFigures {
            draw_calls: frames,
            triangles: 300,
            characters_by_lod: [1, 2, 3, 4],
            sorted_dropped: 5,
        });
        snapshot.upload_frame = Some(4096);
        snapshot.gauges = Gauges {
            textures: Some(crate::stats::EntryCounts {
                loading: 1,
                ready: 7,
                failed: 0,
            }),
            upload_pending: Some(8192),
            gpu_memory: Some(1 << 20),
        };
        snapshot.network.connection = Connection::World;
        snapshot.network.messages_in = 40;
        snapshot.network.messages_out = 9;
        snapshot.entities = Some(EntityFigures {
            store: 12,
            unknown: 2,
            refused: 0,
        });
        snapshot.voices = Some((6, 1));
        snapshot.late_sounds = Some(2);
        snapshot.tasks = Some(crate::stats::TaskStats {
            queued: [1, 2, 3, 4],
            busy: 2,
            results: 5,
            inflight_bytes: 65_536,
            refusals: 0,
        });
        snapshot.effects = Some(crate::stats::EffectFigures { live: 14, refused: 3 });
        snapshot.log = Some(crate::stats::LogCounts {
            warnings: 7,
            errors: 1,
            dropped: 0,
        });
        snapshot
    }

    /// Given a synthetic sequence of 1 s windows, the file holds the header and one line per window, flushed as
    /// it goes, with every column in place; frames between whole seconds write nothing.
    #[test]
    fn eng_122_stats_file_writes_the_header_and_one_line_per_1_s_window() {
        let pool = pool();
        let sink = Sink::default();
        let reader = sink.clone();
        let mut file = StatsFile::with_sink(move || Ok(sink), "memory".into(), &pool.sender());
        let windows = [window(60, 16.0), window(30, 32.0), window(10, 100.0)];
        // Frames every 0.25 s from t = 5.0: lines at t = 6, 7 and 8, each with the window published then.
        for frame in 0..=12u32 {
            let now = 5.0 + f64::from(frame) * 0.25;
            let index = (frame.saturating_sub(1) / 4) as usize;
            file.record(now, windows.get(index).unwrap_or(&windows[2]));
        }
        assert!(file.is_writing());
        assert!(file.finish_within(PATIENCE));
        let text = reader.text();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4, "{text}");
        assert_eq!(lines[0], header());
        assert_eq!(lines[0].split(',').count(), COLUMNS.len());
        assert!(
            lines[0].starts_with("second,frame_fps,frame_last_ms,frame_mean_ms,frame_p99_ms,frame_max_ms,")
        );
        for (number, (line, window)) in lines[1..].iter().zip(&windows).enumerate() {
            let cells: Vec<&str> = line.split(',').collect();
            assert_eq!(cells.len(), COLUMNS.len(), "{line}");
            let cell = |name: &str| cells[COLUMNS.iter().position(|column| *column == name).unwrap()];
            assert_eq!(cell("second"), (number + 1).to_string());
            let ms = window.frame.short.mean_ms.unwrap();
            assert_eq!(cell("frame_fps"), format!("{:.6}", 1_000.0 / ms));
            assert_eq!(cell("frame_mean_ms"), format!("{ms:.6}"));
            assert_eq!(cell("frame_p99_ms"), format!("{:.6}", ms + 1.0));
            assert_eq!(cell("frame_max_ms"), format!("{:.6}", ms + 2.0));
            assert_eq!(cell("render_draw_calls"), window.frame.short.frames.to_string());
        }
        assert_eq!(
            lines[1],
            "1,62.500000,16.000000,16.000000,17.000000,18.000000,0.250000,,,,,,,,,,,,,,,,3,1,0.500000,focused,\
             60,300,1,2,3,4,4096,8192,5,,,,,,,,,,,,,,,,,,,,,,,,,,,,1048576,1,7,0,,,,,,,,,,,,,,,,,,,,,,,,,,,,,,,,2,1,2,3,4,2,5,65536,0,world,40,9,,,,0,,,\
             12,2,\
             0,14,3,6,1,7,1,0"
        );
        // An empty snapshot leaves every unmeasured figure empty.
        let empty = line(9, &StatsSnapshot::default());
        assert_eq!(empty.split(',').count(), COLUMNS.len());
        assert!(empty.starts_with("9,0.000000,,,,,"), "{empty}");
    }

    /// ENG-121, ENG-122: late sounds (ENG-068) close the assets group; the tasks group follows it, before the
    /// network group; the effects group comes between entities and audio, and the log group last. Columns before
    /// them keep their names and order, and an unmeasured figure is an empty cell.
    #[test]
    fn eng_121_stats_file_has_late_sound_task_effect_and_log_columns_in_their_groups() {
        let after = |column: &str, names: &[&str]| {
            let start = COLUMNS.iter().position(|name| *name == column).unwrap() + 1;
            assert_eq!(&COLUMNS[start..start + names.len()], names, "after {column}");
        };
        after(
            "assets_failures_internal",
            &[
                "assets_evictions",
                "assets_late_sounds_dropped",
                "tasks_queued_blocking",
                "tasks_queued_high",
                "tasks_queued_normal",
                "tasks_queued_low",
                "tasks_busy_workers",
                "tasks_results_waiting",
                "tasks_inflight_bytes",
                "tasks_refusals",
                "network_connection",
            ],
        );
        after(
            "entities_refused_spawns",
            &[
                "effects_live_instances",
                "effects_refused",
                "audio_playing_voices",
                "audio_stolen_voices",
                "log_warnings",
                "log_errors",
                "log_dropped_lines",
            ],
        );
        assert_eq!(COLUMNS.last(), Some(&"log_dropped_lines"));
        let index = |name: &str| COLUMNS.iter().position(|column| *column == name).unwrap();
        // The class columns follow `TaskClass::ALL`.
        let queued = index("tasks_queued_blocking");
        for (class, column) in cs_engine::tasks::TaskClass::ALL.iter().zip(&COLUMNS[queued..]) {
            assert_eq!(*column, format!("tasks_queued_{}", class.name()));
        }
        let filled = line(1, &window(60, 16.0));
        let cells: Vec<&str> = filled.split(',').collect();
        let cell = |name: &str| cells[index(name)];
        assert_eq!(cell("assets_late_sounds_dropped"), "2");
        assert_eq!(cell("tasks_queued_low"), "4");
        assert_eq!(cell("tasks_inflight_bytes"), "65536");
        assert_eq!(cell("effects_live_instances"), "14");
        assert_eq!(cell("effects_refused"), "3");
        assert_eq!(cell("log_warnings"), "7");
        assert_eq!(cell("log_dropped_lines"), "0");
        let empty = line(1, &StatsSnapshot::default());
        let cells: Vec<&str> = empty.split(',').collect();
        let new = [
            index("assets_late_sounds_dropped")..index("network_connection"),
            index("effects_live_instances")..index("audio_playing_voices"),
            index("log_warnings")..COLUMNS.len(),
        ];
        for range in new {
            assert!(cells[range].iter().all(|cell| cell.is_empty()), "{empty}");
        }
    }

    /// ENG-121, ENG-122, ENG-094: the network group's outbox size, the messages the last F8 handed over, follows the
    /// outbound queue's bytes; the columns around it keep their names and order.
    #[test]
    fn eng_121_stats_file_has_the_outbox_size_in_the_network_group() {
        let index = |name: &str| COLUMNS.iter().position(|column| *column == name).unwrap();
        let start = index("network_connection");
        assert_eq!(
            COLUMNS[start..start + 9],
            [
                "network_connection",
                "network_messages_in_per_s",
                "network_messages_out_per_s",
                "network_receive_queue",
                "network_receive_oldest_ms",
                "network_outbox_bytes",
                "network_outbox_messages",
                "network_rtt_last_ms",
                "network_rtt_mean_ms",
            ]
        );
        let mut snapshot = window(60, 16.0);
        snapshot.network.outbox = 17;
        let filled = line(1, &snapshot);
        let cells: Vec<&str> = filled.split(',').collect();
        assert_eq!(cells[index("network_outbox_messages")], "17");
        assert_eq!(cells[index("network_outbox_bytes")], "");
    }

    /// ENG-121, ENG-122: the managed budgets' (`sound`, `stream`, `texture`, then `mesh`) charge, referenced charge,
    /// size and over-budget flag come first in the memory group, before GPU memory; the managed kinds' (`sound`,
    /// `music`, `texture` as `assets_texture_entries_*`, `mesh`, then `part`, Q-1657) entries per state, the failures
    /// per reason and the evictions follow the UI texture cache's counts in the assets group, in `AssetState::ALL`
    /// and `Reason::ALL` order.
    /// Without the asset manager they are empty.
    #[test]
    fn eng_121_stats_file_has_the_asset_managers_columns_in_the_memory_and_assets_groups() {
        use cs_engine::{
            assets::manager::{AssetManager, AssetState, Reason, Request},
            sounds::sound_reader,
            tasks::{PoolConfig, TaskClass, TaskPool},
        };

        let index = |name: &str| COLUMNS.iter().position(|column| *column == name).unwrap();
        let after = |column: &str, names: &[String]| {
            let start = index(column) + 1;
            assert_eq!(&COLUMNS[start..start + names.len()], names, "after {column}");
        };
        let memory = index("memory_sound_charge_bytes");
        assert_eq!(COLUMNS[memory - 1], "render_gpu_display_ms");
        after(
            "memory_sound_charge_bytes",
            &[
                "memory_sound_referenced_bytes".into(),
                "memory_sound_budget_bytes".into(),
                "memory_sound_over_budget".into(),
                "memory_stream_charge_bytes".into(),
                "memory_stream_referenced_bytes".into(),
                "memory_stream_budget_bytes".into(),
                "memory_stream_over_budget".into(),
                "memory_texture_charge_bytes".into(),
                "memory_texture_referenced_bytes".into(),
                "memory_texture_budget_bytes".into(),
                "memory_texture_over_budget".into(),
                "memory_mesh_charge_bytes".into(),
                "memory_mesh_referenced_bytes".into(),
                "memory_mesh_budget_bytes".into(),
                "memory_mesh_over_budget".into(),
                "memory_gpu_allocated_bytes".into(),
            ],
        );
        let states = |kind: &str| -> Vec<String> {
            AssetState::ALL
                .iter()
                .map(|state| format!("assets_{kind}_{}", state.name()))
                .collect()
        };
        after("assets_texture_failed", &states("sound"));
        after("assets_sound_failed", &states("music"));
        after("assets_music_failed", &states("texture_entries"));
        after("assets_texture_entries_failed", &states("mesh"));
        after("assets_mesh_failed", &states("part"));
        let reasons: Vec<String> = Reason::ALL
            .iter()
            .map(|reason| format!("assets_failures_{}", reason.name()))
            .collect();
        after("assets_part_failed", &reasons);
        after("assets_failures_internal", &["assets_evictions".into()]);

        // Two sounds that fail `missing`: no release is mounted.
        let pool = TaskPool::start(&PoolConfig::new(1, 1_024, 64).unwrap()).unwrap();
        let assets = AssetManager::new(pool.sender());
        let _held: Vec<_> = ["sound/a.flac", "sound/b.flac"]
            .into_iter()
            .map(|id| {
                let request = Request::new(
                    id.parse().unwrap(),
                    cs_pack_core::AssetKind::Sound,
                    TaskClass::High,
                );
                assets.request(request, &sound_reader())
            })
            .collect();
        let snapshot = StatsSnapshot {
            assets: Some(assets.stats()),
            ..StatsSnapshot::default()
        };
        let filled = line(1, &snapshot);
        let cells: Vec<&str> = filled.split(',').collect();
        let cell = |name: &str| cells[index(name)];
        assert_eq!(cell("memory_sound_charge_bytes"), "0");
        assert_eq!(cell("memory_sound_referenced_bytes"), "0");
        assert_eq!(cell("memory_sound_budget_bytes"), "268435456");
        assert_eq!(cell("memory_sound_over_budget"), "0");
        assert_eq!(cell("assets_evictions"), "0");
        assert_eq!(cell("assets_sound_queued"), "0");
        assert_eq!(cell("assets_sound_failed"), "2");
        assert_eq!(cell("assets_failures_missing"), "2");
        assert_eq!(cell("assets_failures_kind"), "0");
        let empty = line(1, &StatsSnapshot::default());
        let cells: Vec<&str> = empty.split(',').collect();
        for range in [
            memory..index("memory_gpu_allocated_bytes"),
            index("assets_sound_queued")..index("assets_late_sounds_dropped"),
        ] {
            assert!(cells[range].iter().all(|cell| cell.is_empty()), "{empty}");
        }

        // ENG-064, ENG-065: a budget over its size, and an eviction.
        let snapshot = StatsSnapshot {
            assets: Some(crate::stats::tests::over_budget_assets()),
            ..StatsSnapshot::default()
        };
        let over = line(1, &snapshot);
        let cells: Vec<&str> = over.split(',').collect();
        let cell = |name: &str| cells[index(name)];
        assert_eq!(cell("memory_sound_charge_bytes"), "10");
        assert_eq!(cell("memory_sound_referenced_bytes"), "10");
        assert_eq!(cell("memory_sound_budget_bytes"), "8");
        assert_eq!(cell("memory_sound_over_budget"), "1");
        assert_eq!(cell("assets_evictions"), "1");
    }

    /// ENG-011, ENG-121: after F1 to F10, one column per world sub-step F6.1 to F6.6 holding its 1 s mean; empty for
    /// a sub-step no frame of the window ran.
    #[test]
    fn eng_121_stats_file_has_a_cpu_time_column_per_world_sub_step() {
        use cs_engine::frame::WorldStep;

        let names: Vec<String> = WorldStep::ALL
            .iter()
            .map(|step| format!("frame_cpu_f6_{}_ms", step.name()))
            .collect();
        let start = COLUMNS
            .iter()
            .position(|column| *column == "frame_cpu_f10_ms")
            .unwrap()
            + 1;
        assert_eq!(&COLUMNS[start..start + names.len()], names.as_slice());
        let mut snapshot = StatsSnapshot::default();
        snapshot.frame.world_ms = [Some(0.25), Some(0.5), Some(2.0), Some(1.0), Some(1.5), None];
        let timed = line(3, &snapshot);
        let cells: Vec<&str> = timed.split(',').collect();
        assert_eq!(cells.len(), COLUMNS.len(), "{timed}");
        assert_eq!(
            cells[start..start + names.len()],
            ["0.250000", "0.500000", "2.000000", "1.000000", "1.500000", ""]
        );
    }

    /// REN-051: one column per pass, named after the pass, holding the 1 s mean; empty without timestamp queries
    /// and for a pass the window did not time.
    #[test]
    fn ren_051_stats_file_has_a_gpu_time_column_per_pass() {
        let names: Vec<String> = cs_render::timing::GPU_PASS_NAMES
            .iter()
            .map(|name| format!("render_gpu_{}_ms", name.replace(' ', "").to_lowercase()))
            .collect();
        let start = COLUMNS
            .iter()
            .position(|column| *column == "render_sorted_primitives_dropped")
            .unwrap()
            + 1;
        assert_eq!(&COLUMNS[start..start + names.len()], names.as_slice());
        let mut times: cs_render::timing::GpuPassTimes = [None; cs_render::timing::GPU_PASSES];
        times[0] = Some(0.125);
        times[10] = Some(2.5);
        let snapshot = StatsSnapshot {
            gpu_passes: Some(times),
            ..StatsSnapshot::default()
        };
        let timed = line(3, &snapshot);
        let cells: Vec<&str> = timed.split(',').collect();
        assert_eq!(cells.len(), COLUMNS.len(), "{timed}");
        let cell = |name: &str| cells[COLUMNS.iter().position(|column| *column == name).unwrap()];
        assert_eq!(cell("render_gpu_sky_ms"), "0.125000");
        assert_eq!(cell("render_gpu_terrain_ms"), "");
        assert_eq!(cell("render_gpu_display_ms"), "2.500000");
        let absent = line(3, &StatsSnapshot::default());
        let cells: Vec<&str> = absent.split(',').collect();
        assert!(
            cells[start..start + names.len()]
                .iter()
                .all(|cell| cell.is_empty()),
            "{absent}"
        );
    }

    /// A stall writes one line for the second reached; no burst of lines for the seconds it skipped.
    #[test]
    fn eng_122_a_stall_writes_one_line_for_the_second_reached() {
        let pool = pool();
        let sink = Sink::default();
        let reader = sink.clone();
        let mut file = StatsFile::with_sink(move || Ok(sink), "memory".into(), &pool.sender());
        let snapshot = window(1, 5_000.0);
        for now in [0.0, 0.5, 5.5, 5.75, 6.0] {
            file.record(now, &snapshot);
        }
        assert!(file.finish_within(PATIENCE));
        let seconds: Vec<String> = reader
            .text()
            .lines()
            .skip(1)
            .map(|line| line.split(',').next().unwrap().to_owned())
            .collect();
        assert_eq!(seconds, ["5", "6"]);
    }

    /// A path that cannot be created, or a write that fails later, logs one error and stops the file; the frame
    /// side keeps recording without blocking or panicking.
    #[test]
    fn eng_122_an_unwritable_stats_file_logs_once_and_the_client_keeps_running() {
        let errors = Arc::new(AtomicUsize::new(0));
        let dispatch = tracing::Dispatch::new(Errors(Arc::clone(&errors)));
        tracing::dispatcher::with_default(&dispatch, || {
            let pool = pool();
            let folder = tempfile::tempdir().unwrap();
            let mut file = StatsFile::create(folder.path().join("missing").join("stats.csv"), &pool.sender());
            let snapshot = window(60, 16.0);
            for frame in 0..400u32 {
                file.record(f64::from(frame) * 0.05, &snapshot);
            }
            assert!(file.finish_within(PATIENCE));
            assert_eq!(errors.load(Ordering::SeqCst), 1);
            assert!(!folder.path().join("missing").exists());

            // The header and two lines are written; the third line's write fails, and nothing is written after it.
            let sink = Sink {
                fail_after: Some(6),
                ..Sink::default()
            };
            let reader = sink.clone();
            let mut file = StatsFile::with_sink(move || Ok(sink), "memory".into(), &pool.sender());
            let mut now = 0.0;
            while now < 20.0 || file.is_writing() {
                file.record(now, &snapshot);
                now += 0.25;
                if now > 60.0 {
                    break;
                }
                // Give the writer time to fail, as frames do.
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert!(
                !file.is_writing(),
                "lines were still queued after the write failed"
            );
            assert!(file.finish_within(PATIENCE));
            assert_eq!(errors.load(Ordering::SeqCst), 2);
            assert_eq!(reader.text().lines().count(), 3);
            assert_eq!(reader.writes.load(Ordering::SeqCst), 7);
        });
    }

    /// ENG-040, ENG-042, ENG-122: the header and every line are written by jobs on the shared pool's
    /// `cs-worker-<n>` threads; the statistics file starts no `cs-stats` thread of its own.
    #[test]
    fn eng_040_stats_lines_are_written_on_the_pool_without_a_thread_of_their_own() {
        #[derive(Clone, Default)]
        struct Threads(Arc<Mutex<Vec<String>>>);

        impl Write for Threads {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                let name = std::thread::current().name().unwrap_or_default().to_owned();
                self.0.lock().unwrap().push(name);
                Ok(buf.len())
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let pool = pool();
        let sink = Threads::default();
        let seen = sink.clone();
        let mut file = StatsFile::with_sink(move || Ok(sink), "memory".into(), &pool.sender());
        let snapshot = window(60, 16.0);
        for frame in 0..=12u32 {
            file.record(f64::from(frame) * 0.25, &snapshot);
        }
        // While the file is open and lines are queued, no thread of the file's own runs.
        let threads = crate::tasks::thread_names();
        assert!(!threads.iter().any(|name| name == "cs-stats"), "{threads:?}");
        assert!(file.finish_within(PATIENCE));
        let names = seen.0.lock().unwrap().clone();
        // The header and three lines, each its text and its line end.
        assert_eq!(names.len(), 8, "{names:?}");
        for name in names {
            assert!(name.starts_with("cs-worker-"), "{name}");
        }
    }

    /// ENG-131: a job already writing when the pool quits writes the lines queued behind it within the quit's
    /// limit; lines whose job had not started are cancelled with it and reported as unwritten.
    #[test]
    fn eng_131_lines_queued_at_quit_are_written_by_the_running_job_and_the_rest_are_counted() {
        use cs_engine::tasks::{Next, Stage, Task};

        /// A sink whose first write waits until the test lets it go.
        struct Gate {
            sink: Sink,
            started: Option<mpsc::Sender<()>>,
            release: mpsc::Receiver<()>,
        }

        impl Write for Gate {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                if let Some(started) = self.started.take() {
                    let _ = started.send(());
                    let _ = self.release.recv_timeout(PATIENCE);
                }
                self.sink.write(buf)
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let snapshot = window(60, 16.0);
        let record = |file: &mut StatsFile| {
            for frame in 0..=12u32 {
                file.record(f64::from(frame) * 0.25, &snapshot);
            }
        };

        // The job is running, held in the header's write, with three lines queued behind it when the pool quits.
        let pool = TaskPool::start(&PoolConfig::new(1, 65_536, 512).unwrap()).unwrap();
        let sink = Sink::default();
        let reader = sink.clone();
        let (started, running) = mpsc::channel();
        let (release, held) = mpsc::channel();
        let gate = Gate {
            sink,
            started: Some(started),
            release: held,
        };
        let mut file = StatsFile::with_sink(move || Ok(gate), "memory".into(), &pool.sender());
        running.recv_timeout(PATIENCE).unwrap();
        record(&mut file);
        assert_eq!(file.unwritten(), 3);
        let letting_go = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            let _ = release.send(());
        });
        let quitting = std::time::Instant::now();
        drop(pool);
        assert!(quitting.elapsed() < QUIT_GRACE + Duration::from_millis(500));
        letting_go.join().unwrap();
        assert_eq!(reader.text().lines().count(), 4, "{}", reader.text());
        assert_eq!(file.unwritten(), 0);

        // The job is queued behind another task when the pool quits: it is cancelled, and its lines are counted.
        let pool = TaskPool::start(&PoolConfig::new(1, 65_536, 512).unwrap()).unwrap();
        let (busy, blocked) = mpsc::channel();
        let (unblock, wait) = mpsc::channel::<()>();
        let blocker = Stage::new(move || {
            let _ = busy.send(());
            let _ = wait.recv_timeout(Duration::from_millis(200));
            Next::done(())
        });
        pool.submit(Task::new(OWNER, TaskClass::Blocking, "blocker", blocker))
            .unwrap();
        blocked.recv_timeout(PATIENCE).unwrap();
        let sink = Sink::default();
        let reader = sink.clone();
        let mut file = StatsFile::with_sink(move || Ok(sink), "memory".into(), &pool.sender());
        record(&mut file);
        drop(pool);
        drop(unblock);
        assert_eq!(reader.text(), "");
        assert_eq!(file.unwritten(), 3);
    }
}
