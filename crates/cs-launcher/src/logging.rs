use std::io;
use std::path::Path;
use std::sync::Arc;

use cs_launcher::files::LOG_PREFIX;
use cs_platform::log::{LogGuard, LogSettings, init};

pub(super) fn start(dir: &Path) -> io::Result<Arc<LogGuard>> {
    let settings = LogSettings {
        file_dir: Some(dir.to_owned()),
        file_prefix: LOG_PREFIX.into(),
        ..LogSettings::default()
    };
    let (log, file_error) = match init(settings.clone()) {
        Ok(log) => (log, None),
        Err(error) => {
            // A launcher with writable settings can still forward an open request
            // when its state directory is unavailable.
            let console = init(LogSettings {
                file_dir: None,
                ..settings
            })
            .map_err(io::Error::other)?;
            (console, Some(error))
        }
    };
    let log = Arc::new(log);
    let panic_log = Arc::clone(&log);
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!(panic = %info, "launcher panicked");
        if let Err(error) = panic_log.flush() {
            eprintln!("could not flush launcher panic log ({error})");
        }
        previous_hook(info);
    }));

    // The platform file writer writes each record synchronously to a File.
    // Startup and later records are visible even if the process never unwinds.
    log.log_startup("cs-launcher", env!("CARGO_PKG_VERSION"), false, None);
    if let Some(error) = file_error {
        tracing::error!(%error, "could not open launcher log file");
    }
    if let Err(error) = log.flush() {
        tracing::error!(%error, "could not flush launcher startup log");
    }
    if let Err(error) = tracing_log::LogTracer::init() {
        tracing::warn!(%error, "could not route library logs through tracing");
    }
    Ok(log)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lch_004_panic_hook_writes_to_active_log() {
        let temp = tempfile::tempdir().unwrap();
        let previous_hook = std::panic::take_hook();
        let _log = start(temp.path()).unwrap();
        let panic = std::panic::catch_unwind(|| panic!("synthetic launcher panic"));
        std::panic::set_hook(previous_hook);
        assert!(panic.is_err());
        let log = std::fs::read_dir(temp.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.extension().is_some_and(|extension| extension == "log"))
            .unwrap();
        let log = std::fs::read_to_string(log).unwrap();
        assert!(log.contains("launcher panicked"));
        assert!(log.contains("synthetic launcher panic"));
    }
}
