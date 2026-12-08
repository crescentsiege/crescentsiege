//! REN-051: GPU time per pass for presented frames, read back without waiting (ENG-121's render group).
//!
//! This target has its own process: starting the device's pass timer would otherwise time other tests' frames.

mod common;

use std::time::Duration;

use cs_platform::window::PixelSize;
use cs_render::material::MaterialDefaults;
use cs_render::passes::{ClassicRenderer, PassSettings};
use cs_render::shading::{Camera, LightingSettings, Mat4, Scene, Vec3};
use cs_render::timing::{GPU_PASS_NAMES, GpuPassTimes};
use cs_render::{GpuDevice, OffscreenTarget, RenderOptions, wgpu};

const SCREEN_UI: usize = 9;
const DISPLAY: usize = 10;

fn scene() -> Scene {
    Scene {
        camera: Camera {
            view: Mat4::IDENTITY,
            projection: Mat4::IDENTITY,
            eye: Vec3::ZERO,
            far: 1.0,
        },
        ambient: [1.0; 3],
        fog: None,
        lighting: LightingSettings::default(),
    }
}

#[test]
fn ren_051_presented_frames_read_back_gpu_time_per_pass() {
    common::gpu_test("ren_051_presented_frames_read_back_gpu_time_per_pass", || {
        let gpu = GpuDevice::headless().unwrap();
        let features = gpu.device().features();
        let Some(timer) = gpu.pass_timer() else {
            // The absent path: without timestamp queries there is no timer, so no figure, rather than zeros.
            assert!(!features.contains(wgpu::Features::TIMESTAMP_QUERY));
            println!("REN-051: the headless adapter has no TIMESTAMP_QUERY; asserted the absent path");
            return;
        };
        let wait = |gpu: &GpuDevice| {
            gpu.device()
                .poll(wgpu::PollType::Wait {
                    submission_index: None,
                    timeout: Some(Duration::from_secs(10)),
                })
                .unwrap();
        };
        let stages = features.contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES);
        assert_eq!(timer.times_stages(), stages);

        let size = PixelSize::new(16, 16);
        let options = RenderOptions::default();
        let mut renderer = ClassicRenderer::new(&gpu, options).unwrap();
        let target = renderer.create_target(size).unwrap();
        let mut offscreen = OffscreenTarget::with_device(&gpu, size, options).unwrap();

        // Two frames that present a classic scene, then one with no scene (a front screen with only UI).
        for _ in 0..2 {
            let frame = renderer.begin_frame(scene(), MaterialDefaults::default(), PassSettings::default());
            let prepared = target.prepare(frame, wgpu::Color::BLACK, |_, _| {}).unwrap();
            offscreen
                .render(wgpu::Color::BLACK, |pass| prepared.present(pass))
                .unwrap();
        }
        offscreen.render(wgpu::Color::BLACK, |_| {}).unwrap();
        // A scene drawn into a texture (a preview) is not a pass of the frame.
        let frame = renderer.begin_frame(scene(), MaterialDefaults::default(), PassSettings::default());
        drop(
            target
                .prepare(frame, wgpu::Color::BLACK, |_, _| {})
                .unwrap()
                .into_texture(),
        );

        wait(&gpu);
        let mut frames: Vec<GpuPassTimes> = Vec::new();
        timer.drain(|times| frames.push(times));
        assert_eq!(frames.len(), 3, "{frames:?}");
        // Read once: a second drain has nothing new.
        timer.drain(|times| panic!("drained twice: {times:?}"));

        let measured = |ms: Option<f64>| ms.is_some_and(|ms| ms.is_finite() && ms >= 0.0);
        for (index, times) in frames.iter().enumerate() {
            for (pass, ms) in GPU_PASS_NAMES.iter().zip(times) {
                println!("frame {index} {pass:<11} {ms:?}");
            }
            assert!(measured(times[SCREEN_UI]), "{times:?}");
            assert!(measured(times[DISPLAY]), "{times:?}");
            for (pass, &ms) in GPU_PASS_NAMES.iter().zip(times).take(SCREEN_UI) {
                if index < 2 && stages {
                    assert!(measured(ms), "frame {index} {pass}: {ms:?}");
                } else {
                    // No scene presented, or no timestamps inside passes: absent, not zero.
                    assert_eq!(ms, None, "frame {index} {pass}");
                }
            }
        }

        // The pool is reused, not exhausted: many more frames still read back.
        for _ in 0..40 {
            let frame = renderer.begin_frame(scene(), MaterialDefaults::default(), PassSettings::default());
            let prepared = target.prepare(frame, wgpu::Color::BLACK, |_, _| {}).unwrap();
            offscreen
                .render(wgpu::Color::BLACK, |pass| prepared.present(pass))
                .unwrap();
            wait(&gpu);
            let mut read = 0;
            timer.drain(|times| {
                read += 1;
                assert!(measured(times[DISPLAY]), "{times:?}");
                assert_eq!(measured(times[0]), stages, "{times:?}");
            });
            assert_eq!(read, 1);
        }
        println!("REN-051: TIMESTAMP_QUERY present; stage times inside passes: {stages}");
    });
}
