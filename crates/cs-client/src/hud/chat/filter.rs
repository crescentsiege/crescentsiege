//! The HUD-102 filter matches folded characters while retaining original UTF-8 boundaries.

use std::collections::BTreeMap;

use cs_formats::{
    strings::player::fold_case,
    table::{Table, Value},
};

#[derive(Debug, Default)]
pub(super) struct Filter {
    children: BTreeMap<char, Self>,
    word: bool,
}

impl Filter {
    pub fn from_table(table: Option<&Table>) -> Self {
        let mut filter = Self::default();
        if let Some(table) = table {
            for word in table.rows().filter_map(|row| match row.get("word") {
                Some(Value::Str(word)) => Some(word),
                _ => None,
            }) {
                let mut node = &mut filter;
                for ch in fold_case(word).chars().filter(|&ch| ch != ' ') {
                    node = node.children.entry(ch).or_default();
                }
                node.word = true;
            }
        }
        filter
    }

    pub fn apply(&self, text: &str, lowercase: bool) -> String {
        if self.children.is_empty() {
            return text.to_owned();
        }
        let folded: Vec<_> = text
            .char_indices()
            .filter(|&(_, ch)| ch != ' ')
            .map(|(start, ch)| {
                let mut buffer = [0; 4];
                (
                    start,
                    start + ch.len_utf8(),
                    fold_case(ch.encode_utf8(&mut buffer)).into_owned(),
                )
            })
            .collect();
        let mut end = 0;
        let mut matched = false;
        let mut result = String::with_capacity(text.len());
        let mut letters = folded.iter().enumerate().peekable();
        for (at, ch) in text.char_indices() {
            if let Some((i, _)) = letters.next_if(|(_, (start, _, _))| *start == at) {
                let mut node = self;
                for (_, last, letter) in folded.iter().skip(i) {
                    let Some(next) = letter.chars().try_fold(node, |node, ch| node.children.get(&ch)) else {
                        break;
                    };
                    node = next;
                    if node.word {
                        matched = true;
                        end = end.max(*last);
                    }
                }
            }
            result.push(if ch != ' ' && at < end { '*' } else { ch });
        }
        if matched && lowercase {
            result.to_lowercase()
        } else {
            result
        }
    }
}
