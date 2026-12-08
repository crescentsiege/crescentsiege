//! Display lists and the recoverable confirmation transaction (SET-020, SET-039, SET-059/060).

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::{
    Arc,
    mpsc::{Receiver, Sender, TryRecvError},
};
use std::time::Duration;

use cs_engine::tasks::{Owner, Serial, TaskClass, TaskSender};
use cs_platform::window::{
    DisplayCapabilities, ModePlan, ModeWarning, MonitorChoice, MonitorInfo, PixelSize, VideoModeRequest,
    WindowContext, WindowMode,
};
use cs_render::WindowRenderer;
use serde::{Deserialize, Serialize};

use super::{DISPLAY, SettingsStore, Source, files};
use crate::settings::window::DisplayEdit;
use toml::Value;

const MARKER_LIMIT: u64 = 8 * 1024;
const MARKER_TIMEOUT: Duration = Duration::from_millis(500);
/// The owner of the recovery marker's I/O tasks (ENG-043).
const MARKER_OWNER: Owner = Owner("display");
const MODE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    #[default]
    Windowed,
    Borderless,
    Fullscreen,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Windowed => "windowed",
            Self::Borderless => "borderless",
            Self::Fullscreen => "fullscreen",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DisplayValues {
    window_mode: Mode,
    resolution: [u16; 2],
    monitor: String,
    refresh_rate: u16,
}

impl Default for DisplayValues {
    fn default() -> Self {
        Self {
            window_mode: Mode::Windowed,
            resolution: [1280, 720],
            monitor: String::new(),
            refresh_rate: 0,
        }
    }
}

impl DisplayValues {
    fn read(mut get: impl FnMut(&str) -> Option<Value>) -> Self {
        let mut values = Self {
            window_mode: match get("video.window_mode").as_ref().and_then(Value::as_str) {
                Some("fullscreen") => Mode::Fullscreen,
                Some("borderless") => Mode::Borderless,
                _ => Mode::Windowed,
            },
            ..Self::default()
        };
        if let Some(Value::Array(size)) = get("video.resolution")
            && let [width, height] = size.as_slice()
            && let (Some(width), Some(height)) = (as_u16(width), as_u16(height))
        {
            values.resolution = [width, height];
        }
        if let Some(Value::String(monitor)) = get("video.monitor") {
            values.monitor = monitor;
        }
        if let Some(rate) = get("video.refresh_rate").as_ref().and_then(as_u16) {
            values.refresh_rate = rate;
        }
        values
    }

    pub(super) fn setting(&self, key: &str) -> Option<Value> {
        Some(match key {
            "video.window_mode" => Value::String(self.window_mode.name().into()),
            "video.resolution" => Value::Array(self.resolution.map(|n| Value::Integer(n.into())).into()),
            "video.monitor" => Value::String(self.monitor.clone()),
            "video.refresh_rate" => Value::Integer(self.refresh_rate.into()),
            _ => return None,
        })
    }

    fn size(&self) -> PixelSize {
        let [width, height] = self.resolution.map(u32::from);
        PixelSize::new(width, height)
    }

    fn valid(&self) -> bool {
        self.resolution.iter().all(|side| (640..=16384).contains(side))
            && self.monitor.len() <= 128
            && (self.refresh_rate == 0 || (24..=1000).contains(&self.refresh_rate))
    }
}

fn as_u16(value: &Value) -> Option<u16> {
    u16::try_from(value.as_integer()?).ok()
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisplayMarker {
    previous: DisplayValues,
    new: DisplayValues,
}

impl DisplayMarker {
    /// Validates external recovery data, including its size before TOML parsing.
    pub fn parse(bytes: &[u8]) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid display recovery marker");
        if bytes.len() as u64 > MARKER_LIMIT {
            return Err(invalid());
        }
        let marker: Self = toml::from_str(std::str::from_utf8(bytes).map_err(io::Error::other)?)
            .map_err(io::Error::other)?;
        if !marker.previous.valid() || !marker.new.valid() {
            return Err(invalid());
        }
        Ok(marker)
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
struct ResolutionFilter {
    width: Option<[f64; 2]>,
    height: Option<[f64; 2]>,
    aspect: Option<[f64; 2]>,
}

impl ResolutionFilter {
    fn read(value: Option<&Value>) -> Self {
        let pair = |key| {
            let [min, max] = value?.get(key)?.as_array()?.as_slice() else {
                return None;
            };
            Some([number(min)?, number(max)?])
        };
        Self {
            width: pair("width"),
            height: pair("height"),
            aspect: pair("aspect"),
        }
    }

    fn admits(&self, [width, height]: [u16; 2]) -> bool {
        let in_range = |range: Option<[f64; 2]>, n| range.is_none_or(|[min, max]| (min..=max).contains(&n));
        let width = f64::from(width);
        let height = f64::from(height);
        in_range(self.width, width) && in_range(self.height, height) && in_range(self.aspect, width / height)
    }
}

fn number(value: &Value) -> Option<f64> {
    value.as_float().or_else(|| value.as_integer().map(|n| n as f64))
}

/// An OS snapshot. The platform's monitor order is independent of the settings' primary-first list.
#[derive(Debug, Clone, PartialEq)]
pub struct DisplaySnapshot {
    pub monitors: Vec<MonitorInfo>,
    pub capabilities: DisplayCapabilities,
    pub window_size: PixelSize,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Catalog {
    platform: DisplaySnapshot,
    filter: ResolutionFilter,
    /// The profile's default `video.resolution`, offered in the windowed list (SET-020, Q-984).
    profile_default: Option<[u16; 2]>,
}

/// SET-020 (Q-984): standard sizes offered for `windowed` within the work area, since a windowed size needs no
/// video mode and some platforms (Wayland) report only the current mode.
const STANDARD_WINDOWED_SIZES: [[u16; 2]; 15] = [
    [640, 480],
    [800, 600],
    [1024, 768],
    [1280, 720],
    [1280, 800],
    [1280, 1024],
    [1366, 768],
    [1440, 900],
    [1600, 900],
    [1680, 1050],
    [1920, 1080],
    [1920, 1200],
    [2560, 1440],
    [2560, 1600],
    [3840, 2160],
];

#[derive(Default)]
pub(in crate::settings) struct Lists {
    pub resolutions: Vec<[u16; 2]>,
    pub refresh_rates: Vec<u16>,
    filter_ignored: bool,
}

impl Catalog {
    fn monitor(&self, name: &str) -> Option<&MonitorInfo> {
        self.platform
            .monitors
            .iter()
            .find(|m| !name.is_empty() && m.name.as_deref() == Some(name))
            .or_else(|| self.platform.monitors.iter().find(|m| m.primary))
            .or_else(|| self.platform.monitors.first())
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = self.platform.monitors.iter().collect();
        names.sort_by_key(|m| !m.primary);
        let mut offered = Vec::new();
        for name in names.into_iter().filter_map(|m| m.name.as_ref()) {
            if !name.is_empty() && name.len() <= 128 && !offered.contains(name) {
                offered.push(name.clone());
            }
        }
        offered
    }

    fn lists(&self, values: &DisplayValues) -> Lists {
        let Some(monitor) = self.monitor(&values.monitor) else {
            return Lists::default();
        };
        let windowed = values.window_mode != Mode::Fullscreen;
        let area = monitor.usable_area();
        let modes = monitor.video_modes.iter().filter(|mode| mode.bit_depth == 32);
        let mut resolutions: Vec<_> = modes
            .clone()
            .filter(|mode| !windowed || (mode.size.width <= area.width && mode.size.height <= area.height))
            .filter_map(|mode| supported_size(mode.size))
            .chain(
                STANDARD_WINDOWED_SIZES
                    .into_iter()
                    .chain(self.profile_default)
                    .filter(|&[width, height]| {
                        windowed && u32::from(width) <= area.width && u32::from(height) <= area.height
                    })
                    .filter_map(|[width, height]| {
                        supported_size(PixelSize::new(width.into(), height.into()))
                    }),
            )
            .chain(
                (windowed
                    && (monitor.current
                        || (self.platform.window_size.width <= area.width
                            && self.platform.window_size.height <= area.height)))
                    .then(|| supported_size(self.platform.window_size))
                    .flatten(),
            )
            .collect();
        resolutions.sort_unstable();
        resolutions.dedup();
        let filtered: Vec<_> = resolutions
            .iter()
            .copied()
            .filter(|&size| self.filter.admits(size))
            .collect();
        let filter_ignored = filtered.is_empty() && !resolutions.is_empty();
        if !filter_ignored {
            resolutions = filtered;
        }
        resolutions.truncate(256);
        let mut refresh_rates: Vec<_> = modes
            .filter(|mode| mode.size == values.size())
            .filter_map(|mode| u16::try_from((u64::from(mode.refresh_millihertz) + 500) / 1000).ok())
            .filter(|rate| (24..=1000).contains(rate))
            .collect();
        refresh_rates.sort_unstable();
        refresh_rates.dedup();
        Lists {
            resolutions,
            refresh_rates,
            filter_ignored,
        }
    }

    fn target(&self, mut values: DisplayValues, snap: bool) -> (Target, bool) {
        if self.monitor(&values.monitor).and_then(|m| m.name.as_deref()) != Some(values.monitor.as_str()) {
            values.monitor.clear();
        }
        if values.window_mode == Mode::Fullscreen && !self.platform.capabilities.exclusive_fullscreen {
            values.window_mode = Mode::Borderless;
        }
        let lists = self.lists(&values);
        if snap
            && values.window_mode != Mode::Borderless
            && !lists.resolutions.contains(&values.resolution)
            && let Some(&nearest) = lists.resolutions.iter().min_by_key(|&&mode| {
                let area = |[w, h]: [u16; 2]| u32::from(w) * u32::from(h);
                (area(mode).abs_diff(area(values.resolution)), area(mode), mode)
            })
        {
            values.resolution = nearest;
        }
        if values.window_mode == Mode::Fullscreen
            && values.refresh_rate != 0
            && let Some(&nearest) = self
                .lists(&values)
                .refresh_rates
                .iter()
                .min_by_key(|&&rate| (rate.abs_diff(values.refresh_rate), rate))
        {
            values.refresh_rate = nearest;
        }
        let monitor = self.monitor(&values.monitor).cloned();
        let choice = monitor
            .as_ref()
            .and_then(|m| m.name.clone())
            .map_or(MonitorChoice::Primary, MonitorChoice::Name);
        let size = values.size();
        let (mode, expected_size) = match values.window_mode {
            Mode::Windowed => (WindowMode::Windowed { size: Some(size) }, size),
            Mode::Borderless => (
                WindowMode::Borderless { monitor: choice },
                monitor.as_ref().map_or(self.platform.window_size, |m| m.size),
            ),
            Mode::Fullscreen => (
                WindowMode::Exclusive {
                    monitor: choice,
                    video_mode: VideoModeRequest {
                        size,
                        refresh_millihertz: (values.refresh_rate != 0)
                            .then_some(u32::from(values.refresh_rate) * 1000),
                    },
                },
                size,
            ),
        };
        (
            Target {
                values,
                mode,
                expected_size,
                monitor,
            },
            lists.filter_ignored,
        )
    }
}

fn supported_size(size: PixelSize) -> Option<[u16; 2]> {
    (size.is_valid_request() && size.width >= 640 && size.height >= 640)
        .then_some([size.width as u16, size.height as u16])
}

#[derive(Debug)]
pub struct Target {
    values: DisplayValues,
    pub mode: WindowMode,
    pub expected_size: PixelSize,
    pub monitor: Option<MonitorInfo>,
}

impl Target {
    fn surface_size(&self, actual: PixelSize) -> PixelSize {
        match self.mode {
            WindowMode::Windowed { .. } => actual,
            _ => self.expected_size,
        }
    }
}

pub trait DisplayPlatform {
    fn snapshot(&self) -> DisplaySnapshot;
    fn apply(&mut self, target: &Target, position: Option<[i32; 2]>) -> bool;
    fn ready(&mut self, target: &Target, size: PixelSize) -> bool;
    fn position(&self) -> Option<[i32; 2]>;
    fn window_size(&self) -> PixelSize;
    fn window_visible(&self) -> bool;
}

#[derive(Debug, Default)]
pub struct PresentSizes {
    pub submitted: Option<PixelSize>,
    pub presented: Option<PixelSize>,
}

#[derive(Debug)]
pub struct WindowDisplay<'a, 'window> {
    ctx: &'a mut WindowContext<'window>,
    gpu: Option<&'a WindowRenderer>,
    sizes: &'a mut PresentSizes,
}

impl<'a, 'window> WindowDisplay<'a, 'window> {
    pub fn new(
        ctx: &'a mut WindowContext<'window>,
        gpu: Option<&'a WindowRenderer>,
        sizes: &'a mut PresentSizes,
    ) -> Self {
        Self { ctx, gpu, sizes }
    }
}

impl DisplayPlatform for WindowDisplay<'_, '_> {
    fn snapshot(&self) -> DisplaySnapshot {
        DisplaySnapshot {
            monitors: self.ctx.monitors(),
            capabilities: self.ctx.display_capabilities(),
            window_size: self.ctx.size(),
        }
    }

    fn apply(&mut self, target: &Target, position: Option<[i32; 2]>) -> bool {
        if !matches!(target.mode, WindowMode::Windowed { .. })
            && let Some(gpu) = self.gpu
            && let Err(error) = gpu.check_display_size(target.expected_size)
        {
            tracing::warn!(%error, "renderer refused display size");
            return false;
        }
        *self.sizes = PresentSizes::default();
        let plan = self.ctx.set_mode(&target.mode);
        match (&target.mode, plan.plan) {
            (WindowMode::Windowed { .. }, ModePlan::Windowed { .. })
                if plan
                    .warnings
                    .iter()
                    .all(|warning| matches!(warning, ModeWarning::ResizeRefused { .. })) =>
            {
                if let Some(monitor) = &target.monitor {
                    self.ctx.place_window(monitor, target.expected_size, position);
                }
                true
            }
            (WindowMode::Borderless { .. }, ModePlan::Borderless { .. })
            | (WindowMode::Exclusive { .. }, ModePlan::Exclusive { .. }) => plan.warnings.is_empty(),
            _ => false,
        }
    }

    fn ready(&mut self, target: &Target, size: PixelSize) -> bool {
        !size.is_empty()
            && self.ctx.display_matches(&target.mode, size)
            && self.sizes.presented == Some(size)
            && (!matches!(target.mode, WindowMode::Windowed { .. })
                || target
                    .monitor
                    .as_ref()
                    .is_none_or(|monitor| self.ctx.windowed_monitor_matches(monitor)))
    }

    fn position(&self) -> Option<[i32; 2]> {
        self.ctx.outer_position()
    }
    fn window_size(&self) -> PixelSize {
        self.ctx.size()
    }
    fn window_visible(&self) -> bool {
        self.ctx.is_rendering()
    }
}

impl SettingsStore {
    fn requested_display(&self, edits: &[DisplayEdit]) -> DisplayValues {
        DisplayValues::read(|key| {
            let row = self.schema.get(key)?;
            match edits.iter().rev().find(|edit| edit.setting == key) {
                Some(edit) => edit
                    .value
                    .as_ref()
                    .and_then(|value| files::normalize(&row.ty, value).map(|(value, _)| value))
                    .or_else(|| row.default.clone()),
                None => self
                    .display_override
                    .as_ref()
                    .and_then(|display| display.setting(key))
                    .or_else(|| {
                        self.resolve_unrestricted(key, row, &mut Vec::new())
                            .map(|entry| entry.value)
                    }),
            }
        })
    }

    pub(in crate::settings) fn display_lists(&self, draft: &BTreeMap<String, Value>) -> Option<Lists> {
        let catalog = self.display_catalog.as_ref()?;
        let values = DisplayValues::read(|key| draft.get(key).cloned());
        Some(catalog.lists(&values))
    }

    fn show_display(&mut self, values: DisplayValues) {
        if self.display_override.as_ref() != Some(&values) {
            self.display_override = Some(values);
            self.refresh(false);
        }
    }

    fn show_catalog(&mut self, catalog: &Catalog) {
        self.limits.exclusive_fullscreen = Some(catalog.platform.capabilities.exclusive_fullscreen);
        self.limits.monitors = Some(catalog.names());
        self.display_catalog = Some(catalog.clone());
        self.refresh(false);
    }

    fn confirm_display(
        &mut self,
        changes: &[DisplayEdit],
        target: &DisplayValues,
    ) -> Result<(Receiver<io::Result<()>>, Backup), super::ChangeError> {
        let mut file = self
            .realm
            .data
            .clone()
            .ok_or_else(|| super::ChangeError::Unavailable("display".into()))?;
        let scopes = changes
            .iter()
            .map(|edit| self.change_definition(&edit.setting).map(|row| row.scope))
            .collect::<Result<Vec<_>, _>>()?;
        let mut backup = Backup::default();
        for (edit, scope) in changes.iter().zip(scopes) {
            let key = edit.setting.as_str();
            let value = edit.value.as_ref().and_then(|_| target.setting(key));
            if scope == super::Scope::Session {
                backup
                    .session
                    .insert(key.to_owned(), self.session.get(key).cloned());
                if let Some(value) = value {
                    self.session.insert(key.into(), value);
                } else {
                    self.session.remove(key);
                }
            } else {
                backup.file.insert(key.to_owned(), file.get(key).cloned());
                file.set(key, value);
            }
            backup.flags.insert(key.to_owned(), self.flags.remove(key));
        }
        let result = self.save_display(&file, !backup.file.is_empty(), false);
        match result {
            Ok(result) => {
                self.realm.data = Some(file);
                self.refresh(false);
                Ok((result, backup))
            }
            Err(error) => {
                self.restore_display_settings(backup);
                Err(error)
            }
        }
    }

    fn save_display(
        &self,
        file: &files::SettingsFile,
        persistent: bool,
        retry: bool,
    ) -> Result<Receiver<io::Result<()>>, super::ChangeError> {
        let (done, result) = std::sync::mpsc::channel();
        if self.memory || !persistent {
            let _ = done.send(Ok(()));
        } else {
            self.send(super::Command::SaveDisplay {
                path: self.realm.path.clone(),
                file: file.clone(),
                schema: Arc::clone(&self.schema),
                retry,
                done,
            })?;
        }
        Ok(result)
    }

    fn restore_display_settings(&mut self, backup: Backup) {
        if let Some(file) = &mut self.realm.data {
            for (key, value) in backup.file {
                file.set(&key, value);
            }
        }
        restore_map(&mut self.flags, backup.flags);
        restore_map(&mut self.session, backup.session);
    }

    fn window_position(&self) -> Option<[i32; 2]> {
        let [x, y] = self
            .effective("state.window_position")?
            .value
            .as_array()?
            .as_slice()
        else {
            return None;
        };
        Some([
            i32::try_from(x.as_integer()?).ok()?,
            i32::try_from(y.as_integer()?).ok()?,
        ])
    }
}

#[derive(Default, Debug)]
struct Backup {
    file: BTreeMap<String, Option<Value>>,
    flags: BTreeMap<String, Option<Value>>,
    session: BTreeMap<String, Option<Value>>,
}

fn restore_map(map: &mut BTreeMap<String, Value>, backup: BTreeMap<String, Option<Value>>) {
    for (key, value) in backup {
        if let Some(value) = value {
            map.insert(key, value);
        } else {
            map.remove(&key);
        }
    }
}

#[derive(Debug)]
enum MarkerIo {
    Write(DisplayMarker, Sender<io::Result<()>>),
    Remove(Option<Sender<()>>),
    Synchronize(Sender<()>),
}

fn remove_marker(path: &std::path::Path) {
    if let Err(error) = std::fs::remove_file(path)
        && error.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(%error, "could not remove display recovery marker");
    }
}

fn write_marker(path: &std::path::Path, marker: &DisplayMarker) -> io::Result<()> {
    let data = toml::to_string(marker).map_err(io::Error::other)?;
    std::fs::create_dir_all(
        path.parent()
            .ok_or_else(|| io::Error::other("no display marker folder"))?,
    )?;
    cs_platform::fs::atomic_write(path, data.as_bytes())
}

#[derive(Debug)]
struct Change {
    previous: DisplayValues,
    target: Target,
    edits: Vec<DisplayEdit>,
}

#[derive(Debug)]
enum Pending {
    Marking(Change, Receiver<io::Result<()>>, Duration),
    Applying(Change, Duration),
    Confirming(Change, Duration, u64),
    Saving(Change, Receiver<io::Result<()>>, Backup),
    Repairing(Option<Receiver<io::Result<()>>>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayNotice {
    Confirm(u64),
    CloseConfirmation,
    Failed,
    Recovered,
}

#[derive(Debug, Clone, Copy)]
enum Settle {
    Startup,
    Rollback,
    BorderlessRecovery,
}

/// The marker worker is independent of frame pacing and of settings writes. Only a confirmed
/// transaction sends its new values to the settings writer.
#[derive(Debug)]
pub struct Display {
    catalog: Catalog,
    active: DisplayValues,
    pending: Option<Pending>,
    marker: Serial<PathBuf>,
    confirm_time: Duration,
    settling: Option<(Target, Duration, Settle)>,
    next_scan: Duration,
    warned_filters: BTreeSet<String>,
}

impl Display {
    /// Installs window display limits, applies the startup choice, and recovers interrupted changes.
    pub fn start(
        store: &mut SettingsStore,
        document: Option<&toml::Table>,
        platform: &mut impl DisplayPlatform,
        now: Duration,
    ) -> io::Result<(Self, Option<DisplayNotice>)> {
        let path = store.display_pending_path();
        let recovery = read_marker(&path);
        // The marker's writes and removals are jobs on the shared pool, in order (ENG-040, ENG-042); before the
        // pool starts they wait for `attach_tasks` (ENG-130).
        let marker = Serial::new(MARKER_OWNER, TaskClass::Normal, "display recovery marker", path);
        if let Some(tasks) = store.task_sender() {
            marker.attach(tasks);
        }
        let catalog = Catalog {
            platform: platform.snapshot(),
            filter: ResolutionFilter::read(document.and_then(|doc| doc.get("resolution_filter"))),
            profile_default: profile_resolution(document),
        };
        let requested = store.requested_display(&[]);
        let mut display = Self {
            catalog,
            active: requested.clone(),
            pending: None,
            marker,
            confirm_time: confirm_time(document),
            settling: None,
            next_scan: now + Duration::from_secs(1),
            warned_filters: BTreeSet::new(),
        };
        store.show_catalog(&display.catalog);
        let (values, recovered) = match recovery {
            Ok(Some(marker)) => (marker.previous, true),
            Ok(None) => (requested, false),
            Err(error) => {
                tracing::warn!(%error, "could not read display recovery marker");
                (requested, true)
            }
        };
        let exclusive_unavailable = values.window_mode == Mode::Fullscreen
            && !display.catalog.platform.capabilities.exclusive_fullscreen;
        let target = display.target(values, true);
        if exclusive_unavailable {
            tracing::warn!("exclusive display is unavailable; starting in borderless");
        }
        let fallback = !platform.apply(&target, store.window_position());
        if fallback {
            display.recover(store, platform, now);
        } else {
            display.activate(store, target.values.clone());
            display.settling = Some((target, now + MODE_TIMEOUT, Settle::Startup));
        }
        if recovered {
            display.clear_marker();
        }
        Ok((
            display,
            (recovered || fallback || exclusive_unavailable).then_some(DisplayNotice::Recovered),
        ))
    }

    /// SET-039: once the profile has loaded (GST-020 step 3) and `store` has it, the window moves once to the display
    /// values the store now asks for: display settings without a stored value take the profile's defaults. The move
    /// needs no confirmation, writes no recovery marker and stores nothing. `document` is the profile's settings
    /// document, whose resolution filter, default resolution and confirmation time apply from now on.
    ///
    /// ENG-130 creates the first window before the profile loads, from the stored values or the schema defaults
    /// ([`initial_window`], [`Self::start`] without a document); the client calls this in its loading context.
    pub fn profile_loaded(
        &mut self,
        store: &mut SettingsStore,
        document: Option<&toml::Table>,
        platform: &mut impl DisplayPlatform,
        now: Duration,
    ) -> Option<DisplayNotice> {
        self.catalog.filter = ResolutionFilter::read(document.and_then(|doc| doc.get("resolution_filter")));
        self.catalog.profile_default = profile_resolution(document);
        self.confirm_time = confirm_time(document);
        store.show_catalog(&self.catalog);
        if self.pending.is_some() {
            return None;
        }
        // What the store asks for without the window's current values over it.
        let shown = store.display_override.take();
        let requested = store.requested_display(&[]);
        store.display_override = shown;
        let target = self.target(requested, true);
        if target.values == self.active {
            return None;
        }
        if platform.apply(&target, store.window_position()) {
            self.activate(store, target.values.clone());
            self.settling = Some((target, now + MODE_TIMEOUT, Settle::Startup));
            None
        } else {
            self.recover(store, platform, now);
            Some(DisplayNotice::Recovered)
        }
    }

    /// Runs the recovery marker's I/O on `tasks`' pool from now on, including I/O queued before (ENG-130).
    pub fn attach_tasks(&self, tasks: &TaskSender) {
        self.marker.attach(tasks.clone());
    }

    fn marker_io(&self, io: MarkerIo) {
        self.marker.push(move |path: &mut PathBuf| match io {
            MarkerIo::Write(values, result) => {
                let _ = result.send(write_marker(path, &values));
            }
            MarkerIo::Remove(done) => {
                remove_marker(path);
                if let Some(done) = done {
                    let _ = done.send(());
                }
            }
            MarkerIo::Synchronize(done) => {
                let _ = done.send(());
            }
        });
    }

    fn target(&mut self, values: DisplayValues, snap: bool) -> Target {
        let (target, ignored) = self.catalog.target(values, snap);
        if ignored && self.warned_filters.insert(target.values.monitor.clone()) {
            tracing::warn!(
                monitor = target.values.monitor,
                "no display modes pass the profile resolution filter"
            );
        }
        target
    }

    fn activate(&mut self, store: &mut SettingsStore, values: DisplayValues) {
        store.show_display(values.clone());
        self.active = values;
    }

    /// Queues the durable marker. The platform change is made by a later frame boundary.
    pub fn request(
        &mut self,
        store: &mut SettingsStore,
        mut edits: Vec<DisplayEdit>,
        now: Duration,
    ) -> Option<DisplayNotice> {
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| !matches!(pending, Pending::Repairing(None)))
            || edits.is_empty()
        {
            return None;
        }
        edits.retain(|edit| DISPLAY.contains(&edit.setting.as_str()) && store.can_change(&edit.setting));
        let mut seen = BTreeSet::new();
        edits.reverse();
        edits.retain(|edit| seen.insert(edit.setting.clone()));
        if edits.is_empty() {
            return None;
        }
        let target = self.target(store.requested_display(&edits), true);
        let previous = self.active.clone();
        for key in DISPLAY {
            if previous.setting(key) != target.values.setting(key)
                && !edits.iter().any(|edit| edit.setting == *key)
                && store.can_change(key)
                && store
                    .effective(key)
                    .is_some_and(|entry| entry.source != Source::Flag)
            {
                edits.push(DisplayEdit {
                    setting: (*key).into(),
                    value: target.values.setting(key),
                });
            }
        }
        let (done, result) = std::sync::mpsc::channel();
        let marker = DisplayMarker {
            previous: previous.clone(),
            new: target.values.clone(),
        };
        self.marker_io(MarkerIo::Write(marker, done));
        self.pending = Some(Pending::Marking(
            Change {
                previous,
                target,
                edits,
            },
            result,
            now + MARKER_TIMEOUT,
        ));
        None
    }

    pub fn tick(
        &mut self,
        store: &mut SettingsStore,
        platform: &mut impl DisplayPlatform,
        now: Duration,
    ) -> Vec<DisplayNotice> {
        let mut notices = Vec::new();
        if now >= self.next_scan {
            self.next_scan = now + Duration::from_secs(1);
            let mut snapshot = platform.snapshot();
            if self.active.window_mode != Mode::Windowed {
                snapshot.window_size = self.catalog.platform.window_size;
            }
            if snapshot != self.catalog.platform {
                self.catalog.platform = snapshot;
                store.show_catalog(&self.catalog);
                if self.pending.is_none()
                    && self.settling.is_none()
                    && !self.active.monitor.is_empty()
                    && !self.catalog.names().contains(&self.active.monitor)
                {
                    let target = self.target(self.active.clone(), true);
                    if platform.apply(&target, store.window_position()) {
                        self.activate(store, target.values.clone());
                        self.settling = Some((target, now + MODE_TIMEOUT, Settle::Startup));
                    } else {
                        self.recover(store, platform, now);
                        notices.push(DisplayNotice::Recovered);
                    }
                }
            }
        }
        if let Some((target, deadline, from)) = self.settling.take()
            && !platform.ready(&target, target.surface_size(platform.window_size()))
        {
            if now < deadline {
                self.settling = Some((target, deadline, from));
            } else if self.pending.is_none() {
                tracing::warn!(?from, "display mode did not settle");
                notices.push(self.settle_failed(store, platform, now, from));
            }
        }
        match self.pending.take() {
            Some(Pending::Marking(change, reply, deadline)) => match reply.try_recv() {
                Ok(Ok(())) if now <= deadline => {
                    self.settling = None;
                    if platform.apply(&change.target, store.window_position()) {
                        self.activate(store, change.target.values.clone());
                        self.pending = Some(Pending::Applying(change, now + MODE_TIMEOUT));
                    } else {
                        tracing::warn!("platform refused display change");
                        self.revert(store, platform, change.previous, now);
                        notices.push(DisplayNotice::Failed);
                    }
                }
                Err(TryRecvError::Empty) if now < deadline => {
                    self.pending = Some(Pending::Marking(change, reply, deadline))
                }
                result => {
                    tracing::warn!(?result, "could not write display marker in time");
                    self.clear_marker();
                    notices.push(DisplayNotice::Failed);
                }
            },
            Some(Pending::Applying(change, deadline))
                if now <= deadline
                    && platform.ready(&change.target, change.target.surface_size(platform.window_size())) =>
            {
                if change.previous == change.target.values || self.confirm_time.is_zero() {
                    notices.extend(self.keep(store, platform, change, now));
                } else {
                    let seconds = self.confirm_time.as_secs_f64().ceil() as u64;
                    self.pending = Some(Pending::Confirming(change, now + self.confirm_time, seconds));
                    notices.push(DisplayNotice::Confirm(seconds));
                }
            }
            Some(Pending::Applying(change, deadline)) if now >= deadline => {
                tracing::warn!("requested display mode did not settle");
                self.revert(store, platform, change.previous, now);
                notices.push(DisplayNotice::Failed);
            }
            Some(Pending::Confirming(change, _, _))
                if !change.target.values.monitor.is_empty()
                    && !self.catalog.names().contains(&change.target.values.monitor) =>
            {
                tracing::warn!("the monitor disappeared during display confirmation");
                self.revert(store, platform, change.previous, now);
                notices.extend([DisplayNotice::CloseConfirmation, DisplayNotice::Failed]);
            }
            Some(Pending::Confirming(change, deadline, _)) if now >= deadline => {
                self.revert(store, platform, change.previous, now);
                notices.push(DisplayNotice::CloseConfirmation);
            }
            Some(Pending::Confirming(change, deadline, displayed)) => {
                let seconds = (deadline - now).as_secs_f64().ceil() as u64;
                if seconds != displayed {
                    notices.push(DisplayNotice::Confirm(seconds));
                }
                self.pending = Some(Pending::Confirming(change, deadline, seconds));
            }
            Some(Pending::Saving(change, reply, backup)) => match reply.try_recv() {
                Ok(Ok(())) => self.clear_marker(),
                Err(TryRecvError::Empty) => self.pending = Some(Pending::Saving(change, reply, backup)),
                result => {
                    tracing::warn!(?result, "could not save confirmed display values");
                    store.restore_display_settings(backup);
                    self.restore(store, platform, change.previous, now);
                    let repair = store
                        .realm
                        .data
                        .as_ref()
                        .and_then(|file| store.save_display(file, true, true).ok());
                    self.pending = Some(Pending::Repairing(repair));
                    notices.push(DisplayNotice::Failed);
                }
            },
            Some(Pending::Repairing(Some(reply))) => match reply.try_recv() {
                Ok(Ok(())) => self.clear_marker(),
                Err(TryRecvError::Empty) => self.pending = Some(Pending::Repairing(Some(reply))),
                result => {
                    tracing::warn!(?result, "display rollback could not be saved");
                    self.pending = Some(Pending::Repairing(None));
                }
            },
            Some(waiting) => self.pending = Some(waiting),
            None if self.settling.is_none() => self.remember_geometry(store, platform),
            None => {}
        }
        notices
    }

    pub fn confirmation_seconds(&self) -> Option<u64> {
        match &self.pending {
            Some(Pending::Confirming(_, _, seconds)) => Some(*seconds),
            _ => None,
        }
    }

    pub fn answer(
        &mut self,
        store: &mut SettingsStore,
        platform: &mut impl DisplayPlatform,
        yes: bool,
        now: Duration,
    ) -> Vec<DisplayNotice> {
        let change = match self.pending.take() {
            Some(Pending::Confirming(change, deadline, _)) => (change, deadline),
            other => {
                self.pending = other;
                return Vec::new();
            }
        };
        let (change, deadline) = change;
        if yes && now < deadline {
            self.keep(store, platform, change, now)
        } else {
            self.revert(store, platform, change.previous, now);
            Vec::new()
        }
    }

    fn keep(
        &mut self,
        store: &mut SettingsStore,
        platform: &mut impl DisplayPlatform,
        change: Change,
        now: Duration,
    ) -> Vec<DisplayNotice> {
        match store.confirm_display(&change.edits, &change.target.values) {
            Ok((result, backup)) => {
                self.pending = Some(Pending::Saving(change, result, backup));
                Vec::new()
            }
            Err(error) => {
                tracing::warn!(%error, "could not commit display settings");
                self.revert(store, platform, change.previous, now);
                vec![DisplayNotice::Failed]
            }
        }
    }

    fn revert(
        &mut self,
        store: &mut SettingsStore,
        platform: &mut impl DisplayPlatform,
        values: DisplayValues,
        now: Duration,
    ) {
        self.restore(store, platform, values, now);
        self.clear_marker();
    }

    fn restore(
        &mut self,
        store: &mut SettingsStore,
        platform: &mut impl DisplayPlatform,
        values: DisplayValues,
        now: Duration,
    ) {
        let target = self.target(values, false);
        if platform.apply(&target, store.window_position()) {
            self.activate(store, target.values.clone());
            self.settling = Some((target, now + MODE_TIMEOUT, Settle::Rollback));
        } else {
            tracing::warn!("platform refused the previous display mode");
            self.safe_window(store, platform);
        }
    }

    fn settle_failed(
        &mut self,
        store: &mut SettingsStore,
        platform: &mut impl DisplayPlatform,
        now: Duration,
        from: Settle,
    ) -> DisplayNotice {
        match from {
            Settle::Startup => self.recover(store, platform, now),
            Settle::BorderlessRecovery | Settle::Rollback => self.safe_window(store, platform),
        }
        match from {
            Settle::Rollback => DisplayNotice::Failed,
            _ => DisplayNotice::Recovered,
        }
    }

    /// Restores after a surface/device refusal caught by the render worker.
    pub fn renderer_failed(
        &mut self,
        store: &mut SettingsStore,
        platform: &mut impl DisplayPlatform,
        now: Duration,
    ) -> Option<DisplayNotice> {
        match self.pending.take() {
            Some(Pending::Applying(change, _) | Pending::Confirming(change, ..)) => {
                self.revert(store, platform, change.previous, now);
                Some(DisplayNotice::Failed)
            }
            other => {
                self.pending = other;
                let (_, _, from) = self.settling.take()?;
                Some(self.settle_failed(store, platform, now, from))
            }
        }
    }

    fn recover(&mut self, store: &mut SettingsStore, platform: &mut impl DisplayPlatform, now: Duration) {
        if self.active.window_mode != Mode::Borderless {
            let target = self.target(
                DisplayValues {
                    window_mode: Mode::Borderless,
                    ..self.active.clone()
                },
                false,
            );
            if platform.apply(&target, None) {
                self.activate(store, target.values.clone());
                self.settling = Some((target, now + MODE_TIMEOUT, Settle::BorderlessRecovery));
                return;
            }
            tracing::warn!("platform refused borderless recovery mode");
        }
        self.safe_window(store, platform);
    }

    fn safe_window(&mut self, store: &mut SettingsStore, platform: &mut impl DisplayPlatform) {
        let target = self.target(DisplayValues::default(), false);
        if !platform.apply(&target, None) {
            tracing::warn!("platform refused the default windowed recovery mode");
        }
        self.activate(store, target.values);
    }

    fn remember_geometry(&mut self, store: &mut SettingsStore, platform: &impl DisplayPlatform) {
        if self.active.window_mode != Mode::Windowed || !platform.window_visible() {
            return;
        }
        if let Some([x, y]) = platform.position()
            && let Some(monitor) = self.catalog.platform.monitors.iter().find(|m| m.current)
        {
            let position = [
                x.saturating_sub(monitor.position.0),
                y.saturating_sub(monitor.position.1),
            ];
            if store.window_position() != Some(position)
                && let Err(error) = store.commit(
                    "state.window_position",
                    Value::Array(position.map(|n| Value::Integer(n.into())).into()),
                )
            {
                tracing::warn!(%error, "could not remember window position");
            }
        }
    }

    fn clear_marker(&self) {
        self.marker_io(MarkerIo::Remove(None));
    }

    /// Waits for already queued recovery-marker I/O in tests.
    #[doc(hidden)]
    pub fn wait_for_marker(&self) -> io::Result<()> {
        let (done, ack) = std::sync::mpsc::channel();
        self.marker_io(MarkerIo::Synchronize(done));
        self.marker.run_unattached();
        ack.recv().map_err(io::Error::other)
    }

    /// Called on a clean exit. A killed process leaves its marker for the next start.
    pub fn quitting(&self, settings_saved: bool) {
        let can_remove = match &self.pending {
            Some(Pending::Saving(_, reply, _)) => matches!(reply.try_recv(), Ok(Ok(()))),
            Some(Pending::Repairing(_)) => settings_saved,
            _ => true,
        };
        if can_remove {
            let (done, removed) = std::sync::mpsc::channel();
            self.marker_io(MarkerIo::Remove(Some(done)));
            // Without a pool the clean exit removes the marker itself.
            if !self.marker.run_unattached() {
                let _ = removed.recv_timeout(MARKER_TIMEOUT);
            }
        }
    }
}

fn read_marker(path: &std::path::Path) -> io::Result<Option<DisplayMarker>> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(MARKER_LIMIT + 1).read_to_end(&mut bytes)?;
    DisplayMarker::parse(&bytes).map(Some)
}

/// The profile's default `video.resolution` from its settings document (SET-020, Q-984).
fn profile_resolution(document: Option<&toml::Table>) -> Option<[u16; 2]> {
    document
        .and_then(|doc| doc.get("defaults"))
        .and_then(|defaults| defaults.get("video.resolution"))
        .and_then(Value::as_array)
        .and_then(|size| match size.as_slice() {
            [width, height] => Some([as_u16(width)?, as_u16(height)?]),
            _ => None,
        })
}

/// The profile's `display_confirm_time`, 15 s without one, at most 60 s (SET-059).
fn confirm_time(document: Option<&toml::Table>) -> Duration {
    Duration::from_secs_f64(
        document
            .and_then(|doc| doc.get("display_confirm_time"))
            .and_then(number)
            .filter(|seconds| seconds.is_finite())
            .unwrap_or(15.0)
            .clamp(0.0, 60.0),
    )
}

/// The first window: windowed at the stored `video.resolution` or, before the profile loads, the schema's (the
/// engine default when the store has neither), so a tiling compositor maps the window at a size it keeps until
/// SET-039 moves it once to the profile's defaults. Other modes, monitor lists and snapping are applied once the host
/// can query the monitors (SET-020).
pub fn initial_window(store: &SettingsStore) -> WindowMode {
    let size = store.requested_display(&[]).size();
    WindowMode::Windowed {
        size: Some(if size.is_valid_request() {
            size
        } else {
            DisplayValues::default().size()
        }),
    }
}

#[cfg(test)]
mod tests {
    use cs_engine::tasks::{PoolConfig, TaskPool};
    use cs_profile::{
        Profile,
        engine::{engine_tables, profile_schema},
    };

    use super::*;

    const SIZE: PixelSize = PixelSize::new(1280, 720);

    struct Still;

    impl DisplayPlatform for Still {
        fn snapshot(&self) -> DisplaySnapshot {
            DisplaySnapshot {
                monitors: Vec::new(),
                capabilities: DisplayCapabilities {
                    exclusive_fullscreen: false,
                },
                window_size: SIZE,
            }
        }

        fn apply(&mut self, _: &Target, _: Option<[i32; 2]>) -> bool {
            true
        }

        fn ready(&mut self, _: &Target, _: PixelSize) -> bool {
            true
        }

        fn position(&self) -> Option<[i32; 2]> {
            None
        }

        fn window_size(&self) -> PixelSize {
            SIZE
        }

        fn window_visible(&self) -> bool {
            true
        }
    }

    /// ENG-040, ENG-042, ENG-130: the recovery marker's I/O waits for the pool that starts after the window, then
    /// runs on its `cs-worker-<n>` threads; the client starts no `display-marker` thread.
    #[test]
    fn eng_040_the_display_marker_runs_on_the_pool_once_it_starts() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let mut store = SettingsStore::open_for_pool(root.path(), &profile, false);
        let marker = store.display_pending_path();
        std::fs::write(&marker, "not a marker").unwrap();
        let (display, notice) = Display::start(&mut store, None, &mut Still, Duration::ZERO).unwrap();
        assert_eq!(notice, Some(DisplayNotice::Recovered));
        std::thread::sleep(Duration::from_millis(50));
        assert!(marker.exists(), "the removal waits for the pool");

        let pool = TaskPool::start(&PoolConfig::new(2, 65_536, 512).unwrap()).unwrap();
        store.attach_tasks(&pool.sender());
        display.attach_tasks(&pool.sender());
        let (ran_on, thread) = std::sync::mpsc::channel();
        display.marker.push(move |_: &mut PathBuf| {
            let _ = ran_on.send(std::thread::current().name().map(str::to_owned));
        });
        display.wait_for_marker().unwrap();
        assert!(!marker.exists());
        let name = thread.try_recv().unwrap().unwrap_or_default();
        assert!(name.starts_with("cs-worker-"), "{name}");
        assert!(!crate::tasks::thread_names().contains(&"display-marker".to_owned()));
        assert!(store.quit());
    }
}
