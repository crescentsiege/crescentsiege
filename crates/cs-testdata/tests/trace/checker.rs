//! The TST-040 requirement trace check and its TST-007 unit-test rule (Q-1545), shared by the
//! `trace` target (the live check against the spec checkout) and the `trace_rules` unit target.
//! docs/testing.md, section 6, describes the rule and its baseline.

// Each target that includes this module uses a different part of it.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

/// The headless, in-process integration test targets whose tests count as TST-007 unit tests.
pub(crate) const UNIT_TARGETS: &str = "docs/trace-unit-targets.txt";
/// The behaviour rows that listed no TST-007 unit test when the rule arrived. It only shrinks.
pub(crate) const UNIT_GAPS: &str = "docs/trace-unit-gaps.txt";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Trace {
    #[serde(default)]
    pub(crate) allow_todo: bool,
    #[serde(default)]
    pub(crate) file: BTreeMap<String, SpecFile>,
    #[serde(default)]
    pub(crate) id: BTreeMap<String, Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SpecFile {
    /// `"client"`, `"server"` or `"assets"`: the side of the engine a spec file's rows mostly concern.
    pub(crate) side: String,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    pub(crate) file: String,
    #[serde(default)]
    pub(crate) implemented: Vec<String>,
    #[serde(default)]
    pub(crate) tested: Vec<String>,
    pub(crate) status: Option<String>,
    pub(crate) reason: Option<String>,
    pub(crate) source: Option<String>,
    /// `"none"`: the behaviour can only be tested end to end; `"n/a"`: the row states no
    /// behaviour (a definition, a document or a process rule). Both need a `reason`.
    pub(crate) unit: Option<String>,
}

pub(crate) fn parse_trace(text: &str) -> Result<Trace, String> {
    toml::from_str(text).map_err(|error| error.to_string())
}

/// Lines of a list file without blank lines and `#` comments.
pub(crate) fn list_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .map(|line| line.split_once('#').map_or(line, |(kept, _)| kept).trim())
        .filter(|line| !line.is_empty())
}

/// TST-040's unit-test rule for one row (Q-1545). `unit_tests` are the row's `tested` names that
/// are TST-007 unit tests. Returns the row's problems and whether it is a gap: a behaviour row
/// (no `status`, no `unit` mark) that names no unit test.
pub(crate) fn unit_rule(entry: &Entry, unit_tests: &[&str]) -> (Vec<String>, bool) {
    let mut problems = Vec::new();
    match entry.unit.as_deref() {
        None => {}
        Some(mark @ ("none" | "n/a")) => {
            if entry.status.is_some() {
                problems.push(format!("unit = {mark:?} applies only to rows without status"));
            }
            if entry
                .reason
                .as_deref()
                .is_none_or(|reason| reason.trim().is_empty())
            {
                problems.push(format!("unit = {mark:?} requires a reason"));
            }
            if let Some(test) = unit_tests.first() {
                problems.push(format!("unit = {mark:?}, but {test} is a TST-007 unit test"));
            }
        }
        Some(other) => problems.push(format!("unknown unit {other:?} (expected \"none\" or \"n/a\")")),
    }
    let gap = entry.status.is_none() && entry.unit.is_none() && unit_tests.is_empty();
    (problems, gap)
}

/// The evidence a row without a `status` must give. An engine row (a `client` or `server` file)
/// names its implementation, so a row with only `tested` cannot hide missing code; an `assets` row
/// may give tests alone.
pub(crate) fn evidence_rule(entry: &Entry, side: &str) -> Option<&'static str> {
    if entry.status.is_some() || !entry.implemented.is_empty() {
        None
    } else if side == "assets" {
        entry
            .tested
            .is_empty()
            .then_some("no implemented, tested or status evidence")
    } else {
        Some("an engine row needs implemented or a status (todo, deferred or n/a)")
    }
}

/// The ratchet on the unit-test rule: a gap must be in the baseline, and a baseline row must still
/// be a gap, so the baseline only shrinks.
pub(crate) fn ratchet(gaps: &BTreeSet<&str>, baseline: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let mut listed = BTreeSet::new();
    for id in list_lines(baseline) {
        if !listed.insert(id) {
            problems.push(format!("{id}: listed twice in {UNIT_GAPS}"));
        } else if !gaps.contains(id) {
            problems.push(format!(
                "{id}: in {UNIT_GAPS} but not a unit-test gap now; remove it from the baseline"
            ));
        }
    }
    for id in gaps.difference(&listed) {
        problems.push(format!(
            "{id}: states behaviour but lists no TST-007 unit test; add one to tested, or \
             unit = \"none\" (end to end only) or \"n/a\" (no behaviour) with a reason"
        ));
    }
    problems
}

pub(crate) fn git(directory: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(args)
        .output()
        .map_err(|error| format!("running git in {}: {error}", directory.display()))?;
    if !output.status.success() {
        return Err(format!(
            "git {} in {}: {}",
            args.join(" "),
            directory.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    String::from_utf8(output.stdout).map_err(|error| format!("git {}: {error}", args.join(" ")))
}

pub(crate) fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

pub(crate) fn requirement_id(line: &str) -> Option<&str> {
    let (id, _) = line.strip_prefix("- **")?.split_once(".**")?;
    let (prefix, number) = id.split_once('-')?;
    if !(2..=5).contains(&prefix.len()) || !prefix.bytes().all(|byte| byte.is_ascii_uppercase()) {
        return None;
    }
    let mut digits = number.bytes();
    for _ in 0..3 {
        if !digits.next()?.is_ascii_digit() {
            return None;
        }
    }
    match (digits.next(), digits.next()) {
        (None, None) => Some(id),
        (Some(suffix), None) if suffix.is_ascii_uppercase() => Some(id),
        _ => None,
    }
}

pub(crate) fn spec_ids(
    spec: &Path,
    pin: &str,
    problems: &mut Vec<String>,
) -> Result<BTreeMap<String, String>, String> {
    let files = git(spec, &["ls-tree", "--name-only", &format!("{pin}:specs")])?;
    let mut ids = BTreeMap::new();
    for file in files
        .lines()
        .filter(|file| file.ends_with(".md") && !file.starts_with('5'))
    {
        let contents = git(spec, &["show", &format!("{pin}:specs/{file}")])?;
        for id in contents.lines().filter_map(requirement_id) {
            if let Some(previous) = ids.insert(id.to_owned(), file.to_owned())
                && previous != file
            {
                problems.push(format!(
                    "{id}: duplicate spec definition in {previous} and {file}"
                ));
            }
        }
    }
    Ok(ids)
}

pub(crate) fn relative_path(path: &str) -> bool {
    !path.is_empty()
        && Path::new(path)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

pub(crate) fn check_implementation(root: &Path, reference: &str) -> Result<(), String> {
    let (path, symbol) = reference
        .split_once("::")
        .map_or((reference, None), |(path, symbol)| {
            (path, symbol.rsplit("::").next())
        });
    if !relative_path(path) || !root.join(path).exists() {
        return Err(format!("implemented path does not exist: {path}"));
    }
    if let Some(symbol) = symbol {
        let contents = read(&root.join(path))?;
        if symbol.is_empty()
            || !contents
                .split(|ch: char| !ch.is_alphanumeric() && ch != '_')
                .any(|word| word == symbol)
        {
            return Err(format!("implemented symbol {symbol:?} does not occur in {path}"));
        }
    }
    Ok(())
}

pub(crate) fn collect_tests(items: &[syn::Item], tests: &mut BTreeSet<String>) {
    for item in items {
        match item {
            syn::Item::Fn(function)
                if function.attrs.iter().any(|attribute| {
                    let path = attribute.path();
                    path.is_ident("test")
                        || (path.segments.len() == 2
                            && path.segments.first().is_some_and(|part| part.ident == "tokio")
                            && path.segments.last().is_some_and(|part| part.ident == "test"))
                }) =>
            {
                tests.insert(function.sig.ident.to_string());
            }
            syn::Item::Mod(module) => {
                if let Some((_, items)) = &module.content {
                    collect_tests(items, tests);
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn tests_in(path: &Path) -> Result<BTreeSet<String>, String> {
    let contents = read(path)?;
    let mut tests = BTreeSet::new();
    if contents.contains("test") {
        let syntax = syn::parse_file(&contents).map_err(|error| format!("{}: {error}", path.display()))?;
        collect_tests(&syntax.items, &mut tests);
    }
    Ok(tests)
}

pub(crate) fn path_attribute(attributes: &[syn::Attribute]) -> Option<String> {
    attributes.iter().find_map(|attribute| match &attribute.meta {
        syn::Meta::NameValue(pair) if pair.path.is_ident("path") => match &pair.value {
            syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(path),
                ..
            }) => Some(path.value()),
            _ => None,
        },
        _ => None,
    })
}

/// `path` with `.` and `..` resolved without touching the file system.
pub(crate) fn lexical(path: &Path) -> PathBuf {
    let mut resolved = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if resolved.file_name().is_some() => {
                resolved.pop();
            }
            part => resolved.push(part),
        }
    }
    resolved
}

/// Adds `path` and every module file it declares, as rustc resolves them: a `#[path]` is relative
/// to the declaring file's directory, and a crate root, a `mod.rs` or a `#[path]` file owns its
/// directory while any other file owns the directory named after it.
pub(crate) fn module_files(
    path: &Path,
    owns_directory: bool,
    files: &mut BTreeSet<PathBuf>,
) -> Result<(), String> {
    if !files.insert(path.to_path_buf()) {
        return Ok(());
    }
    let syntax = syn::parse_file(&read(path)?).map_err(|error| format!("{}: {error}", path.display()))?;
    let directory = path.parent().unwrap_or(Path::new(""));
    let owned = if owns_directory || path.file_name().is_some_and(|name| name == "mod.rs") {
        directory.to_path_buf()
    } else {
        directory.join(path.file_stem().unwrap_or_default())
    };
    declared_modules(&syntax.items, directory, &owned, files)
}

pub(crate) fn declared_modules(
    items: &[syn::Item],
    directory: &Path,
    owned: &Path,
    files: &mut BTreeSet<PathBuf>,
) -> Result<(), String> {
    for item in items {
        let syn::Item::Mod(module) = item else {
            continue;
        };
        let name = module.ident.to_string();
        let explicit = path_attribute(&module.attrs);
        match &module.content {
            Some((_, items)) => {
                let inner = owned.join(explicit.as_deref().unwrap_or(&name));
                declared_modules(items, &inner, &inner, files)?;
            }
            None => {
                if let Some(explicit) = explicit {
                    module_files(&lexical(&directory.join(explicit)), true, files)?;
                } else if owned.join(format!("{name}.rs")).is_file() {
                    module_files(&owned.join(format!("{name}.rs")), false, files)?;
                } else if owned.join(&name).join("mod.rs").is_file() {
                    module_files(&owned.join(&name).join("mod.rs"), true, files)?;
                }
            }
        }
    }
    Ok(())
}

/// Reads the unit-target list: each line names a test target `<crate>/tests/<target>.rs`. Returns
/// every file those targets compile, relative to `crates/`, and the list's problems.
pub(crate) fn unit_target_files(root: &Path, list: &str) -> (BTreeSet<String>, Vec<String>) {
    // Lexical, so that the files `#[path] = "../…"` reaches still start with this prefix.
    let crates = lexical(&root.join("crates"));
    let mut files = BTreeSet::new();
    let mut problems = Vec::new();
    let mut seen = BTreeSet::new();
    for target in list_lines(list) {
        let parts: Vec<_> = target.split('/').collect();
        let shape = matches!(parts.as_slice(), [_, "tests", file] if file.ends_with(".rs"));
        if !seen.insert(target) {
            problems.push(format!("{UNIT_TARGETS}: {target} is listed twice"));
        } else if !relative_path(target) || !shape {
            problems.push(format!(
                "{UNIT_TARGETS}: {target} is not <crate>/tests/<target>.rs"
            ));
        } else if !crates.join(target).is_file() {
            problems.push(format!("{UNIT_TARGETS}: {target} does not exist"));
        } else {
            let mut target_files = BTreeSet::new();
            match module_files(&crates.join(target), true, &mut target_files) {
                Ok(()) => files.extend(target_files.iter().filter_map(|path| {
                    let relative = path.strip_prefix(&crates).ok()?;
                    let components: Option<Vec<_>> = relative
                        .components()
                        .map(|part| match part {
                            Component::Normal(part) => part.to_str(),
                            _ => None,
                        })
                        .collect();
                    Some(components?.join("/"))
                })),
                Err(problem) => problems.push(format!("{UNIT_TARGETS}: {problem}")),
            }
        }
    }
    (files, problems)
}

pub(crate) fn rust_files(directory: &Path, files: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in fs::read_dir(directory).map_err(|error| format!("{}: {error}", directory.display()))? {
        let entry = entry.map_err(|error| format!("{}: {error}", directory.display()))?;
        let kind = entry
            .file_type()
            .map_err(|error| format!("{}: {error}", entry.path().display()))?;
        let path = entry.path();
        if kind.is_dir() {
            rust_files(&path, files)?;
        } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "rs") {
            files.push(path);
        }
    }
    Ok(())
}

#[derive(Default)]
pub(crate) struct TestIndex {
    /// Tests of a crate by (crate, library sources only).
    crates: BTreeMap<(String, bool), Result<BTreeSet<String>, String>>,
    files: BTreeMap<PathBuf, Result<BTreeSet<String>, String>>,
}

impl TestIndex {
    fn crate_tests(
        &mut self,
        root: &Path,
        crate_name: &str,
        library: bool,
    ) -> Result<&BTreeSet<String>, String> {
        let files = &mut self.files;
        self.crates
            .entry((crate_name.to_owned(), library))
            .or_insert_with(|| {
                let crate_dir = root.join("crates").join(crate_name);
                let mut paths = Vec::new();
                let directories = if library {
                    &["src"][..]
                } else {
                    &["src", "tests"][..]
                };
                for directory in directories.iter().map(|directory| crate_dir.join(directory)) {
                    if directory.is_dir() {
                        rust_files(&directory, &mut paths)?;
                    }
                }
                let mut tests = BTreeSet::new();
                for path in paths {
                    let result = files.entry(path.clone()).or_insert_with(|| tests_in(&path));
                    tests.extend(result.as_ref().map_err(Clone::clone)?.iter().cloned());
                }
                Ok(tests)
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Checks that a `tested` name exists, and says whether it is a TST-007 unit test: a test in
    /// the crate's library sources (`<crate>::<path>::<test>`), or a test in a file that a listed
    /// unit target compiles (`<crate>/tests/<file>.rs::<test>`, or a crate-wide name found there).
    fn check(&mut self, root: &Path, reference: &str, unit_files: &BTreeSet<String>) -> Result<bool, String> {
        let (location, name) = reference
            .rsplit_once("::")
            .ok_or_else(|| format!("invalid test reference: {reference}"))?;
        let missing = || format!("tested test does not exist: {reference}");
        if let Some((crate_name, file)) = location.split_once('/') {
            if !relative_path(location) || !file.starts_with("tests/") || !file.ends_with(".rs") {
                return Err(format!("invalid test file reference: {reference}"));
            }
            let path = root.join("crates").join(crate_name).join(file);
            let tests = self.files.entry(path.clone()).or_insert_with(|| tests_in(&path));
            if !tests.as_ref().map_err(Clone::clone)?.contains(name) {
                return Err(missing());
            }
            Ok(unit_files.contains(location))
        } else {
            let crate_name = location.split("::").next().unwrap_or_default();
            if !relative_path(crate_name) {
                return Err(format!("invalid test crate reference: {reference}"));
            }
            if self.crate_tests(root, crate_name, true)?.contains(name) {
                Ok(true)
            } else if self.crate_tests(root, crate_name, false)?.contains(name) {
                // A crate-wide name for an integration test: a unit test if a unit target compiles
                // a file that defines it.
                let crates = root.join("crates");
                Ok(self.files.iter().any(|(path, tests)| {
                    tests.as_ref().is_ok_and(|tests| tests.contains(name))
                        && path.strip_prefix(&crates).is_ok_and(|relative| {
                            relative.starts_with(crate_name)
                                && relative
                                    .to_str()
                                    .is_some_and(|relative| unit_files.contains(&relative.replace('\\', "/")))
                        })
                }))
            } else {
                Err(missing())
            }
        }
    }
}

pub(crate) fn check(root: &Path, spec: &Path) -> Result<Vec<String>, String> {
    let pin = read(&root.join("docs/spec-pin"))?;
    let trace_path = root.join("docs/trace.toml");
    let trace =
        parse_trace(&read(&trace_path)?).map_err(|error| format!("{}: {error}", trace_path.display()))?;
    let mut counts: BTreeMap<&str, (usize, usize)> = trace
        .file
        .values()
        .map(|file| (file.side.as_str(), (0, 0)))
        .collect();
    let mut problems = Vec::new();
    let ids = spec_ids(spec, pin.trim(), &mut problems)?;
    for (id, file) in &ids {
        if !trace.id.contains_key(id) {
            problems.push(format!("{id}: missing trace row ({file})"));
        }
    }

    let (unit_files, unit_problems) = unit_target_files(root, &read(&root.join(UNIT_TARGETS))?);
    problems.extend(unit_problems);
    let mut gaps = BTreeSet::new();
    let mut gap_counts: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    let mut tests = TestIndex::default();
    for (id, entry) in &trace.id {
        match ids.get(id) {
            None => problems.push(format!("{id}: absent from the pinned spec")),
            Some(file) if *file != entry.file => {
                problems.push(format!("{id}: trace file is {}, expected {file}", entry.file));
            }
            Some(_) => {}
        }

        let todo = entry.status.as_deref() == Some("todo");
        let automatic = entry.source.as_deref() == Some("auto");
        let side = match trace.file.get(&entry.file) {
            Some(file) => file.side.as_str(),
            None => {
                problems.push(format!("{id}: no file table for {}", entry.file));
                "(unknown)"
            }
        };
        let count = counts.entry(side).or_default();
        count.0 += usize::from(todo);
        count.1 += usize::from(automatic);

        match entry.status.as_deref() {
            Some("todo") if !trace.allow_todo => {
                problems.push(format!("{id}: todo requires allow_todo = true"));
            }
            Some("deferred" | "n/a")
                if entry
                    .reason
                    .as_deref()
                    .is_none_or(|reason| reason.trim().is_empty()) =>
            {
                problems.push(format!(
                    "{id}: {} requires a reason",
                    entry.status.as_deref().unwrap_or_default()
                ));
            }
            Some("todo" | "deferred" | "n/a") => {}
            Some(status) => problems.push(format!("{id}: unknown status {status:?}")),
            None => {}
        }
        if let Some(problem) = evidence_rule(entry, side) {
            problems.push(format!("{id}: {problem}"));
        }

        for reference in &entry.implemented {
            if let Err(problem) = check_implementation(root, reference) {
                problems.push(format!("{id}: {problem}"));
            }
        }
        let mut unit_tests = Vec::new();
        for reference in &entry.tested {
            match tests.check(root, reference, &unit_files) {
                Ok(true) => unit_tests.push(reference.as_str()),
                Ok(false) => {}
                Err(problem) => problems.push(format!("{id}: {problem}")),
            }
        }
        let (unit_problems, gap) = unit_rule(entry, &unit_tests);
        problems.extend(
            unit_problems
                .into_iter()
                .map(|problem| format!("{id}: {problem}")),
        );
        if gap {
            gaps.insert(id.as_str());
            *gap_counts.entry((side, entry.file.as_str())).or_default() += 1;
        }
    }
    problems.extend(ratchet(&gaps, &read(&root.join(UNIT_GAPS))?));
    for (side, (todo, automatic)) in counts {
        let side_gaps: usize = gap_counts
            .iter()
            .filter(|((gap_side, _), _)| *gap_side == side)
            .map(|(_, count)| count)
            .sum();
        println!("{side}: {todo} todo, {automatic} source = \"auto\", {side_gaps} unit-test gaps");
    }
    for ((side, file), count) in gap_counts {
        println!("unit-test gaps: {file} ({side}): {count}");
    }
    Ok(problems)
}
