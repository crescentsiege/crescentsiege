//! Plain-text clipboard (PLAT-050).
//!
//! Every failure (no clipboard service, content that is not text, a busy clipboard) is an error,
//! never a panic.

/// Why a clipboard operation failed.
#[derive(Debug, thiserror::Error)]
pub enum ClipboardError {
    /// The clipboard holds nothing, or nothing that is text.
    #[error("the clipboard holds no text")]
    Empty,
    /// No clipboard is available (for example no display server).
    #[error("no clipboard is available: {0}")]
    Unavailable(String),
    /// The OS reported another error.
    #[error("clipboard error: {0}")]
    Other(String),
}

impl From<arboard::Error> for ClipboardError {
    fn from(e: arboard::Error) -> Self {
        match e {
            arboard::Error::ContentNotAvailable => Self::Empty,
            arboard::Error::ClipboardNotSupported => Self::Unavailable(e.to_string()),
            other => Self::Other(other.to_string()),
        }
    }
}

/// The system clipboard. Keep one alive for the life of the client: on X11 the copied text is
/// served by this process and disappears when the clipboard object is dropped.
pub struct Clipboard {
    inner: arboard::Clipboard,
}

impl std::fmt::Debug for Clipboard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Clipboard").finish_non_exhaustive()
    }
}

impl Clipboard {
    /// Connects to the system clipboard.
    pub fn new() -> Result<Self, ClipboardError> {
        arboard::Clipboard::new()
            .map(|inner| Self { inner })
            .map_err(|e| match e {
                arboard::Error::ContentNotAvailable => ClipboardError::Unavailable(e.to_string()),
                other => ClipboardError::Unavailable(other.to_string()),
            })
    }

    /// Copies plain text.
    pub fn copy_text(&mut self, text: &str) -> Result<(), ClipboardError> {
        self.inner.set_text(text).map_err(ClipboardError::from)
    }

    /// Pastes plain text.
    pub fn paste_text(&mut self) -> Result<String, ClipboardError> {
        self.inner.get_text().map_err(ClipboardError::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PLAT-050: with or without a clipboard service (CI has none), nothing panics; when there is
    /// one, text round-trips.
    #[test]
    fn copy_paste_round_trip_or_clean_error() {
        let mut clipboard = match Clipboard::new() {
            Ok(c) => c,
            Err(e) => {
                assert!(!e.to_string().is_empty());
                return;
            }
        };
        if clipboard.copy_text("cs-platform clipboard test").is_ok()
            && let Ok(text) = clipboard.paste_text()
        {
            assert_eq!(text, "cs-platform clipboard test");
        }
    }

    #[test]
    fn errors_map() {
        assert!(matches!(
            ClipboardError::from(arboard::Error::ContentNotAvailable),
            ClipboardError::Empty
        ));
        assert!(matches!(
            ClipboardError::from(arboard::Error::ClipboardNotSupported),
            ClipboardError::Unavailable(_)
        ));
    }
}
