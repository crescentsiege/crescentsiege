#![allow(clippy::unwrap_used)]

use super::*;
use crate::collision::{FaceTest, segment_hit};
use cs_profile::{
    Profile,
    engine::{engine_tables, profile_schema},
};

struct Ground<'a> {
    height: fn(Vec2) -> f32,
    edge: Option<f32>,
    walls: &'a [[Vec3; 3]],
    surface: Option<Hit>,
    characters: &'a [CharacterContact<'a>],
    uphill_refused: bool,
}

impl MovementWorld for Ground<'_> {
    fn inside(&self, point: Vec2) -> bool {
        self.edge.is_none_or(|edge| point.y <= edge)
    }

    fn terrain_height(&self, point: Vec2) -> Option<f32> {
        self.inside(point).then(|| (self.height)(point))
    }

    fn terrain_allows(&self, from: Vec2, to: Vec2) -> bool {
        !self.uphill_refused || to.y < from.y
    }

    fn surface(&self, _: Vec2, _: f32) -> Option<Hit> {
        self.surface
    }

    fn probe(&self, from: Vec3, direction: Vec3, metres: f32, height: Option<f32>) -> Option<Hit> {
        let from = from + Vec3::Y * height.unwrap_or(0.5);
        self.walls
            .iter()
            .filter_map(|wall| {
                segment_hit(
                    from,
                    from + direction * (metres + 0.1),
                    *wall,
                    FaceTest::Front,
                    0.0,
                )
            })
            .min_by(|a, b| a.t.total_cmp(&b.t))
    }

    fn characters(&self) -> &[CharacterContact<'_>] {
        self.characters
    }
}

fn setup() -> (MovementSettings, Mover, Step) {
    let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
    let settings = MovementSettings::from_profile(&profile);
    let mover = Mover::new(Vec3::ZERO, 0.0, &settings);
    let step = Step {
        travel_limit: None,
        dt: 0.1,
        zone: 7,
        gm: false,
        speed_factor: 1.0,
        gm_turbo: false,
        free_move_factor: 0.0,
        body: Body {
            height: 1.8,
            radius: 1.0,
            nation: 1,
            turns: true,
        },
    };
    (settings, mover, step)
}

fn flat() -> Ground<'static> {
    Ground {
        height: |_| 0.0,
        edge: None,
        walls: &[],
        surface: None,
        characters: &[],
        uphill_refused: false,
    }
}

fn close(a: f32, b: f32) {
    assert!((a - b).abs() < 0.0001, "{a} != {b}");
}

#[test]
fn t_inp_097_placement_ground_and_target_height() {
    let (mut settings, mut mover, step) = setup();
    let sent = Vec3::new(2.0, 4.70, 3.0);
    let cases: [(Ground<'_>, bool, f32); 8] = [
        (
            Ground {
                height: |_| 4.7412,
                ..flat()
            },
            false,
            4.7412,
        ),
        (flat(), false, 0.0),
        (placement_surface(sent.y + 0.5), false, sent.y + 0.5),
        (placement_surface(sent.y + 1.0), false, 0.0),
        (placement_surface(sent.y + 1.5), false, 0.0),
        (placement_surface(sent.y + 1.5), true, sent.y + 1.5),
        (placement_surface(-0.25), true, 0.0),
        (
            Ground {
                edge: Some(2.0),
                ..flat()
            },
            false,
            sent.y,
        ),
    ];
    for (world, indoor, expected) in cases {
        settings.indoor_zones = if indoor {
            vec![u32::from(step.zone)]
        } else {
            vec![]
        };
        mover.place(sent, 0.75, false);
        assert!(mover.ground_placement(&world, &settings, step.zone, false));
        assert_eq!(mover.position, sent.with_y(expected));
        assert_eq!(mover.heading, 0.75);
        assert_eq!(mover.target_height, expected);
        for _ in 0..3 {
            mover.advance(&world, &settings, step);
            assert_eq!(mover.position.y, expected);
            assert_eq!(mover.fall_speed, 0.0);
        }
    }
}

fn placement_surface(y: f32) -> Ground<'static> {
    Ground {
        surface: Some(Hit {
            t: 1.0,
            point: Vec3::Y * y,
            normal: Vec3::Y,
        }),
        ..flat()
    }
}

#[test]
fn t_inp_098_correction_supersedes_pending_placement() {
    let (settings, mut mover, step) = setup();
    mover.place(Vec3::Y * 4.70, 0.0, false);
    let corrected = Vec3::new(2.0, 3.0, 4.0);
    mover.correct(corrected, 0.75);
    mover.advance(&flat(), &settings, step);
    assert_eq!(mover.position, corrected);
    assert_eq!(mover.target_height, corrected.y);
    assert_eq!(mover.heading, 0.75);
}

#[test]
fn t_inp_097_stacked_surfaces_are_filtered_before_selecting_the_nearest() {
    use crate::collision::{CellKind, Face, Grid, MainCell, ZoneCollision};

    let faces = [4.65, 5.20, 6.20]
        .map(|y| Face {
            vertices: [
                Vec3::new(0.0, y, 0.0),
                Vec3::new(0.0, y, 4.0),
                Vec3::new(4.0, y, 0.0),
            ],
            flags: 0,
        })
        .to_vec();
    let collision = ZoneCollision {
        grid: Grid {
            origin: Vec2::ZERO,
            sub_cell_size: 4.0,
            sub_cells_per_cell: 1,
            cells_x: 1,
            cells_z: 1,
        },
        ray_top: 10.0,
        cells: vec![MainCell {
            kind: CellKind::Normal,
            face_lists: vec![vec![0, 1, 2]],
            arrival_face_lists: vec![],
        }],
        faces,
        arrival_faces: None,
    };
    let point = Vec2::ONE;
    close(collision.nearest_surface(point, 4.70).unwrap().point.y, 4.65);
    close(
        collision
            .nearest_surface_where(point, 4.70, |y| y > 4.68 && y < 5.70)
            .unwrap()
            .point
            .y,
        5.20,
    );
}

#[test]
fn t_inp_07_gaits_turning_and_locks() {
    let (settings, mut mover, mut step) = setup();
    let ground = flat();
    assert_eq!(mover.toggle_sit(), Some(true));
    let start = mover.command(Command::Forward, &ground, &settings, step, true);
    assert_eq!(start.posture, Some(false));
    assert!(start.start);
    assert_eq!(mover.mode.action(), "run");
    close(mover.speed(&settings, step), 4.5);
    mover.toggle_run();
    assert_eq!(mover.mode.action(), "walk");
    close(mover.speed(&settings, step), 1.5);
    mover.command(Command::Back, &ground, &settings, step, false);
    mover.toggle_run();
    assert_eq!(mover.mode.action(), "walk_back");
    close(mover.speed(&settings, step), -1.5);
    assert!(mover.turn_toward(6.0, &ground, &settings, step));
    close(mover.heading, 6.0);
    step.body.turns = false;
    assert!(!mover.turn_toward(1.0, &ground, &settings, step));
    assert!(mover.turn(1.0, &ground, &settings, step));

    mover.form = Form {
        speed: 3.0,
        turn_locked: true,
        disabled: vec!["toggle_run".into()],
        ..Form::default()
    };
    assert!(!mover.turn(0.5, &ground, &settings, step));
    mover.toggle_run();
    assert!(mover.running);
    step.gm = true;
    step.gm_turbo = true;
    step.free_move_factor = 2.0;
    step.speed_factor = 1.5;
    close(mover.speed(&settings, step), -90.0);
    mover.stop();
    for lock in [
        Locks {
            dead: true,
            ..Locks::default()
        },
        Locks {
            awaiting_placement: true,
            ..Locks::default()
        },
        Locks {
            stunned: true,
            ..Locks::default()
        },
        Locks {
            rooted: true,
            ..Locks::default()
        },
        Locks {
            merchant: true,
            ..Locks::default()
        },
    ] {
        mover.locks = lock;
        let refused = mover.command(Command::Forward, &ground, &settings, step, true);
        assert_eq!(refused.merchant_question, lock.merchant);
        assert!(!refused.start);
        assert_eq!(mover.mode, Mode::Stopped);
    }
    mover.locks = Locks {
        casting: true,
        ..Locks::default()
    };
    assert_eq!(mover.toggle_sit(), None);
    mover.locks = Locks {
        changing_posture: true,
        ..Locks::default()
    };
    assert_eq!(mover.toggle_sit(), None);
    mover.locks = Locks::default();
    mover.form.move_locked = true;
    assert!(
        !mover
            .command(Command::AutoRun, &ground, &settings, step, true)
            .start
    );
}

#[test]
fn t_inp_08_crossing_a_destination_and_blocked_auto_run() {
    let (mut settings, mut mover, mut step) = setup();
    step.dt = 0.2;
    settings.arrive = 0.01;
    mover.destination = Some(Vec3::Z * 0.8);
    let ground = flat();
    assert!(
        mover
            .command(Command::Forward, &ground, &settings, step, true)
            .start
    );
    assert!(mover.advance(&ground, &settings, step).stop);
    close(mover.position.z, 0.9);
    close(mover.heading, 0.0);

    for stays in [false, true] {
        settings.auto_run_stays_after_block = stays;
        assert!(
            mover
                .command(Command::AutoRun, &ground, &settings, step, true)
                .start
        );
        let edge = Ground {
            edge: Some(mover.position.z + 0.1),
            ..flat()
        };
        assert!(mover.advance(&edge, &settings, step).blocked);
        assert_eq!(mover.auto_run, stays);
        if stays {
            assert!(
                mover
                    .command(Command::AutoRun, &ground, &settings, step, true)
                    .stop
            );
        }
    }
}

#[test]
fn t_inp_09_wall_slide_slope_map_edge_and_indoor_limits() {
    let (mut settings, mut mover, mut step) = setup();
    let wall = [
        Vec3::new(-2.0, -2.0, 0.2),
        Vec3::new(0.0, 3.0, 0.2),
        Vec3::new(2.0, -2.0, 0.2),
    ];
    let blocked = Ground {
        walls: &[wall],
        ..flat()
    };
    mover.heading = std::f32::consts::FRAC_PI_4;
    assert!(
        mover
            .command(Command::Forward, &blocked, &settings, step, true)
            .blocked
    );
    assert_eq!(mover.position, Vec3::ZERO);
    settings.slide = true;
    assert!(
        mover
            .command(Command::Forward, &blocked, &settings, step, true)
            .start
    );
    mover.advance(&blocked, &settings, step);
    close(mover.position.x, 0.45 * std::f32::consts::FRAC_1_SQRT_2);
    close(mover.position.z, 0.0);

    mover.place(Vec3::ZERO, 0.0, false);
    let slope = Ground {
        height: |point| point.y,
        uphill_refused: true,
        ..flat()
    };
    assert!(mover.advance(&slope, &settings, step).blocked);
    step.gm = true;
    assert!(
        mover
            .command(Command::Forward, &slope, &settings, step, true)
            .start
    );
    mover.advance(&slope, &settings, step);
    close(mover.position.y, 0.45);
    let edge = Ground {
        edge: Some(0.5),
        ..flat()
    };
    assert!(mover.advance(&edge, &settings, step).blocked);

    mover.place(Vec3::ZERO, 0.0, false);
    settings.indoor_zones.push(u32::from(step.zone));
    step.gm = false;
    let stair = Ground {
        height: |point| if point.y > 0.0 { 0.7 } else { 0.0 },
        ..flat()
    };
    assert!(
        mover
            .command(Command::Forward, &stair, &settings, step, true)
            .blocked
    );
}

#[test]
fn t_inp_09_surface_height_ledge_and_standing_fall() {
    let (mut settings, _, mut step) = setup();
    step.dt = 0.01;
    let surface = |y| {
        Some(Hit {
            t: 1.0,
            point: Vec3::Y * y,
            normal: Vec3::Y,
        })
    };
    for (height, expected) in [(0.2, 0.2), (0.3, 0.0)] {
        let mut mover = Mover::new(Vec3::ZERO, 0.0, &settings);
        let ground = Ground {
            surface: surface(height),
            ..flat()
        };
        mover.command(Command::Forward, &ground, &settings, step, true);
        mover.advance(&ground, &settings, step);
        close(mover.position.y, expected);
    }
    for stock in [false, true] {
        settings.stock_frame_scaling = stock;
        step.dt = 1.0 / 60.0;
        let mut mover = Mover::new(Vec3::Y, 0.0, &settings);
        mover.command(Command::Forward, &flat(), &settings, step, true);
        mover.advance(&flat(), &settings, step);
        close(mover.position.y, 1.0 - 588.0 / 3600.0);
        mover.stop();
        mover.advance(&flat(), &settings, step);
        close(mover.position.y, 1.0 - 3.0 * 588.0 / 3600.0);
        mover.advance(&flat(), &settings, step);
        mover.advance(&flat(), &settings, step);
        close(mover.position.y, 0.0);
    }
}

#[test]
fn t_inp_09_character_selection_and_walk_on() {
    let (mut settings, mut mover, step) = setup();
    let player = CharacterContact {
        position: Vec3::Z,
        height: 1.8,
        nation: 2,
        look: 4,
        player: true,
        gm: false,
        alive: true,
        hostile: true,
        linked_to_object: false,
        walk_on: false,
        platform: false,
        triangles: &[],
    };
    for (contact, blocked) in [
        (player, true),
        (
            CharacterContact {
                hostile: false,
                ..player
            },
            false,
        ),
        (CharacterContact { gm: true, ..player }, false),
        (
            CharacterContact {
                linked_to_object: true,
                ..player
            },
            false,
        ),
    ] {
        let ground = Ground {
            characters: &[contact],
            ..flat()
        };
        assert_eq!(
            mover
                .command(Command::Forward, &ground, &settings, step, true)
                .blocked,
            blocked
        );
        mover.stop();
    }
    let npc = CharacterContact {
        player: false,
        hostile: false,
        ..player
    };
    settings.npc_always.push(npc.look);
    let ground = Ground {
        characters: &[npc],
        ..flat()
    };
    assert!(
        mover
            .command(Command::Forward, &ground, &settings, step, true)
            .blocked
    );
    settings.npc_never.push(npc.look);
    assert!(
        mover
            .command(Command::Forward, &ground, &settings, step, true)
            .start
    );

    // The walking surface is below the feet at the destination, above the terrain.
    mover.position = Vec3::Y * 0.25;
    mover.target_height = mover.position.y;
    let bridge = [[
        Vec3::new(-2.0, 0.2, 0.0),
        Vec3::new(0.0, 0.2, 2.0),
        Vec3::new(2.0, 0.2, 0.0),
    ]];
    let bridge = CharacterContact {
        walk_on: true,
        triangles: &bridge,
        ..npc
    };
    let ground = Ground {
        characters: &[bridge],
        ..flat()
    };
    mover.advance(&ground, &settings, step);
    close(mover.position.y, 0.2);
}

#[test]
fn t_inp_07_and_09_form_radius_probes_refuse_turn_and_step() {
    let (settings, mut mover, mut step) = setup();
    let wall = [
        Vec3::new(-3.0, -2.0, 1.3),
        Vec3::new(0.0, 3.0, 1.3),
        Vec3::new(3.0, -2.0, 1.3),
    ];
    let world = Ground {
        walls: &[wall],
        ..flat()
    };
    assert!(mover.turn(0.1, &world, &settings, step));
    mover.form.turn_probe = 1.0;
    assert!(!mover.turn(0.0, &world, &settings, step));
    close(mover.heading, 0.1);
    assert!(
        mover
            .command(Command::Forward, &world, &settings, step, true)
            .blocked
    );
    step.gm = true;
    assert!(mover.turn(0.0, &world, &settings, step));
    assert!(
        mover
            .command(Command::Forward, &world, &settings, step, true)
            .start
    );
}

#[test]
fn t_inp_09_walk_on_hit_uses_only_the_low_probe_and_ground_height() {
    let (settings, mut mover, step) = setup();
    let bridge = [[
        Vec3::new(-2.0, 0.2, 0.0),
        Vec3::new(0.0, 0.2, 2.0),
        Vec3::new(2.0, 0.2, 0.0),
    ]];
    let platform = CharacterContact {
        position: Vec3::Z,
        height: 1.8,
        nation: 2,
        look: 1,
        player: false,
        gm: false,
        alive: true,
        hostile: true,
        linked_to_object: false,
        walk_on: true,
        platform: false,
        triangles: &bridge,
    };
    let blocker = CharacterContact {
        walk_on: false,
        triangles: &[],
        ..platform
    };
    let wall = |bottom, top| {
        [
            Vec3::new(-2.0, bottom, 0.2),
            Vec3::new(0.0, top, 0.2),
            Vec3::new(2.0, bottom, 0.2),
        ]
    };
    for (walls, expected_y) in [([wall(0.72, 0.81)], Some(0.3)), ([wall(0.83, 0.93)], None)] {
        mover.position = Vec3::Y * 0.25;
        mover.target_height = mover.position.y;
        mover.mode = Mode::Run;
        let surface = Hit {
            point: Vec3::Y * 0.3,
            normal: Vec3::Y,
            t: 0.0,
        };
        let ground = Ground {
            walls: &walls,
            surface: Some(surface),
            characters: &[platform, blocker],
            ..flat()
        };
        let outcome = mover.advance(&ground, &settings, step);
        if let Some(height) = expected_y {
            assert!(!outcome.blocked);
            close(mover.position.y, height);
            assert!(mover.position.z > 0.0);
        } else {
            assert!(outcome.blocked);
            assert_eq!(mover.position, Vec3::Y * 0.25);
        }
    }
}

// INP-002: heading 0 faces +z, and turning left (a larger heading) swings the facing toward +x.
#[test]
fn inp_002_heading_faces_sin_cos_and_turning_left_increases_it() {
    let close = |a: Vec3, b: Vec3| assert!(a.abs_diff_eq(b, 1e-6), "{a} != {b}");
    close(facing(0.0), Vec3::Z);
    close(facing(std::f32::consts::FRAC_PI_2), Vec3::X);
    close(facing(-std::f32::consts::FRAC_PI_2), Vec3::NEG_X);
    close(facing(std::f32::consts::PI), Vec3::NEG_Z);
    let left = facing(0.25);
    assert!(left.x > 0.0 && left.y == 0.0);
    assert!((left.length() - 1.0).abs() < 1e-6);
}
