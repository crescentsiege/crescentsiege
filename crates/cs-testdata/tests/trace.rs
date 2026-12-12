//! TST-040 requirement trace for the engine's pinned specification (live check and fixture spec).
//! The checker's pure rules have fast unit tests in `trace_rules.rs`.

#[path = "trace/checker.rs"]
mod checker;

use std::fs;
use std::path::{Path, PathBuf};

use checker::{UNIT_GAPS, UNIT_TARGETS, check, git};

fn spec_checkout(root: &Path) -> Option<PathBuf> {
    if let Some(directory) = std::env::var_os("CS_SPEC_DIR") {
        return Some(PathBuf::from(directory));
    }
    [root.join("../spec"), root.join("../../spec")]
        .into_iter()
        .find(|directory| {
            directory.join(".git").exists() && git(directory, &["rev-parse", "--git-dir"]).is_ok()
        })
}

#[test]
#[allow(clippy::unwrap_used)]
fn pinned_requirement_trace() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let Some(spec) = spec_checkout(&root) else {
        println!("SKIPPED: no spec checkout (set CS_SPEC_DIR)");
        return;
    };
    let problems = check(&root, &spec).unwrap();
    assert!(
        problems.is_empty(),
        "requirement trace problems:\n{}",
        problems.join("\n")
    );
}

#[test]
#[allow(clippy::unwrap_used)]
fn trace_rejects_missing_row_implementation_and_test() {
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("spec");
    let engine = dir.path().join("engine");
    fs::create_dir_all(spec.join("specs")).unwrap();
    fs::create_dir_all(engine.join("docs")).unwrap();
    fs::create_dir_all(engine.join("crates/example/src")).unwrap();

    git(&spec, &["init", "--quiet"]).unwrap();
    fs::write(
        spec.join("specs/27-example.md"),
        "- **EX-001A.** Example requirement\n- **T-EX-01** Example test\n",
    )
    .unwrap();
    git(&spec, &["add", "specs"]).unwrap();
    git(
        &spec,
        &[
            "-c",
            "user.name=Trace Fixture",
            "-c",
            "user.email=trace@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "-m",
            "Fixture spec",
        ],
    )
    .unwrap();
    let pin = git(&spec, &["rev-parse", "HEAD"]).unwrap();
    fs::write(engine.join("docs/spec-pin"), &pin).unwrap();
    // The working copy has changed. Both checks must read the pinned tree.
    fs::write(
        spec.join("specs/27-example.md"),
        "- **EX-002.** Unpinned requirement\n",
    )
    .unwrap();
    fs::write(
        engine.join("crates/example/src/lib.rs"),
        "fn implementation() {}\n#[tokio::test]\nasync fn acceptance() {}\nfn helper() {}\n",
    )
    .unwrap();
    fs::create_dir_all(engine.join("crates/example/tests")).unwrap();
    fs::write(
        engine.join("crates/example/tests/end_to_end.rs"),
        "#[test]\nfn end_to_end() {}\n",
    )
    .unwrap();
    let unit_targets = engine.join(UNIT_TARGETS);
    let unit_gaps = engine.join(UNIT_GAPS);
    fs::write(&unit_targets, "").unwrap();
    fs::write(&unit_gaps, "").unwrap();

    let header = "[file.\"27-example.md\"]\nside = \"client\"\n";
    let row = concat!(
        "[id.\"EX-001A\"]\n",
        "file = \"27-example.md\"\n",
        "implemented = [\"crates/example/src/lib.rs::implementation\"]\n",
        "tested = [\"example::acceptance\"]\n",
    );
    let trace = engine.join("docs/trace.toml");
    fs::write(&trace, format!("{header}{row}")).unwrap();
    assert!(check(&engine, &spec).unwrap().is_empty());

    let pending_row = "[id.\"EX-001A\"]\nfile = \"27-example.md\"\nstatus = \"todo\"\n";
    fs::write(&trace, format!("allow_todo = true\n{header}{pending_row}")).unwrap();
    assert!(check(&engine, &spec).unwrap().is_empty());

    for (invalid_row, expected) in [
        (String::new(), "EX-001A: missing trace row"),
        (
            row.replace("lib.rs", "missing.rs"),
            "EX-001A: implemented path does not exist",
        ),
        (
            row.replace("::implementation", "::absent"),
            "EX-001A: implemented symbol",
        ),
        (
            row.replace("::acceptance", "::helper"),
            "EX-001A: tested test does not exist",
        ),
        (
            row.replace("::acceptance", "::absent"),
            "EX-001A: tested test does not exist",
        ),
        (pending_row.to_owned(), "EX-001A: todo requires allow_todo = true"),
        (
            row.replace(
                "implemented = [\"crates/example/src/lib.rs::implementation\"]\n",
                "",
            ),
            "EX-001A: an engine row needs implemented or a status",
        ),
    ] {
        fs::write(&trace, format!("{header}{invalid_row}")).unwrap();
        // A row whose only test is broken also lists no unit test; that follows, so skip it here.
        let problems: Vec<_> = check(&engine, &spec)
            .unwrap()
            .into_iter()
            .filter(|problem| !problem.contains("lists no TST-007 unit test"))
            .collect();
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems.iter().any(|problem| problem.starts_with(expected)),
            "{problems:?}"
        );
    }

    // An integration test counts as a unit test only in a listed unit target.
    let end_to_end_row = row.replace("example::acceptance", "example/tests/end_to_end.rs::end_to_end");
    fs::write(&trace, format!("{header}{end_to_end_row}")).unwrap();
    let problems = check(&engine, &spec).unwrap();
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].starts_with("EX-001A: states behaviour but lists no TST-007 unit test"));

    fs::write(&unit_gaps, "# backlog\nEX-001A\n").unwrap();
    assert!(check(&engine, &spec).unwrap().is_empty());

    fs::write(&unit_targets, "example/tests/end_to_end.rs\n").unwrap();
    let problems = check(&engine, &spec).unwrap();
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].starts_with("EX-001A: in docs/trace-unit-gaps.txt but not a unit-test gap now"));

    fs::write(&unit_gaps, "").unwrap();
    assert!(check(&engine, &spec).unwrap().is_empty());

    // So does a crate-wide name, through the file that defines it.
    let crate_wide_row = row.replace("example::acceptance", "example::end_to_end");
    fs::write(&trace, format!("{header}{crate_wide_row}")).unwrap();
    assert!(check(&engine, &spec).unwrap().is_empty());
    fs::write(&unit_targets, "").unwrap();
    let problems = check(&engine, &spec).unwrap();
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].starts_with("EX-001A: states behaviour but lists no TST-007 unit test"));
    fs::write(&unit_targets, "example/tests/end_to_end.rs\n").unwrap();

    let exempt_row = format!("{end_to_end_row}unit = \"none\"\nreason = \"Needs the render passes.\"\n");
    fs::write(&trace, format!("{header}{exempt_row}")).unwrap();
    let problems = check(&engine, &spec).unwrap();
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("is a TST-007 unit test"), "{problems:?}");

    fs::write(&trace, format!("{header}{row}tsted = []\n")).unwrap();
    let error = check(&engine, &spec).err().unwrap();
    assert!(error.contains("tsted"), "{error}");
}
