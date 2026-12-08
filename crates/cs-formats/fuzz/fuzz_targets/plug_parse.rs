//! T-ARCH-09 / TST-003: strict plug descriptor parsing never panics (ARCH-121); accepted descriptors
//! round-trip through the deterministic writer.
#![no_main]

use cs_formats::character::plug::{self, DEFAULT_TRAIL_INNER_DIVISOR};
use libfuzzer_sys::fuzz_target;

const SEED: &[u8] = br#"mesh = "items/sword.glb"
joint = 12
offset = [0.0, 0.1, -0.05]
rotation = [0.0, 0.7071068, 0.0, 0.7071068]
scale = [1.5, 2.0, 1.0]
effect_mesh = "items/glow.glb"

[material]
texture = "items/sword.ktx2"
blend = { src = "src_alpha", dst = "one" }

[trail]
steps = 8
point_a = 0.25
point_b = 1.1
colour = [255, 128, 64, 200]
"#;

fn exercise(bytes: &[u8]) {
    let Ok(p) = plug::parse(bytes) else {
        return;
    };
    let _ = p.matrix();
    if let Some(t) = &p.trail {
        for j in 0..=t.steps {
            let _ = t.edge_colours(j, DEFAULT_TRAIL_INNER_DIVISOR);
        }
    }
    let text = p.to_toml();
    let back = plug::parse(text.as_bytes()).expect("written plug reads back");
    assert_eq!(back, p);
    assert_eq!(back.to_toml(), text);
}

fuzz_target!(|bytes: &[u8]| {
    exercise(bytes);
    let mut d = SEED.to_vec();
    for [offset, value] in bytes.as_chunks::<2>().0.iter().take(32).copied() {
        let index = usize::from(offset) * 7 % d.len();
        d[index] = value;
    }
    exercise(&d);
});
