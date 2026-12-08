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
