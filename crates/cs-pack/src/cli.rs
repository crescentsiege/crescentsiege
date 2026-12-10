//! Builds, signs, verifies and inspects content packages and release manifests.

use std::{
    ffi::{OsStr, OsString},
    io::{self, Write},
    num::NonZeroU64,
    path::PathBuf,
    process::ExitCode,
};

use clap::{Parser, Subcommand};
use cs_pack_core::{AssetId, Channel, ClientVersions, RealmId, ReleaseIdentity, Role};
use cs_platform::config::LoadOptions;
use semver::Version;

use crate::{
    build,
    config::{self, Settings},
    files::Result,
    layout::PackageSpec,
    progress::Progress,
    releases,
};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Load configuration from this TOML file.
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// Override a configuration key (repeatable).
    #[arg(long = "set", global = true, value_name = "SECTION.KEY=VALUE")]
    overrides: Vec<OsString>,
    /// Suppress progress output from build and release.
    #[arg(long, global = true)]
    quiet: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Validate and package a development folder.
    Build {
        folder: PathBuf,
        #[arg(long)]
        out: PathBuf,
        /// Development folder of the dependency that carries the profile.
        #[arg(long)]
        profile: Option<PathBuf>,
    },
    /// Generate a secret signing key and print its public realm-file entry.
    Keygen {
        #[arg(long)]
        out: PathBuf,
    },
    /// Compose an unsigned release, from bottom to top of the package stack.
    Release {
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        realm: RealmId,
        #[arg(long)]
        channel: Channel,
        #[arg(long)]
        number: NonZeroU64,
        /// Release time in RFC 3339. Defaults to SOURCE_DATE_EPOCH (Unix seconds).
        #[arg(long)]
        created: Option<String>,
        #[arg(long = "package", value_name = "NAME@VERSION", required = true)]
        packages: Vec<PackageSpec>,
        #[arg(long, default_value = "0.0.0")]
        client_minimum: Version,
        #[arg(long, default_value = "0.0.0")]
        client_recommended: Version,
    },
    /// Sign a release or add signatures to its existing signature file.
    Sign {
        release_file: PathBuf,
        #[arg(long = "key", required = true)]
        keys: Vec<PathBuf>,
    },
    /// Authenticate a release and read every resolved asset with hash verification.
    Verify {
        dir: PathBuf,
        #[arg(long)]
        realm_file: PathBuf,
        #[arg(long)]
        channel: Option<Channel>,
        /// Keep rollback history in this directory across invocations.
        #[arg(long = "history-dir", visible_alias = "history")]
        history: Option<PathBuf>,
    },
    /// List assets from a local package or resolved release.
    Inspect {
        dir: PathBuf,
        #[arg(long, required_unless_present = "release", conflicts_with = "release")]
        package: Option<PackageSpec>,
        #[arg(long, required_unless_present = "package")]
        release: Option<Channel>,
        #[arg(long)]
        json: bool,
    },
    /// Authenticate a release and extract one verified asset.
    Extract {
        dir: PathBuf,
        #[arg(long)]
        channel: Channel,
        #[arg(long)]
        realm_file: PathBuf,
        #[arg(long)]
        asset: AssetId,
        #[arg(long)]
        out: PathBuf,
    },
    /// Compare releases and list the objects needed for an update.
    Diff {
        dir_old: PathBuf,
        dir_new: PathBuf,
        #[arg(long)]
        channel: Channel,
    },
    /// Show the configuration schema or effective values.
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
}

#[derive(Subcommand)]
enum ConfigCommand {
    /// Print the effective configuration and which layer supplied each value.
    Dump,
    /// Print the configuration keys, types, defaults and ranges.
    Schema,
}

/// Run the `cs-pack` command-line tool with the process arguments.
pub fn run_cli() -> ExitCode {
    let cli = Cli::parse();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    match run(cli, &mut out).and_then(|()| Ok(out.flush()?)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(io::stderr().lock(), "cs-pack: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli, out: &mut impl Write) -> Result<()> {
    let registry = config::registry()?;
    if matches!(
        cli.command,
        Command::Config {
            command: ConfigCommand::Schema
        }
    ) {
        return Ok(registry.write_schema(out)?);
    }
    let overrides: Vec<&OsStr> = cli.overrides.iter().map(OsString::as_os_str).collect();
    let config = registry.load(
        LoadOptions {
            file: cli.config.as_deref(),
            ..LoadOptions::default()
        },
        &overrides,
    )?;
    let settings = Settings::load(&config)?;
    match cli.command {
        Command::Build {
            folder,
            out: root,
            profile,
        } => {
            let store = settings.store(&root)?;
            let hash = Progress::run(cli.quiet, |progress| {
                build::package(&folder, &root, profile.as_deref(), &store, progress)
            })?;
            writeln!(out, "{hash}")?;
        }
        Command::Keygen { out: path } => releases::keygen(&path, out)?,
        Command::Release {
            out,
            realm,
            channel,
            number,
            created,
            packages,
            client_minimum,
            client_recommended,
        } => {
            let store = settings.store(&out)?;
            Progress::run(cli.quiet, |progress| {
                releases::compose(
                    &store,
                    &out,
                    ReleaseIdentity {
                        realm,
                        channel,
                        release: number,
                    },
                    created.as_deref(),
                    &packages,
                    ClientVersions {
                        minimum: client_minimum,
                        recommended: client_recommended,
                    },
                    progress,
                )
            })?;
        }
        Command::Sign { release_file, keys } => releases::sign(&release_file, &keys, &settings.limits)?,
        Command::Verify {
            dir,
            realm_file,
            channel,
            history,
        } => {
            let count = releases::verify(
                &dir,
                &settings.store(&dir)?,
                &realm_file,
                channel,
                history.as_deref(),
            )?;
            writeln!(out, "verified {count} assets")?;
        }
        Command::Inspect {
            dir,
            package,
            release,
            json,
        } => {
            let store = settings.store(&dir)?;
            if let Some(package) = package {
                let manifest = package.load(&dir, &store)?;
                releases::inspect(manifest.assets(), json, out)?;
            } else if let Some(channel) = release {
                let resolver = releases::local_resolver(&dir, &store, &channel)?;
                releases::inspect(
                    resolver.assets_for(Role::Both).map(|asset| asset.entry()),
                    json,
                    out,
                )?;
            }
        }
        Command::Extract {
            dir,
            channel,
            realm_file,
            asset,
            out,
        } => {
            releases::extract(&dir, &settings.store(&dir)?, &realm_file, channel, &asset, &out)?;
        }
        Command::Diff {
            dir_old,
            dir_new,
            channel,
        } => releases::diff(
            &dir_old,
            &settings.store(&dir_old)?,
            &dir_new,
            &settings.store(&dir_new)?,
            &channel,
            out,
        )?,
        Command::Config {
            command: ConfigCommand::Dump,
        } => config.write_dump(out)?,
        Command::Config {
            command: ConfigCommand::Schema,
        } => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    //! The CLI commands in process, without the cs-pack binary (`tests/cli.rs` runs them through the binary).

    use std::{fs, path::Path};

    use cs_pack_core::{AssetEntry, BlobHash, BlobStore};

    use super::*;

    const RULES: &str =
        "[kinds]\nraw = [\"**\"]\n[roles]\nserver = [\"private/**\"]\nclient = [\"client/**\"]\n";

    fn cs_pack(args: &[&OsStr]) -> Result<String> {
        let cli = Cli::try_parse_from([OsStr::new("cs-pack")].iter().chain(args))?;
        let mut out = Vec::new();
        run(cli, &mut out)?;
        Ok(String::from_utf8(out)?)
    }

    fn args<'a>(words: &'a [&'a str]) -> Vec<&'a OsStr> {
        words.iter().map(OsStr::new).collect()
    }

    fn with_paths<'a>(words: &'a [&'a str], paths: &'a [&'a Path]) -> Vec<&'a OsStr> {
        let mut all = args(words);
        all.extend(paths.iter().map(|path| path.as_os_str()));
        all
    }

    fn put(root: &Path, id: &str, bytes: impl AsRef<[u8]>) {
        let file = root.join(id);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, bytes).unwrap();
    }

    fn folder(root: &Path, files: &[(&str, &str)]) {
        put(
            root,
            "package.toml",
            format!("name = \"base\"\nversion = \"1.0.0\"\n{RULES}"),
        );
        for (id, text) in files {
            put(root, id, text);
        }
    }

    fn release(store: &Path, number: &str) -> Result<String> {
        cs_pack(&with_paths(
            &[
                "release",
                "--quiet",
                "--realm",
                "test-realm",
                "--channel",
                "live",
                "--number",
                number,
                "--created",
                "2026-01-01T05:00:00+05:00",
                "--package",
                "base@1.0.0",
                "--out",
            ],
            &[store],
        ))
    }

    fn realm_file(path: &Path, entry: &str) {
        fs::write(
            path,
            format!(
                "id = \"test-realm\"\nname = \"Synthetic test\"\ncontent_url = \"https://content.example.test\"\n\
                 build_url = \"https://build.example.test\"\ncontent_keys = [{entry}]\nbuild_keys = []\n\
                 channel = \"beta\"\n[login]\nhost = \"login.example.test\"\nport = 1234\n"
            ),
        )
        .unwrap();
    }

    // T-ARCH-06: the schema lists every key; a dump names the layer of each value; the loaded limits
    // apply to the command that follows.
    #[test]
    fn t_arch_06_config_layers_reach_the_command_in_process() {
        let dir = tempfile::tempdir().unwrap();
        let schema = cs_pack(&args(&["config", "schema"])).unwrap();
        for key in [
            "compression_level",
            "max_asset_size",
            "max_manifest_size",
            "max_assets_per_package",
            "max_packages_per_release",
        ] {
            assert!(schema.contains(&format!("pack.{key} (integer)")), "{schema}");
        }
        let file = dir.path().join("pack.toml");
        fs::write(&file, "[pack]\nmax_manifest_size = 4096\n").unwrap();
        let dump = cs_pack(&with_paths(
            &["config", "dump", "--set", "pack.compression_level=7", "--config"],
            &[&file],
        ))
        .unwrap();
        assert!(dump.contains("pack.compression_level = 7 [flag --set]"), "{dump}");
        assert!(dump.contains("pack.max_manifest_size = 4096 [file"), "{dump}");

        let input = dir.path().join("input");
        let store = dir.path().join("store");
        folder(&input, &[("first.bin", "one"), ("second.bin", "two")]);
        let error = cs_pack(&with_paths(
            &[
                "build",
                "--quiet",
                "--set",
                "pack.max_assets_per_package=1",
                "--out",
            ],
            &[&store, &input],
        ))
        .unwrap_err()
        .to_string();
        assert!(error.contains("assets per package"), "{error}");
        let hash = cs_pack(&with_paths(&["build", "--quiet", "--out"], &[&store, &input])).unwrap();
        assert_eq!(
            fs::read_to_string(store.join("packages/base/1.0.0.manifest")).unwrap(),
            hash
        );
        let error = cs_pack(&with_paths(
            &[
                "release",
                "--set",
                "pack.max_packages_per_release=1",
                "--realm",
                "test-realm",
                "--channel",
                "live",
                "--number",
                "1",
                "--created",
                "2026-01-01T00:00:00Z",
                "--package",
                "base@1.0.0",
                "--package",
                "other@1.0.0",
                "--out",
            ],
            &[&store],
        ))
        .unwrap_err()
        .to_string();
        assert!(error.contains("packages per release"), "{error}");
        assert!(!store.join("channels/live.release").exists());
    }

    // PKG-090 and PKG-042 in process: keygen, release, sign, verify with rollback history, inspect, extract and diff.
    #[test]
    fn pkg_090_commands_round_trip_a_release_in_process() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("input");
        let store = dir.path().join("store");
        let next = dir.path().join("next");
        folder(
            &input,
            &[
                ("kept.bin", "kept"),
                ("client/changed.bin", "old client"),
                ("private/removed.bin", "old secret"),
            ],
        );
        cs_pack(&with_paths(&["build", "--quiet", "--out"], &[&store, &input])).unwrap();
        release(&store, "1").unwrap();

        let key = dir.path().join("content.pem");
        let printed = cs_pack(&with_paths(&["keygen", "--out"], &[&key])).unwrap();
        let mut lines = printed.lines();
        let id = lines.next().unwrap();
        let entry = lines.next().unwrap();
        assert_eq!(lines.next(), None);
        assert_eq!(id.len(), 16);
        assert!(
            entry.starts_with(&format!("{{ id = \"{id}\", key = \"")),
            "{entry}"
        );
        // A second keygen refuses to replace the key.
        assert!(cs_pack(&with_paths(&["keygen", "--out"], &[&key])).is_err());
        let realm = dir.path().join("test.csrealm");
        realm_file(&realm, entry);

        let release_file = store.join("channels/live.release");
        let signature = store.join("channels/live.release.sig");
        // The same key named twice signs once, and signing again replaces its own entry.
        cs_pack(&with_paths(&["sign", "--key"], &[&key, &release_file])).unwrap();
        let signed = fs::read(&signature).unwrap();
        fs::remove_file(&signature).unwrap();
        cs_pack(&with_paths(
            &["sign", "--key"],
            &[&key, Path::new("--key"), &key, &release_file],
        ))
        .unwrap();
        assert_eq!(fs::read(&signature).unwrap(), signed);
        cs_pack(&with_paths(&["sign", "--key"], &[&key, &release_file])).unwrap();
        assert_eq!(fs::read(&signature).unwrap(), signed);

        // The realm's default channel is beta, which has no release here.
        assert!(cs_pack(&with_paths(&["verify", "--realm-file"], &[&realm, &store])).is_err());
        let history = dir.path().join("history");
        let verify = |root: &Path| {
            cs_pack(&with_paths(
                &["verify", "--channel", "live", "--history-dir"],
                &[&history, Path::new("--realm-file"), &realm, root],
            ))
        };
        assert_eq!(verify(&store).unwrap(), "verified 3 assets\n");
        assert!(history.join("history.json").is_file());

        let package = cs_pack(&with_paths(&["inspect", "--package", "base@1.0.0"], &[&store])).unwrap();
        let mut rows = package.lines();
        assert_eq!(
            rows.next(),
            Some("id\tkind\tformat\trole\tsize\tstored_size\thash")
        );
        let rows: Vec<Vec<&str>> = rows.map(|row| row.split('\t').collect()).collect();
        assert_eq!(
            rows.iter()
                .map(|row| [row[0], row[1], row[3], row[4]])
                .collect::<Vec<_>>(),
            [
                ["client/changed.bin", "raw", "client", "10"],
                ["kept.bin", "raw", "both", "4"],
                ["private/removed.bin", "raw", "server", "10"],
            ]
        );
        assert_eq!(rows[1][6], BlobHash::digest(b"kept").to_string());
        let json = cs_pack(&with_paths(
            &["inspect", "--json", "--release", "live"],
            &[&store],
        ))
        .unwrap();
        let assets: Vec<AssetEntry> = serde_json::from_str(&json).unwrap();
        assert_eq!(assets.len(), 3);
        // A package whose index names another package's manifest is refused.
        fs::create_dir_all(store.join("packages/copy")).unwrap();
        fs::copy(
            store.join("packages/base/1.0.0.manifest"),
            store.join("packages/copy/1.0.0.manifest"),
        )
        .unwrap();
        let error = cs_pack(&with_paths(&["inspect", "--package", "copy@1.0.0"], &[&store]))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("declares base@1.0.0, expected copy@1.0.0"),
            "{error}"
        );

        let extracted = dir.path().join("extracted.bin");
        cs_pack(&with_paths(
            &[
                "extract",
                "--channel",
                "live",
                "--asset",
                "private/removed.bin",
                "--realm-file",
            ],
            &[&realm, Path::new("--out"), &extracted, &store],
        ))
        .unwrap();
        assert_eq!(fs::read(&extracted).unwrap(), b"old secret");
        // A tampered signature fails authentication.
        fs::write(&signature, b"not a signature").unwrap();
        assert!(verify(&store).is_err());
        fs::write(&signature, &signed).unwrap();

        // Release 2 in another store: one asset changed, one removed, one added.
        folder(
            &input,
            &[
                ("kept.bin", "kept"),
                ("client/changed.bin", "new client"),
                ("added.bin", "added"),
            ],
        );
        fs::remove_file(input.join("private/removed.bin")).unwrap();
        cs_pack(&with_paths(&["build", "--quiet", "--out"], &[&next, &input])).unwrap();
        release(&next, "2").unwrap();
        let next_release = next.join("channels/live.release");
        cs_pack(&with_paths(&["sign", "--key"], &[&key, &next_release])).unwrap();
        assert_eq!(verify(&next).unwrap(), "verified 3 assets\n");
        // The history now refuses the older release.
        let error = verify(&store).unwrap_err().to_string();
        assert!(error.contains("rollback refused"), "{error}");

        let diff = cs_pack(&with_paths(&["diff", "--channel", "live"], &[&store, &next])).unwrap();
        let (assets, rest) = diff.split_once("\n\nupdate_objects\n").unwrap();
        let new_store = BlobStore::new(&next, cs_pack_core::Limits::default());
        let manifest_hash: BlobHash = fs::read_to_string(next.join("packages/base/1.0.0.manifest"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let stored = |hash: BlobHash| fs::metadata(new_store.blob_path(hash)).unwrap().len();
        let added = BlobHash::digest(b"added");
        let changed = BlobHash::digest(b"new client");
        assert_eq!(
            assets,
            format!(
                "removed\tprivate/removed.bin\nadded\tadded.bin\nchanged\tclient/changed.bin\n\
                 download_blobs\t2\ndownload_size\t{}",
                stored(added) + stored(changed)
            )
        );
        let (objects, unreferenced) = rest.split_once("\n\nunreferenced_blobs\n").unwrap();
        let mut blobs = [
            format!("asset_blob\t{added}\t{}", stored(added)),
            format!("asset_blob\t{changed}\t{}", stored(changed)),
        ];
        blobs.sort();
        assert_eq!(
            objects,
            format!(
                "release_file\tchannels/live.release\nrelease_file\tchannels/live.release.sig\n\
                 package_manifest\t{manifest_hash}\t{}\n{}",
                stored(manifest_hash),
                blobs.join("\n")
            )
        );
        let old_manifest = fs::read_to_string(store.join("packages/base/1.0.0.manifest")).unwrap();
        let mut gone = [
            old_manifest.trim().to_owned(),
            BlobHash::digest(b"old client").to_string(),
            BlobHash::digest(b"old secret").to_string(),
        ];
        gone.sort();
        assert_eq!(unreferenced, gone.join("\n") + "\n");
    }
}
