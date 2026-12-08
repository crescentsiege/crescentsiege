//! The schema shared by the source fuzz targets: every column type and attribute.

pub const SCHEMA: &str = r#"
[[column]]
name = "id"
type = "u32"
key = true
[[column]]
name = "b"
type = "bool"
nullable = true
[[column]]
name = "i8"
type = "i8"
default = -1
[[column]]
name = "i16"
type = "i16"
min = -10
max = 10
nullable = true
[[column]]
name = "i32"
type = "i32"
nullable = true
[[column]]
name = "i64"
type = "i64"
nullable = true
[[column]]
name = "u8"
type = "u8"
nullable = true
[[column]]
name = "u16"
type = "u16"
nullable = true
[[column]]
name = "u32"
type = "u32"
nullable = true
[[column]]
name = "u64"
type = "u64"
nullable = true
[[column]]
name = "f32"
type = "f32"
nullable = true
[[column]]
name = "f64"
type = "f64"
min = 0
max = 1
nullable = true
[[column]]
name = "s"
type = "string"
max_len = 8
default = ""
[[column]]
name = "t"
type = "text"
nullable = true
[[column]]
name = "a"
type = "asset"
kinds = ["texture"]
nullable = true
[[column]]
name = "r"
type = "ref"
table = "t"
nullable = true
[[column]]
name = "rs"
type = "ref"
table = "other"
key_type = "string"
nullable = true
[[column]]
name = "e"
type = "enum"
values = ["x", "y"]
nullable = true
[[column]]
name = "fl"
type = "flags"
values = ["p", "q"]
default = []
[[column]]
name = "arr"
type = "array<u8, 2>"
nullable = true
[[column]]
name = "l"
type = "list<string>"
max_items = 3
default = []
"#;

/// A header line naming every column, in order.
#[allow(dead_code)] // used by csv_source only
pub const CSV_HEADER: &[u8] = b"id,b,i8,i16,i32,i64,u8,u16,u32,u64,f32,f64,s,t,a,r,rs,e,fl,arr,l\n";
