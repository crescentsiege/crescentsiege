#![allow(clippy::unwrap_used)]

use cs_client::input::time::InputStep;
use cs_engine::clock::FrameTime;
use cs_profile::{
    MANIFEST_ID, MemorySource, Profile,
    engine::{engine_tables, profile_schema},
};

fn profile(controls: &str) -> Profile {
    let source = MemorySource::new()
        .with(
            MANIFEST_ID,
            "name = 'input-test'\nversion = '1.0.0'\nprofile_api = '1.0'",
        )
        .with("profile/controls/controls.toml", controls);
    Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap()
}

fn step(profile: &Profile, dt: f32) -> InputStep {
    InputStep::new(
        profile,
        FrameTime {
            number: 1,
            now: 1.0,
            dt,
            clamped: true,
            fixed: false,
        },
    )
}

fn near(actual: f32, expected: f32) {
    assert!((actual - expected).abs() < 0.0001, "{actual} vs {expected}");
}

#[test]
fn t_inp_01_drag_zoom_and_held_key_time_model() {
    let time = profile("");
    let stock = profile("stock_frame_scaling = true");
    for frames in [30, 60, 144] {
        let fps = frames as f32;
        for (profile, mouse_scale, key_scale) in [(&time, 1.0, 1.0), (&stock, 60.0 / fps, fps / 60.0)] {
            let step = step(profile, 1.0 / fps);
            let mut mouse = 0.0;
            let mut wheel = 0.0;
            let mut factor = 0.0;
            for _ in 0..frames {
                mouse += step.mouse(0.25, 16.0 / fps);
                wheel += step.wheel(0.5, 6.0 / fps);
                factor += step.free_camera_key(6.0);
            }
            near(mouse, 4.0 * mouse_scale);
            near(wheel, 3.0 * mouse_scale);
            near(factor, 6.0 * key_scale);
            near(step.surface_limit(0.5), 0.5 * mouse_scale);
            near(step.object_probe_lead(-4.0, 0.25), mouse_scale);
        }
    }
}

#[test]
fn t_inp_01_fall_and_restated_reference_rate() {
    let time = profile("reference_fps = 120\n[move]\ngravity = 24.0");
    let stock = profile("reference_fps = 120\nstock_frame_scaling = true\n[move]\ngravity = 24.0");
    for frames in [30, 60, 120, 144] {
        let fps = frames as f32;
        let gravity = time.float("move.gravity").unwrap() as f32;
        let mut time_velocity = 0.0;
        let mut stock_velocity = 0.0;
        let mut time_distance = 0.0;
        let mut stock_distance = 0.0;
        let time_step = step(&time, 1.0 / fps);
        let stock_step = step(&stock, 1.0 / fps);
        for _ in 0..frames {
            time_distance += time_step.fall(&mut time_velocity, gravity);
            stock_distance += stock_step.fall(&mut stock_velocity, gravity);
        }
        near(time_velocity, gravity);
        near(stock_velocity, gravity / 120.0);
        // Semi-implicit Euler uses the just-updated velocity for each displacement.
        near(time_distance, gravity * (1.0 + 1.0 / fps) / 2.0);
        near(stock_distance, time_distance * fps / 120.0);
        near(time_step.per_second(6.0), 6.0 / fps);
        near(stock_step.free_camera_key(6.0), 6.0 / 120.0);
    }
    let step = step(&stock, 0.05);
    near(step.per_second(2.0), 0.1);
    near(step.mouse(2.0, -4.0), -48.0);
}
