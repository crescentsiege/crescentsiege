//! Shared capture manifests and TST-010 image comparison.
//!
//! [`model::parse`] reads and validates REF-010 manifests. [`images`] compares
//! rendered and reference frames using the manifest's masks and tolerance.

pub mod front;
pub mod images;
pub mod model;

mod select;
pub mod world;
