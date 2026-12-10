//! Headless REN-050/051 fly-through measurements.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cs_engine::assets::{Assets, Result, RuntimeProfile};
use cs_engine::scene::camera::Camera;
use cs_engine::scene::character::{Character, CharacterAction};
use cs_engine::scene::{
    BenchFrame, CLEAR, CpuStage, CpuTimings, Object, Preview, WorldEntry, WorldFrame, WorldScene, camera_at,
    zones_for_release,
};
use cs_formats::character::{Clip, ClipTable, EventKind};
use cs_pack_core::Resolver;
use cs_platform::diagnostics::{DiagnosticsConfig, DiagnosticsReport};
use cs_platform::window::PixelSize;
use cs_render::shading::CameraSettings;
use cs_render::timing::{FrameTime, FrameTimer};
use cs_render::{GpuDevice, OffscreenTarget, RenderSettings};
use cs_world::animation::{Action, ActionBindings, CharacterKind};

use crate::args::{Bench, CrowdMode};
use crate::fly_through::{STEP, camera_for_frame};

pub(crate) const WARM_UP: Duration = Duration::from_secs(10);
pub(crate) const RUN_TIME: Duration = Duration::from_secs(60);
const CROWD_SEED: u64 = 0x39d0_7f13_4a62_c85b;

pub fn run(
    bench: Bench,
    stats_path: Option<&Path>,
    resolver: Arc<Resolver>,
    profile: RuntimeProfile,
    settings: RenderSettings,
) -> Result<()> {
    let zones = zones_for_release(&resolver, &profile)?.ok_or("release has no zones table")?;
    let row = zones
        .get(bench.zone)
        .ok_or_else(|| format!("unknown zone ID {}", bench.zone))?;
    let lens = CameraSettings::from_profile(&profile.profile);
    let options = settings.render_options(profile.render);
    let gpu = GpuDevice::headless()?;
    let info = gpu.adapter().get_info();
    let mut assets = Assets::new(gpu.clone(), resolver, profile, &settings)?;
    let mut output = OffscreenTarget::with_device(&gpu, bench.size, options)?;
    let mut camera = Camera::default();
    let mut world = None;
    WorldScene::enter(
        &mut world,
        &zones,
        row.id,
        &mut assets,
        &mut camera,
        WorldEntry {
            options,
            size: bench.size,
            preserve_camera: false,
            capture: None,
            objects: &[],
        },
    )?;
    let mut world = world.ok_or("no prepared zone")?;
    world.choose_fly_through_weather()?;

    let (mut objects, source) = match &bench.crowd {
        Some((count, id)) => {
            let (objects, source) = Character::load_benchmark_crowd(&mut assets, id, usize::from(*count))?;
            (objects, Some(source))
        }
        None => (Vec::new(), None),
    };
    let mut playback = None;
    let mut representative = None;
    if let Some(source) = &source {
        match bench.crowd_mode {
            CrowdMode::Representative => {
                representative = Some(RepresentativeCrowd::new(&mut assets, &mut objects)?);
            }
            CrowdMode::Identical => playback = Some(source.benchmark_playback()?),
        }
    }
    let count = objects.len();
    let max_distance = match objects.first().map(|object| &object.preview) {
        Some(Preview::Character(character)) => character.benchmark_draw_distance(&assets, lens.fov_y),
        _ => f32::INFINITY,
    };
    let machine = DiagnosticsReport::collect(&DiagnosticsConfig {
        enumerate_gpu: false,
        ..DiagnosticsConfig::default()
    })
    .system;
    println!(
        "benchmark zone {} {} ({}x{}, {count} characters)",
        row.id, row.zone, bench.size.width, bench.size.height
    );
    if let Some(crowd) = &representative {
        println!("crowd: representative (clips: {})", crowd.clips.join(", "));
    } else if playback.is_some() {
        println!("crowd: identical");
    } else {
        println!("crowd: none");
    }
    println!(
        "adapter: {} ({:?}, {:?}; {} {})",
        info.name, info.backend, info.device_type, info.driver, info.driver_info
    );
    println!(
        "platform: {} ({}), {} ({} logical CPUs), {} MiB RAM",
        machine.os,
        machine.arch,
        machine.cpu_brand,
        machine.logical_cores,
        machine.total_memory_bytes / (1024 * 1024)
    );
    println!("provisional pending reference-hardware confirmation");

    let mut timer = FrameTimer::new(&gpu);
    let mut stats = stats_path.map(crate::stats::Csv::open).transpose()?;
    let mut render =
        |world: &mut WorldScene, path: PathPosition, measured: Option<Instant>| -> Result<(FrameTime, u32)> {
            let start = measured.map(|time| time.elapsed());
            timer.begin();
            let cpu = CpuTimings::new(representative.is_some());
            let span = CpuStage::CameraCrowd.start(Some(&cpu));
            let mut camera = match path {
                PathPosition::Frame { index, frames } => camera_for_frame(world, index, frames)?,
                PathPosition::Progress(progress) => {
                    let low = progress >= 0.5;
                    camera_at(world.terrain(), 2.0 * progress - f64::from(u8::from(low)), low)?
                }
            };
            place_characters(
                &mut objects,
                &camera,
                lens,
                bench.size,
                world.view_far_after(STEP),
                max_distance,
            );
            drop(span);
            if let Some(crowd) = &mut representative {
                let _span = CpuStage::Animation.start(Some(&cpu));
                crowd.advance(&mut assets, &mut objects)?;
            }
            let pose = if let Some(playback) = &mut playback {
                let _span = CpuStage::Animation.start(Some(&cpu));
                Some(playback.advance(STEP)?)
            } else {
                None
            };
            let prepared = world.prepare_with(
                bench.size,
                &assets,
                &mut camera,
                STEP,
                WorldFrame {
                    objects: &mut objects,
                    bench: Some(BenchFrame {
                        timer: &mut timer,
                        cpu: &cpu,
                        pose,
                    }),
                    ..WorldFrame::default()
                },
            )?;
            let counts = prepared.stats();
            let span = CpuStage::FrameSubmit.start(Some(&cpu));
            let submission = output.render_timed(CLEAR, |pass| prepared.present(pass), Some(&mut timer))?;
            drop(span);
            let mut frame = timer.finish(submission)?;
            frame.passes.extend(cpu.passes());
            if let (Some(file), Some(clock), Some(start)) = (&mut stats, measured, start) {
                let sample = crate::stats::Sample::timed(&frame, counts);
                file.record(start, clock.elapsed().min(RUN_TIME), sample, || {
                    crate::stats::Gauges::read(&assets, Some(world), count)
                })?;
            }
            Ok((frame, cpu.skinned()))
        };

    let mut report = Report::default();
    if let Some(frames) = bench.frames {
        render(&mut world, PathPosition::Frame { index: 0, frames }, None)?;
        for index in 0..frames {
            let (sample, instances) = render(&mut world, PathPosition::Frame { index, frames }, None)
                .map_err(|error| format!("benchmark frame {}: {error}", index + 1))?;
            report.push(sample, instances);
        }
    } else {
        let start = Instant::now();
        while start.elapsed() < WARM_UP {
            render(
                &mut world,
                PathPosition::Progress(start.elapsed().div_duration_f64(WARM_UP)),
                None,
            )?;
        }
        let start = Instant::now();
        while start.elapsed() < RUN_TIME {
            let path = PathPosition::Progress(start.elapsed().div_duration_f64(RUN_TIME));
            let (sample, instances) = render(&mut world, path, Some(start))?;
            report.push(sample, instances);
        }
    }
    if let Some(csv) = &mut stats {
        csv.publish_through(
            RUN_TIME.as_secs(),
            &crate::stats::Gauges::read(&assets, Some(&world), count),
        )?;
    }
    report.print();
    Ok(())
}

struct RepresentativeCrowd {
    phases: Vec<CrowdPhase>,
    elapsed: Duration,
    clips: Vec<String>,
}

impl RepresentativeCrowd {
    fn new(assets: &mut Assets, objects: &mut [Object]) -> Result<Self> {
        let Some(Preview::Character(first)) = objects.first().map(|object| &object.preview) else {
            return Err("representative crowd requires a character".into());
        };
        let table = first.clips();
        let bindings = ActionBindings::from_profile(&assets.profile.profile)?;
        let clips = crowd_clips(table, &bindings);
        if clips.is_empty() {
            return Err("representative crowd requires a moving animation clip".into());
        }
        let count = objects.len();
        let names = clips
            .iter()
            .take(count)
            .map(|(_, clip)| clip.name.clone())
            .collect();
        let mut seed = CROWD_SEED;
        let (indices, phases): (Vec<_>, Vec<_>) = clips
            .iter()
            .cycle()
            .take(count)
            .enumerate()
            .map(|(i, (index, clip))| (*index, CrowdPhase::new(clip, i, count, &mut seed)))
            .unzip();
        for (object, index) in objects.iter_mut().zip(indices) {
            if let Preview::Character(character) = &mut object.preview {
                character.apply(assets, CharacterAction::Clip(index))?;
            }
        }
        Ok(Self {
            phases,
            elapsed: Duration::ZERO,
            clips: names,
        })
    }

    fn advance(&mut self, assets: &mut Assets, objects: &mut [Object]) -> Result<()> {
        self.elapsed += STEP;
        for (object, phase) in objects.iter_mut().zip(&self.phases) {
            if let Preview::Character(character) = &mut object.preview {
                character.apply(assets, CharacterAction::Scrub(phase.frame(self.elapsed)))?;
            }
        }
        Ok(())
    }
}

fn crowd_clips<'a>(table: &'a ClipTable, bindings: &ActionBindings) -> Vec<(usize, &'a Clip)> {
    let moving = |clip: &Clip| clip.end > clip.start && clip.rate > 0.0;
    let available = || table.clips().iter().enumerate().filter(|(_, clip)| moving(clip));
    let mut selected = Vec::new();
    for name in ["idle", "walk", "run", "attack"] {
        let named = available().find(|(_, clip)| clip.name.eq_ignore_ascii_case(name));
        let bound = || {
            [CharacterKind::Player, CharacterKind::Npc]
                .into_iter()
                .find_map(|kind| {
                    // Look up the action without substituting the profile's fallback action.
                    let action = Action {
                        kind,
                        name,
                        weapon: None,
                        variant: 0,
                    };
                    let index = bindings.lookup(table, action, true).ok().flatten()?;
                    table
                        .get(index)
                        .filter(|clip| moving(clip))
                        .map(|clip| (index, clip))
                })
        };
        let attack = || {
            (name == "attack")
                .then(|| {
                    available().find(|(_, clip)| {
                        clip.events
                            .iter()
                            .any(|event| matches!(event.kind, EventKind::Hit0 | EventKind::Hit1))
                    })
                })
                .flatten()
        };
        if let Some((index, clip)) = named.or_else(bound).or_else(attack)
            && !selected.iter().any(|&(existing, _)| existing == index)
        {
            selected.push((index, clip));
        }
    }
    if selected.is_empty() {
        selected.extend(available().next());
    }
    selected
}

struct CrowdPhase {
    start: f64,
    length: f64,
    rate: f64,
    offset: f64,
}

impl CrowdPhase {
    fn new(clip: &Clip, index: usize, count: usize, seed: &mut u64) -> Self {
        *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let jitter = (*seed >> 32) as f64 / 4_294_967_296.0;
        Self {
            start: f64::from(clip.start),
            length: f64::from(clip.end) - f64::from(clip.start),
            rate: f64::from(clip.rate),
            // Jitter inside disjoint phase intervals to keep offsets separated within a clip.
            offset: (index as f64 + 0.25 + 0.5 * jitter) / count as f64,
        }
    }

    fn frame(&self, elapsed: Duration) -> f32 {
        // Loop the clip's time span without a synchronized hold or blend at the boundary.
        let distance = elapsed.as_secs_f64() * self.rate + self.offset * self.length;
        (self.start + distance.rem_euclid(self.length)) as f32
    }
}

enum PathPosition {
    Frame { index: u32, frames: u32 },
    Progress(f64),
}

fn place_characters(
    objects: &mut [Object],
    camera: &Camera,
    lens: CameraSettings,
    size: PixelSize,
    far: f32,
    max_distance: f32,
) {
    let Some(first) = objects.first() else { return };
    let bounds = first.preview.bounds();
    let half_height = (lens.fov_y * 0.5).tan();
    let half_width = half_height * size.width as f32 / size.height as f32;
    let columns = (objects.len() as f32 * half_width / half_height).sqrt().ceil() as usize;
    let rows = objects.len().div_ceil(columns);
    let spacing = (2.0 * bounds.radius()).max(0.5);
    let desired = ((columns as f32 * spacing) / half_width).max((rows as f32 * spacing) / half_height);
    // The corners are farther away than the central viewing ray, even before moving
    // the character's origin from the centre of its bounding box.
    let corner_ratio = (1.0 + 0.8_f32.powi(2) * (half_width * half_width + half_height * half_height)).sqrt();
    let limit = (max_distance * 0.99 - bounds.center().length()) / corner_ratio;
    let distance = desired
        .min(limit)
        .max(lens.near * 2.0 + bounds.radius())
        .min(far * 0.4);
    let horizontal = camera.right() * (distance * half_width * 0.8);
    let vertical = camera.up() * (distance * half_height * 0.8);
    let center = camera.eye() + camera.forward() * distance - bounds.center();
    for (index, object) in objects.iter_mut().enumerate() {
        let x = (2.0 * ((index % columns) as f32 + 0.5) / columns as f32) - 1.0;
        let y = (2.0 * ((index / columns) as f32 + 0.5) / rows as f32) - 1.0;
        object.placement.position = center + x * horizontal + y * vertical;
        object.placement.heading = camera.yaw + std::f32::consts::PI;
    }
}

#[derive(Default)]
struct Report {
    passes: Vec<(&'static str, Samples)>,
    total: Samples,
    completed: Vec<f64>,
    skinned: Option<(u32, u32)>,
    skinning_passes: Option<(u32, u32)>,
}

#[derive(Default)]
struct Samples {
    cpu: Vec<f64>,
    gpu: Vec<f64>,
}

impl Report {
    fn push(&mut self, frame: FrameTime, instances: u32) {
        if self.passes.is_empty() {
            self.passes
                .extend(frame.passes.iter().map(|pass| (pass.name, Samples::default())));
        }
        for ((_, series), pass) in self.passes.iter_mut().zip(frame.passes) {
            series.cpu.push(pass.cpu_ms);
            series.gpu.extend(pass.gpu_ms);
        }
        self.total.cpu.push(frame.cpu_ms);
        self.total.gpu.extend(frame.gpu_ms);
        self.completed.push(frame.frame_ms);
        record_range(&mut self.skinned, instances);
        record_range(&mut self.skinning_passes, frame.skinned_instances);
    }

    fn print(mut self) {
        println!("{} measured frames", self.completed.len());
        if let Some((min, max)) = self.skinned {
            println!("skinned instances per frame: {min}–{max}");
        }
        if let Some((min, max)) = self.skinning_passes {
            println!("skinning passes per frame: {min}–{max}");
        }
        println!(
            "{:<14} {:<5} {:>9} {:>9} {:>9} {:>9} {:>9}",
            "pass", "clock", "mean ms", "p50 ms", "p95 ms", "p99 ms", "max ms"
        );
        self.passes.push(("Total", self.total));
        for (name, mut series) in self.passes {
            // SkinSubmit measures the deferred compute recording and submission together.
            if name != "Skinning" {
                print_stats(name, "CPU", &mut series.cpu);
            }
            if series.gpu.len() == self.completed.len() {
                print_stats(name, "GPU", &mut series.gpu);
            }
        }
        print_stats("Total", "Wall", &mut self.completed);
    }
}

fn record_range(range: &mut Option<(u32, u32)>, count: u32) {
    *range = Some(range.map_or((count, count), |(min, max)| (min.min(count), max.max(count))));
}

fn print_stats(name: &str, clock: &str, samples: &mut [f64]) {
    if samples.is_empty() {
        return;
    }
    samples.sort_unstable_by(f64::total_cmp);
    let at = |percent: usize| {
        samples
            .get((samples.len() * percent).div_ceil(100).saturating_sub(1))
            .copied()
            .unwrap_or_default()
    };
    let mean = samples.iter().sum::<f64>() / samples.len() as f64;
    println!(
        "{name:<14} {clock:<5} {mean:9.3} {:9.3} {:9.3} {:9.3} {:9.3}",
        at(50),
        at(95),
        at(99),
        at(100)
    );
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn t_ren_05_crowd_samples_all_actions_at_distinct_frames() {
        let table = ClipTable::new(vec![
            Clip::new("run", 0.0, 30.0),
            Clip::new("attack", 30.0, 60.0),
            Clip::new("walk", 60.0, 90.0),
            Clip::new("idle", 90.0, 120.0),
            Clip::new("pose", 120.0, 120.0),
        ])
        .unwrap();
        let bindings = ActionBindings::default();
        let clips = crowd_clips(&table, &bindings);
        assert_eq!(
            clips
                .iter()
                .map(|(_, clip)| clip.name.as_str())
                .collect::<Vec<_>>(),
            ["idle", "walk", "run", "attack"]
        );
        let phases = || {
            let mut seed = CROWD_SEED;
            clips
                .iter()
                .cycle()
                .take(100)
                .enumerate()
                .map(|(index, (_, clip))| CrowdPhase::new(clip, index, 100, &mut seed))
                .collect::<Vec<_>>()
        };
        let first = phases();
        let second = phases();
        for index in 0..600 {
            let elapsed = STEP * index;
            let frames = |phases: &[CrowdPhase]| {
                phases
                    .iter()
                    .map(|phase| phase.frame(elapsed).to_bits())
                    .collect::<Vec<_>>()
            };
            let sampled = frames(&first);
            assert_eq!(sampled, frames(&second));
            assert_eq!(sampled.into_iter().collect::<HashSet<_>>().len(), 100);
        }
    }

    // REN-050, ZON-091: a fixed-count benchmark of a folder package's zone, with a crowd, the scripted fly-through
    // and the sound log all run without a window; an unknown zone is refused.
    #[cfg(feature = "gpu")]
    #[test]
    fn ren_050_fixed_count_benchmark_fly_through_and_sound_log_run_a_synthetic_zone() {
        use std::collections::BTreeMap;

        use cs_pack_core::Limits;
        use cs_platform::config::LoadOptions;

        use crate::args::FlyThrough;

        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("content");
        cs_testdata::generate(&folder).unwrap();
        let package = crate::package::open_folder(&folder, Limits::default()).unwrap();
        let config = crate::config::registry()
            .unwrap()
            .load_with_env(LoadOptions::default(), &BTreeMap::new(), &[])
            .unwrap();
        let settings = crate::config::ViewerSettings::from_config(&config)
            .unwrap()
            .render_settings();
        let profile = || RuntimeProfile::load(&package.resolver, &[]).unwrap();
        let resolver = || Arc::clone(&package.resolver);
        let bench = |zone, crowd| Bench {
            zone,
            size: PixelSize::new(64, 48),
            frames: Some(3),
            crowd,
            crowd_mode: CrowdMode::Identical,
        };

        // A fixed-count run measures without the clock (the CLI allows the statistics file only on a timed run).
        run(bench(1, None), None, resolver(), profile(), settings.clone()).unwrap();
        let crowd = Some((3, "characters/hero/hero.cschr".parse().unwrap()));
        run(bench(1, crowd), None, resolver(), profile(), settings.clone()).unwrap();
        let error = run(bench(65_535, None), None, resolver(), profile(), settings.clone()).unwrap_err();
        assert_eq!(error.to_string(), "unknown zone ID 65535");

        crate::fly_through::run(FlyThrough::Zone(1), 2, resolver(), profile(), settings.clone()).unwrap();
        let log = root.path().join("sounds.csv");
        crate::fly_through::sound_log(1, 3, Some(&log), resolver(), profile(), settings.clone()).unwrap();
        let text = std::fs::read_to_string(&log).unwrap();
        assert_eq!(text.lines().next(), Some("t,sound_id,voice_kind,x,y,z,gain,pan"));
        let error =
            crate::fly_through::sound_log(65_535, 1, None, resolver(), profile(), settings).unwrap_err();
        assert_eq!(error.to_string(), "unknown zone ID 65535");
    }
}
