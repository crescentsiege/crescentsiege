#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
//! The production HTTPS transport against a loopback HTTP host. The update
//! logic itself is unit-tested in `updater.rs` and `ui_model.rs` with
//! in-memory hosts; these tests cover only what the transport adds.

#[allow(dead_code)]
mod support;

use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use cs_launcher::ManualClock;
use cs_launcher::play::{ClientProcess, ClientSpawner};
use cs_launcher::ui::model::{Model, PlatformActions, Services};
use support::{Behavior, FORMATS, Fixture, RELEASE, SIGNATURE, VERSIONS, blob_path, texture};

#[test]
fn range_transport_bounds_redirects() {
    let fixture = Fixture::new();
    fixture.content(1, VERSIONS, &[]);
    fixture.content.behavior(RELEASE, Behavior::Redirect(RELEASE));
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    let error = fixture.run(&mut launcher).unwrap_err();
    assert!(error.to_string().contains("redirects"));
    assert_eq!(fixture.content.count(RELEASE), 6);
}

#[test]
fn pkg_076_transport_sends_identity_encoding_ranges_and_no_cache_for_release_files() {
    let fixture = Fixture::new();
    fixture.build(1, "1.0.0", FORMATS);
    let release = fixture.content(1, VERSIONS, &[texture("textures/one.ktx2", b"texture")]);
    let hash = release.assets["textures/one.ktx2"];
    let blob = blob_path(hash);
    let part = fixture.cache().blob_part(hash);
    fs::create_dir_all(part.parent().unwrap()).unwrap();
    let bytes = fixture.content.take(&blob);
    fs::write(&part, &bytes[..8]).unwrap();
    fixture.content.put(&blob, bytes);
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    fixture.run(&mut launcher).unwrap();
    let requests = fixture.content.requests();
    assert_eq!(requests.len(), 4);
    for request in &requests {
        assert_eq!(request.headers["accept-encoding"], "identity");
        assert_eq!(
            request.headers.get("cache-control").map(String::as_str),
            matches!(request.path.as_str(), RELEASE | SIGNATURE).then_some("no-cache")
        );
        assert_eq!(request.offset(), (request.path == blob).then_some(8));
    }
}

#[derive(Default)]
struct NoPlatform;

impl PlatformActions for NoPlatform {
    fn open_news(&mut self, url: &str) -> io::Result<()> {
        panic!("unexpected news link {url}");
    }

    fn open_logs(&mut self, path: &Path) -> io::Result<()> {
        panic!("unexpected logs folder {path:?}");
    }
}

struct NoClient;

impl ClientSpawner for NoClient {
    fn spawn(&self, _: &mut Command) -> io::Result<Box<dyn ClientProcess>> {
        panic!("unexpected client start");
    }
}

#[test]
fn lch_043_loopback_content_host_uses_production_fetch() {
    let fixture = Fixture::new();
    fixture.content(1, VERSIONS, &[texture("map.dds", b"map")]);
    fixture.build(1, "1.0.0", FORMATS);
    fixture.content.put(
        "/news.json",
        br#"{"format":1,"items":[{"date":"2024-01-01","title":"Local news"}]}"#.to_vec(),
    );
    let mut instance = fixture.instance();
    let launcher = fixture.open(&mut instance);
    let mut model = Model::new(launcher, None, None);
    let mut services = Services {
        transport: &mut cs_launcher::http::HttpsClient::default(),
        spawner: &NoClient,
        platform: &mut NoPlatform,
        clock: Arc::new(ManualClock::default()),
    };
    model.initialize(None, &mut services);
    assert_eq!(model.view().news[0].title, "Local news");
    assert_eq!(fixture.content.count("/news.json"), 1);
}
