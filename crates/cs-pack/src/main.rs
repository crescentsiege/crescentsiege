//! Builds, signs, verifies and inspects content packages and release manifests.

fn main() -> std::process::ExitCode {
    cs_pack::run_cli()
}
