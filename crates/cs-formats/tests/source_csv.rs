//! CSV edge cases (TBL-021, part of T-TBL-01): RFC 4180 quoting, line numbers after multi-line fields,
//! CRLF, BOM, trailing empty lines, wrong cell counts, invalid UTF-8, NUL bytes and item escapes.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use cs_formats::table::{
    CompiledSource, NoResolver, SourceError, SourceLoc, SourceOptions, Table, Value, compile,
};

const SCHEMA: &str = r#"
[[column]]
name = "id"
type = "u32"
key = true

[[column]]
name = "text"
type = "string"
max_len = 100

[[column]]
name = "n"
type = "u8"
nullable = true

[[column]]
name = "l"
type = "list<string>"
default = []
"#;

fn run(src: &[u8]) -> Result<CompiledSource, Vec<SourceError>> {
    compile(
        "tables/t.schema.toml",
        SCHEMA.as_bytes(),
        "tables/t.csv",
        src,
        &NoResolver,
        &SourceOptions::default(),
    )
}

fn one_error(src: &[u8]) -> (SourceLoc, Option<String>, String) {
    let errors = run(src).expect_err("should fail");
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let e = errors.into_iter().next().unwrap();
    assert_eq!(e.file, "tables/t.csv");
    (e.location.unwrap(), e.column_name, e.message)
}

#[test]
fn quoted_fields_and_line_numbers_after_multi_line_fields() {
    let src = "id,text,n\n1,\"a, \"\"quoted\"\"\nsecond line\",5\n2,plain,300\n";
    let (loc, col, msg) = one_error(src.as_bytes());
    assert_eq!(loc, SourceLoc::new(4, 9));
    assert_eq!(col.as_deref(), Some("n"));
    assert_eq!(msg, "300 is out of range (0 to 255)");

    let ok = run(b"id,text,n\n1,\"a, \"\"quoted\"\"\nsecond line\",5\n").unwrap();
    let t = Table::from_bytes(&ok.bytes).unwrap();
    assert_eq!(
        t.get(1u32).unwrap().get("text"),
        Some(Value::Str("a, \"quoted\"\nsecond line"))
    );
    assert_eq!(t.get(1u32).unwrap().get("n"), Some(Value::UInt(5)));
}

#[test]
fn crlf_line_endings() {
    let lf = run(b"id,text,n\n1,\"x\ny\",2\n2,b,\n").unwrap();
    let crlf = run(b"id,text,n\r\n1,\"x\ny\",2\r\n2,b,\r\n").unwrap();
    assert_eq!(lf.bytes, crlf.bytes);
    let (loc, _, _) = one_error(b"id,text,n\r\n1,\"x\r\ny\",2\r\n2,b,x\r\n");
    assert_eq!(loc, SourceLoc::new(4, 5));
    // A CR inside a quoted field is content; a bare CR outside one is an error.
    let (loc, _, msg) = one_error(b"id,text,n\n1,a\rb,2\n");
    assert_eq!(loc, SourceLoc::new(2, 4));
    assert!(msg.contains("bare carriage return"), "{msg}");
}

#[test]
fn byte_order_mark_is_rejected() {
    let (loc, col, msg) = one_error(b"\xEF\xBB\xBFid,text,n\n1,a,2\n");
    assert_eq!(loc, SourceLoc::new(1, 1));
    assert_eq!(col, None);
    assert!(msg.contains("byte-order mark"));
}

#[test]
fn trailing_and_blank_lines() {
    let a = run(b"id,text,n\n1,a,2\n").unwrap();
    let b = run(b"id,text,n\n1,a,2").unwrap();
    let c = run(b"id,text,n\n1,a,2\n\n").unwrap();
    let d = run(b"id,text,n\n\n1,a,2\r\n\r\n").unwrap();
    assert_eq!(a.bytes, b.bytes);
    assert_eq!(a.bytes, c.bytes);
    assert_eq!(a.bytes, d.bytes);
    assert_eq!(a.rows, 1);
    // Positions after a blank line stay right.
    let (loc, _, _) = one_error(b"id,text,n\n\n\n1,a,x\n");
    assert_eq!(loc, SourceLoc::new(4, 5));
}

#[test]
fn too_many_and_too_few_cells() {
    let (loc, col, msg) = one_error(b"id,text,n\n1,a,2,3\n");
    assert_eq!((loc, col), (SourceLoc::new(2, 7), None));
    assert_eq!(msg, "too many cells: the row has 4, the header has 3");
    let (loc, _, msg) = one_error(b"id,text,n\n1,a\n");
    assert_eq!(loc, SourceLoc::new(2, 1));
    assert_eq!(msg, "too few cells: the row has 2, the header has 3");
}

#[test]
fn invalid_utf8_and_nul_bytes() {
    let (loc, _, msg) = one_error(b"id,text,n\n1,\xc3\xa9\xff,2\n");
    assert_eq!((loc, msg.as_str()), (SourceLoc::new(2, 4), "invalid UTF-8"));
    let (loc, _, msg) = one_error(b"id,text,n\n1,a\0,2\n");
    assert_eq!((loc, msg.as_str()), (SourceLoc::new(2, 4), "NUL byte"));
}

#[test]
fn malformed_quoting() {
    let (loc, _, msg) = one_error(b"id,text,n\n1,a\"b,2\n");
    assert_eq!(loc, SourceLoc::new(2, 4));
    assert!(msg.contains("quote inside an unquoted field"), "{msg}");
    let (loc, _, msg) = one_error(b"id,text,n\n1,\"a\"b,2\n");
    assert_eq!(loc, SourceLoc::new(2, 6));
    assert!(msg.contains("after a closing quote"), "{msg}");
    let (loc, _, msg) = one_error(b"id,text,n\n1,\"abc,2\n");
    assert_eq!(loc, SourceLoc::new(2, 3));
    assert!(msg.contains("unterminated"), "{msg}");
}

#[test]
fn header_problems() {
    let errors = run(b"id,text,,text,zz\n").unwrap_err();
    let s: Vec<_> = errors
        .iter()
        .map(|e| (e.location.unwrap(), e.message.as_str()))
        .collect();
    assert_eq!(s[0], (SourceLoc::new(1, 9), "empty column name in the header"));
    assert_eq!(
        s[1],
        (
            SourceLoc::new(1, 10),
            "column given twice in the header (first at 1:4)"
        )
    );
    assert_eq!(s[2], (SourceLoc::new(1, 15), "unknown column"));
    let (loc, _, msg) = one_error(b"id,te\"xt,n\n1,a,2\n");
    assert_eq!(loc, SourceLoc::new(1, 6));
    assert!(msg.starts_with("malformed CSV"), "{msg}");
    let errors = run(b"").unwrap_err();
    assert_eq!(errors[0].message, "missing header line with the column names");
    // A header alone is an empty table.
    assert_eq!(run(b"id,text,n\n").unwrap().rows, 0);
}

#[test]
fn empty_cells_and_quoted_empty_cells() {
    let ok = run(b"id,text,n,l\n1,\"\",,\"\"\n2,x,,\n").unwrap();
    let t = Table::from_bytes(&ok.bytes).unwrap();
    let r = t.get(1u32).unwrap();
    assert_eq!(r.get("text"), Some(Value::Str("")));
    assert_eq!(
        r.get("n"),
        Some(Value::Null),
        "empty cell in a nullable column is null"
    );
    assert_eq!(r.get("l"), Some(Value::List(vec![])));
    // An unquoted empty cell in a required column without a default is a missing value, at the cell.
    let (loc, col, msg) = one_error(b"id,text,n\n1,,2\n");
    assert_eq!(
        (loc, col.as_deref(), msg.as_str()),
        (SourceLoc::new(2, 3), Some("text"), "missing required value")
    );
    // A quoted empty cell in a number column is an error.
    let (loc, col, msg) = one_error(b"id,text,n\n1,a,\"\"\n");
    assert_eq!((loc, col.as_deref()), (SourceLoc::new(2, 5), Some("n")));
    assert!(msg.starts_with("empty value for a u8 column"), "{msg}");
}

#[test]
fn list_items_and_escapes() {
    let ok = run(b"id,text,n,l\n1,a,,a\\;b;c\\\\d;\n").unwrap();
    let t = Table::from_bytes(&ok.bytes).unwrap();
    assert_eq!(
        t.get(1u32).unwrap().get("l"),
        Some(Value::List(vec![
            Value::Str("a;b"),
            Value::Str("c\\d"),
            Value::Str("")
        ]))
    );
    let (loc, col, msg) = one_error(b"id,text,n,l\n1,a,,x\\y\n");
    assert_eq!((loc, col.as_deref()), (SourceLoc::new(2, 6), Some("l")));
    assert!(msg.contains("invalid escape"), "{msg}");
}

#[test]
fn columns_count_characters() {
    let (loc, _, _) = one_error("id,text,n\n1,h\u{e9}llo,300\n".as_bytes());
    assert_eq!(loc, SourceLoc::new(2, 9));
    let (loc, _, _) = one_error("id,text,n\n1,\"\u{e9}\n\u{e9}\u{e9}\",300\n".as_bytes());
    assert_eq!(loc, SourceLoc::new(3, 5));
}

#[test]
fn every_error_is_reported() {
    let errors = run(b"id,text,n\n1,a,x\n2,b,y\nz,c,1\n2,d,1\n").unwrap_err();
    let locs: Vec<_> = errors.iter().map(|e| e.location.unwrap()).collect();
    assert_eq!(
        locs,
        vec![
            SourceLoc::new(2, 5),
            SourceLoc::new(3, 5),
            SourceLoc::new(4, 1),
            SourceLoc::new(5, 1)
        ]
    );
    assert_eq!(errors[3].message, "duplicate key 2 (first used at 3:1)");
}
