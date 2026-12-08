//! Playback records for tests and reference captures (T-AUD-04, T-AUD-05).

use crate::{
    listener::{Attenuation, Listener},
    mixer::{Play, SAMPLE_RATE},
};

/// Runtime voice kinds (AUD-010).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceKind {
    Ui,
    Positional,
    Stream,
}

/// One accepted trigger for testing or capture (AUD-010, AUD-021, T-AUD-04, T-AUD-05).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SoundLog {
    /// Mixer time in seconds since the start of the test or capture. A busy UI voice can queue
    /// the trigger for later playback (AUD-011).
    pub time: f64,
    /// Sound table row ID (AUF-010).
    pub sound_id: u32,
    pub voice_kind: VoiceKind,
    /// World position in metres for a positional voice.
    pub position: Option<[f32; 3]>,
    /// Requested linear voice gain with distance and rear attenuation, before fades and bus gains.
    pub gain: f32,
    /// Pan from −1 (left) to +1 (right), with 0 at centre.
    pub pan: f32,
}

/// Optional capture buffer owned by the caller on the audio worker.
#[derive(Debug)]
pub struct SoundProbe {
    start_frame: u64,
    records: Vec<SoundLog>,
}

impl SoundProbe {
    pub fn new(start_frame: u64) -> Self {
        Self {
            start_frame,
            records: Vec::new(),
        }
    }

    pub fn records(&self) -> &[SoundLog] {
        &self.records
    }

    pub fn drain(&mut self) -> impl Iterator<Item = SoundLog> + '_ {
        self.records.drain(..)
    }

    pub(super) fn record(&mut self, frame: u64, play: Play, listener: Listener, curve: Attenuation) {
        let voice_kind = play.target.kind();
        let position = (voice_kind == VoiceKind::Positional)
            .then_some(play.position)
            .flatten();
        let (distance, pan) = position.map_or((1.0, 0.0), |position| {
            let gain = listener.spatial_gain(position, curve);
            (gain.distance, gain.pan)
        });
        let gain = if play.gain.is_finite() {
            play.gain.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.records.push(SoundLog {
            time: frame.saturating_sub(self.start_frame) as f64 / f64::from(SAMPLE_RATE),
            sound_id: play.sound_id,
            voice_kind,
            position,
            gain: gain * distance,
            pan,
        });
    }
}
