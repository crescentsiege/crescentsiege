//! STR-012 encoding for engine-supplied placeholder values.

pub(crate) fn string_id_arg(id: &str) -> String {
    if id.is_empty() {
        String::new()
    } else {
        format!("@{id}")
    }
}

pub(crate) fn plain_arg(text: &str) -> String {
    if text.starts_with('@') {
        format!("@{text}")
    } else {
        text.to_owned()
    }
}
