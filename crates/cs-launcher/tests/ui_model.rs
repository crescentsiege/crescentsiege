#![allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::panic)]
//! The launcher's view model against in-memory hosts, a stepped clock and
//! doubles for realm fetches, crash posts, platform actions and the client
//! process (TST-007).

#[allow(dead_code)]
#[path = "unit_support/mod.rs"]
mod support;

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use cs_launcher::crash::{CrashPost, CrashTransport};
use cs_launcher::instance::{OpenRequest, Start, start};
use cs_launcher::play::{ClientProcess, ClientSpawner};
use cs_launcher::realms::{FetchRequest, FetchResponse, HttpClient, Launcher, RealmInput};
use cs_launcher::settings::{OnPlay, Settings, SettingsDocument};
use cs_launcher::ui::model::{
    Action, ButtonState, Dialog, Model, PlatformActions, Services, View, WindowAction, format_progress,
};
use cs_launcher::update::{Progress, UpdatePhase};
use cs_launcher::{ManualClock, strings};
use cs_pack_core::realm::BuildHost;
use cs_pack_core::{Realm, RealmId, SecretKey};
use support::{Behavior, FORMATS, Fixture, Gate, RELEASE, SIGNATURE, VERSIONS, blob_path, key_toml, texture};
use url::Url;

#[derive(Default)]
struct Transport {
    responses: HashMap<String, Vec<u8>>,
    gets: Vec<String>,
    posts: Vec<(String, Vec<u8>)>,
    post_status: Option<u16>,
    retry_delays: Vec<Duration>,
}

impl HttpClient for Transport {
    fn get(&mut self, request: FetchRequest<'_>) -> io::Result<FetchResponse> {
        let url = request.url.to_string();
        self.gets.push(url.clone());
        self.responses
            .get(&url)
            .cloned()
            .map(FetchResponse::Body)
            .ok_or_else(|| io::ErrorKind::TimedOut.into())
    }
}

impl CrashTransport for Transport {
    fn post(&mut self, request: CrashPost<'_>) -> io::Result<u16> {
        assert_eq!(request.content_type, "text/plain; charset=utf-8");
        self.posts.push((request.url.to_string(), request.body.to_vec()));
        Ok(self.post_status.unwrap_or(200))
    }

    fn wait_before_retry(&mut self, delay: Duration) {
        self.retry_delays.push(delay);
    }
}

#[derive(Default)]
struct Platform {
    links: Vec<String>,
    logs: Vec<PathBuf>,
}

impl PlatformActions for Platform {
    fn open_news(&mut self, url: &str) -> io::Result<()> {
        self.links.push(url.into());
        Ok(())
    }

    fn open_logs(&mut self, path: &Path) -> io::Result<()> {
        self.logs.push(path.into());
        Ok(())
    }
}

#[derive(Debug, Default)]
struct Client(Mutex<Option<SpawnedClient>>);

#[derive(Debug)]
struct SpawnedClient {
    exit: mpsc::Sender<ExitStatus>,
    finished: mpsc::Receiver<()>,
}

#[derive(Debug)]
struct Process {
    exit: mpsc::Receiver<ExitStatus>,
    // The monitor drops the process after publishing its exit event.
    _monitor: mpsc::Sender<()>,
}

impl Client {
    fn exit(&self, status: ExitStatus) {
        let client = self.0.lock().unwrap().take().unwrap();
        client.exit.send(status).unwrap();
        assert_eq!(client.finished.recv(), Err(mpsc::RecvError));
    }
}

#[cfg(unix)]
fn exit_status(code: i32) -> ExitStatus {
    use std::os::unix::process::ExitStatusExt;
    ExitStatus::from_raw(code << 8)
}

#[cfg(windows)]
fn exit_status(code: i32) -> ExitStatus {
    use std::os::windows::process::ExitStatusExt;
    ExitStatus::from_raw(code as u32)
}

impl ClientProcess for Process {
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        Ok(self.exit.try_recv().ok())
    }
}

impl ClientSpawner for Client {
    fn spawn(&self, _: &mut Command) -> io::Result<Box<dyn ClientProcess>> {
        let (exit, requested) = mpsc::channel();
        let (monitor, finished) = mpsc::channel();
        *self.0.lock().unwrap() = Some(SpawnedClient { exit, finished });
        Ok(Box::new(Process {
            exit: requested,
            _monitor: monitor,
        }))
    }
}

#[derive(Default)]
struct TestServices {
    transport: Transport,
    client: Client,
    platform: Platform,
    clock: ManualClock,
}

impl TestServices {
    fn services(&mut self) -> Services<'_> {
        Services {
            transport: &mut self.transport,
            spawner: &self.client,
            platform: &mut self.platform,
            clock: Arc::new(self.clock.clone()),
        }
    }

    fn dispatch(&mut self, model: &mut Model<'_>, action: Action) {
        model.dispatch(action, &mut self.services());
    }

    fn initialize(&mut self, model: &mut Model<'_>) {
        model.initialize(None, &mut self.services());
    }

    #[track_caller]
    fn wait_for(&mut self, model: &mut Model<'_>, state: ButtonState) -> View {
        model.poll(&mut self.services());
        model.wait_for_update();
        let view = model.view();
        assert_eq!(
            view.button.as_ref().map(|button| button.state),
            Some(state),
            "{:?}",
            view.button
        );
        view
    }
}

fn prepare(fixture: &Fixture) {
    fixture.content(1, VERSIONS, &[texture("map.dds", b"map")]);
    fixture.build(1, "1.0.0", FORMATS);
}

fn configure(launcher: &mut Launcher<'_>, settings: Settings) {
    launcher
        .save_settings(Settings {
            download_tries: 1,
            ..settings
        })
        .unwrap();
}

#[test]
fn lch_044_initial_install_pause_resume_play_running_and_update() {
    let fixture = Fixture::new();
    prepare(&fixture);
    let content = fixture.content(1, ("1.0.0", "2.0.0"), &[texture("map.dds", b"map")]);
    let blob = blob_path(content.assets["map.dds"]);
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    configure(&mut launcher, Settings::default());
    let mut model = Model::new(launcher, None, None);
    let mut services = TestServices::default();
    services.initialize(&mut model);
    assert_eq!(model.view().button.unwrap().state, ButtonState::Checking);
    let install = services
        .wait_for(&mut model, ButtonState::Install)
        .button
        .unwrap();
    assert_eq!(install.label, "Install");
    assert!(install.detail.unwrap().ends_with("to download"));
    assert_eq!(fixture.content.count(&blob), 0);
    let gate = Gate::default();
    fixture.content.behavior(&blob, Behavior::Gate(gate.response()));
    services.dispatch(&mut model, Action::PressButton);
    assert_eq!(model.view().button.unwrap().label, "Pause");
    fixture.content.wait_for_requests(
        1,
        |request| request.path == blob,
        || {
            model.poll(&mut services.services());
            let button = model.view().button.unwrap();
            assert_eq!(button.state, ButtonState::Pause, "waiting for {blob}: {button:?}");
        },
    );
    services.dispatch(&mut model, Action::PressButton);
    let resume = model.view().button.unwrap();
    assert_eq!(resume.label, "Resume");
    assert!(resume.detail.unwrap().contains("left"));
    gate.open();
    model.poll(&mut services.services());
    assert_eq!(model.view().button.unwrap().state, ButtonState::Resume);
    services.dispatch(&mut model, Action::PressButton);
    let play = services.wait_for(&mut model, ButtonState::Play).button.unwrap();
    assert_eq!(
        play.detail.as_deref(),
        Some("This realm recommends client 2.0.0.")
    );
    services.dispatch(&mut model, Action::PressButton);
    assert_eq!(model.take_window_action(), Some(WindowAction::Minimise));
    let running = model.view().button.unwrap();
    assert_eq!(running.label, "Running");
    assert!(!running.state.enabled());
    services.dispatch(&mut model, Action::PressButton);
    assert!(model.take_window_action().is_none());
    services.client.exit(exit_status(0));
    services.wait_for(&mut model, ButtonState::Play);
    let updated = fixture.content(2, VERSIONS, &[texture("map.dds", b"new map")]);
    let new_blob = blob_path(updated.assets["map.dds"]);
    services.dispatch(&mut model, Action::Select(fixture.id.clone()));
    let update = services.wait_for(&mut model, ButtonState::Update).button.unwrap();
    assert_eq!(update.label, "Update");
    assert_eq!(fixture.content.count(&new_blob), 0);
    services.dispatch(&mut model, Action::PressButton);
    services.wait_for(&mut model, ButtonState::Play);
}

#[test]
fn lch_022_offline_cold_and_verified_cache() {
    for installed in [false, true] {
        let mut fixture = Fixture::new();
        prepare(&fixture);
        let mut instance = fixture.instance();
        let mut launcher = fixture.open(&mut instance);
        configure(&mut launcher, Settings::default());
        if installed {
            fixture.run(&mut launcher).unwrap();
        }
        fixture.content.stop();
        let mut model = Model::new(launcher, Some("el-GR".into()), None);
        let mut services = TestServices::default();
        services.initialize(&mut model);
        let state = if installed {
            ButtonState::PlayOffline
        } else {
            ButtonState::Unavailable
        };
        let view = services.wait_for(&mut model, state);
        assert_eq!(view.language, "el-GR");
        let button = view.button.unwrap();
        if installed {
            assert_eq!(button.label, "Play offline");
            assert!(button.detail.unwrap().contains("verified cached release"));
            services.dispatch(&mut model, Action::PressButton);
            assert_eq!(model.view().button.unwrap().state, ButtonState::Running);
            services.client.exit(exit_status(0));
            services.wait_for(&mut model, ButtonState::PlayOffline);
        } else {
            assert_eq!(button.label, "Unavailable");
            assert!(button.detail.unwrap().contains("Connect to the network"));
            assert!(!button.state.enabled());
            assert!(button.retry);
        }
    }
}

#[test]
fn lch_044_refusal_and_failed_blob_retry_show_specific_reasons() {
    let fixture = Fixture::new();
    prepare(&fixture);
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    configure(&mut launcher, Settings::default());
    let mut model = Model::new(launcher, None, None);
    let mut services = TestServices::default();
    fixture.content(1, ("2.1.0", "2.2.0"), &[texture("map.dds", b"map")]);
    services.initialize(&mut model);
    let minimum = services
        .wait_for(&mut model, ButtonState::Unavailable)
        .button
        .unwrap();
    assert_eq!(
        minimum.detail.as_deref(),
        Some("This realm requires client 2.1.0. The build host offers 1.0.0.")
    );
    assert!(!minimum.state.enabled());

    let content = fixture.content(1, VERSIONS, &[texture("map.dds", b"map")]);
    let blob = blob_path(content.assets["map.dds"]);
    let original = fixture.content.take(&blob);
    services.dispatch(&mut model, Action::Select(fixture.id.clone()));
    services.wait_for(&mut model, ButtonState::Install);
    services.dispatch(&mut model, Action::PressButton);
    let failed = services
        .wait_for(&mut model, ButtonState::Unavailable)
        .button
        .unwrap();
    assert!(failed.retry);
    let error = failed.error.unwrap();
    assert!(error.starts_with("Content update stopped"));
    assert!(error.contains("map.dds"));
    assert!(error.contains("HTTP 404"));
    fixture.content.put(&blob, original);
    services.dispatch(&mut model, Action::Retry);
    services.wait_for(&mut model, ButtonState::Play);

    let (release, signature) = (fixture.content.take(RELEASE), fixture.content.take(SIGNATURE));
    services.dispatch(&mut model, Action::Select(fixture.id.clone()));
    let http = services
        .wait_for(&mut model, ButtonState::Unavailable)
        .button
        .unwrap();
    assert!(http.error.unwrap().contains("HTTP 404"));
    assert!(http.retry);
    fixture.content.put(RELEASE, release);
    fixture.content.put(SIGNATURE, vec![0; signature.len()]);
    services.dispatch(&mut model, Action::Retry);
    let signature_failure = services
        .wait_for(&mut model, ButtonState::Unavailable)
        .button
        .unwrap();
    assert_eq!(
        signature_failure.detail.as_deref(),
        Some("The release signature could not be verified with the accepted keys.")
    );
}

#[test]
fn t_pkg_04_profile_api_mismatch_uses_release_refusal_message() {
    let fixture = Fixture::new();
    fixture.build(
        1,
        "1.0.0",
        br#"{"format":1,"kinds":{"profile":[1,1]},"profile_api":"1.11"}"#,
    );
    fixture.profile_content(1, 2);
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    configure(&mut launcher, Settings::default());
    let mut model = Model::new(launcher, None, None);
    let mut services = TestServices::default();
    services.initialize(&mut model);
    services.wait_for(&mut model, ButtonState::Install);
    services.dispatch(&mut model, Action::PressButton);
    let refusal = services.wait_for(&mut model, ButtonState::Unavailable);
    let message = refusal.button.unwrap().error.unwrap();
    assert!(
        message.contains("The release was refused (test.synthetic:"),
        "{message}"
    );
    assert!(message.contains("profile API major version 2"), "{message}");
    assert!(message.contains("profile API 1.11"), "{message}");
}

fn realm_source(
    id: &str,
    name: &str,
    content: &str,
    builds: &str,
    keys: (&SecretKey, &SecretKey),
) -> Vec<u8> {
    let field = |key: &SecretKey| {
        let key = key.public_key();
        format!(
            r#"{{ id = "{}", key = "{}" }}"#,
            key.id(),
            STANDARD.encode(key.as_bytes())
        )
    };
    format!(
        "id = \"{id}\"\nname = \"{name}\"\ncontent_url = \"{content}\"\ncontent_keys = [{}]\nbuild_url = \"{builds}\"\nbuild_keys = [{}]\n[login]\nhost = \"localhost\"\nport = 1234\n",
        field(keys.0), field(keys.1),
    ).into_bytes()
}

#[test]
fn t_lch_02_add_file_link_url_and_reject_invalid_key() {
    let fixture = Fixture::new();
    let mut instance = fixture.instance();
    let mut launcher = Launcher::open(&mut instance, false).unwrap();
    fixture.attach(&mut launcher);
    configure(&mut launcher, Settings::default());
    let mut model = Model::new(launcher, None, None);
    let mut services = TestServices::default();
    services.initialize(&mut model);
    let realm = |id, name| {
        realm_source(
            id,
            name,
            &fixture.content.url(),
            &fixture.builds.url(),
            (&fixture.content_key, &fixture.build_key),
        )
    };

    let path = fixture.folder.path().join("local.csrealm");
    fs::write(&path, realm("from-file", "Local")).unwrap();
    services.dispatch(&mut model, Action::Open(OpenRequest::File(path)));
    let Some(Dialog::Trust {
        title,
        proposed,
        previous,
        warnings,
    }) = model.view().dialog
    else {
        panic!("expected realm trust");
    };
    assert_eq!(title, "Add this realm?");
    assert_eq!(proposed.name, "Local");
    assert_eq!(proposed.content_host.as_str(), fixture.content.url());
    assert_eq!(proposed.build_host.as_str(), fixture.builds.url());
    assert_eq!(
        proposed.content_fingerprints,
        [fixture.content_key.public_key().id().clone()]
    );
    assert_eq!(
        proposed.build_fingerprints,
        [fixture.build_key.public_key().id().clone()]
    );
    assert!(previous.is_none() && warnings.is_empty());
    services.dispatch(&mut model, Action::Confirm);

    let url = "https://operator.example/world.csrealm";
    services
        .transport
        .responses
        .insert(url.into(), realm("from-link", "Linked"));
    services.dispatch(
        &mut model,
        Action::Open(OpenRequest::Link(
            "csrealm://operator.example/world?ignored#fragment".into(),
        )),
    );
    assert_eq!(services.transport.gets.last().unwrap(), url);
    services.dispatch(&mut model, Action::Confirm);

    let url = "https://operator.example/pasted.csrealm";
    services
        .transport
        .responses
        .insert(url.into(), realm("from-url", "Pasted"));
    services.dispatch(&mut model, Action::AddRealm);
    services.dispatch(&mut model, Action::AddUrl(url.into()));
    assert!(matches!(model.view().dialog, Some(Dialog::Trust { .. })));
    services.dispatch(&mut model, Action::Confirm);
    assert_eq!(
        model
            .view()
            .realms
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["Local", "Linked", "Pasted"]
    );

    let bad_url = "https://operator.example/bad.csrealm";
    let good = realm("invalid-key", "Broken");
    let key = STANDARD.encode(fixture.content_key.public_key().as_bytes());
    services.transport.responses.insert(
        bad_url.into(),
        String::from_utf8(good).unwrap().replace(&key, "???").into_bytes(),
    );
    services.dispatch(&mut model, Action::AddRealm);
    services.dispatch(&mut model, Action::AddUrl(bad_url.into()));
    assert!(matches!(model.view().dialog, Some(Dialog::Add { .. })));
    assert_eq!(
        model.view().notice.as_deref(),
        Some("The realm file contains an invalid public key.")
    );
    assert_eq!(model.view().realms.len(), 3);
}

#[test]
fn t_lch_02_refresh_wrong_id_rotated_content_and_changed_build_trust() {
    let mut fixture = Fixture::new();
    prepare(&fixture);
    let mut instance = fixture.instance();
    let id = fixture.id.clone();
    let url = "https://operator.example/accepted.csrealm";
    let rotated_content = SecretKey::generate().unwrap();
    let rotated_build = SecretKey::generate().unwrap();
    let content_url = fixture.content.url();
    let build_url = fixture.builds.url();
    let realm = |id, keys| realm_source(id, "Synthetic Realm", &content_url, &build_url, keys);
    let mut services = TestServices::default();
    services.transport.responses.insert(
        url.into(),
        realm(id.as_str(), (&fixture.content_key, &fixture.build_key)),
    );
    {
        let mut launcher = Launcher::open(&mut instance, false).unwrap();
        fixture.attach(&mut launcher);
        configure(&mut launcher, Settings::default());
        let mut model = Model::new(launcher, None, None);
        services.dispatch(&mut model, Action::AddRealm);
        services.dispatch(&mut model, Action::AddUrl(url.into()));
        services.dispatch(&mut model, Action::Confirm);
        services.wait_for(&mut model, ButtonState::Install);
        services.dispatch(&mut model, Action::PressButton);
        services.wait_for(&mut model, ButtonState::Play);
    }
    {
        // A different ID is an invalid refresh: the accepted file stays, and the error shows when it fails.
        let mut launcher = Launcher::open(&mut instance, false).unwrap();
        fixture.attach(&mut launcher);
        let (host, client) = realm_host();
        let mut model = Model::new(launcher, None, None).with_realm_refresh(client);
        services.initialize(&mut model);
        assert_eq!((model.view().dialog, model.view().notice), (None, None));
        host.answer(url, Ok(realm("different-id", (&rotated_content, &rotated_build))));
        services.finish_refresh(&mut model, &id);
        let view = model.view();
        assert!(view.dialog.is_none());
        assert_eq!(
            view.notice.as_deref(),
            Some("Synthetic Realm not refreshed · The downloaded realm file has a different realm ID.")
        );
        services.wait_for(&mut model, ButtonState::Play);
        assert_eq!(model.view().selected.as_ref(), Some(&id));
        assert_eq!(model.view().realms[0].name, "Synthetic Realm");
    }
    for (content, build, expected_warning_count) in [
        (&rotated_content, &fixture.build_key, 1),
        (&rotated_content, &rotated_build, 2),
        (&fixture.content_key, &rotated_build, 1),
    ] {
        let mut launcher = Launcher::open(&mut instance, false).unwrap();
        fixture.attach(&mut launcher);
        let (host, client) = realm_host();
        let mut model = Model::new(launcher, None, None).with_realm_refresh(client);
        let _ = fixture.builds.requests();
        services.initialize(&mut model);
        // Until the refresh arrives the realm waits, and nothing asks yet.
        assert!(model.view().dialog.is_none());
        assert_eq!(model.view().button.unwrap().state, ButtonState::Checking);
        host.answer(url, Ok(realm(id.as_str(), (content, build))));
        services.finish_refresh(&mut model, &id);
        let Some(Dialog::Trust {
            title,
            previous: Some(previous),
            proposed,
            warnings,
        }) = model.view().dialog
        else {
            panic!("expected trust dialog");
        };
        assert_eq!(title, "Accept changes to this realm?");
        assert_eq!(warnings.len(), expected_warning_count);
        assert_eq!(
            previous.content_fingerprints,
            [fixture.content_key.public_key().id().clone()]
        );
        assert_eq!(
            previous.build_fingerprints,
            [fixture.build_key.public_key().id().clone()]
        );
        assert_eq!(proposed.content_fingerprints, [content.public_key().id().clone()]);
        assert_eq!(proposed.build_fingerprints, [build.public_key().id().clone()]);
        assert_eq!(
            warnings
                .iter()
                .any(|w| w.contains("previously trusted content keys")),
            content.public_key() != fixture.content_key.public_key()
        );
        assert_eq!(
            warnings.iter().any(|w| w.contains("signing keys changed")),
            build.public_key() != fixture.build_key.public_key()
        );
        assert!(fixture.builds.requests().is_empty());
        if content.public_key() == fixture.content_key.public_key() {
            fixture.builds.stop();
            services.dispatch(&mut model, Action::Confirm);
            let unavailable = services
                .wait_for(&mut model, ButtonState::Unavailable)
                .button
                .unwrap();
            assert!(unavailable.detail.unwrap().contains("trusted build key"));
        } else {
            services.dispatch(&mut model, Action::Dismiss);
            services.wait_for(&mut model, ButtonState::Play);
        }
    }
}

/// A realm file URL the player added; LCH-011 refreshes it at each start.
const LISTED: &str = "https://operator.example/listed.csrealm";

/// Accept `bytes` as realm file `url`, as if the player had pasted the URL.
fn accept_url(launcher: &mut Launcher<'_>, url: &str, bytes: Vec<u8>) {
    let mut transport = Transport::default();
    transport.responses.insert(url.into(), bytes);
    let change = launcher
        .propose_realm(RealmInput::Url(url), &mut transport)
        .unwrap();
    launcher.accept_realm(change).unwrap();
}

/// The fixture's own realm file.
fn fixture_realm(fixture: &Fixture) -> Vec<u8> {
    fs::read(fixture.realm_file(Some(&fixture.build_key.public_key()))).unwrap()
}

/// `bytes` with the realm's name changed: new content under the same ID and keys.
fn renamed(bytes: Vec<u8>, from: &str, to: &str) -> Vec<u8> {
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.contains(&format!("name = \"{from}\"")));
    text.replace(&format!("name = \"{from}\""), &format!("name = \"{to}\""))
        .into_bytes()
}

fn accepted_file(fixture: &Fixture, id: &RealmId) -> Vec<u8> {
    fs::read(fixture.files.accepted_realm(id).unwrap()).unwrap()
}

/// The fixture's realm, sourced from [`LISTED`] and installed, ready to play.
fn listed_and_installed(fixture: &Fixture, instance: &mut cs_launcher::instance::PrimaryInstance) {
    let mut launcher = Launcher::open(instance, false).unwrap();
    fixture.attach(&mut launcher);
    accept_url(&mut launcher, LISTED, fixture_realm(fixture));
    fixture.run(&mut launcher).unwrap();
}

#[test]
fn t_lch_02_start_refresh_runs_in_the_background_and_its_realm_waits() {
    let fixture = Fixture::new();
    prepare(&fixture);
    let crescent: RealmId = "crescent".parse().unwrap();
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    configure(&mut launcher, Settings::default());
    accept_url(&mut launcher, LISTED, built_in_realm(&fixture));
    let accepted = accepted_file(&fixture, &crescent);
    let (host, client) = realm_host();
    let mut model = Model::new(launcher, None, None).with_realm_refresh(client);
    let mut services = TestServices::default();
    services.initialize(&mut model);

    // The model is usable before the refresh arrives, with the accepted files.
    let view = model.view();
    assert_eq!(listed(&view), ["test-realm", "crescent"]);
    assert_eq!(view.selected.as_ref(), Some(&fixture.id));
    assert_eq!((view.dialog, view.notice), (None, None));
    services.dispatch(&mut model, Action::AddRealm);
    assert!(matches!(model.view().dialog, Some(Dialog::Add { .. })));
    services.dispatch(&mut model, Action::Dismiss);

    // The refreshing realm waits: Checking, disabled, saying why; pressing does nothing,
    // and neither its update check nor its file verification starts.
    services.dispatch(&mut model, Action::Select(crescent.clone()));
    let waiting = model.view().button.unwrap();
    assert_eq!(waiting.state, ButtonState::Checking);
    assert!(!waiting.state.enabled());
    assert_eq!(waiting.detail.as_deref(), Some("Checking the realm file…"));
    services.dispatch(&mut model, Action::PressButton);
    model.poll(&mut services.services());
    model.wait_for_update();
    assert_eq!(model.view().button.unwrap(), waiting);
    assert_eq!(model.take_window_action(), None);
    services.dispatch(&mut model, Action::Settings);
    assert!(matches!(
        model.view().dialog,
        Some(Dialog::Settings {
            realm_idle: false,
            ..
        })
    ));
    services.dispatch(&mut model, Action::VerifyFiles);
    services.dispatch(&mut model, Action::Dismiss);
    assert_eq!(model.view().button.unwrap(), waiting);

    // Another realm works meanwhile: it installs and plays.
    services.dispatch(&mut model, Action::Select(fixture.id.clone()));
    services.wait_for(&mut model, ButtonState::Install);
    services.dispatch(&mut model, Action::PressButton);
    services.wait_for(&mut model, ButtonState::Play);

    // The refresh arrives with changed content under the same ID and keys: applied
    // silently, the label kept; the other realm is untouched.
    let changed = renamed(built_in_realm(&fixture), "Crescent", "Crescent Renamed");
    host.answer(LISTED, Ok(changed.clone()));
    services.finish_refresh(&mut model, &crescent);
    host.wait_released();
    assert_ne!(changed, accepted);
    assert_eq!(accepted_file(&fixture, &crescent), changed);
    let view = model.view();
    assert_eq!((view.dialog, view.notice), (None, None));
    assert_eq!(
        view.realms
            .iter()
            .map(|row| row.name.as_str())
            .collect::<Vec<_>>(),
        ["Synthetic Realm", "Crescent"]
    );
    assert_eq!(view.button.unwrap().state, ButtonState::Play);

    // It no longer waits: selecting it runs its update check.
    services.dispatch(&mut model, Action::Select(crescent.clone()));
    let checking = model.view().button.unwrap();
    assert_eq!(checking.state, ButtonState::Checking);
    assert_eq!(
        checking.detail.as_deref(),
        Some("Checking the release and client build…")
    );
    model.wait_for_update();
    assert_ne!(model.view().button.unwrap().state, ButtonState::Checking);
    assert_eq!(host.requests(), [LISTED]);
}

#[test]
fn t_lch_02_start_refresh_arriving_selected_runs_the_waiting_check_or_asks() {
    let fixture = Fixture::new();
    prepare(&fixture);
    let mut instance = fixture.instance();
    listed_and_installed(&fixture, &mut instance);
    let accepted = accepted_file(&fixture, &fixture.id);
    let rotated_build = SecretKey::generate().unwrap();
    let mut services = TestServices::default();
    {
        // Unchanged: the selected realm's waiting update check runs when the refresh arrives.
        let launcher = fixture.open(&mut instance);
        let (host, client) = realm_host();
        let mut model = Model::new(launcher, None, None).with_realm_refresh(client);
        services.initialize(&mut model);
        assert_eq!(
            model.view().button.unwrap().detail.as_deref(),
            Some("Checking the realm file…")
        );
        host.answer(LISTED, Ok(fixture_realm(&fixture)));
        services.finish_refresh(&mut model, &fixture.id);
        services.wait_for(&mut model, ButtonState::Play);
        assert_eq!(model.view().notice, None);
    }
    {
        // A changed build key asks, after the dialog the player has open; the realm waits for the answer.
        let launcher = fixture.open(&mut instance);
        let (host, client) = realm_host();
        let mut model = Model::new(launcher, None, None).with_realm_refresh(client);
        services.initialize(&mut model);
        services.dispatch(&mut model, Action::Settings);
        let changed = fs::read_to_string(fixture.realm_file(Some(&rotated_build.public_key())))
            .unwrap()
            .into_bytes();
        host.answer(LISTED, Ok(changed));
        services.finish_refresh(&mut model, &fixture.id);
        assert!(matches!(model.view().dialog, Some(Dialog::Settings { .. })));
        services.dispatch(&mut model, Action::Dismiss);
        let Some(Dialog::Trust { title, warnings, .. }) = model.view().dialog else {
            panic!("expected the refresh's confirmation");
        };
        assert_eq!(title, "Accept changes to this realm?");
        assert_eq!(warnings.len(), 1);
        model.wait_for_update();
        assert_eq!(model.view().button.unwrap().state, ButtonState::Checking);
        // Declining keeps the accepted file, and the realm plays.
        services.dispatch(&mut model, Action::Dismiss);
        services.wait_for(&mut model, ButtonState::Play);
        assert_eq!(accepted_file(&fixture, &fixture.id), accepted);
    }
}

#[test]
fn t_lch_02_failed_start_refresh_shows_the_error_keeps_the_file_and_play_is_allowed() {
    let fixture = Fixture::new();
    prepare(&fixture);
    let mut instance = fixture.instance();
    listed_and_installed(&fixture, &mut instance);
    let accepted = accepted_file(&fixture, &fixture.id);
    let launcher = fixture.open(&mut instance);
    let (host, client) = realm_host();
    let mut model = Model::new(launcher, None, None).with_realm_refresh(client);
    let mut services = TestServices::default();
    services.initialize(&mut model);
    // Play waits for the refresh, with no error line yet.
    assert_eq!(model.view().notice, None);
    services.dispatch(&mut model, Action::PressButton);
    assert_eq!(model.take_window_action(), None);
    assert_eq!(model.view().button.unwrap().state, ButtonState::Checking);

    host.answer(LISTED, Err(io::ErrorKind::TimedOut.into()));
    services.finish_refresh(&mut model, &fixture.id);
    let view = model.view();
    assert_eq!(
        view.notice.as_deref(),
        Some("Synthetic Realm not refreshed · timed out")
    );
    assert_eq!(view.dialog, None);
    assert_eq!(accepted_file(&fixture, &fixture.id), accepted);
    services.wait_for(&mut model, ButtonState::Play);
    services.dispatch(&mut model, Action::PressButton);
    assert_eq!(model.take_window_action(), Some(WindowAction::Minimise));
    assert_eq!(model.view().button.unwrap().state, ButtonState::Running);
    services.client.exit(exit_status(0));
    services.wait_for(&mut model, ButtonState::Play);
}

#[test]
fn t_lch_02_closing_the_window_drops_start_refreshes() {
    let fixture = Fixture::new();
    prepare(&fixture);
    let mut instance = fixture.instance();
    listed_and_installed(&fixture, &mut instance);
    let accepted = accepted_file(&fixture, &fixture.id);
    let settings = fs::read(fixture.files.settings()).unwrap();
    let launcher = fixture.open(&mut instance);
    let (host, client) = realm_host();
    let mut model = Model::new(launcher, None, None).with_realm_refresh(client);
    let mut services = TestServices::default();
    services.initialize(&mut model);
    services.dispatch(&mut model, Action::CloseWindow);
    assert_eq!(model.take_window_action(), Some(WindowAction::Close));
    assert!(model.should_exit());
    // The refresh finishes after shutdown began; its result is never read.
    let changed = renamed(fixture_realm(&fixture), "Synthetic Realm", "Changed");
    host.answer(LISTED, Ok(changed));
    host.wait_released();
    model.poll(&mut services.services());
    model.wait_for_refreshes(&mut services.services());
    assert_eq!(model.view().notice, None);
    assert_eq!(accepted_file(&fixture, &fixture.id), accepted);
    assert_eq!(fs::read(fixture.files.settings()).unwrap(), settings);
    assert_eq!(host.requests(), [LISTED]);
}

#[test]
fn t_lch_02_built_in_fetch_and_start_refresh_both_finishing_write_one_consistent_launcher_toml() {
    for refresh_first in [true, false] {
        let fixture = Fixture::new();
        prepare(&fixture);
        let crescent: RealmId = "crescent".parse().unwrap();
        let mut instance = fixture.instance();
        listed_and_installed(&fixture, &mut instance);
        let mut launcher = fixture.open(&mut instance);
        launcher.rename(&fixture.id, "My label".into()).unwrap();
        let (host, client) = realm_host();
        let mut model = Model::new(launcher, None, None)
            .with_realm_refresh(client.clone())
            .with_default_realm(Some(BUILT_IN), client);
        let mut services = TestServices::default();
        services.initialize(&mut model);
        let changed = renamed(fixture_realm(&fixture), "Synthetic Realm", "Changed");
        host.answer(LISTED, Ok(changed.clone()));
        host.answer(BUILT_IN, Ok(built_in_realm(&fixture)));
        host.wait_released();
        // Both fetches are done; the model's thread applies one finish step after the other.
        if refresh_first {
            services.finish_refresh(&mut model, &fixture.id);
            services.finish_default_realm(&mut model);
        } else {
            services.finish_default_realm(&mut model);
            services.finish_refresh(&mut model, &fixture.id);
        }
        let view = model.view();
        assert_eq!(listed(&view), ["test-realm", "crescent"], "{refresh_first}");
        assert_eq!((view.dialog, view.notice), (None, None));
        drop(model);

        let read = SettingsDocument::parse(&fs::read(fixture.files.settings()).unwrap()).unwrap();
        let realms: Vec<_> = read
            .document
            .realms()
            .iter()
            .map(|record| {
                (
                    record.id.as_str().to_owned(),
                    record.label.clone(),
                    record.source.as_ref().map(ToString::to_string),
                )
            })
            .collect();
        assert_eq!(
            realms,
            [
                ("test-realm".into(), "My label".into(), Some(LISTED.into())),
                ("crescent".into(), "Crescent".into(), Some(BUILT_IN.into())),
            ]
        );
        assert_eq!(added(&fixture), [BUILT_IN]);
        assert_eq!(accepted_file(&fixture, &fixture.id), changed);
        assert_eq!(accepted_file(&fixture, &crescent), built_in_realm(&fixture));
        // A later start reads it back the same way.
        let launcher = fixture.open(&mut instance);
        assert_eq!(launcher.realms().len(), 2);
        assert_eq!(launcher.accepted_realm(&fixture.id).unwrap().name(), "Changed");
    }
}

#[test]
fn lch_012_realm_edits_persist_and_removal_confirms_cache_deletion() {
    let fixture = Fixture::new();
    prepare(&fixture);
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    configure(&mut launcher, Settings::default());
    let second: RealmId = "second-realm".parse().unwrap();
    let path = fixture.folder.path().join("second.csrealm");
    fs::write(
        &path,
        realm_source(
            second.as_str(),
            "Second",
            &fixture.content.url(),
            &fixture.builds.url(),
            (&fixture.content_key, &fixture.build_key),
        ),
    )
    .unwrap();
    let mut services = TestServices::default();
    let mut model = Model::new(launcher, None, None);
    services.initialize(&mut model);
    services.dispatch(&mut model, Action::Open(OpenRequest::File(path)));
    services.dispatch(&mut model, Action::Confirm);
    assert_eq!(model.view().selected.as_ref(), Some(&second));
    services.dispatch(&mut model, Action::Rename);
    assert!(matches!(model.view().dialog, Some(Dialog::Rename { label }) if label == "Second"));
    services.dispatch(&mut model, Action::SaveName(" ".into()));
    assert_eq!(
        model.view().notice.as_deref(),
        Some("Enter a name for this realm.")
    );
    services.dispatch(&mut model, Action::SaveName("Local label".into()));
    assert_eq!(model.view().name.as_deref(), Some("Local label"));
    services.dispatch(&mut model, Action::MoveUp);
    assert_eq!(model.view().realms[0].id, second);
    services.dispatch(&mut model, Action::MoveDown);
    assert_eq!(model.view().realms[1].id, second);
    services.dispatch(&mut model, Action::MoveUp);
    let saved = SettingsDocument::parse(&fs::read(fixture.files.settings()).unwrap())
        .unwrap()
        .document;
    assert_eq!(saved.realms()[0].label, "Local label");

    let cache = fixture.files.realm_cache(&second).unwrap();
    fs::create_dir_all(cache.root()).unwrap();
    fs::write(cache.root().join("test"), b"cache").unwrap();
    services.dispatch(&mut model, Action::Remove);
    assert!(
        matches!(model.view().dialog, Some(Dialog::Remove { prompt, label }) if prompt == "Remove this realm and delete its cached content?" && label == "Local label")
    );
    services.dispatch(&mut model, Action::Dismiss);
    assert!(cache.root().is_dir());
    services.dispatch(&mut model, Action::Remove);
    services.dispatch(&mut model, Action::Confirm);
    assert!(!cache.root().exists());
    let saved = SettingsDocument::parse(&fs::read(fixture.files.settings()).unwrap())
        .unwrap()
        .document;
    assert!(saved.realms().iter().all(|record| record.id != second));
    assert_eq!(model.view().selected.as_ref(), Some(&fixture.id));
}

#[test]
fn lch_043_news_on_selection_preserves_order_and_opens_realm_link() {
    let fixture = Fixture::new();
    prepare(&fixture);
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    configure(&mut launcher, Settings::default());
    let mut model = Model::new(launcher, None, None);
    let mut services = TestServices::default();
    let url = format!("{}news.json", fixture.content.url());
    services.transport.responses.insert(url.clone(), br#"{"format":1,"items":[{"date":"2024-01-01","title":"First"},{"date":"2025-01-01","title":"Second","body":"a\nb","url":"https://realm.test/article#latest"}]}"#.to_vec());
    services.initialize(&mut model);
    assert_eq!(services.transport.gets.as_slice(), std::slice::from_ref(&url));
    let view = model.view();
    assert_eq!(view.news[0].title, "First");
    assert_eq!(view.news[1].title, "Second");
    assert_eq!(view.news[1].body.as_deref(), Some("a\nb"));
    services.dispatch(&mut model, Action::OpenNews(0));
    services.dispatch(&mut model, Action::OpenNews(1));
    assert_eq!(services.platform.links, ["https://realm.test/article#latest"]);
    services.transport.responses.remove(&url);
    services.dispatch(&mut model, Action::Select(fixture.id.clone()));
    assert_eq!(services.transport.gets, [url.clone(), url]);
    assert_eq!(model.view().news, view.news);
}

#[test]
fn lch_042_settings_verify_and_confirm_release_history_reset() {
    let fixture = Fixture::new();
    prepare(&fixture);
    fixture.content(2, VERSIONS, &[texture("old.dds", b"old")]);
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    configure(&mut launcher, Settings::default());
    fixture.run(&mut launcher).unwrap();
    let host = Url::parse("https://build.test/").unwrap();
    let mut model = Model::new(launcher, Some("sr-Latn".into()), Some(host.clone()));
    let mut services = TestServices::default();
    services.initialize(&mut model);
    services.wait_for(&mut model, ButtonState::Play);
    services.dispatch(&mut model, Action::Settings);
    let Some(Dialog::Settings {
        mut draft,
        version,
        build_host,
        realm_idle,
    }) = model.view().dialog
    else {
        panic!("expected settings");
    };
    assert!(realm_idle);
    assert!(version.contains(env!("CARGO_PKG_VERSION")));
    assert_eq!(build_host.as_deref(), Some(host.as_str()));
    services.dispatch(&mut model, Action::OpenLogs);
    assert_eq!(services.platform.logs, [fixture.files.platform().logs()]);
    draft.bandwidth_kib = 500_000;
    draft.connections = 11;
    draft.download_retry_s = 0.5;
    draft.on_play = OnPlay::Close;
    draft.language = "en".into();
    services.dispatch(&mut model, Action::SaveSettings(draft.clone()));
    assert_eq!(model.view().language, "en");
    assert_eq!(
        SettingsDocument::parse(&fs::read(fixture.files.settings()).unwrap())
            .unwrap()
            .document
            .settings,
        draft
    );

    services.dispatch(&mut model, Action::Settings);
    services.dispatch(&mut model, Action::VerifyFiles);
    services.wait_for(&mut model, ButtonState::Play);
    assert_eq!(model.view().notice.as_deref(), Some("Realm files verified."));

    fixture.content(1, VERSIONS, &[texture("new.dds", b"new")]);
    services.dispatch(&mut model, Action::Select(fixture.id.clone()));
    let unavailable = services
        .wait_for(&mut model, ButtonState::Unavailable)
        .button
        .unwrap();
    assert_eq!(
        unavailable.detail.as_deref(),
        Some("Release 1 is older than accepted release 2.")
    );
    services.dispatch(&mut model, Action::Settings);
    services.dispatch(&mut model, Action::ResetHistory);
    assert!(
        matches!(model.view().dialog, Some(Dialog::ResetHistory { prompt }) if prompt.contains("Synthetic Realm"))
    );
    services.dispatch(&mut model, Action::Dismiss);
    assert!(
        fs::read_to_string(fixture.cache().current())
            .unwrap()
            .starts_with("live 2")
    );
    services.dispatch(&mut model, Action::Settings);
    services.dispatch(&mut model, Action::ResetHistory);
    services.dispatch(&mut model, Action::Confirm);
    services.wait_for(&mut model, ButtonState::Play);
    assert!(
        fs::read_to_string(fixture.cache().current())
            .unwrap()
            .starts_with("live 1")
    );
}

#[test]
fn lch_032_crash_report_can_send_or_save_with_seen_marker() {
    for post_status in [None, Some(204), Some(503)] {
        let fixture = Fixture::new();
        prepare(&fixture);
        let mut instance = fixture.instance();
        let host = fixture.builds.url();
        let build_key = fixture.build_key.public_key();
        let keys = format!("[{}]", key_toml(&build_key));
        let default = BuildHost::from_toml(&host, &keys, false).unwrap();
        let mut launcher = Launcher::open_with_build_host(&mut instance, false, Some(default)).unwrap();
        fixture.attach(&mut launcher);
        configure(
            &mut launcher,
            Settings {
                on_play: OnPlay::Close,
                ..Settings::default()
            },
        );
        let path = fixture.realm_file(None);
        let source = fs::read(&path).unwrap();
        let crash_url = post_status.map(|_| "https://realm.test/crash");
        let source = if let Some(url) = crash_url {
            [
                format!("# Keep this comment\ncrash_url = \"{url}\"\n").as_bytes(),
                &source,
            ]
            .concat()
        } else {
            source
        };
        fs::write(&path, &source).unwrap();
        let mut model = Model::new(launcher, None, None);
        let mut services = TestServices::default();
        services.transport.post_status = post_status;
        services.dispatch(&mut model, Action::Open(OpenRequest::File(path)));
        let Some(Dialog::Trust { proposed, .. }) = model.view().dialog else {
            panic!("expected effective build trust in the confirmation");
        };
        assert_eq!(proposed.build_host.as_str(), host);
        assert_eq!(proposed.build_fingerprints, [build_key.id().clone()]);
        services.dispatch(&mut model, Action::Confirm);
        let accepted = fixture.files.accepted_realm(&fixture.id).unwrap();
        assert_eq!(fs::read(&accepted).unwrap(), source);
        let realm = Realm::read(accepted, false).unwrap();
        assert_eq!(realm.id(), &fixture.id);
        assert!(realm.build_host().is_none());
        assert_eq!(realm.crash_url().map(Url::as_str), crash_url);
        services.wait_for(&mut model, ButtonState::Install);
        services.dispatch(&mut model, Action::PressButton);
        services.wait_for(&mut model, ButtonState::Play);
        services.dispatch(&mut model, Action::PressButton);
        assert_eq!(model.take_window_action(), Some(WindowAction::Close));
        assert!(!model.should_exit());
        assert_eq!(model.view().button.unwrap().state, ButtonState::Running);

        let head = start(fixture.files.clone(), &OpenRequest::Focus).unwrap();
        assert!(matches!(head, Start::Forwarded));
        services.clock.advance(Duration::from_secs(1));
        model.poll(&mut services.services());
        assert_eq!(model.take_window_action(), Some(WindowAction::Show));
        assert_eq!(model.view().button.unwrap().state, ButtonState::Running);
        services.dispatch(&mut model, Action::CloseWindow);
        assert_eq!(model.take_window_action(), Some(WindowAction::Close));

        let logs = fixture.files.platform().logs();
        fs::create_dir_all(logs).unwrap();
        let report = logs.join("crash-20261203-123456.txt");
        let text = "A synthetic crash\nBacktrace goes here.\n";
        fs::write(&report, text).unwrap();
        services.client.exit(exit_status(101));
        model.poll(&mut services.services());
        assert_eq!(model.take_window_action(), Some(WindowAction::Show));
        assert!(report.with_extension("txt.seen").is_file());
        assert!(
            matches!(model.view().dialog, Some(Dialog::Crash { contents, can_send, error: None, .. }) if contents.as_ref() == text && can_send == post_status.is_some())
        );

        services.dispatch(&mut model, Action::SendCrash);
        match post_status {
            Some(204) => {
                assert_eq!(
                    services.transport.posts,
                    [("https://realm.test/crash".into(), text.as_bytes().to_vec())]
                );
                assert!(model.view().dialog.is_none());
                assert_eq!(model.view().notice.as_deref(), Some("Crash report sent."));
                continue;
            }
            Some(503) => {
                assert_eq!(services.transport.posts.len(), 3);
                assert_eq!(
                    services.transport.retry_delays,
                    [Duration::from_secs(1), Duration::from_secs(2)]
                );
                assert!(
                    matches!(model.view().dialog, Some(Dialog::Crash { can_send: false, error: Some(error), .. }) if error.contains("HTTP 503"))
                );
            }
            _ => assert!(services.transport.posts.is_empty()),
        }
        services.dispatch(
            &mut model,
            Action::SaveCrash(fixture.folder.path().join("missing/copy.txt")),
        );
        assert!(
            matches!(model.view().dialog, Some(Dialog::Crash { error: Some(error), .. }) if error.contains("Could not save"))
        );
        let destination = fixture.folder.path().join("copy.txt");
        services.dispatch(&mut model, Action::SaveCrash(destination.clone()));
        assert_eq!(fs::read_to_string(destination).unwrap(), text);
        assert!(model.view().dialog.is_none());
    }
}

#[test]
fn lch_021_progress_units_time_left_and_string_fallback() {
    let progress = Progress {
        phase: UpdatePhase::Downloading,
        paused: false,
        total_bytes: Some(16 * 1024 * 1024),
        completed_bytes: 4 * 1024 * 1024,
        bytes_per_second: 1280.0,
        time_left: Some(Duration::from_millis(61_500)),
    };
    assert_eq!(
        format_progress("fr", progress),
        "4.0 MiB / 16.0 MiB · 1.2 KiB/s · 1m 2s left"
    );
    assert_eq!(
        format_progress(
            "en",
            Progress {
                time_left: None,
                paused: true,
                total_bytes: None,
                bytes_per_second: 0.0,
                ..progress
            }
        ),
        "4.0 MiB / — · 0 B/s · — left"
    );
    assert_eq!(strings::get("ru-RU", "launcher.button.pause"), Some("Pause"));
    assert_eq!(
        strings::message(
            "en",
            "launcher.update.error",
            &[("step", "Client {reason}"), ("reason", "HTTP 404")]
        ),
        "Client {reason} update stopped · HTTP 404"
    );
}

/// LCH-002A: the official build's `CS_DEFAULT_REALM`.
const BUILT_IN: &str = "https://content.crescentsiege.com/crescent.csrealm";

/// The fixture's realm file under another ID, so it sits beside the fixture's own realm.
fn built_in_realm(fixture: &Fixture) -> Vec<u8> {
    fs::read_to_string(fixture.realm_file(Some(&fixture.build_key.public_key())))
        .unwrap()
        .replace("id = \"test-realm\"", "id = \"crescent\"")
        .replace("Synthetic Realm", "Crescent")
        .into_bytes()
}

/// A realm file host for the model's background fetches: the built-in
/// realm's (Q-1664) and LCH-011's start-up refreshes (Q-1665). Each GET waits
/// until the test answers its URL, so a test sees the model before and after
/// each fetch finishes without waiting on the clock. Requests may arrive in
/// any order, one per fetch thread.
struct RealmHost {
    requests: mpsc::Receiver<Request>,
    // Requests received but not answered yet.
    waiting: RefCell<Vec<Request>>,
    seen: RefCell<Vec<String>>,
    released: mpsc::Receiver<()>,
}

type Request = (String, mpsc::Sender<io::Result<Vec<u8>>>);

/// The fetch threads' end of [`RealmHost`]; each thread gets its own clone.
#[derive(Clone)]
struct RealmClient {
    requests: mpsc::Sender<Request>,
    // Dropped with the last clone, when the fetch threads end or the model drops them unused.
    _released: mpsc::Sender<()>,
}

fn realm_host() -> (RealmHost, RealmClient) {
    let (request, requests) = mpsc::channel();
    let (release, released) = mpsc::channel();
    (
        RealmHost {
            requests,
            waiting: RefCell::default(),
            seen: RefCell::default(),
            released,
        },
        RealmClient {
            requests: request,
            _released: release,
        },
    )
}

impl HttpClient for RealmClient {
    fn get(&mut self, request: FetchRequest<'_>) -> io::Result<FetchResponse> {
        let (answer, answered) = mpsc::channel();
        self.requests
            .send((request.url.to_string(), answer))
            .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?;
        answered
            .recv()
            .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
            .map(FetchResponse::Body)
    }
}

impl RealmHost {
    fn receive(&self, request: Request) {
        self.seen.borrow_mut().push(request.0.clone());
        self.waiting.borrow_mut().push(request);
    }

    /// Answer the first request for `url`, waiting for it to arrive.
    #[track_caller]
    fn answer(&self, url: &str, response: io::Result<Vec<u8>>) {
        loop {
            let found = {
                let mut waiting = self.waiting.borrow_mut();
                waiting
                    .iter()
                    .position(|(requested, _)| requested == url)
                    .map(|index| waiting.remove(index))
            };
            if let Some((_, answer)) = found {
                // The model may have dropped the fetch already.
                let _ = answer.send(response);
                return;
            }
            let request = self
                .requests
                .recv()
                .unwrap_or_else(|_| panic!("nothing fetched {url}"));
            self.receive(request);
        }
    }

    /// The URLs fetched so far, in the order they arrived.
    fn requests(&self) -> Vec<String> {
        while let Ok(request) = self.requests.try_recv() {
            self.receive(request);
        }
        self.seen.borrow().clone()
    }

    /// Wait until the model and its fetch threads have dropped every client.
    #[track_caller]
    fn wait_released(&self) {
        assert_eq!(self.released.recv(), Err(mpsc::RecvError));
    }
}

impl TestServices {
    fn finish_default_realm(&mut self, model: &mut Model<'_>) {
        model.wait_for_default_realm(&mut self.services());
    }

    fn finish_refresh(&mut self, model: &mut Model<'_>, id: &RealmId) {
        model.wait_for_refresh(id, &mut self.services());
    }
}

/// The built-in realm URLs `launcher.toml` records as added.
fn added(fixture: &Fixture) -> Vec<String> {
    let Ok(bytes) = fs::read(fixture.files.settings()) else {
        return Vec::new();
    };
    let read = SettingsDocument::parse(&bytes).unwrap();
    read.document
        .default_realms_added()
        .iter()
        .map(ToString::to_string)
        .collect()
}

fn listed(view: &View) -> Vec<&str> {
    view.realms.iter().map(|row| row.id.as_str()).collect()
}

#[test]
fn t_lch_01_first_start_lists_and_selects_the_built_in_realm_without_a_dialog() {
    let fixture = Fixture::new();
    prepare(&fixture);
    let crescent: RealmId = "crescent".parse().unwrap();
    let mut services = TestServices::default();
    let mut instance = fixture.instance();
    {
        // The player already has a realm; the built-in one is still selected on this start.
        let launcher = fixture.open(&mut instance);
        let (host, fetch) = realm_host();
        let mut model = Model::new(launcher, None, None)
            .with_realm_refresh(fetch.clone())
            .with_default_realm(Some(BUILT_IN), fetch);
        services.initialize(&mut model);
        // Q-1664: the start does not wait for the fetch.
        let view = model.view();
        assert_eq!(listed(&view), ["test-realm"]);
        assert_eq!((view.dialog, view.notice), (None, None));
        assert_eq!(view.selected.as_ref(), Some(&fixture.id));
        assert!(added(&fixture).is_empty());
        model.poll(&mut services.services());
        assert_eq!(listed(&model.view()), ["test-realm"]);

        host.answer(BUILT_IN, Ok(built_in_realm(&fixture)));
        services.finish_default_realm(&mut model);
        let view = model.view();
        assert_eq!(view.dialog, None);
        assert_eq!(view.notice, None);
        assert_eq!(view.selected.as_ref(), Some(&crescent));
        assert_eq!(view.name.as_deref(), Some("Crescent"));
        assert_eq!(listed(&view), ["test-realm", "crescent"]);
        // The selected realm is checked (the fixture's release is signed for its own ID).
        assert_eq!(
            view.button.map(|button| button.state),
            Some(ButtonState::Checking)
        );
        assert_eq!(added(&fixture), [BUILT_IN]);
        // The start that adds it does not refresh it (LCH-002A, LCH-011).
        host.wait_released();
        assert_eq!(host.requests(), [BUILT_IN]);
    }
    {
        // Later starts keep the list and select as usual; only LCH-011's refresh reads the URL.
        let launcher = fixture.open(&mut instance);
        let (host, fetch) = realm_host();
        let mut model = Model::new(launcher, None, None)
            .with_realm_refresh(fetch.clone())
            .with_default_realm(Some(BUILT_IN), fetch);
        services.initialize(&mut model);
        let view = model.view();
        assert_eq!(view.dialog, None);
        assert_eq!(view.selected.as_ref(), Some(&fixture.id));
        assert_eq!(view.realms.len(), 2);
        host.answer(BUILT_IN, Ok(built_in_realm(&fixture)));
        services.finish_refresh(&mut model, &crescent);
        host.wait_released();
        assert_eq!(host.requests(), [BUILT_IN]);
        assert_eq!(model.view().notice, None);
        services.dispatch(&mut model, Action::Select(crescent.clone()));
        services.dispatch(&mut model, Action::Remove);
        services.dispatch(&mut model, Action::Confirm);
        assert_eq!(model.view().realms.len(), 1);
    }
    {
        // Removed, it stays removed: no fetch, no refresh, no dialog, no notice.
        let launcher = fixture.open(&mut instance);
        let (host, fetch) = realm_host();
        let mut model = Model::new(launcher, None, None)
            .with_realm_refresh(fetch.clone())
            .with_default_realm(Some(BUILT_IN), fetch);
        services.initialize(&mut model);
        host.wait_released();
        assert!(host.requests().is_empty());
        let view = model.view();
        assert_eq!(listed(&view), ["test-realm"]);
        assert_eq!((view.dialog, view.notice), (None, None));
    }
}

#[test]
fn t_lch_01_the_window_is_usable_before_the_built_in_realm_arrives() {
    let fixture = Fixture::new();
    prepare(&fixture);
    let mut instance = fixture.instance();
    let mut launcher = Launcher::open(&mut instance, false).unwrap();
    fixture.attach(&mut launcher);
    let (host, fetch) = realm_host();
    let mut model = Model::new(launcher, None, None).with_default_realm(Some(BUILT_IN), fetch);
    let mut services = TestServices::default();
    services.initialize(&mut model);
    // A first start with the fetch outstanding: an empty list, no error line, and the window answers.
    let view = model.view();
    assert!(view.realms.is_empty());
    assert_eq!(
        (view.selected, view.button, view.dialog, view.notice),
        (None, None, None, None)
    );
    services.dispatch(&mut model, Action::Settings);
    assert!(matches!(model.view().dialog, Some(Dialog::Settings { .. })));
    services.dispatch(&mut model, Action::Dismiss);
    services.dispatch(&mut model, Action::AddRealm);
    assert!(matches!(model.view().dialog, Some(Dialog::Add { .. })));
    services.dispatch(&mut model, Action::Dismiss);
    model.poll(&mut services.services());
    assert!(model.view().realms.is_empty());
    assert!(added(&fixture).is_empty());

    // The player acted, but nothing was selected: the arriving realm is.
    host.answer(BUILT_IN, Ok(built_in_realm(&fixture)));
    services.finish_default_realm(&mut model);
    let view = model.view();
    assert_eq!(listed(&view), ["crescent"]);
    assert_eq!(
        view.selected.map(|id| id.to_string()).as_deref(),
        Some("crescent")
    );
    assert_eq!((view.dialog, view.notice), (None, None));
    assert_eq!(added(&fixture), [BUILT_IN]);
}

#[test]
fn t_lch_01_failed_built_in_realm_fetch_shows_the_error_line_and_the_launcher_carries_on() {
    let fixture = Fixture::new();
    prepare(&fixture);
    let mut services = TestServices::default();
    let mut instance = fixture.instance();
    let mut fetches = 0;
    {
        // Nothing answers the built-in URL: one error line, when the fetch fails, and the player's realm works.
        let launcher = fixture.open(&mut instance);
        let (host, fetch) = realm_host();
        let mut model = Model::new(launcher, None, None).with_default_realm(Some(BUILT_IN), fetch);
        services.initialize(&mut model);
        assert_eq!(model.view().notice, None);
        host.answer(BUILT_IN, Err(io::ErrorKind::TimedOut.into()));
        services.finish_default_realm(&mut model);
        let view = model.view();
        assert_eq!(view.dialog, None);
        assert_eq!(
            view.notice.as_deref(),
            Some("Built-in realm not added · timed out")
        );
        assert_eq!(view.selected.as_ref(), Some(&fixture.id));
        assert_eq!(view.realms.len(), 1);
        assert!(added(&fixture).is_empty());
        services.wait_for(&mut model, ButtonState::Install);
        fetches += host.requests().len();
    }
    {
        // An invalid file is refused the same way and names the refusal.
        let launcher = fixture.open(&mut instance);
        let (host, fetch) = realm_host();
        let mut model = Model::new(launcher, None, None).with_default_realm(Some(BUILT_IN), fetch);
        services.initialize(&mut model);
        assert_eq!(model.view().notice, None);
        host.answer(BUILT_IN, Ok(b"id = \"crescent\"\n".to_vec()));
        services.finish_default_realm(&mut model);
        assert_eq!(
            model.view().notice.as_deref(),
            Some("Built-in realm not added · The realm file is invalid.")
        );
        assert_eq!(model.view().realms.len(), 1);
        assert!(added(&fixture).is_empty());
        fetches += host.requests().len();
    }
    {
        // The next start retries and adds it.
        let launcher = fixture.open(&mut instance);
        let (host, fetch) = realm_host();
        let mut model = Model::new(launcher, None, None).with_default_realm(Some(BUILT_IN), fetch);
        services.initialize(&mut model);
        host.answer(BUILT_IN, Ok(built_in_realm(&fixture)));
        services.finish_default_realm(&mut model);
        let view = model.view();
        assert_eq!((view.dialog, view.notice), (None, None));
        assert_eq!(
            view.selected.map(|id| id.to_string()).as_deref(),
            Some("crescent")
        );
        assert_eq!(view.realms.len(), 2);
        assert_eq!(added(&fixture), [BUILT_IN]);
        fetches += host.requests().len();
    }
    assert_eq!(fetches, 3);
    assert!(!services.transport.gets.iter().any(|url| url == BUILT_IN));
}

#[test]
fn t_lch_01_built_in_realm_arriving_after_the_player_acted_keeps_their_selection() {
    // The player chose a realm.
    {
        let fixture = Fixture::new();
        prepare(&fixture);
        let mut instance = fixture.instance();
        let launcher = fixture.open(&mut instance);
        let (host, fetch) = realm_host();
        let mut model = Model::new(launcher, None, None).with_default_realm(Some(BUILT_IN), fetch);
        let mut services = TestServices::default();
        services.initialize(&mut model);
        services.dispatch(&mut model, Action::Select(fixture.id.clone()));
        host.answer(BUILT_IN, Ok(built_in_realm(&fixture)));
        services.finish_default_realm(&mut model);
        let view = model.view();
        assert_eq!(listed(&view), ["test-realm", "crescent"]);
        assert_eq!(view.selected.as_ref(), Some(&fixture.id));
        assert_eq!((view.dialog, view.notice), (None, None));
        assert_eq!(added(&fixture), [BUILT_IN]);
        services.wait_for(&mut model, ButtonState::Install);
    }
    // The selected realm is updating: the update carries on.
    {
        let fixture = Fixture::new();
        prepare(&fixture);
        let content = fixture.content(1, VERSIONS, &[texture("map.dds", b"map")]);
        let blob = blob_path(content.assets["map.dds"]);
        let mut instance = fixture.instance();
        let launcher = fixture.open(&mut instance);
        let (host, fetch) = realm_host();
        let mut model = Model::new(launcher, None, None).with_default_realm(Some(BUILT_IN), fetch);
        let mut services = TestServices::default();
        services.initialize(&mut model);
        services.wait_for(&mut model, ButtonState::Install);
        let gate = Gate::default();
        fixture.content.behavior(&blob, Behavior::Gate(gate.response()));
        services.dispatch(&mut model, Action::PressButton);
        assert_eq!(model.view().button.unwrap().state, ButtonState::Pause);
        host.answer(BUILT_IN, Ok(built_in_realm(&fixture)));
        services.finish_default_realm(&mut model);
        let view = model.view();
        assert_eq!(listed(&view), ["test-realm", "crescent"]);
        assert_eq!(view.selected.as_ref(), Some(&fixture.id));
        assert_eq!(view.button.unwrap().state, ButtonState::Pause);
        assert_eq!(added(&fixture), [BUILT_IN]);
        gate.open();
        services.wait_for(&mut model, ButtonState::Play);
    }
    // The selected realm's client is running.
    {
        let fixture = Fixture::new();
        prepare(&fixture);
        let mut instance = fixture.instance();
        let mut launcher = fixture.open(&mut instance);
        fixture.run(&mut launcher).unwrap();
        let (host, fetch) = realm_host();
        let mut model = Model::new(launcher, None, None).with_default_realm(Some(BUILT_IN), fetch);
        let mut services = TestServices::default();
        services.initialize(&mut model);
        services.wait_for(&mut model, ButtonState::Play);
        services.dispatch(&mut model, Action::PressButton);
        assert_eq!(model.take_window_action(), Some(WindowAction::Minimise));
        host.answer(BUILT_IN, Ok(built_in_realm(&fixture)));
        services.finish_default_realm(&mut model);
        let view = model.view();
        assert_eq!(listed(&view), ["test-realm", "crescent"]);
        assert_eq!(view.selected.as_ref(), Some(&fixture.id));
        assert_eq!(view.button.unwrap().state, ButtonState::Running);
        assert_eq!(added(&fixture), [BUILT_IN]);
        services.client.exit(exit_status(0));
        services.wait_for(&mut model, ButtonState::Play);
    }
}

#[test]
fn t_lch_01_built_in_realm_added_by_its_link_first_is_recorded_as_added() {
    let fixture = Fixture::new();
    prepare(&fixture);
    let crescent: RealmId = "crescent".parse().unwrap();
    let mut services = TestServices::default();
    services
        .transport
        .responses
        .insert(BUILT_IN.into(), built_in_realm(&fixture));
    let mut instance = fixture.instance();
    let launcher = fixture.open(&mut instance);
    let (host, fetch) = realm_host();
    let mut model = Model::new(launcher, None, None).with_default_realm(Some(BUILT_IN), fetch);
    services.initialize(&mut model);
    services.dispatch(
        &mut model,
        Action::Open(OpenRequest::Link(
            "csrealm://content.crescentsiege.com/crescent".into(),
        )),
    );
    assert!(matches!(model.view().dialog, Some(Dialog::Trust { .. })));
    services.dispatch(&mut model, Action::Confirm);
    assert_eq!(listed(&model.view()), ["test-realm", "crescent"]);
    assert!(added(&fixture).is_empty());

    host.answer(BUILT_IN, Ok(built_in_realm(&fixture)));
    services.finish_default_realm(&mut model);
    let view = model.view();
    assert_eq!(listed(&view), ["test-realm", "crescent"]);
    assert_eq!(view.selected.as_ref(), Some(&crescent));
    assert_eq!((view.dialog, view.notice), (None, None));
    assert_eq!(added(&fixture), [BUILT_IN]);
    drop(model);

    // Recorded: the next start fetches nothing.
    let launcher = fixture.open(&mut instance);
    let (host, fetch) = realm_host();
    let mut model = Model::new(launcher, None, None).with_default_realm(Some(BUILT_IN), fetch);
    services.initialize(&mut model);
    host.wait_released();
    assert!(host.requests().is_empty());
    assert_eq!(model.view().realms.len(), 2);
}

#[test]
fn t_lch_01_closing_the_window_drops_the_built_in_realm_fetch() {
    let fixture = Fixture::new();
    prepare(&fixture);
    let mut services = TestServices::default();
    let mut instance = fixture.instance();
    let settings = fixture.files.settings();
    {
        let launcher = fixture.open(&mut instance);
        let (host, fetch) = realm_host();
        let mut model = Model::new(launcher, None, None).with_default_realm(Some(BUILT_IN), fetch);
        services.initialize(&mut model);
        let before = fs::read(&settings).unwrap();
        services.dispatch(&mut model, Action::CloseWindow);
        assert_eq!(model.take_window_action(), Some(WindowAction::Close));
        assert!(model.should_exit());
        // The fetch finishes after shutdown began; its result is never read.
        host.answer(BUILT_IN, Ok(built_in_realm(&fixture)));
        host.wait_released();
        model.poll(&mut services.services());
        services.finish_default_realm(&mut model);
        assert_eq!(listed(&model.view()), ["test-realm"]);
        assert_eq!(fs::read(&settings).unwrap(), before);
        assert_eq!(host.requests(), [BUILT_IN]);
    }
    {
        // Nothing was recorded, so the next start fetches it again.
        let launcher = fixture.open(&mut instance);
        let (host, fetch) = realm_host();
        let mut model = Model::new(launcher, None, None).with_default_realm(Some(BUILT_IN), fetch);
        services.initialize(&mut model);
        assert_eq!(listed(&model.view()), ["test-realm"]);
        host.answer(BUILT_IN, Ok(built_in_realm(&fixture)));
        services.finish_default_realm(&mut model);
        assert_eq!(listed(&model.view()), ["test-realm", "crescent"]);
        assert_eq!(added(&fixture), [BUILT_IN]);
        assert_eq!(host.requests(), [BUILT_IN]);
    }
}

#[test]
fn t_lch_01_without_a_built_in_realm_the_first_start_lists_nothing() {
    let fixture = Fixture::new();
    let mut instance = fixture.instance();
    let mut launcher = Launcher::open(&mut instance, false).unwrap();
    fixture.attach(&mut launcher);
    let (host, fetch) = realm_host();
    let mut model = Model::new(launcher, None, None).with_default_realm(None, fetch);
    let mut services = TestServices::default();
    services.initialize(&mut model);
    host.wait_released();
    assert!(host.requests().is_empty());
    let view = model.view();
    assert!(view.realms.is_empty());
    assert_eq!((view.selected, view.dialog, view.notice), (None, None, None));
    assert!(services.transport.gets.is_empty());
}
