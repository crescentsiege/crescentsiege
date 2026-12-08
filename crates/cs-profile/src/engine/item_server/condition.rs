//! Bounded validation of ISV-081's item condition syntax.

use cs_formats::table::ids;

pub(super) const MAX_BYTES: u32 = 4096;

pub(super) fn validate(condition: &str, field: impl Fn(&str) -> bool) -> Result<(), &'static str> {
    if condition.len() > MAX_BYTES as usize {
        return Err("item condition exceeds 4096 bytes");
    }
    if condition.trim().is_empty() {
        return Ok(());
    }
    for term in condition.split(['&', '|']) {
        let mut tokens = Tokens(term);
        let left = tokens.next().ok_or("expected an item condition term")?;
        if !is_name(left) || !field(left) {
            return Err("unknown item condition field or predicate");
        }
        match tokens.next() {
            None => continue,
            Some("not") if tokens.next() == Some("in") => list(&mut tokens)?,
            Some("in") => list(&mut tokens)?,
            Some("has") if tokens.next().is_some_and(is_name) => {}
            Some("=" | "!=" | "<" | "<=" | ">" | ">=") => match tokens.next() {
                Some("[") => list_items(&mut tokens)?,
                Some(value) if is_value(value) => {}
                _ => return Err("expected an item condition value"),
            },
            _ => return Err("unknown item condition operator"),
        }
        if tokens.next().is_some() {
            return Err("unexpected token after item condition value");
        }
    }
    Ok(())
}

fn is_name(token: &str) -> bool {
    token.split('.').all(ids::is_valid_symbol)
}

fn is_value(token: &str) -> bool {
    is_name(token) || token.parse::<f64>().is_ok_and(f64::is_finite)
}

fn list(tokens: &mut Tokens<'_>) -> Result<(), &'static str> {
    if tokens.next() != Some("[") {
        return Err("expected '[' before item condition list");
    }
    list_items(tokens)
}

fn list_items(tokens: &mut Tokens<'_>) -> Result<(), &'static str> {
    let Some(mut token) = tokens.next() else {
        return Err("unterminated item condition list");
    };
    if token == "]" {
        return Ok(());
    }
    loop {
        if !is_value(token) {
            return Err("expected an item condition list value");
        }
        match tokens.next() {
            Some("]") => return Ok(()),
            Some(",") => token = tokens.next().ok_or("unterminated item condition list")?,
            _ => return Err("expected ',' or ']' in item condition list"),
        }
    }
}

struct Tokens<'a>(&'a str);

impl<'a> Iterator for Tokens<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<Self::Item> {
        let input = self.0.trim_start();
        let first = input.bytes().next()?;
        let punctuation = |c| matches!(c, '[' | ']' | ',' | '=' | '!' | '<' | '>');
        let width = if matches!(first, b'!' | b'<' | b'>') && input.as_bytes().get(1) == Some(&b'=') {
            2
        } else if punctuation(char::from(first)) {
            1
        } else {
            input
                .find(|c: char| punctuation(c) || c.is_whitespace())
                .unwrap_or(input.len())
        };
        let (token, rest) = input.split_at(width);
        self.0 = rest;
        Some(token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_conditions_handle_lists_operators_and_input_limits() {
        for valid in [
            "",
            "true",
            "flags has no_repair | count>=2",
            "category not  in [shield, other]",
            "slots != []",
            "player.str < req_str",
        ] {
            assert!(validate(valid, |_| true).is_ok(), "{valid}");
        }
        for invalid in [
            "flags has",
            "a |",
            "b=",
            "b != [",
            "b in [1,]",
            "b in [1",
            "b in",
            "b = (5)",
            "b == 5",
        ] {
            assert!(validate(invalid, |_| true).is_err(), "{invalid}");
        }
        assert!(validate("unknown = 4", |_| false).is_err());
        assert!(validate(&"a".repeat(MAX_BYTES as usize + 1), |_| true).is_err());
    }
}
