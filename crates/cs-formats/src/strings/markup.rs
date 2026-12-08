//! Trusted inline markup as styled text runs (STR-012 and UIS-063).

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum UnknownTags {
    #[default]
    Text,
    Hide,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    pub bold: bool,
    /// An RGB override. None uses the colour supplied by the caller.
    pub colour: Option<[u8; 3]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub style: Style,
}

/// Parse a trusted template. Pass player text straight to the renderer or use
/// [super::format::Formatter::format_markup] to insert it into a styled template.
pub fn parse(input: &str) -> Vec<Span> {
    parse_with_policy(input, UnknownTags::Text)
}

pub fn parse_with_policy(input: &str, unknown: UnknownTags) -> Vec<Span> {
    let mut parser = Parser::new(unknown);
    parser.push_content(input);
    parser.finish()
}

#[derive(Default)]
pub(crate) struct Parser {
    style: Style,
    bold_depth: usize,
    spans: Vec<Span>,
    unknown: UnknownTags,
}

impl Parser {
    pub(crate) fn new(unknown: UnknownTags) -> Self {
        Self {
            unknown,
            ..Self::default()
        }
    }

    pub(crate) fn push_content(&mut self, mut text: &str) {
        while let Some(start) = text.find('<') {
            let (plain, after) = text.split_at(start);
            self.push_literal(plain);
            let delimiter = after
                .get(1..)
                .and_then(|tag| tag.find(['<', '>']))
                .map(|byte| byte + 1);
            let end = delimiter.filter(|&index| after.as_bytes().get(index) == Some(&b'>'));
            if let Some(end) = end {
                let (tag, rest) = after.split_at(end + 1);
                if self.tag(tag) {
                    text = rest;
                    continue;
                }
            }
            if self.unknown == UnknownTags::Hide {
                let mut count = 0;
                let consumed = after
                    .char_indices()
                    .skip(1)
                    .find_map(|(index, ch)| {
                        count += usize::from(ch != '\n');
                        (ch == '>' || count == 50).then_some(index + ch.len_utf8())
                    })
                    .unwrap_or(after.len());
                text = after.get(consumed..).unwrap_or_default();
            } else {
                let end = end.map(|end| end + 1).or(delimiter).unwrap_or(after.len());
                let (literal, rest) = after.split_at(end);
                self.push_literal(literal);
                text = rest;
            }
        }
        self.push_literal(text);
    }

    pub(crate) fn push_literal(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(last) = self.spans.last_mut()
            && last.style == self.style
        {
            last.text.push_str(text);
        } else {
            self.spans.push(Span {
                text: text.to_owned(),
                style: self.style,
            });
        }
    }

    pub(crate) fn finish(self) -> Vec<Span> {
        self.spans
    }

    fn tag(&mut self, tag: &str) -> bool {
        match tag {
            "<br>" => self.push_literal("\n"),
            "<p>" => {}
            "<b>" => {
                self.bold_depth += 1;
                self.style.bold = true;
            }
            "</b>" => {
                self.bold_depth = self.bold_depth.saturating_sub(1);
                self.style.bold = self.bold_depth != 0;
            }
            "</c>" | "</font>" => self.style.colour = None,
            tag => {
                let colour = tag
                    .strip_prefix("<c=#")
                    .or_else(|| tag.strip_prefix("<font color=#"))
                    .and_then(|hex| hex.strip_suffix('>'))
                    .and_then(rgb);
                if let Some(colour) = colour {
                    self.style.colour = Some(colour);
                } else {
                    return false;
                }
            }
        }
        true
    }
}

fn rgb(hex: &str) -> Option<[u8; 3]> {
    if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let [_, red, green, blue] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
    Some([red, green, blue])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::format::{Formatter, Value};

    #[test]
    fn unknown_hide_consumes_through_the_closing_tag_or_fifty_characters() {
        let plain = |text: &str| {
            parse_with_policy(text, UnknownTags::Hide)
                .into_iter()
                .map(|span| span.text)
                .collect::<String>()
        };
        assert_eq!(plain("a<unexpected\n<inner>b<br>c<c=#000001>d</font>"), "ab\ncd");
        assert_eq!(parse("<p>a</p>")[0].text, "a</p>");
        assert_eq!(plain("<p>a</p>"), "a");
        assert_eq!(plain(&format!("a<{}\n{}>b", "ü".repeat(49), "x")), "a>b");
        let spans = Formatter::new("en")
            .with_unknown_tags(UnknownTags::Hide)
            .format_markup("<unknown>{who}<br>", |_| Some(Value::Text("<tag>")));
        assert_eq!(spans[0].text, "<tag>\n");
    }

    #[test]
    fn t_str_02_tags_and_player_text() {
        let spans = Formatter::new("en").format_markup(
            "<p><b><font color=#ABCDEF>{player}</font></b><br><c=#001122>message</c><unknown>",
            |name| (name == "player").then_some(Value::Text("</b><br><c=#FF0000>")),
        );
        assert_eq!(
            spans,
            [
                Span {
                    text: "</b><br><c=#FF0000>".into(),
                    style: Style {
                        bold: true,
                        colour: Some([171, 205, 239])
                    }
                },
                Span {
                    text: "\n".into(),
                    style: Style::default()
                },
                Span {
                    text: "message".into(),
                    style: Style {
                        bold: false,
                        colour: Some([0, 17, 34])
                    }
                },
                Span {
                    text: "<unknown>".into(),
                    style: Style::default()
                },
            ]
        );
        assert_eq!(
            Formatter::new("en").format_markup("<{player}>", |_| Some(Value::Text("b"))),
            parse("<unknown>")
                .into_iter()
                .map(|s| Span {
                    text: "<b>".into(),
                    ..s
                })
                .collect::<Vec<_>>()
        );
    }
}
