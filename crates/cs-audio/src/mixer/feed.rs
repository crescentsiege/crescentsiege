//! Streams decoded ahead of playback off the mixer's thread (AUD-003, ENG-042).
//!
//! A [`StreamFeed`] is the mixer's half of a stream that a worker opens and decodes: the voice copies decoded frames
//! out of a ring, and the decoding half ([`StreamFill`], then [`StreamRefill`]s) keeps the ring at least
//! [`STREAM_AHEAD`] ahead of playback. The voice asks for a refill once less than [`REFILL_BELOW`] is left; the host
//! runs it where it likes (the client: a `high` task of its pool, ENG-067). Looping is decided at the open, so the
//! decoder wraps at the loop end and the voice never seeks.

use std::{
    io,
    ops::Range,
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use rtrb::{Consumer, Producer, RingBuffer};

use crate::PcmSource;

use super::{
    SAMPLE_RATE, StereoFrame,
    pcm::{Hold, channels, invalid, loop_points, stereo},
};

/// How much a fed stream keeps decoded ahead of playback once it plays (AUD-003, ENG-042: at least 1 s).
pub const STREAM_AHEAD: Duration = Duration::from_secs(1);
/// A playing feed asks for a refill once less than this is decoded ahead of it. The margin over [`STREAM_AHEAD`]
/// is the time a refill may wait for a worker before the feed falls below it.
pub const REFILL_BELOW: Duration = Duration::from_millis(1_500);
/// The ring's size: what the open and each refill decode up to.
const RING_FRAMES: usize = 2 * SAMPLE_RATE as usize;
const REFILL_BELOW_FRAMES: usize = (SAMPLE_RATE as usize) * 3 / 2;
/// Frames decoded per read from the source.
const BLOCK_FRAMES: usize = 1024;

/// Queues a feed's refill to run off the mixer's thread. A refill that is dropped without running fails its stream.
pub type Refill = Arc<dyn Fn(StreamRefill) + Send + Sync>;

/// State the mixer's half and the decoding half share.
struct Shared {
    /// The decoder between refills. Only the decoding half locks it, one refill at a time.
    filler: Mutex<Option<Filler>>,
    /// The open's result: set once its first chunk is decoded, or it failed.
    opened: OnceLock<Result<(), String>>,
    /// A refill is queued or running.
    refilling: AtomicBool,
    /// A stream that does not loop has been decoded to its end.
    ended: AtomicBool,
    /// Decoding failed after the open; the voice plays what was decoded, then reports this.
    failed: OnceLock<String>,
}

impl Shared {
    fn fail(&self, error: String) {
        let _ = self.failed.set(error);
    }
}

/// The mixer's half of a stream opened and decoded ahead by a worker (AUD-003). Give it to
/// [`Mixer::play_feed`](super::Mixer::play_feed); its voice waits until the open's first chunk is decoded.
pub struct StreamFeed {
    shared: Arc<Shared>,
    consumer: Consumer<StereoFrame>,
    refill: Refill,
    hold: Option<Hold>,
}

impl std::fmt::Debug for StreamFeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamFeed")
            .field("opened", &self.shared.opened.get())
            .field("ahead", &self.consumer.slots())
            .field("ended", &self.shared.ended.load(Ordering::Relaxed))
            .field("held", &self.hold.is_some())
            .finish_non_exhaustive()
    }
}

impl StreamFeed {
    /// A feed and the half that opens it. `looping` must be the play's ([`Play::loops`](super::Play::loops)).
    /// Run [`StreamFill::open`] off the mixer's thread; the feed's refills go to `refill`.
    #[must_use]
    pub fn new(looping: bool, refill: Refill) -> (Self, StreamFill) {
        let (producer, consumer) = RingBuffer::new(RING_FRAMES);
        let shared = Arc::new(Shared {
            filler: Mutex::new(None),
            opened: OnceLock::new(),
            refilling: AtomicBool::new(false),
            ended: AtomicBool::new(false),
            failed: OnceLock::new(),
        });
        let fill = StreamFill {
            shared: Arc::clone(&shared),
            producer: Some(producer),
            looping,
        };
        (
            Self {
                shared,
                consumer,
                refill,
                hold: None,
            },
            fill,
        )
    }

    /// The feed with `hold`, which the play keeps while its feed opens and its voice keeps until it ends, a fade-out
    /// included ([`Hold`]): an asset provider's hold on the stream's entry (ENG-050, ENG-067: music and ambience
    /// streams are held by their voices).
    #[must_use]
    pub fn held(mut self, hold: Hold) -> Self {
        self.hold = Some(hold);
        self
    }

    /// The open's result, or `None` while it runs.
    #[must_use]
    pub fn opened(&self) -> Option<io::Result<()>> {
        self.shared
            .opened
            .get()
            .map(|result| result.clone().map_err(io::Error::other))
    }

    /// Decoded frames waiting for playback.
    #[must_use]
    pub fn ahead(&self) -> Duration {
        frames_to_duration(self.consumer.slots())
    }

    /// The next frame. A feed that waits for its decoder plays silence rather than ending; one that does not loop
    /// ends after its last frame; a decoding failure is returned after the frames decoded before it.
    pub(super) fn frame(&mut self) -> io::Result<Option<StereoFrame>> {
        if let Ok(frame) = self.consumer.pop() {
            self.request_refill();
            return Ok(Some(frame));
        }
        if let Some(error) = self.shared.failed.get() {
            return Err(io::Error::other(error.clone()));
        }
        if self.shared.ended.load(Ordering::Acquire) {
            // Frames pushed between the pop above and the end being set.
            return Ok(self.consumer.pop().ok());
        }
        self.request_refill();
        Ok(Some([0.0; 2]))
    }

    fn request_refill(&self) {
        if self.consumer.slots() >= REFILL_BELOW_FRAMES
            || self.shared.refilling.load(Ordering::Relaxed)
            || self.shared.ended.load(Ordering::Relaxed)
            || self.shared.failed.get().is_some()
            || self.shared.refilling.swap(true, Ordering::AcqRel)
        {
            return;
        }
        (self.refill)(StreamRefill {
            shared: Arc::clone(&self.shared),
            ran: false,
        });
    }
}

/// The decoding half of a [`StreamFeed`] before its open. Dropping it unopened fails the open.
pub struct StreamFill {
    shared: Arc<Shared>,
    producer: Option<Producer<StereoFrame>>,
    looping: bool,
}

impl std::fmt::Debug for StreamFill {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamFill")
            .field("looping", &self.looping)
            .finish_non_exhaustive()
    }
}

impl StreamFill {
    /// Whether the feed is gone (its play was refused, stopped or replaced), so the open can stop early.
    #[must_use]
    pub fn is_abandoned(&self) -> bool {
        self.producer.as_ref().is_none_or(Producer::is_abandoned)
    }

    /// Opens the stream on `source` and decodes its first chunk, [`STREAM_AHEAD`] and more or to its end, on the
    /// calling thread; the feed's voice may start once this returns. A source that could not be created, or a
    /// first chunk that fails, fails the open and is returned.
    pub fn open(mut self, source: io::Result<Box<dyn PcmSource>>) -> io::Result<()> {
        let Some(producer) = self.producer.take() else {
            return Err(io::Error::other("internal: the stream was opened twice"));
        };
        let result = source
            .and_then(|source| Filler::new(source, producer, self.looping))
            .and_then(|mut filler| {
                filler.fill(&self.shared)?;
                Ok(filler)
            });
        match result {
            Ok(filler) => {
                // The decoder is in place before the voice can start and ask for a refill.
                *self.shared.filler.lock().unwrap_or_else(PoisonError::into_inner) = Some(filler);
                let _ = self.shared.opened.set(Ok(()));
                Ok(())
            }
            Err(error) => {
                let _ = self.shared.opened.set(Err(error.to_string()));
                Err(error)
            }
        }
    }
}

impl Drop for StreamFill {
    fn drop(&mut self) {
        let _ = self
            .shared
            .opened
            .set(Err("internal: the stream open ended without a result".to_owned()));
    }
}

/// One refill of a playing feed: decodes until the feed is full again. Run it off the mixer's thread. Dropping it
/// without running, or a panic while it runs, fails the stream.
pub struct StreamRefill {
    shared: Arc<Shared>,
    ran: bool,
}

impl std::fmt::Debug for StreamRefill {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamRefill").finish_non_exhaustive()
    }
}

impl StreamRefill {
    pub fn run(mut self) {
        let mut slot = self.shared.filler.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(filler) = slot.as_mut() {
            if filler.producer.is_abandoned() {
                // The voice is gone: free the decoder.
                *slot = None;
            } else if let Err(error) = filler.fill(&self.shared) {
                self.shared.fail(error.to_string());
                *slot = None;
            }
        }
        drop(slot);
        self.ran = true;
        self.shared.refilling.store(false, Ordering::Release);
    }
}

impl Drop for StreamRefill {
    fn drop(&mut self) {
        if !self.ran {
            self.shared
                .fail("internal: the stream refill ended without running".to_owned());
            self.shared.refilling.store(false, Ordering::Release);
        }
    }
}

/// The decoder of a feed and its write cursor.
struct Filler {
    source: Box<dyn PcmSource>,
    producer: Producer<StereoFrame>,
    channels: usize,
    /// The loop range when the play loops: the whole stream when the source has no loop points.
    looping: Option<Option<Range<u64>>>,
    /// Absolute frame of the source's cursor.
    decoded: u64,
    /// Frames decoded since the last wrap, to refuse a looping stream with nothing to play.
    since_wrap: u64,
    block: Vec<f32>,
}

impl Filler {
    fn new(
        mut source: Box<dyn PcmSource>,
        producer: Producer<StereoFrame>,
        looping: bool,
    ) -> io::Result<Self> {
        let channels = channels(source.sample_rate(), source.channels())?;
        let points = loop_points(source.loop_points())?;
        source.seek_frame(0)?;
        Ok(Self {
            source,
            producer,
            channels,
            looping: looping.then_some(points),
            decoded: 0,
            since_wrap: 0,
            block: vec![0.0; BLOCK_FRAMES * channels],
        })
    }

    /// Decodes what the ring had room for when called, or to the end of a stream that does not loop. The room is
    /// measured once, so that a refill ends even while playback keeps freeing more (ENG-043: bounded stages).
    fn fill(&mut self, shared: &Shared) -> io::Result<()> {
        let mut free = self.producer.slots();
        loop {
            if free == 0 {
                return Ok(());
            }
            let end = self
                .looping
                .as_ref()
                .and_then(|points| points.as_ref().map(|range| range.end));
            let mut capacity = free.min(BLOCK_FRAMES);
            if let Some(end) = end {
                capacity =
                    capacity.min(usize::try_from(end.saturating_sub(self.decoded)).unwrap_or(usize::MAX));
            }
            let count = if capacity == 0 {
                0
            } else {
                let Some(buffer) = self.block.get_mut(..capacity * self.channels) else {
                    return Err(invalid("invalid PCM stream block size"));
                };
                let count = self.source.read_frames(buffer)?;
                if count > capacity {
                    return Err(invalid("PCM source exceeded the requested frame count"));
                }
                count
            };
            if count == 0 {
                let Some(points) = &self.looping else {
                    shared.ended.store(true, Ordering::Release);
                    return Ok(());
                };
                if end.is_some_and(|end| self.decoded < end) {
                    return Err(invalid("PCM stream ended before its loop end"));
                }
                if self.since_wrap == 0 {
                    return Err(invalid("looping PCM stream has no frames to play"));
                }
                let start = points.as_ref().map_or(0, |range| range.start);
                self.source.seek_frame(start)?;
                self.decoded = start;
                self.since_wrap = 0;
                continue;
            }
            self.decoded = self
                .decoded
                .checked_add(count as u64)
                .ok_or_else(|| invalid("PCM stream cursor overflow"))?;
            self.since_wrap += count as u64;
            free -= count;
            let samples = self
                .block
                .get(..count * self.channels)
                .ok_or_else(|| invalid("PCM stream block range"))?;
            let chunk = self
                .producer
                .write_chunk_uninit(count)
                .map_err(|_| invalid("PCM stream ring overflow"))?;
            let written = chunk.fill_from_iter(samples.chunks_exact(self.channels).map(stereo));
            debug_assert_eq!(written, count);
        }
    }
}

fn frames_to_duration(frames: usize) -> Duration {
    Duration::from_nanos((frames as u64).saturating_mul(1_000_000_000) / u64::from(SAMPLE_RATE))
}
