//! Shared client runtime core (ARCH §2, specs/20).

pub use cs_script::{ScriptHost, Value as RuleValue, View as RuleView};

pub mod assets;
pub mod capture;
pub mod clock;
pub mod frame;
pub mod front_scene;
pub mod hot_reload;
pub mod loading;
pub mod pacing;
pub mod scene;
pub mod sets;
pub mod sounds;
pub mod stats;
pub mod tasks;
#[cfg(test)]
mod test_process;
