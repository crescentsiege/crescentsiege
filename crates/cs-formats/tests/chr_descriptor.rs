//! Character descriptors (spec 15 §6, CHR-050 to CHR-052; CHR-023 slots; PKG-012 references): T-CHR-06
//! (data side), every field, defaults, each invalid value refused naming its key, the deterministic writer
//! and the `CharacterSet` joint check.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use cs_formats::character::descriptor::{
    self, Character, CharacterSet, DescError, JointNames, JointProblem, JointRange, JointRef, LodThresholds,
    PlugEntry,
};
use cs_formats::character::part::{IDENTITY, PartData, PartJoint};
use cs_formats::character::plug::{self, Plug};

const ORC: &str = r#"
skeleton = "chr/orc/orc.skel.glb"
timeline = "chr/orc/orc.timeline.glb"
clips = "chr/orc/orc.csclips"
collision = "chr/orc/collision.part.glb"
scale = [1.2, 1.5, 1.2]

[parts]
upper = "chr/orc/upper.part.glb"
lower = "chr/orc/lower.part.glb"
"head gear" = "chr/orc/helmet.part.glb"

[plugs]
right_hand = "items/axe.csplug"
left_hand = { plug = "items/shield.csplug", joint = "hand_l" }
back = { plug = "items/cloak.csplug", joint = 4 }

[lod]
thresholds = [[1.0, 2.5, 5.0, 10.0], [0.8, 2.0, 4.0], [0.5]]

[layers]
lower = { first = 1, last = 3 }
upper = { first = "spine", last = "hand_l" }
"#;

const MINIMAL: &str = "skeleton = \"a.skel.glb\"\ntimeline = \"a.timeline.glb\"\nclips = \"a.csclips\"\n";

struct Skel(Vec<&'static str>);

impl JointNames for Skel {
    fn joint_index(&self, name: &str) -> Option<usize> {
        self.0.iter().position(|n| *n == name)
    }
    fn joint_count(&self) -> usize {
        self.0.len()
    }
}

fn skel() -> Skel {
    Skel(vec![
        "root", "pelvis", "thigh", "foot", "spine", "neck", "hand_r", "hand_l",
    ])
}

fn round_trip(c: &Character) {
    let text = c.to_toml();
    assert_eq!(text, c.to_toml(), "deterministic");
    let back = descriptor::parse(text.as_bytes()).unwrap_or_else(|e| panic!("{e}\n{text}"));
    assert_eq!(&back, c, "{text}");
    assert_eq!(back.to_toml(), text);
}

#[test]
fn chr_050_every_field() {
    let c = descriptor::parse(ORC.as_bytes()).unwrap();
    assert_eq!(c.skeleton, "chr/orc/orc.skel.glb");
    assert_eq!(c.timeline, "chr/orc/orc.timeline.glb");
    assert_eq!(c.clips, "chr/orc/orc.csclips");
    assert_eq!(c.collision.as_deref(), Some("chr/orc/collision.part.glb"));
    assert_eq!(c.scale, [1.2, 1.5, 1.2]);
    assert_eq!(c.parts.len(), 3);
    assert_eq!(c.parts["head gear"], "chr/orc/helmet.part.glb");
    assert_eq!(
        c.plugs["right_hand"],
        PlugEntry {
            plug: "items/axe.csplug".into(),
            joint: None
        }
    );
    assert_eq!(c.plugs["left_hand"].joint, Some(JointRef::Name("hand_l".into())));
    assert_eq!(c.plugs["back"].joint, Some(JointRef::Index(4)));
    let info = descriptor::validate(ORC.as_bytes()).unwrap();
    assert_eq!((info.format_version, info.parts, info.plugs), (1, 3, 3));
    round_trip(&c);
}

#[test]
fn chr_050_defaults() {
    let c = descriptor::parse(MINIMAL.as_bytes()).unwrap();
    assert_eq!(c, Character::new("a.skel.glb", "a.timeline.glb", "a.csclips"));
    assert_eq!(c.scale, [1.0; 3]);
    assert!(c.parts.is_empty() && c.plugs.is_empty());
    assert!(c.collision.is_none() && c.lod.is_none());
    assert!(c.layers.lower.is_none() && c.layers.upper.is_none());
    assert_eq!(c.to_toml(), MINIMAL);
}

#[test]
fn t_chr_06_lod_thresholds_and_layers_parse_and_validate() {
    let c = descriptor::parse(ORC.as_bytes()).unwrap();
    let lod = c.lod.as_ref().unwrap();
    assert_eq!(lod.rows().len(), 3);
    assert_eq!(lod.rows()[1], vec![0.8, 2.0, 4.0]);
    // CHR-051: the first i with v below thresholds[r][i]; none: not drawn.
    assert_eq!(lod.lod(0, 0.0), Some(0));
    assert_eq!(lod.lod(0, 1.0), Some(1));
    assert_eq!(lod.lod(0, 9.99), Some(3));
    assert_eq!(lod.lod(0, 10.0), None);
    assert_eq!(lod.lod(1, 3.0), Some(2));
    assert_eq!(lod.lod(1, 4.0), None);
    assert_eq!(lod.lod(2, 0.4), Some(0));
    assert_eq!(lod.lod(9, 0.4), Some(0), "rows past the last use the last");
    assert_eq!(lod.lod(0, f32::NAN), None);
    // CHR-052 layers.
    assert_eq!(
        c.layers.lower,
        Some(JointRange {
            first: JointRef::Index(1),
            last: JointRef::Index(3)
        })
    );
    assert_eq!(
        c.layers.upper.as_ref().unwrap().first,
        JointRef::Name("spine".into())
    );
    let report = CharacterSet::new(&c, &skel()).check();
    assert_eq!(report.lower, Some(1..=3));
    assert_eq!(report.upper, Some(4..=7));
    // Validation through the constructor too.
    assert!(LodThresholds::new(vec![]).is_err());
    assert!(LodThresholds::new(vec![vec![1.0; 5]]).is_err());
    assert!(LodThresholds::new(vec![vec![-1.0]]).is_err());
    assert!(LodThresholds::new(vec![vec![f32::INFINITY]]).is_err());
    assert!(LodThresholds::new(vec![vec![0.0]; 17]).is_err());
    assert!(LodThresholds::new(vec![vec![0.0]; 16]).is_ok());
}

#[test]
fn chr_023_slots_checked_against_the_profile() {
    let c = descriptor::parse(ORC.as_bytes()).unwrap();
    assert!(
        c.check_part_slots(&["upper", "lower", "head gear", "feet"])
            .is_ok()
    );
    let e = c.check_part_slots(&["upper", "lower"]).unwrap_err();
    assert_eq!(e.key(), Some("parts.head gear"));
    assert!(c.check_plug_slots(&["right_hand", "left_hand", "back"]).is_ok());
    let e = c.check_plug_slots(&["right_hand".to_owned()]).unwrap_err();
    assert_eq!(e.key(), Some("plugs.back"));
}

#[test]
fn character_set_reports_dangling_joints() {
    let c = descriptor::parse(ORC.as_bytes()).unwrap();
    let axe = plug::parse(b"mesh = \"items/axe.glb\"\njoint = \"hand_r\"\n").unwrap();
    let report = CharacterSet::new(&c, &skel())
        .with_plug("right_hand", &axe)
        .check();
    assert!(report.is_ok(), "{:?}", report.issues);
    assert_eq!(report.plug_joints["right_hand"], 6);
    assert_eq!(report.plug_joints["left_hand"], 7);
    assert_eq!(report.plug_joints["back"], 4);

    // Missing names and indices out of range.
    let small = Skel(vec!["root", "pelvis", "thigh", "foot", "spine", "hand_l"]);
    let bad_axe = Plug::new("items/axe.glb", JointRef::Name("claw".into()));
    let report = CharacterSet::new(&c, &small)
        .with_plug("right_hand", &bad_axe)
        .check();
    let keys: Vec<(&str, &JointProblem)> = report
        .issues
        .iter()
        .map(|i| (i.key.as_str(), &i.problem))
        .collect();
    assert_eq!(
        keys,
        vec![(
            "plugs.right_hand (items/axe.csplug).joint",
            &JointProblem::UnknownName
        )]
    );
    assert_eq!(report.upper, Some(4..=5));

    let mut c2 = c.clone();
    c2.layers.upper = Some(JointRange {
        first: JointRef::Name("tail".into()),
        last: JointRef::Index(40),
    });
    c2.plugs.get_mut("back").unwrap().joint = Some(JointRef::Index(8));
    let report = CharacterSet::new(&c2, &skel()).check();
    let got: Vec<String> = report.issues.iter().map(ToString::to_string).collect();
    assert_eq!(report.issues.len(), 3, "{got:?}");
    assert_eq!(report.issues[0].key, "layers.upper.first");
    assert_eq!(report.issues[0].problem, JointProblem::UnknownName);
    assert_eq!(report.issues[1].key, "layers.upper.last");
    assert_eq!(report.issues[1].problem, JointProblem::OutOfRange { count: 8 });
    assert_eq!(report.issues[2].key, "plugs.back.joint");
    assert!(!report.plug_joints.contains_key("back"));
    assert!(report.upper.is_none());

    // Reversed names and overlapping ranges.
    let mut c3 = c.clone();
    c3.layers.upper = Some(JointRange {
        first: JointRef::Name("hand_l".into()),
        last: JointRef::Name("spine".into()),
    });
    let report = CharacterSet::new(&c3, &skel()).check();
    assert_eq!(report.issues[0].problem, JointProblem::Reversed);
    c3.layers.upper = Some(JointRange {
        first: JointRef::Name("foot".into()),
        last: JointRef::Name("hand_l".into()),
    });
    let report = CharacterSet::new(&c3, &skel()).check();
    assert_eq!(report.issues[0].problem, JointProblem::Overlap);

    // Parts: skin joints by name must keep their skeleton index.
    let mut part = PartData::new(
        ["root", "pelvis", "spine"]
            .iter()
            .map(|n| PartJoint {
                name: Some((*n).into()),
                parent: None,
                inverse_bind_matrix: IDENTITY,
            })
            .collect(),
    );
    let report = CharacterSet::new(&c, &skel()).with_part("upper", &part).check();
    assert_eq!(report.issues.len(), 1);
    assert_eq!(report.issues[0].key, "parts.upper.joints[2]");
    assert_eq!(
        report.issues[0].problem,
        JointProblem::Mismatch { skeleton_index: 4 }
    );
    part.joints.truncate(2);
    let report = CharacterSet::new(&c, &skel())
        .with_part("collision", &part)
        .check();
    assert!(report.is_ok());
    let _ = format!("{:?}", CharacterSet::new(&c, &skel()));
}

#[test]
fn writer_round_trips() {
    round_trip(&descriptor::parse(ORC.as_bytes()).unwrap());
    let mut c = Character::new("s.glb", "t.glb", "c.csclips");
    c.parts.insert("we\"ird".into(), "p.part.glb".into());
    c.lod = Some(LodThresholds::new(vec![vec![0.1, 0.25]]).unwrap());
    c.layers.lower = Some(JointRange {
        first: JointRef::Index(0),
        last: JointRef::Name("a b".into()),
    });
    round_trip(&c);
}

fn err(text: &str) -> (String, String) {
    match descriptor::parse(text.as_bytes()) {
        Err(DescError::Field { key, reason }) => (key, reason),
        other => panic!("expected a field error for\n{text}\ngot {other:?}"),
    }
}

fn with(base: &str, from: &str, to: &str) -> String {
    assert!(base.contains(from), "{from}");
    base.replacen(from, to, 1)
}

#[test]
fn each_invalid_value_is_refused_naming_the_key() {
    let o = ORC;
    let many_parts: String = (0..65).fold(format!("{MINIMAL}[parts]\n"), |s, i| {
        format!("{s}s{i} = \"p.glb\"\n")
    });
    let cases: Vec<(String, &str)> = vec![
        (with(o, "skeleton = \"chr/orc/orc.skel.glb\"\n", ""), "skeleton"),
        (
            with(o, "timeline = \"chr/orc/orc.timeline.glb\"\n", ""),
            "timeline",
        ),
        (with(o, "clips = \"chr/orc/orc.csclips\"\n", ""), "clips"),
        (with(o, "chr/orc/orc.skel.glb", "chr:orc.skel.glb"), "skeleton"),
        (
            with(o, "chr/orc/orc.timeline.glb", "../orc.timeline.glb"),
            "timeline",
        ),
        (with(o, "clips = \"chr/orc/orc.csclips\"", "clips = 7"), "clips"),
        (with(o, "chr/orc/collision.part.glb", ""), "collision"),
        (
            with(o, "scale = [1.2, 1.5, 1.2]", "scale = [1.2, 0.0, 1.2]"),
            "scale",
        ),
        (with(o, "scale = [1.2, 1.5, 1.2]", "scale = [1.2, 1.5]"), "scale"),
        (
            with(o, "scale = [1.2, 1.5, 1.2]", "scale = [1.2, inf, 1.0]"),
            "scale[1]",
        ),
        (format!("{MINIMAL}name = \"orc\"\n"), "name"),
        (with(o, "chr/orc/upper.part.glb", "Upper.glb"), "parts.upper"),
        (
            with(
                o,
                "upper = \"chr/orc/upper.part.glb\"",
                "upper = { part = \"a.glb\" }",
            ),
            "parts.upper",
        ),
        (with(o, "\"head gear\"", "\"\""), "parts."),
        (many_parts, "parts"),
        (format!("{MINIMAL}parts = 1\n"), "parts"),
        (
            with(o, "right_hand = \"items/axe.csplug\"", "right_hand = 3"),
            "plugs.right_hand",
        ),
        (
            with(
                o,
                "{ plug = \"items/shield.csplug\", joint = \"hand_l\" }",
                "{ joint = 1 }",
            ),
            "plugs.left_hand.plug",
        ),
        (
            with(o, "joint = \"hand_l\" }", "joint = \"hand_l\", offset = 1 }"),
            "plugs.left_hand.offset",
        ),
        (with(o, "joint = 4 }", "joint = -4 }"), "plugs.back.joint"),
        (with(o, "joint = 4 }", "joint = true }"), "plugs.back.joint"),
        (
            with(o, "[[1.0, 2.5, 5.0, 10.0], [0.8, 2.0, 4.0], [0.5]]", "[]"),
            "lod.thresholds",
        ),
        (
            with(o, "[1.0, 2.5, 5.0, 10.0]", "[1.0, 2.5, 5.0, 10.0, 20.0]"),
            "lod.thresholds[0]",
        ),
        (with(o, "[0.5]", "[]"), "lod.thresholds[2]"),
        (
            with(o, "[0.8, 2.0, 4.0]", "[0.8, -2.0, 4.0]"),
            "lod.thresholds[1][1]",
        ),
        (
            with(o, "[0.8, 2.0, 4.0]", "[0.8, nan, 4.0]"),
            "lod.thresholds[1][1]",
        ),
        (with(o, "[0.8, 2.0, 4.0]", "0.8"), "lod.thresholds[1]"),
        (with(o, "thresholds = ", "levels = "), "lod.levels"),
        (format!("{MINIMAL}[lod]\n"), "lod.thresholds"),
        (
            with(
                o,
                "lower = { first = 1, last = 3 }",
                "lower = { first = 3, last = 1 }",
            ),
            "layers.lower.last",
        ),
        (
            with(o, "lower = { first = 1, last = 3 }", "lower = { first = 1 }"),
            "layers.lower.last",
        ),
        (
            with(o, "lower = { first = 1, last = 3 }", "lower = { last = 3 }"),
            "layers.lower.first",
        ),
        (
            with(
                o,
                "lower = { first = 1, last = 3 }",
                "lower = { first = 1, last = 3, step = 1 }",
            ),
            "layers.lower.step",
        ),
        (
            with(o, "lower = { first = 1, last = 3 }", "lower = [1, 3]"),
            "layers.lower",
        ),
        (
            with(
                o,
                "lower = { first = 1, last = 3 }",
                "middle = { first = 1, last = 3 }",
            ),
            "layers.middle",
        ),
        (with(o, "first = \"spine\"", "first = 2.0"), "layers.upper.first"),
    ];
    for (text, key) in cases {
        let (got, reason) = err(&text);
        assert_eq!(got, key, "{reason}\n{text}");
    }
}

#[test]
fn non_toml_input_is_refused() {
    assert!(matches!(descriptor::parse(b"\xff"), Err(DescError::Utf8)));
    assert!(matches!(descriptor::parse(b"[parts"), Err(DescError::Syntax(_))));
    let big = vec![b'#'; descriptor::MAX_CHARACTER_BYTES + 1];
    assert!(matches!(descriptor::parse(&big), Err(DescError::TooLarge { .. })));
}
