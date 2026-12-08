//! Profile loading must never panic on any input (ARCH-121). Arbitrary bytes go through an in-memory
//! `ProfileSource` as a value file, as the manifest and as a table schema file; a profile that loads must
//! hold a value of the right type and range for every entry.
#![no_main]

use std::time::Duration;

use cs_formats::table::{ColumnDef, IntType, ScalarType, Schema};
use cs_profile::{
    EngineTables, Entry, MemorySource, Profile, ProfileSchema, ProfileValue, RecordField, ValueType,
};
use libfuzzer_sys::fuzz_target;

const MANIFEST: &str = "name = \"fuzz\"\nversion = \"1.0.0\"\nprofile_api = \"1.0\"\n\
                        [parts]\nvalues = [\"group\"]\ntables = [\"items\"]\n";

fn schema() -> ProfileSchema {
    let ms = Duration::from_millis;
    let mut s = ProfileSchema::new();
    let entries = [
        Entry::constant("group.flag", ValueType::Bool, false, "A bool."),
        Entry::constant("group.count", ValueType::int(-5, 5), 0, "An int."),
        Entry::constant("group.ratio", ValueType::float(0.0, 1.0), 0.5, "A float."),
        Entry::constant("group.label", ValueType::string(8), "x", "A string."),
        Entry::switch("group.mode", ValueType::enumeration(&["a", "b"]), "a", "An enum."),
        Entry::binding("group.asset", ValueType::asset_id(), "a/b", "An asset ID."),
        Entry::constant("group.delay", ValueType::duration(ms(0), ms(5000)), ms(10), "A duration."),
        Entry::constant("group.list", ValueType::list(ValueType::int(0, 9), 0, 3), vec![1], "A list."),
        Entry::constant(
            "group.records",
            ValueType::list(
                ValueType::Record(vec![
                    RecordField {
                        name: "id".into(),
                        ty: ValueType::int(1, 255),
                        optional: false,
                    },
                    RecordField {
                        name: "position".into(),
                        ty: ValueType::list(ValueType::float(-10.0, 10.0), 2, 2),
                        optional: true,
                    },
                ]),
                0,
                8,
            ),
            Vec::<ProfileValue>::new(),
            "A list of records.",
        ),
        Entry::constant("group.sub.deep", ValueType::int(0, 1), 0, "A nested int."),
    ];
    for e in entries {
        s.register(e).expect("the fuzz schema is valid");
    }
    s
}

fn tables() -> EngineTables {
    let mut t = EngineTables::new();
    let items = Schema::new(vec![ColumnDef::scalar("id", ScalarType::int(IntType::U32)).key()])
        .expect("the engine table is valid");
    t.declare("items", items).expect("declared once");
    t
}

fn check(profile: &Profile, schema: &ProfileSchema) {
    for e in schema.entries() {
        let v = profile.get(&e.name).expect("every entry is resolved");
        assert_eq!(e.ty.accept(v.clone()).as_ref(), Ok(v), "{} holds a valid value", e.name);
        if let ProfileValue::Float(f) = v {
            assert!(f.is_finite());
        }
    }
    assert!(profile.tables().schema("items").is_some());
}

fuzz_target!(|data: &[u8]| {
    let schema = schema();
    let tables = tables();
    let sources = [
        // The input as a value file.
        MemorySource::new()
            .with("profile/profile.toml", MANIFEST)
            .with("profile/group.toml", data)
            .with("profile/tables/items.schema.toml", "[[column]]\nname = \"id\"\ntype = \"u32\"\nkey = true\n"),
        // The input as the manifest.
        MemorySource::new()
            .with("profile/profile.toml", data)
            .with("profile/group.toml", "count = 1\n"),
        // The input as a table schema file extending an engine table.
        MemorySource::new()
            .with("profile/profile.toml", MANIFEST)
            .with("profile/group.toml", "")
            .with("profile/tables/items.schema.toml", data),
    ];
    for src in &sources {
        match Profile::load(src, &schema, &tables) {
            Ok(p) => check(&p, &schema),
            Err(e) => {
                assert!(!e.problems.is_empty());
                for p in &e.problems {
                    assert!(p.file.starts_with("profile/"), "problems name the file: {p}");
                }
                let _ = e.to_string();
            }
        }
    }
});
