//! A small loopback HTTP server for the signed content and client build (GET and HEAD only).
//!
//! - `/content/channels/live.release[.sig]` and `/content/blobs/<xx>/<hash>` come from the release
//!   store, without the blobs its `server-only.txt` lists.
//! - `/content/<realm>.csrealm` and `/builds/...` come from the run's `http` folder.
//!
//! The launcher's resuming requests send `Range`; this server always answers with the whole
//! file, which the launcher accepts.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead as _, BufReader, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use crate::Error;

#[derive(Debug)]
pub struct Site {
    /// The run's `http` folder.
    pub root: PathBuf,
    pub store: PathBuf,
    /// Blob names the client must not receive.
    pub private: HashSet<String>,
}

impl Site {
    pub fn new(root: PathBuf, store: PathBuf) -> Result<Self, Error> {
        let list = store.join("server-only.txt");
        let private = match fs::read_to_string(&list) {
            Ok(text) => text.lines().map(str::to_owned).collect(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => HashSet::new(),
            Err(error) => return Err(Error::io(&list, error)),
        };
        Ok(Self { root, store, private })
    }

    /// The file a request path names, if the site publishes it.
    fn resolve(&self, target: &str) -> Option<PathBuf> {
        let path = target.split(['?', '#']).next()?.strip_prefix('/')?;
        let parts: Vec<&str> = path.split('/').collect();
        let plain = |part: &&str| {
            !part.is_empty()
                && *part != "."
                && *part != ".."
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        };
        if !parts.iter().all(plain) {
            return None;
        }
        let file = match parts.as_slice() {
            [
                "content",
                "channels",
                name @ ("live.release" | "live.release.sig"),
            ] => self.store.join("channels").join(name),
            ["content", "blobs", prefix, name] if !self.private.contains(*name) => {
                self.store.join("blobs").join(prefix).join(name)
            }
            ["content", name] if name.ends_with(".csrealm") => self.root.join("content").join(name),
            ["builds", rest @ ..] if !rest.is_empty() => rest
                .iter()
                .fold(self.root.join("builds"), |path, part| path.join(part)),
            _ => return None,
        };
        file.is_file().then_some(file)
    }
}

/// Serve `site` on `127.0.0.1` at a port the OS picks, logging requests to `log`. The threads
/// end with the process.
pub fn serve(site: Site, log: &Path) -> Result<u16, Error> {
    let listener =
        TcpListener::bind(("127.0.0.1", 0)).map_err(|error| Error::msg(format!("content host: {error}")))?;
    let port = listener
        .local_addr()
        .map_err(|error| Error::msg(format!("content host: {error}")))?
        .port();
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .map_err(|error| Error::io(log, error))?;
    let site = Arc::new(site);
    let log = Arc::new(Mutex::new(log));
    thread::Builder::new()
        .name("content-host".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let site = site.clone();
                let log = log.clone();
                let _ = thread::Builder::new()
                    .name("content-request".into())
                    .spawn(move || {
                        let line = handle(&site, stream).unwrap_or_else(|error| format!("error {error}"));
                        if let Ok(mut log) = log.lock() {
                            let _ = writeln!(log, "{line}");
                        }
                    });
            }
        })
        .map_err(|error| Error::msg(format!("content host: {error}")))?;
    Ok(port)
}

fn handle(site: &Site, stream: TcpStream) -> io::Result<String> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request = String::new();
    reader.read_line(&mut request)?;
    // Skip the headers.
    let mut header = String::new();
    let mut total = 0;
    loop {
        header.clear();
        let read = reader.read_line(&mut header)?;
        total += read;
        if read == 0 || header == "\r\n" || header == "\n" || total > 64 * 1024 {
            break;
        }
    }
    let mut words = request.split_whitespace();
    let (method, target) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
    let summary = format!("{method} {target}");
    let mut stream = stream;
    let status = respond(site, method, target, &mut stream)?;
    Ok(format!("{status} {summary}"))
}

fn respond(site: &Site, method: &str, target: &str, out: &mut impl io::Write) -> io::Result<u16> {
    let head = |out: &mut dyn io::Write, status: &str, length: u64| {
        write!(
            out,
            "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nContent-Type: application/octet-stream\r\n\
             Connection: close\r\n\r\n"
        )
    };
    if method != "GET" && method != "HEAD" {
        head(out, "405 Method Not Allowed", 0)?;
        return Ok(405);
    }
    let Some(path) = site.resolve(target) else {
        head(out, "404 Not Found", 0)?;
        return Ok(404);
    };
    let mut file = File::open(&path)?;
    head(out, "200 OK", file.metadata()?.len())?;
    if method == "GET" {
        io::copy(&mut file, out)?;
    }
    out.flush()?;
    Ok(200)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tst_046_content_host_serves_public_files_only() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store");
        let root = dir.path().join("http");
        for (path, text) in [
            ("store/channels/live.release", "release"),
            ("store/blobs/ab/abcd", "public blob"),
            ("store/blobs/ab/abff", "server blob"),
            ("store/server-only.txt", "abff\n"),
            ("store/realm.sqlite", "secret"),
            ("http/content/playtest.csrealm", "realm"),
            ("http/builds/channels/live.release", "builds"),
        ] {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let site = Site::new(root, store).unwrap();
        let get = |target: &str| {
            let mut out = Vec::new();
            let status = respond(&site, "GET", target, &mut out).unwrap();
            let text = String::from_utf8(out).unwrap();
            (status, text.split("\r\n\r\n").nth(1).unwrap().to_owned())
        };
        assert_eq!(get("/content/channels/live.release"), (200, "release".into()));
        assert_eq!(get("/content/blobs/ab/abcd"), (200, "public blob".into()));
        assert_eq!(get("/content/playtest.csrealm"), (200, "realm".into()));
        assert_eq!(get("/builds/channels/live.release?x=1"), (200, "builds".into()));
        // Server-only blobs, other store files and escapes are not published.
        assert_eq!(get("/content/blobs/ab/abff").0, 404);
        assert_eq!(get("/content/realm.sqlite").0, 404);
        assert_eq!(get("/content/../store/realm.sqlite").0, 404);
        assert_eq!(get("/builds/../../store/realm.sqlite").0, 404);
        assert_eq!(get("/content/channels/../../realm.sqlite").0, 404);

        let mut out = Vec::new();
        assert_eq!(
            respond(&site, "HEAD", "/content/blobs/ab/abcd", &mut out).unwrap(),
            200
        );
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("Content-Length: 11\r\n") && text.ends_with("\r\n\r\n"));
        assert_eq!(
            respond(&site, "POST", "/content/blobs/ab/abcd", &mut Vec::new()).unwrap(),
            405
        );
    }
}
