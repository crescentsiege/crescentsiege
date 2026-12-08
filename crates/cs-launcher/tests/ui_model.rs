#![allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::panic)]
//! The launcher's view model against in-memory hosts, a stepped clock and
//! doubles for realm fetches, crash posts, platform actions and the client
//! process (TST-007).

#[allow(dead_code)]
#[path = "unit_support/mod.rs"]
mod support;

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
use cs_launcher::realms::{FetchRequest, FetchResponse, HttpClient, Launcher};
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
    services.transport.responses.insert(
        url.into(),
        realm("different-id", (&rotated_content, &rotated_build)),
    );
    {
        let mut launcher = Launcher::open(&mut instance, false).unwrap();
        fixture.attach(&mut launcher);
        let mut model = Model::new(launcher, None, None);
        services.initialize(&mut model);
        assert!(model.view().dialog.is_none());
        services.wait_for(&mut model, ButtonState::Play);
        assert_eq!(model.view().selected.as_ref(), Some(&id));
    }
    for (content, build, expected_warning_count) in [
        (&rotated_content, &fixture.build_key, 1),
        (&rotated_content, &rotated_build, 2),
        (&fixture.content_key, &rotated_build, 1),
    ] {
        services
            .transport
            .responses
            .insert(url.into(), realm(id.as_str(), (content, build)));
        let mut launcher = Launcher::open(&mut instance, false).unwrap();
        fixture.attach(&mut launcher);
        let mut model = Model::new(launcher, None, None);
        let _ = fixture.builds.requests();
        services.initialize(&mut model);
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
