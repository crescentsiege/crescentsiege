//! The Crescent Siege server library.
//!
//! Provides the M5 server base:
//! - [`config`]: layered, schema-checked configuration (`ARCH-060` to `ARCH-063`).
//! - [`content`]: release resolution, profile API verification and `check-content` (`SRV-004`, `PKG-072`).
//! - [`admin`]: offline administrative commands (`SRV-002`, `ACC-006` to `ACC-008`, `CHA-004`, `CHA-008`).
//! - [`server`]: the [`server::Server`] runtime and login listener (`SRV-001`, `NET-003`).
//! - [`ops`]: graceful shutdown, the status line and the status socket with live admin
//!   commands (`SRV-003`, `SRV-030`, `SRV-031`).

pub mod admin;
mod chat;
pub mod clans;
mod clock;
pub mod config;
pub mod content;
pub mod data;
mod database;
mod event_rooms;
pub mod extensions;
mod gm;
pub mod logging;
pub mod login;
pub mod mall;
mod net;
mod notice_args;
pub mod ops;
mod panics;
pub mod report;
mod retention;
pub mod server;
mod social;
#[cfg(test)]
mod test_process;
mod war;
mod world;
mod zone;

mod inventory;

pub use zone::rules_provider;
pub use zone::skills;
