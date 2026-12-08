//! Bounded realm news parsing, fetching and last-good cache (LCH-043).

use std::io;
use std::path::Path;

use cs_platform::fs::atomic_write;
use serde::{Deserialize, Deserializer};
use time::{Date, macros::format_description};
use url::Url;

use crate::http::{CONNECT_TIMEOUT, IDLE_TIMEOUT};
use crate::realms::{FetchRequest, FetchResponse, HttpClient, MAX_REDIRECTS};
use crate::{cache::RealmCache, read_bounded};

pub const MAX_NEWS_BYTES: usize = 64 * 1024;
const DISPLAY_ITEMS: usize = 20;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NewsItem {
    pub date: String,
    pub title: String,
    #[serde(default, deserialize_with = "present_string")]
    pub body: Option<String>,
    #[serde(default, deserialize_with = "present_string")]
    pub url: Option<String>,
}

fn present_string<'de, D: Deserializer<'de>>(value: D) -> Result<Option<String>, D::Error> {
    String::deserialize(value).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewsFile {
    format: u32,
    items: Vec<NewsItem>,
}

#[derive(Debug, thiserror::Error)]
pub enum NewsError {
    #[error("news exceeds 64 KiB")]
    Oversize,
    #[error("news is not UTF-8")]
    Utf8,
    #[error("invalid news JSON")]
    Json,
    #[error("unsupported news format")]
    Version,
    #[error("invalid news item {index} field {field}")]
    Item { index: usize, field: &'static str },
}

pub fn parse(bytes: &[u8]) -> Result<Vec<NewsItem>, NewsError> {
    if bytes.len() > MAX_NEWS_BYTES {
        return Err(NewsError::Oversize);
    }
    let source = str::from_utf8(bytes).map_err(|_| NewsError::Utf8)?;
    let mut news: NewsFile = serde_json::from_str(source).map_err(|_| NewsError::Json)?;
    if news.format != 1 {
        return Err(NewsError::Version);
    }
    for (index, item) in news.items.iter().enumerate() {
        let invalid = |field| NewsError::Item { index, field };
        if !(1..=128).contains(&item.title.len()) {
            return Err(invalid("title"));
        }
        if item.date.len() != 10
            || item.date.starts_with(['-', '+'])
            || Date::parse(&item.date, format_description!("[year]-[month]-[day]")).is_err()
        {
            return Err(invalid("date"));
        }
        if item.body.as_ref().is_some_and(|body| body.len() > 2048) {
            return Err(invalid("body"));
        }
        if item.url.as_deref().is_some_and(|url| !https_link(url)) {
            return Err(invalid("url"));
        }
    }
    news.items.truncate(DISPLAY_ITEMS);
    Ok(news.items)
}

fn https_link(value: &str) -> bool {
    let Some((scheme, host_and_path)) = value.split_once("://") else {
        return false;
    };
    scheme.eq_ignore_ascii_case("https")
        && !host_and_path.starts_with(['/', '\\'])
        && !host_and_path
            .split(['/', '?', '#'])
            .next()
            .unwrap_or_default()
            .contains('@')
        && !value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control() || ch == '\\')
        && Url::parse(value)
            .is_ok_and(|url| url.has_host() && url.username().is_empty() && url.password().is_none())
}

pub(crate) fn load(cache: &RealmCache, base: &Url, http: &mut dyn HttpClient) -> Vec<NewsItem> {
    let path = cache.root().join("news.json");
    match fetch(base, http) {
        Ok(bytes) => match parse(&bytes) {
            Ok(items) => {
                if let Err(error) = save(&path, &bytes) {
                    tracing::warn!(%error, "could not cache realm news");
                }
                items
            }
            Err(error) => {
                tracing::warn!(%error, "realm news is invalid");
                Vec::new()
            }
        },
        Err(error) if error.kind() == io::ErrorKind::InvalidData => {
            tracing::warn!(%error, "realm news response is invalid");
            Vec::new()
        }
        Err(error) => match read_bounded(&path, MAX_NEWS_BYTES)
            .ok()
            .and_then(|bytes| parse(&bytes).ok())
        {
            Some(items) => items,
            None => {
                tracing::warn!(kind = ?error.kind(), "realm news is unavailable and no valid copy is cached");
                Vec::new()
            }
        },
    }
}

fn save(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    atomic_write(path, bytes)
}

fn fetch(base: &Url, http: &mut dyn HttpClient) -> io::Result<Vec<u8>> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid news URL");
    let mut url = base.clone();
    url.path_segments_mut()
        .map_err(|()| invalid())?
        .pop_if_empty()
        .push("news.json");
    for _ in 0..=MAX_REDIRECTS {
        match http.get(FetchRequest {
            url: &url,
            max_bytes: MAX_NEWS_BYTES,
            connect_timeout: CONNECT_TIMEOUT,
            idle_timeout: IDLE_TIMEOUT,
        }) {
            Ok(FetchResponse::Body(bytes)) => return Ok(bytes),
            Ok(FetchResponse::Redirect(target)) => {
                url = url.join(&target).map_err(|_| invalid())?;
                if !https_link(url.as_str()) {
                    return Err(invalid());
                }
                url.set_fragment(None);
            }
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other("news redirect limit exceeded"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn file(items: Value) -> Vec<u8> {
        serde_json::to_vec(&json!({"format": 1, "items": items})).unwrap()
    }

    #[test]
    fn lch_043_schema_bytes_dates_and_links() {
        let valid = file(json!([
            {"title": "é".repeat(64), "date": "2024-02-29", "body": "a".repeat(2048), "url": "https://realm.test/one#two"},
            {"title": "<b>Plain text</b>", "date": "2025-01-01", "body": "One\nTwo"},
        ]));
        let news = parse(&valid).unwrap();
        assert_eq!(news[1].title, "<b>Plain text</b>");
        assert_eq!(news[1].body.as_deref(), Some("One\nTwo"));
        assert_eq!(news[0].url.as_deref(), Some("https://realm.test/one#two"));
        let mut limit = file(json!([]));
        limit.resize(MAX_NEWS_BYTES, b' ');
        assert!(parse(&limit).unwrap().is_empty());
        limit.push(b' ');
        assert!(matches!(parse(&limit), Err(NewsError::Oversize)));
        assert!(matches!(parse(&[0xff]), Err(NewsError::Utf8)));
        assert!(matches!(parse(b"{"), Err(NewsError::Json)));
        assert!(matches!(
            parse(br#"{"format":2,"items":[]}"#),
            Err(NewsError::Version)
        ));
        for invalid in [
            json!({"date":"2025-01-01"}),
            json!({"title":"no date"}),
            json!({"date":"2025-01-01","title":""}),
            json!({"date":"2025-01-01","title":"é".repeat(65)}),
            json!({"date":"2025-01-01","title":"x","body":"é".repeat(1025)}),
            json!({"date":"2025-01-01","title":"x","body":null}),
            json!({"date":"2025-01-01","title":"x","url":null}),
            json!({"date":"2025-01-01","title":"x","extra":1}),
        ] {
            assert!(parse(&file(json!([invalid]))).is_err());
        }
        for date in [
            "2023-02-29",
            "2024-02-30",
            "2024-13-01",
            "2024-2-01",
            "2024-02-01T00:00:00Z",
            "-024-01-02",
        ] {
            assert!(
                parse(&file(json!([{"date":date,"title":"x"}]))).is_err(),
                "{date}"
            );
        }
        for url in [
            "http://realm.test/",
            "/relative",
            "https:realm.test",
            "https:///realm.test",
            "https://user@realm.test",
            "https://a.test/q q",
            "javascript:alert(1)",
        ] {
            assert!(
                parse(&file(json!([{"date":"2024-02-29","title":"x","url":url}]))).is_err(),
                "{url}"
            );
        }
    }

    #[test]
    fn lch_043_file_order_and_validation_past_display_limit() {
        let mut items: Vec<_> = (0..22)
            .map(|index| json!({"date": if index % 2 == 0 {"2026-01-01"} else {"2027-01-01"}, "title": index.to_string()}))
            .collect();
        let news = parse(&file(json!(items))).unwrap();
        assert_eq!(
            news.iter().map(|item| item.title.clone()).collect::<Vec<_>>(),
            (0..20).map(|i| i.to_string()).collect::<Vec<_>>()
        );
        items[21]["title"] = json!("");
        assert!(matches!(
            parse(&file(json!(items))),
            Err(NewsError::Item {
                index: 21,
                field: "title"
            })
        ));
    }

    #[derive(Default)]
    struct FakeFetch {
        replies: std::collections::VecDeque<io::Result<FetchResponse>>,
        urls: Vec<Url>,
    }

    impl HttpClient for FakeFetch {
        fn get(&mut self, request: FetchRequest<'_>) -> io::Result<FetchResponse> {
            assert_eq!(request.max_bytes, MAX_NEWS_BYTES);
            assert_eq!(request.connect_timeout, Duration::from_secs(10));
            assert_eq!(request.idle_timeout, Duration::from_secs(30));
            self.urls.push(request.url.clone());
            self.replies
                .pop_front()
                .unwrap_or_else(|| Err(io::ErrorKind::TimedOut.into()))
        }
    }

    use std::time::Duration;

    #[test]
    fn lch_043_fetch_cache_and_invalid_responses() {
        let directory = tempfile::tempdir().unwrap();
        let cache = RealmCache::new(directory.path().join("realm"));
        let base = Url::parse("https://realm.test/root").unwrap();
        let good = file(json!([{"date":"2025-01-01","title":"Good news"}]));
        let mut http = FakeFetch {
            replies: [
                Ok(FetchResponse::Redirect("/news".into())),
                Ok(FetchResponse::Body(good.clone())),
                Err(io::ErrorKind::TimedOut.into()),
                Ok(FetchResponse::Body(b"{".to_vec())),
                Err(io::ErrorKind::InvalidData.into()),
            ]
            .into(),
            ..Default::default()
        };
        let accepted = load(&cache, &base, &mut http);
        assert_eq!(accepted.len(), 1);
        assert_eq!(http.urls[0].as_str(), "https://realm.test/root/news.json");
        assert_eq!(http.urls[1].as_str(), "https://realm.test/news");
        assert_eq!(std::fs::read(cache.root().join("news.json")).unwrap(), good);
        assert_eq!(load(&cache, &base, &mut http), accepted);
        assert!(load(&cache, &base, &mut http).is_empty());
        assert!(load(&cache, &base, &mut http).is_empty());
        assert_eq!(load(&cache, &base, &mut http), accepted);
        assert_eq!(http.urls.len(), 6);
    }
}
