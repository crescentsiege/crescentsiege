#![allow(clippy::unwrap_used)]

use std::{collections::VecDeque, fs, path::Path, time::Duration};

use cs_client::settings::{
    display::{
        Display, DisplayMarker, DisplayNotice, DisplayPlatform, DisplaySnapshot, Target, initial_window,
    },
    store::{SettingsStore, Source},
    window::DisplayEdit,
};
use cs_platform::window::{
    DisplayCapabilities, MonitorInfo, PixelRect, PixelSize, VideoModeInfo, WindowMode,
};
use cs_profile::{
    MANIFEST_ID, MemorySource, Profile,
    engine::{engine_tables, profile_schema},
};
use toml::{Table, Value};

#[derive(Debug)]
struct FakePlatform {
    snapshot: DisplaySnapshot,
    applied: Vec<WindowMode>,
    actual: PixelSize,
    refuses: VecDeque<bool>,
    ready: bool,
}

impl FakePlatform {
    fn new(exclusive_fullscreen: bool) -> Self {
        fn mode(width: u32, height: u32, bit_depth: u16, hz: u32) -> VideoModeInfo {
            VideoModeInfo {
                size: PixelSize::new(width, height),
                bit_depth,
                refresh_millihertz: hz * 1000,
            }
        }
        let main_size = PixelSize::new(1920, 1080);
        let left_size = PixelSize::new(1600, 900);
        let initial = PixelSize::new(1280, 720);
        Self {
            snapshot: DisplaySnapshot {
                capabilities: DisplayCapabilities { exclusive_fullscreen },
                window_size: initial,
                monitors: vec![
                    MonitorInfo {
                        name: Some("Left".into()),
                        position: (-1600, 0),
                        size: left_size,
                        work_area: Some(PixelRect {
                            x: -1600,
                            y: 40,
                            width: 1600,
                            height: 860,
                        }),
                        primary: false,
                        current: false,
                        scale_factor: 1.0,
                        refresh_millihertz: Some(60_000),
                        video_modes: vec![
                            mode(1280, 720, 32, 60),
                            mode(1600, 900, 32, 60),
                            mode(1600, 900, 32, 120),
                        ],
                    },
                    MonitorInfo {
                        name: Some("Main".into()),
                        position: (0, 0),
                        size: main_size,
                        work_area: None,
                        primary: true,
                        current: true,
                        // At 100 % the default `video.resolution` is 1280 x 720 physical pixels; the scaled
                        // default (Q-1659) has its own tests next to `Display`.
                        scale_factor: 1.0,
                        refresh_millihertz: Some(144_000),
                        video_modes: vec![
                            mode(1920, 1080, 32, 144),
                            mode(1280, 720, 32, 60),
                            mode(1600, 900, 32, 60),
                            mode(1400, 800, 16, 100),
                            mode(1280, 720, 32, 144),
                        ],
                    },
                ],
            },
            applied: Vec::new(),
            actual: initial,
            refuses: VecDeque::new(),
            ready: true,
        }
    }
}

impl DisplayPlatform for FakePlatform {
    fn snapshot(&self) -> DisplaySnapshot {
        self.snapshot.clone()
    }
    fn apply(&mut self, target: &Target, _position: Option<[i32; 2]>) -> bool {
        self.applied.push(target.mode.clone());
        if self.refuses.pop_front() == Some(true) {
            return false;
        }
        self.actual = target.expected_size;
        true
    }
    fn ready(&mut self, _target: &Target, size: PixelSize) -> bool {
        self.ready && self.actual == size
    }
    fn position(&self) -> Option<[i32; 2]> {
        None
    }
    fn window_size(&self) -> PixelSize {
        self.actual
    }
    fn window_visible(&self) -> bool {
        true
    }
}

#[test]
fn t_set_20_startup_accepts_the_window_managers_size() {
    let root = tempfile::tempdir().unwrap();
    let profile = profile("");
    let mut store = SettingsStore::open(root.path(), &profile, false).unwrap();
    let mut platform = FakePlatform::new(true);
    let (mut display, notice) = Display::start(&mut store, None, &mut platform, Duration::ZERO).unwrap();
    assert_eq!(notice, None);
    platform.actual = PixelSize::new(1280, 900);
    assert!(
        display
            .tick(&mut store, &mut platform, Duration::from_secs(3))
            .is_empty()
    );
    assert_eq!(platform.applied.len(), 1);
    assert_eq!(active(&store, "video.window_mode"), text("windowed"));
    assert_eq!(active(&store, "video.resolution"), size(1280, 720));
}

/// SET-020: the first window opens at the stored or profile `video.resolution`, not the engine default, so a
/// tiling compositor maps it at its final size (the legacy profile's default is 1024 × 768).
#[test]
fn t_set_20_first_window_uses_the_profile_or_stored_resolution() {
    let windowed = |width, height| WindowMode::Windowed {
        size: Some(PixelSize::new(width, height)),
    };
    let root = tempfile::tempdir().unwrap();
    let profile = profile(
        "resolution_filter = { width = [1024, 16384], height = [768, 16384] }\n[defaults]\n'video.window_mode' = 'windowed'\n'video.resolution' = [1024, 768]",
    );
    let mut store = SettingsStore::open(root.path(), &profile, false).unwrap();
    assert_eq!(
        initial_window(&store),
        windowed(1280, 720),
        "engine default before the profile"
    );
    store.install_profile(&profile);
    assert_eq!(
        initial_window(&store),
        windowed(1024, 768),
        "a fresh settings dir takes the profile's size"
    );

    fs::write(
        root.path().join("settings.toml"),
        "format = 1\n[video]\nresolution = [1600, 900]\n",
    )
    .unwrap();
    let mut store = SettingsStore::open(root.path(), &profile, false).unwrap();
    store.install_profile(&profile);
    assert_eq!(
        initial_window(&store),
        windowed(1600, 900),
        "a stored size wins over the profile's"
    );
}

/// SET-020 (Q-984): a platform reporting only the monitor's current mode (Wayland) still offers the standard
/// windowed sizes and the profile default, so a fresh legacy-style profile opens at 1024 x 768 instead of snapping
/// to the monitor size.
#[test]
fn t_set_20_windowed_list_offers_standard_sizes_with_only_the_current_mode() {
    let root = tempfile::tempdir().unwrap();
    let profile = profile(
        "display_confirm_time = 0\nresolution_filter = { width = [1024, 16384], height = [768, 16384] }\n[defaults]\n'video.window_mode' = 'windowed'\n'video.resolution' = [1024, 768]",
    );
    let doc = &profile.settings().unwrap().document;
    let mut store = SettingsStore::open(root.path(), &profile, false).unwrap();
    store.install_profile(&profile);
    let mut platform = FakePlatform::new(false);
    let monitor_size = PixelSize::new(2560, 1440);
    platform.snapshot.monitors = vec![MonitorInfo {
        name: Some("Only".into()),
        position: (0, 0),
        size: monitor_size,
        work_area: None,
        primary: true,
        current: true,
        scale_factor: 1.0,
        refresh_millihertz: Some(60_000),
        video_modes: vec![VideoModeInfo {
            size: monitor_size,
            bit_depth: 32,
            refresh_millihertz: 60_000,
        }],
    }];
    let (_display, notice) = Display::start(&mut store, Some(doc), &mut platform, Duration::ZERO).unwrap();
    assert_eq!(notice, None);
    assert_eq!(active(&store, "video.resolution"), size(1024, 768));
    assert_eq!(
        platform.applied.last(),
        Some(&WindowMode::Windowed {
            size: Some(PixelSize::new(1024, 768))
        })
    );
}

fn profile(settings: &str) -> Profile {
    let source = MemorySource::new()
        .with(
            MANIFEST_ID,
            "name = 'display-test'\nversion = '1.0.0'\nprofile_api = '1.0'",
        )
        .with("profile/ui/settings.toml", settings);
    Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap()
}

fn edit(setting: &str, value: Value) -> DisplayEdit {
    DisplayEdit {
        setting: setting.into(),
        value: Some(value),
    }
}

fn text(value: &str) -> Value {
    Value::String(value.into())
}
fn size(width: i64, height: i64) -> Value {
    Value::Array(vec![Value::Integer(width), Value::Integer(height)])
}
fn active(store: &SettingsStore, setting: &str) -> Value {
    store.effective(setting).unwrap().value.clone()
}
fn saved(root: &Path, key: &str) -> Option<Value> {
    let file: Table = fs::read_to_string(root.join("settings.toml"))
        .ok()?
        .parse()
        .unwrap();
    let (section, key) = key.split_once('.').unwrap();
    file.get(section)?.get(key).cloned()
}

fn request(
    display: &mut Display,
    store: &mut SettingsStore,
    platform: &mut FakePlatform,
    edits: Vec<DisplayEdit>,
    now: Duration,
) -> Vec<DisplayNotice> {
    let calls = platform.applied.len();
    assert_eq!(display.request(store, edits, now), None);
    assert_eq!(platform.applied.len(), calls);
    display.wait_for_marker().unwrap();
    let mut notices = display.tick(store, platform, now);
    assert!(!notices.is_empty() || platform.applied.len() > calls);
    notices.extend(display.tick(store, platform, now));
    notices
}

fn wait_for_cleanup(
    display: &mut Display,
    store: &mut SettingsStore,
    platform: &mut FakePlatform,
    now: Duration,
) {
    store.wait_for_worker().unwrap();
    assert!(display.tick(store, platform, now).is_empty());
    display.wait_for_marker().unwrap();
    assert!(!store.display_pending_path().exists());
}

#[test]
fn t_set_08_confirm_refuse_escape_timeout_and_recover_on_restart() {
    let root = tempfile::tempdir().unwrap();
    let profile = profile("display_confirm_time = 2.5");
    let doc = &profile.settings().unwrap().document;
    let mut store = SettingsStore::open(root.path(), &profile, false).unwrap();
    let time = Duration::ZERO;
    let mut platform = FakePlatform::new(true);
    let (mut display, notice) = Display::start(&mut store, Some(doc), &mut platform, time).unwrap();
    assert_eq!(notice, None);
    assert_eq!(active(&store, "video.window_mode"), text("windowed"));
    assert_eq!(platform.actual, PixelSize::new(1280, 720));
    assert!(display.tick(&mut store, &mut platform, time).is_empty());

    let edits = vec![
        edit("video.window_mode", text("fullscreen")),
        edit("video.monitor", text("Left")),
        edit("video.resolution", size(1510, 850)),
        edit("video.refresh_rate", Value::Integer(119)),
    ];
    assert_eq!(
        request(&mut display, &mut store, &mut platform, edits, time),
        [DisplayNotice::Confirm(3)]
    );
    assert!(store.display_pending_path().exists());
    assert_eq!(active(&store, "video.window_mode"), text("fullscreen"));
    assert_eq!(active(&store, "video.monitor"), text("Left"));
    assert_eq!(active(&store, "video.resolution"), size(1600, 900));
    assert_eq!(active(&store, "video.refresh_rate"), Value::Integer(120));
    assert_eq!(saved(root.path(), "video.window_mode"), None);
    let one_second = Duration::from_secs(1);
    assert_eq!(
        display.tick(&mut store, &mut platform, one_second),
        [DisplayNotice::Confirm(2)]
    );
    assert!(
        display
            .answer(&mut store, &mut platform, true, one_second)
            .is_empty()
    );
    wait_for_cleanup(&mut display, &mut store, &mut platform, one_second);
    assert_eq!(saved(root.path(), "video.window_mode"), Some(text("fullscreen")));
    assert_eq!(saved(root.path(), "video.resolution"), Some(size(1600, 900)));
    assert_eq!(
        saved(root.path(), "video.refresh_rate"),
        Some(Value::Integer(120))
    );

    // No and Escape both take the host's negative answer path.
    let other = vec![
        edit("video.window_mode", text("borderless")),
        edit("video.monitor", text("Main")),
        edit("video.refresh_rate", Value::Integer(60)),
    ];
    for _ in 0..2 {
        assert_eq!(
            request(&mut display, &mut store, &mut platform, other.clone(), one_second),
            [DisplayNotice::Confirm(3)]
        );
        assert_eq!(platform.actual, PixelSize::new(1920, 1080));
        assert!(
            display
                .answer(&mut store, &mut platform, false, one_second)
                .is_empty()
        );
        wait_for_cleanup(&mut display, &mut store, &mut platform, one_second);
        assert_eq!(active(&store, "video.monitor"), text("Left"));
        assert_eq!(saved(root.path(), "video.monitor"), Some(text("Left")));
    }
    assert_eq!(
        request(&mut display, &mut store, &mut platform, other.clone(), one_second),
        [DisplayNotice::Confirm(3)]
    );
    let timeout = Duration::from_secs(4);
    assert_eq!(
        display.tick(&mut store, &mut platform, timeout),
        [DisplayNotice::CloseConfirmation]
    );
    wait_for_cleanup(&mut display, &mut store, &mut platform, timeout);
    assert_eq!(active(&store, "video.refresh_rate"), Value::Integer(120));

    platform.refuses.push_back(true);
    assert_eq!(
        request(&mut display, &mut store, &mut platform, other.clone(), timeout),
        [DisplayNotice::Failed]
    );
    wait_for_cleanup(&mut display, &mut store, &mut platform, timeout);
    assert_eq!(active(&store, "video.window_mode"), text("fullscreen"));
    assert_eq!(platform.actual, PixelSize::new(1600, 900));

    assert_eq!(
        request(&mut display, &mut store, &mut platform, other, timeout),
        [DisplayNotice::Confirm(3)]
    );
    let marker = store.display_pending_path();
    assert!(DisplayMarker::parse(&fs::read(&marker).unwrap()).is_ok());
    // Simulate a process killed before its clean-exit method runs.
    drop(display);
    drop(store);
    assert!(marker.exists());
    let mut store = SettingsStore::open(root.path(), &profile, false).unwrap();
    let mut restarted = FakePlatform::new(true);
    let (recovered, notice) = Display::start(&mut store, Some(doc), &mut restarted, time).unwrap();
    assert_eq!(notice, Some(DisplayNotice::Recovered));
    assert_eq!(active(&store, "video.window_mode"), text("fullscreen"));
    assert_eq!(active(&store, "video.monitor"), text("Left"));
    assert_eq!(restarted.actual, PixelSize::new(1600, 900));
    recovered.wait_for_marker().unwrap();
    assert!(!marker.exists());
}

#[test]
fn t_set_08_unsupported_startup_and_previous_mode_failure_fall_back() {
    let root = tempfile::tempdir().unwrap();
    let profile = profile("");
    fs::write(
        root.path().join("settings.toml"),
        "format = 1\n[video]\nwindow_mode = 'fullscreen'\nmonitor = 'Disconnected'",
    )
    .unwrap();

    let mut store = SettingsStore::open(root.path(), &profile, false).unwrap();
    let mut platform = FakePlatform::new(false);
    let now = Duration::ZERO;
    let (mut display, notice) = Display::start(&mut store, None, &mut platform, now).unwrap();
    assert_eq!(notice, Some(DisplayNotice::Recovered));
    assert_eq!(active(&store, "video.window_mode"), text("borderless"));
    assert_eq!(active(&store, "video.monitor"), text(""));
    assert_eq!(saved(root.path(), "video.window_mode"), Some(text("fullscreen")));

    platform.refuses.extend([true, true]); // New windowed request, then previous borderless.
    assert_eq!(
        request(
            &mut display,
            &mut store,
            &mut platform,
            vec![edit("video.window_mode", text("windowed"))],
            now
        ),
        [DisplayNotice::Failed]
    );
    wait_for_cleanup(&mut display, &mut store, &mut platform, now);
    assert_eq!(active(&store, "video.window_mode"), text("windowed"));
    assert_eq!(platform.actual, PixelSize::new(1280, 720));
    assert_eq!(saved(root.path(), "video.window_mode"), Some(text("fullscreen")));
}

#[test]
fn t_set_16_and_set_020_first_profile_filter_windowed_work_area_and_immediate_keep() {
    let root = tempfile::tempdir().unwrap();
    let profile = profile(
        "display_confirm_time = 0\nresolution_filter = { width = [1390, 1610] }\n[defaults]\n'video.resolution' = [1550, 900]",
    );
    let doc = &profile.settings().unwrap().document;
    let now = Duration::ZERO;
    let mut store = SettingsStore::open(root.path(), &profile, false).unwrap();
    assert_eq!(active(&store, "video.resolution"), size(1280, 720));
    store.install_profile(&profile);
    let mut platform = FakePlatform::new(true);
    let (mut display, notice) = Display::start(&mut store, Some(doc), &mut platform, now).unwrap();
    assert_eq!(notice, None);
    // Q-984: the profile default is in the windowed list itself, so it is kept rather than snapped to a mode.
    assert_eq!(active(&store, "video.resolution"), size(1550, 900));
    assert_eq!(
        store.effective("video.resolution").unwrap().source,
        Source::Profile
    );
    assert_eq!(saved(root.path(), "video.resolution"), None);

    assert!(
        request(
            &mut display,
            &mut store,
            &mut platform,
            vec![edit("video.monitor", text("Left"))],
            now
        )
        .is_empty()
    );
    wait_for_cleanup(&mut display, &mut store, &mut platform, now);
    // Nothing within its work area passes the width filter (its 1600 x 900 mode and the profile default are
    // taller than it), so the filter is relaxed and the nearest area among the modes and standard sizes is taken.
    assert_eq!(active(&store, "video.resolution"), size(1366, 768));
    assert_eq!(saved(root.path(), "video.monitor"), Some(text("Left")));
    assert_eq!(saved(root.path(), "video.resolution"), Some(size(1366, 768)));
}

#[test]
fn t_set_08_marker_refuses_oversized_truncated_and_out_of_range() {
    assert!(DisplayMarker::parse(&vec![b'#'; 8 * 1024 + 1]).is_err());
    assert!(DisplayMarker::parse(b"[previous]\nresolution = [1280,").is_err());
    let bad = b"[previous]\nwindow_mode = 'borderless'\nmonitor = ''\nresolution = [0, 720]\nrefresh_rate = 0\n[new]\nwindow_mode = 'windowed'\nmonitor = ''\nresolution = [1280, 720]\nrefresh_rate = 0";
    assert!(DisplayMarker::parse(bad).is_err());
}

#[test]
fn t_set_08_failed_confirm_save_rolls_back_and_keeps_recovery_until_durable() {
    let root = tempfile::tempdir().unwrap();
    let profile = profile("display_confirm_time = 1");
    let mut store = SettingsStore::open(root.path(), &profile, false).unwrap();
    let mut platform = FakePlatform::new(true);
    let now = Duration::ZERO;
    let doc = &profile.settings().unwrap().document;
    let (mut display, _) = Display::start(&mut store, Some(doc), &mut platform, now).unwrap();
    assert_eq!(
        request(
            &mut display,
            &mut store,
            &mut platform,
            vec![edit("video.resolution", size(1600, 900))],
            now,
        ),
        [DisplayNotice::Confirm(1)]
    );
    let settings_path = root.path().join("settings.toml");
    fs::create_dir(&settings_path).unwrap();
    assert!(display.answer(&mut store, &mut platform, true, now).is_empty());
    store.wait_for_worker().unwrap();
    assert!(
        display
            .tick(&mut store, &mut platform, now)
            .contains(&DisplayNotice::Failed)
    );
    assert_eq!(active(&store, "video.resolution"), size(1280, 720));
    assert_eq!(platform.actual, PixelSize::new(1280, 720));
    assert!(store.display_pending_path().exists());
    fs::remove_dir(settings_path).unwrap();
    let saved_ok = store.quit_and_wait();
    assert!(saved_ok);
    display.quitting(saved_ok);
    display.wait_for_marker().unwrap();
    assert!(!store.display_pending_path().exists());
    assert_eq!(saved(root.path(), "video.resolution"), None);
}
