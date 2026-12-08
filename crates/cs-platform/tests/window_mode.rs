//! Window-mode change requests (PLAT-010), rendering state (PLAT-012), images and cursor grabs
//! (PLAT-013, PLAT-023). Automated part of T-PLAT-02.

use cs_platform::window::{
    CursorGrab, CursorImage, DisplayCapabilities, MAX_ICON_SIZE, ModePlan, ModeWarning, MonitorChoice,
    MonitorInfo, PixelSize, RgbaImage, VideoModeInfo, VideoModeRequest, WindowMode, grab_fallbacks,
    pick_video_mode, plan_mode, rendering_allowed,
};

const FULL: DisplayCapabilities = DisplayCapabilities {
    exclusive_fullscreen: true,
};
const NO_EXCLUSIVE: DisplayCapabilities = DisplayCapabilities {
    exclusive_fullscreen: false,
};

fn mode(w: u32, h: u32, hz: u32) -> VideoModeInfo {
    VideoModeInfo {
        size: PixelSize::new(w, h),
        bit_depth: 32,
        refresh_millihertz: hz * 1000,
    }
}

fn monitors() -> Vec<MonitorInfo> {
    vec![
        MonitorInfo {
            name: Some("Left".into()),
            position: (-1920, 0),
            size: PixelSize::new(1920, 1080),
            work_area: None,
            scale_factor: 1.0,
            refresh_millihertz: Some(60_000),
            video_modes: vec![mode(1920, 1080, 60), mode(1920, 1080, 144), mode(1280, 720, 60)],
            primary: false,
            current: true,
        },
        MonitorInfo {
            name: Some("Main".into()),
            position: (0, 0),
            size: PixelSize::new(2560, 1440),
            work_area: None,
            scale_factor: 1.25,
            refresh_millihertz: Some(165_000),
            video_modes: vec![mode(2560, 1440, 165), mode(1600, 900, 60)],
            primary: true,
            current: false,
        },
    ]
}

fn exclusive(monitor: MonitorChoice, w: u32, h: u32, hz: Option<u32>) -> WindowMode {
    WindowMode::Exclusive {
        monitor,
        video_mode: VideoModeRequest {
            size: PixelSize::new(w, h),
            refresh_millihertz: hz.map(|v| v * 1000),
        },
    }
}

#[test]
fn t_plat_02_windowed_with_two_resolutions() {
    for (w, h) in [(1280, 720), (1600, 900)] {
        let p = plan_mode(
            &WindowMode::Windowed {
                size: Some(PixelSize::new(w, h)),
            },
            &monitors(),
            FULL,
        );
        assert_eq!(
            p.plan,
            ModePlan::Windowed {
                size: Some(PixelSize::new(w, h))
            }
        );
        assert!(p.warnings.is_empty());
    }
}

#[test]
fn invalid_window_size_keeps_size() {
    for size in [PixelSize::new(0, 600), PixelSize::new(100_000, 600)] {
        let p = plan_mode(&WindowMode::Windowed { size: Some(size) }, &monitors(), FULL);
        assert_eq!(p.plan, ModePlan::Windowed { size: None });
        assert_eq!(p.warnings, vec![ModeWarning::InvalidSize(size)]);
    }
}

#[test]
fn t_plat_02_borderless_on_chosen_monitor() {
    let m = monitors();
    let cases = [
        (MonitorChoice::Current, 0),
        (MonitorChoice::Primary, 1),
        (MonitorChoice::Index(1), 1),
        (MonitorChoice::Name("Main".into()), 1),
    ];
    for (choice, expected) in cases {
        let p = plan_mode(
            &WindowMode::Borderless {
                monitor: choice.clone(),
            },
            &m,
            FULL,
        );
        assert_eq!(
            p.plan,
            ModePlan::Borderless {
                monitor: Some(expected)
            },
            "{choice:?}"
        );
        assert!(p.warnings.is_empty());
    }
}

#[test]
fn missing_monitor_falls_back_with_warning() {
    let p = plan_mode(
        &WindowMode::Borderless {
            monitor: MonitorChoice::Index(7),
        },
        &monitors(),
        FULL,
    );
    assert_eq!(p.plan, ModePlan::Borderless { monitor: Some(0) });
    assert_eq!(
        p.warnings,
        vec![ModeWarning::MonitorNotFound(MonitorChoice::Index(7))]
    );

    let p = plan_mode(
        &WindowMode::Borderless {
            monitor: MonitorChoice::Primary,
        },
        &[],
        FULL,
    );
    assert_eq!(p.plan, ModePlan::Borderless { monitor: None });
    assert_eq!(p.warnings, vec![ModeWarning::NoMonitors]);
}

#[test]
fn t_plat_02_exclusive_picks_video_mode() {
    let m = monitors();
    // Highest refresh at the size when none is requested.
    let p = plan_mode(&exclusive(MonitorChoice::Current, 1920, 1080, None), &m, FULL);
    assert_eq!(
        p.plan,
        ModePlan::Exclusive {
            monitor: 0,
            video_mode: 1
        }
    );
    assert!(p.warnings.is_empty());
    // Closest refresh when one is requested.
    let p = plan_mode(&exclusive(MonitorChoice::Current, 1920, 1080, Some(59)), &m, FULL);
    assert_eq!(
        p.plan,
        ModePlan::Exclusive {
            monitor: 0,
            video_mode: 0
        }
    );
    // Second resolution.
    let p = plan_mode(&exclusive(MonitorChoice::Current, 1280, 720, None), &m, FULL);
    assert_eq!(
        p.plan,
        ModePlan::Exclusive {
            monitor: 0,
            video_mode: 2
        }
    );
    // Other monitor.
    let p = plan_mode(&exclusive(MonitorChoice::Primary, 1600, 900, None), &m, FULL);
    assert_eq!(
        p.plan,
        ModePlan::Exclusive {
            monitor: 1,
            video_mode: 1
        }
    );
}

#[test]
fn exclusive_without_exact_size_uses_closest_with_warning() {
    let p = plan_mode(
        &exclusive(MonitorChoice::Current, 1366, 768, None),
        &monitors(),
        FULL,
    );
    assert_eq!(
        p.plan,
        ModePlan::Exclusive {
            monitor: 0,
            video_mode: 2
        }
    );
    assert_eq!(
        p.warnings,
        vec![ModeWarning::NoExactVideoMode {
            requested: PixelSize::new(1366, 768),
            used: PixelSize::new(1280, 720)
        }]
    );
}

#[test]
fn exclusive_unsupported_falls_back_to_borderless() {
    let p = plan_mode(
        &exclusive(MonitorChoice::Primary, 1920, 1080, None),
        &monitors(),
        NO_EXCLUSIVE,
    );
    assert_eq!(p.plan, ModePlan::Borderless { monitor: Some(1) });
    assert_eq!(p.warnings, vec![ModeWarning::ExclusiveUnsupported]);
    // Every warning has a log message.
    assert!(!p.warnings[0].to_string().is_empty());
}

#[test]
fn exclusive_without_video_modes_falls_back_to_borderless() {
    let mut m = monitors();
    m[0].video_modes.clear();
    let p = plan_mode(&exclusive(MonitorChoice::Current, 1920, 1080, None), &m, FULL);
    assert_eq!(p.plan, ModePlan::Borderless { monitor: Some(0) });
    assert_eq!(p.warnings, vec![ModeWarning::NoVideoModes]);
    let p = plan_mode(&exclusive(MonitorChoice::Current, 1920, 1080, None), &[], FULL);
    assert_eq!(p.plan, ModePlan::Borderless { monitor: None });
}

#[test]
fn pick_video_mode_prefers_depth_on_ties() {
    let modes = [
        VideoModeInfo {
            bit_depth: 16,
            ..mode(800, 600, 60)
        },
        mode(800, 600, 60),
    ];
    let req = VideoModeRequest {
        size: PixelSize::new(800, 600),
        refresh_millihertz: Some(60_000),
    };
    assert_eq!(pick_video_mode(&modes, &req), Some(1));
    assert_eq!(pick_video_mode(&[], &req), None);
}

#[test]
fn t_plat_02_no_rendering_while_minimised_or_hidden() {
    let size = PixelSize::new(800, 600);
    assert!(rendering_allowed(size, Some(false), false));
    assert!(rendering_allowed(size, None, false));
    assert!(!rendering_allowed(size, Some(true), false));
    assert!(!rendering_allowed(size, None, true));
    // Windows reports a minimised window as 0x0.
    assert!(!rendering_allowed(PixelSize::new(0, 0), None, false));
    assert!(!rendering_allowed(PixelSize::new(800, 0), Some(false), false));
}

#[test]
fn grab_fallbacks_never_lock_a_confine_request() {
    assert_eq!(grab_fallbacks(CursorGrab::Confined), &[CursorGrab::Confined]);
    assert_eq!(
        grab_fallbacks(CursorGrab::Locked),
        &[CursorGrab::Locked, CursorGrab::Confined]
    );
    assert_eq!(grab_fallbacks(CursorGrab::None), &[CursorGrab::None]);
}

#[test]
fn images_from_content_are_validated() {
    let ok = RgbaImage {
        rgba: vec![0; 4 * 4 * 4],
        width: 4,
        height: 4,
    };
    assert!(ok.validate(MAX_ICON_SIZE).is_ok());
    let short = RgbaImage {
        rgba: vec![0; 10],
        ..ok.clone()
    };
    assert!(short.validate(MAX_ICON_SIZE).is_err());
    let empty = RgbaImage {
        rgba: Vec::new(),
        width: 0,
        height: 0,
    };
    assert!(empty.validate(MAX_ICON_SIZE).is_err());
    let huge = RgbaImage {
        rgba: Vec::new(),
        width: u32::MAX,
        height: u32::MAX,
    };
    assert!(huge.validate(MAX_ICON_SIZE).is_err());

    let cursor = CursorImage {
        image: ok.clone(),
        hotspot_x: 3,
        hotspot_y: 0,
    };
    assert!(cursor.validate().is_ok());
    let outside = CursorImage {
        hotspot_x: 4,
        ..cursor.clone()
    };
    assert!(outside.validate().is_err());
    let too_big = CursorImage {
        image: RgbaImage {
            rgba: vec![0; 512 * 512 * 4],
            width: 512,
            height: 512,
        },
        hotspot_x: 0,
        hotspot_y: 0,
    };
    assert!(too_big.validate().is_err());
}
