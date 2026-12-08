//! Wheel normalisation (PLAT-022): lines and pixels both become steps.

use cs_platform::input::{
    InputEvent, InputSettings, InputTranslator, WheelSource, WheelSteps, normalise_wheel,
};
use winit::dpi::PhysicalPosition;
use winit::event::MouseScrollDelta;

fn pixels(x: f64, y: f64) -> MouseScrollDelta {
    MouseScrollDelta::PixelDelta(PhysicalPosition::new(x, y))
}

#[test]
fn lines_are_steps() {
    assert_eq!(
        normalise_wheel(MouseScrollDelta::LineDelta(-1.0, 2.0), 40.0, 2.0),
        WheelSteps {
            x: -1.0,
            y: 2.0,
            source: WheelSource::Lines
        }
    );
}

#[test]
fn pixels_divide_by_factor_and_scale() {
    // 80 physical pixels at scale 2 = 40 logical pixels = 1 step of 40.
    let s = normalise_wheel(pixels(0.0, 80.0), 40.0, 2.0);
    assert_eq!(s.source, WheelSource::Pixels);
    assert!((s.y - 1.0).abs() < 1e-6);
    assert_eq!(s.x, 0.0);
    // The factor is configurable.
    let s = normalise_wheel(pixels(30.0, -10.0), 10.0, 1.0);
    assert!((s.x - 3.0).abs() < 1e-6);
    assert!((s.y + 1.0).abs() < 1e-6);
}

#[test]
fn bad_factors_fall_back_and_results_stay_finite() {
    let d = InputSettings::DEFAULT_PIXELS_PER_STEP;
    for pps in [0.0, -5.0, f64::NAN, f64::INFINITY] {
        let s = normalise_wheel(pixels(0.0, d), pps, 1.0);
        assert!((s.y - 1.0).abs() < 1e-6, "pps {pps}");
    }
    for scale in [0.0, -1.0, f64::NAN] {
        let s = normalise_wheel(pixels(0.0, d), d, scale);
        assert!((s.y - 1.0).abs() < 1e-6, "scale {scale}");
    }
    let s = normalise_wheel(pixels(f64::NAN, f64::INFINITY), d, 1.0);
    assert_eq!((s.x, s.y), (0.0, 0.0));
    let s = normalise_wheel(MouseScrollDelta::LineDelta(f32::NAN, 1.0), d, 1.0);
    assert_eq!((s.x, s.y), (0.0, 1.0));
    let s = normalise_wheel(pixels(0.0, f64::MAX), d, 1.0);
    assert!(s.y.is_finite());
}

#[test]
fn translator_uses_settings_and_scale_factor() {
    let mut t = InputTranslator::new(InputSettings {
        pixels_per_step: 20.0,
    });
    t.set_scale_factor(1.5);
    let mut out = Vec::new();
    t.wheel(pixels(0.0, 60.0), &mut out);
    let InputEvent::Wheel(s) = out[0] else {
        panic!("{out:?}");
    };
    assert!((s.y - 2.0).abs() < 1e-6);
    t.set_settings(InputSettings {
        pixels_per_step: 60.0,
    });
    t.wheel(pixels(0.0, 90.0), &mut out);
    let InputEvent::Wheel(s) = out[1] else {
        panic!("{out:?}");
    };
    assert!((s.y - 1.0).abs() < 1e-6);
}
