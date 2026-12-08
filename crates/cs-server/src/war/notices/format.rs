use serde::Deserialize;

const MAX_LINES: usize = 40;
const MAX_LINE_BYTES: usize = 256;
const MAX_ITEMS: usize = 20;
const MAX_TITLE_BYTES: usize = 64;
const MAX_TEXT_BYTES: usize = 2_048;

pub(super) fn lines(source: &str) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    for (index, line) in source.lines().enumerate() {
        if index == MAX_LINES {
            return Err(format!("expected at most {MAX_LINES} notice lines"));
        }
        check_bytes(line, MAX_LINE_BYTES).map_err(|error| format!("line {}: {error}", index + 1))?;
        lines.push(line.to_owned());
    }
    Ok(lines)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Item {
    pub title: String,
    pub text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Strip {
    #[serde(default)]
    item: Vec<Item>,
}

pub(super) fn strip(source: &str) -> Result<Vec<Item>, String> {
    let Strip { item } = toml::from_str(source).map_err(|error| error.to_string())?;
    if item.len() > MAX_ITEMS {
        return Err(format!("expected at most {MAX_ITEMS} strip items"));
    }
    for (index, item) in item.iter().enumerate() {
        check_bytes(&item.title, MAX_TITLE_BYTES)
            .map_err(|error| format!("item {} title: {error}", index + 1))?;
        check_bytes(&item.text, MAX_TEXT_BYTES)
            .map_err(|error| format!("item {} text: {error}", index + 1))?;
    }
    Ok(item)
}

fn check_bytes(value: &str, limit: usize) -> Result<(), String> {
    if value.len() <= limit {
        Ok(())
    } else {
        Err(format!(
            "expected at most {limit} UTF-8 bytes (got {})",
            value.len()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notice_line_endings_and_empty_lines() {
        assert_eq!(
            lines("first\r\n\r\n#\nlast\n").unwrap(),
            ["first", "", "#", "last"]
        );
        assert_eq!(lines("\n").unwrap(), [""]);
        assert_eq!(lines("last\r").unwrap(), ["last\r"]);
        assert!(lines("").unwrap().is_empty());
    }

    #[test]
    fn notice_line_limits_in_utf8_bytes() {
        let line = "é".repeat(128);
        assert_eq!(
            lines(&format!("{line}\r\n").repeat(40)).unwrap(),
            vec![line.clone(); 40]
        );
        assert!(lines(&"x\n".repeat(41)).unwrap_err().contains("40 notice lines"));
        assert!(lines(&format!("{line}x")).unwrap_err().contains("line 1:"));
    }

    #[test]
    fn strip_limits_apply_to_decoded_toml_in_utf8_bytes() {
        let title = r"\u00e9".repeat(32);
        let text = "é".repeat(1_024);
        let item = |title: &str, text: &str| format!("[[item]]\ntitle = \"{title}\"\ntext = \"{text}\"\n");
        let parsed = strip(&item(&title, &text).repeat(20)).unwrap();
        assert_eq!(parsed.len(), 20);
        assert_eq!(parsed[0].title, "é".repeat(32));
        assert_eq!(parsed[0].text, text);
        assert!(
            strip(&item("", "").repeat(21))
                .unwrap_err()
                .contains("20 strip items")
        );
        assert!(
            strip(&item(&format!("{title}x"), ""))
                .unwrap_err()
                .contains("title:")
        );
        assert!(
            strip(&item("", &format!("{text}x")))
                .unwrap_err()
                .contains("text:")
        );
    }

    #[test]
    fn strip_rejects_unknown_keys_and_incomplete_items() {
        assert!(strip("# no items\n").unwrap().is_empty());
        for invalid in [
            "items = []",
            "[[item]]\ntitle = 'Title'\ntext = 'Body'\nextra = 1",
            "[[item]]\ntitle = 'Title'",
            "[[item]]\ntitle = 'Title'\ntext = '",
        ] {
            assert!(strip(invalid).is_err(), "{invalid:?}");
        }
    }
}
