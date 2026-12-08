use cs_formats::character::cloak::Cloak;
use cs_formats::character::plug::parse;
use cs_world::character_runtime::cloak::{CloakError, CloakFrame, CloakSimulation, Movement};
use proptest::prelude::*;

const GRID: &str = r#"
joint = 0
[cloak]
grid = "figures/cape.glb"
columns = 4
rows = 4
lod_grids = [
    { columns = [0, 1, 2, 3], rows = [0, 1, 2, 3] },
    { columns = [0, 3], rows = [0, 3] },
    "none",
]
fixed_rows = 1
anchor_row = 1
"#;

const SIMPLE: &str = r#"
model = "simple"
[cloak.simple]
mass = 2.0
damping = 0.85
spring_k = 0.12
angle_base = 0.2
angle_step = 0.17

[cloak.simple.stand]
gravity = [0.0, -0.003, 0.001]
force = 0.0
angle_scale = 1e38

[cloak.simple.walk]
gravity = [0.0003, -0.002, 0.0005]
force = 0.0015
angle_scale = 0.8

[cloak.simple.run]
gravity = [0.001, -0.001, 0.003]
force = 0.004
angle_scale = 0.8

[cloak.simple.back]
gravity = [0.0, 0.001, -0.001]
force = 0.002
angle_scale = -0.9
"#;

const CLOTH: &str = r#"
model = "cloth"
[cloak.simple]
mass = 2.0
damping = 0.85
spring_k = 0.12
angle_base = 0.2
angle_step = 0.17

[cloak.simple.stand]
gravity = [0.0, -0.003, 0.001]
force = 0.0
angle_scale = 1e38

[cloak.simple.walk]
gravity = [0.0003, -0.002, 0.0005]
force = 0.0015
angle_scale = 0.8

[cloak.simple.run]
gravity = [0.001, -0.001, 0.003]
force = 0.004
angle_scale = 0.8

[cloak.simple.back]
gravity = [0.0, 0.001, -0.001]
force = 0.002
angle_scale = -0.9

[cloak.cloth]
cloth_lods = [0]
max_dt = 0.046875
damping_base = 0.25
link_k = 12.0
gravity = [0.03, -0.18, 0.02]
locked_x = [0, 5]
[cloak.cloth.stand]
interval = 0.15625
angle = [-1.0, 1.5]
speed = [0.0, 0.0]
z_offset = 0.07
z_clamp = [-0.08, 0.18]
move_rate = 0.4

[cloak.cloth.walk]
interval = 0.15625
angle = [-1.0, 1.5]
speed = [0.12, 0.33]
z_offset = 0.07
z_clamp = [-0.08, 0.18]
move_rate = 1.25

[cloak.cloth.run]
interval = 0.09375
angle = [-0.8, 1.2]
speed = [0.22, 0.55]
z_offset = 0.12
z_clamp = [-0.05, 0.25]
move_rate = 1.25

[cloak.cloth.back]
interval = 0.15625
angle = [-1.0, 1.5]
speed = [0.12, 0.33]
z_offset = 0.07
z_clamp = [-0.08, 0.18]
move_rate = 0.6
"#;

#[allow(clippy::unwrap_used)] // Fixture construction.
fn descriptor(model: &str) -> Cloak {
    parse(format!("{GRID}{model}").as_bytes()).unwrap().cloak.unwrap()
}

fn grid() -> [[f32; 3]; 16] {
    std::array::from_fn(|i| [(i % 4) as f32 * 0.4, (i / 4) as f32 * 0.6, -0.25])
}

fn seeded_source(mut state: u64) -> impl FnMut() -> u64 {
    move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        state
    }
}

// Independent scalar reference: gather springs per vertex from the previous positions in f64.
// Both references use the frame schedule below, with the seed reset once per model.
const SIMPLE_300: [[f32; 3]; 16] = [
    [0.2864217, 0.9707651, 0.9474527],
    [0.6864217, 0.9707651, 0.9474527],
    [1.0864217, 0.9707651, 0.9474527],
    [1.4864217, 0.9707651, 0.9474527],
    [0.1455245, 1.0416377, 0.351694],
    [0.5455245, 1.0416377, 0.351694],
    [0.9455245, 1.0416377, 0.351694],
    [1.3455245, 1.0416377, 0.351694],
    [0.0, 1.2, -0.25],
    [0.4, 1.2, -0.25],
    [0.8, 1.2, -0.25],
    [1.2, 1.2, -0.25],
    [0.0, 1.8, -0.25],
    [0.4, 1.8, -0.25],
    [0.8, 1.8, -0.25],
    [1.2, 1.8, -0.25],
];

const CLOTH_300: [[f32; 3]; 16] = [
    [0.0, 0.1312244, 0.4502672],
    [0.4208012, 0.1263827, 0.4497041],
    [0.8209941, 0.1268196, 0.4495539],
    [1.2290661, 0.1266702, 0.4498064],
    [0.019323, 0.7191268, 0.2970148],
    [0.4, 0.7065183, 0.265922],
    [0.8187643, 0.70881, 0.2744393],
    [1.2186135, 0.7089279, 0.275396],
    [0.177232, 1.2570512, 0.0443677],
    [0.5768757, 1.2531058, 0.0404956],
    [0.9771928, 1.2556576, 0.0414503],
    [1.377277, 1.2556538, 0.0419782],
    [0.0, 1.8, -0.25],
    [0.4, 1.8, -0.25],
    [0.8, 1.8, -0.25],
    [1.2, 1.8, -0.25],
];

#[allow(clippy::indexing_slicing, clippy::unwrap_used)] // Fixed fixture schedule and assertions.
fn compare_reference(model: &str, seed: u64, expected: [[f32; 3]; 16]) -> [[f32; 3]; 16] {
    let descriptor = descriptor(model);
    let authored = grid();
    let normals: [[f32; 3]; 16] = std::array::from_fn(|i| {
        if i % 2 == 0 {
            [0.0, -0.0, 1.0]
        } else {
            [0.0, 0.6, 0.8]
        }
    });
    let mut cloak = CloakSimulation::new(&descriptor, &authored, Some(&normals)).unwrap();
    assert_eq!(cloak.lod_grid(0).unwrap().columns, [0, 1, 2, 3]);
    assert_eq!(cloak.lod_grid(1).unwrap().rows, [0, 3]);
    assert!(cloak.lod_grid(2).is_none());
    assert!(cloak.lod_grid(3).is_none());

    let mut random = seeded_source(seed);
    for i in 0..300 {
        let movement = if (i / 47) % 2 == 0 {
            Movement::Walk
        } else {
            Movement::Run
        };
        let frame = CloakFrame {
            lod: (i % 17 != 0).then_some(if model == SIMPLE { i % 2 } else { 0 }),
            seconds: [0.015625, 0.03125, 0.125, 0.0, 0.0625][i % 5],
            facing: [0.0, 0.2, -0.35, 0.8][(i / 23) % 4],
            movement,
        };
        cloak.advance(frame, &mut random).unwrap();
    }

    assert!(std::ptr::eq(cloak.normals().unwrap(), normals.as_slice()));
    assert_eq!(cloak.positions().len(), expected.len());
    for (i, (&actual, expected)) in cloak.positions().iter().zip(expected).enumerate() {
        let distance = actual
            .into_iter()
            .zip(expected)
            .map(|(actual, expected)| (actual - expected).powi(2))
            .sum::<f32>()
            .sqrt();
        assert!(
            distance <= 1e-4,
            "vertex {i}: got {actual:?}, expected {expected:?} ({distance} m)"
        );
    }
    cloak.positions().try_into().unwrap()
}

// T-CHR-05
#[test]
fn t_chr_05_simple_cloak_matches_the_300_frame_reference() {
    let positions = compare_reference(SIMPLE, 34567, SIMPLE_300);
    assert_eq!(positions[8..], grid()[8..]);
}

// T-CHR-05
#[test]
fn t_chr_05_cloth_cloak_matches_the_300_frame_reference() {
    let positions = compare_reference(CLOTH, 98765, CLOTH_300);
    let authored = grid();
    assert_eq!(positions[12..], authored[12..]);
    for i in [0, 5] {
        assert_eq!(positions[i][0].to_bits(), authored[i][0].to_bits());
    }
}

#[test]
fn t_chr_05_hidden_cloaks_pause_and_failed_steps_leave_positions_intact() {
    let mut descriptor = descriptor(SIMPLE);
    let model = &mut descriptor.simple;
    model.mass = 1.0;
    model.states.walk.gravity = [0.0, f32::MAX, 0.0];
    model.states.walk.force = f32::MAX;
    model.angle_base = 0.0;
    model.angle_step = 0.0;

    let authored = grid();
    let mut cloak = CloakSimulation::new(&descriptor, &authored, None).unwrap();
    let mut frame = CloakFrame {
        lod: None,
        seconds: 1.0,
        movement: Movement::Walk,
        facing: 0.0,
    };
    cloak.advance(frame, &mut || unreachable!()).unwrap();
    frame.lod = Some(2);
    cloak.advance(frame, &mut || unreachable!()).unwrap();
    assert_eq!(cloak.positions(), authored);
    frame.lod = Some(0);
    assert_eq!(cloak.advance(frame, &mut || 0), Err(CloakError::StepOverflow));
    assert_eq!(cloak.positions(), authored);

    let mut fresh = CloakSimulation::new(&descriptor, &authored, None).unwrap();
    frame.movement = Movement::Run;
    fresh.advance(frame, &mut || 0).unwrap();
    cloak.advance(frame, &mut || 0).unwrap();
    assert_eq!(fresh.positions(), cloak.positions());
}

// T-CHR-05: exercise both additional movement states with analytic first-step values.
#[test]
fn t_chr_05_standing_and_backward_forces_use_their_own_parameters() {
    let authored = grid();
    let mut simple = descriptor(SIMPLE);
    simple.simple.angle_base = 4.0; // The standing angle would overflow if its force were evaluated.
    for (movement, displacement) in [
        (Movement::Stand, [0.0, -0.003, 0.001]),
        (Movement::Back, {
            let angle = (4.0_f32 + 0.17 * 9.0) * -0.9;
            [0.0, 0.001 + 0.001 * angle.cos(), -0.001 + 0.001 * angle.sin()]
        }),
    ] {
        let mut simulation = CloakSimulation::new(&simple, &authored, None).unwrap();
        let frame = CloakFrame {
            lod: Some(0),
            seconds: 0.0,
            facing: 0.0,
            movement,
        };
        simulation
            .advance(frame, &mut || {
                assert_eq!(movement, Movement::Back);
                u64::MAX
            })
            .unwrap();
        for (delta, actual) in displacement
            .into_iter()
            .zip(simulation.positions()[0].into_iter().zip(authored[0]))
        {
            assert!((actual.0 - actual.1 - delta).abs() < 1e-6);
        }
    }

    let cloth = descriptor(CLOTH);
    for (movement, rate, wind) in [
        (Movement::Stand, 0.4, [0.0, 0.0, 0.07]),
        (
            Movement::Back,
            0.6,
            [0.12 * 1.0_f32.cos(), 0.0, 0.07 - 0.12 * 1.0_f32.sin()],
        ),
    ] {
        let mut simulation = CloakSimulation::new(&cloth, &authored, None).unwrap();
        let dt = 0.03125;
        let frame = CloakFrame {
            lod: Some(0),
            seconds: dt,
            facing: 0.0,
            movement,
        };
        simulation.advance(frame, &mut || 0).unwrap();
        for ((actual, rest), (gravity, wind)) in simulation.positions()[1]
            .into_iter()
            .zip(authored[1])
            .zip([0.03, -0.18, 0.02].into_iter().zip(wind))
        {
            assert!((actual - rest - (gravity + wind) * dt * dt * rate).abs() < 1e-6);
        }
    }
}

// CHR-040: crossing a cloth LOD boundary discards motion and sampled wind in both directions.
#[test]
fn chr_040_switching_models_rebuilds_particles_from_rest() {
    let descriptor = descriptor(CLOTH);
    let authored = grid();
    let mut simulation = CloakSimulation::new(&descriptor, &authored, None).unwrap();
    let mut frame = CloakFrame {
        lod: Some(1),
        seconds: 0.03125,
        facing: 0.4,
        movement: Movement::Run,
    };
    for lod in [Some(1), Some(0), Some(1), Some(0), Some(1)] {
        assert_eq!(frame.lod, lod);
        let mut fresh = CloakSimulation::new(&descriptor, &authored, None).unwrap();
        let mut random = seeded_source(142);
        let mut reference_random = seeded_source(142);
        for _ in 0..3 {
            fresh.advance(frame, &mut reference_random).unwrap();
            simulation.advance(frame, &mut random).unwrap();
            assert_eq!(simulation.positions(), fresh.positions());
            assert_ne!(simulation.positions(), authored);
        }
        assert_eq!(random(), reference_random());
        frame.lod = if lod == Some(1) { Some(0) } else { Some(1) };
    }

    frame.seconds = 0.0;
    simulation.advance(frame, &mut || unreachable!()).unwrap();
    assert_eq!(simulation.positions(), authored);
}

proptest! {
    #[test]
    fn cloak_replay_is_bitwise_deterministic(
        seed in any::<u64>(),
        frames in prop::collection::vec((0_usize..4, 0_u8..50, -180_i16..180, 0_usize..4), 1..80)
    ) {
        let grid = grid();
        for model in [SIMPLE, CLOTH] {
            let descriptor = descriptor(model);
            let mut a = CloakSimulation::new(&descriptor, &grid, None).unwrap();
            let mut b = CloakSimulation::new(&descriptor, &grid, None).unwrap();
            let mut random_a = seeded_source(seed);
            let mut random_b = seeded_source(seed);
            for &(lod, duration, heading, state) in &frames {
                let frame = CloakFrame {
                    lod: (lod < 3).then_some(lod),
                    seconds: f32::from(duration) / 256.0,
                    facing: f32::from(heading).to_radians(),
                    movement: [Movement::Stand, Movement::Walk, Movement::Run, Movement::Back][state],
                };
                a.advance(frame, &mut random_a).unwrap();
                b.advance(frame, &mut random_b).unwrap();
                prop_assert!(a.positions().iter().zip(b.positions()).all(
                    |(a, b)| a.map(f32::to_bits) == b.map(f32::to_bits)
                ));
            }
            prop_assert_eq!(random_a(), random_b());
        }
    }
}
