//! Shared fixtures for `front_runtime` and `front_states`.

#![allow(dead_code)]

use std::time::Duration;

use cs_client::front::{
    FrontOptions, FrontRuntime, Screen, ScreenAction, StartupChecks,
    messages::{Credential, StatPoints},
    roles::FrontContent,
    stub::StubConfig,
};
use cs_engine::{clock::FrameClock, frame::FrameLoop};
use cs_profile::{
    MANIFEST_ID, MemorySource, Profile,
    engine::{engine_tables, profile_schema},
};

pub const MANIFEST: &str = "name = 'test'\nversion = '1.0.0'\nprofile_api = '1.0'\n";
pub const STUB: &str = r#"
account = { name = "sample", password = "fixture" }
worlds = [{ id = 1, name = "Test world" }]
last_winner = 1
[answers.create]
result = "ok"
level = 2
[answers.zone_ready]
delay = 0.2
"#;

pub fn defaults() -> Profile {
    Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap())
}

pub fn profile(source: &MemorySource) -> Result<Profile, cs_profile::LoadError> {
    Profile::load(source, &profile_schema().unwrap(), &engine_tables().unwrap())
}

pub fn fixture(files: &[(&str, &str)]) -> MemorySource {
    let mut source = MemorySource::new().with(MANIFEST_ID, MANIFEST);
    for (id, value) in files {
        source.insert(*id, *value);
    }
    source
}

pub fn stub_runtime(source: &MemorySource) -> FrontRuntime {
    let profile = profile(source).unwrap();
    let options = FrontOptions {
        startup: StartupChecks {
            developer: true,
            manifests_match: false,
            launch_token_valid: false,
        },
        ..FrontOptions::default()
    };
    let stub = StubConfig::parse(STUB.as_bytes())
        .unwrap()
        .into_port(
            cs_profile::engine::front::character_slots(&profile),
            profile.str("front.world_list.separator").unwrap_or_default(),
        )
        .unwrap();
    FrontRuntime::new(
        options,
        defaults(),
        FrontContent::load(profile, source),
        Box::new(stub),
    )
    .unwrap()
}

pub fn frames(headless: bool) -> FrameLoop {
    FrameLoop::new(
        FrameClock::new(Duration::from_millis(100), Some("0.05".parse().unwrap())),
        headless,
    )
}

pub fn walk_to(front: &mut FrontRuntime, frames: &mut FrameLoop, screen: Screen) {
    for _ in 0..60 {
        if front.screen() == screen {
            return;
        }
        frames.run(front);
    }
    panic!("expected {screen:?}, got {:?}", front.state());
}

pub fn login(front: &mut FrontRuntime, frames: &mut FrameLoop, next: Screen) {
    front.queue_action(ScreenAction::LoginSubmit {
        account: Credential("sample".into()),
        password: Credential("fixture".into()),
    });
    for _ in 0..20 {
        frames.run(front);
        if !front.worlds().is_empty() {
            break;
        }
    }
    assert_eq!(front.worlds().len(), 1);
    front.queue_action(ScreenAction::WorldListConnect { world: 1 });
    walk_to(front, frames, next);
}

pub fn create(front: &mut FrontRuntime, frames: &mut FrameLoop) {
    front.queue_action(ScreenAction::SelectCreate);
    front.queue_action(ScreenAction::CreateSet {
        race: 1,
        class: 1,
        face: 0,
        hair: 0,
        points: Vec::<StatPoints>::new(),
        name: "Tester".into(),
    });
    front.queue_action(ScreenAction::CreateSubmit);
    frames.run(front);
    frames.run(front);
    assert_eq!(front.state().slots[0].as_ref().unwrap().level, 2);
}
