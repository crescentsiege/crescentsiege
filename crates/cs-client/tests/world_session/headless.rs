//! ENG-014 and ENG-024: a headless client (no window, GPU or audio device) through a scripted world session.

use std::{sync::Arc, time::Duration};

use cs_audio::{
    SoundBuffer,
    mixer::{Group, Play, VoiceTarget},
};
use cs_engine::{
    assets::manager::{AssetConfig, AssetState, Budget},
    loading::LoadingPhase,
    tasks::PoolConfig,
};
use cs_pack_core::AssetKind;
use cs_platform::input::KeyCode;

use super::*;

/// `--fixed-dt 0.033333333`: 30 frames per second (ENG-024).
const STEP_30: &str = "0.033333333";

/// A constant mono signal, so a rendered sample is the voice's gain.
struct Level(Vec<f32>);

impl SoundBuffer for Level {
    fn sample_rate(&self) -> u32 {
        cs_audio::mixer::SAMPLE_RATE
    }
    fn channels(&self) -> u16 {
        1
    }
    fn samples(&self) -> &[f32] {
        &self.0
    }
    fn loop_points(&self) -> Option<std::ops::Range<u64>> {
        None
    }
}

/// Runs frames, draining the pool as a headless host does between frames, until `done`.
fn run_headless_until(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    tasks: &cs_client::tasks::ClientTasks,
    phases: &mut Vec<LoadingPhase>,
    done: impl Fn(&FrontRuntime) -> bool,
) {
    for _ in 0..400 {
        if done(front) {
            return;
        }
        clock.run(front);
        tasks.drain();
        if let Some(phase) = front.loading_phase()
            && phases.last() != Some(&phase)
        {
            phases.push(phase);
        }
        if front.screen() == Screen::World {
            front.step_world(&FlatWorld, VIEWPORT);
        }
    }
    assert!(done(front), "condition not reached: {:?}", front.state());
}

/// ENG-014: nothing of a GPU kind was requested, charged or uploaded.
fn assert_no_gpu_data(front: &mut FrontRuntime) {
    let stats = front.stats_snapshot();
    let assets = stats.assets.clone().unwrap();
    for kind in [AssetKind::Texture, AssetKind::Mesh] {
        for state in AssetState::ALL {
            assert_eq!(assets.entries(kind, state), 0, "{kind:?} {state:?}");
        }
    }
    for budget in [
        Budget::Texture,
        Budget::Mesh,
        Budget::Character,
        Budget::Terrain,
        Budget::Zone,
        Budget::Effect,
        Budget::Renderer,
    ] {
        assert_eq!(assets.charge(budget).charge, 0, "{budget:?}");
    }
    assert_eq!(stats.upload_frame, None, "a headless client uploads nothing");
    assert_eq!(front.frame_upload().uploaded(), 0);
}

/// T-ENG-17 (ENG-014): with no window, GPU or audio device the client logs in, enters the world through the
/// loading screen without preparing GPU data, runs voices, fades and gains on its silent mixer at F7, and
/// changes zone.
#[test]
fn t_eng_17_headless_client_enters_measures_its_silent_mixer_and_changes_zone() {
    let tasks = cs_client::tasks::ClientTasks::start(
        &PoolConfig::new(2, 65_536, 512).unwrap(),
        AssetConfig::default(),
    )
    .unwrap();
    let script = WorldScript::new(OWN).at(
        120,
        ServerMessage::ZoneChange {
            zone: 15,
            position: [4.0, 0.0, 6.0],
            heading: 1.0,
        },
    );
    let source = fixture::source(false, false).unwrap();
    // The harness's frame loop is headless: F2 reads no OS events and F9 is skipped (ENG-014).
    let (mut front, mut clock, _) = prepare_movement_session(stub(script, ""), &source, STEP_30, |_| {});
    front.install_task_stats(tasks.sender());
    front.install_assets(tasks.assets());

    let mut phases = Vec::new();
    run_headless_until(&mut front, &mut clock, &tasks, &mut phases, |front| {
        front.screen() == Screen::Login
    });
    front.queue_action(ScreenAction::LoginSubmit {
        account: Credential(fixture::ACCOUNT.into()),
        password: Credential(fixture::PASSWORD.into()),
    });
    run_headless_until(&mut front, &mut clock, &tasks, &mut phases, |front| {
        !front.worlds().is_empty()
    });
    front.queue_action(ScreenAction::WorldListConnect { world: 1 });
    run_headless_until(&mut front, &mut clock, &tasks, &mut phases, |front| {
        front.screen() == Screen::CharacterSelect
    });
    front.queue_action(ScreenAction::SelectStart);
    run_headless_until(&mut front, &mut clock, &tasks, &mut phases, |front| {
        front.screen() == Screen::World
    });
    assert!(phases.contains(&LoadingPhase::Zone), "{phases:?}");
    assert_eq!(front.world_player().unwrap().zone, 14);
    assert_no_gpu_data(&mut front);

    // F7 advances the mixer by the frame's samples with no device; a fade's gain is measured from its voice.
    let fade = Duration::from_secs(1);
    let mut play = Play::new(1, VoiceTarget::Ui, Group::Effects);
    play.gain = 1.0;
    play.fade_in = fade;
    let clip = cs_audio::mixer::Clip::new(Arc::new(Level(vec![1.0; 96_000]))).unwrap();
    let voice = front.mixer().play_clip(play, clip).unwrap().unwrap();
    let started = front.audio_sample_frame();
    for _ in 0..15 {
        clock.run(&mut front);
    }
    let elapsed = front.audio_sample_frame() - started;
    // Fifteen frames of the 32-bit step 0.0333333313 s: 24,000 samples less the carried fraction.
    assert!((23_999..=24_000).contains(&elapsed), "{elapsed} samples");
    let mut sample = [[0.0; 2]; 1];
    front.mixer().render(&mut sample);
    let half = sample[0][0];
    for _ in 0..30 {
        clock.run(&mut front);
    }
    front.mixer().render(&mut sample);
    let full = sample[0][0];
    assert!(full > 0.0, "the voice is audible on the silent mixer");
    let expected = elapsed as f32 / cs_audio::mixer::SAMPLE_RATE as f32;
    assert!(
        (half / full - expected).abs() < 1e-3,
        "{half} of {full} after {elapsed} samples"
    );
    front.mixer().stop(voice, Duration::ZERO);

    // ZON-020's zone change runs the loading screen again, still without GPU data.
    phases.clear();
    run_headless_until(&mut front, &mut clock, &tasks, &mut phases, |front| {
        front.screen() == Screen::World && front.world_player().unwrap().zone == 15
    });
    assert!(phases.contains(&LoadingPhase::Zone), "{phases:?}");
    assert_no_gpu_data(&mut front);
    tasks.quit();
}

/// One frame of a session, compared bit for bit: the frame clock, each entity's displayed motion and animation
/// layers, the own controls' animation, and the mixer's sample clock and voices.
fn frame_record(front: &FrontRuntime) -> String {
    let time = front.front_time();
    let mut record = format!(
        "{} {} {} {:?} {:?} {:?}",
        time.number,
        time.now.to_bits(),
        time.dt.to_bits(),
        front.screen(),
        front.audio_sample_frame(),
        front.world_controls().map(|controls| {
            let (id, name, rate) = controls.animation();
            (id, name, rate.to_bits())
        }),
    );
    if let Some(store) = front.world_entities() {
        for entity in store.own_entity().into_iter().chain(store.remote()) {
            let shown = &entity.motion.displayed;
            record.push_str(&format!(
                " | {} {:?} {} {:?} {} {:?}",
                entity.id,
                shown.position.to_array().map(f32::to_bits),
                shown.heading.to_bits(),
                shown.movement,
                shown.animation_rate.to_bits(),
                entity.animation_layers(),
            ));
        }
    }
    record
}

fn scripted_session_frames() -> Vec<String> {
    let script = WorldScript::new(OWN)
        .at(0, entity_spawn(OTHER, EntityKind::Npc, [1.0, 0.0, 4.0]))
        .at(0, entity_spawn(12, EntityKind::Player, [5.0, 0.0, 0.0]))
        .at(
            60,
            entity_move(OTHER, 60, [3.0, 0.0, 7.0], 1.0, MoveMode::Walk, None),
        )
        .at(75, entity_move(12, 75, [9.0, 0.0, 2.0], 0.5, MoveMode::Run, None))
        .at(
            100,
            entity_move(OTHER, 100, [6.0, 0.0, 9.5], 2.0, MoveMode::Run, Some(4.0)),
        );
    let source = fixture::source(false, false).unwrap();
    let (mut front, mut clock, _) = movement_session_at_step(script, &source, STEP_30, |_| {});
    let start = store(&front).own_entity().unwrap().motion.displayed.position;
    let other_start = store(&front).get(OTHER).unwrap().motion.displayed.position;
    let mut frames = Vec::new();
    for frame in 0..120 {
        match frame {
            5 => key(&mut front, KeyCode::KeyW, true),
            50 => key(&mut front, KeyCode::KeyW, false),
            60 => key(&mut front, KeyCode::KeyD, true),
            75 => key(&mut front, KeyCode::KeyD, false),
            _ => {}
        }
        step_player(&mut front, &mut clock);
        frames.push(frame_record(&front));
    }
    let own = store(&front).own_entity().unwrap().motion.displayed.position;
    assert!(own.distance(start) > 1.0, "the own player walked: {own:?}");
    let other = store(&front).get(OTHER).unwrap().motion.displayed.position;
    assert!(other.distance(other_start) > 1.0, "the remote moved: {other:?}");
    frames
}

/// T-ENG-03 (ENG-024): the same scripted world session at `--fixed-dt` 1/30 runs twice with identical frames:
/// every frame's time stamp and dt, each entity's displayed position, heading and gait, its animation layers and
/// rate, and the mixer's sample clock. Headless, the client draws no character clips, plays no effects and starts
/// no sounds, so those are covered where they run (T-FXR-04's seeded particles, T-AUD-04's seeded choices).
#[test]
fn t_eng_03_a_fixed_step_scripted_session_runs_twice_with_identical_frames() {
    let first = scripted_session_frames();
    let second = scripted_session_frames();
    assert_eq!(first.len(), second.len());
    for (frame, (a, b)) in first.iter().zip(&second).enumerate() {
        assert_eq!(a, b, "frame {frame} differs");
    }
    // The clock steps by exactly the 32-bit step, with no pacing wait.
    let step: f32 = STEP_30.parse().unwrap();
    assert!(first[1].contains(&format!(" {} ", step.to_bits())));
}
