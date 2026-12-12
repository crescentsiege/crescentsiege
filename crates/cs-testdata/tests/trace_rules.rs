//! TST-007 unit tests of the TST-040 trace checker's rules (Q-1545): unknown keys, the `unit`
//! mark, the baseline ratchet and the unit-target module walk. In process, no git or spec checkout.

#[path = "trace/checker.rs"]
mod checker;

use std::collections::BTreeSet;
use std::fs;

use checker::{Entry, evidence_rule, parse_trace, ratchet, unit_rule, unit_target_files};

fn entry(status: Option<&str>, unit: Option<&str>, reason: Option<&str>) -> Entry {
    Entry {
        file: "27-example.md".to_owned(),
        status: status.map(str::to_owned),
        unit: unit.map(str::to_owned),
        reason: reason.map(str::to_owned),
        ..Entry::default()
    }
}

#[test]
fn trace_rejects_unknown_keys() {
    let row = "[file.\"27-example.md\"]\nside = \"client\"\n[id.\"EX-001\"]\nfile = \"27-example.md\"\n";
    assert!(parse_trace(row).is_ok());
    assert!(parse_trace(&format!("{row}unit = \"none\"\nreason = \"End to end.\"\n")).is_ok());
    for (text, key) in [
        (format!("{row}tsted = [\"example::acceptance\"]\n"), "tsted"),
        (format!("{row}units = \"none\"\n"), "units"),
        (format!("allow_todos = true\n{row}"), "allow_todos"),
        (row.replace("side = ", "owner = \"client\"\nside = "), "owner"),
    ] {
        let error = parse_trace(&text).err().unwrap_or_default();
        assert!(error.contains(key), "{key}: {error:?}");
    }
}

#[test]
fn unit_mark_needs_a_reason_and_no_unit_test() {
    let unit_test = ["example::tests::unit"];

    assert_eq!(unit_rule(&entry(None, None, None), &[]), (vec![], true));
    assert_eq!(unit_rule(&entry(None, None, None), &unit_test), (vec![], false));
    for status in ["todo", "deferred", "n/a"] {
        assert_eq!(
            unit_rule(&entry(Some(status), None, Some("Later.")), &[]),
            (vec![], false)
        );
    }

    for mark in ["none", "n/a"] {
        assert_eq!(
            unit_rule(&entry(None, Some(mark), Some("End to end.")), &[]),
            (vec![], false)
        );
        for reason in [None, Some(" ")] {
            let (problems, gap) = unit_rule(&entry(None, Some(mark), reason), &[]);
            assert_eq!(problems, [format!("unit = {mark:?} requires a reason")]);
            assert!(!gap);
        }
        let (problems, _) = unit_rule(&entry(None, Some(mark), Some("End to end.")), &unit_test);
        assert_eq!(
            problems,
            [format!(
                "unit = {mark:?}, but example::tests::unit is a TST-007 unit test"
            )]
        );
        let (problems, _) = unit_rule(&entry(Some("todo"), Some(mark), Some("Later.")), &[]);
        assert_eq!(
            problems,
            [format!("unit = {mark:?} applies only to rows without status")]
        );
    }

    let (problems, gap) = unit_rule(&entry(None, Some("e2e"), Some("End to end.")), &[]);
    assert_eq!(problems, ["unknown unit \"e2e\" (expected \"none\" or \"n/a\")"]);
    assert!(!gap);
}

#[test]
fn engine_rows_need_implemented_or_a_status() {
    let tested = |status: Option<&str>| Entry {
        tested: vec!["example::tests::unit".to_owned()],
        ..entry(status, None, Some("Later."))
    };
    let implemented = Entry {
        implemented: vec!["crates/example/src/lib.rs".to_owned()],
        ..entry(None, None, None)
    };
    let needs = Some("an engine row needs implemented or a status (todo, deferred or n/a)");

    for side in ["client", "server"] {
        assert_eq!(evidence_rule(&tested(None), side), needs, "{side}");
        assert_eq!(
            evidence_rule(&entry(None, Some("n/a"), Some("No behaviour.")), side),
            needs
        );
        assert_eq!(evidence_rule(&implemented, side), None);
        for status in ["todo", "deferred", "n/a"] {
            assert_eq!(
                evidence_rule(&tested(Some(status)), side),
                None,
                "{side} {status}"
            );
            assert_eq!(
                evidence_rule(&entry(Some(status), None, Some("Later.")), side),
                None
            );
        }
    }

    // An assets row may give tests alone, but not nothing.
    assert_eq!(evidence_rule(&tested(None), "assets"), None);
    assert_eq!(
        evidence_rule(&entry(None, None, None), "assets"),
        Some("no implemented, tested or status evidence")
    );
}

#[test]
fn unit_gap_baseline_only_shrinks() {
    let gaps = BTreeSet::from(["EX-001", "EX-002"]);
    assert!(ratchet(&gaps, "# header\nEX-001\n\nEX-002  # until the session test\n").is_empty());

    let problems = ratchet(&BTreeSet::from(["EX-001"]), "EX-001\nEX-002\n");
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].starts_with("EX-002: in docs/trace-unit-gaps.txt but not a unit-test gap now"));

    let problems = ratchet(&gaps, "EX-001\n");
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].starts_with("EX-002: states behaviour but lists no TST-007 unit test"));

    let problems = ratchet(&gaps, "EX-001\nEX-002\nEX-001\n");
    assert_eq!(problems, ["EX-001: listed twice in docs/trace-unit-gaps.txt"]);
}

#[test]
#[allow(clippy::unwrap_used)]
fn unit_targets_include_the_files_their_modules_load() {
    let dir = tempfile::tempdir().unwrap();
    let tests = dir.path().join("crates/example/tests");
    fs::create_dir_all(tests.join("unit/deeper")).unwrap();
    fs::create_dir_all(tests.join("shared")).unwrap();
    fs::write(
        tests.join("unit.rs"),
        "#[path = \"unit/inner.rs\"]\nmod inner;\nmod plain;\nmod inline { #[test] fn t() {} }\n",
    )
    .unwrap();
    fs::write(
        tests.join("unit/inner.rs"),
        "#[path = \"../shared/common.rs\"]\nmod common;\nmod deeper;\n",
    )
    .unwrap();
    fs::write(tests.join("unit/deeper/mod.rs"), "").unwrap();
    fs::write(tests.join("plain.rs"), "").unwrap();
    fs::write(tests.join("shared/common.rs"), "").unwrap();
    fs::write(tests.join("other.rs"), "#[path = \"plain.rs\"]\nmod plain;\n").unwrap();

    let list = "# unit targets\nexample/tests/unit.rs\nexample/tests/missing.rs\nexample/src/lib.rs\nexample/tests/unit.rs\n";
    // The real root is reached through `..`, as `CARGO_MANIFEST_DIR/../..`.
    let (files, problems) = unit_target_files(&dir.path().join("crates/example/../.."), list);
    assert_eq!(
        files,
        BTreeSet::from(
            [
                "example/tests/plain.rs",
                "example/tests/shared/common.rs",
                "example/tests/unit.rs",
                "example/tests/unit/deeper/mod.rs",
                "example/tests/unit/inner.rs",
            ]
            .map(str::to_owned)
        )
    );
    assert_eq!(
        problems,
        [
            "docs/trace-unit-targets.txt: example/tests/missing.rs does not exist",
            "docs/trace-unit-targets.txt: example/src/lib.rs is not <crate>/tests/<target>.rs",
            "docs/trace-unit-targets.txt: example/tests/unit.rs is listed twice",
        ]
    );
}
