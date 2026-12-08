//! T-ARCH-09 / TST-003: the clip-table parser must never panic (ARCH-121). Accepted tables are written
//! back (and must parse equal), cross-checked against a length and asked for fired events.
#![no_main]

use cs_formats::character::clips::parse;
use libfuzzer_sys::fuzz_target;

const SEED: &str = r#"[[clip]]
name = "walk"
start = 0
end = 24
rate = 30.0
blend_time = 0.25
loop = "wrap"
events = [{ kind = "sound0", frame = 6 }, { kind = "hit1", frame = 18.5 }]

[[clip]]
name = "pose"
start = 60
end = 30
loop = "pause_blend"
"#;

fn exercise(bytes: &[u8]) {
    let Ok(table) = parse(bytes) else {
        return;
    };
    let text = table.to_toml();
    let back = parse(text.as_bytes()).expect("a written table parses");
    assert_eq!(back, table);
    let _ = table.check_length(24.0);
    for c in table.clips() {
        assert_eq!(table.by_name(&c.name), Some(c));
        let n = c.fired_events(c.start - 1.0, c.end + 1.0).count();
        assert!(n <= c.events.len());
        assert_eq!(c.fired_events(c.end, c.start.min(c.end)).count(), 0);
    }
}

fuzz_target!(|data: &[u8]| {
    exercise(data);
    let mut text = SEED.as_bytes().to_vec();
    for [offset, value] in data.as_chunks::<2>().0.iter().take(32).copied() {
        let index = usize::from(offset) % text.len();
        text[index] = value;
    }
    exercise(&text);
});
