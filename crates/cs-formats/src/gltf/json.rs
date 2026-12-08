//! A small strict JSON (RFC 8259) parser and deterministic writer for glTF JSON chunks and the raw
//! extension values the shared layer hands to each format.
//!
//! Parsing is bounded before allocation: at most [`MAX_JSON_VALUES`]
//! values and a nesting depth of [`MAX_DEPTH`]. Duplicate object keys, unpaired surrogates, control
//! characters in strings, non-finite numbers and trailing content are refused.
//!
//! Writing is compact, object keys in byte order ([`Object`] is a `BTreeMap`), integers as integers and
//! floats in Rust's shortest round-trip form, always with a `.` or an exponent so that a float reads back
//! as a float.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use super::limits::MAX_JSON_VALUES;

/// Deepest nesting of arrays and objects accepted.
pub const MAX_DEPTH: usize = 64;

/// A JSON object: keys in byte order.
pub type Object = BTreeMap<String, Value>;

/// A JSON number, kept exact for integers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Number {
    /// A non-negative integer written without fraction or exponent.
    UInt(u64),
    /// A negative integer written without fraction or exponent.
    Int(i64),
    /// Any other number (finite).
    Float(f64),
}

impl Number {
    /// The value as `f64` (integers above 2^53 lose precision).
    #[must_use]
    pub fn as_f64(self) -> f64 {
        match self {
            Number::UInt(v) => v as f64,
            Number::Int(v) => v as f64,
            Number::Float(v) => v,
        }
    }
}

/// A JSON value.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Value {
    /// `null`.
    #[default]
    Null,
    /// `true` or `false`.
    Bool(bool),
    /// A number.
    Number(Number),
    /// A string.
    String(String),
    /// An array.
    Array(Vec<Value>),
    /// An object.
    Object(Object),
}

impl Value {
    /// The object, if this is one.
    #[must_use]
    pub fn as_object(&self) -> Option<&Object> {
        match self {
            Value::Object(o) => Some(o),
            _ => None,
        }
    }

    /// The array, if this is one.
    #[must_use]
    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(a) => Some(a),
            _ => None,
        }
    }

    /// The string, if this is one.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    /// The boolean, if this is one.
    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// The number, if this is one.
    #[must_use]
    pub fn as_number(&self) -> Option<Number> {
        match self {
            Value::Number(n) => Some(*n),
            _ => None,
        }
    }

    /// A non-negative integer (an integer-valued float such as `3.0` counts).
    #[must_use]
    pub fn as_u64(&self) -> Option<u64> {
        match self.as_number()? {
            Number::UInt(v) => Some(v),
            Number::Int(_) => None,
            Number::Float(f) => {
                (f >= 0.0 && f.fract() == 0.0 && f < 18_446_744_073_709_551_616.0).then_some(f as u64)
            }
        }
    }

    /// An integer (an integer-valued float counts).
    #[must_use]
    pub fn as_i64(&self) -> Option<i64> {
        match self.as_number()? {
            Number::UInt(v) => i64::try_from(v).ok(),
            Number::Int(v) => Some(v),
            Number::Float(f) => (f.fract() == 0.0
                && (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&f))
            .then_some(f as i64),
        }
    }

    /// Any number as `f64`.
    #[must_use]
    pub fn as_f64(&self) -> Option<f64> {
        self.as_number().map(Number::as_f64)
    }

    /// Member `key` of an object.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.as_object()?.get(key)
    }

    /// A float value (written with a `.` or exponent).
    #[must_use]
    pub fn float(v: f64) -> Value {
        Value::Number(Number::Float(v))
    }

    /// An unsigned integer value.
    #[must_use]
    pub fn uint(v: u64) -> Value {
        Value::Number(Number::UInt(v))
    }

    /// A string value.
    #[must_use]
    pub fn string(s: impl Into<String>) -> Value {
        Value::String(s.into())
    }
}

/// Why JSON text was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("byte {offset}: {reason}")]
pub struct JsonError {
    /// Byte offset of the problem.
    pub offset: usize,
    /// What is wrong.
    pub reason: String,
}

/// Parses JSON text (with the default value budget).
///
/// # Errors
/// The first syntax error, a limit exceeded, or trailing content.
pub fn parse(text: &[u8]) -> Result<Value, JsonError> {
    parse_with_budget(text, MAX_JSON_VALUES)
}

/// Parses JSON text allowing at most `max_values` values.
///
/// # Errors
/// As [`parse`].
pub fn parse_with_budget(text: &[u8], max_values: usize) -> Result<Value, JsonError> {
    let mut p = Parser {
        s: text,
        pos: 0,
        budget: max_values,
    };
    p.ws();
    let v = p.value(0)?;
    p.ws();
    if p.pos != text.len() {
        return Err(p.err("trailing content after the JSON value"));
    }
    Ok(v)
}

struct Parser<'a> {
    s: &'a [u8],
    pos: usize,
    budget: usize,
}

impl Parser<'_> {
    fn err(&self, reason: impl Into<String>) -> JsonError {
        JsonError {
            offset: self.pos,
            reason: reason.into(),
        }
    }

    fn peek(&self) -> Option<u8> {
        self.s.get(self.pos).copied()
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn eat(&mut self, b: u8) -> bool {
        if self.peek() == Some(b) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn literal(&mut self, word: &[u8], v: Value) -> Result<Value, JsonError> {
        if self.s.get(self.pos..self.pos + word.len()) == Some(word) {
            self.pos += word.len();
            Ok(v)
        } else {
            Err(self.err("invalid literal"))
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, JsonError> {
        if self.budget == 0 {
            return Err(self.err(format!("more than {MAX_JSON_VALUES} JSON values")));
        }
        self.budget -= 1;
        match self.peek() {
            Some(b'{') => {
                if depth >= MAX_DEPTH {
                    return Err(self.err(format!("nesting deeper than {MAX_DEPTH}")));
                }
                self.pos += 1;
                let mut obj = Object::new();
                self.ws();
                if self.eat(b'}') {
                    return Ok(Value::Object(obj));
                }
                loop {
                    self.ws();
                    if self.peek() != Some(b'"') {
                        return Err(self.err("expected a string key"));
                    }
                    let key_at = self.pos;
                    let key = self.string()?;
                    self.ws();
                    if !self.eat(b':') {
                        return Err(self.err("expected `:`"));
                    }
                    self.ws();
                    let v = self.value(depth + 1)?;
                    if obj.insert(key, v).is_some() {
                        return Err(JsonError {
                            offset: key_at,
                            reason: "duplicate object key".into(),
                        });
                    }
                    self.ws();
                    if self.eat(b',') {
                        continue;
                    }
                    if self.eat(b'}') {
                        return Ok(Value::Object(obj));
                    }
                    return Err(self.err("expected `,` or `}`"));
                }
            }
            Some(b'[') => {
                if depth >= MAX_DEPTH {
                    return Err(self.err(format!("nesting deeper than {MAX_DEPTH}")));
                }
                self.pos += 1;
                let mut arr = Vec::new();
                self.ws();
                if self.eat(b']') {
                    return Ok(Value::Array(arr));
                }
                loop {
                    self.ws();
                    arr.push(self.value(depth + 1)?);
                    self.ws();
                    if self.eat(b',') {
                        continue;
                    }
                    if self.eat(b']') {
                        return Ok(Value::Array(arr));
                    }
                    return Err(self.err("expected `,` or `]`"));
                }
            }
            Some(b'"') => Ok(Value::String(self.string()?)),
            Some(b't') => self.literal(b"true", Value::Bool(true)),
            Some(b'f') => self.literal(b"false", Value::Bool(false)),
            Some(b'n') => self.literal(b"null", Value::Null),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(_) => Err(self.err("unexpected character")),
            None => Err(self.err("unexpected end of input")),
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        self.pos - start
    }

    fn number(&mut self) -> Result<Value, JsonError> {
        let start = self.pos;
        let neg = self.eat(b'-');
        let int_start = self.pos;
        let n = self.digits();
        if n == 0 {
            return Err(self.err("expected digits"));
        }
        if n > 1 && self.s.get(int_start) == Some(&b'0') {
            return Err(self.err("leading zero in a number"));
        }
        let mut float = false;
        if self.eat(b'.') {
            float = true;
            if self.digits() == 0 {
                return Err(self.err("expected digits after `.`"));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            float = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if self.digits() == 0 {
                return Err(self.err("expected exponent digits"));
            }
        }
        let text = self
            .s
            .get(start..self.pos)
            .and_then(|t| std::str::from_utf8(t).ok())
            .ok_or_else(|| self.err("bad number"))?;
        if !float {
            if neg {
                if let Ok(v) = text.parse::<i64>() {
                    return Ok(Value::Number(if v == 0 {
                        Number::Float(-0.0)
                    } else {
                        Number::Int(v)
                    }));
                }
            } else if let Ok(v) = text.parse::<u64>() {
                return Ok(Value::Number(Number::UInt(v)));
            }
        }
        let v: f64 = text.parse().map_err(|_| self.err("bad number"))?;
        if !v.is_finite() {
            return Err(self.err("number out of range"));
        }
        Ok(Value::Number(Number::Float(v)))
    }

    fn hex4(&mut self) -> Result<u32, JsonError> {
        let h = self
            .s
            .get(self.pos..self.pos + 4)
            .and_then(|t| std::str::from_utf8(t).ok())
            .and_then(|t| {
                u32::from_str_radix(t, 16)
                    .ok()
                    .filter(|_| t.bytes().all(|b| b.is_ascii_hexdigit()))
            })
            .ok_or_else(|| self.err("bad \\u escape"))?;
        self.pos += 4;
        Ok(h)
    }

    fn string(&mut self) -> Result<String, JsonError> {
        self.pos += 1; // opening quote
        let mut out = Vec::new();
        loop {
            let b = self.peek().ok_or_else(|| self.err("unterminated string"))?;
            self.pos += 1;
            match b {
                b'"' => break,
                b'\\' => {
                    let e = self.peek().ok_or_else(|| self.err("unterminated escape"))?;
                    self.pos += 1;
                    let c = match e {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let hi = self.hex4()?;
                            let code = if (0xd800..0xdc00).contains(&hi) {
                                if !(self.eat(b'\\') && self.eat(b'u')) {
                                    return Err(self.err("unpaired surrogate"));
                                }
                                let lo = self.hex4()?;
                                if !(0xdc00..0xe000).contains(&lo) {
                                    return Err(self.err("unpaired surrogate"));
                                }
                                0x10000 + ((hi - 0xd800) << 10) + (lo - 0xdc00)
                            } else if (0xdc00..0xe000).contains(&hi) {
                                return Err(self.err("unpaired surrogate"));
                            } else {
                                hi
                            };
                            char::from_u32(code).ok_or_else(|| self.err("bad \\u escape"))?
                        }
                        _ => return Err(self.err("invalid escape")),
                    };
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                }
                0..=0x1f => return Err(self.err("control character in a string")),
                _ => out.push(b),
            }
        }
        String::from_utf8(out).map_err(|_| self.err("string is not valid UTF-8"))
    }
}

/// Writes `v` as compact JSON text.
///
/// # Errors
/// A non-finite float (JSON cannot represent it).
pub fn write(v: &Value) -> Result<String, JsonError> {
    let mut out = String::new();
    write_into(v, &mut out)?;
    Ok(out)
}

fn write_into(v: &Value, out: &mut String) -> Result<(), JsonError> {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(Number::UInt(n)) => {
            let _ = write!(out, "{n}");
        }
        Value::Number(Number::Int(n)) => {
            let _ = write!(out, "{n}");
        }
        Value::Number(Number::Float(f)) => {
            if !f.is_finite() {
                return Err(JsonError {
                    offset: out.len(),
                    reason: "non-finite number".into(),
                });
            }
            // Debug is the shortest round-trip form and always has a `.` or an exponent.
            let _ = write!(out, "{f:?}");
        }
        Value::String(s) => write_string(s, out),
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_into(x, out)?;
            }
            out.push(']');
        }
        Value::Object(o) => {
            out.push('{');
            for (i, (k, x)) in o.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_string(k, out);
                out.push(':');
                write_into(x, out)?;
            }
            out.push('}');
        }
    }
    Ok(())
}

fn write_string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_writes() {
        let text = r#"{"a":[1,-2,3.5,1e3,true,false,null],"b":{"c":"x\"\\\n\u00e9\ud83d\ude00"},"d":0.1}"#;
        let v = parse(text.as_bytes()).unwrap();
        assert_eq!(v.get("a").unwrap().as_array().unwrap()[0].as_u64(), Some(1));
        assert_eq!(v.get("a").unwrap().as_array().unwrap()[1].as_i64(), Some(-2));
        assert_eq!(v.get("a").unwrap().as_array().unwrap()[3].as_u64(), Some(1000));
        assert_eq!(
            v.get("b").unwrap().get("c").unwrap().as_str(),
            Some("x\"\\\n\u{e9}\u{1f600}")
        );
        let w = write(&v).unwrap();
        assert_eq!(parse(w.as_bytes()).unwrap(), v);
        assert_eq!(write(&parse(w.as_bytes()).unwrap()).unwrap(), w);
        assert_eq!(write(&Value::float(1.0)).unwrap(), "1.0");
        assert_eq!(write(&Value::float(1e21)).unwrap(), "1e21");
        assert!(write(&Value::float(f64::NAN)).is_err());
    }

    #[test]
    fn refuses_bad_json() {
        for bad in [
            "",
            "{",
            "[1,]",
            "{\"a\":1,}",
            "01",
            "1.",
            "1e",
            "-",
            "\"\\x\"",
            "\"\\ud800\"",
            "\"\\udc00x\"",
            "\"a\nb\"",
            "{\"a\":1,\"a\":2}",
            "[1] x",
            "1e999",
            "tru",
            "{1:2}",
            "[\"\\u12g4\"]",
        ] {
            assert!(parse(bad.as_bytes()).is_err(), "{bad:?} accepted");
        }
    }

    #[test]
    fn limits() {
        let deep = "[".repeat(MAX_DEPTH + 1) + &"]".repeat(MAX_DEPTH + 1);
        assert!(parse(deep.as_bytes()).is_err());
        let ok = "[".repeat(MAX_DEPTH) + &"]".repeat(MAX_DEPTH);
        assert!(parse(ok.as_bytes()).is_ok());
        assert!(parse_with_budget(b"[1,2,3]", 3).is_err());
        assert!(parse_with_budget(b"[1,2,3]", 4).is_ok());
    }
}
