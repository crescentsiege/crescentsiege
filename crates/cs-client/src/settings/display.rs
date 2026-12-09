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
    DisplayCapabilities, ModePlan, ModeWarning, MonitorChoice, MonitorInfo, PixelSize, PlannedMode,
    VideoModeRequest, WindowContext, WindowMode,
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
    /// The profile's default `video.resolution`, offered in the windowed list (SET-020, Q-984) and used as given
    /// (Q-1663). Without one the list offers the schema's default scaled to the list's monitor
    /// ([`Self::scaled_default`], Q-1659).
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

    /// The default `video.resolution` (its schema row, Q-1659, Q-1663): 1280 × 720 logical pixels times the scale
    /// factor of the monitor `monitor` names when it is connected, else of the primary monitor, in physical pixels,
    /// each side rounded and kept within the setting's range.
    fn scaled_default(&self, monitor: &str) -> Option<[u16; 2]> {
        let monitor = self.monitor(monitor)?;
        let scale = monitor.scale_factor;
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        Some(
            DisplayValues::default()
                .resolution
                .map(|side| (f64::from(side) * scale).round().clamp(640.0, 16384.0) as u16),
        )
    }

    /// The default `video.resolution` on the monitor `monitor` names when it is connected, else on the primary
    /// (Q-1663): [`Self::scaled_default`] when it fits that monitor's work area (it is then in its windowed list,
    /// unless the profile's filter leaves it out), else the windowed list's entry nearest to it (SET-020's snapping:
    /// nearest area, ties the smaller). With no list entry either, the scaled size is asked for, with a warning, and
    /// the window takes what the window system gives (SET-020 "Actual size", Q-1663). Without monitors it is the
    /// schema's 1280 × 720.
    fn default_resolution(&self, monitor: &str) -> [u16; 2] {
        let Some(scaled) = self.scaled_default(monitor) else {
            return DisplayValues::default().resolution;
        };
        let values = DisplayValues {
            resolution: scaled,
            monitor: monitor.to_owned(),
            ..DisplayValues::default()
        };
        let lists = self.lists(&values);
        if lists.resolutions.contains(&scaled) {
            return scaled;
        }
        nearest_resolution(&lists.resolutions, scaled).unwrap_or_else(|| {
            tracing::warn!(?scaled, monitor, "no windowed size fits the monitor's work area");
            scaled
        })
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
                    .chain(
                        self.profile_default
                            .or_else(|| self.scaled_default(&values.monitor)),
                    )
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
            && let Some(nearest) = nearest_resolution(&lists.resolutions, values.resolution)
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

/// SET-020's snapping: the entry with the nearest area, ties the smaller.
fn nearest_resolution(list: &[[u16; 2]], size: [u16; 2]) -> Option<[u16; 2]> {
    let area = |[w, h]: [u16; 2]| u32::from(w) * u32::from(h);
    list.iter()
        .copied()
        .min_by_key(|&entry| (area(entry).abs_diff(area(size)), area(entry), entry))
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
    /// Whether a frame has been presented since the last [`Self::apply`]. A mode applied without a confirmation
    /// (start-up, SET-039's move, recovery, rollback) has [`MODE_TIMEOUT`] to settle, counted from the first frame
    /// boundary after such a frame: the window opens before the GPU device, the release and the front end
    /// (ENG-130), so a slow start or a window that is not drawing is not a mode the platform refused.
    fn presented(&self) -> bool {
        true
    }
}

/// Whether the platform carried out `mode` as asked: a windowed size the window system changed is still the mode
/// (SET-020 "Actual size"); any other deviation (another monitor, borderless instead of exclusive, another video
/// mode) is a refusal.
fn plan_accepted(mode: &WindowMode, planned: &PlannedMode) -> bool {
    match (mode, planned.plan) {
        (WindowMode::Windowed { .. }, ModePlan::Windowed { .. }) => planned
            .warnings
            .iter()
            .all(|warning| matches!(warning, ModeWarning::ResizeRefused { .. })),
        (WindowMode::Borderless { .. }, ModePlan::Borderless { .. })
        | (WindowMode::Exclusive { .. }, ModePlan::Exclusive { .. }) => planned.warnings.is_empty(),
        _ => false,
    }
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
        if !plan_accepted(&target.mode, &plan) {
            return false;
        }
        if let WindowMode::Windowed { .. } = target.mode
            && let Some(monitor) = &target.monitor
        {
            self.ctx.place_window(monitor, target.expected_size, position);
        }
        true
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
    fn presented(&self) -> bool {
        self.sizes.presented.is_some()
    }
}

impl SettingsStore {
    /// The display values asked for: `edits` over the window's current values or, without those, the effective
    /// ones. A `video.resolution` that is the schema's default (no stored, flagged, locked or profile value) is the
    /// default size on the requested `video.monitor` ([`Catalog::default_resolution`], Q-1659, Q-1663) once the
    /// monitors are known.
    fn requested_display(&self, edits: &[DisplayEdit]) -> DisplayValues {
        self.requested_display_on(edits, self.display_catalog.as_ref())
    }

    /// [`Self::requested_display`] on `catalog`'s monitors.
    fn requested_display_on(&self, edits: &[DisplayEdit], catalog: Option<&Catalog>) -> DisplayValues {
        let schema_default = |key: &str| (!self.profile_defaults.contains(key)).then_some(Source::Schema);
        let mut resolution_source = None;
        let mut values = DisplayValues::read(|key| {
            let row = self.schema.get(key)?;
            let (value, source) = match edits.iter().rev().find(|edit| edit.setting == key) {
                Some(edit) => match edit
                    .value
                    .as_ref()
                    .and_then(|value| files::normalize(&row.ty, value).map(|(value, _)| value))
                {
                    Some(value) => (Some(value), None),
                    None => (row.default.clone(), schema_default(key)),
                },
                None => match self
                    .display_override
                    .as_ref()
                    .and_then(|display| display.setting(key))
                {
                    Some(value) => (Some(value), None),
                    None => {
                        let entry = self.resolve_unrestricted(key, row, &mut Vec::new());
                        let source = entry.as_ref().map(|entry| entry.source);
                        (entry.map(|entry| entry.value), source)
                    }
                },
            };
            if key == "video.resolution" {
                resolution_source = source;
            }
            value
        });
        if resolution_source == Some(Source::Schema)
            && let Some(catalog) = catalog
        {
            values.resolution = catalog.default_resolution(&values.monitor);
        }
        values
    }

    /// The value `key` takes without a stored or flagged one, as the settings window's "defaults" commands set it in
    /// the draft (SET-054): the profile's default as given (Q-1663), else the schema's, with `video.resolution`'s
    /// schema default at its default size on `monitor` (the draft's `video.monitor`; [`Catalog::default_resolution`],
    /// Q-1659, Q-1663) once the monitors are known, the size a reset applies.
    pub(in crate::settings) fn default_value(&self, key: &str, monitor: &str) -> Option<Value> {
        let default = self.schema.get(key)?.default.clone();
        if key == "video.resolution"
            && !self.profile_defaults.contains(key)
            && let Some(catalog) = &self.display_catalog
        {
            let values = DisplayValues {
                resolution: catalog.default_resolution(monitor),
                ..DisplayValues::default()
            };
            return values.setting(key);
        }
        default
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
    /// A mode applied without confirmation, its settle deadline once a frame has been presented in it
    /// ([`DisplayPlatform::presented`]), and where it came from.
    settling: Option<(Target, Option<Duration>, Settle)>,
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
        store.show_catalog(&catalog);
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
            display.recover(store, platform);
        } else {
            display.activate(store, target.values.clone());
            display.settling = Some((target, None, Settle::Startup));
        }
        if recovered {
            display.clear_marker();
        }
        let notice = if recovered {
            Some(DisplayNotice::Recovered)
        } else if fallback {
            startup_notice(store, "the platform refused the start-up display values")
        } else if exclusive_unavailable {
            startup_notice(store, "exclusive full screen is unavailable")
        } else {
            None
        };
        Ok((display, notice))
    }

    /// SET-039: once the profile has loaded (GST-020 step 3) and `store` has it, the window moves once to the display
    /// values the store now asks for: display settings without a stored value take the profile's defaults. The move
    /// needs no confirmation, writes no recovery marker and stores nothing. `document` is the profile's settings
    /// document, whose resolution filter, default resolution and confirmation time apply from now on.
    ///
    /// ENG-130 creates the first window before the profile loads, from the stored values or the schema defaults
    /// ([`initial_window`], [`Self::start`] without a document); the client calls this in its loading context. The
    /// moved mode's time to settle starts with the first frame presented in it ([`DisplayPlatform::presented`]), so
    /// `_now` sets no deadline.
    pub fn profile_loaded(
        &mut self,
        store: &mut SettingsStore,
        document: Option<&toml::Table>,
        platform: &mut impl DisplayPlatform,
        _now: Duration,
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
            self.settling = Some((target, None, Settle::Startup));
            None
        } else {
            self.recover(store, platform);
            startup_notice(store, "the platform refused the profile's display values")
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
                        self.settling = Some((target, None, Settle::Startup));
                    } else {
                        self.recover(store, platform);
                        notices.push(DisplayNotice::Recovered);
                    }
                }
            }
        }
        if let Some((target, deadline, from)) = self.settling.take()
            && !platform.ready(&target, target.surface_size(platform.window_size()))
        {
            let deadline = deadline.or_else(|| platform.presented().then_some(now + MODE_TIMEOUT));
            if deadline.is_none_or(|deadline| now < deadline) {
                self.settling = Some((target, deadline, from));
            } else if self.pending.is_none() {
                tracing::warn!(?from, "display mode did not settle");
                notices.extend(self.settle_failed(store, platform, from));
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
                        self.revert(store, platform, change.previous);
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
                    notices.extend(self.keep(store, platform, change));
                } else {
                    let seconds = self.confirm_time.as_secs_f64().ceil() as u64;
                    self.pending = Some(Pending::Confirming(change, now + self.confirm_time, seconds));
                    notices.push(DisplayNotice::Confirm(seconds));
                }
            }
            Some(Pending::Applying(change, deadline)) if now >= deadline => {
                tracing::warn!("requested display mode did not settle");
                self.revert(store, platform, change.previous);
                notices.push(DisplayNotice::Failed);
            }
            Some(Pending::Confirming(change, _, _))
                if !change.target.values.monitor.is_empty()
                    && !self.catalog.names().contains(&change.target.values.monitor) =>
            {
                tracing::warn!("the monitor disappeared during display confirmation");
                self.revert(store, platform, change.previous);
                notices.extend([DisplayNotice::CloseConfirmation, DisplayNotice::Failed]);
            }
            Some(Pending::Confirming(change, deadline, _)) if now >= deadline => {
                self.revert(store, platform, change.previous);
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
                    self.restore(store, platform, change.previous);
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
            self.keep(store, platform, change)
        } else {
            self.revert(store, platform, change.previous);
            Vec::new()
        }
    }

    fn keep(
        &mut self,
        store: &mut SettingsStore,
        platform: &mut impl DisplayPlatform,
        change: Change,
    ) -> Vec<DisplayNotice> {
        match store.confirm_display(&change.edits, &change.target.values) {
            Ok((result, backup)) => {
                self.pending = Some(Pending::Saving(change, result, backup));
                Vec::new()
            }
            Err(error) => {
                tracing::warn!(%error, "could not commit display settings");
                self.revert(store, platform, change.previous);
                vec![DisplayNotice::Failed]
            }
        }
    }

    fn revert(
        &mut self,
        store: &mut SettingsStore,
        platform: &mut impl DisplayPlatform,
        values: DisplayValues,
    ) {
        self.restore(store, platform, values);
        self.clear_marker();
    }

    fn restore(
        &mut self,
        store: &mut SettingsStore,
        platform: &mut impl DisplayPlatform,
        values: DisplayValues,
    ) {
        let target = self.target(values, false);
        if platform.apply(&target, store.window_position()) {
            self.activate(store, target.values.clone());
            self.settling = Some((target, None, Settle::Rollback));
        } else {
            tracing::warn!("platform refused the previous display mode");
            self.safe_window(store, platform);
        }
    }

    /// SET-060: a start-up or recovery mode that did not settle falls back; a rollback that did not settle ends
    /// SET-059's change as failed. Only a value from the settings file is told it was not kept ([`startup_notice`]).
    fn settle_failed(
        &mut self,
        store: &mut SettingsStore,
        platform: &mut impl DisplayPlatform,
        from: Settle,
    ) -> Option<DisplayNotice> {
        match from {
            Settle::Startup => self.recover(store, platform),
            Settle::BorderlessRecovery | Settle::Rollback => self.safe_window(store, platform),
        }
        match from {
            Settle::Rollback => Some(DisplayNotice::Failed),
            _ => startup_notice(store, "the display mode did not settle"),
        }
    }

    /// Restores after a surface/device refusal caught by the render worker. `None` when no display change was in
    /// progress; otherwise the notices to post, which may be none (a default mode that fell back).
    pub fn renderer_failed(
        &mut self,
        store: &mut SettingsStore,
        platform: &mut impl DisplayPlatform,
    ) -> Option<Vec<DisplayNotice>> {
        match self.pending.take() {
            Some(Pending::Applying(change, _) | Pending::Confirming(change, ..)) => {
                self.revert(store, platform, change.previous);
                Some(vec![DisplayNotice::Failed])
            }
            other => {
                self.pending = other;
                let (_, _, from) = self.settling.take()?;
                Some(self.settle_failed(store, platform, from).into_iter().collect())
            }
        }
    }

    fn recover(&mut self, store: &mut SettingsStore, platform: &mut impl DisplayPlatform) {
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
                self.settling = Some((target, None, Settle::BorderlessRecovery));
                return;
            }
            tracing::warn!("platform refused borderless recovery mode");
        }
        self.safe_window(store, platform);
    }

    fn safe_window(&mut self, store: &mut SettingsStore, platform: &mut impl DisplayPlatform) {
        let target = self.target(
            DisplayValues {
                resolution: self.catalog.default_resolution(""),
                ..DisplayValues::default()
            },
            false,
        );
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

/// SET-060's notice when the display values in use at start-up could not be set and the client fell back. Only a
/// display value whose effective source is the settings file posts it (Q-1659, Q-1663); values from the schema's or
/// the profile's defaults (a first start, SET-039), profile locks or `--setting` flags fall back silently. Either way
/// the cause is logged.
fn startup_notice(store: &SettingsStore, cause: &'static str) -> Option<DisplayNotice> {
    let stored = DISPLAY.iter().any(|key| {
        store
            .effective(key)
            .is_some_and(|entry| entry.source == Source::File)
    });
    tracing::warn!(
        cause,
        stored,
        "display values not kept at start-up; using a fallback"
    );
    stored.then_some(DisplayNotice::Recovered)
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
/// can query the monitors (SET-020); a host that can query them before the window opens uses [`initial_window_on`],
/// which also gives the schema default its monitor scale (Q-1659).
pub fn initial_window(store: &SettingsStore) -> WindowMode {
    windowed_at(&store.requested_display(&[]))
}

/// [`initial_window`] on the monitors the OS reports before the window exists, so a first start opens at the size
/// [`Display::start`] then asks for, with no resize: a `video.resolution` that is the schema's default is 1280 × 720
/// logical pixels on the stored or flagged `video.monitor` when it is connected, else on the primary, or the nearest
/// windowed size that fits that monitor's work area (Q-1659, Q-1663). Stored,
/// flagged and profile sizes are physical pixels and stay as they are. The profile has not loaded yet (ENG-130), so
/// no resolution filter applies, as in [`Display::start`] without a document.
pub fn initial_window_on(
    store: &SettingsStore,
    monitors: &[MonitorInfo],
    capabilities: DisplayCapabilities,
) -> WindowMode {
    let catalog = Catalog {
        platform: DisplaySnapshot {
            monitors: monitors.to_vec(),
            capabilities,
            window_size: PixelSize::default(),
        },
        filter: ResolutionFilter::default(),
        profile_default: None,
    };
    windowed_at(&store.requested_display_on(&[], Some(&catalog)))
}

fn windowed_at(values: &DisplayValues) -> WindowMode {
    let size = values.size();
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
    use cs_platform::window::{PixelRect, VideoModeInfo, plan_mode};
    use cs_profile::{
        MANIFEST_ID, MemorySource, Profile,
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

    /// A synthetic screen: one 4K laptop panel at 150 % scale (physical pixels, a taskbar off the work area) whose
    /// mode requests go through the platform's real planner, frames that are presented only when the test says so,
    /// modes that settle unless `settles` is false, and a borderless window it refuses when `refuses_borderless`.
    struct Panel {
        monitors: Vec<MonitorInfo>,
        applied: Vec<WindowMode>,
        actual: PixelSize,
        presented: bool,
        settles: bool,
        refuses_borderless: bool,
    }

    impl Panel {
        fn new(video_modes: Vec<VideoModeInfo>) -> Self {
            Self {
                monitors: vec![MonitorInfo {
                    name: Some("Panel".into()),
                    position: (0, 0),
                    size: PixelSize::new(3840, 2160),
                    work_area: Some(PixelRect {
                        x: 0,
                        y: 0,
                        width: 3840,
                        height: 2088,
                    }),
                    scale_factor: 1.5,
                    refresh_millihertz: Some(60_000),
                    video_modes,
                    primary: true,
                    current: true,
                }],
                applied: Vec::new(),
                actual: SIZE,
                presented: false,
                settles: true,
                refuses_borderless: false,
            }
        }

        /// Presents a frame at the window's size.
        fn frame(&mut self) {
            self.presented = true;
        }
    }

    impl DisplayPlatform for Panel {
        fn snapshot(&self) -> DisplaySnapshot {
            DisplaySnapshot {
                monitors: self.monitors.clone(),
                capabilities: DisplayCapabilities {
                    exclusive_fullscreen: true,
                },
                window_size: self.actual,
            }
        }

        fn apply(&mut self, target: &Target, _: Option<[i32; 2]>) -> bool {
            self.applied.push(target.mode.clone());
            let caps = DisplayCapabilities {
                exclusive_fullscreen: true,
            };
            if !plan_accepted(&target.mode, &plan_mode(&target.mode, &self.monitors, caps))
                || (self.refuses_borderless && matches!(target.mode, WindowMode::Borderless { .. }))
            {
                return false;
            }
            self.actual = target.expected_size;
            self.presented = false;
            true
        }

        fn ready(&mut self, _: &Target, size: PixelSize) -> bool {
            self.settles && self.presented && size == self.actual
        }

        fn position(&self) -> Option<[i32; 2]> {
            None
        }

        fn window_size(&self) -> PixelSize {
            self.actual
        }

        fn window_visible(&self) -> bool {
            true
        }

        fn presented(&self) -> bool {
            self.presented
        }
    }

    fn profile(settings: &str) -> Profile {
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name = 'display-test'\nversion = '1.0.0'\nprofile_api = '1.0'",
            )
            .with("profile/ui/settings.toml", settings);
        Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap()
    }

    /// A settings folder, with a settings file holding `stored` when it is given.
    fn settings(profile: &Profile, stored: Option<&str>) -> (tempfile::TempDir, SettingsStore) {
        let root = tempfile::tempdir().unwrap();
        if let Some(stored) = stored {
            std::fs::write(
                root.path().join("settings.toml"),
                format!("format = 1\n[video]\n{stored}"),
            )
            .unwrap();
        }
        let store = SettingsStore::open(root.path(), profile, false).unwrap();
        (root, store)
    }

    fn mode(store: &SettingsStore) -> Value {
        store.effective("video.window_mode").unwrap().value.clone()
    }

    fn secs(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    /// SET-039, SET-060: a first start whose window opens long before its first frame (the GPU device, the release
    /// and the front end load in between, ENG-130) is not a mode the platform refused. The start-up mode and the
    /// profile's move have their time to settle from the first presented frame: no fallback, no notice.
    #[test]
    fn set_060_a_slow_first_start_keeps_its_mode_without_a_notice() {
        let profile = profile("[defaults]\n'video.resolution' = [1024, 768]");
        let (_root, mut store) = settings(&profile, None);
        let mut panel = Panel::new(Vec::new());
        let (mut display, notice) = Display::start(&mut store, None, &mut panel, secs(0)).unwrap();
        assert_eq!(notice, None);
        store.install_profile(&profile);
        let document = &profile.settings().unwrap().document;
        assert_eq!(
            display.profile_loaded(&mut store, Some(document), &mut panel, secs(1)),
            None
        );
        let windowed = |width, height| WindowMode::Windowed {
            size: Some(PixelSize::new(width, height)),
        };
        // The schema's 1280 x 720 logical pixels at the panel's 150 % scale (Q-1659), then the profile's size.
        assert_eq!(panel.applied, [windowed(1920, 1080), windowed(1024, 768)]);

        // The first frame boundary comes 6 s after the window opened, with nothing presented yet.
        assert_eq!(display.tick(&mut store, &mut panel, secs(6)), []);
        assert_eq!(display.tick(&mut store, &mut panel, secs(9)), []);
        panel.frame();
        assert_eq!(display.tick(&mut store, &mut panel, secs(9)), []);
        assert_eq!(display.tick(&mut store, &mut panel, secs(20)), []);
        assert_eq!(panel.applied.len(), 2, "{:?}", panel.applied);
        assert_eq!(mode(&store), Value::String("windowed".into()));
        assert!(store.quit());
    }

    /// SET-039, SET-060: the profile's default `fullscreen` on a panel that reports no video modes is refused by
    /// the platform. On a first start the client falls back to borderless without a notice; the same value stored
    /// in the settings file still posts `settings.display_recovered` and stays in the file.
    #[test]
    fn set_060_a_refused_default_falls_back_silently_and_a_refused_stored_value_posts() {
        let profile =
            profile("[defaults]\n'video.window_mode' = 'fullscreen'\n'video.resolution' = [1024, 768]");
        let document = &profile.settings().unwrap().document;

        let (_root, mut store) = settings(&profile, None);
        let mut panel = Panel::new(Vec::new());
        let (mut display, notice) = Display::start(&mut store, None, &mut panel, secs(0)).unwrap();
        assert_eq!(notice, None);
        store.install_profile(&profile);
        assert_eq!(
            display.profile_loaded(&mut store, Some(document), &mut panel, secs(1)),
            None
        );
        assert!(
            matches!(
                panel.applied.as_slice(),
                [_, WindowMode::Exclusive { .. }, WindowMode::Borderless { .. }]
            ),
            "{:?}",
            panel.applied
        );
        assert_eq!(mode(&store), Value::String("borderless".into()));
        panel.frame();
        assert_eq!(display.tick(&mut store, &mut panel, secs(2)), []);
        assert_eq!(display.tick(&mut store, &mut panel, secs(5)), []);
        assert_eq!(panel.applied.len(), 3, "{:?}", panel.applied);
        assert!(store.quit());

        let (root, mut store) = settings(
            &profile,
            Some("window_mode = 'fullscreen'\nresolution = [1024, 768]\n"),
        );
        let mut panel = Panel::new(Vec::new());
        let (_display, notice) = Display::start(&mut store, None, &mut panel, secs(0)).unwrap();
        assert_eq!(notice, Some(DisplayNotice::Recovered));
        assert_eq!(mode(&store), Value::String("borderless".into()));
        assert!(store.quit_and_wait());
        let file = std::fs::read_to_string(root.path().join("settings.toml")).unwrap();
        assert!(file.contains("fullscreen"), "{file}");
    }

    /// SET-060: a mode the platform accepts but that never settles once frames are presented falls back after
    /// 2 s. Silently for the defaults of a first start; with `settings.display_recovered` for a stored value.
    #[test]
    fn set_060_a_default_mode_that_never_settles_falls_back_silently() {
        let profile = profile("");
        for (stored, expected) in [
            (None, Vec::new()),
            (Some("resolution = [1600, 900]\n"), vec![DisplayNotice::Recovered]),
        ] {
            let (_root, mut store) = settings(&profile, stored);
            let mut panel = Panel::new(Vec::new());
            panel.settles = false;
            let (mut display, notice) = Display::start(&mut store, None, &mut panel, secs(0)).unwrap();
            assert_eq!(notice, None);
            panel.frame();
            assert_eq!(display.tick(&mut store, &mut panel, secs(1)), []);
            assert_eq!(
                display.tick(&mut store, &mut panel, secs(3)),
                expected,
                "{stored:?}"
            );
            assert!(
                matches!(panel.applied.last(), Some(WindowMode::Borderless { .. })),
                "{:?}",
                panel.applied
            );
            assert!(store.quit());
        }
    }

    /// SET-060: a surface or device failure while the start-up mode settles falls back. A first start posts
    /// nothing; a stored value posts `settings.display_recovered`.
    #[test]
    fn set_060_a_renderer_failure_while_a_default_mode_settles_posts_nothing() {
        let profile = profile("");
        for (stored, expected) in [
            (None, Vec::new()),
            (Some("window_mode = 'windowed'\n"), vec![DisplayNotice::Recovered]),
        ] {
            let (_root, mut store) = settings(&profile, stored);
            let mut panel = Panel::new(Vec::new());
            let (mut display, notice) = Display::start(&mut store, None, &mut panel, secs(0)).unwrap();
            assert_eq!(notice, None);
            assert_eq!(
                display.renderer_failed(&mut store, &mut panel),
                Some(expected),
                "{stored:?}"
            );
            assert_eq!(mode(&store), Value::String("borderless".into()));
            assert!(store.quit());
        }
    }

    fn windowed(width: u32, height: u32) -> WindowMode {
        WindowMode::Windowed {
            size: Some(PixelSize::new(width, height)),
        }
    }

    /// A panel of `size` physical pixels at `scale`, whose work area is `work` (its taskbar elsewhere).
    fn panel(size: [u32; 2], work: [u32; 2], scale: f64) -> Panel {
        let mut panel = Panel::new(Vec::new());
        let monitor = &mut panel.monitors[0];
        monitor.size = PixelSize::new(size[0], size[1]);
        monitor.work_area = Some(PixelRect {
            x: 0,
            y: 0,
            width: work[0],
            height: work[1],
        });
        monitor.scale_factor = scale;
        panel
    }

    /// SET-060 (Q-1659): `--setting` display values that cannot be set only log. Refused (`fullscreen` on a panel
    /// with no video modes, then the borderless fallback taken) or never settling once frames are presented, the
    /// client falls back without `settings.display_recovered`.
    #[test]
    fn set_060_flagged_display_values_that_cannot_be_set_only_log() {
        let profile = profile("");
        let flags =
            |args: &[&str]| crate::settings::flags::SettingFlags::parse(args.iter().copied()).unwrap();

        let (_root, mut store) = settings(&profile, None);
        store
            .set_flags(&flags(&[
                "video.window_mode=\"fullscreen\"",
                "video.resolution=[1024, 768]",
            ]))
            .unwrap();
        let mut panel = Panel::new(Vec::new());
        let (_display, notice) = Display::start(&mut store, None, &mut panel, secs(0)).unwrap();
        assert_eq!(notice, None);
        assert!(
            matches!(
                panel.applied.as_slice(),
                [WindowMode::Exclusive { .. }, WindowMode::Borderless { .. }]
            ),
            "{:?}",
            panel.applied
        );
        assert_eq!(mode(&store), Value::String("borderless".into()));
        assert!(store.quit());

        let (_root, mut store) = settings(&profile, None);
        store
            .set_flags(&flags(&["video.resolution=[1600, 900]"]))
            .unwrap();
        let mut panel = Panel::new(Vec::new());
        panel.settles = false;
        let (mut display, notice) = Display::start(&mut store, None, &mut panel, secs(0)).unwrap();
        assert_eq!(notice, None);
        assert_eq!(
            panel.applied,
            [windowed(1600, 900)],
            "a flagged size is not scaled"
        );
        panel.frame();
        assert_eq!(display.tick(&mut store, &mut panel, secs(1)), []);
        assert_eq!(display.tick(&mut store, &mut panel, secs(3)), []);
        assert!(
            matches!(panel.applied.last(), Some(WindowMode::Borderless { .. })),
            "{:?}",
            panel.applied
        );
        assert!(store.quit());
    }

    /// SET-020's `video.resolution` row (Q-1659): with no stored value the window is 1280 x 720 logical pixels,
    /// that is times the primary monitor's scale factor in physical pixels, when that fits the work area; a scaled
    /// size that is not one of the standard sizes is kept, not snapped. The value is not stored.
    #[test]
    fn set_020_the_default_resolution_is_1280_by_720_logical_pixels() {
        let profile = profile("");
        for (scale, expected) in [(1.0, [1280, 720]), (1.5, [1920, 1080]), (1.75, [2240, 1260])] {
            let (root, mut store) = settings(&profile, None);
            let mut panel = panel([3840, 2160], [3840, 2088], scale);
            let (_display, notice) = Display::start(&mut store, None, &mut panel, secs(0)).unwrap();
            assert_eq!(notice, None);
            assert_eq!(panel.applied, [windowed(expected[0], expected[1])], "{scale}");
            let resolution = store.effective("video.resolution").unwrap();
            assert_eq!(
                (resolution.value.clone(), resolution.source),
                (
                    Value::Array(expected.map(|n| Value::Integer(n.into())).into()),
                    Source::Schema
                ),
                "{scale}"
            );
            assert!(store.quit_and_wait());
            assert!(!root.path().join("settings.toml").exists());
        }
    }

    /// SET-020's `video.resolution` row (Q-1659): a scaled default larger than the primary monitor's work area
    /// becomes the windowed list's entry with the nearest area. With no entry at all (a work area under 640 pixels
    /// high, the window not on it) the scaled size stays and the window system gives what it can (SET-020).
    #[test]
    fn set_020_a_default_that_does_not_fit_the_work_area_takes_the_nearest_entry() {
        let profile = profile("");
        // 2560 x 1440 at 200 % does not fit 1920 x 1040; of the standard sizes, the current window size and the
        // modes within it, 1600 x 900 has the area nearest to 2560 x 1440.
        let (_root, mut store) = settings(&profile, None);
        let mut small = panel([1920, 1080], [1920, 1040], 2.0);
        let (display, _) = Display::start(&mut store, None, &mut small, secs(0)).unwrap();
        assert_eq!(display.catalog.default_resolution(""), [1600, 900]);
        assert_eq!(small.applied, [windowed(1600, 900)]);
        assert!(store.quit());

        let (_root, mut store) = settings(&profile, None);
        let mut tiny = panel([1024, 600], [1024, 560], 1.5);
        tiny.monitors[0].current = false;
        let (display, _) = Display::start(&mut store, None, &mut tiny, secs(0)).unwrap();
        assert_eq!(display.catalog.default_resolution(""), [1920, 1080]);
        assert_eq!(tiny.applied, [windowed(1920, 1080)]);
        assert!(store.quit());
    }

    /// SET-060: the last fallback, `windowed` at the default resolution on the primary monitor, uses the scaled
    /// default (Q-1659), here after a stored `fullscreen` and the borderless fallback are both refused.
    #[test]
    fn set_060_the_windowed_fallback_uses_the_scaled_default() {
        let profile = profile("");
        let (_root, mut store) = settings(&profile, Some("window_mode = 'fullscreen'\n"));
        let mut panel = Panel::new(Vec::new());
        panel.refuses_borderless = true;
        let (_display, notice) = Display::start(&mut store, None, &mut panel, secs(0)).unwrap();
        assert_eq!(notice, Some(DisplayNotice::Recovered));
        assert!(
            matches!(
                panel.applied.as_slice(),
                [WindowMode::Exclusive { .. }, WindowMode::Borderless { .. }, last] if *last == windowed(1920, 1080)
            ),
            "{:?}",
            panel.applied
        );
        assert!(store.quit());
    }

    /// SET-020's `video.resolution` row and SET-039 (Q-1659): with the monitors known before the window opens (none
    /// of them `current` yet), a first start opens at the scaled default, or the nearest windowed size that fits the
    /// work area: the size [`Display::start`] then asks for, so the window is not resized. Stored, flagged and
    /// profile sizes are physical pixels and stay as they are; with no monitors the first window is 1280 x 720.
    #[test]
    fn set_020_a_first_start_opens_at_the_scaled_default() {
        let profile = profile("");
        let caps = DisplayCapabilities {
            exclusive_fullscreen: true,
        };
        let before_window = |panel: &Panel| -> Vec<MonitorInfo> {
            panel
                .monitors
                .iter()
                .map(|monitor| MonitorInfo {
                    current: false,
                    ..monitor.clone()
                })
                .collect()
        };
        for (size, work, scale, expected) in [
            ([3840, 2160], [3840, 2088], 1.0, windowed(1280, 720)),
            ([3840, 2160], [3840, 2088], 1.5, windowed(1920, 1080)),
            ([3840, 2160], [3840, 2088], 1.75, windowed(2240, 1260)),
            ([1920, 1080], [1920, 1040], 2.0, windowed(1600, 900)),
        ] {
            let (_root, mut store) = settings(&profile, None);
            let mut panel = panel(size, work, scale);
            let first = initial_window_on(&store, &before_window(&panel), caps);
            assert_eq!(first, expected, "{scale}");
            if let WindowMode::Windowed { size: Some(size) } = first {
                panel.actual = size;
            }
            let (_display, notice) = Display::start(&mut store, None, &mut panel, secs(0)).unwrap();
            assert_eq!(notice, None);
            assert_eq!(
                panel.applied,
                [first],
                "the start-up mode keeps the window's size at {scale}"
            );
            assert!(store.quit());
        }

        let hidpi = before_window(&panel([3840, 2160], [3840, 2088], 1.5));
        let (_root, store) = settings(&profile, Some("resolution = [1600, 900]\n"));
        assert_eq!(
            initial_window_on(&store, &hidpi, caps),
            windowed(1600, 900),
            "stored"
        );
        let (_root, mut store) = settings(&profile, None);
        store
            .set_flags(
                &crate::settings::flags::SettingFlags::parse(["video.resolution=[1024, 768]"]).unwrap(),
            )
            .unwrap();
        assert_eq!(
            initial_window_on(&store, &hidpi, caps),
            windowed(1024, 768),
            "flagged"
        );
        let sized = self::profile("[defaults]\n'video.resolution' = [1366, 768]");
        let (_root, mut store) = settings(&sized, None);
        store.install_profile(&sized);
        assert_eq!(
            initial_window_on(&store, &hidpi, caps),
            windowed(1366, 768),
            "profile"
        );
        let (_root, store) = settings(&profile, None);
        assert_eq!(
            initial_window_on(&store, &[], caps),
            windowed(1280, 720),
            "no monitors"
        );
        assert_eq!(initial_window(&store), windowed(1280, 720));
    }

    /// SET-038, SET-074 (Q-1659): once the monitors are known, the settings dump (also the diagnostics report's
    /// settings section) shows a schema-default `video.resolution` at the size in use, with its source. Without
    /// monitors (`cs-client settings dump` opens no window) it is the schema's 1280 x 720.
    #[test]
    fn set_038_the_dump_shows_the_scaled_default_resolution() {
        let dump = |store: &SettingsStore| {
            let mut out = Vec::new();
            crate::settings::flags::write_dump(store, &mut out).unwrap();
            String::from_utf8(out).unwrap()
        };
        let (_root, mut store) = settings(&profile(""), None);
        let text = dump(&store);
        assert!(
            text.contains("video.resolution = [1280, 720] # schema\n"),
            "{text}"
        );
        let mut panel = panel([3840, 2160], [3840, 2088], 1.5);
        let (_display, _) = Display::start(&mut store, None, &mut panel, secs(0)).unwrap();
        let text = dump(&store);
        assert!(
            text.contains("video.resolution = [1920, 1080] # schema\n"),
            "{text}"
        );
        assert!(store.quit());
    }

    /// SET-020's `video.resolution` row (Q-1663): the default's scale factor and work area are those of the monitor
    /// `video.monitor` names when it is connected, else the primary's. The first window, the start-up mode and the
    /// "defaults" value use the same monitor.
    #[test]
    fn set_020_the_default_resolution_follows_the_named_monitor() {
        let profile = profile("");
        let caps = DisplayCapabilities {
            exclusive_fullscreen: true,
        };
        // A 1920 x 1080 primary at 100 % and a 3840 x 2160 second monitor at 200 %.
        let screens = || {
            let mut panel = panel([1920, 1080], [1920, 1040], 1.0);
            panel.monitors[0].name = Some("Main".into());
            let side = MonitorInfo {
                name: Some("Side".into()),
                position: (1920, 0),
                size: PixelSize::new(3840, 2160),
                work_area: None,
                scale_factor: 2.0,
                primary: false,
                current: false,
                ..panel.monitors[0].clone()
            };
            panel.monitors.push(side);
            panel
        };
        let size =
            |[width, height]: [i64; 2]| Value::Array(vec![Value::Integer(width), Value::Integer(height)]);
        for (stored, expected) in [
            ("monitor = 'Side'\n", [2560, 1440]),
            ("monitor = 'Main'\n", [1280, 720]),
            ("monitor = 'Gone'\n", [1280, 720]),
        ] {
            let (_root, mut store) = settings(&profile, Some(stored));
            let mut panel = screens();
            let first = initial_window_on(&store, &panel.monitors, caps);
            assert_eq!(
                first,
                windowed(expected[0] as u32, expected[1] as u32),
                "{stored}"
            );
            let (_display, notice) = Display::start(&mut store, None, &mut panel, secs(0)).unwrap();
            assert_eq!(notice, None, "{stored}");
            assert_eq!(panel.applied, [first], "{stored}");
            let resolution = store.effective("video.resolution").unwrap();
            assert_eq!(
                (resolution.value.clone(), resolution.source),
                (size(expected), Source::Schema),
                "{stored}"
            );
            assert!(store.quit());
        }

        let (_root, mut store) = settings(&profile, None);
        let (_display, _) = Display::start(&mut store, None, &mut screens(), secs(0)).unwrap();
        assert_eq!(
            store.default_value("video.resolution", "Side"),
            Some(size([2560, 1440]))
        );
        assert_eq!(
            store.default_value("video.resolution", ""),
            Some(size([1280, 720]))
        );
        assert!(store.quit());
    }
}
