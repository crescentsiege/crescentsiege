//! CLI binary for generating the engine's synthetic test content package (`test.synthetic`).

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "cs-testdata",
    about = "Generate the deterministic synthetic test content package (test.synthetic 1.0.0)."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, PartialEq, Eq, Subcommand)]
enum Command {
    /// Write the `test.synthetic` 1.0.0 folder package to an output directory.
    Generate {
        /// Destination folder for the generated package.
        #[arg(long)]
        out: PathBuf,
    },
    /// Write the playable `test.synthetic` folder package of the smoke fixture (two zones, a
    /// monster, a character creation table and a HUD) to an output directory. Scratch realms for
    /// load checks and soaks start from it.
    Smoke {
        /// Destination folder for the generated package.
        #[arg(long)]
        out: PathBuf,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Command::Generate { out } => match cs_testdata::generate(&out) {
            Ok(inventory) => {
                println!(
                    "generated {} {} ({} assets) at {}",
                    cs_testdata::PACKAGE_NAME,
                    cs_testdata::PACKAGE_VERSION,
                    inventory.total_assets(),
                    out.display()
                );
                for (kind, count) in &inventory.counts {
                    println!("  {kind}: {count}");
                }
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("cs-testdata: {error}");
                ExitCode::FAILURE
            }
        },
        Command::Smoke { out } => match cs_testdata::smoke::generate(&out) {
            Ok(()) => {
                println!(
                    "generated the smoke fixture of {} {} at {}",
                    cs_testdata::PACKAGE_NAME,
                    cs_testdata::PACKAGE_VERSION,
                    out.display()
                );
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("cs-testdata: {error}");
                ExitCode::FAILURE
            }
        },
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn srv_010_smoke_writes_the_playable_fixture_to_the_given_folder() {
        let cli = Cli::try_parse_from(["cs-testdata", "smoke", "--out", "realm/package"]).unwrap();
        assert_eq!(
            cli.command,
            Command::Smoke {
                out: PathBuf::from("realm/package")
            }
        );
        assert!(Cli::try_parse_from(["cs-testdata", "smoke"]).is_err());
        let cli = Cli::try_parse_from(["cs-testdata", "generate", "--out", "x"]).unwrap();
        assert_eq!(cli.command, Command::Generate { out: "x".into() });
    }
}
