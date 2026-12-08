//! M1 asset batch rendering and entry points for headless capture reproduction.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use cs_engine::assets::{Assets, Result, RuntimeProfile};
use cs_engine::scene::DebugViews;
use cs_engine::scene::camera::Camera;
use cs_engine::scene::character::PoseRequest;
use cs_engine::scene::{Object, Preview, SceneRenderer, View};
use cs_pack_core::{AssetKind, Resolver, Role};
use cs_platform::window::PixelSize;
use cs_render::{GpuDevice, OffscreenTarget, RenderSettings, RgbaImage};

use crate::args::Headless;

pub fn run(
    mode: Headless,
    stats_file: Option<&Path>,
    resolver: Arc<Resolver>,
    profile: RuntimeProfile,
    settings: RenderSettings,
) -> Result<()> {
    match mode {
        Headless::Bench(bench) => crate::bench::run(bench, stats_file, resolver, profile, settings),
        Headless::BenchScene { file, seconds } => {
            crate::capture::benchmark(&file, seconds, stats_file, resolver, profile, settings)
        }
        Headless::FlyThrough { selection, frames } => {
            crate::fly_through::run(selection, frames, resolver, profile, settings)
        }
        Headless::SoundLog { zone, frames, out } => {
            crate::fly_through::sound_log(zone, frames, out.as_deref(), resolver, profile, settings)
        }
        Headless::RenderAll { out_dir } => render_all(&out_dir, resolver, profile, settings),
        Headless::RenderLayouts(preview) => crate::layouts::render(preview, resolver, profile, settings),
        Headless::Capture { file, out } => {
            crate::capture::screenshot(&file, &out, resolver, profile, settings)
        }
        Headless::RunCaptures { dir, report, filter } => {
            crate::capture::run(&dir, &report, filter.as_deref(), resolver, profile, settings)
        }
    }
}

pub(crate) struct HeadlessRenderer {
    output: OffscreenTarget,
    scene: SceneRenderer,
    size: PixelSize,
}

impl HeadlessRenderer {
    pub fn new(gpu: &GpuDevice, assets: &Assets, settings: &RenderSettings, size: PixelSize) -> Result<Self> {
        let options = settings.render_options(assets.profile.render);
        let output = OffscreenTarget::with_device(gpu, size, options)?;
        Ok(Self {
            output,
            scene: SceneRenderer::new(gpu, options)?,
            size,
        })
    }

    pub fn render(&mut self, assets: &Assets, objects: &mut [Object], view: &View) -> Result<RgbaImage> {
        let prepared = self.scene.prepare(self.size, assets, objects, view, 20)?;
        self.output.render(view.clear, |pass| prepared.present(pass))?;
        Ok(self.output.read_back()?)
    }

    fn write(&mut self, assets: &Assets, objects: &mut [Object], view: &View, path: &Path) -> Result<()> {
        cs_engine::capture::images::write_png(path, &self.render(assets, objects, view)?)
    }
}

fn render_all(
    out: &Path,
    resolver: Arc<Resolver>,
    profile: RuntimeProfile,
    settings: RenderSettings,
) -> Result<()> {
    fs::create_dir_all(out)?;
    let gpu = GpuDevice::headless()?;
    let mut assets = Assets::new(gpu.clone(), Arc::clone(&resolver), profile, &settings)?;
    let size = settings.resolution;
    let mut renderer = HeadlessRenderer::new(&gpu, &assets, &settings, size)?;
    let mut passed = 0;
    let mut failed = 0;
    let mut images = 0;
    for asset in resolver
        .assets_for(Role::Both)
        .filter(|entry| matches!(entry.entry().kind, AssetKind::Mesh | AssetKind::Character))
    {
        let entry = asset.entry();
        let result = (|| -> Result<&str> {
            let preview = Preview::load(&mut assets, &entry.id, entry.kind)?;
            let label = preview.label();
            let mut camera = Camera::default();
            camera.frame_bounds(preview.bounds());
            let mut view = View::preview(&camera, size, Duration::ZERO, DebugViews::default());
            view.full_detail = true;
            view.fixed = true;
            let mut object: Object = preview.into();
            if let Preview::Character(character) = &object.preview {
                let seconds_per_frame = character.seconds_per_frame();
                let samples: Vec<_> = character
                    .clips()
                    .clips()
                    .iter()
                    .enumerate()
                    .flat_map(|(index, clip)| {
                        [
                            ("start", clip.start),
                            ("middle", f32::midpoint(clip.start, clip.end)),
                            ("end", clip.end),
                        ]
                        .map(|(label, frame)| {
                            (
                                index,
                                label,
                                frame,
                                (frame - clip.start).max(0.0) * seconds_per_frame,
                            )
                        })
                    })
                    .collect();
                for (clip, label, frame, seconds) in samples {
                    object.pose = Some(PoseRequest::Frame { clip, frame });
                    object.time = Some(Duration::try_from_secs_f32(seconds)?);
                    let path = out.join(format!("{}/clip-{clip:04}-{label}.png", entry.id));
                    renderer
                        .write(&assets, std::slice::from_mut(&mut object), &view, &path)
                        .map_err(|error| format!("clip {clip} {label}: {error}"))?;
                    images += 1;
                }
            } else {
                renderer.write(
                    &assets,
                    std::slice::from_mut(&mut object),
                    &view,
                    &out.join(format!("{}.png", entry.id)),
                )?;
                images += 1;
            }
            Ok(label)
        })();
        match result {
            Ok(label) => {
                passed += 1;
                println!("ok {label} {}", entry.id);
            }
            Err(error) => {
                failed += 1;
                eprintln!("failed {}: {error}", entry.id);
            }
        }
        assets.prune();
    }
    println!("render-all: {passed} assets rendered, {failed} failed, {images} PNGs");
    if failed > 0 {
        return Err(format!("{failed} asset(s) failed to load or render").into());
    }
    Ok(())
}
