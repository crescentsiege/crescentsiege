//! Native launcher entry point and explicit headless modes.

mod logging;

use std::io::{self, IsTerminal};
use std::path::Path;
use std::time::Duration;

use cs_launcher::SystemClock;
use cs_launcher::crash::CrashDecision;
use cs_launcher::desktop::DesktopRegistration;
use cs_launcher::files::LauncherFiles;
use cs_launcher::http::HttpsClient;
use cs_launcher::instance::{OpenRequest, Start, is_replacement};
use cs_launcher::play::{ClientEvent, SystemClientSpawner};
use cs_launcher::realms::{DefaultRealm, Launcher, TrustDetails, compiled_default_realm};
use cs_launcher::startup::{self, Startup};
use cs_launcher::update::launcher::{BuildHost, Installation};
use cs_launcher::update::{UpdateAction, UpdateError};
use cs_pack_core::RealmId;
use semver::Version;

fn main() -> io::Result<()> {
    let files = LauncherFiles::discover()?;
    let _log = logging::start(files.platform().logs())?;
    run(files).inspect_err(|error| tracing::error!(%error, "launcher stopped with an error"))
}

fn run(files: LauncherFiles) -> io::Result<()> {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let autoplay = arguments.first().is_some_and(|arg| arg == "--play");
    let headless = autoplay || arguments.first().is_some_and(|arg| arg == "--headless");
    tracing::info!(
        window = cfg!(feature = "window") && !headless,
        autoplay,
        "launcher mode selected"
    );
    let request =
        OpenRequest::from_argument(arguments.get(usize::from(headless)).map(|arg| arg.as_os_str()))?;
    let replacement = is_replacement();
    let Start::Primary {
        mut instance,
        initial,
    } = startup::acquire(files, request, replacement)?
    else {
        tracing::info!("forwarded request to the running launcher");
        return Ok(());
    };
    let mut launcher = Launcher::open(&mut instance, false)?;
    let host = BuildHost::compiled();
    let version = Version::parse(env!("CARGO_PKG_VERSION")).map_err(io::Error::other)?;
    let installation = Installation::discover();
    let desktop = DesktopRegistration::discover();
    let started = Startup {
        build_host: host.as_ref().ok().and_then(Option::as_ref),
        installation: &installation,
        version: &version,
        arguments: &arguments,
        replacement,
        desktop: desktop.as_ref(),
    }
    .run(&launcher);
    if started.restarted() {
        std::process::exit(0);
    }
    // The update tool runs on by itself; the start never waits for it.
    drop(started.registration);
    // Shown by the window only; a build without it logs the failure above.
    #[cfg_attr(not(feature = "window"), allow(unused_variables))]
    let outcome = match &host {
        Ok(_) => started.self_update,
        Err(error) => {
            tracing::warn!(%error, "launcher update failed");
            Err(UpdateError::from(io::Error::other(error.to_string())))
        }
    };
    let os_language = sys_locale::get_locale();
    #[cfg(feature = "window")]
    if !headless {
        use cs_launcher::ui::{model::Model, window};
        let language = launcher
            .settings()
            .effective_language(os_language.as_deref())
            .to_owned();
        let mut model = Model::new(
            launcher,
            os_language,
            host.ok().flatten().map(|host| host.url().clone()),
        )
        .with_realm_refresh(HttpsClient::default())
        .with_default_realm(compiled_default_realm(), HttpsClient::default());
        model.record_launcher_update(&outcome);
        return window::run(model, initial).map_err(|error| {
            io::Error::other(cs_launcher::strings::message(
                &language,
                "launcher.error.startup",
                &[("reason", &error.to_string())],
            ))
        });
    }
    run_headless(&mut launcher, initial, autoplay, os_language.as_deref())
}

fn run_headless(
    launcher: &mut Launcher<'_>,
    initial: Option<OpenRequest>,
    autoplay: bool,
    os_language: Option<&str>,
) -> io::Result<()> {
    let clock = SystemClock::new();
    let mut http = HttpsClient::default();
    let _refresh = launcher.refresh_at_start(&mut http);
    // LCH-002A; the call logs a failure, and the next start tries again.
    let default = match launcher.add_default_realm(compiled_default_realm(), &mut http) {
        Ok(DefaultRealm::Added(id)) => Some(id),
        _ => None,
    };
    if let Some(request) = initial {
        handle_open(launcher, request, &mut http, io::stdin().is_terminal());
    }
    launcher.poll_open(&clock, |launcher, request| match request {
        Ok(request) => handle_open(launcher, request, &mut http, false),
        Err(error) => tracing::warn!(%error, "could not handle launcher request"),
    })?;
    if let Some(realm) = default.or_else(|| launcher.realms().first().map(|entry| entry.id.clone())) {
        let limits = launcher.settings().limits;
        let ready = launcher
            .start_update(&realm, UpdateAction::Start, limits)
            .and_then(|task| task.wait())
            .map_err(io::Error::other)?;
        if ready.offline {
            println!("{realm} is ready to play offline");
        } else {
            println!("{realm} is ready to play");
        }
        if let Some(version) = ready.recommended {
            println!("{realm} recommends client {version}");
        }
        if autoplay {
            let _window_action = launcher
                .play(&realm, os_language, &SystemClientSpawner, clock)
                .map_err(io::Error::other)?;
            supervise(launcher, &clock, &realm, &mut http);
        }
    }
    Ok(())
}

fn print_trust(trust: &TrustDetails) {
    println!(
        "{}\nContent host {}\nContent keys {:?}\nBuild host {}\nBuild keys {:?}",
        trust.name,
        trust.content_host,
        trust.content_fingerprints,
        trust.build_host,
        trust.build_fingerprints
    );
}

fn handle_open(launcher: &mut Launcher<'_>, request: OpenRequest, http: &mut HttpsClient, confirm: bool) {
    let Some(input) = (&request).into() else { return };
    match launcher.propose_realm(input, http) {
        Ok(change) => {
            if let Some(previous) = change.previous() {
                println!("Accepted realm");
                print_trust(&previous);
            }
            println!("Confirm this realm to add or update it");
            print_trust(&change.proposed());
            if confirm {
                println!("Accept? [y/N]");
                let mut answer = String::new();
                if io::stdin().read_line(&mut answer).is_ok()
                    && answer.trim().eq_ignore_ascii_case("y")
                    && let Err(error) = launcher.accept_realm(change)
                {
                    tracing::warn!(reason = error.string_id(), "could not accept realm");
                }
            }
        }
        Err(error) => tracing::warn!(reason = error.string_id(), "could not open realm"),
    }
}

fn supervise(launcher: &mut Launcher<'_>, clock: &SystemClock, realm: &RealmId, http: &mut HttpsClient) {
    loop {
        // Poll handoffs before the final exit so a secondary can reveal the
        // running state while this headless launcher is in the background.
        if let Err(error) = launcher.poll_open(clock, |launcher, request| match request {
            Ok(request) => {
                if launcher.is_running(realm) {
                    println!("{realm} Running");
                }
                handle_open(launcher, request, http, false);
            }
            Err(error) => tracing::warn!(%error, "could not handle launcher request"),
        }) {
            tracing::warn!(%error, "could not poll launcher requests");
        }
        for event in launcher.poll_clients() {
            match event {
                ClientEvent::MonitorError { error, .. } => tracing::warn!(%error, "could not monitor client"),
                ClientEvent::Exited { crash, .. } => match crash {
                    Ok(Some(report)) => offer_crash(report, http),
                    Ok(None) => {}
                    Err(error) => tracing::warn!(%error, "could not offer crash report"),
                },
            }
        }
        if !launcher.is_running(realm) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn offer_crash(mut report: CrashDecision, http: &mut HttpsClient) {
    println!("Crash report {}\n{}", report.path().display(), report.contents());
    if !io::stdin().is_terminal() {
        return;
    }
    if report.can_send() {
        println!("Send the crash report? [y/N]");
        let mut answer = String::new();
        if io::stdin().read_line(&mut answer).is_ok() && answer.trim().eq_ignore_ascii_case("y") {
            match report.send(http) {
                Ok(()) => return,
                Err(error) => tracing::warn!(%error, "could not send crash report"),
            }
        }
    }
    println!("Enter a path to save a copy or leave it empty to dismiss");
    let mut destination = String::new();
    if io::stdin().read_line(&mut destination).is_ok()
        && !destination.trim().is_empty()
        && let Err(error) = report.save(Path::new(destination.trim()))
    {
        tracing::warn!(%error, "could not save crash report");
    }
}
