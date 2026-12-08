//! ENG-130's start-up order, recorded step by step.

/// ENG-130's start-up steps, in their order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum StartupStep {
    /// Flags and configuration (ARCH-060).
    Configuration,
    /// Logging (ARCH-120, PLAT-060).
    Logging,
    /// The crash handler (PLAT-061).
    CrashHandler,
    /// The developer-mode check (ENG-081).
    DeveloperMode,
    /// The realm's settings file (SET-033).
    Settings,
    /// The window, unless headless.
    Window,
    /// The GPU device (REN-001), unless headless.
    GpuDevice,
    /// The audio output (AUD-001), unless headless.
    AudioOutput,
    /// The threads (ENG-040).
    Threads,
    /// The start-up loading context: the content, the session set and GST-020.
    LoadingContext,
}

impl StartupStep {
    /// The step's name in the log.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Configuration => "configuration",
            Self::Logging => "logging",
            Self::CrashHandler => "crash_handler",
            Self::DeveloperMode => "developer_mode",
            Self::Settings => "settings",
            Self::Window => "window",
            Self::GpuDevice => "gpu_device",
            Self::AudioOutput => "audio_output",
            Self::Threads => "threads",
            Self::LoadingContext => "loading_context",
        }
    }
}

/// The start-up steps done so far, each recorded when it is done. Every step is logged at debug level (`start-up
/// step`, with its [`StartupStep::name`]); steps done before logging starts are logged once it has.
#[derive(Debug, Default)]
pub struct StartupTrace {
    steps: Vec<StartupStep>,
    logged: usize,
}

impl StartupTrace {
    /// Records `step` as done.
    pub fn record(&mut self, step: StartupStep) {
        self.steps.push(step);
        if tracing::dispatcher::has_been_set() {
            for step in self.steps.get(self.logged..).unwrap_or_default() {
                tracing::debug!(step = step.name(), "start-up step");
            }
            self.logged = self.steps.len();
        }
    }

    /// The steps done so far, in the order they were done.
    #[must_use]
    pub fn steps(&self) -> &[StartupStep] {
        &self.steps
    }
}
