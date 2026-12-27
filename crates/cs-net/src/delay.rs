//! Opt-in simulated link delay on the client side (TST-053).
//!
//! With [`ConnectionConfig::link_delay`](crate::ConnectionConfig::link_delay) set, a client
//! connection runs its frames through a relay between the transport stream (after TLS) and the
//! connection's reader and writer. The relay holds each frame, in each direction, for the
//! configured one-way delay plus a seeded jitter, and never lets a frame overtake an earlier one
//! of the same direction, as TCP keeps order. Nothing on the wire changes: the bytes are the same,
//! only later. Unset (the default), no relay exists and the connection is exactly as without it.
//!
//! **Clock.** The relay measures the delay on the clock of the Tokio runtime the connection runs
//! on, the same clock as every other timer of the connection (handshake, ping, idle, stall). On a
//! normal runtime that is the wall clock. On a runtime whose clock is paused and moved by
//! `tokio::time::advance`, as a capture replay's network thread is (Q-2028, REF-030), the delayed
//! frames come out when that virtual clock reaches their time and never otherwise, so a replay
//! with a delay repeats run to run. The jitter draws depend only on the seed and the order of the
//! frames, never on a clock.

use std::time::Duration;

use cs_proto::FRAME_HEADER_LEN;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, duplex};
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep_until};

/// The largest one-way delay plus jitter a [`LinkDelay`] may ask for.
pub const MAX_LINK_DELAY: Duration = Duration::from_secs(10);

/// Bytes the in-process pipe between the relay and the connection buffers.
const PIPE_BYTES: usize = 256 * 1024;
/// Frames held in flight per direction before the relay stops reading more.
const IN_FLIGHT_FRAMES: usize = 4096;
/// Bytes read at once while passing a stream through without frame boundaries.
const RAW_CHUNK: usize = 16 * 1024;

/// A simulated link delay for a client connection (TST-053).
///
/// Each frame sent or received waits `one_way` plus a jitter drawn evenly from `0..=jitter`
/// (in microseconds) by a generator seeded with `seed`, one draw sequence per direction. A frame
/// waits longer when needed so that it never arrives before an earlier frame of its direction, so
/// every frame's delay stays within `one_way ..= one_way + jitter`. The TLS handshake (and any
/// PROXY preface) is not delayed; frames are, from the first one on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkDelay {
    /// The least time each frame waits, in each direction.
    pub one_way: Duration,
    /// The largest extra time drawn for a frame on top of `one_way`.
    pub jitter: Duration,
    /// Seeds the jitter draws, so a run with the same frames at the same times repeats.
    pub seed: u64,
}

impl LinkDelay {
    /// A delay whose round trip is `round_trip` (half of it each way) plus jitter in each
    /// direction.
    pub fn round_trip(round_trip: Duration, jitter: Duration, seed: u64) -> Self {
        Self {
            one_way: round_trip / 2,
            jitter,
            seed,
        }
    }

    /// Whether the delay is within [`MAX_LINK_DELAY`].
    pub(crate) fn is_valid(&self) -> bool {
        self.one_way
            .checked_add(self.jitter)
            .is_some_and(|total| total <= MAX_LINK_DELAY)
    }
}

/// The seeded draws of one direction (splitmix64; the generator need not be strong, only fixed).
#[derive(Debug, Clone)]
pub(crate) struct DelaySampler {
    one_way: Duration,
    jitter_micros: u64,
    state: u64,
    last_due: Option<Instant>,
}

impl DelaySampler {
    pub(crate) fn new(delay: LinkDelay, stream: u64) -> Self {
        Self {
            one_way: delay.one_way,
            jitter_micros: u64::try_from(delay.jitter.as_micros()).unwrap_or(u64::MAX),
            state: delay.seed ^ stream.wrapping_mul(0x9E37_79B9_7F4A_7C15),
            last_due: None,
        }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// The time a frame that arrived at `arrived` is passed on: never before an earlier one.
    pub(crate) fn due(&mut self, arrived: Instant) -> Instant {
        let extra = match self.jitter_micros.checked_add(1) {
            Some(span) => self.next_u64() % span,
            None => self.next_u64(),
        };
        let wait = self.one_way.saturating_add(Duration::from_micros(extra));
        let drawn = arrived.checked_add(wait).unwrap_or(arrived);
        let due = self.last_due.map_or(drawn, |last| last.max(drawn));
        self.last_due = Some(due);
        due
    }
}

/// Put `stream` behind a relay that delays each frame by `delay` in both directions, and return
/// the end the connection reads and writes. `max_frame` is the largest length prefix the relay
/// splits frames by; past it the relay passes the rest of that direction through in chunks, each
/// delayed alike, and the connection's own limit check refuses the frame as it would without it.
pub(crate) fn relay<S>(stream: S, delay: LinkDelay, max_frame: u32) -> DuplexStream
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (connection_end, relay_end) = duplex(PIPE_BYTES);
    let (from_connection, to_connection) = tokio::io::split(relay_end);
    let (from_network, to_network) = tokio::io::split(stream);
    spawn_direction(
        from_connection,
        to_network,
        DelaySampler::new(delay, 1),
        max_frame,
    );
    spawn_direction(
        from_network,
        to_connection,
        DelaySampler::new(delay, 2),
        max_frame,
    );
    connection_end
}

fn spawn_direction<R, W>(reader: R, writer: W, sampler: DelaySampler, max_frame: u32)
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (send, receive) = mpsc::channel(IN_FLIGHT_FRAMES);
    tokio::spawn(crate::panics::handled(read_frames(
        reader, send, sampler, max_frame,
    )));
    tokio::spawn(crate::panics::handled(write_when_due(writer, receive)));
}

/// Read whole frames (or raw chunks past `max_frame`), stamp each with its due time, and queue it.
/// A closed or failed reader ends the queue after what was read, so the writer shuts down after
/// passing it on.
async fn read_frames<R: AsyncRead + Unpin>(
    mut reader: R,
    queue: mpsc::Sender<(Instant, Vec<u8>)>,
    mut sampler: DelaySampler,
    max_frame: u32,
) {
    let mut raw = false;
    loop {
        let mut bytes = Vec::new();
        if raw {
            bytes.resize(RAW_CHUNK, 0);
            match reader.read(&mut bytes).await {
                Ok(0) | Err(_) => return,
                Ok(read) => bytes.truncate(read),
            }
        } else {
            let mut prefix = [0_u8; FRAME_HEADER_LEN - 3];
            let (complete, read) = read_up_to(&mut reader, &mut prefix).await;
            bytes.extend_from_slice(prefix.get(..read).unwrap_or_default());
            if complete {
                let length = u32::from_le_bytes(prefix);
                if length > max_frame {
                    raw = true;
                } else {
                    let start = bytes.len();
                    bytes.resize(start + length as usize, 0);
                    let (complete, read) =
                        read_up_to(&mut reader, bytes.get_mut(start..).unwrap_or_default()).await;
                    bytes.truncate(start + read);
                    if !complete {
                        push(&queue, &mut sampler, bytes).await;
                        return;
                    }
                }
            } else {
                push(&queue, &mut sampler, bytes).await;
                return;
            }
        }
        if !push(&queue, &mut sampler, bytes).await {
            return;
        }
    }
}

async fn push(queue: &mpsc::Sender<(Instant, Vec<u8>)>, sampler: &mut DelaySampler, bytes: Vec<u8>) -> bool {
    if bytes.is_empty() {
        return true;
    }
    let due = sampler.due(Instant::now());
    queue.send((due, bytes)).await.is_ok()
}

/// Fill `buffer` from `reader`; `false` with the count read when it closes or fails first.
async fn read_up_to<R: AsyncRead + Unpin>(reader: &mut R, buffer: &mut [u8]) -> (bool, usize) {
    let mut filled = 0;
    while filled < buffer.len() {
        match reader.read(buffer.get_mut(filled..).unwrap_or_default()).await {
            Ok(0) | Err(_) => return (false, filled),
            Ok(read) => filled += read,
        }
    }
    (true, filled)
}

/// Write each queued frame at its due time, in order; shut the writer down when the queue ends.
async fn write_when_due<W: AsyncWrite + Unpin>(mut writer: W, mut queue: mpsc::Receiver<(Instant, Vec<u8>)>) {
    while let Some((due, bytes)) = queue.recv().await {
        sleep_until(due).await;
        if writer.write_all(&bytes).await.is_err() || writer.flush().await.is_err() {
            return;
        }
    }
    let _ = writer.flush().await;
    let _ = writer.shutdown().await;
}

#[cfg(test)]
mod tests;
