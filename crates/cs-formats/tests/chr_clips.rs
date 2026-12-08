//! Clip tables (CHR-012): every field, the defaults, each invalid value refused with a message naming the
//! clip and field, the cross-check against the timeline's length, and the deterministic writer.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use cs_formats::character::clips::{
    self, Clip, ClipEvent, ClipTable, ClipsError, DEFAULT_RATE, EventKind, LoopMode, MAX_BYTES, MAX_CLIPS,
    MAX_EVENTS, parse,
};
use cs_formats::character::skeleton::{IDENTITY, Joint, JointTransform, Skeleton};
use cs_formats::character::timeline::{Channel, ChannelKeys, Timeline, sample};
use cs_formats::character::{AnimationError, AnimationInfo, validate_animation};
use proptest::prelude::*;

const FULL: &str = r#"
# Every field.
[[clip]]
name = "walk"
label = "Walk forward"
start = 0
end = 24
rate = 30.0
blend_time = 0.25
loop = "wrap"
events = [{ kind = "sound0", frame = 6 }, { kind = "sound1", frame = 18.5 }]

[[clip]]
name = "attack"
start = 30.5
end = 50
rate = 0
blend_time = 0
loop = "pause_blend"
events = [
  { kind = "hit0", frame = 40 },
  { kind = "hit1", frame = 41 },
  { kind = "trail_start", frame = 35 },
  { kind = "trail_end", frame = 45 },
]

# Only the required fields.
[[clip]]
name = "pose"
start = 60
end = 60
"#;

#[test]
fn parses_every_field() {
    let t = parse(FULL.as_bytes()).unwrap();
    assert_eq!(t.clips().len(), 3);
    let walk = &t.clips()[0];
    assert_eq!(walk.name, "walk");
    assert_eq!(walk.label.as_deref(), Some("Walk forward"));
    assert_eq!(
        (walk.start, walk.end, walk.rate, walk.blend_time),
        (0.0, 24.0, 30.0, 0.25)
    );
    assert_eq!(walk.loop_mode, LoopMode::Wrap);
    assert_eq!(
        walk.events,
        vec![
            ClipEvent {
                kind: EventKind::Sound0,
                frame: 6.0
            },
            ClipEvent {
                kind: EventKind::Sound1,
                frame: 18.5
            }
        ]
    );
    let attack = &t.clips()[1];
    assert_eq!((attack.start, attack.end, attack.rate), (30.5, 50.0, 0.0));
    assert_eq!(attack.loop_mode, LoopMode::PauseBlend);
    let kinds: Vec<EventKind> = attack.events.iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        vec![
            EventKind::Hit0,
            EventKind::Hit1,
            EventKind::TrailStart,
            EventKind::TrailEnd
        ]
    );
    // Referred to by name or position.
    assert_eq!(t.index_of("attack"), Some(1));
    assert_eq!(t.by_name("pose").map(|c| c.start), Some(60.0));
    assert_eq!(t.get(2).map(|c| c.name.as_str()), Some("pose"));
    assert_eq!(t.index_of("run"), None);
    assert_eq!(t.index_of("Walk forward"), None);
    assert_eq!(t.by_name("Walk forward"), None);
    let info = clips::validate(FULL.as_bytes()).unwrap();
    assert_eq!((info.format_version, info.clips, info.events), (1, 3, 6));
    assert!(matches!(
        validate_animation(FULL.as_bytes()),
        Ok(AnimationInfo::Clips(_))
    ));
}

#[test]
fn defaults() {
    let t = parse(FULL.as_bytes()).unwrap();
    let pose = &t.clips()[2];
    assert_eq!(pose, &Clip::new("pose", 60.0, 60.0));
    assert_eq!(pose.label, None);
    assert_eq!(pose.rate, DEFAULT_RATE);
    assert_eq!(pose.rate, 30.0);
    assert_eq!(pose.blend_time, 0.0);
    assert_eq!(pose.loop_mode, LoopMode::Wrap);
    assert!(pose.events.is_empty());
    // End before start is accepted (the runtime handles it, ANI-004).
    let t = parse(b"[[clip]]\nname = \"back\"\nstart = 10\nend = 2\n").unwrap();
    assert_eq!((t.clips()[0].start, t.clips()[0].end), (10.0, 2.0));
}

/// The parse error for `text`, which must name `at` and contain `needle`.
fn refused(text: &str, at: &str, needle: &str) {
    match parse(text.as_bytes()) {
        Err(e @ ClipsError::Invalid { .. }) => {
            let msg = e.to_string();
            assert!(
                msg.contains(at) && msg.contains(needle),
                "`{msg}` lacks `{at}` / `{needle}`"
            );
        }
        other => panic!("{text:?}: expected an error at `{at}`, got {other:?}"),
    }
}

fn clip(fields: &str) -> String {
    format!("[[clip]]\n{fields}\n")
}

#[test]
fn chr_012_empty_clip_tables_round_trip() {
    let empty = ClipTable::new(vec![]).unwrap();
    for input in ["", "# No clips\n", "clip = []\n"] {
        assert_eq!(parse(input.as_bytes()).unwrap(), empty);
        assert_eq!(clips::validate(input.as_bytes()).unwrap().clips, 0);
        assert!(
            matches!(validate_animation(input.as_bytes()), Ok(AnimationInfo::Clips(info))
            if (info.format_version, info.clips, info.events) == (1, 0, 0))
        );
    }
    assert_eq!(empty.to_toml(), "clip = []\n");
    assert_eq!(parse(empty.to_toml().as_bytes()).unwrap(), empty);
}

#[test]
fn map_063_label_accepts_up_to_128_utf8_bytes() {
    let base = "name = \"a\"\nstart = 0\nend = 10";
    let label = "é".repeat(64);
    let text = clip(&format!("{base}\nlabel = \"{label}\""));
    let table = parse(text.as_bytes()).unwrap();
    assert_eq!(table.clips()[0].label.as_deref(), Some(label.as_str()));
    assert_eq!(parse(table.to_toml().as_bytes()).unwrap(), table);

    let text = clip(&format!("{base}\nlabel = \"\""));
    let table = parse(text.as_bytes()).unwrap();
    assert_eq!(table.clips()[0].label.as_deref(), Some(""));
    assert_eq!(parse(table.to_toml().as_bytes()).unwrap(), table);

    for value in [r#""a\tb""#, r#""a\u0085b""#] {
        refused(
            &clip(&format!("{base}\nlabel = {value}")),
            "clip[0].label",
            "control",
        );
    }
    refused(
        &clip(&format!("{base}\nlabel = \"{label}a\"")),
        "clip[0].label",
        "at most 128 bytes",
    );
    refused(
        &clip(&format!("{base}\nlabel = 5")),
        "clip[0].label",
        "must be a string",
    );
    assert!(matches!(
        parse(b"[[clip]]\nlabel = \"\xff\"\n"),
        Err(ClipsError::Utf8)
    ));
}

#[test]
fn each_invalid_value_is_refused_with_a_message() {
    let base = "name = \"a\"\nstart = 0\nend = 10";
    parse(clip(base).as_bytes()).unwrap();
    // Structure.
    refused("clips = []", "clips", "unknown top-level key");
    refused("clip = 3", "clip", "array of tables");
    refused("clip = [1]", "clip[0]", "must be a table");
    refused(
        &clip(&format!("{base}\nspeed = 2")),
        "clip[0].speed",
        "unknown field",
    );
    // name
    refused(&clip("start = 0\nend = 1"), "clip[0].name", "required");
    refused(&clip("name = 5\nstart = 0\nend = 1"), "clip[0].name", "string");
    refused(
        &clip("name = \"\"\nstart = 0\nend = 1"),
        "clip[0].name",
        "1 to 64 bytes",
    );
    refused(
        &clip(&format!("name = \"{}\"\nstart = 0\nend = 1", "x".repeat(65))),
        "clip[0].name",
        "1 to 64",
    );
    refused(
        &clip("name = \"a\\tb\"\nstart = 0\nend = 1"),
        "clip[0].name",
        "control",
    );
    refused(
        &format!("{}{}", clip(base), clip(base)),
        "clip[1].name",
        "already the name",
    );
    // start, end
    refused(&clip("name = \"a\"\nend = 1"), "clip[0].start", "required");
    refused(&clip("name = \"a\"\nstart = 1"), "clip[0].end", "required");
    refused(
        &clip("name = \"a\"\nstart = -1\nend = 1"),
        "clip[0].start",
        "from 0",
    );
    refused(
        &clip("name = \"a\"\nstart = \"0\"\nend = 1"),
        "clip[0].start",
        "number",
    );
    refused(
        &clip("name = \"a\"\nstart = 0\nend = nan"),
        "clip[0].end",
        "finite",
    );
    refused(
        &clip("name = \"a\"\nstart = 0\nend = inf"),
        "clip[0].end",
        "finite",
    );
    refused(
        &clip("name = \"a\"\nstart = 0\nend = 1e30"),
        "clip[0].end",
        "from 0",
    );
    refused(
        &clip("name = \"a\"\nstart = 0\nend = 9223372036854775807"),
        "clip[0].end",
        "range",
    );
    // rate
    refused(&clip(&format!("{base}\nrate = -1")), "clip[0].rate", "from 0");
    refused(&clip(&format!("{base}\nrate = 1e9")), "clip[0].rate", "from 0");
    refused(&clip(&format!("{base}\nrate = true")), "clip[0].rate", "number");
    // blend_time
    refused(
        &clip(&format!("{base}\nblend_time = -0.5")),
        "clip[0].blend_time",
        "from 0",
    );
    refused(
        &clip(&format!("{base}\nblend_time = 4000")),
        "clip[0].blend_time",
        "from 0",
    );
    // loop
    refused(&clip(&format!("{base}\nloop = \"once\"")), "clip[0].loop", "wrap");
    refused(&clip(&format!("{base}\nloop = 1")), "clip[0].loop", "pause_blend");
    // events
    refused(&clip(&format!("{base}\nevents = 3")), "clip[0].events", "array");
    refused(
        &clip(&format!("{base}\nevents = [3]")),
        "clip[0].events[0]",
        "table",
    );
    refused(
        &clip(&format!("{base}\nevents = [{{ frame = 1 }}]")),
        "clip[0].events[0].kind",
        "required",
    );
    refused(
        &clip(&format!("{base}\nevents = [{{ kind = \"boom\", frame = 1 }}]")),
        "clip[0].events[0].kind",
        "unknown kind `boom`",
    );
    refused(
        &clip(&format!("{base}\nevents = [{{ kind = 1, frame = 1 }}]")),
        "clip[0].events[0].kind",
        "string",
    );
    refused(
        &clip(&format!("{base}\nevents = [{{ kind = \"hit0\" }}]")),
        "clip[0].events[0].frame",
        "required",
    );
    refused(
        &clip(&format!("{base}\nevents = [{{ kind = \"hit0\", frame = -2 }}]")),
        "clip[0].events[0].frame",
        "from 0",
    );
    refused(
        &clip(&format!(
            "{base}\nevents = [{{ kind = \"hit0\", frame = 1, sound = 2 }}]"
        )),
        "clip[0].events[0].sound",
        "unknown field",
    );
    let many = vec!["{ kind = \"hit0\", frame = 1 }"; MAX_EVENTS + 1].join(", ");
    refused(
        &clip(&format!("{base}\nevents = [{many}]")),
        "clip[0].events",
        "at most 64",
    );
    // Counts and bytes.
    let mut big = String::new();
    for i in 0..=MAX_CLIPS {
        big.push_str(&format!("[[clip]]\nname = \"c{i}\"\nstart = 0\nend = 1\n"));
    }
    refused(&big, "clip", "at most 4096");
    assert!(matches!(
        parse(&vec![b' '; MAX_BYTES + 1]),
        Err(ClipsError::TooLarge(_))
    ));
    assert!(matches!(
        parse(b"[[clip]]\nname = \"\xff\"\n"),
        Err(ClipsError::Utf8)
    ));
    let e = parse(b"[[clip]\nname = 1").unwrap_err();
    assert!(matches!(e, ClipsError::Toml(_)), "{e:?}");
    assert!(e.to_string().starts_with("clip table: TOML"));
    assert!(matches!(
        validate_animation(b"[[clip]]"),
        Err(AnimationError::Clips(_))
    ));
}

fn timeline_8_frames() -> Timeline {
    let skel = Skeleton::new(vec![Joint {
        name: None,
        parent: None,
        rest: JointTransform::IDENTITY,
        scale_in_parent_space: false,
        inverse_bind: IDENTITY,
    }])
    .unwrap();
    Timeline::for_skeleton(
        &skel,
        30.0,
        vec![Channel {
            node: 0,
            times: (0..5).map(|i| i as f32 / 15.0).collect(),
            keys: ChannelKeys::Translation((0..5).map(|i| [i as f32, 0.0, 0.0]).collect()),
            keys_per_second: Some(15.0),
        }],
    )
    .unwrap()
}

#[test]
fn t_chr_02_clip_ends_past_timeline_are_valid_and_reported() {
    let tl = timeline_8_frames();
    assert!((tl.length_frames() - 8.0).abs() < 1e-4);
    let text = [
        clip("name = \"within\"\nstart = 0\nend = 8.0005\nevents = [{ kind = \"hit0\", frame = 20 }]"),
        clip("name = \"end\"\nstart = 0\nend = 9"),
        clip("name = \"start\"\nstart = 9\nend = 2"),
        clip("name = \"both\"\nstart = 10\nend = 12"),
    ]
    .concat();
    let table = parse(text.as_bytes()).unwrap();
    assert_eq!(
        clips::validate_with_timeline(text.as_bytes(), &tl).unwrap(),
        table.info()
    );
    let report = table.check_timeline(&tl);
    assert_eq!(
        report
            .iter()
            .map(|(i, clip)| (*i, clip.name.as_str()))
            .collect::<Vec<_>>(),
        [(1, "end"), (2, "start"), (3, "both")]
    );
    for (_, clip) in report {
        assert_eq!(
            sample(&tl, 0, clip.start.max(clip.end)).translation,
            Some([4.0, 0.0, 0.0])
        );
    }
    assert!(clips::validate_with_timeline(b"clip = 3", &tl).is_err());
}

#[test]
fn map_063_writer_is_deterministic_and_round_trips_labels() {
    let t = parse(FULL.as_bytes()).unwrap();
    let text = t.to_toml();
    assert_eq!(text, t.to_toml());
    let back = parse(text.as_bytes()).unwrap();
    assert_eq!(back, t);
    assert_eq!(back.to_toml(), text);
    assert!(text.starts_with(
        "[[clip]]\nname = \"walk\"\nlabel = \"Walk forward\"\nstart = 0.0\nend = 24.0\nrate = 30.0\n"
    ));
    assert!(
        text.contains("events = [{ kind = \"sound0\", frame = 6.0 }, { kind = \"sound1\", frame = 18.5 }]")
    );
    // Names and repeated labels with quotes and non-ASCII text survive.
    let label = Some("Élan \"rapide\" \\ suite".into());
    let odd = ClipTable::new(vec![
        Clip {
            label: label.clone(),
            ..Clip::new("say \"hi\" \\ ünï", 0.1, 0.3)
        },
        Clip {
            label,
            ..Clip::new("b", 0.0, 1.0)
        },
    ])
    .unwrap();
    assert_eq!(parse(odd.to_toml().as_bytes()).unwrap(), odd);
    // ClipTable::new applies the same rules as the parser.
    assert!(ClipTable::new(vec![Clip::new("a", 0.0, f32::NAN)]).is_err());
    assert!(ClipTable::new(vec![Clip::new("a", 0.0, 1.0), Clip::new("a", 0.0, 1.0)]).is_err());
}

fn arb_clip() -> impl Strategy<Value = Clip> {
    let frame = || prop_oneof![0.0f32..1e6, (0u32..100_000).prop_map(|v| v as f32)];
    (
        "[a-z][a-z0-9_ ]{0,20}",
        prop::option::of("[a-zA-Z0-9_ ]{0,128}"),
        frame(),
        frame(),
        0.0f32..1000.0,
        0.0f32..10.0,
        any::<bool>(),
        prop::collection::vec((0usize..6, frame()), 0..8),
    )
        .prop_map(
            |(name, label, start, end, rate, blend_time, pause, events)| Clip {
                name,
                label,
                start,
                end,
                rate,
                blend_time,
                loop_mode: if pause {
                    LoopMode::PauseBlend
                } else {
                    LoopMode::Wrap
                },
                events: events
                    .into_iter()
                    .map(|(k, frame)| ClipEvent {
                        kind: EventKind::ALL[k],
                        frame,
                    })
                    .collect(),
            },
        )
}

proptest! {
    #[test]
    fn written_tables_read_back_identically(clips in prop::collection::vec(arb_clip(), 0..6)) {
        let mut clips = clips;
        for (i, c) in clips.iter_mut().enumerate() {
            c.name = format!("{i}{}", c.name);
        }
        let t = ClipTable::new(clips).unwrap();
        let text = t.to_toml();
        let back = parse(text.as_bytes()).unwrap();
        prop_assert_eq!(&back, &t);
        prop_assert_eq!(back.to_toml(), text);
    }
}
