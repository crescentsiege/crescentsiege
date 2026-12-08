//! T-ARCH-09 / TST-003: strict character descriptor parsing never panics (ARCH-121); accepted
//! descriptors round-trip through the deterministic writer and resolve against a skeleton.
#![no_main]

use cs_formats::character::descriptor::{self, CharacterSet, JointNames};
use libfuzzer_sys::fuzz_target;

const SEED: &[u8] = br#"skeleton = "chr/orc/orc.skel.glb"
timeline = "chr/orc/orc.timeline.glb"
clips = "chr/orc/orc.csclips"
collision = "chr/orc/collision.part.glb"
scale = [1.2, 1.5, 1.2]

[parts]
upper = "chr/orc/upper.part.glb"
"head gear" = "chr/orc/helmet.part.glb"

[plugs]
right_hand = "items/axe.csplug"
left_hand = { plug = "items/shield.csplug", joint = "hand_l" }

[lod]
thresholds = [[1.0, 2.5, 5.0, 10.0], [0.8, 2.0, 4.0]]

[layers]
lower = { first = 1, last = 3 }
upper = { first = "spine", last = "hand_l" }
"#;

struct Skel;

const NAMES: [&str; 6] = ["root", "pelvis", "thigh", "foot", "spine", "hand_l"];

impl JointNames for Skel {
    fn joint_index(&self, name: &str) -> Option<usize> {
        NAMES.iter().position(|n| *n == name)
    }
    fn joint_count(&self) -> usize {
        NAMES.len()
    }
}

fn exercise(bytes: &[u8]) {
    let Ok(c) = descriptor::parse(bytes) else {
        return;
    };
    let report = CharacterSet::new(&c, &Skel).check();
    for r in [&report.lower, &report.upper].into_iter().flatten() {
        assert!(r.start() <= r.end() && *r.end() < NAMES.len());
    }
    if let Some(lod) = &c.lod {
        for row in 0..=lod.rows().len() {
            if let Some(i) = lod.lod(row, 3.0) {
                assert!(i < descriptor::LOD_LEVELS);
            }
        }
    }
    let _ = c.check_part_slots(&["upper", "lower"]);
    let text = c.to_toml();
    let back = descriptor::parse(text.as_bytes()).expect("written descriptor reads back");
    assert_eq!(back, c);
    assert_eq!(back.to_toml(), text);
}

fuzz_target!(|bytes: &[u8]| {
    exercise(bytes);
    let mut d = SEED.to_vec();
    for [offset, value] in bytes.as_chunks::<2>().0.iter().take(32).copied() {
        let index = usize::from(offset) * 3 % d.len();
        d[index] = value;
    }
    exercise(&d);
});
