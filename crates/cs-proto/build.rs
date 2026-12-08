#[path = "protocol/codegen.rs"]
mod codegen;
#[path = "src/metadata.rs"]
mod metadata;
#[path = "src/schema/model.rs"]
mod model;

use std::{env, error::Error, fs, io, path::PathBuf};

metadata::metadata_enums! {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "snake_case")]
}

fn main() -> Result<(), Box<dyn Error>> {
    let out = env::var_os("OUT_DIR")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("missing OUT_DIR"))?;
    let source = "protocol/messages.toml";
    println!("cargo:rerun-if-changed={source}");
    let schema = model::Schema::parse(&fs::read_to_string(source)?)?;
    let bounds = schema.validate()?;
    fs::write(out.join("messages.rs"), codegen::generate(&schema, &bounds)?)?;
    // Compiled only with the `proptest-strategies` feature (T-MSG-01).
    fs::write(out.join("strategies.rs"), codegen::strategies(&schema)?)?;
    println!("cargo:rerun-if-changed=protocol/codegen.rs");
    println!("cargo:rerun-if-changed=src/metadata.rs");
    println!("cargo:rerun-if-changed=src/schema/model.rs");
    Ok(())
}
