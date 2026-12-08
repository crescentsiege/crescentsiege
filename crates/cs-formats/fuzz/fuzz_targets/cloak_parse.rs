//! CHR-040 to CHR-043 / TST-003: cloak tables round-trip without panics.
#![no_main]

use cs_formats::character::plug;
use libfuzzer_sys::fuzz_target;

const CLOAK: &[u8] = br#"joint = "spine"
[cloak]
grid = "chr/grid.glb"
columns = 3
rows = 3
lod_grids = [{ columns = [0, 1, 2], rows = [0, 1, 2] }, "none"]
fixed_rows = 1
anchor_row = 0
model = "cloth"
emblem_cells = [[0, 0], [1, 1]]

[cloak.simple]
mass = 1.0
damping = 0.9
spring_k = 0.05
angle_base = 0.5
angle_step = 0.1
stand = { gravity = [0.0, -0.002, 0.0], force = 0.0, angle_scale = 1.0 }
walk = { gravity = [0.0, -0.002, 0.0], force = 0.001, angle_scale = 1.0 }
run = { gravity = [0.0, -0.001, 0.002], force = 0.003, angle_scale = 1.2 }
back = { gravity = [0.0, -0.003, -0.002], force = 0.002, angle_scale = -1.0 }

[cloak.cloth]
cloth_lods = [0]
max_dt = 0.05
damping_base = 0.2
link_k = 300
gravity = [0.0, -9.8, 0.0]
locked_x = [6, 8]
stand = { interval = 2.0, angle = [-0.5, 0.5], speed = [0.0, 0.0], z_offset = 0.1, z_clamp = [-1.0, 1.0], move_rate = 0.75 }
walk = { interval = 2.0, angle = [-0.5, 0.5], speed = [0.0, 1.5], z_offset = 0.1, z_clamp = [-1.0, 1.0], move_rate = 1.0 }
run = { interval = 1.0, angle = [-0.2, 0.2], speed = [1.0, 3.0], z_offset = 0.5, z_clamp = [0.0, 2.0], move_rate = 2.0 }
back = { interval = 3.0, angle = [-0.5, 0.5], speed = [0.0, 1.5], z_offset = -0.1, z_clamp = [-1.0, 1.0], move_rate = 0.5 }
"#;

fn exercise(bytes: &[u8]) {
    let Ok(plug) = plug::parse(bytes) else {
        return;
    };
    if plug.cloak.is_some() {
        let text = plug.to_toml();
        let decoded = plug::parse(text.as_bytes()).expect("written cloak reads back");
        assert_eq!(decoded, plug);
        assert_eq!(decoded.to_toml(), text);
    }
}

fuzz_target!(|bytes: &[u8]| {
    exercise(bytes);
    let mut mutated = CLOAK.to_vec();
    for [lo, hi, byte] in bytes.as_chunks::<3>().0.iter().take(32).copied() {
        let index = usize::from(u16::from_le_bytes([lo, hi])) % mutated.len();
        mutated[index] = byte;
    }
    exercise(&mutated);
});
