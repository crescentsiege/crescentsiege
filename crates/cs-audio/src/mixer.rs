//! Sample-clock mixer and voice policy (AUD-002, AUD-003, AUD-010 to AUD-013).
//!
//! Own the mixer on a control or audio worker thread. Its render calls may decode, seek and
//! release sources. The device callback reads pre-mixed frames from the output ring instead. A stream
//! given as a [`StreamFeed`] is decoded ahead by a worker, so rendering it only copies samples (AUD-003).

use std::{collections::HashMap, io, time::Duration};

use crate::{
    PcmSource, VoiceKind,
    listener::{Attenuation, Listener},
};

mod feed;
mod gains;
mod pcm;
mod reverb;
#[cfg(test)]
pub(crate) mod tests;

pub use feed::{REFILL_BELOW, Refill, STREAM_AHEAD, StreamFeed, StreamFill, StreamRefill};
pub use gains::{Group, Settings};
pub use pcm::{Clip, ClipLoad, Hold, LoadingClip};

use gains::{GroupGains, Ramp, fade_frames, unit_gain};
use pcm::Stream;
use reverb::Hall;

pub const SAMPLE_RATE: u32 = 48_000;
/// How long after its request a sound still starts when its clip was not ready: `engine.sound_late_max`'s default
/// (ENG-068, ENG-140).
pub const DEFAULT_LATE_MAX: Duration = Duration::from_millis(500);
pub type StereoFrame = [f32; 2];
pub(crate) type GroupFrame = [[f64; 2]; 3];

pub(crate) fn sum_groups(groups: GroupFrame) -> StereoFrame {
    let (mut left, mut right) = (0.0, 0.0);
    for [l, r] in groups {
        left += l;
        right += r;
    }
    [left.clamp(-1.0, 1.0) as f32, right.clamp(-1.0, 1.0) as f32]
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Reverb {
    #[default]
    Off,
    Hall,
}

/// Profile settings for the mixer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Config {
    pub max_voices: u16,
    pub attenuation: Attenuation,
    pub reverb: Reverb,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_voices: 64,
            attenuation: Attenuation::default(),
            reverb: Reverb::Off,
        }
    }
}

/// Identifies the call site's voice policy and any reusable slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VoiceTarget {
    Ui,
    Character {
        character: u64,
        slot: u8,
    },
    /// `asset` is the asset cache's stable identity, shared by aliased sound rows.
    Effect {
        asset: u64,
    },
    /// A distinct positional instance for each trigger.
    OneShot,
    /// A distinct centred instance, for non-positional one-shots such as quest voices.
    UiOneShot,
    /// A caller-owned slot ID, distinct for simultaneous streams.
    Stream {
        slot: u64,
    },
}

impl VoiceTarget {
    #[must_use]
    pub fn kind(self) -> VoiceKind {
        match self {
            Self::Ui | Self::UiOneShot => VoiceKind::Ui,
            Self::Character { .. } | Self::Effect { .. } | Self::OneShot => VoiceKind::Positional,
            Self::Stream { .. } => VoiceKind::Stream,
        }
    }
}

/// Complete parameters for one trigger. Times count from the current mixer frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Play {
    pub sound_id: u32,
    pub target: VoiceTarget,
    pub group: Group,
    pub gain: f32,
    /// For positional voices, `None` keeps the slot's last position, or starts at the origin.
    pub position: Option<[f32; 3]>,
    /// `None` uses the voice kind's default. UI voices always play once.
    pub looping: Option<bool>,
    pub fade_in: Duration,
    /// Sound table override. A full set reuses the voice that started first.
    pub max_instances: u8,
}

impl Play {
    #[must_use]
    pub fn new(sound_id: u32, target: VoiceTarget, group: Group) -> Self {
        Self {
            sound_id,
            target,
            group,
            gain: 1.0,
            position: None,
            looping: None,
            fade_in: Duration::ZERO,
            max_instances: 0,
        }
    }

    /// Whether the voice loops: never for UI voices, by default for streams (AUD-011).
    #[must_use]
    pub fn loops(&self) -> bool {
        let kind = self.target.kind();
        kind != VoiceKind::Ui && self.looping.unwrap_or(kind == VoiceKind::Stream)
    }
}

/// What an asset provider has for a stream: a decoder the mixer pulls from as it renders (hosts without a worker
/// pool), or a feed that a worker opens and decodes ahead (AUD-003, ENG-042).
pub enum StreamLoad {
    Decoder(Box<dyn PcmSource>),
    Feed(StreamFeed),
}

impl std::fmt::Debug for StreamLoad {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Decoder(_) => f.debug_struct("Decoder").finish_non_exhaustive(),
            Self::Feed(feed) => f.debug_tuple("Feed").field(feed).finish(),
        }
    }
}

impl From<Box<dyn PcmSource>> for StreamLoad {
    fn from(source: Box<dyn PcmSource>) -> Self {
        Self::Decoder(source)
    }
}

impl From<StreamFeed> for StreamLoad {
    fn from(feed: StreamFeed) -> Self {
        Self::Feed(feed)
    }
}

/// Handle of an active voice, valid until it ends or is stolen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VoiceId(u64);

/// Active playback, player gains and a clock counting rendered frames.
#[derive(Debug)]
pub struct Mixer {
    config: Config,
    settings: Settings,
    gains: GroupGains,
    group_epochs: [u64; 3],
    listener: Listener,
    voices: Vec<Voice>,
    stolen_voices: u64,
    positions: HashMap<VoiceTarget, [f32; 3]>,
    hall: Option<Box<[Hall; 3]>>,
    frame: u64,
    serial: u64,
    stream_error: Option<(u32, io::Error)>,
    /// Plays waiting for their clips (ENG-068), in request order.
    late: Vec<Late>,
    /// `engine.sound_late_max` in frames.
    late_max: u64,
    late_dropped: u64,
    /// Stream plays waiting for their opens (AUD-003), in request order.
    opening: Vec<Opening>,
}

/// A stream play whose feed is still opening. It has no deadline: it starts whenever its first chunk is decoded.
#[derive(Debug)]
struct Opening {
    id: VoiceId,
    play: Play,
    feed: StreamFeed,
}

/// A play asked for before its clip was ready (ENG-068).
#[derive(Debug)]
struct Late {
    id: VoiceId,
    play: Play,
    clip: LoadingClip,
    /// The mixer frame of the request.
    requested: u64,
}

impl Mixer {
    pub fn new(config: Config, settings: Settings) -> io::Result<Self> {
        config.attenuation.validate()?;
        if config.max_voices == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "max_voices must be positive",
            ));
        }
        let settings = settings.checked();
        Ok(Self {
            config,
            settings,
            gains: GroupGains::new(settings),
            group_epochs: [0; 3],
            listener: Listener::default(),
            voices: Vec::with_capacity(usize::from(config.max_voices)),
            stolen_voices: 0,
            positions: HashMap::new(),
            hall: (config.reverb == Reverb::Hall).then(|| Box::new(Group::ALL.map(|_| Hall::new()))),
            frame: 0,
            serial: 0,
            stream_error: None,
            late: Vec::new(),
            late_max: fade_frames(DEFAULT_LATE_MAX),
            late_dropped: 0,
            opening: Vec::new(),
        })
    }

    /// Sets how long after its request a play whose clip was not ready may still start: `engine.sound_late_max`
    /// (ENG-068). It applies to the plays already waiting too.
    pub fn set_late_max(&mut self, late_max: Duration) {
        self.late_max = fade_frames(late_max);
    }

    /// `engine.sound_late_max`, to whole mixer frames.
    #[must_use]
    pub fn late_max(&self) -> Duration {
        Duration::from_nanos(self.late_max.saturating_mul(1_000_000_000) / u64::from(SAMPLE_RATE))
    }

    /// Plays dropped since start because their clips were not ready within `engine.sound_late_max` (ENG-068).
    #[must_use]
    pub fn late_dropped(&self) -> u64 {
        self.late_dropped
    }

    /// Plays waiting for their clips (ENG-068).
    #[must_use]
    pub fn waiting(&self) -> usize {
        self.late.len()
    }

    /// Stream plays waiting for their opens (AUD-003).
    #[must_use]
    pub fn opening(&self) -> usize {
        self.opening.len()
    }

    /// How much a fed stream's voice has decoded ahead of its playback (AUD-003), including while it opens.
    /// `None` for other voices.
    #[must_use]
    pub fn stream_ahead(&self, id: VoiceId) -> Option<Duration> {
        self.voices
            .iter()
            .find(|voice| voice.id == id)
            .and_then(|voice| match &voice.source {
                Source::Feed(feed) => Some(feed.ahead()),
                _ => None,
            })
            .or_else(|| {
                self.opening
                    .iter()
                    .find(|opening| opening.id == id)
                    .map(|opening| opening.feed.ahead())
            })
    }

    /// Current playing voices and total voices replaced due to the mixer limit.
    pub fn voice_counts(&self) -> (usize, u64) {
        (self.voices.len(), self.stolen_voices)
    }

    #[must_use]
    pub fn frame(&self) -> u64 {
        self.frame
    }

    #[must_use]
    pub fn settings(&self) -> Settings {
        self.settings
    }

    /// Apply player sliders, switches and current background state.
    pub fn set_settings(&mut self, settings: Settings) {
        let settings = settings.checked();
        self.voices.retain_mut(|voice| {
            if voice
                .pending
                .as_ref()
                .is_some_and(|pending| !settings.enabled(pending.play.group))
            {
                voice.pending = None;
            }
            settings.enabled(voice.play.group) || voice.resume_pending(self.frame)
        });
        self.late.retain(|late| settings.enabled(late.play.group));
        self.opening
            .retain(|opening| settings.enabled(opening.play.group));
        for (index, (group, epoch)) in Group::ALL.into_iter().zip(&mut self.group_epochs).enumerate() {
            if !settings.enabled(group) && self.settings.enabled(group) {
                *epoch = epoch.wrapping_add(1);
                if let Some(hall) = self.hall.as_mut().and_then(|hall| hall.get_mut(index)) {
                    hall.clear();
                }
            }
        }
        self.gains.set_background(settings);
        self.settings = settings;
    }

    /// Update once per game frame with the character's feet and heading.
    pub fn set_listener(&mut self, listener: Listener) {
        self.listener = listener;
        for voice in &mut self.voices {
            voice.set_spatial(listener, self.config.attenuation);
        }
    }

    pub(crate) fn listener(&self) -> Listener {
        self.listener
    }

    /// Discard the cached position when a character slot or cached effect asset is retired.
    pub fn forget_position(&mut self, target: VoiceTarget) {
        self.positions.remove(&target);
    }

    pub(crate) fn release_slot(&mut self, target: VoiceTarget) {
        self.voices.retain(|voice| voice.play.target != target);
        self.late.retain(|late| late.play.target != target);
        self.opening.retain(|opening| opening.play.target != target);
        self.forget_position(target);
    }

    /// Trigger a UI or positional voice. A muted group or saturated mix can reject the trigger.
    pub fn play_clip(&mut self, play: Play, clip: Clip) -> io::Result<Option<VoiceId>> {
        if play.target.kind() == VoiceKind::Stream {
            return Err(wrong_source());
        }
        self.play(play, || Ok(Source::Clip(clip, 0)), None)
    }

    /// Trigger a UI or positional voice whose clip may still be loading (ENG-068). A ready clip plays at once, as
    /// [`Self::play_clip`]. Otherwise the play waits, under a voice ID that [`Self::is_playing`] and [`Self::stop`]
    /// know, and starts from its beginning as soon as the clip is ready if that is within
    /// [`Self::set_late_max`] of the request; past that it is dropped and counted ([`Self::late_dropped`]). A load
    /// that fails drops its plays; the loader reports the failure. The clip's or load's [`Hold`] stays with the play
    /// while it waits and with its voice while it plays, and is dropped when the voice ends, is stopped or replaced,
    /// or the play is dropped.
    pub fn play_load(&mut self, play: Play, clip: ClipLoad) -> io::Result<Option<VoiceId>> {
        let loading = match clip {
            ClipLoad::Ready(clip) => return self.play_clip(play, clip),
            ClipLoad::Loading(loading) => loading,
        };
        if play.target.kind() == VoiceKind::Stream {
            return Err(wrong_source());
        }
        if let Some(clip) = loading.result() {
            return self.play_clip(play, clip?);
        }
        if !self.settings.enabled(play.group) {
            return Ok(None);
        }
        let id = VoiceId(self.next_serial()?);
        self.late.push(Late {
            id,
            play,
            clip: loading,
            requested: self.frame,
        });
        Ok(Some(id))
    }

    /// Trigger a progressively decoded voice. Every accepted trigger seeks its source to frame zero.
    pub fn play_stream(&mut self, play: Play, source: Box<dyn PcmSource>) -> io::Result<Option<VoiceId>> {
        if play.target.kind() != VoiceKind::Stream {
            return Err(wrong_source());
        }
        self.play(play, || Stream::new(source).map(Source::Stream), None)
    }

    /// Trigger a stream voice that a worker opens and decodes ahead (AUD-003). Its voice ID is returned at once:
    /// [`Self::is_playing`] and [`Self::stop`] know it while the feed opens, and the voice starts from the beginning
    /// as soon as the open's first chunk is decoded, with no deadline. Until then a voice already playing on the
    /// same stream slot keeps playing, and the new one replaces it under the same ID, as a restart does (AUD-011). A
    /// failed open drops the play; the opener reports the failure.
    pub fn play_feed(&mut self, play: Play, feed: StreamFeed) -> io::Result<Option<VoiceId>> {
        if play.target.kind() != VoiceKind::Stream {
            return Err(wrong_source());
        }
        if !self.settings.enabled(play.group) {
            return Ok(None);
        }
        // A new play on the slot replaces one still opening there, under its ID.
        let replaced = self
            .opening
            .iter()
            .position(|opening| opening.play.target == play.target)
            .map(|index| self.opening.remove(index).id);
        match feed.opened() {
            Some(Ok(())) => {
                return self.play(play, || Ok(Source::Feed(feed)), replaced.map(|id| id.0));
            }
            Some(Err(_)) => return Ok(None),
            None => {}
        }
        // A restart keeps the slot's voice ID, as play_stream's does.
        let id = match replaced {
            Some(id) => id,
            None => match self.voices.iter().find(|voice| voice.play.target == play.target) {
                Some(voice) => voice.id,
                None => VoiceId(self.next_serial()?),
            },
        };
        self.opening.push(Opening { id, play, feed });
        Ok(Some(id))
    }

    /// Trigger a stream voice from whatever the asset provider has for it ([`Self::play_stream`] or
    /// [`Self::play_feed`]).
    pub fn play_stream_load(&mut self, play: Play, stream: StreamLoad) -> io::Result<Option<VoiceId>> {
        match stream {
            StreamLoad::Decoder(source) => self.play_stream(play, source),
            StreamLoad::Feed(feed) => self.play_feed(play, feed),
        }
    }

    fn next_serial(&mut self) -> io::Result<u64> {
        self.serial = self
            .serial
            .checked_add(1)
            .ok_or_else(|| io::Error::other("voice ID exhausted"))?;
        Ok(self.serial)
    }

    /// `serial` is a waiting play's reserved ID (ENG-068); `None` takes the next one.
    fn play(
        &mut self,
        play: Play,
        source: impl FnOnce() -> io::Result<Source>,
        serial: Option<u64>,
    ) -> io::Result<Option<VoiceId>> {
        if !self.settings.enabled(play.group) {
            return Ok(None);
        }

        let reuse = self.reusable_voice(play);
        let at_limit = self.voices.len() >= usize::from(self.config.max_voices);
        let replace = reuse.or_else(|| at_limit.then(|| self.quietest_positional()).flatten());
        if at_limit && replace.is_none() {
            return Ok(None);
        }

        let source = source()?;
        let serial = match serial {
            Some(serial) => serial,
            None => self.next_serial()?,
        };
        let last_position = reuse
            .and_then(|index| self.voices.get(index))
            .filter(|voice| voice.play.target.kind() == VoiceKind::Positional)
            .map(|voice| voice.position);
        let position = self.position(play, last_position);
        let mut next = Voice::new(VoiceId(serial), play, source, position, self.frame);
        next.set_spatial(self.listener, self.config.attenuation);

        if let Some(voice) = replace.and_then(|index| self.voices.get_mut(index)) {
            if reuse.is_some() && voice.play.target.kind() == play.target.kind() {
                next.id = voice.id;
                if play.target.kind() == VoiceKind::Ui {
                    voice.pending = Some(Pending {
                        play,
                        source: next.source,
                        serial,
                    });
                    return Ok(Some(voice.id));
                }
            }
            if reuse.is_none() {
                self.stolen_voices = self.stolen_voices.saturating_add(1);
            }
            let id = next.id;
            *voice = next;
            Ok(Some(id))
        } else {
            let id = next.id;
            self.voices.push(next);
            Ok(Some(id))
        }
    }

    fn position(&mut self, play: Play, last_position: Option<[f32; 3]>) -> [f32; 3] {
        if !matches!(
            play.target,
            VoiceTarget::Character { .. } | VoiceTarget::Effect { .. }
        ) {
            return play.position.or(last_position).unwrap_or_default();
        }
        if let Some(position) = play.position {
            self.positions.insert(play.target, position);
            position
        } else {
            self.positions
                .get(&play.target)
                .copied()
                .or(last_position)
                .unwrap_or_default()
        }
    }

    fn reusable_voice(&self, play: Play) -> Option<usize> {
        if play.max_instances > 0 {
            let matching = self
                .voices
                .iter()
                .enumerate()
                .filter(|(_, voice)| voice.play.sound_id == play.sound_id);
            let mut count = 0;
            let oldest = matching
                .inspect(|_| count += 1)
                .min_by_key(|(_, voice)| voice.started);
            return (count >= usize::from(play.max_instances))
                .then_some(oldest)
                .flatten()
                .map(|(index, _)| index);
        }
        self.voices.iter().position(|voice| match play.target {
            VoiceTarget::Ui => voice.play.target == VoiceTarget::Ui && voice.play.sound_id == play.sound_id,
            VoiceTarget::OneShot | VoiceTarget::UiOneShot => false,
            _ => voice.play.target == play.target,
        })
    }

    fn quietest_positional(&self) -> Option<usize> {
        self.voices
            .iter()
            .enumerate()
            .filter(|(_, v)| v.play.target.kind() == VoiceKind::Positional)
            .map(|(i, v)| {
                (
                    i,
                    v.distance * v.fade.value() * self.gains.volume(v.play.group),
                    v.started,
                )
            })
            .min_by(|(_, a, a_start), (_, b, b_start)| a.total_cmp(b).then(a_start.cmp(b_start)))
            .map(|(i, _, _)| i)
    }

    /// Whether the voice plays. A play waiting for its clip (ENG-068) counts until it starts or is dropped, and a
    /// stream play waiting for its open (AUD-003) until it starts or its open fails.
    #[must_use]
    pub fn is_playing(&self, id: VoiceId) -> bool {
        self.voices.iter().any(|voice| voice.id == id)
            || self.late.iter().any(|late| late.id == id)
            || self.opening.iter().any(|opening| opening.id == id)
    }

    /// Stop a voice and cancel its pending UI trigger. A paused stream's next trigger seeks to zero. A play waiting
    /// for its clip (ENG-068) or a stream play waiting for its open (AUD-003) is cancelled, fade or not: it has not
    /// sounded, so its fade-out would be silent.
    pub fn stop(&mut self, id: VoiceId, fade_out: Duration) {
        self.late.retain(|late| late.id != id);
        self.opening.retain(|opening| opening.id != id);
        let Some(index) = self.voices.iter().position(|voice| voice.id == id) else {
            return;
        };
        if fade_out.is_zero() {
            self.voices.remove(index);
        } else if let Some(voice) = self.voices.get_mut(index) {
            voice.pending = None;
            voice.fade = Ramp::new(voice.fade.value(), 0.0, fade_frames(fade_out));
            voice.stopping = true;
        }
    }

    /// Most recent failed stream, if any. A failed stream is stopped; other voices keep playing.
    pub fn take_stream_error(&mut self) -> Option<(u32, io::Error)> {
        self.stream_error.take()
    }

    /// Fill a block and advance the sample clock, including through silence.
    pub fn render(&mut self, frames: &mut [StereoFrame]) {
        for frame in frames {
            *frame = sum_groups(self.render_groups());
        }
    }

    pub(crate) fn group_epochs(&self) -> [u64; 3] {
        self.group_epochs
    }

    pub(crate) fn render_groups(&mut self) -> GroupFrame {
        if !self.late.is_empty() {
            self.start_late();
        }
        if !self.opening.is_empty() {
            self.start_opened();
        }
        let [mut music, mut effects, mut ambience] = [[0.0; 2]; 3];
        self.voices.retain_mut(|voice| match voice.frame() {
            Ok(Some(([left, right], finished))) => {
                let [l, r] = voice.play.group.select([&mut music, &mut effects, &mut ambience]);
                *l += f64::from(left);
                *r += f64::from(right);
                !finished || voice.resume_pending(self.frame.saturating_add(1))
            }
            Ok(None) => voice.resume_pending(self.frame.saturating_add(1)),
            Err(error) => {
                self.stream_error = Some((voice.play.sound_id, error));
                false
            }
        });

        let mut groups = [music, effects, ambience];
        if let Some(hall) = &mut self.hall {
            for (samples, hall) in groups.iter_mut().zip(hall.iter_mut()) {
                *samples = hall.process(*samples);
            }
        }
        for ([l, r], gain) in groups.iter_mut().zip(self.gains.next(self.settings)) {
            *l *= f64::from(gain);
            *r *= f64::from(gain);
        }
        self.frame = self.frame.saturating_add(1);
        groups
    }
}

impl Mixer {
    /// ENG-068 at this frame: starts the waiting plays whose clips are ready, within `engine.sound_late_max` of
    /// their requests; drops and counts those past it; drops those whose loads failed.
    fn start_late(&mut self) {
        let mut index = 0;
        while let Some(late) = self.late.get(index) {
            let waited = self.frame.saturating_sub(late.requested);
            let result = late.clip.result();
            if result.is_none() && waited <= self.late_max {
                index += 1;
                continue;
            }
            let late = self.late.remove(index);
            match result {
                Some(Ok(clip)) if waited <= self.late_max => {
                    // The play's group, the voice limit and its instance rules apply as at any start.
                    let _ = self.play(late.play, || Ok(Source::Clip(clip, 0)), Some(late.id.0));
                }
                // The loader reports a failed load.
                Some(Err(_)) => {}
                _ => self.late_dropped = self.late_dropped.saturating_add(1),
            }
        }
    }
}

impl Mixer {
    /// Starts the stream plays whose feeds have opened and drops those whose opens failed (AUD-003).
    fn start_opened(&mut self) {
        let mut index = 0;
        while let Some(opening) = self.opening.get(index) {
            let Some(opened) = opening.feed.opened() else {
                index += 1;
                continue;
            };
            let Opening { id, play, feed } = self.opening.remove(index);
            // The opener reports a failed open.
            if opened.is_err() {
                continue;
            }
            // The play's group, the voice limit and its instance rules apply as at any start.
            if let Ok(Some(started)) = self.play(play, || Ok(Source::Feed(feed)), Some(id.0))
                && started != id
                && let Some(voice) = self.voices.iter_mut().find(|voice| voice.id == started)
            {
                // The caller holds the ID it was given at the request.
                voice.id = id;
            }
        }
    }
}

fn wrong_source() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "voice kind and PCM source do not match",
    )
}

enum Source {
    Clip(Clip, usize),
    Stream(Stream),
    Feed(StreamFeed),
}

impl std::fmt::Debug for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Clip(clip, cursor) => f.debug_tuple("Clip").field(clip).field(cursor).finish(),
            Self::Stream(_) => f.debug_struct("Stream").finish_non_exhaustive(),
            Self::Feed(feed) => f.debug_tuple("Feed").field(feed).finish(),
        }
    }
}

#[derive(Debug)]
struct Pending {
    play: Play,
    source: Source,
    serial: u64,
}

#[derive(Debug)]
struct Voice {
    id: VoiceId,
    play: Play,
    started: (u64, u64),
    source: Source,
    position: [f32; 3],
    stereo: StereoFrame,
    distance: f32,
    fade: Ramp,
    stopping: bool,
    pending: Option<Pending>,
}

impl Voice {
    fn new(id: VoiceId, play: Play, source: Source, position: [f32; 3], frame: u64) -> Self {
        Self {
            id,
            play,
            started: (frame, id.0),
            source,
            position,
            stereo: [1.0; 2],
            distance: 1.0,
            fade: Ramp::new(0.0, unit_gain(play.gain), fade_frames(play.fade_in)),
            stopping: false,
            pending: None,
        }
    }

    fn set_spatial(&mut self, listener: Listener, curve: Attenuation) {
        if self.play.target.kind() == VoiceKind::Positional {
            let spatial = listener.spatial_gain(self.position, curve);
            self.distance = spatial.distance;
            self.stereo = spatial.stereo(curve.pan);
        }
    }

    fn frame(&mut self) -> io::Result<Option<(StereoFrame, bool)>> {
        let kind = self.play.target.kind();
        let looping = self.play.loops();
        let source = match &mut self.source {
            Source::Clip(clip, cursor) => clip.frame(cursor, looping),
            Source::Stream(stream) => stream.frame(looping)?.map(|frame| (frame, false)),
            // The feed's decoder wraps at the loop end itself.
            Source::Feed(feed) => feed.frame()?.map(|frame| (frame, false)),
        };
        let Some(([mut left, mut right], ended)) = source else {
            return Ok(None);
        };
        if kind == VoiceKind::Positional {
            let mono = left * 0.5 + right * 0.5;
            [left, right] = [mono; 2];
        }
        let [l, r] = self.stereo;
        let gain = self.fade.next();
        Ok(Some((
            [left * (l * gain), right * (r * gain)],
            ended || (self.stopping && self.fade.finished()),
        )))
    }

    fn resume_pending(&mut self, frame: u64) -> bool {
        let Some(Pending { play, source, serial }) = self.pending.take() else {
            return false;
        };
        let id = self.id;
        *self = Self::new(VoiceId(serial), play, source, [0.0; 3], frame);
        self.id = id;
        true
    }
}
