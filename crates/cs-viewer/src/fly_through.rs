//! M2's headless world exit test, through the same stages as an interactive world.

use std::collections::BTreeSet;
use std::{fs::File, io, path::Path};

use cs_audio::VoiceKind;
use cs_engine::assets::{Assets, Result, RuntimeProfile};
use cs_engine::scene::CLEAR;
use cs_engine::scene::camera::Camera;
use cs_engine::scene::{WorldEntry, WorldScene, camera_at, zones_for_release};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cs_pack_core::Resolver;
use cs_platform::window::PixelSize;
use cs_render::{GpuDevice, OffscreenTarget, RenderSettings};

use crate::args::FlyThrough;

const SIZE: PixelSize = PixelSize {
    width: 1024,
    height: 768,
};
pub(crate) const STEP: Duration = Duration::from_nanos(16_666_667);

pub fn run(
    selection: FlyThrough,
    frames: u32,
    resolver: Arc<Resolver>,
    profile: RuntimeProfile,
    settings: RenderSettings,
) -> Result<()> {
    let zones = zones_for_release(&resolver, &profile)?.ok_or("release has no zones table")?;
    let mut unique = BTreeSet::new();
    let rows: Vec<_> = match selection {
        FlyThrough::Zone(id) => vec![zones.get(id).ok_or_else(|| format!("unknown zone ID {id}"))?],
        FlyThrough::All => zones.iter().filter(|row| unique.insert(row.zone)).collect(),
    };
    if rows.is_empty() {
        return Err("zones table has no rows to fly through".into());
    }

    let options = settings.render_options(profile.render);
    let mut passed = 0;
    let mut failed = 0;
    // A device error in one zone poisons the device. Recover for later zones when possible.
    let mut renderer = None;
    for row in rows {
        let result = (|| -> Result<_> {
            if renderer.is_none() {
                let gpu = GpuDevice::headless()?;
                let assets = Assets::new(gpu.clone(), Arc::clone(&resolver), profile.clone(), &settings)?;
                let output = OffscreenTarget::with_device(&gpu, SIZE, options)?;
                renderer = Some((assets, output));
            }
            let (assets, output) = renderer.as_mut().ok_or("no off-screen world target")?;
            let mut world = None;
            let mut camera = Camera::default();
            WorldScene::enter(
                &mut world,
                &zones,
                row.id,
                assets,
                &mut camera,
                WorldEntry {
                    options,
                    size: SIZE,
                    preserve_camera: false,
                    capture: None,
                    objects: &[],
                },
            )?;
            let mut world = world.ok_or("no prepared zone")?;
            world.choose_fly_through_weather()?;

            let mut samples = Vec::new();
            for frame in 0..frames {
                let start = Instant::now();
                (|| -> Result<()> {
                    camera = camera_for_frame(&world, frame, frames)?;
                    let prepared = world.prepare(SIZE, assets, &mut camera, STEP)?;
                    output.render(CLEAR, |pass| prepared.present(pass))?;
                    // A bounded GPU wait and readback catches validation and device loss even
                    // on the last frame, and keeps the timings tied to completed frames.
                    output.read_back()?;
                    Ok(())
                })()
                .map_err(|error| format!("frame {}: {error}", frame + 1))?;
                samples.push(start.elapsed().as_secs_f64() * 1000.0);
            }
            // ENG-056: a failed texture or mesh draws its stand-in and every frame above still renders. The run
            // checks that each zone loads (T-ZON-14), so a zone holding a failed asset still fails, naming it.
            let failed_assets: Vec<String> = assets
                .textures
                .failed_ids()
                .into_iter()
                .chain(assets.meshes.failed_ids())
                .map(|id| id.to_string())
                .collect();
            if !failed_assets.is_empty() {
                return Err(format!("assets failed to load: {}", failed_assets.join(", ")).into());
            }
            samples.sort_unstable_by(f64::total_cmp);
            let mean = samples.iter().sum::<f64>() / f64::from(frames);
            let percentile = (u64::from(frames) * 95).div_ceil(100).saturating_sub(1) as usize;
            let p95 = samples.get(percentile).copied().ok_or("missing frame timing")?;
            let max = samples.last().copied().ok_or("missing frame timing")?;
            Ok((mean, p95, max))
        })();
        match result {
            Ok((mean, p95, max)) => {
                passed += 1;
                println!(
                    "ok zone {} {}: {frames} frames, mean {mean:.3} ms, p95 {p95:.3} ms, max {max:.3} ms",
                    row.id, row.zone
                );
                if let Some((assets, _)) = renderer.as_mut() {
                    assets.prune();
                }
            }
            Err(error) => {
                failed += 1;
                eprintln!("failed zone {} {}: {error}", row.id, row.zone);
                renderer = None;
            }
        }
    }
    println!("fly-through: {passed} zone(s) passed, {failed} failed (1024×768)");
    if failed > 0 {
        return Err(format!("{failed} zone(s) failed to load or render").into());
    }
    Ok(())
}

pub(crate) fn camera_for_frame(world: &WorldScene, frame: u32, frames: u32) -> Result<Camera> {
    let high_frames = frames.div_ceil(2);
    let (step, count, low) = if frame < high_frames {
        (frame, high_frames, false)
    } else {
        (frame - high_frames, frames - high_frames, true)
    };
    camera_at(world.terrain(), f64::from(step) / f64::from(count), low)
}

pub fn sound_log(
    id: u32,
    frames: u32,
    out: Option<&Path>,
    resolver: Arc<Resolver>,
    profile: RuntimeProfile,
    settings: RenderSettings,
) -> Result<()> {
    let zones = zones_for_release(&resolver, &profile)?.ok_or("release has no zones table")?;
    zones.get(id).ok_or_else(|| format!("unknown zone ID {id}"))?;
    let options = settings.render_options(profile.render);
    let mut assets = Assets::new(GpuDevice::headless()?, resolver, profile, &settings)?;
    let mut camera = Camera::default();
    let mut world = None;
    WorldScene::enter(
        &mut world,
        &zones,
        id,
        &mut assets,
        &mut camera,
        WorldEntry {
            options,
            size: SIZE,
            preserve_camera: false,
            capture: None,
            objects: &[],
        },
    )?;
    let mut world = world.ok_or("no prepared zone")?;
    world.choose_fly_through_weather()?;
    world.start_sound_log()?;
    for frame in 0..frames {
        camera = camera_for_frame(&world, frame, frames)?;
        world
            .settle_frame(SIZE, &assets, &mut camera, STEP)
            .map_err(|error| format!("frame {}: {error}", frame + 1))?;
    }
    let output: Box<dyn io::Write> = match out {
        Some(path) => Box::new(File::create(path)?),
        None => Box::new(io::stdout().lock()),
    };
    let mut csv = csv::Writer::from_writer(output);
    csv.write_record(["t", "sound_id", "voice_kind", "x", "y", "z", "gain", "pan"])?;
    for entry in world.sound_log() {
        let kind = match entry.voice_kind {
            VoiceKind::Ui => "ui",
            VoiceKind::Positional => "positional",
            VoiceKind::Stream => "stream",
        };
        let [x, y, z] = entry.position.map_or([None; 3], |position| position.map(Some));
        csv.serialize((entry.time, entry.sound_id, kind, x, y, z, entry.gain, entry.pan))?;
    }
    csv.flush()?;
    Ok(())
}
