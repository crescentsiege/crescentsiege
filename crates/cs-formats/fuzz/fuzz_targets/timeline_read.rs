//! T-ARCH-09 / TST-003: the timeline reader must never panic (ARCH-121). Accepted timelines are sampled
//! at frames derived from the input and written back; the written file must read back equal.
#![no_main]

use std::sync::OnceLock;

use cs_formats::character::timeline::{Channel, ChannelKeys, ChannelPath, Timeline, TimelineNode, sample};
use cs_formats::gltf::Limits;
use libfuzzer_sys::fuzz_target;

fn seed() -> &'static [u8] {
    static SEED: OnceLock<Vec<u8>> = OnceLock::new();
    SEED.get_or_init(|| {
        let nodes = vec![
            TimelineNode {
                name: Some("root".into()),
                children: vec![1],
            },
            TimelineNode::default(),
        ];
        let channels = vec![
            Channel {
                node: 0,
                times: (0..4).map(|i| i as f32 / 15.0).collect(),
                keys: ChannelKeys::Translation((0..4).map(|i| [i as f32, 0.0, 1.0]).collect()),
                keys_per_second: Some(15.0),
            },
            Channel {
                node: 1,
                times: vec![0.0, 0.1, 0.3],
                keys: ChannelKeys::Rotation(vec![
                    [0.0, 0.0, 0.0, 1.0],
                    [0.0, 0.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0, 1.0],
                ]),
                keys_per_second: None,
            },
            Channel {
                node: 1,
                times: (0..3).map(|i| i as f32 / 30.0).collect(),
                keys: ChannelKeys::Scale(vec![[1.0; 3], [2.0; 3], [0.5; 3]]),
                keys_per_second: Some(30.0),
            },
        ];
        Timeline::new(nodes, 30.0, channels)
            .and_then(|t| t.to_glb())
            .expect("seed timeline")
    })
}

/// XORs bytes of `seed` at offsets taken from `data`.
fn patch(seed: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = seed.to_vec();
    if out.is_empty() {
        return out;
    }
    for p in data.chunks_exact(3) {
        let at = usize::from(u16::from_le_bytes([p[0], p[1]])) % out.len();
        out[at] ^= p[2];
    }
    out
}

fn exercise(bytes: &[u8], data: &[u8]) {
    let limits = Limits {
        max_glb_bytes: 1 << 20,
        max_decoded_bytes: 1 << 24,
    };
    let Ok(tl) = Timeline::from_slice_with(bytes, &limits) else {
        return;
    };
    let _ = tl.info();
    let mut frames: Vec<f32> = data
        .chunks_exact(4)
        .take(16)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    frames.extend([-1.0, 0.0, 0.5, 1.0, tl.length_frames(), tl.length_frames() + 1.0]);
    for node in 0..tl.nodes().len() {
        for &f in &frames {
            let s = sample(&tl, node, f);
            if let Some(r) = s.rotation
                && r.iter().all(|v| v.is_finite())
            {
                let len: f32 = r.iter().map(|v| v * v).sum();
                assert!((len - 1.0).abs() < 1e-3, "rotation {r:?} is not unit length");
            }
        }
        let _ = tl.channel(node, ChannelPath::Rotation);
    }
    let written = tl.to_glb().expect("a valid timeline writes");
    let back = Timeline::from_slice(&written).expect("a written timeline reads");
    assert_eq!(back, tl);
}

fuzz_target!(|data: &[u8]| {
    exercise(data, data);
    exercise(&patch(seed(), data), data);
});
