//! CSV table sources (TBL-021) must never panic on arbitrary bytes (ARCH-121); a source that compiles
//! gives a valid table, and every error has a position inside the file.
#![no_main]

#[path = "source_schema.rs"]
mod source_schema;

use std::sync::OnceLock;

use cs_formats::table::{
    NoResolver, Schema, SourceFormat, SourceOptions, Table, compile_format, read_schema,
};
use libfuzzer_sys::fuzz_target;

fn schema() -> &'static Schema {
    static SCHEMA: OnceLock<Schema> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        read_schema(
            "t.schema.toml",
            source_schema::SCHEMA.as_bytes(),
            &SourceOptions::default(),
        )
        .expect("schema")
    })
}

fuzz_target!(|data: &[u8]| {
    // Half the inputs get a valid header, so that rows are reached.
    let mut src = Vec::with_capacity(data.len() + source_schema::CSV_HEADER.len());
    if data.first().is_some_and(|b| b & 1 == 0) {
        src.extend_from_slice(source_schema::CSV_HEADER);
        src.extend_from_slice(data.get(1..).unwrap_or_default());
    } else {
        src.extend_from_slice(data);
    }
    let lines = src.iter().filter(|b| **b == b'\n').count() + 1;
    let opts = SourceOptions::default();
    match compile_format(
        schema(),
        "tables/t.csv",
        &src,
        SourceFormat::Csv,
        &NoResolver,
        &opts,
    ) {
        Ok(out) => {
            let t = Table::from_bytes(&out.bytes).expect("compiled table loads");
            assert_eq!(t.len(), out.rows);
        }
        Err(errors) => {
            assert!(!errors.is_empty());
            for e in errors {
                if let Some(l) = e.location {
                    assert!(l.line >= 1 && l.line <= lines && l.column >= 1, "{e}");
                }
                let _ = e.to_string();
            }
        }
    }
});
