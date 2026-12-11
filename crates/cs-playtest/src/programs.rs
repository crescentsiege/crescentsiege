//! Where a run takes cs-server, cs-pack, cs-client and cs-launcher from.
//!
//! - **Prebuilt** (a release download): all four programs sit beside this tool's own executable, in a folder
//!   that is not one of Cargo's build-output folders. The run uses them as they are. It builds nothing, runs
//!   neither Cargo nor Git, and never looks at the engine checkout this tool was compiled in.
//! - **Checkout**: otherwise. The run builds the programs with Cargo in the engine checkout, as `cargo run`
//!   does. Cargo's output folders (`target/<profile>/`, with or without a target triple, wherever the target
//!   folder is) hold its lock files (`.cargo-lock`, and in newer layouts `.cargo-artifact-lock` and
//!   `.cargo-build-lock`), in older layouts `deps/` and `.fingerprint/`, and a `<name>.d` dependency file beside
//!   each executable. Any of these marks the folder, so programs left there by earlier builds are never taken
//!   for a release download: a checkout run always builds, and stale programs are never used.

use std::fs;
use std::path::{Path, PathBuf};

use crate::{Error, exe};

/// The programs a run needs, without the executable suffix.
pub const PROGRAMS: [&str; 4] = ["cs-server", "cs-pack", "cs-client", "cs-launcher"];

/// What Cargo keeps in its build-output folders, beside the executables, in current and older layouts.
const CARGO_OUTPUT_MARKERS: [&str; 5] = [
    ".cargo-lock",
    ".cargo-artifact-lock",
    ".cargo-build-lock",
    "deps",
    ".fingerprint",
];

/// A Cargo build in the engine checkout: `cargo build --release <args>` there, returning the folder of the built
/// executables (`build::release`).
pub type Build<'a> = &'a mut dyn FnMut(&Path, &[&str]) -> Result<PathBuf, Error>;

#[derive(Debug, PartialEq, Eq)]
pub enum Programs {
    /// The folder beside this tool, holding all four programs.
    Prebuilt(PathBuf),
    /// Built from this engine checkout.
    Checkout(PathBuf),
}

impl Programs {
    /// The programs for this tool: prebuilt when [`prebuilt_folder`] finds them beside its executable, else built
    /// from the checkout this tool was compiled in.
    pub fn for_this_tool() -> Self {
        match std::env::current_exe() {
            Ok(tool) => {
                // Resolve links on Unix (a `cs-playtest` linked into a folder on the PATH). On Windows the path is
                // already the image's own, and a canonical path there has the `\\?\` prefix, which would show in
                // every printed command.
                let tool = if cfg!(windows) {
                    tool
                } else {
                    tool.canonicalize().unwrap_or(tool)
                };
                Self::for_tool(&tool, crate::engine_root)
            }
            Err(_) => Self::Checkout(crate::engine_root()),
        }
    }

    /// [`Self::for_this_tool`] for a given executable path; `engine` is asked only for a checkout.
    pub fn for_tool(tool: &Path, engine: impl FnOnce() -> PathBuf) -> Self {
        match prebuilt_folder(tool) {
            Some(folder) => Self::Prebuilt(folder),
            None => Self::Checkout(engine()),
        }
    }

    pub fn is_prebuilt(&self) -> bool {
        matches!(self, Self::Prebuilt(_))
    }

    /// The folder holding the programs that `cargo build --release <args>` makes. A checkout builds them with
    /// `build`; prebuilt programs are used as they are, and `build` is not called.
    pub fn bin(&self, args: &[&str], build: Build<'_>) -> Result<PathBuf, Error> {
        match self {
            Self::Prebuilt(folder) => Ok(folder.clone()),
            Self::Checkout(engine) => build(engine, args),
        }
    }

    /// What the pack cache key takes from the engine side.
    pub fn fingerprint_input(&self) -> crate::fingerprint::Engine<'_> {
        match self {
            Self::Prebuilt(folder) => crate::fingerprint::Engine::Programs(folder),
            Self::Checkout(engine) => crate::fingerprint::Engine::Checkout(engine),
        }
    }
}

/// The folder of `tool` when it holds all four programs (`.exe` on Windows) as files and is not a Cargo
/// build-output folder.
pub fn prebuilt_folder(tool: &Path) -> Option<PathBuf> {
    let folder = tool.parent()?;
    let complete = PROGRAMS.iter().all(|name| folder.join(exe(name)).is_file());
    let exists = |path: &Path| fs::symlink_metadata(path).is_ok();
    let cargo_output = CARGO_OUTPUT_MARKERS
        .iter()
        .any(|marker| exists(&folder.join(marker)))
        || exists(&tool.with_extension("d"));
    (complete && !cargo_output).then(|| folder.to_owned())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    /// A folder with `cs-playtest` and the named programs as dummy files.
    fn folder(programs: &[&str]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("CrescentSiege-0.0.0-cs-playtest");
        fs::create_dir(&folder).unwrap();
        let tool = folder.join(exe("cs-playtest"));
        fs::write(&tool, b"tool").unwrap();
        for name in programs {
            fs::write(folder.join(exe(name)), name.as_bytes()).unwrap();
        }
        (dir, tool)
    }

    #[test]
    fn tst_046_prebuilt_mode_needs_all_four_programs_outside_a_cargo_output_folder() {
        let (_dir, tool) = folder(&PROGRAMS);
        let parent = tool.parent().unwrap().to_owned();
        assert_eq!(prebuilt_folder(&tool), Some(parent.clone()));
        let engine_asked = std::cell::Cell::new(false);
        let programs = Programs::for_tool(&tool, || {
            engine_asked.set(true);
            PathBuf::from("engine")
        });
        assert_eq!(programs, Programs::Prebuilt(parent.clone()));
        assert!(programs.is_prebuilt());
        assert!(
            !engine_asked.get(),
            "prebuilt mode must not look at the engine checkout"
        );

        // Any one program missing: a checkout run.
        for missing in PROGRAMS {
            let present: Vec<_> = PROGRAMS.into_iter().filter(|name| *name != missing).collect();
            let (_dir, tool) = folder(&present);
            assert_eq!(prebuilt_folder(&tool), None, "without {missing}");
            assert_eq!(
                Programs::for_tool(&tool, || PathBuf::from("engine")),
                Programs::Checkout(PathBuf::from("engine"))
            );
        }
        // A folder named like a program is not one.
        let (_dir, tool) = folder(&PROGRAMS[..3]);
        fs::create_dir(tool.parent().unwrap().join(exe(PROGRAMS[3]))).unwrap();
        assert_eq!(prebuilt_folder(&tool), None);

        // All four left in a Cargo output folder by earlier builds: still a checkout run, whichever marker shows.
        for marker in CARGO_OUTPUT_MARKERS.into_iter().chain(["cs-playtest.d"]) {
            let (_dir, tool) = folder(&PROGRAMS);
            let path = tool.parent().unwrap().join(marker);
            if marker.starts_with(".cargo") || marker.ends_with(".d") {
                fs::write(&path, b"").unwrap();
            } else {
                fs::create_dir(&path).unwrap();
            }
            assert_eq!(prebuilt_folder(&tool), None, "with {marker}");
            assert!(!Programs::for_tool(&tool, || PathBuf::from("engine")).is_prebuilt());
        }
        assert_eq!(prebuilt_folder(Path::new("")), None);
    }

    #[test]
    fn tst_046_prebuilt_run_asks_neither_cargo_nor_git() {
        let (_dir, tool) = folder(&PROGRAMS);
        let programs = Programs::for_tool(&tool, || unreachable!("the engine checkout"));
        let builds = RefCell::new(Vec::new());
        let mut build = |engine: &Path, args: &[&str]| {
            builds.borrow_mut().push(args.join(" "));
            Ok(engine.join("target/release"))
        };
        let folder = tool.parent().unwrap();
        for args in crate::build_plan(true, true) {
            assert_eq!(programs.bin(args, &mut build).unwrap(), folder);
        }
        assert!(
            builds.borrow().is_empty(),
            "prebuilt programs were built: {builds:?}"
        );

        // The pack cache key reads the programs and runs no Git, in neither checkout.
        let assets = tempfile::tempdir().unwrap();
        fs::create_dir(assets.path().join("package")).unwrap();
        fs::write(
            assets.path().join("package/package.toml"),
            "name = \"demo\"\nversion = \"1.0.0\"\n",
        )
        .unwrap();
        let git_calls = RefCell::new(Vec::new());
        let mut git = |dir: &Path, args: &[&str]| {
            git_calls.borrow_mut().push((dir.to_owned(), args.join(" ")));
            None
        };
        crate::fingerprint::fingerprint_with(assets.path(), &programs.fingerprint_input(), &mut git).unwrap();
        assert!(
            git_calls.borrow().is_empty(),
            "prebuilt mode ran git: {git_calls:?}"
        );

        // A checkout run builds through Cargo and keys the pack by Git.
        let checkout = Programs::Checkout(PathBuf::from("engine"));
        for args in crate::build_plan(true, true) {
            assert_eq!(
                checkout.bin(args, &mut build).unwrap(),
                Path::new("engine/target/release")
            );
        }
        assert_eq!(builds.borrow().len(), crate::build_plan(true, true).len());
        crate::fingerprint::fingerprint_with(assets.path(), &checkout.fingerprint_input(), &mut git).unwrap();
        assert!(
            git_calls
                .borrow()
                .iter()
                .any(|(dir, _)| dir == Path::new("engine")),
            "{git_calls:?}"
        );
    }
}
