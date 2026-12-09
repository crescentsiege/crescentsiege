//! Texture sequence handles and unified texture/sequence asset handles (TEX-020, TEX-021).

use std::sync::{Arc, Mutex};

use cs_formats::texture::sequence::{LoopMode, Sequence, frame_at as sequence_frame_at};

use crate::resources::AssetId;
use crate::texture::format::TextureViewKind;
use crate::texture::placeholder::DefaultPlaceholders;
use crate::texture::{LoadState, TextureHandle, TextureHold};

#[derive(Debug)]
pub(crate) enum SequenceState {
    Loading,
    Ready {
        sequence: Sequence,
        frames: Vec<TextureHandle>,
    },
    Failed,
}

#[derive(Debug)]
pub(crate) struct SequenceSlot {
    pub id: AssetId,
    pub defaults: Arc<DefaultPlaceholders>,
    pub state: Mutex<SequenceState>,
    /// The texture group whose request created the sequence; its frames load in that group.
    pub group: Option<crate::texture::TextureGroup>,
}

/// The bytes a read sequence holds: its parsed descriptor and its frames' handles; the frames' textures are charged
/// to their own entries (ENG-060).
pub(crate) fn held_bytes(sequence: &Sequence, frames: &[TextureHandle]) -> u64 {
    let names: usize = sequence.frames().iter().map(String::capacity).sum();
    let bytes = std::mem::size_of::<Sequence>()
        + names
        + std::mem::size_of_val(sequence.frames())
        + std::mem::size_of_val(frames);
    u64::try_from(bytes).unwrap_or(u64::MAX)
}

/// Shared handle to a `.cstexseq` texture sequence (TEX-020, TEX-021).
///
/// Releasing the last clone drops the sequence and releases its references to all frame textures
/// (REN-003).
#[derive(Debug, Clone)]
pub struct TextureSequenceHandle {
    slot: Arc<SequenceSlot>,
    expected_kind: TextureViewKind,
    /// The request's hold on the sequence's asset entry, in a cache with a ledger: kept, never read.
    _hold: Option<TextureHold>,
}

impl TextureSequenceHandle {
    pub(crate) fn new(
        slot: Arc<SequenceSlot>,
        expected_kind: TextureViewKind,
        hold: Option<TextureHold>,
    ) -> Self {
        Self {
            slot,
            expected_kind,
            _hold: hold,
        }
    }

    pub fn id(&self) -> &AssetId {
        &self.slot.id
    }

    /// Returns whether another sequence handle shares the same cached sequence resource.
    pub fn shares_resource(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.slot, &other.slot)
    }

    /// Returns the view for the frame active at `time_seconds`, or a placeholder until that frame
    /// (and the sequence descriptor) is ready (TEX-021).
    pub fn view_at(&self, time_seconds: f64) -> wgpu::TextureView {
        let state = self.slot.state.lock().unwrap_or_else(|e| e.into_inner());
        if let SequenceState::Ready { sequence, frames } = &*state {
            let index = sequence_frame_at(sequence, time_seconds);
            if let Some(frame) = frames.get(index) {
                return frame.view();
            }
        }
        self.slot.defaults.view(self.expected_kind)
    }

    /// Returns the frame [`TextureHandle`] selected at `time_seconds` once the descriptor has loaded.
    pub fn frame_at(&self, time_seconds: f64) -> Option<TextureHandle> {
        let state = self.slot.state.lock().unwrap_or_else(|e| e.into_inner());
        if let SequenceState::Ready { sequence, frames } = &*state {
            let index = sequence_frame_at(sequence, time_seconds);
            return frames.get(index).cloned();
        }
        None
    }

    /// Returns all frame handles once the sequence descriptor has loaded.
    pub fn frames(&self) -> Option<Vec<TextureHandle>> {
        let state = self.slot.state.lock().unwrap_or_else(|e| e.into_inner());
        if let SequenceState::Ready { frames, .. } = &*state {
            return Some(frames.clone());
        }
        None
    }

    pub fn frame_rate(&self) -> Option<f64> {
        let state = self.slot.state.lock().unwrap_or_else(|e| e.into_inner());
        if let SequenceState::Ready { sequence, .. } = &*state {
            return Some(sequence.frame_rate());
        }
        None
    }

    pub fn loop_mode(&self) -> Option<LoopMode> {
        let state = self.slot.state.lock().unwrap_or_else(|e| e.into_inner());
        if let SequenceState::Ready { sequence, .. } = &*state {
            return Some(sequence.loop_mode());
        }
        None
    }

    /// True once the sequence descriptor and every frame texture are uploaded and ready.
    pub fn is_ready(&self) -> bool {
        let state = self.slot.state.lock().unwrap_or_else(|e| e.into_inner());
        match &*state {
            SequenceState::Ready { frames, .. } => frames.iter().all(TextureHandle::is_ready),
            SequenceState::Loading | SequenceState::Failed => false,
        }
    }

    /// Overall load state of the sequence descriptor and its frames.
    pub fn state(&self) -> LoadState {
        let state = self.slot.state.lock().unwrap_or_else(|e| e.into_inner());
        match &*state {
            SequenceState::Loading => LoadState::Loading,
            SequenceState::Failed => LoadState::Failed,
            SequenceState::Ready { frames, .. } => {
                if frames.iter().any(|frame| frame.state() == LoadState::Loading) {
                    LoadState::Loading
                } else if frames.iter().any(|frame| frame.state() == LoadState::Failed) {
                    LoadState::Failed
                } else {
                    LoadState::Ready
                }
            }
        }
    }
}

/// Either a still KTX2 texture or an animated `.cstexseq` texture sequence (TEX-020).
///
/// Materials may bind a sequence anywhere a still texture is accepted.
#[derive(Debug, Clone)]
pub enum TextureAsset {
    Static(TextureHandle),
    Sequence(TextureSequenceHandle),
}

impl TextureAsset {
    pub fn id(&self) -> &AssetId {
        match self {
            Self::Static(handle) => handle.id(),
            Self::Sequence(sequence) => sequence.id(),
        }
    }

    /// Returns the active texture view at `time_seconds` (for static textures, `time_seconds` is ignored).
    pub fn view_at(&self, time_seconds: f64) -> wgpu::TextureView {
        match self {
            Self::Static(handle) => handle.view(),
            Self::Sequence(sequence) => sequence.view_at(time_seconds),
        }
    }

    pub fn is_ready(&self) -> bool {
        match self {
            Self::Static(handle) => handle.is_ready(),
            Self::Sequence(sequence) => sequence.is_ready(),
        }
    }

    pub fn state(&self) -> LoadState {
        match self {
            Self::Static(handle) => handle.state(),
            Self::Sequence(sequence) => sequence.state(),
        }
    }
}
