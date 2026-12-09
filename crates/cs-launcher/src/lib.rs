//! Launcher services and the headless view model.
#![forbid(unsafe_code)]

pub mod cache;
pub mod crash;
pub mod desktop;
pub mod files;
pub mod http;
pub mod instance;
pub mod news;
pub mod play;
mod realm_record;
pub mod realms;
pub mod settings;
mod spawn;
pub mod startup;
pub mod strings;
// Only the window's tests read captured log lines.
#[cfg(test)]
#[cfg(feature = "window")]
mod test_process;
pub mod ui;
pub mod update;

pub use cs_platform::clock::{ManualClock, SystemClock, TimeSource};

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

fn read_bounded(path: &Path, max: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take((max as u64).saturating_add(1))
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}
