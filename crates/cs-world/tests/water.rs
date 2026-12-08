#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use cs_formats::{
    terrain::{Sphere, WaterBody, WaterKind, WaterVertex},
    texture::sequence,
};
use cs_world::water::{Water, WaterSettings};

fn water_body(kind: WaterKind, side: u16, height: impl Fn(u16, u16) -> f32) -> WaterBody {
    let height = &height;
    let vertices = (0..side)
        .flat_map(|row| {
            (0..side).map(move |column| WaterVertex {
                position: [f32::from(column), height(column, row), -f32::from(row)],
                uv: [f32::from(column), f32::from(row)],
                colour: 0xc0ffffff,
                bob_offset: 0.0,
                bob_dir: i8::from(kind == WaterKind::River && column == 0 && row == 0),
            })
        })
        .collect();
    WaterBody {
        kind,
        columns: side,
        rows: side,
        texture: "textures/water.ktx2".into(),
        caustics: if kind == WaterKind::River {
            "textures/caustics.cstexseq".into()
        } else {
            String::new()
        },
        bounds: Sphere {
            centre: [1.0, 1.0, -1.0],
            radius: 3.0,
        },
        ceiling: 2.0,
        ripple_limit: 0.1,
        vertices,
    }
}

fn river() -> WaterBody {
    water_body(WaterKind::River, 2, |_, _| 1.0)
}

fn pond() -> WaterBody {
    water_body(WaterKind::Pond, 3, |column, row| {
        if column == 1 && row == 1 { 0.75 } else { 0.0 }
    })
}

fn close(actual: f32, expected: f32) {
    assert!((actual - expected).abs() < 1e-4, "{actual} vs {expected}");
}

fn pond_heights(body: &WaterBody) -> [f32; 3] {
    [
        body.vertices[4].position[1],
        body.vertices[1].position[1],
        body.vertices[0].position[1],
    ]
}

#[test]
fn t_ter_06_ten_seconds_at_30_and_144_fps() {
    let settings = WaterSettings {
        pond_warmup: 0,
        ..WaterSettings::default()
    };
    // The single interior vertex loses four side transfers and four diagonal transfers.
    // The two border groups each gain one transfer. This recurrence gives the three reference heights.
    let expected_pond = [
        [-0.40871382, 0.05268733, 0.23699115],
        [0.6807521, 0.08275345, -0.0654415],
        [0.5997149, 0.09463874, -0.05706752],
    ];
    let mut runs = Vec::new();
    for (fps, expected_river) in [(30, [1.055, 1.345, 1.210]), (144, [1.045, 1.364, 1.136])] {
        let mut water = Water::new(vec![river(), pond()], settings, |_, _| true).unwrap();
        let mut samples = Vec::new();
        for frame in 1..=10 * fps {
            water.advance(1.0 / f64::from(fps), |_, _| true).unwrap();
            if let Some(checkpoint) = [fps, 5 * fps, 10 * fps].iter().position(|&at| frame == at) {
                let mut bodies = water.bodies();
                let river = bodies.next().unwrap();
                close(river.vertices[0].position[1], expected_river[checkpoint]);
                close(river.vertices[0].uv[1], 0.01 * (frame / fps) as f32);
                assert_eq!(river.vertices[1].position[1], 1.0);
                let sample = pond_heights(bodies.next().unwrap());
                for (actual, expected) in sample.into_iter().zip(expected_pond[checkpoint]) {
                    close(actual, expected);
                }
                samples.push(sample);
            }
        }
        runs.push(samples);
    }
    for (low, high) in runs[0].iter().flatten().zip(runs[1].iter().flatten()) {
        close(*low, *high);
    }
}

#[test]
fn t_ter_06_visibility_warmup_and_pond_remainders() {
    let settings = WaterSettings {
        pond_warmup: 1,
        pond_warmup_visible_only: true,
        pond_rate: 4.0,
        ..WaterSettings::default()
    };
    let mut water = Water::new(vec![pond(), pond()], settings, |index, _| index == 0).unwrap();
    let heights: Vec<_> = water.bodies().map(pond_heights).collect();
    let [once, initial] = [heights[0], heights[1]];
    for (actual, expected) in once.into_iter().zip([0.7476201, 0.0001, 0.0004949747]) {
        assert!((actual - expected).abs() < 1e-7);
    }
    assert_eq!(initial, [0.75, 0.0, 0.0]);

    water.advance(0.375, |index, _| index == 1).unwrap();
    assert!(water.bodies().all(|body| pond_heights(body) == once));
    water.advance(1.0, |_, _| false).unwrap();
    water.advance(0.125, |index, _| index == 1).unwrap();
    let mut bodies = water.bodies();
    assert_eq!(pond_heights(bodies.next().unwrap()), once);
    let twice = pond_heights(bodies.next().unwrap());
    assert!(twice[0] < once[0]);

    let warm_all = WaterSettings {
        pond_warmup_visible_only: false,
        ..settings
    };
    let water = Water::new(vec![pond(), pond()], warm_all, |_, _| false).unwrap();
    assert!(water.bodies().all(|body| pond_heights(body) == once));
}

#[test]
fn t_ter_06_rivers_bob_once_and_share_caustic_time() {
    let settings = WaterSettings {
        bob_step: 0.125,
        bob_limit: 0.125,
        ..WaterSettings::default()
    };
    let mut water = Water::new(vec![river(), river()], settings, |_, _| true).unwrap();
    let sequence = sequence::parse(
        br#"frames = ["a.ktx2", "b.ktx2", "c.ktx2"]
frame_rate = 4.0
loop_mode = "loop"
"#,
    )
    .unwrap();

    water.advance(0.35, |index, _| index == 0).unwrap();
    {
        let mut bodies = water.bodies();
        let first = bodies.next().unwrap();
        assert_eq!(first.vertices[0].position[1], 1.125);
        assert_eq!(first.vertices[0].bob_dir, 1);
        assert_eq!(bodies.next().unwrap().vertices[0].position[1], 1.0);
    }
    assert_eq!(water.caustic_frame(&sequence), 1);

    water.advance(0.05, |_, _| true).unwrap();
    assert_eq!(water.bodies().next().unwrap().vertices[0].position[1], 1.125);
    water.advance(0.06, |_, _| true).unwrap();
    let first = water.bodies().next().unwrap();
    assert_eq!(first.vertices[0].position[1], 1.375);
    assert_eq!(first.vertices[0].bob_dir, -1);
    water.advance(0.1, |_, _| false).unwrap();
    assert_eq!(water.caustic_frame(&sequence), 2);
}

#[test]
fn t_ter_06_pond_ceiling_leaves_the_velocity_undamped() {
    let mut asset = pond();
    // Place the ceiling above the corners so they strike it after their first move.
    asset.ceiling = 0.0002;
    let settings = WaterSettings {
        pond_warmup: 0,
        pond_rate: 1.0,
        ..WaterSettings::default()
    };
    let mut water = Water::new(vec![asset], settings, |_, _| true).unwrap();
    water.advance(1.0, |_, _| true).unwrap();
    let body = water.bodies().next().unwrap();
    assert_eq!(body.vertices[0].position[1], 0.0002);
    assert_eq!(body.vertices[4].position[1], 0.0002);
    water.advance(1.0, |_, _| true).unwrap();
    let body = water.bodies().next().unwrap();
    assert_eq!(body.vertices[0].position[1], 0.0002);
    assert!(body.vertices[4].position[1] < -0.002);
}
