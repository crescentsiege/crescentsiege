//! Platform layer: window, input, files, configuration, logging, crash reports.
//!
//! Specified by spec/specs/03-platform.md (`PLAT-*`) and 02-architecture §6 and §12.

#[cfg(feature = "window")]
pub mod clipboard;
pub mod clock;
pub mod config;
pub mod crash;
pub mod diagnostics;
pub mod fs;
pub mod input;
pub mod log;
pub mod paths;
#[cfg(all(feature = "window", feature = "gpu-diagnostics"))]
pub mod screenshot;
#[cfg(feature = "window")]
pub mod url;
#[cfg(feature = "window")]
pub mod window;
