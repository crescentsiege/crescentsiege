//! The asset entries a [`TextureCache`](super::TextureCache)'s textures are, when its host has an asset manager
//! (ENG-050, ENG-060, ENG-062, ENG-064).
//!
//! A [`TextureLedger`] makes each texture, and each texture sequence (TEX-020), an entry of the host's manager, and
//! may take the cache's work: each new entry's load ([`TextureLedger::load`]: a texture's read and preparation, or a
//! sequence's descriptor read) and a texture prepared again at another quality ([`TextureLedger::prepare_again`]) is
//! a [`LoadJob`] the host runs on its worker pool (ENG-040, ENG-042), so the manager marks the entry `loading` when
//! its load starts and holds both back as any other load (ENG-051, ENG-065). A sequence's frames are requested as its
//! dependencies ([`TextureLedger::request_frame`], ENG-053). A ledger that takes none leaves them to the cache's own
//! workers. Either way the cache uploads within the frame's budget. Every request asks the ledger for a
//! [`TextureHold`], which each [`TextureHandle`](super::TextureHandle) of the request carries, so the entry is
//! referenced while any handle lives. The cache gives the entry a [`TextureKeeper`], which keeps the texture's slot,
//! and with it its GPU texture, alive while the entry exists: after the last handle goes the texture stays resident
//! for the entry's keep time, and a new request in that time takes it back. When the manager releases the entry, at
//! the end of its keep time or evicted over budget, it drops the keeper, and the GPU texture is freed. The cache
//! reports each texture's end: resident with the GPU bytes it was allocated with, or failed.

use std::any::Any;
use std::fmt;
use std::sync::Arc;

use crate::resources::{AssetId, LoadJob, Scheduled};
use crate::texture::TextureSlot;
use crate::texture::sequence::SequenceSlot;

/// The counted reference to a texture's entry that every handle of one request carries (ENG-050): the entry is
/// referenced while any of them lives.
#[derive(Clone)]
pub struct TextureHold {
    /// Kept, never read: dropping the last clone drops the host's handle.
    _reference: Arc<dyn Any + Send + Sync>,
}

impl TextureHold {
    /// A hold that keeps `reference` (the host's handle to the entry) until the last handle carrying it is dropped.
    pub fn new(reference: impl Any + Send + Sync) -> Self {
        Self {
            _reference: Arc::new(reference),
        }
    }
}

impl fmt::Debug for TextureHold {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TextureHold")
    }
}

/// What keeps a texture resident while its entry exists, referenced or not (ENG-062): the cache's slot, with its
/// GPU texture and the version being uploaded to replace it, or a sequence's, with its descriptor and its frames'
/// handles. Dropping the last keeper and the last handle frees them.
pub struct TextureKeeper(Kept);

enum Kept {
    Texture(Arc<TextureSlot>),
    Sequence(Arc<SequenceSlot>),
}

impl TextureKeeper {
    pub(crate) fn new(slot: &Arc<TextureSlot>) -> Self {
        Self(Kept::Texture(Arc::clone(slot)))
    }

    pub(crate) fn sequence(slot: &Arc<SequenceSlot>) -> Self {
        Self(Kept::Sequence(Arc::clone(slot)))
    }
}

impl fmt::Debug for TextureKeeper {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let id = match &self.0 {
            Kept::Texture(slot) => &slot.id,
            Kept::Sequence(slot) => &slot.id,
        };
        f.debug_tuple("TextureKeeper").field(id).finish()
    }
}

/// A texture request's entry.
#[derive(Debug)]
pub struct TextureEntry {
    pub hold: TextureHold,
    /// Whether the request made a new entry, whose end the cache must report even when its slot already finished.
    pub new: bool,
}

/// The host's asset manager as the texture cache sees it (ENG-050). Called on the frame thread only.
pub trait TextureLedger: Send {
    /// A request for texture or texture sequence `id`, sharing its entry if there is one; `keeper` is kept with the
    /// entry until the entry is released.
    fn request(&mut self, id: &AssetId, keeper: TextureKeeper) -> TextureEntry;

    /// A request for texture `id`, a frame of texture sequence `sequence` (TEX-020), which requests its frames with
    /// its own class (ENG-053): when the sequence's descriptor is read, and again whenever the sequence is requested
    /// again, so a frame is raised with it (Q-1648). By default a request as any other.
    fn request_frame(&mut self, sequence: &AssetId, id: &AssetId, keeper: TextureKeeper) -> TextureEntry {
        let _ = sequence;
        self.request(id, keeper)
    }

    /// The texture is resident: its last level was uploaded, now with `bytes` of GPU memory. Reported again when a
    /// version at another quality replaces it (ENG-066), with the new version's bytes. A sequence is resident once its
    /// descriptor is read, with the bytes the parsed descriptor and its frames' handles hold; its frames are entries
    /// of their own.
    fn resident(&mut self, id: &AssetId, bytes: u64);

    /// The texture's load failed with `error`; its holders draw its stand-in (ENG-056).
    fn failed(&mut self, id: &AssetId, error: &str);

    /// The load of texture or texture sequence `id`'s new entry, just requested: read and prepare it, or read and
    /// parse the sequence's descriptor (ENG-052, ENG-060). By default the cache's own workers run it.
    fn load(&mut self, id: &AssetId, job: LoadJob) -> Scheduled {
        let _ = id;
        Scheduled::Own(job)
    }

    /// Resident texture `id` prepared again at another quality (ENG-066); `None` when the host took the job, else the
    /// job back for the cache's own workers (the default).
    fn prepare_again(&mut self, id: &AssetId, job: LoadJob) -> Option<LoadJob> {
        let _ = id;
        Some(job)
    }

    /// Texture or texture sequence `id` read and prepared again because its file changed (ENG-085); `None` when the
    /// host took the job, else the job back for the cache's own workers. By default as [`Self::prepare_again`].
    fn reload(&mut self, id: &AssetId, job: LoadJob) -> Option<LoadJob> {
        self.prepare_again(id, job)
    }
}
