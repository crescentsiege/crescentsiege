//! Synchronous HTTPS transport with streaming bodies and explicit redirects.

use std::fmt;
use std::io::{self, Read};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use ureq::http::{Response, header};
use ureq::tls::{Certificate, RootCerts, TlsConfig, TlsProvider};
use ureq::{Agent, Body};
use url::{Host, Url};

use crate::crash::{CrashPost, CrashTransport};
use crate::realms::{FetchRequest, FetchResponse, HttpClient, MAX_REDIRECTS};

pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug)]
pub struct HttpsClient(Agent);

impl Default for HttpsClient {
    fn default() -> Self {
        static AGENT: OnceLock<Agent> = OnceLock::new();
        Self(
            AGENT
                .get_or_init(|| {
                    let roots = rustls_native_certs::load_native_certs();
                    let certs = roots
                        .certs
                        .iter()
                        .map(|cert| Certificate::from_der(cert.as_ref()).to_owned());
                    let tls = TlsConfig::builder()
                        .provider(TlsProvider::Rustls)
                        .root_certs(RootCerts::from(certs))
                        .unversioned_rustls_crypto_provider(
                            Arc::new(rustls::crypto::ring::default_provider()),
                        )
                        .build();
                    Agent::config_builder()
                        .tls_config(tls)
                        .max_redirects(0)
                        .http_status_as_error(false)
                        .build()
                        .new_agent()
                })
                .clone(),
        )
    }
}

impl HttpsClient {
    fn request(
        &self,
        url: &Url,
        offset: u64,
        no_cache: bool,
        connect: Duration,
        idle: Duration,
    ) -> Result<Response<Body>, HttpError> {
        let url = url.as_str();
        let mut request = self.0.get(url).header(header::ACCEPT_ENCODING, "identity");
        if offset != 0 {
            request = request.header(header::RANGE, format!("bytes={offset}-"));
        }
        if no_cache {
            request = request.header(header::CACHE_CONTROL, "no-cache");
        }
        request
            .config()
            .timeout_resolve(Some(connect))
            .timeout_connect(Some(connect))
            .timeout_per_read(Some(idle))
            .timeout_per_write(Some(idle))
            .build()
            .call()
            .map_err(|error| match error {
                ureq::Error::Timeout(_) | ureq::Error::HostNotFound | ureq::Error::ConnectionFailed => {
                    HttpError::Connection
                }
                ureq::Error::Io(ref source) if connection_error(source) => HttpError::Connection,
                _ => HttpError::Protocol,
            })
    }

    pub(crate) fn open(
        &self,
        source: &Url,
        offset: u64,
        no_cache: bool,
        allow_insecure: bool,
    ) -> Result<Response<Body>, HttpError> {
        let mut url = source.clone();
        for redirects in 0..=MAX_REDIRECTS {
            validate(&url, allow_insecure)?;
            let response = self.request(&url, offset, no_cache, CONNECT_TIMEOUT, IDLE_TIMEOUT)?;
            let Some(target) = redirect(&response)? else {
                return Ok(response);
            };
            if redirects == MAX_REDIRECTS {
                break;
            }
            let next = url.join(target).map_err(|_| HttpError::Redirect)?;
            if url.scheme() == "https" && next.scheme() != "https" {
                return Err(HttpError::Redirect);
            }
            url = next;
            url.set_fragment(None);
        }
        Err(HttpError::Redirect)
    }
}

/// One release-file or blob request from the updater (PKG-076).
#[derive(Clone, Copy, Debug)]
pub struct ObjectRequest<'a> {
    pub url: &'a Url,
    /// A non-zero offset resumes with `Range: bytes=<offset>-`.
    pub offset: u64,
    /// Release files are requested with `Cache-Control: no-cache`.
    pub no_cache: bool,
    /// Whether the session accepts plain HTTP on any host.
    pub allow_insecure: bool,
}

/// The updater's transport for release files and blobs. [`HttpsClient`] is
/// the production one: it validates URLs, follows redirects and applies the
/// PKG-076 timeouts. Tests supply an in-memory double (TST-007); the updater
/// reads the status, `Content-Length`, `Content-Range`, `Retry-After` and body.
pub trait ObjectTransport: fmt::Debug + Send + Sync {
    fn fetch(&self, request: ObjectRequest<'_>) -> Result<Response<Body>, HttpError>;
}

impl ObjectTransport for HttpsClient {
    fn fetch(&self, request: ObjectRequest<'_>) -> Result<Response<Body>, HttpError> {
        self.open(
            request.url,
            request.offset,
            request.no_cache,
            request.allow_insecure,
        )
    }
}

impl HttpClient for HttpsClient {
    fn get(&mut self, request: FetchRequest<'_>) -> io::Result<FetchResponse> {
        // Realm-file callers already enforce HTTPS. A content host can also
        // use HTTP on loopback under PKG-002.
        validate(request.url, false).map_err(io::Error::other)?;
        let response = self
            .request(
                request.url,
                0,
                false,
                request.connect_timeout,
                request.idle_timeout,
            )
            .map_err(io::Error::other)?;
        if let Some(target) = redirect(&response).map_err(io::Error::other)? {
            return Ok(FetchResponse::Redirect(target.to_owned()));
        }
        if response.status().as_u16() != 200 {
            return Err(io::Error::other(format!("HTTP {}", response.status().as_u16())));
        }
        let limit = request.max_bytes as u64;
        if response.body().content_length().is_some_and(|size| size > limit) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "response exceeds its byte limit",
            ));
        }
        let mut bytes = Vec::new();
        response
            .into_body()
            .into_reader()
            .take(limit.saturating_add(1))
            .read_to_end(&mut bytes)?;
        if bytes.len() > request.max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "response exceeds its byte limit",
            ));
        }
        Ok(FetchResponse::Body(bytes))
    }
}

impl CrashTransport for HttpsClient {
    fn post(&mut self, request: CrashPost<'_>) -> io::Result<u16> {
        validate(request.url, request.allow_insecure_hosts).map_err(io::Error::other)?;
        let response = self
            .0
            .post(request.url.as_str())
            .header(header::CONTENT_TYPE, request.content_type)
            .config()
            .timeout_resolve(Some(request.connect_timeout))
            .timeout_connect(Some(request.connect_timeout))
            .timeout_per_read(Some(request.idle_timeout))
            .timeout_per_write(Some(request.idle_timeout))
            .build()
            .send(request.body)
            .map_err(io::Error::other)?;
        Ok(response.status().as_u16())
    }
}

fn redirect(response: &Response<Body>) -> Result<Option<&str>, HttpError> {
    if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
        return Ok(None);
    }
    response
        .headers()
        .get(header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty())
        .map(Some)
        .ok_or(HttpError::Redirect)
}

pub(crate) fn validate(url: &Url, allow_insecure: bool) -> Result<(), HttpError> {
    let Some(host) = url.host() else {
        return Err(HttpError::Url);
    };
    let loopback = match host {
        Host::Domain(host) => matches!(host, "localhost" | "localhost."),
        Host::Ipv4(host) => host.is_loopback(),
        Host::Ipv6(host) => host.is_loopback() || host.to_ipv4_mapped().is_some_and(|ip| ip.is_loopback()),
    };
    let allowed_scheme = url.scheme() == "https" || (url.scheme() == "http" && (loopback || allow_insecure));
    if allowed_scheme && url.username().is_empty() && url.password().is_none() {
        return Ok(());
    }
    Err(HttpError::Url)
}

pub(crate) fn connection_error(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::TimedOut
            | io::ErrorKind::WouldBlock
            | io::ErrorKind::NotConnected
            | io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::UnexpectedEof
            | io::ErrorKind::NetworkUnreachable
            | io::ErrorKind::HostUnreachable
    )
}

/// Why an [`ObjectTransport`] request produced no response.
#[derive(Clone, Copy, Debug, thiserror::Error)]
pub enum HttpError {
    #[error("HTTP connection failed or timed out")]
    Connection,
    #[error("invalid HTTP response or TLS connection")]
    Protocol,
    #[error("invalid or excessive HTTP redirects")]
    Redirect,
    #[error("URL scheme or authority is not allowed")]
    Url,
}
