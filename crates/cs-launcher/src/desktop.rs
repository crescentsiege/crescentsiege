//! LCH-010 Linux registration of `csrealm:` links and `.csrealm` files (Q-1526).
//!
//! Outside portable mode, each start that takes the instance lock writes, under
//! the XDG data home:
//! - `applications/crescentsiege-launcher.desktop`, whose `Exec` is the
//!   launcher's own quoted path followed by `%u`, and
//! - `mime/packages/crescentsiege-launcher.xml`, a shared-mime-info definition
//!   mapping `*.csrealm` to `application/x-csrealm`.
//!
//! Each file is rewritten only when its content differs. For each rewritten
//! file the launcher starts its update tool (`update-desktop-database` on the
//! applications folder, `update-mime-database` on the `mime` folder) without
//! waiting for it. A tool that fails or is missing is logged and ignored.

use std::env;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::thread::JoinHandle;

use cs_platform::fs::atomic_write;

use crate::files::LauncherFiles;
use crate::read_bounded;

/// The desktop entry's file name (LCH-010).
pub const DESKTOP_FILE: &str = "crescentsiege-launcher.desktop";
/// The shared-mime-info package's file name (LCH-010).
pub const MIME_FILE: &str = "crescentsiege-launcher.xml";
/// The link scheme and the realm file type the launcher handles (LCH-010).
pub const MIME_TYPES: &str = "x-scheme-handler/csrealm;application/x-csrealm;";
/// The tool that rebuilds the applications folder's MIME type cache.
pub const DESKTOP_TOOL: &str = "update-desktop-database";
/// The tool that rebuilds the shared MIME database from its packages.
pub const MIME_TOOL: &str = "update-mime-database";

/// The shared-mime-info package: `*.csrealm` is `application/x-csrealm`.
pub const MIME_PACKAGE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<mime-info xmlns="http://www.freedesktop.org/standards/shared-mime-info">
  <mime-type type="application/x-csrealm">
    <comment>Crescent Siege realm</comment>
    <glob pattern="*.csrealm"/>
  </mime-type>
</mime-info>
"#;

/// Larger existing files are rewritten without comparing them.
const MAX_COMPARED_BYTES: usize = 64 * 1024;

/// Where and how a start registers the launcher.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DesktopRegistration {
    data: PathBuf,
    desktop_tool: PathBuf,
    mime_tool: PathBuf,
}

/// What a start did about one registration file.
#[derive(Debug)]
pub enum Refresh {
    /// The file already had this content: not rewritten, its tool not run.
    Unchanged,
    /// The file was written; the tool's reaper thread, if the tool started.
    Written(Option<JoinHandle<()>>),
    /// The file could not be written. Logged; the start goes on.
    Failed,
}

impl Refresh {
    fn wait(self) {
        if let Self::Written(Some(reaper)) = self
            && reaper.join().is_err()
        {
            tracing::info!("registration tool reaper stopped");
        }
    }
}

/// Both files of one registration.
#[derive(Debug)]
pub struct Registration {
    pub entry: Refresh,
    pub mime: Refresh,
}

impl DesktopRegistration {
    /// Linux only: `$XDG_DATA_HOME`, or `$HOME/.local/share` when
    /// `XDG_DATA_HOME` is unset, empty or relative (XDG Base Directory).
    pub fn discover() -> Option<Self> {
        if !cfg!(target_os = "linux") {
            return None;
        }
        let absolute = |name: &str| {
            env::var_os(name)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        let data = absolute("XDG_DATA_HOME").or_else(|| Some(absolute("HOME")?.join(".local/share")))?;
        Some(Self::new(data, DESKTOP_TOOL, MIME_TOOL))
    }

    /// Register under the data home `data`, refreshing with the given tools
    /// (names found through `PATH`, or paths).
    pub fn new(
        data: impl Into<PathBuf>,
        desktop_tool: impl Into<PathBuf>,
        mime_tool: impl Into<PathBuf>,
    ) -> Self {
        Self {
            data: data.into(),
            desktop_tool: desktop_tool.into(),
            mime_tool: mime_tool.into(),
        }
    }

    pub fn applications(&self) -> PathBuf {
        self.data.join("applications")
    }

    /// The shared MIME database folder that `update-mime-database` rebuilds.
    pub fn mime(&self) -> PathBuf {
        self.data.join("mime")
    }

    pub fn entry_path(&self) -> PathBuf {
        self.applications().join(DESKTOP_FILE)
    }

    pub fn mime_path(&self) -> PathBuf {
        self.mime().join("packages").join(MIME_FILE)
    }

    fn command(tool: &Path, folder: &Path) -> Command {
        let mut command = Command::new(tool);
        command
            .arg(folder)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    /// Run `update-desktop-database` on the applications folder and wait for it.
    pub fn refresh_desktop_database(&self) -> io::Result<ExitStatus> {
        Self::command(&self.desktop_tool, &self.applications()).status()
    }

    /// Run `update-mime-database` on the `mime` folder and wait for it.
    pub fn refresh_mime_database(&self) -> io::Result<ExitStatus> {
        Self::command(&self.mime_tool, &self.mime()).status()
    }

    /// Write both files where their content differs, then start the tool of
    /// each written file. A started tool runs on after a short-lived launcher
    /// exits; a background thread reaps it so the start never waits.
    pub fn register(&self, executable: &Path) -> Registration {
        let entry = desktop_entry(executable).and_then(|entry| write_if_changed(&self.entry_path(), &entry));
        let mime = write_if_changed(&self.mime_path(), MIME_PACKAGE);
        Registration {
            entry: Self::refresh(entry, &self.desktop_tool, &self.applications(), "desktop entry"),
            mime: Self::refresh(mime, &self.mime_tool, &self.mime(), "MIME package"),
        }
    }

    fn refresh(written: io::Result<bool>, tool: &Path, folder: &Path, file: &str) -> Refresh {
        match written {
            Ok(false) => Refresh::Unchanged,
            Ok(true) => Refresh::Written(spawn_tool(Self::command(tool, folder), tool)),
            Err(error) => {
                tracing::warn!(%error, file, "could not register the launcher for realm links and files");
                Refresh::Failed
            }
        }
    }
}

/// Returns whether the file was written.
fn write_if_changed(path: &Path, content: &str) -> io::Result<bool> {
    match read_bounded(path, MAX_COMPARED_BYTES) {
        Ok(existing) if existing == content.as_bytes() => return Ok(false),
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    atomic_write(path, content.as_bytes())?;
    Ok(true)
}

fn spawn_tool(mut command: Command, tool: &Path) -> Option<JoinHandle<()>> {
    let tool = tool.display().to_string();
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            tracing::info!(%error, tool, "could not run registration tool; ignored");
            return None;
        }
    };
    let name = tool.clone();
    let reaper = std::thread::Builder::new()
        .name("launcher-registration".into())
        .spawn(move || match child.wait() {
            Ok(status) if status.success() => {}
            Ok(status) => tracing::info!(%status, tool = name, "registration tool failed; ignored"),
            Err(error) => tracing::info!(%error, tool = name, "could not wait for registration tool"),
        });
    match reaper {
        Ok(reaper) => Some(reaper),
        Err(error) => {
            tracing::info!(%error, tool, "could not wait for registration tool");
            None
        }
    }
}

/// What a start did about registration.
#[derive(Debug)]
pub enum Registered {
    /// Portable mode, a platform without this registration, or a restart.
    Skipped,
    /// The launcher's own path is unknown. Logged; the start goes on.
    Failed,
    /// Both files were checked.
    Done(Registration),
}

impl Registered {
    /// Wait for the update tools, if any were started.
    pub fn wait(self) {
        if let Self::Done(Registration { entry, mime }) = self {
            entry.wait();
            mime.wait();
        }
    }
}

/// Register at a start that took the instance lock, outside portable mode
/// (LCH-010). Errors are logged, never fatal.
pub fn register_at_start(
    files: &LauncherFiles,
    executable: &Path,
    registration: Option<&DesktopRegistration>,
) -> Registered {
    match registration {
        Some(registration) if !files.platform().is_portable() => {
            Registered::Done(registration.register(executable))
        }
        _ => Registered::Skipped,
    }
}

/// The desktop entry text (Desktop Entry Specification 1.5). `%u` receives one
/// `csrealm:` link, a file path or a `file:` URL, or nothing from a menu. No
/// icon file ships beside the launcher, so the entry has no `Icon` key.
pub fn desktop_entry(executable: &Path) -> io::Result<String> {
    let exec = exec_argument(executable)?;
    Ok(format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Version=1.5\n\
         Name=Crescent Siege\n\
         Comment=Install, update and start Crescent Siege realms\n\
         Exec={exec} %u\n\
         Terminal=false\n\
         Categories=Game;\n\
         MimeType={MIME_TYPES}\n"
    ))
}

/// Quote an absolute path as one `Exec` argument. Inside double quotes, `"`,
/// `` ` ``, `$` and `\` are escaped with a backslash, and the string-value
/// escape then doubles every backslash. A literal `%` is written `%%`.
fn exec_argument(executable: &Path) -> io::Result<String> {
    let invalid = |reason: &'static str| io::Error::new(io::ErrorKind::InvalidInput, reason);
    if !executable.is_absolute() {
        return Err(invalid("launcher path is not absolute"));
    }
    let path = executable
        .to_str()
        .ok_or_else(|| invalid("launcher path is not UTF-8"))?;
    if path.chars().any(char::is_control) {
        return Err(invalid("launcher path contains a control character"));
    }
    let mut quoted = String::with_capacity(path.len() + 2);
    quoted.push('"');
    for c in path.chars() {
        match c {
            '"' | '`' | '$' => {
                quoted.push_str("\\\\");
                quoted.push(c);
            }
            '\\' => quoted.push_str("\\\\\\\\"),
            '%' => quoted.push_str("%%"),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    Ok(quoted)
}

/// A Linux desktop entry quotes a Linux path; Windows registers through its installer
/// (LCH-010), so the fixtures are Unix paths and the tests run where they are absolute.
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn lch_010_exec_quotes_reserved_characters_and_percent() {
        assert_eq!(
            exec_argument(Path::new("/opt/Crescent Siege/cs-launcher")).unwrap(),
            r#""/opt/Crescent Siege/cs-launcher""#
        );
        assert_eq!(
            exec_argument(Path::new(r#"/a"b`c$d\e%f/x"#)).unwrap(),
            r#""/a\\"b\\`c\\$d\\\\e%%f/x""#
        );
        assert!(exec_argument(Path::new("relative/cs-launcher")).is_err());
        assert!(exec_argument(Path::new("/tmp/line\nbreak")).is_err());
    }
}
