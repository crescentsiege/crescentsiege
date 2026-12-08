//! External REF-021, T-ANI-06, and T-FXR-13 fidelity checks.
//! A custom test entry point keeps missing prerequisites out of libtest's pass count.

use std::path::PathBuf;
use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let Some(root) = std::env::var_os("CS_REFERENCE_DIR").map(PathBuf::from) else {
        println!("SKIPPED: CS_REFERENCE_DIR is unset");
        return ExitCode::SUCCESS;
    };
    let Some(store) = std::env::var_os("CS_CAPTURE_STORE") else {
        println!("SKIPPED: CS_CAPTURE_STORE is unset");
        return ExitCode::SUCCESS;
    };
    let mut passed = true;
    for suite in ["viewer", "anim", "fx", "sound"] {
        let out = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/capture-fidelity")
            .join(suite);
        let status = Command::new(env!("CARGO_BIN_EXE_cs-viewer"))
            .arg(&store)
            .args(["--unsigned", "--run-captures"])
            .arg(root.join(suite))
            .arg("--report")
            .arg(&out)
            // The content package's profile supplies the render settings (REN-028, MESH-023).
            .status();
        match status {
            Ok(status) if status.success() => {}
            Ok(status) => {
                eprintln!(
                    "{suite} fidelity failed with {status}. Report in {}",
                    out.display()
                );
                passed = false;
            }
            Err(error) => {
                eprintln!("{suite} fidelity could not start: {error}");
                passed = false;
            }
        }
    }
    if passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
