//! Opening links in the system browser (PLAT-052).
//!
//! Only `http` and `https` links open. Links from the realm configuration or from the player's own
//! action open directly; a link that came from another player (chat, mail) opens only after the
//! player confirms it.

/// The longest URL accepted, in bytes.
pub const MAX_URL_LEN: usize = 2048;

/// Where a link came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UrlSource {
    /// The realm configuration (news, support, shop links).
    RealmConfig,
    /// Something the player typed or chose themself.
    PlayerAction,
    /// Another player (chat, mail, a shared item): needs confirmation.
    OtherPlayer,
}

/// What the policy says to do with a valid link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UrlDecision {
    /// Open it.
    Open,
    /// Ask the player first.
    Confirm,
}

/// What happened to a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UrlOutcome {
    /// The browser was asked to open it.
    Opened,
    /// The player declined.
    Declined,
}

/// Why a link was not opened.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum UrlError {
    /// Not an `http` or `https` link.
    #[error("only http and https links can be opened")]
    SchemeNotAllowed,
    /// Not a well-formed link (no host, spaces, control characters, credentials, too long).
    #[error("malformed link: {0}")]
    Malformed(&'static str),
    /// The browser could not be started.
    #[error("cannot open the browser: {0}")]
    Browser(String),
}

/// A link that passed [`check_url`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CheckedUrl(String);

impl CheckedUrl {
    /// The link text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The host part, for showing in a confirmation prompt.
    pub fn host(&self) -> &str {
        let rest = self.0.split_once("://").map_or("", |(_, rest)| rest);
        rest.split(['/', '?', '#']).next().unwrap_or("")
    }
}

/// Checks that `url` is an absolute `http`/`https` link with a host, no whitespace or control
/// characters, no user name or password (a common way to disguise the real host), and at most
/// [`MAX_URL_LEN`] bytes. The text is untrusted (ARCH-121).
pub fn check_url(url: &str) -> Result<CheckedUrl, UrlError> {
    if url.len() > MAX_URL_LEN {
        return Err(UrlError::Malformed("too long"));
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(UrlError::Malformed("contains spaces or control characters"));
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err(UrlError::SchemeNotAllowed);
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err(UrlError::SchemeNotAllowed);
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return Err(UrlError::Malformed("contains a user name or password"));
    }
    let (host, port) = if let Some(after) = authority.strip_prefix('[') {
        // An IPv6 literal such as "[::1]:8080".
        let Some((address, tail)) = after.split_once(']') else {
            return Err(UrlError::Malformed("bad IPv6 address"));
        };
        if !address
            .chars()
            .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
        {
            return Err(UrlError::Malformed("bad IPv6 address"));
        }
        match tail {
            "" => (address, ""),
            _ => match tail.strip_prefix(':') {
                Some(port) => (address, port),
                None => return Err(UrlError::Malformed("bad port")),
            },
        }
    } else {
        let (host, port) = authority.split_once(':').unwrap_or((authority, ""));
        if !host
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '.' | '_') || !c.is_ascii())
        {
            return Err(UrlError::Malformed("bad host name"));
        }
        (host, port)
    };
    if host.is_empty() {
        return Err(UrlError::Malformed("no host"));
    }
    if !port.bytes().all(|b| b.is_ascii_digit()) || port.len() > 5 {
        return Err(UrlError::Malformed("bad port"));
    }
    if url.contains('\\') {
        return Err(UrlError::Malformed("contains a backslash"));
    }
    Ok(CheckedUrl(url.to_owned()))
}

/// The policy (PLAT-052): open links from the realm or the player directly, ask for links from
/// other players.
pub fn decide(source: UrlSource) -> UrlDecision {
    match source {
        UrlSource::RealmConfig | UrlSource::PlayerAction => UrlDecision::Open,
        UrlSource::OtherPlayer => UrlDecision::Confirm,
    }
}

/// Something that opens a link in a browser. [`SystemBrowser`] is the real one; tests use a fake.
pub trait BrowserOpener {
    /// Opens `url`.
    fn open(&mut self, url: &CheckedUrl) -> Result<(), UrlError>;
}

/// Opens links in the OS default browser.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemBrowser;

impl BrowserOpener for SystemBrowser {
    fn open(&mut self, url: &CheckedUrl) -> Result<(), UrlError> {
        webbrowser::open(url.as_str()).map_err(|e| UrlError::Browser(e.to_string()))
    }
}

/// Checks `url`, applies the policy for `source` (calling `confirm` with the checked link when
/// the player has to agree first) and opens it with `opener`.
pub fn open_url_with(
    url: &str,
    source: UrlSource,
    confirm: impl FnOnce(&CheckedUrl) -> bool,
    opener: &mut dyn BrowserOpener,
) -> Result<UrlOutcome, UrlError> {
    let checked = check_url(url)?;
    if decide(source) == UrlDecision::Confirm && !confirm(&checked) {
        tracing::info!(host = checked.host(), "link not opened: the player declined");
        return Ok(UrlOutcome::Declined);
    }
    opener.open(&checked)?;
    tracing::info!(host = checked.host(), ?source, "link opened in the browser");
    Ok(UrlOutcome::Opened)
}

/// [`open_url_with`] using the system browser.
pub fn open_url(
    url: &str,
    source: UrlSource,
    confirm: impl FnOnce(&CheckedUrl) -> bool,
) -> Result<UrlOutcome, UrlError> {
    open_url_with(url, source, confirm, &mut SystemBrowser)
}
