//! Link policy (PLAT-052).

use cs_platform::url::{
    BrowserOpener, CheckedUrl, MAX_URL_LEN, UrlDecision, UrlError, UrlOutcome, UrlSource, check_url, decide,
    open_url_with,
};

#[derive(Default)]
struct FakeBrowser {
    opened: Vec<String>,
    fail: bool,
}

impl BrowserOpener for FakeBrowser {
    fn open(&mut self, url: &CheckedUrl) -> Result<(), UrlError> {
        if self.fail {
            return Err(UrlError::Browser("no browser".into()));
        }
        self.opened.push(url.as_str().to_owned());
        Ok(())
    }
}

#[test]
fn realm_and_player_links_open_directly() {
    for source in [UrlSource::RealmConfig, UrlSource::PlayerAction] {
        assert_eq!(decide(source), UrlDecision::Open);
        let mut browser = FakeBrowser::default();
        let outcome = open_url_with(
            "https://example.org/news",
            source,
            |_| panic!("must not ask"),
            &mut browser,
        );
        assert_eq!(outcome, Ok(UrlOutcome::Opened));
        assert_eq!(browser.opened, vec!["https://example.org/news"]);
    }
}

#[test]
fn other_player_links_need_confirmation() {
    assert_eq!(decide(UrlSource::OtherPlayer), UrlDecision::Confirm);

    let mut browser = FakeBrowser::default();
    let mut asked_host = String::new();
    let outcome = open_url_with(
        "http://example.net:8080/x?y#z",
        UrlSource::OtherPlayer,
        |url| {
            asked_host = url.host().to_owned();
            false
        },
        &mut browser,
    );
    assert_eq!(outcome, Ok(UrlOutcome::Declined));
    assert_eq!(asked_host, "example.net:8080");
    assert!(browser.opened.is_empty());

    let outcome = open_url_with(
        "http://example.net/",
        UrlSource::OtherPlayer,
        |_| true,
        &mut browser,
    );
    assert_eq!(outcome, Ok(UrlOutcome::Opened));
    assert_eq!(browser.opened.len(), 1);
}

#[test]
fn only_http_and_https() {
    for url in [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "ftp://example.org/",
        "mailto:a@example.org",
        "steam://run/1",
        "example.org",
        "",
    ] {
        assert_eq!(
            check_url(url),
            Err(UrlError::SchemeNotAllowed),
            "{url:?} should be refused"
        );
    }
    assert!(check_url("HTTPS://Example.org").is_ok());
    assert!(check_url("http://[::1]:8080/").is_ok());
    assert!(check_url("https://bücher.example/").is_ok());
}

#[test]
fn malformed_links_are_refused() {
    let long = format!("https://example.org/{}", "a".repeat(MAX_URL_LEN));
    for url in [
        "https://",
        "https:///path",
        "https://user:pass@example.org/",
        "https://example.org@evil.example/",
        "https://exa mple.org/",
        "https://example.org/\n",
        "https://example.org:80a/",
        "https://example.org:123456/",
        "https://[::1/",
        "https://[]/",
        "https://example.org\\@evil.example/",
        "https://exa<mple.org/",
        long.as_str(),
    ] {
        assert!(
            matches!(check_url(url), Err(UrlError::Malformed(_))),
            "{url:?} should be malformed, got {:?}",
            check_url(url)
        );
    }
}

#[test]
fn refused_links_never_reach_the_browser_or_the_prompt() {
    let mut browser = FakeBrowser::default();
    let outcome = open_url_with(
        "file:///x",
        UrlSource::OtherPlayer,
        |_| panic!("must not ask"),
        &mut browser,
    );
    assert_eq!(outcome, Err(UrlError::SchemeNotAllowed));
    assert!(browser.opened.is_empty());
}

#[test]
fn browser_failure_is_an_error() {
    let mut browser = FakeBrowser {
        fail: true,
        ..FakeBrowser::default()
    };
    let outcome = open_url_with(
        "https://example.org",
        UrlSource::PlayerAction,
        |_| true,
        &mut browser,
    );
    assert!(matches!(outcome, Err(UrlError::Browser(_))));
}

/// ARCH-121: link text comes from other players; no input may panic the checker. A deterministic
/// pseudo-random sweep over short strings built from URL-ish pieces and odd characters.
#[test]
fn check_url_never_panics() {
    const PIECES: &[&str] = &[
        "http", "https", "://", ":", "/", "?", "#", "@", "[", "]", ".", "a", "Z", "0", "9", "-", "_", "%",
        "\\", " ", "\0", "\u{7f}", "é", "啊", "\u{202e}", "\u{fffd}", "😀", "::1",
    ];
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..50_000 {
        let len = next() % 12;
        let mut s = String::new();
        for _ in 0..len {
            s.push_str(PIECES[(next() % PIECES.len() as u64) as usize]);
        }
        if let Ok(url) = check_url(&s) {
            // Anything accepted is http(s), has a host and no spaces.
            let lower = url.as_str().to_ascii_lowercase();
            assert!(lower.starts_with("http://") || lower.starts_with("https://"));
            assert!(!url.host().is_empty());
            assert!(!url.as_str().contains(' '));
        }
    }
}
