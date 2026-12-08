//! Plug descriptors (spec 15 §4 and §5, CHR-030 to CHR-032, CHR-040 to CHR-043): T-CHR-04 (data side),
//! every field, defaults, each invalid value refused naming its key, and the deterministic writer.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::approx_constant
)]

use cs_formats::character::cloak::{CloakModel, CloakRender, LodGrid};
use cs_formats::character::plug::{self, DescError, JointRef, Plug, Trail};
use cs_formats::mesh::{Address, Blend, BlendFactor, Material, Texture2Mode, TextureSource};

const SWORD: &str = r#"
mesh = "items/sword.glb"
joint = 12
offset = [0.0, 0.1, -0.05]
rotation = [0.0, 0.7071068, 0.0, 0.7071068]
scale = [1.5, 2.0, 1.0]
effect_mesh = "items/sword_glow.glb"

[material]
texture = "items/sword.ktx2"
two_sided = true
blend = { src = "src_alpha", dst = "one" }

[trail]
steps = 8
point_a = 0.25
point_b = 1.1
colour = [255, 128, 64, 200]
"#;

const SIMPLE_CLOAK: &str = r#"
joint = "spine2"

[cloak]
grid = "chr/cloak_grid.glb"
columns = 5
rows = 4
lod_grids = [{ columns = [0, 1, 2, 3, 4], rows = [0, 1, 2, 3] }, { columns = [0, 2, 4], rows = [0, 3] }, "none"]
fixed_rows = 1
anchor_row = 1
model = "simple"
emblem_cells = [[1, 1], [2, 1]]

[cloak.simple]
mass = 1.0
damping = 0.9
spring_k = 0.05
angle_base = 0.5
angle_step = 0.1

[cloak.simple.stand]
gravity = [0.0, -0.002, 0.0]
force = 0.0
angle_scale = 1.0

[cloak.simple.walk]
gravity = [0.0, -0.002, 0.0]
force = 0.001
angle_scale = 1.0

[cloak.simple.run]
gravity = [0.0, -0.001, 0.002]
force = 0.003
angle_scale = 1.0

[cloak.simple.back]
gravity = [0.0, -0.003, -0.002]
force = 0.002
angle_scale = -1.0
"#;

const CLOTH_CLOAK: &str = r#"
joint = 3

[cloak]
grid = "chr/cloak_grid.glb"
columns = 3
rows = 3
lod_grids = [{ columns = [0, 1, 2], rows = [0, 1, 2] }, "none"]
fixed_rows = 1
anchor_row = 0
model = "cloth"

[cloak.simple]
mass = 1.0
damping = 0.9
spring_k = 0.05
angle_base = 0.5
angle_step = 0.1

[cloak.simple.stand]
gravity = [0.0, -0.002, 0.0]
force = 0.0
angle_scale = 1.0

[cloak.simple.walk]
gravity = [0.0, -0.002, 0.0]
force = 0.001
angle_scale = 1.0

[cloak.simple.run]
gravity = [0.0, -0.001, 0.002]
force = 0.003
angle_scale = 1.0

[cloak.simple.back]
gravity = [0.0, -0.003, -0.002]
force = 0.002
angle_scale = -1.0

[cloak.cloth]
cloth_lods = [0]
max_dt = 0.05
damping_base = 0.2
link_k = 300
gravity = [0.0, -9.8, 0.0]
locked_x = [6, 8]

[cloak.cloth.stand]
interval = 2.0
angle = [-0.5, 0.5]
speed = [0.0, 0.0]
z_offset = 0.1
z_clamp = [-1.0, 1.0]
move_rate = 0.75

[cloak.cloth.walk]
interval = 2.0
angle = [-0.5, 0.5]
speed = [0.0, 1.5]
z_offset = 0.1
z_clamp = [-1.0, 1.0]
move_rate = 1.0

[cloak.cloth.run]
interval = 1.0
angle = [-0.2, 0.2]
speed = [1.0, 3.0]
z_offset = 0.5
z_clamp = [0.0, 2.0]
move_rate = 1.0

[cloak.cloth.back]
interval = 2.0
angle = [-0.5, 0.5]
speed = [0.0, 1.5]
z_offset = 0.1
z_clamp = [-1.0, 1.0]
move_rate = 1.5

[cloak.render]
two_sided = false
address = "wrap"
base_op = "modulate"
blend_op = "add"
lights = [{ direction = [0.0, -1.0, 0.0], colour = [1.0, 1.0, 1.0, 1.0] }, { direction = [1, 0, 0], colour = [0.5, 0.5, 0.5, 1.0] }]
"#;

fn round_trip(p: &Plug) {
    let text = p.to_toml();
    assert_eq!(text, p.to_toml(), "deterministic");
    let back = plug::parse(text.as_bytes()).unwrap_or_else(|e| panic!("{e}\n{text}"));
    assert_eq!(&back, p, "{text}");
    assert_eq!(back.to_toml(), text);
}

#[test]
fn t_chr_04_trail_of_8_steps_parses() {
    let p = plug::parse(SWORD.as_bytes()).unwrap();
    assert_eq!(
        p.trail,
        Some(Trail {
            steps: 8,
            point_a: 0.25,
            point_b: 1.1,
            colour: [255, 128, 64, 200],
        })
    );
    let t = p.trail.unwrap();
    // CHR-032: B edge RGB × (N − j) / N in integers; A edge that ÷ inner_divisor; alpha unchanged.
    assert_eq!(t.edge_colours(0, 4), ([63, 32, 16, 200], [255, 128, 64, 200]));
    assert_eq!(t.edge_colours(3, 4), ([39, 20, 10, 200], [159, 80, 40, 200]));
    assert_eq!(t.edge_colours(7, 4), ([7, 4, 2, 200], [31, 16, 8, 200]));
    assert_eq!(
        t.edge_colours(1, plug::DEFAULT_TRAIL_INNER_DIVISOR),
        t.edge_colours(1, 4)
    );
    round_trip(&p);
}

#[test]
fn chr_030_every_field() {
    let p = plug::parse(SWORD.as_bytes()).unwrap();
    assert_eq!(p.mesh.as_deref(), Some("items/sword.glb"));
    assert_eq!(p.joint, JointRef::Index(12));
    assert_eq!(p.offset, [0.0, 0.1, -0.05]);
    assert_eq!(p.rotation, [0.0, 0.707_106_8, 0.0, 0.707_106_8]);
    assert_eq!(p.scale, [1.5, 2.0, 1.0]);
    assert_eq!(p.effect_mesh.as_deref(), Some("items/sword_glow.glb"));
    assert_eq!(
        p.material.texture,
        TextureSource::Single("items/sword.ktx2".into())
    );
    assert!(p.material.two_sided);
    assert_eq!(
        p.material.blend,
        Blend::Factors {
            src: BlendFactor::SrcAlpha,
            dst: BlendFactor::One
        }
    );
    assert!(p.cloak.is_none());
    let info = plug::validate(SWORD.as_bytes()).unwrap();
    assert_eq!((info.format_version, info.trail, info.cloak), (3, true, false));
}

#[test]
fn chr_030_defaults() {
    let p = plug::parse(b"mesh = \"a/b.glb\"\njoint = \"hand_r\"\n").unwrap();
    assert_eq!(p, Plug::new("a/b.glb", JointRef::Name("hand_r".into())));
    assert_eq!(p.material, Material::default());
    assert_eq!(p.offset, [0.0; 3]);
    assert_eq!(p.rotation, [0.0, 0.0, 0.0, 1.0]);
    assert_eq!(p.scale, [1.0; 3]);
    assert!(p.trail.is_none() && p.effect_mesh.is_none() && p.cloak.is_none());
    assert_eq!(p.to_toml(), "mesh = \"a/b.glb\"\njoint = \"hand_r\"\n");
}

#[test]
fn chr_031_plug_matrix() {
    let mut p = Plug::new("a.glb", JointRef::Index(0));
    p.offset = [1.0, 2.0, 3.0];
    p.scale = [2.0, 3.0, 4.0];
    // No rotation: Scale, translation = offset × scale.
    let m = p.matrix();
    assert_eq!(
        m,
        [
            2.0, 0.0, 0.0, 0.0, 0.0, 3.0, 0.0, 0.0, 0.0, 0.0, 4.0, 0.0, 2.0, 6.0, 12.0, 1.0
        ]
    );
    // 90° about y, not unit length: normalised first. x axis → −z.
    p.rotation = [0.0, 2.0, 0.0, 2.0];
    let m = p.matrix();
    let close = |a: f32, b: f32| (a - b).abs() < 1e-6;
    assert!(close(m[0], 0.0) && close(m[2], -2.0), "{m:?}");
    assert!(close(m[5], 3.0));
    assert!(close(m[8], 4.0) && close(m[10], 0.0), "{m:?}");
    assert_eq!(&m[12..], &[2.0, 6.0, 12.0, 1.0]);
    // All zero: no rotation.
    p.rotation = [0.0; 4];
    assert_eq!(p.matrix()[0], 2.0);
}

#[test]
fn chr_040_simple_cloak() {
    let p = plug::parse(SIMPLE_CLOAK.as_bytes()).unwrap();
    assert!(p.mesh.is_none());
    let c = p.cloak.as_ref().unwrap();
    assert_eq!(c.grid, "chr/cloak_grid.glb");
    assert_eq!((c.columns, c.rows, c.fixed_rows, c.anchor_row), (5, 4, 1, 1));
    assert_eq!(c.lod_grids.len(), 3);
    assert_eq!(
        c.lod_grids[1],
        Some(LodGrid {
            columns: vec![0, 2, 4],
            rows: vec![0, 3]
        })
    );
    assert_eq!(c.lod_grids[2], None);
    assert_eq!(c.emblem_cells, vec![[1, 1], [2, 1]]);
    assert_eq!(c.model, CloakModel::Simple);
    let s = &c.simple;
    assert_eq!(s.mass, 1.0);
    assert_eq!(s.states.run.gravity, [0.0, -0.001, 0.002]);
    assert_eq!((s.states.walk.force, s.states.run.force), (0.001, 0.003));
    assert_eq!(
        (s.angle_base, s.angle_step, s.states.walk.angle_scale),
        (0.5, 0.1, 1.0)
    );
    // CHR-043 defaults.
    assert_eq!(c.render, CloakRender::default());
    assert!(c.render.two_sided && c.render.lights.is_none());
    assert_eq!(c.render.address, Address::Clamp);
    assert_eq!(c.render.base_op, Texture2Mode::Add);
    assert_eq!(c.render.blend_op, Texture2Mode::BlendByAlpha);
    assert!(plug::validate(SIMPLE_CLOAK.as_bytes()).unwrap().cloak);
    round_trip(&p);
}

#[test]
fn chr_042_cloth_cloak_and_chr_043_render() {
    let p = plug::parse(CLOTH_CLOAK.as_bytes()).unwrap();
    let c = p.cloak.as_ref().unwrap();
    let CloakModel::Cloth(m) = &c.model else {
        panic!("cloth expected")
    };
    assert_eq!(
        (m.max_dt, m.damping_base, m.link_k, m.states.walk.move_rate),
        (0.05, 0.2, 300.0, 1.0)
    );
    assert_eq!(m.cloth_lods, [0]);
    assert_eq!(m.locked_x, vec![6, 8]);
    assert_eq!(m.states.walk.angle, [-0.5, 0.5]);
    assert_eq!(m.states.run.z_clamp, [0.0, 2.0]);
    assert!(!c.render.two_sided);
    assert_eq!(c.render.address, Address::Wrap);
    assert_eq!(c.render.base_op, Texture2Mode::Modulate);
    assert_eq!(c.render.blend_op, Texture2Mode::Add);
    let lights = c.render.lights.unwrap();
    assert_eq!(lights[1].direction, [1.0, 0.0, 0.0]);
    round_trip(&p);
}

#[test]
fn writer_round_trips() {
    for text in [SWORD, SIMPLE_CLOAK, CLOTH_CLOAK] {
        round_trip(&plug::parse(text.as_bytes()).unwrap());
    }
    let mut p = Plug::new("x/y.glb", JointRef::Name("we\"ird \\ name".into()));
    p.offset = [0.1, 1e-30, 3.5e20];
    p.material.lod_bias = Some(-1.0);
    round_trip(&p);
}

fn err(text: &str) -> (String, String) {
    match plug::parse(text.as_bytes()) {
        Err(DescError::Field { key, reason }) => (key, reason),
        other => panic!("expected a field error for\n{text}\ngot {other:?}"),
    }
}

/// Replaces `from` with `to` in `base` (which must contain it).
fn with(base: &str, from: &str, to: &str) -> String {
    assert!(base.contains(from), "{from}");
    base.replacen(from, to, 1)
}

#[test]
fn each_invalid_value_is_refused_naming_the_key() {
    let s = SWORD;
    let c = SIMPLE_CLOAK;
    let k = CLOTH_CLOAK;
    let cases: Vec<(String, &str)> = vec![
        (with(s, "mesh = \"items/sword.glb\"\n", ""), "mesh"),
        (with(s, "items/sword.glb", "Items/Sword.glb"), "mesh"),
        (with(s, "mesh = \"items/sword.glb\"", "mesh = 3"), "mesh"),
        (with(s, "joint = 12\n", ""), "joint"),
        (with(s, "joint = 12", "joint = -1"), "joint"),
        (with(s, "joint = 12", "joint = 65536"), "joint"),
        (with(s, "joint = 12", "joint = \"\""), "joint"),
        (with(s, "joint = 12", "joint = 1.5"), "joint"),
        (
            with(s, "offset = [0.0, 0.1, -0.05]", "offset = [0.0, 0.1]"),
            "offset",
        ),
        (
            with(s, "offset = [0.0, 0.1, -0.05]", "offset = [0.0, 0.1, nan]"),
            "offset[2]",
        ),
        (
            with(s, "offset = [0.0, 0.1, -0.05]", "offset = [0.0, 1e40, 0.0]"),
            "offset[1]",
        ),
        (
            with(s, "offset = [0.0, 0.1, -0.05]", "offset = [0.0, \"a\", 0.0]"),
            "offset[1]",
        ),
        (
            with(
                s,
                "rotation = [0.0, 0.7071068, 0.0, 0.7071068]",
                "rotation = [0, 0, 1]",
            ),
            "rotation",
        ),
        (with(s, "scale = [1.5, 2.0, 1.0]", "scale = 1.0"), "scale"),
        (with(s, "items/sword_glow.glb", "/abs.glb"), "effect_mesh"),
        (with(s, "two_sided = true", "two_sided = 1"), "material.two_sided"),
        (with(s, "two_sided = true", "shiny = true"), "material.shiny"),
        (
            with(s, "src = \"src_alpha\"", "src = \"alpha\""),
            "material.blend.src",
        ),
        (with(s, "steps = 8", "steps = 0"), "trail.steps"),
        (with(s, "steps = 8", "steps = 257"), "trail.steps"),
        (with(s, "steps = 8\n", ""), "trail.steps"),
        (with(s, "point_a = 0.25", "point_a = inf"), "trail.point_a"),
        (with(s, "point_b = 1.1\n", ""), "trail.point_b"),
        (
            with(s, "colour = [255, 128, 64, 200]", "colour = [256, 128, 64, 200]"),
            "trail.colour[0]",
        ),
        (
            with(s, "colour = [255, 128, 64, 200]", "colour = [255, 128, 64]"),
            "trail.colour",
        ),
        (with(s, "steps = 8", "steps = 8\nwidth = 2"), "trail.width"),
        ("mesh = \"a.glb\"\njoint = 1\ntrail = 3\n".to_owned(), "trail"),
        (format!("bogus = 1\n{s}"), "bogus"),
        (format!("mesh = \"a.glb\"\n{c}"), "mesh"),
        // Cloaks.
        (with(c, "grid = \"chr/cloak_grid.glb\"\n", ""), "cloak.grid"),
        (with(c, "columns = 5", "columns = 1"), "cloak.columns"),
        (with(c, "rows = 4", "rows = 257"), "cloak.rows"),
        (with(c, "\"none\"]", "\"off\"]"), "cloak.lod_grids[2]"),
        (
            with(c, ", \"none\"]", ", \"none\", \"none\", \"none\"]"),
            "cloak.lod_grids",
        ),
        (
            with(c, "columns = [0, 2, 4]", "columns = [0, 2, 5]"),
            "cloak.lod_grids[1].columns[2]",
        ),
        (
            with(c, "columns = [0, 2, 4]", "columns = [0, 2, 2]"),
            "cloak.lod_grids[1].columns[2]",
        ),
        (
            with(c, "rows = [0, 3] }", "rows = [3] }"),
            "cloak.lod_grids[1].rows",
        ),
        (
            with(c, "rows = [0, 3] }", "rows = [0, 3], depth = 1 }"),
            "cloak.lod_grids[1].depth",
        ),
        (with(c, "fixed_rows = 1", "fixed_rows = 5"), "cloak.fixed_rows"),
        (with(c, "anchor_row = 1", "anchor_row = 4"), "cloak.anchor_row"),
        (with(c, "anchor_row = 1\n", ""), "cloak.anchor_row"),
        (with(c, "model = \"simple\"", "model = \"rigid\""), "cloak.model"),
        (with(c, "[cloak.simple]", "[cloak.cloth]"), "cloak.cloth"),
        (
            with(
                c,
                "emblem_cells = [[1, 1], [2, 1]]",
                "emblem_cells = [[1, 1], [1, 1]]",
            ),
            "cloak.emblem_cells[1]",
        ),
        (
            with(c, "emblem_cells = [[1, 1], [2, 1]]", "emblem_cells = [[4, 1]]"),
            "cloak.emblem_cells[0][0]",
        ),
        (
            with(c, "emblem_cells = [[1, 1], [2, 1]]", "emblem_cells = [[1, 3]]"),
            "cloak.emblem_cells[0][1]",
        ),
        (with(c, "mass = 1.0", "mass = 0.0"), "cloak.simple.mass"),
        (with(c, "damping = 0.9\n", ""), "cloak.simple.damping"),
        (
            with(c, "gravity = [0.0, -0.001, 0.002]", "gravity = [0.0]"),
            "cloak.simple.run.gravity",
        ),
        (
            with(c, "angle_scale = 1.0", "angle_scale = 1.0\nwind = 1"),
            "cloak.simple.stand.wind",
        ),
        (with(k, "max_dt = 0.05", "max_dt = 0"), "cloak.cloth.max_dt"),
        (
            with(k, "damping_base = 0.2", "damping_base = -0.2"),
            "cloak.cloth.damping_base",
        ),
        (
            with(k, "locked_x = [6, 8]", "locked_x = [6, 9]"),
            "cloak.cloth.locked_x[1]",
        ),
        (
            with(k, "locked_x = [6, 8]", "locked_x = [6, 6]"),
            "cloak.cloth.locked_x[1]",
        ),
        (
            with(k, "interval = 2.0", "interval = 0.0"),
            "cloak.cloth.stand.interval",
        ),
        (
            with(k, "angle = [-0.5, 0.5]", "angle = [0.5, -0.5]"),
            "cloak.cloth.stand.angle",
        ),
        (
            with(k, "[cloak.cloth.run]", "[cloak.cloth.jog]"),
            "cloak.cloth.jog",
        ),
        (
            with(k, "address = \"wrap\"", "address = \"border\""),
            "cloak.render.address",
        ),
        (
            with(k, "blend_op = \"add\"", "blend_op = \"subtract\""),
            "cloak.render.blend_op",
        ),
        (
            with(k, "two_sided = false", "two_sided = \"no\""),
            "cloak.render.two_sided",
        ),
        (
            with(k, "direction = [1, 0, 0]", "direction = [0, 0, 0]"),
            "cloak.render.lights[1].direction",
        ),
        (
            with(
                k,
                "colour = [0.5, 0.5, 0.5, 1.0]",
                "colour = [0.5, 0.5, 2.0, 1.0]",
            ),
            "cloak.render.lights[1].colour",
        ),
        (
            with(
                k,
                ", { direction = [1, 0, 0], colour = [0.5, 0.5, 0.5, 1.0] }]",
                "]",
            ),
            "cloak.render.lights",
        ),
    ];
    for (text, key) in cases {
        let (got, reason) = err(&text);
        assert_eq!(got, key, "{reason}\n{text}");
        assert!(!reason.is_empty());
    }
}

#[test]
fn chr_040_model_tables_and_cloth_lods_must_match() {
    for (text, key) in [
        (
            with(SIMPLE_CLOAK, "model = \"simple\"", "model = \"cloth\""),
            "cloak.cloth",
        ),
        (
            with(CLOTH_CLOAK, "model = \"cloth\"", "model = \"simple\""),
            "cloak.cloth",
        ),
        (
            with(
                SIMPLE_CLOAK,
                "model = \"simple\"",
                "model = \"simple\"\ncloth_lods = [0]",
            ),
            "cloak.cloth_lods",
        ),
        (
            with(CLOTH_CLOAK, "cloth_lods = [0]\n", ""),
            "cloak.cloth.cloth_lods",
        ),
        (
            with(CLOTH_CLOAK, "cloth_lods = [0]", "cloth_lods = [1]"),
            "cloak.cloth.cloth_lods[0]",
        ),
        (
            with(CLOTH_CLOAK, "cloth_lods = [0]", "cloth_lods = [2]"),
            "cloak.cloth.cloth_lods[0]",
        ),
        (
            with(CLOTH_CLOAK, "cloth_lods = [0]", "cloth_lods = [4]"),
            "cloak.cloth.cloth_lods[0]",
        ),
        (
            with(CLOTH_CLOAK, "cloth_lods = [0]", "cloth_lods = [0, 0]"),
            "cloak.cloth.cloth_lods[1]",
        ),
    ] {
        assert_eq!(err(&text).0, key);
    }
    let start = CLOTH_CLOAK.find("[cloak.simple]").unwrap();
    let end = CLOTH_CLOAK.find("[cloak.cloth]").unwrap();
    assert_eq!(
        err(&with(CLOTH_CLOAK, &CLOTH_CLOAK[start..end], "")).0,
        "cloak.simple"
    );
    round_trip(&plug::parse(with(CLOTH_CLOAK, "cloth_lods = [0]", "cloth_lods = []").as_bytes()).unwrap());
}

#[test]
fn chr_041_042_require_each_movement_state_table() {
    for model in ["simple", "cloth"] {
        for state in ["stand", "walk", "run", "back"] {
            let key = format!("cloak.{model}.{state}");
            let start = CLOTH_CLOAK.find(&format!("[{key}]")).unwrap();
            // The next section header begins with a newline and bracket. Array values are inline.
            let end = CLOTH_CLOAK[start + 1..]
                .find("\n[")
                .map(|i| start + 2 + i)
                .unwrap_or(CLOTH_CLOAK.len());
            assert_eq!(err(&with(CLOTH_CLOAK, &CLOTH_CLOAK[start..end], "")).0, key);
        }
    }
}

#[test]
fn chr_040_old_cloak_shapes_report_the_format_migration() {
    let simple = with(SIMPLE_CLOAK, "mass = 1.0", "mass = 1.0\ngravity_walk = [0, 0, 0]");
    let cloth = with(CLOTH_CLOAK, "[cloak.cloth.run]", "[cloak.cloth.wind_run]");
    for legacy in [simple, cloth] {
        let (key, reason) = err(&legacy);
        assert_eq!(key, "cloak.model");
        assert!(reason.contains("plug format 1 cloak parameters must be migrated to format 2"));
    }
}

#[test]
fn non_toml_input_is_refused() {
    assert!(matches!(plug::parse(b"\xff\xfe"), Err(DescError::Utf8)));
    assert!(matches!(plug::parse(b"mesh = "), Err(DescError::Syntax(_))));
    assert!(matches!(
        plug::parse(b"joint = 1\njoint = 2\n"),
        Err(DescError::Syntax(_))
    ));
    let big = vec![b' '; plug::MAX_PLUG_BYTES + 1];
    assert!(matches!(plug::parse(&big), Err(DescError::TooLarge { .. })));
}

#[test]
fn floats_read_back_exactly() {
    // The writer's float text must read back to the same f32 through the TOML parser's f64.
    let mut state: u32 = 0x1234_5678;
    for _ in 0..3000 {
        let mut v = [0.0f32; 3];
        for x in &mut v {
            loop {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                let f = f32::from_bits(state);
                if f.is_finite() {
                    *x = f;
                    break;
                }
            }
        }
        let mut p = Plug::new("a.glb", JointRef::Index(1));
        p.offset = v;
        let back = plug::parse(p.to_toml().as_bytes()).unwrap();
        assert_eq!(back.offset.map(f32::to_bits), v.map(f32::to_bits));
    }
}
