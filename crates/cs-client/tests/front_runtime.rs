#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

//! Engine frame tests on the front runtime, and the one test that runs the client binary. The front-end
//! screen tests run in process in `front_states`.

use std::time::Duration;

use cs_engine::{
    clock::{FrameClock, FrameTime},
    loading::{ApplyBudget, LoadState, Loading, LoadingContext, LoadingPhase},
    sets::{FrontNeed, FrontSet, LoadClass},
};
#[cfg(all(feature = "dev", target_os = "linux"))]
use cs_profile::MANIFEST_ID;

// Only the client-binary test uses the shared fixtures.
#[cfg(all(feature = "dev", target_os = "linux"))]
#[path = "front_runtime/support.rs"]
mod support;
#[cfg(all(feature = "dev", target_os = "linux"))]
use support::*;

#[test]
fn eng_024_dt_representation_and_real_clamping() {
    let clock = cs_platform::clock::ManualClock::new();
    let mut frames = FrameClock::with_source(clock.clone(), Duration::from_millis(100), None);
    clock.advance(Duration::from_secs(1));
    assert_eq!(frames.begin().dt, 0.0);
    clock.advance(Duration::from_secs(3));
    assert!(matches!(
        frames.begin(),
        FrameTime {
            now: 4.0,
            dt: 0.1,
            clamped: true,
            ..
        }
    ));
    let mut fixed = FrameClock::new(Duration::ZERO, Some("0.033333333".parse().unwrap()));
    let first = fixed.begin();
    assert_eq!(first.dt.to_bits() + 1, (1.0_f32 / 30.0).to_bits());
    assert_eq!(first.now, 0.0);
    assert_eq!(fixed.begin().now, f64::from(first.dt));
    for s in ["0.0001", "0.100001", "NaN", "inf", "-1"] {
        assert!(s.parse::<cs_engine::clock::FixedStep>().is_err());
    }
}

#[test]
fn eng_067_and_070_to_073_front_sets_and_completions() {
    use std::sync::{Arc, mpsc};
    let (set, class) = FrontNeed::Strings.policy();
    assert_eq!(
        (set, class),
        (Some(FrontSet::Session), LoadClass::Blocking(LoadingPhase::Start))
    );
    let mut sets = cs_engine::sets::FrontSets::default();
    let id = "strings/en/ui.csstr".parse().unwrap();
    let asset = Arc::new(vec![1]);
    sets.hold(FrontSet::Session, id, asset.clone());
    assert_eq!(Arc::strong_count(&asset), 2);
    sets.release(FrontSet::Session);
    assert_eq!(Arc::strong_count(&asset), 1);

    let (sender, receiver) = mpsc::channel();
    let budget = ApplyBudget {
        apply: Duration::from_millis(30),
        wait: Duration::from_millis(30),
    };
    let mut loading = Loading::new();
    loading.request(1, class, 3);
    loading.request(2, class, 1);
    loading.request(3, LoadClass::Normal, 25);
    sender.send((1, LoadState::Ready)).unwrap();
    loading.apply_completions(LoadingContext::Play, budget, &receiver, |load, (id, state)| {
        load.set_state(id, state);
    });
    assert_eq!(loading.fraction(LoadingPhase::Start), 0.75);
    loading.request(4, class, 12);
    assert_eq!(loading.fraction(LoadingPhase::Start), 0.75);
    for id in [2, 4] {
        sender.send((id, LoadState::Failed)).unwrap();
    }
    loading.apply_completions(LoadingContext::Startup, budget, &receiver, |load, (id, state)| {
        load.set_state(id, state);
    });
    assert!(loading.blocking_done());
    assert!(!loading.all_loaded());
    loading.set_pending_uploads(1);
    sender.send((3, LoadState::Ready)).unwrap();
    loading.wait_all(LoadingContext::CaptureSetup, Duration::ZERO, &receiver, |_, _| {});
    assert!(!loading.all_loaded());
    loading.wait_all(
        LoadingContext::CaptureSetup,
        Duration::from_millis(30),
        &receiver,
        |load, (id, state)| {
            load.set_state(id, state);
            load.set_pending_uploads(0);
        },
    );
    assert!(loading.all_loaded());
    assert_eq!(loading.fraction(LoadingPhase::Start), 1.0);
}

#[cfg(all(feature = "dev", target_os = "linux"))]
#[test]
fn t_gst_03_dev_headless_cli_boots_folder_to_login_and_parses_stub() {
    use std::{fs, process::Command};

    let root = tempfile::tempdir().unwrap();
    let content = root.path().join("content");
    fs::create_dir_all(content.join("profile/front")).unwrap();
    fs::write(content.join(MANIFEST_ID), MANIFEST).unwrap();
    fs::write(
        content.join("profile/front/splash.toml"),
        "groups = [{ id = 'logo', fade_in = 1, hold = 1, fade_out = 1 }]",
    )
    .unwrap();
    let stub = root.path().join("stub.toml");
    fs::write(&stub, STUB).unwrap();
    let run = |flags: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_cs-client"))
            .args(["--headless", "--content"])
            .arg(&content)
            .arg("--front-stub")
            .arg(&stub)
            .args(flags)
            .env("XDG_CONFIG_HOME", root.path())
            .env("XDG_STATE_HOME", root.path())
            .output()
            .unwrap()
    };
    let output = run(&["--fixed-dt", "0.05"]);
    assert!(output.status.success(), "{output:?}");
    let log_path = fs::read_dir(root.path().join("crescentsiege/logs"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| cs_platform::log::parse_log_file_name("client", name))
                .is_some_and(|(_, part)| part.get() == 1)
        })
        .expect("expected a timestamped client log");
    let log = fs::read_to_string(&log_path).unwrap();
    assert!(log.contains("headless startup reached login"));

    let output = run(&["--fixed-dt", "nan"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("--fixed-dt"));
    fs::write(&stub, "[answers.login]\nresult='unknown'").unwrap();
    let output = run(&[]);
    assert_eq!(output.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&output.stderr).contains("invalid front stub"));
}

#[test]
fn eng_071_wait_in_play_obeys_the_developer_build_setting() {
    let (_sender, receiver) = std::sync::mpsc::channel::<u64>();
    let mut loading = Loading::with_developer_checks(false);
    loading.wait_all(
        LoadingContext::Play,
        Duration::from_secs(10),
        &receiver,
        |_, _| {
            panic!("play must return without consuming requests");
        },
    );
    let failed = std::panic::catch_unwind(|| {
        let mut loading = Loading::with_developer_checks(true);
        loading.wait_all(LoadingContext::Play, Duration::ZERO, &receiver, |_, _| {});
    });
    assert!(failed.is_err());
}
