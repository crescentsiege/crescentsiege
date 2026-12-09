//! The class asset requests made through a cache's ledger have (ENG-067).
//!
//! Textures and meshes load in their caches, which ask their ledgers for the asset manager's entries
//! ([`ManagedTextures`](super::textures::ManagedTextures), [`ManagedMeshes`](super::meshes::ManagedMeshes)); the
//! cache's request call does not carry a class. [`RequestClasses`] is the class those requests have now, shared
//! between the ledgers and the code that knows the need it requests for: zone entry, an effect's first use, a window
//! being opened, the UI's icons. A hosted scene's texture and mesh ledgers share one, so a request site's class covers
//! both.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use crate::tasks::TaskClass;

/// The class the requests of the ledgers that share it have now (ENG-067).
#[derive(Debug, Clone)]
pub struct RequestClasses(Arc<AtomicU8>);

impl RequestClasses {
    /// Classes whose requests have `class` until changed.
    pub fn new(class: TaskClass) -> Self {
        Self(Arc::new(AtomicU8::new(Self::index(class))))
    }

    fn index(class: TaskClass) -> u8 {
        TaskClass::ALL
            .iter()
            .position(|each| *each == class)
            .and_then(|index| u8::try_from(index).ok())
            .unwrap_or_default()
    }

    /// The class requests have now.
    pub fn get(&self) -> TaskClass {
        TaskClass::ALL
            .get(usize::from(self.0.load(Ordering::Relaxed)))
            .copied()
            .unwrap_or(TaskClass::Normal)
    }

    /// Makes the following requests `class`; returns the class they had.
    pub fn set(&self, class: TaskClass) -> TaskClass {
        let previous = self.get();
        self.0.store(Self::index(class), Ordering::Relaxed);
        previous
    }

    /// Runs `request` with the requests `class`, then restores the class they had.
    pub fn with<T>(&self, class: TaskClass, request: impl FnOnce() -> T) -> T {
        let previous = self.set(class);
        let result = request();
        self.set(previous);
        result
    }
}
