#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use cs_profile::Profile;
use cs_profile::engine::entities::{EntitySettings, NpcPace};
use cs_profile::engine::{engine_tables, profile_schema};
use cs_proto::{EntityMove, MoveMode};
use cs_world::animation::SpeedLimits;
use cs_world::entities::{EntityStore, Kind, MoveSample, Outfit, Spawn, Speeds, Traits};
use cs_world::movement::Mode;
use glam::Vec3;

use super::{Drawn, Pace};
use crate::zone::npc::combat::{self, Reach};

const HZ: u16 = 20;
const SPEEDS: [f32; 2] = [2.0, 5.0];

fn defaults() -> Profile {
    Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap())
}

/// A profile with distance pacing: 0.85 of the distance over 1.5 s, no catch-up, no hold.
fn paced_settings() -> EntitySettings {
    EntitySettings {
        npc_pace: NpcPace::Distance,
        pace_factor: 0.85,
        pace_interval: 1.5,
        catch_up: 1.0,
        hold_time: 0.0,
        ..Default::default()
    }
}

fn step(to: [f32; 3], mode: MoveMode, speed: Option<f32>) -> EntityMove {
    EntityMove {
        id: 7,
        tick: 0,
        position: to,
        heading: 0.0,
        mode,
        speed,
    }
}

/// The server's side of one NPC: its position (the step's end) and what it draws.
struct Server {
    end: [f32; 3],
    drawn: Drawn,
    pace: Pace,
}

impl Server {
    fn new(at: [f32; 3], pace: Pace) -> Self {
        Self {
            end: at,
            drawn: Drawn::default(),
            pace,
        }
    }

    /// As `behaviour::apply_motion`: the step starts at the point drawn now.
    fn send(&mut self, movement: &EntityMove, tick: u64) {
        let start = self.shown(tick);
        self.drawn.begin(start, movement, SPEEDS, tick, self.pace);
        self.end = movement.position;
    }

    fn shown(&self, tick: u64) -> [f32; 3] {
        self.drawn.shown(self.end, tick, HZ, self.pace)
    }
}

/// The client's entity store (cs-world, ENT-030 to ENT-033) holding one monster.
fn client(settings: EntitySettings, at: [f32; 3]) -> EntityStore {
    let mut store = EntityStore::new(settings, SpeedLimits::default());
    let spawn = Spawn {
        id: 7,
        kind: Kind::Monster,
        template: 1,
        name: String::new(),
        position: Vec3::from(at),
        heading: 0.0,
        nation: 2,
        level: 1,
        hp_pct: 100,
        state: 0,
        outfit: Outfit::default(),
        player: None,
        social: None,
        standing: None,
        companion: None,
        zone_object: None,
        arrival: None,
    };
    let traits = Traits {
        speeds: Speeds {
            walk: SPEEDS[0],
            run: SPEEDS[1],
            back: SPEEDS[0],
        },
        template_object: None,
        turns: true,
        look: None,
        model: None,
        scale: 1.0,
        height: 1.8,
        look_height: None,
        look_radius: None,
        radius: 0.5,
        reach_radius: Some(0.5),
        death_effect: None,
        remove_on_death: false,
        sounds: Default::default(),
        look_opacity: 1.0,
        hostile: true,
        platform: false,
    };
    store.spawn(spawn, traits, 0.0).unwrap();
    store.entered();
    store
}

fn mode(mode: MoveMode) -> Mode {
    match mode {
        MoveMode::Walk => Mode::Walk,
        MoveMode::Run => Mode::Run,
        MoveMode::Back => Mode::Back,
        MoveMode::Stop => Mode::Stopped,
    }
}

/// Q-1560, WLD-080: under `distance` the server's drawn point is the client store's displayed
/// position, tick by tick, for the same samples: steady steps, a turn, a sample before the
/// previous step is drawn out, a `stop` where the NPC is still short of its goal and a `stop` at
/// a new point (both keep v), with distance-paced keys, the key defaults (catch-up) and a snap.
#[test]
fn q_1560_distance_pace_draws_where_the_client_store_draws_tick_by_tick() {
    let snapping = EntitySettings {
        snap_min: 1.0,
        snap_time: 0.8,
        ..paced_settings()
    };
    let defaults = EntitySettings {
        npc_pace: NpcPace::Distance,
        ..Default::default()
    };
    let samples = [
        (1, [3.0, 0.0, 0.0], MoveMode::Run, Some(2.0)),
        (31, [6.0, 0.0, 0.0], MoveMode::Run, Some(2.0)),
        (61, [6.0, 0.0, 3.0], MoveMode::Run, Some(7.0)),
        (100, [1.0, 0.0, 5.0], MoveMode::Walk, None),
        (140, [1.0, 0.0, 5.0], MoveMode::Stop, None),
        (150, [2.0, 0.0, 6.0], MoveMode::Stop, None),
        (200, [9.0, 0.0, 6.0], MoveMode::Run, Some(4.0)),
    ];
    for (name, settings) in [
        ("paced", paced_settings()),
        ("defaults", defaults),
        ("snap", snapping),
    ] {
        let at = [0.0, 0.0, 0.0];
        let mut server = Server::new(at, Pace::from_settings(&settings));
        let mut store = client(settings, at);
        let dt = 1.0 / f32::from(HZ);
        let mut snapped = false;
        for tick in 1..=300_u64 {
            // The frame of this tick, then the tick's sample.
            store.advance(tick as f64 * f64::from(dt), dt, |_| None);
            if let Some(&(_, to, kind, speed)) = samples.iter().find(|sample| sample.0 == tick) {
                server.send(&step(to, kind, speed), tick);
                store
                    .move_remote(
                        7,
                        MoveSample {
                            tick: tick as u32,
                            position: Vec3::from(to),
                            heading: 0.0,
                            mode: mode(kind),
                            speed,
                        },
                    )
                    .unwrap();
            }
            let drawn = store.get(7).unwrap().motion.displayed.position;
            let shown = server.shown(tick);
            if tick == 2 {
                snapped = drawn == Vec3::from(server.end);
            }
            assert!(
                (drawn.x - shown[0]).abs() < 1e-3 && (drawn.z - shown[2]).abs() < 1e-3,
                "{name} tick {tick}: client {drawn:?}, server {shown:?}"
            );
        }
        // Only the snap case snapped its first step (3 m is beyond max(1 m, 0.8 s at 1.7 m/s)).
        assert_eq!(snapped, name == "snap", "{name}");
    }
}

/// WLD-080 (Q-1560): a monster mid-step under `distance` is drawn 0.15 of the step behind the
/// linear point (distance-paced keys, 3 m step sent at 2 m/s), and `reported` keeps the linear point.
#[test]
fn q_1560_mid_step_point_trails_the_linear_point_under_distance_only() {
    let start = [10.0, 0.0, 4.0];
    let end = [13.0, 0.0, 4.0];
    let mut paced = Server::new(start, Pace::from_settings(&paced_settings()));
    let mut linear = Server::new(start, Pace::load(&defaults()));
    assert_eq!(linear.pace, Pace::Linear);
    for server in [&mut paced, &mut linear] {
        server.send(&step(end, MoveMode::Run, Some(2.0)), 100);
        assert_eq!(server.shown(100), start);
    }
    // Half the step time (15 ticks): v = 0.85 × 3 ÷ 1.5 = 1.7 m/s against 2 m/s.
    assert!(
        (paced.shown(115)[0] - 11.275).abs() < 1e-4,
        "{:?}",
        paced.shown(115)
    );
    assert!(
        (linear.shown(115)[0] - 11.5).abs() < 1e-4,
        "{:?}",
        linear.shown(115)
    );
    // The step time: linear has arrived, the paced point is 0.15 of the step short.
    assert_eq!(linear.shown(130), end);
    assert!(
        (paced.shown(130)[0] - 12.55).abs() < 1e-4,
        "{:?}",
        paced.shown(130)
    );
    // The next step starts from the drawn point: v = 0.85 × 3.45 ÷ 1.5.
    paced.send(&step([16.0, 0.0, 4.0], MoveMode::Run, Some(2.0)), 130);
    let v = 0.85 * 3.45 / 1.5;
    assert!(
        (paced.shown(160)[0] - (12.55 + v * 1.5)).abs() < 1e-3,
        "{:?}",
        paced.shown(160)
    );
    // Arrival after the stream ends, then it stays.
    assert_eq!(paced.shown(200), [16.0, 0.0, 4.0]);
}

/// WLD-080 (Q-1560): both reach tests (the reach gap and the centre limit) measure the drawn
/// point. A monster moving away is attackable at the paced point and not at the linear one; one
/// coming closer is the reverse. Under the default pace the linear point decides, as before.
#[test]
fn q_1560_both_reach_tests_use_the_paced_point_moving_away_and_closer() {
    let settings = combat::Settings::load(&defaults());
    let player = [6.0, 0.0, 4.0];
    // Default radii: the gap is the centre distance less 0.5 × (0.5 + 0.5).
    let check = |point: [f32; 3], reach: f64, limit: f64| {
        Reach::new(&settings, player, point, 0.5, (reach, limit)).check()
    };
    // (from, to, reach, centre limit, attackable at the paced point, attackable at the linear one)
    let cases = [
        // Away: 6 m step, 10 ticks in: paced 5.7 m, linear 6.0 m from the player.
        ([10.0, 0.0, 4.0], [16.0, 0.0, 4.0], 5.35, 0.0, true, false),
        ([10.0, 0.0, 4.0], [16.0, 0.0, 4.0], 100.0, 5.85, true, false),
        // Closer: paced 8.3 m, linear 8.0 m.
        ([16.0, 0.0, 4.0], [10.0, 0.0, 4.0], 7.6, 0.0, false, true),
        ([16.0, 0.0, 4.0], [10.0, 0.0, 4.0], 100.0, 8.15, false, true),
    ];
    for (from, to, reach, limit, paced_ok, linear_ok) in cases {
        let mut paced = Server::new(from, Pace::from_settings(&paced_settings()));
        let mut linear = Server::new(from, Pace::load(&defaults()));
        for server in [&mut paced, &mut linear] {
            server.send(&step(to, MoveMode::Run, Some(4.0)), 0);
        }
        let refusal = if limit > 0.0 {
            "attack_centre_limit"
        } else {
            "out_of_reach"
        };
        let expect = |ok: bool| if ok { Ok(()) } else { Err(refusal) };
        assert_eq!(
            check(paced.shown(10), reach, limit),
            expect(paced_ok),
            "{from:?} paced"
        );
        assert_eq!(
            check(linear.shown(10), reach, limit),
            expect(linear_ok),
            "{from:?} linear"
        );
        // The step's end, where the server position already is, decides the other way (Q-1129).
        assert_eq!(check(to, reach, limit).is_ok(), !paced_ok, "{from:?} end");
    }
}

/// ENT-031 (Q-2683): a `stop` never takes its own `speed` field. Under `reported` an NPC running at 5 m/s that is
/// sent a stop 0.4 m ahead of its drawn point with `speed` 0 is drawn on at 5 m/s and reaches the point after 0.08 s,
/// not at once. Under `distance` a stop with `speed` 0 keeps the last moving v, and one before any moving sample takes
/// the way in 1 s (Q-2681): the server draws where the client store draws, tick by tick.
#[test]
fn q_2683_a_stop_keeps_the_last_pace_whatever_its_speed() {
    let mut linear = Server::new([0.0; 3], Pace::Linear);
    linear.send(&step([0.0, 0.0, 10.0], MoveMode::Run, Some(5.0)), 10);
    let shown = linear.shown(11)[2];
    assert!((shown - 0.25).abs() < 1e-5, "{shown}");
    linear.send(&step([0.0, 0.0, shown + 0.4], MoveMode::Stop, Some(0.0)), 11);
    // 0.05 s on it is 0.15 m short; 0.1 s on (past 0.08 s) it is there.
    assert!(
        (linear.shown(12)[2] - (shown + 0.25)).abs() < 1e-5,
        "{:?}",
        linear.shown(12)
    );
    assert_eq!(linear.shown(13), [0.0, 0.0, shown + 0.4]);
    // With no moving sample before it, a stop is drawn at the walk speed.
    let mut first = Server::new([0.0; 3], Pace::Linear);
    first.send(&step([0.0, 0.0, 1.0], MoveMode::Stop, Some(0.0)), 0);
    assert!((first.shown(5)[2] - 0.5).abs() < 1e-5, "{:?}", first.shown(5));

    let samples = [
        (1, [0.0, 0.0, 1.5], MoveMode::Stop, Some(0.0)),
        (30, [2.0, 0.0, 1.5], MoveMode::Stop, Some(0.0)),
        (60, [5.0, 0.0, 1.5], MoveMode::Run, Some(4.0)),
        (70, [5.5, 0.0, 2.0], MoveMode::Stop, Some(0.0)),
    ];
    let settings = paced_settings();
    let mut server = Server::new([0.0; 3], Pace::from_settings(&settings));
    let mut store = client(settings, [0.0; 3]);
    let dt = 1.0 / f32::from(HZ);
    for tick in 1..=150_u64 {
        store.advance(tick as f64 * f64::from(dt), dt, |_| None);
        if let Some(&(_, to, kind, speed)) = samples.iter().find(|sample| sample.0 == tick) {
            server.send(&step(to, kind, speed), tick);
            store
                .move_remote(
                    7,
                    MoveSample {
                        tick: tick as u32,
                        position: Vec3::from(to),
                        heading: 0.0,
                        mode: mode(kind),
                        speed,
                    },
                )
                .unwrap();
        }
        let drawn = store.get(7).unwrap().motion.displayed.position;
        let shown = server.shown(tick);
        assert!(
            (drawn.x - shown[0]).abs() < 1e-3 && (drawn.z - shown[2]).abs() < 1e-3,
            "tick {tick}: client {drawn:?}, server {shown:?}"
        );
        // The first stop is still on its way after 0.5 s.
        if tick == 11 {
            assert!(shown[2] > 0.0 && shown[2] < 1.5, "{shown:?}");
        }
    }
}
