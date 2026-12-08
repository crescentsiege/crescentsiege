//! Window modes, monitors and video modes (PLAT-010, PLAT-011, PLAT-012).
//!
//! [`plan_mode`] turns the caller's request into a concrete plan against the monitors the OS
//! reports, with fallbacks and the warnings to log. It is a pure function; the runner applies the
//! plan to the real window.

/// A size in physical pixels (PLAT-011).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct PixelSize {
    /// Width in physical pixels.
    pub width: u32,
    /// Height in physical pixels.
    pub height: u32,
}

impl PixelSize {
    /// The largest window size accepted in a request.
    pub const MAX_DIMENSION: u32 = 16_384;

    /// A size.
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    /// True when either side is zero (a minimised window on some OSes).
    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// True when both sides are in `1..=MAX_DIMENSION`.
    pub const fn is_valid_request(self) -> bool {
        !self.is_empty() && self.width <= Self::MAX_DIMENSION && self.height <= Self::MAX_DIMENSION
    }
}

/// A rectangle in physical pixels, relative to the window's client area.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct PixelRect {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
}

/// Which monitor a full-screen mode should use.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum MonitorChoice {
    /// The monitor the window is on now.
    #[default]
    Current,
    /// The OS's primary monitor.
    Primary,
    /// The monitor at this index in [`MonitorInfo`] order.
    Index(usize),
    /// The monitor with this name (more stable across restarts than an index).
    Name(String),
}

/// The video mode wanted for exclusive full screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VideoModeRequest {
    /// Resolution in physical pixels.
    pub size: PixelSize,
    /// Refresh rate in millihertz; `None` takes the highest available at that size.
    pub refresh_millihertz: Option<u32>,
}

/// The window mode the player picked (PLAT-010).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum WindowMode {
    /// A normal window with decorations. `size` is the inner size; `None` keeps the current one.
    Windowed {
        /// Inner size in physical pixels.
        size: Option<PixelSize>,
    },
    /// A borderless window covering the monitor at the desktop resolution.
    Borderless {
        /// The monitor to cover.
        monitor: MonitorChoice,
    },
    /// Exclusive full screen with its own video mode, where the OS supports it; otherwise falls
    /// back to borderless with a warning.
    Exclusive {
        /// The monitor to use.
        monitor: MonitorChoice,
        /// The video mode wanted.
        video_mode: VideoModeRequest,
    },
}

impl Default for WindowMode {
    fn default() -> Self {
        Self::Windowed { size: None }
    }
}

/// One video mode a monitor supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VideoModeInfo {
    /// Resolution in physical pixels.
    pub size: PixelSize,
    /// Colour depth in bits.
    pub bit_depth: u16,
    /// Refresh rate in millihertz.
    pub refresh_millihertz: u32,
}

/// One monitor as the OS reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorInfo {
    /// The OS's name for the monitor, when it has one.
    pub name: Option<String>,
    /// Top-left corner on the virtual desktop, physical pixels.
    pub position: (i32, i32),
    /// Current resolution, physical pixels.
    pub size: PixelSize,
    /// Usable desktop bounds in physical pixels, when the windowing system publishes them.
    pub work_area: Option<PixelRect>,
    /// The OS's scale factor for the monitor.
    pub scale_factor: f64,
    /// Current refresh rate in millihertz, when known.
    pub refresh_millihertz: Option<u32>,
    /// The video modes exclusive full screen can use on this monitor.
    pub video_modes: Vec<VideoModeInfo>,
    /// Whether this is the OS's primary monitor.
    pub primary: bool,
    /// Whether the window is on this monitor now.
    pub current: bool,
}

impl MonitorInfo {
    /// The usable area, falling back to monitor bounds when the compositor owns placement.
    pub fn usable_area(&self) -> PixelRect {
        self.work_area.unwrap_or(PixelRect {
            x: self.position.0,
            y: self.position.1,
            width: self.size.width,
            height: self.size.height,
        })
    }
}

/// What the OS and windowing system can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DisplayCapabilities {
    /// Exclusive full screen with a video mode change (not on Wayland).
    pub exclusive_fullscreen: bool,
}

/// A concrete mode to apply, with indices into the monitor list the plan was made from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModePlan {
    /// Windowed; resize to `size` if given.
    Windowed {
        /// The inner size to request.
        size: Option<PixelSize>,
    },
    /// Borderless on monitor `monitor` (`None`: whichever monitor the window is on).
    Borderless {
        /// Monitor index.
        monitor: Option<usize>,
    },
    /// Exclusive with video mode `video_mode` of monitor `monitor`.
    Exclusive {
        /// Monitor index.
        monitor: usize,
        /// Index into that monitor's `video_modes`.
        video_mode: usize,
    },
}

/// Why a plan differs from the request. Each is logged as a warning.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ModeWarning {
    /// The requested monitor does not exist; another one was used.
    MonitorNotFound(MonitorChoice),
    /// The OS reports no monitors.
    NoMonitors,
    /// Exclusive full screen is not supported here; borderless was used.
    ExclusiveUnsupported,
    /// The monitor reports no video modes; borderless was used.
    NoVideoModes,
    /// No video mode has the requested size; the closest size was used.
    NoExactVideoMode {
        /// What was asked for.
        requested: PixelSize,
        /// What was used.
        used: PixelSize,
    },
    /// The window system immediately returned a different client size.
    ResizeRefused {
        /// The requested dimensions.
        requested: PixelSize,
        /// The actual dimensions.
        used: PixelSize,
    },
    /// The requested window size is zero or too large; the size was left unchanged.
    InvalidSize(PixelSize),
}

impl std::fmt::Display for ModeWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MonitorNotFound(choice) => {
                write!(f, "monitor {choice:?} not found; using another monitor")
            }
            Self::NoMonitors => write!(f, "the OS reports no monitors"),
            Self::ExclusiveUnsupported => write!(
                f,
                "exclusive full screen is not supported here; using borderless full screen"
            ),
            Self::NoVideoModes => write!(
                f,
                "the monitor reports no video modes; using borderless full screen"
            ),
            Self::NoExactVideoMode { requested, used } => write!(
                f,
                "no video mode of {}x{}; using {}x{}",
                requested.width, requested.height, used.width, used.height
            ),
            Self::ResizeRefused { requested, used } => write!(
                f,
                "window refused {}x{}; actual size is {}x{}",
                requested.width, requested.height, used.width, used.height,
            ),
            Self::InvalidSize(size) => write!(
                f,
                "window size {}x{} is not valid; size unchanged",
                size.width, size.height
            ),
        }
    }
}

/// A plan plus the warnings to log.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PlannedMode {
    /// What to apply.
    pub plan: ModePlan,
    /// What differs from the request.
    pub warnings: Vec<ModeWarning>,
}

/// Plans a mode change (PLAT-010). Never fails: every request ends in some usable mode, and each
/// deviation from the request is reported as a warning.
pub fn plan_mode(request: &WindowMode, monitors: &[MonitorInfo], caps: DisplayCapabilities) -> PlannedMode {
    let mut warnings = Vec::new();
    let plan = match request {
        WindowMode::Windowed { size } => {
            let size = match size {
                Some(s) if !s.is_valid_request() => {
                    warnings.push(ModeWarning::InvalidSize(*s));
                    None
                }
                other => *other,
            };
            ModePlan::Windowed { size }
        }
        WindowMode::Borderless { monitor } => ModePlan::Borderless {
            monitor: resolve_monitor(monitor, monitors, &mut warnings),
        },
        WindowMode::Exclusive { monitor, video_mode } => {
            let index = resolve_monitor(monitor, monitors, &mut warnings);
            plan_exclusive(index, video_mode, monitors, caps, &mut warnings)
        }
    };
    PlannedMode { plan, warnings }
}

fn plan_exclusive(
    index: Option<usize>,
    request: &VideoModeRequest,
    monitors: &[MonitorInfo],
    caps: DisplayCapabilities,
    warnings: &mut Vec<ModeWarning>,
) -> ModePlan {
    if !caps.exclusive_fullscreen {
        warnings.push(ModeWarning::ExclusiveUnsupported);
        return ModePlan::Borderless { monitor: index };
    }
    let Some((index, monitor)) = index.and_then(|i| monitors.get(i).map(|m| (i, m))) else {
        return ModePlan::Borderless { monitor: None };
    };
    match pick_video_mode(&monitor.video_modes, request) {
        Some(video_mode) => {
            if let Some(used) = monitor.video_modes.get(video_mode)
                && used.size != request.size
            {
                warnings.push(ModeWarning::NoExactVideoMode {
                    requested: request.size,
                    used: used.size,
                });
            }
            ModePlan::Exclusive {
                monitor: index,
                video_mode,
            }
        }
        None => {
            warnings.push(ModeWarning::NoVideoModes);
            ModePlan::Borderless { monitor: Some(index) }
        }
    }
}

/// Finds the monitor for `choice`. Falls back to the current monitor, then the primary, then the
/// first; `None` only when there are no monitors.
pub fn resolve_monitor(
    choice: &MonitorChoice,
    monitors: &[MonitorInfo],
    warnings: &mut Vec<ModeWarning>,
) -> Option<usize> {
    if monitors.is_empty() {
        warnings.push(ModeWarning::NoMonitors);
        return None;
    }
    let found = match choice {
        MonitorChoice::Current => monitors.iter().position(|m| m.current),
        MonitorChoice::Primary => monitors.iter().position(|m| m.primary),
        MonitorChoice::Index(i) => (*i < monitors.len()).then_some(*i),
        MonitorChoice::Name(name) => monitors
            .iter()
            .position(|m| m.name.as_deref() == Some(name.as_str())),
    };
    if let Some(i) = found {
        return Some(i);
    }
    if matches!(choice, MonitorChoice::Index(_) | MonitorChoice::Name(_)) {
        warnings.push(ModeWarning::MonitorNotFound(choice.clone()));
    }
    monitors
        .iter()
        .position(|m| m.current)
        .or_else(|| monitors.iter().position(|m| m.primary))
        .or(Some(0))
}

/// Picks the video mode closest to `request`: the exact size if there is one, else the size with
/// the smallest difference; among equal sizes the refresh rate closest to the request (or the
/// highest when none is requested), then the highest bit depth. `None` when `modes` is empty.
pub fn pick_video_mode(modes: &[VideoModeInfo], request: &VideoModeRequest) -> Option<usize> {
    let size_distance = |m: &VideoModeInfo| {
        u64::from(m.size.width.abs_diff(request.size.width))
            + u64::from(m.size.height.abs_diff(request.size.height))
    };
    let refresh_distance = |m: &VideoModeInfo| match request.refresh_millihertz {
        Some(r) => m.refresh_millihertz.abs_diff(r),
        None => u32::MAX - m.refresh_millihertz,
    };
    modes
        .iter()
        .enumerate()
        .min_by_key(|(_, m)| (size_distance(m), refresh_distance(m), u16::MAX - m.bit_depth))
        .map(|(i, _)| i)
}

/// Whether the client should render (PLAT-012): not when minimised, occluded or zero-sized.
/// `minimised` is `None` when the OS cannot tell.
pub fn rendering_allowed(size: PixelSize, minimised: Option<bool>, occluded: bool) -> bool {
    !size.is_empty() && minimised != Some(true) && !occluded
}
