#![no_main]

use cs_formats::strings::{
    format::{self, Formatter, Value},
    markup,
};
use libfuzzer_sys::fuzz_target;
use std::sync::LazyLock;

thread_local! {
    static FORMATTER: LazyLock<Formatter> = LazyLock::new(|| Formatter::new("ru"));
}

// T-STR-02: the strict parser and permissive runtime on the same arbitrary template.
fuzz_target!(|text: &str| {
    let _ = format::validate(text);
    let _ = markup::parse(text);
    FORMATTER.with(|formatter| {
        let args = |name: &str| match name {
            "n" => Some(Value::Int(-1234)),
            "time" => Some(Value::UInt(u64::MAX)),
            "x" => Some(Value::Float(1.5)),
            "player" => Some(Value::Text("<b>{n}</b>")),
            _ => None,
        };
        let _ = formatter.format(text, args);
        let _ = formatter.format_markup(text, args);
    });
});
