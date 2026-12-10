//! Viewer statistics snapshots and ENG-122 CSV recording.

use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use cs_engine::assets::{Assets, Result};
use cs_engine::scene::WorldScene;
use cs_render::passes::FrameStats;
use cs_render::resources::CacheCounts;
use cs_render::timing::{FrameTime, PassTime};

#[derive(Debug)]
pub struct Sample {
    pub frame_ms: f64,
    pub render: FrameStats,
    cpu_ms: Option<f64>,
    gpu_ms: Option<f64>,
    passes: Vec<PassTime>,
}

impl Sample {
    pub fn windowed(ms: f64, render: FrameStats) -> Self {
        Self {
            frame_ms: ms,
            render,
            cpu_ms: None,
            gpu_ms: None,
            passes: Vec::new(),
        }
    }

    pub fn timed(frame: &FrameTime, render: FrameStats) -> Self {
        Self {
            frame_ms: frame.frame_ms,
            render,
            cpu_ms: Some(frame.cpu_ms),
            gpu_ms: frame.gpu_ms,
            passes: frame.passes.clone(),
        }
    }
}

pub struct Gauges {
    gpu_allocated: Option<u64>,
    process_resident: Option<u64>,
    mesh: CacheCounts,
    texture: CacheCounts,
    /// Bytes waiting to upload, textures and meshes together (ENG-121, Q-1653).
    upload_pending: usize,
    entities: usize,
    effects: Option<(usize, u64)>,
    audio: Option<(usize, u64)>,
}

impl Gauges {
    pub fn add_character_effects(&mut self, count: usize) {
        if let Some((live, _)) = &mut self.effects {
            *live += count;
        }
    }

    pub fn windowed(mut self) -> Self {
        self.effects = Some(self.effects.unwrap_or_default());
        self.audio = Some(self.audio.unwrap_or_default());
        self
    }

    pub fn read(assets: &Assets, world: Option<&WorldScene>, entities: usize) -> Self {
        Self {
            gpu_allocated: assets
                .gpu
                .device()
                .generate_allocator_report()
                .map(|report| report.total_allocated_bytes),
            process_resident: process_resident_bytes(),
            mesh: assets.mesh_counts(),
            texture: assets.texture_counts(),
            upload_pending: assets.upload_pending_bytes(),
            entities,
            effects: world.map(WorldScene::effect_counts),
            audio: world.and_then(WorldScene::voice_counts),
        }
    }
}

fn process_resident_bytes() -> Option<u64> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    std::fs::read_to_string("/proc/self/status")
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?
        .split_whitespace()
        .next()?
        .parse::<u64>()
        .ok()?
        .checked_mul(1024)
}

pub fn percentile(sorted: &[f64], percent: usize) -> Option<f64> {
    sorted
        .get((sorted.len() * percent).div_ceil(100).saturating_sub(1))
        .copied()
}

#[derive(Debug, Default)]
pub struct Window {
    samples: VecDeque<(Duration, Sample)>,
    refreshed: Option<Duration>,
    short: Summary,
    long: Summary,
}

impl Window {
    pub fn push(&mut self, elapsed: Duration, sample: Sample) {
        self.samples.push_back((elapsed, sample));
        let from = elapsed.saturating_sub(Duration::from_secs(10));
        while self.samples.front().is_some_and(|(time, _)| *time < from) {
            self.samples.pop_front();
        }
        if self
            .refreshed
            .is_none_or(|time| elapsed.saturating_sub(time) >= Duration::from_secs(1))
        {
            self.refreshed = Some(elapsed);
            let from = elapsed.saturating_sub(Duration::from_secs(1));
            self.short = Summary::new(
                self.samples
                    .iter()
                    .filter(|(time, _)| *time >= from)
                    .map(|(_, sample)| sample),
            );
            self.long = Summary::new(self.samples.iter().map(|(_, sample)| sample));
        }
    }

    pub fn draw(&self, context: &egui::Context, level: u8) {
        let short = &self.short;
        egui::Window::new("Statistics")
            .default_pos(egui::pos2(285.0, 8.0))
            .show(context, |ui| {
                ui.label(format!("{} FPS · {:.2} ms mean", short.frames, short.mean));
                if level >= 2 {
                    let long = &self.long;
                    ui.label(format!(
                        "10 s · {:.2} ms mean · {:.2} ms p99 · {:.2} ms max",
                        long.mean, long.p99, long.max
                    ));
                    if let Some((_, last)) = self.samples.back() {
                        let [lod0, lod1, lod2, lod3] = last.render.characters_by_lod;
                        ui.label(format!(
                            "{} draws · {} triangles",
                            last.render.draw_calls, last.render.triangles
                        ));
                        ui.label(format!("{} characters", lod0 + lod1 + lod2 + lod3));
                        if level == 3 {
                            ui.label(format!(
                                "Characters by LOD   0 {lod0}   1 {lod1}   2 {lod2}   3 {lod3}"
                            ));
                            ui.label(format!(
                                "Sorted primitives dropped   {}",
                                last.render.sorted_primitives_dropped
                            ));
                        }
                    }
                }
            });
    }
}

#[derive(Debug, Default)]
struct Summary {
    frames: usize,
    last: f64,
    mean: f64,
    p99: f64,
    max: f64,
}

impl Summary {
    fn new<'a>(samples: impl Iterator<Item = &'a Sample>) -> Self {
        let mut times: Vec<_> = samples.map(|sample| sample.frame_ms).collect();
        let Some(&last) = times.last() else {
            return Self::default();
        };
        let frames = times.len();
        let mean = times.iter().sum::<f64>() / frames as f64;
        times.sort_unstable_by(f64::total_cmp);
        Self {
            frames,
            last,
            mean,
            p99: percentile(&times, 99).unwrap_or_default(),
            max: times.last().copied().unwrap_or_default(),
        }
    }
}

#[derive(Debug)]
pub struct Csv {
    path: PathBuf,
    out: BufWriter<File>,
    columns: Vec<String>,
    second: u64,
    samples: Vec<Sample>,
}

impl Csv {
    pub fn open(path: &Path) -> Result<Self> {
        let file = File::create(path).map_err(|error| format!("statistics {}: {error}", path.display()))?;
        Ok(Self {
            path: path.to_owned(),
            out: BufWriter::new(file),
            columns: Vec::new(),
            second: 1,
            samples: Vec::new(),
        })
    }

    /// Assign each frame to the second in which it began and publish complete windows only.
    pub fn record(
        &mut self,
        start: Duration,
        end: Duration,
        sample: Sample,
        gauges: impl FnOnce() -> Gauges,
    ) -> Result<()> {
        let read = self.columns.is_empty() || end.as_secs() >= self.second;
        let gauges = read.then(gauges);
        if self.columns.is_empty()
            && let Some(gauges) = &gauges
        {
            let fields = fields(std::slice::from_ref(&sample), gauges);
            self.columns = fields.into_keys().collect();
            self.write_line(&format!("second,{}", self.columns.join(",")))?;
        }
        if let Some(gauges) = &gauges {
            self.publish_through(start.as_secs(), gauges)?;
        }
        self.samples.push(sample);
        if let Some(gauges) = &gauges {
            self.publish_through(end.as_secs(), gauges)?;
        }
        Ok(())
    }

    pub fn publish_through(&mut self, second: u64, gauges: &Gauges) -> Result<()> {
        while self.second <= second {
            let values = fields(&self.samples, gauges);
            let row = self
                .columns
                .iter()
                .map(|name| values.get(name).map_or("", String::as_str))
                .collect::<Vec<_>>();
            self.write_line(&format!("{},{}", self.second, row.join(",")))?;
            self.samples.clear();
            self.second += 1;
        }
        Ok(())
    }

    fn write_line(&mut self, line: &str) -> Result<()> {
        let result = writeln!(self.out, "{line}").and_then(|()| self.out.flush());
        result.map_err(|error| format!("statistics {}: {error}", self.path.display()).into())
    }
}

fn fields(samples: &[Sample], gauges: &Gauges) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    let summary = Summary::new(samples.iter());
    values.insert("frame_fps".into(), summary.frames.to_string());
    values.insert("frame_last_ms".into(), format!("{:.6}", summary.last));
    values.insert("frame_mean_ms".into(), format!("{:.6}", summary.mean));
    values.insert("frame_p99_ms".into(), format!("{:.6}", summary.p99));
    values.insert("frame_max_ms".into(), format!("{:.6}", summary.max));
    let mut timings = BTreeMap::new();
    let mut add_time = |prefix, name, time: f64| {
        let (total, count) = timings.entry((prefix, name)).or_insert((0.0, 0usize));
        *total += time;
        *count += 1;
    };
    for sample in samples {
        if let Some(ms) = sample.cpu_ms {
            add_time("frame_cpu", "", ms);
        }
        if let Some(ms) = sample.gpu_ms {
            add_time("render_gpu", "", ms);
        }
        for pass in &sample.passes {
            add_time("frame_cpu", pass.name, pass.cpu_ms);
            if let Some(ms) = pass.gpu_ms {
                add_time("render_gpu", pass.name, ms);
            }
        }
    }
    for ((prefix, name), (total, count)) in timings {
        let key = if name.is_empty() {
            format!("{prefix}_ms")
        } else {
            format!("{prefix}_{}_ms", name.to_ascii_lowercase())
        };
        values.insert(key, format!("{:.6}", total / count as f64));
    }
    if let Some(last) = samples.last() {
        let render = last.render;
        values.insert("render_draw_calls".into(), render.draw_calls.to_string());
        values.insert("render_triangles".into(), render.triangles.to_string());
        values.insert(
            "render_sorted_primitives_dropped".into(),
            render.sorted_primitives_dropped.to_string(),
        );
        for (lod, count) in render.characters_by_lod.into_iter().enumerate() {
            values.insert(format!("render_characters_lod{lod}"), count.to_string());
        }
        values.insert(
            "entities_drawn".into(),
            render.characters_by_lod.iter().sum::<usize>().to_string(),
        );
    }
    values.insert(
        "render_upload_pending_bytes".into(),
        gauges.upload_pending.to_string(),
    );
    if let Some(bytes) = gauges.gpu_allocated {
        values.insert("memory_gpu_allocated_bytes".into(), bytes.to_string());
    }
    if let Some(bytes) = gauges.process_resident {
        values.insert("memory_process_resident_bytes".into(), bytes.to_string());
    }
    for (kind, cache) in [("mesh", gauges.mesh), ("texture", gauges.texture)] {
        for (state, count) in [
            ("loading", cache.loading),
            ("ready", cache.ready),
            ("failed", cache.failed),
        ] {
            values.insert(format!("assets_{kind}_{state}"), count.to_string());
        }
    }
    values.insert("entities_store_size".into(), gauges.entities.to_string());
    if let Some((live, refused)) = gauges.effects {
        values.insert("effects_live_instances".into(), live.to_string());
        values.insert("effects_refused".into(), refused.to_string());
    }
    if let Some((playing, stolen)) = gauges.audio {
        values.insert("audio_playing_voices".into(), playing.to_string());
        values.insert("audio_stolen_voices".into(), stolen.to_string());
    }
    values
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gauges() -> Gauges {
        Gauges {
            gpu_allocated: Some(4096),
            process_resident: None,
            mesh: CacheCounts {
                loading: 1,
                ready: 2,
                failed: 0,
            },
            texture: CacheCounts::default(),
            upload_pending: 7,
            entities: 3,
            effects: None,
            audio: None,
        }
    }

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    /// The CSV's rows as column name to value, after checking that every row has every column.
    fn rows(path: &Path) -> Vec<BTreeMap<String, String>> {
        let text = std::fs::read_to_string(path).unwrap();
        let mut lines = text.lines();
        let header: Vec<_> = lines.next().unwrap().split(',').collect();
        assert_eq!(header[0], "second");
        lines
            .map(|line| {
                let values: Vec<_> = line.split(',').collect();
                assert_eq!(values.len(), header.len(), "{line}");
                header
                    .iter()
                    .zip(values)
                    .map(|(name, value)| ((*name).to_owned(), value.to_owned()))
                    .collect()
            })
            .collect()
    }

    #[test]
    fn eng_122_stats_file_writes_one_line_per_second_for_the_frames_begun_in_it() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("stats.csv");
        let mut csv = Csv::open(&path).unwrap();
        let mut reads = 0;
        // (start, end, frame time); the third frame ends in second 1 but began in second 0, and
        // the fourth runs from second 1 into second 3, leaving second 2 with no frames.
        for (start, end, frame_ms) in [
            (0, 400, 10.0),
            (400, 900, 20.0),
            (900, 1200, 30.0),
            (1200, 3100, 40.0),
            (3100, 3150, 50.0),
        ] {
            let render = FrameStats {
                draw_calls: frame_ms as usize,
                ..FrameStats::default()
            };
            csv.record(ms(start), ms(end), Sample::windowed(frame_ms, render), || {
                reads += 1;
                gauges()
            })
            .unwrap();
        }
        // Gauges are read for the header and when a second completes, not every frame.
        assert_eq!(reads, 3);

        let rows = rows(&path);
        let column = |name: &str| rows.iter().map(|row| row[name].as_str()).collect::<Vec<_>>();
        // The last second is still open, so it is not written yet.
        assert_eq!(column("second"), ["1", "2", "3"]);
        assert_eq!(column("frame_fps"), ["3", "1", "0"]);
        assert_eq!(column("frame_mean_ms"), ["20.000000", "40.000000", "0.000000"]);
        assert_eq!(column("frame_last_ms"), ["30.000000", "40.000000", "0.000000"]);
        assert_eq!(column("frame_max_ms"), ["30.000000", "40.000000", "0.000000"]);
        assert_eq!(column("render_draw_calls"), ["30", "40", ""]);
        assert_eq!(column("memory_gpu_allocated_bytes"), ["4096"; 3]);
        assert_eq!(column("assets_mesh_ready"), ["2"; 3]);
        assert_eq!(column("entities_store_size"), ["3"; 3]);
        assert_eq!(column("render_upload_pending_bytes"), ["7"; 3]);
        assert!(!rows[0].contains_key("memory_process_resident_bytes"));
    }

    #[test]
    fn ren_051_stats_file_has_cpu_and_gpu_time_per_pass() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("stats.csv");
        let mut csv = Csv::open(&path).unwrap();
        let frame = |terrain: f64, display: f64| FrameTime {
            passes: vec![
                PassTime {
                    name: "Terrain",
                    cpu_ms: terrain,
                    gpu_ms: Some(terrain / 2.0),
                },
                // A device without in-pass timestamps measures this pass on the CPU only.
                PassTime {
                    name: "Display",
                    cpu_ms: display,
                    gpu_ms: None,
                },
            ],
            skinned_instances: 0,
            cpu_ms: terrain + display,
            frame_ms: 2.0 * (terrain + display),
            gpu_ms: Some(terrain),
        };
        for (start, end, time) in [(0, 500, frame(1.0, 0.25)), (500, 1000, frame(3.0, 0.75))] {
            let sample = Sample::timed(&time, FrameStats::default());
            csv.record(ms(start), ms(end), sample, gauges).unwrap();
        }
        let rows = rows(&path);
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        for (name, value) in [
            ("frame_cpu_ms", "2.500000"),
            ("render_gpu_ms", "2.000000"),
            ("frame_cpu_terrain_ms", "2.000000"),
            ("render_gpu_terrain_ms", "1.000000"),
            ("frame_cpu_display_ms", "0.500000"),
            ("frame_mean_ms", "5.000000"),
        ] {
            assert_eq!(row[name], value, "{name}");
        }
        assert!(!row.contains_key("render_gpu_display_ms"));
    }

    #[test]
    fn eng_122_overlay_summarises_the_last_second_and_the_last_ten_seconds() {
        let mut window = Window::default();
        let frame = |ms: f64| Sample::windowed(ms, FrameStats::default());
        // Ten frames a second for twelve seconds, 10 ms each, then one slow 100 ms frame.
        for tick in 0..120u64 {
            window.push(ms(tick * 100), frame(10.0));
        }
        window.push(ms(12_000), frame(100.0));
        // The summaries were refreshed with the slow frame: the last second holds 11 frames
        // (11 s to 12 s), the last ten seconds 101 (2 s to 12 s); older frames are dropped.
        assert_eq!(window.short.frames, 11);
        assert_eq!(window.long.frames, 101);
        assert_eq!(window.samples.len(), 101);
        assert_eq!(window.short.last, 100.0);
        assert_eq!(window.short.max, 100.0);
        assert!(
            (window.short.mean - 200.0 / 11.0).abs() < 1e-9,
            "{}",
            window.short.mean
        );
        assert_eq!(window.long.p99, 10.0);
        // Within the same second the summaries are not recomputed.
        window.push(ms(12_500), frame(500.0));
        assert_eq!(window.short.max, 100.0);
        window.push(ms(13_000), frame(1.0));
        assert_eq!(window.short.max, 500.0);
        assert_eq!(window.short.frames, 3);

        let mut gauges = Gauges {
            process_resident: process_resident_bytes(),
            ..gauges()
        };
        // Character effects count only once the world's effects are being counted.
        gauges.add_character_effects(4);
        assert_eq!(gauges.effects, None);
        let mut gauges = gauges.windowed();
        gauges.add_character_effects(4);
        let values = fields(&[frame(16.0)], &gauges);
        assert_eq!(values["effects_live_instances"], "4");
        assert_eq!(values["effects_refused"], "0");
        assert_eq!(values["audio_playing_voices"], "0");
        if cfg!(target_os = "linux") {
            let resident: u64 = values["memory_process_resident_bytes"].parse().unwrap();
            assert!(resident > 0);
        }
    }
}
