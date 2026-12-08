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

#[derive(Debug, Subcommand)]
enum Command {
    /// Write the `test.synthetic` 1.0.0 folder package to an output directory.
    Generate {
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
    }
}
