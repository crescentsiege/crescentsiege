//! Sounds read and decoded as tasks of the worker pool (ENG-041, ENG-042, ENG-068, AUD-003).
//!
//! The frame thread asks for a clip and gets it at once when it is decoded, or the load that will give it: a `high`
//! task (ENG-044, ENG-067: a sound asked to play) with a read stage and a decode stage (ENG-043). The mixer plays a
//! loading clip as soon as it is ready if that is within `engine.sound_late_max` of the request, and drops and
//! counts it otherwise ([`Mixer::play_load`](cs_audio::mixer::Mixer::play_load)). Decoded clips stay cached for the
//! provider's lifetime (AUD-003).
//!
//! A provider given the client's asset manager ([`PooledSounds::managed`]) requests its clips there instead, for UI
//! and world sounds alike: each is a `high` entry of kind `sound` (ENG-050, ENG-060, ENG-067) whose read and decode
//! stages run on the pool, charged to the `sound` budget, and which becomes ready at F3 ([`AssetManager::apply`]).
//! A sound asked to play is held by its voice (ENG-067): each play gets its clip or load with a
//! [`Hold`](cs_audio::mixer::Hold) on the entry, which the mixer drops when the voice ends, is stopped or its play
//! is dropped, so a finished sound leaves the entry unreferenced for its keep time and eviction (ENG-062,
//! ENG-064), and a playing one keeps it. A layout's sounds are also held by the layout ([`hold_sound`], ENG-053),
//! so they stay while it is loaded whether or not a voice plays them. A failed sound entry keeps `assets.keep_s`
//! too: a play in that time fails at once without loading again (ENG-057, Q-1654).
//!
//! A stream (music, ambience and weather loops) is a feed: its open is a `high` task (ENG-067: opening and refills)
//! with a read stage and a stage that sets up the decoder and decodes the first chunk, and each refill that keeps it
//! [`STREAM_AHEAD`](cs_audio::mixer::STREAM_AHEAD) ahead of playback is another `high` task. The mixer returns the
//! stream's voice ID at once and starts it when the first chunk is decoded
//! ([`Mixer::play_feed`](cs_audio::mixer::Mixer::play_feed)); rendering it only copies decoded samples.
//!
//! With the asset manager a stream is a `high` streamed entry ([`Request::streamed`]) of the kind its manifest gives
//! it, `music` or `sound` (streamed ambience), charged to the `stream` budget what it holds: the verified encoded
//! bytes its voices decode from ([`stream_reader`], ENG-060). Its read runs as the entry's load; from the F3 that
//! readies it, each play's open is a `high` task that sets up that play's own decoder on the entry's bytes and
//! decodes the first chunk. Each play's feed carries a hold on the entry
//! ([`StreamFeed::held`](cs_audio::mixer::StreamFeed::held)), so the entry stays referenced while the stream opens,
//! plays or fades out, and is unreferenced, kept for its keep time and evictable once its last voice has ended
//! (ENG-062, ENG-064). The front end's streams, the splash sound and front-end music, are such entries too, and the
//! front-end set also holds the music ([`hold_stream`], ENG-067, Q-1656).

use std::{
    collections::HashMap,
    io,
    sync::{Arc, Weak},
};

use cs_audio::{
    PcmSource, SoundBuffer,
    decode::{StreamDecoder, decode},
    game::events::SoundAssets,
    mixer::{Clip, ClipLoad, LoadingClip, Refill, StreamFeed, StreamFill, StreamLoad, StreamRefill},
};
use cs_pack_core::{AssetId, AssetKind};

use crate::{
    assets::manager::{AssetManager, AssetState, Handle, Prepared, Reader, Request},
    tasks::{Next, Owner, Stage, Task, TaskClass, TaskSender},
};

/// The owner of sound loads in the pool (ENG-043).
pub const OWNER: Owner = Owner("sounds");

/// Reads a sound's encoded package bytes by asset ID, on any thread.
pub type ReadSound = Arc<dyn Fn(&str) -> io::Result<Arc<[u8]>> + Send + Sync>;

/// The reader of kind `sound` (ENG-060): the whole clip decoded, charged its decoded samples.
pub fn sound_reader() -> Reader<Clip> {
    Reader::new(|_, bytes| {
        let sound = decode(Arc::from(bytes)).map_err(|error| error.to_string())?;
        let charge = std::mem::size_of_val(sound.samples()) as u64;
        let value = Clip::new(Arc::new(sound)).map_err(|error| error.to_string())?;
        Ok(Prepared { value, charge })
    })
}

/// A stream entry's prepared asset (ENG-060: `music` and streamed ambience): the encoded bytes, read and verified
/// once, that each play's own decoder reads from.
#[derive(Debug)]
pub struct StreamBytes(pub Arc<[u8]>);

/// The reader of streamed entries (ENG-060), `music` or `sound`: the file's headers checked, its encoded bytes kept
/// whole and charged their size to the `stream` budget. Decoded samples are never charged: each play decodes ahead
/// on its own feed.
pub fn stream_reader() -> Reader<StreamBytes> {
    Reader::new(|_, bytes| {
        cs_formats::audio::validate(&bytes).map_err(|error| error.to_string())?;
        let charge = bytes.len() as u64;
        Ok(Prepared {
            value: StreamBytes(Arc::from(bytes)),
            charge,
        })
    })
}

/// What the plays of one asset's clip share while any of them waits or plays: the handle of its manager entry, and
/// the load (without this hold) that F3 finishes. A sound asked to play is held by its voice (ENG-067): the provider
/// gives each play the hold with its clip or load ([`Hold`](cs_audio::mixer::Hold)) and keeps only a weak
/// reference, so the entry is unreferenced once its last voice ends (ENG-062) and the provider keeps none of its
/// samples.
struct ClipHold {
    handle: Handle<Clip>,
    load: LoadingClip,
}

/// The clips and streams of a provider with the asset manager.
struct Managed {
    assets: AssetManager,
    reader: Reader<Clip>,
    streams: Reader<StreamBytes>,
    /// Each requested asset's hold, while a play has it.
    clips: HashMap<String, Weak<ClipHold>>,
}

impl Managed {
    /// The clip from the manager's entry for `asset` (ENG-050), with the hold that keeps the entry referenced while
    /// the play waits and its voice plays: a ready entry's clip, or a loading clip that its F3 finishes. A request
    /// while no play holds the entry asks the manager again, which takes it back within its keep time (ENG-062). A
    /// failed entry is reported and the provider keeps no hold on it; the manager keeps it for `assets.keep_s`, so
    /// a request in that time fails at once and only the next request after its release loads again (ENG-057).
    fn clip(&mut self, asset: &str) -> io::Result<ClipLoad> {
        let hold = match self.clips.get(asset).and_then(Weak::upgrade) {
            Some(hold) => hold,
            None => self.request(asset)?,
        };
        match hold.handle.state() {
            AssetState::Ready => {
                if let Some(clip) = hold.handle.get() {
                    return Ok(ClipLoad::Ready((*clip).clone().held(hold)));
                }
                Ok(ClipLoad::Loading(hold.load.clone().held(hold)))
            }
            AssetState::Failed => {
                self.clips.remove(asset);
                Err(failure(asset, &hold.handle))
            }
            AssetState::Queued | AssetState::Loading => Ok(ClipLoad::Loading(hold.load.clone().held(hold))),
        }
    }

    /// Requests `asset` as a `high` entry of kind `sound` (ENG-067: a sound asked to play) and remembers its hold.
    fn request(&mut self, asset: &str) -> io::Result<Arc<ClipHold>> {
        let handle = request_sound(&self.assets, &self.reader, asset)?;
        if handle.state() == AssetState::Failed {
            self.clips.remove(asset);
            return Err(failure(asset, &handle));
        }
        let load = LoadingClip::new();
        if handle.state() != AssetState::Ready {
            // The waiter keeps no hold: an entry's waiters never keep it referenced.
            let finish = load.clone();
            handle.on_finish(move |result| {
                finish.finish(result.map(|clip| (*clip).clone()).map_err(io::Error::other));
            });
        }
        let hold = Arc::new(ClipHold { handle, load });
        // Forgets the clips no play holds any more.
        self.clips.retain(|_, held| held.strong_count() > 0);
        self.clips.insert(asset.to_owned(), Arc::downgrade(&hold));
        Ok(hold)
    }
}

impl Managed {
    /// Requests `asset`'s streamed entry ([`request_stream`]); a failed entry fails the request.
    fn request_stream(&self, asset: &str) -> io::Result<Handle<StreamBytes>> {
        let handle = request_stream(&self.assets, &self.streams, asset)?;
        if handle.state() == AssetState::Failed {
            return Err(failure(asset, &handle));
        }
        Ok(handle)
    }
}

fn asset_id(asset: &str) -> io::Result<AssetId> {
    asset
        .parse()
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, format!("{asset}: {error}")))
}

/// Requests `asset` as a `high` entry of kind `sound`, sort key 0 (ENG-067: a sound asked to play).
fn request_sound(assets: &AssetManager, reader: &Reader<Clip>, asset: &str) -> io::Result<Handle<Clip>> {
    Ok(assets.request(
        Request::new(asset_id(asset)?, AssetKind::Sound, TaskClass::High),
        reader,
    ))
}

/// Requests `asset`'s streamed entry (ENG-060, ENG-067: music and ambience streams, `high`): of the kind the manifest
/// gives it when that is `music` or `sound`, else `music`, which then fails with `kind`. Loose content without a
/// manifest takes PKG-082's default: `music` under `music/`, `sound` elsewhere.
fn request_stream(
    assets: &AssetManager,
    reader: &Reader<StreamBytes>,
    asset: &str,
) -> io::Result<Handle<StreamBytes>> {
    let id = asset_id(asset)?;
    let kind = match assets.manifest_kind(&id) {
        Some(kind @ (AssetKind::Sound | AssetKind::Music)) => kind,
        Some(_) => AssetKind::Music,
        None if asset.starts_with("music/") => AssetKind::Music,
        None => AssetKind::Sound,
    };
    Ok(assets.request(Request::new(id, kind, TaskClass::High).streamed(), reader))
}

/// A hold on `asset`'s `sound` entry for a holder other than a voice: a layout holds the sounds it names for as long
/// as it is loaded (ENG-053, ENG-067). The entry is requested as a sound asked to play is, `high` with sort key 0,
/// and is the one its plays share. A failed entry is held too: its plays fail at once (ENG-056). Only an invalid ID
/// is an error.
pub fn hold_sound(assets: &AssetManager, asset: &str) -> io::Result<Handle<Clip>> {
    request_sound(assets, &sound_reader(), asset)
}

/// A hold on `asset`'s streamed entry for a holder other than a voice: the front-end set holds the front-end music
/// while a front-end screen is active (ENG-063, ENG-067, Q-1656). The entry is the one its plays share, requested as
/// [`PooledSounds::managed`]'s streams are. Only an invalid ID is an error.
pub fn hold_stream(assets: &AssetManager, asset: &str) -> io::Result<Handle<StreamBytes>> {
    request_stream(assets, &stream_reader(), asset)
}

fn failure<T: std::any::Any + Send + Sync>(asset: &str, handle: &Handle<T>) -> io::Error {
    io::Error::other(
        handle
            .failure()
            .map_or_else(|| format!("{asset} failed"), ToString::to_string),
    )
}

/// A sound provider whose clips load on the host's worker pool (ENG-042) instead of the frame thread.
pub struct PooledSounds {
    tasks: TaskSender,
    read: ReadSound,
    clips: HashMap<String, ClipLoad>,
    managed: Option<Managed>,
}

impl std::fmt::Debug for PooledSounds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PooledSounds")
            .field("tasks", &self.tasks)
            .field("clips", &self.clips.len())
            .field(
                "managed",
                &self.managed.as_ref().map(|managed| managed.clips.len()),
            )
            .finish_non_exhaustive()
    }
}

impl PooledSounds {
    pub fn new(tasks: TaskSender, read: ReadSound) -> Self {
        Self {
            tasks,
            read,
            clips: HashMap::new(),
            managed: None,
        }
    }

    /// Requests clips and streams through `assets` from now on (ENG-050): clips as `high` entries of kind `sound`,
    /// streams as `high` streamed entries charged to `stream` (ENG-060), each held by the voices that play it
    /// (ENG-067). A stream's open and refills still run as this provider's pool tasks.
    pub fn managed(mut self, assets: AssetManager) -> Self {
        self.managed = Some(Managed {
            assets,
            reader: sound_reader(),
            streams: stream_reader(),
            clips: HashMap::new(),
        });
        self
    }

    /// The refills of `asset`'s feed: each a `high` task (ENG-067: opening and refills).
    fn refill(&self, asset: &str) -> Refill {
        let tasks = self.tasks.clone();
        let name: Arc<str> = Arc::from(asset);
        Arc::new(move |work: StreamRefill| {
            let stage = Stage::new(move || {
                work.run();
                Next::done(())
            });
            // A refused refill is dropped, which stops its stream with an error the mixer reports.
            if let Err(error) = tasks.submit(Task::new(
                OWNER,
                TaskClass::High,
                format!("stream refill {name}"),
                stage,
            )) {
                tracing::warn!(asset = %name, %error, "stream refill refused");
            }
        })
    }

    /// The managed stream (ENG-050, ENG-060): the feed carries a hold on `asset`'s streamed entry, and its open is
    /// queued once the entry is ready, at once if it is, else from the F3 that readies it. A failed entry fails the
    /// open; the manager has reported it (ENG-055).
    fn managed_stream(&self, managed: &Managed, asset: &str, looping: bool) -> io::Result<StreamLoad> {
        let handle = managed.request_stream(asset)?;
        let (feed, fill) = StreamFeed::new(looping, self.refill(asset));
        let feed = feed.held(Arc::new(handle.clone()));
        let tasks = self.tasks.clone();
        let id = asset.to_owned();
        match handle.get() {
            Some(bytes) => submit_open(&tasks, fill, id, Arc::clone(&bytes.0))?,
            None => handle.on_finish(move |result| match result {
                Ok(bytes) => {
                    // A refused open drops its fill, which fails the open and drops the play.
                    if let Err(error) = submit_open(&tasks, fill, id.clone(), Arc::clone(&bytes.0)) {
                        tracing::warn!(asset = %id, %error, "stream could not open");
                    }
                }
                Err(failure) => {
                    let _ = fill.open(Err(io::Error::other(failure.to_string())));
                }
            }),
        }
        Ok(StreamLoad::Feed(feed))
    }

    /// Queues `asset`'s read and decode (ENG-043). A refused submission (ENG-047) is the request's failure.
    fn load(&self, asset: &str) -> io::Result<LoadingClip> {
        let loading = LoadingClip::new();
        // Gives the load an `internal` failure if a stage panics (ENG-049) or the pool drops it at quit (ENG-131),
        // so that its plays never wait for it past `engine.sound_late_max`.
        let finish = Finish(loading.clone());
        let read = Arc::clone(&self.read);
        let id = asset.to_owned();
        let stage = Stage::new(move || match read(&id) {
            Ok(bytes) => {
                let size = bytes.len() as u64;
                Next::then(Stage::new(move || {
                    finish.done(decode(bytes).and_then(|sound| Clip::new(Arc::new(sound))), &id);
                    Next::done(())
                }))
                .holding(size)
            }
            Err(error) => {
                finish.done(Err(error), &id);
                Next::done(())
            }
        });
        self.tasks
            .submit(Task::new(OWNER, TaskClass::High, format!("sound {asset}"), stage))
            .map_err(|error| io::Error::other(error.to_string()))?;
        Ok(loading)
    }
}

impl SoundAssets for PooledSounds {
    fn clip(&mut self, asset: &str) -> io::Result<ClipLoad> {
        if let Some(managed) = &mut self.managed {
            return managed.clip(asset);
        }
        let finished = match self.clips.get(asset) {
            Some(ClipLoad::Loading(loading)) => loading.result(),
            Some(ready @ ClipLoad::Ready(_)) => return Ok(ready.clone()),
            None => None,
        };
        match finished {
            Some(Ok(clip)) => {
                self.clips.insert(asset.to_owned(), ClipLoad::Ready(clip.clone()));
                Ok(ClipLoad::Ready(clip))
            }
            // A failed load is reported once and tried again at the next request, as a synchronous read is.
            Some(Err(error)) => {
                self.clips.remove(asset);
                Err(error)
            }
            None => {
                if let Some(loading) = self.clips.get(asset) {
                    return Ok(loading.clone());
                }
                let loading = ClipLoad::Loading(self.load(asset)?);
                self.clips.insert(asset.to_owned(), loading.clone());
                Ok(loading)
            }
        }
    }

    /// Queues the stream's open (AUD-003, ENG-067): a read stage, then a stage that sets up the decoder and decodes
    /// the first chunk. A refused submission (ENG-047) is the request's failure; a failed open is logged here and
    /// drops the play. With the asset manager the read is the streamed entry's load instead
    /// ([`Self::managed`]).
    fn stream(&mut self, asset: &str, looping: bool) -> io::Result<StreamLoad> {
        if let Some(managed) = &self.managed {
            return self.managed_stream(managed, asset, looping);
        }
        let (feed, fill) = StreamFeed::new(looping, self.refill(asset));
        let read = Arc::clone(&self.read);
        let id = asset.to_owned();
        let stage = Stage::new(move || {
            // Its play was refused, stopped or replaced before the read.
            if fill.is_abandoned() {
                return Next::done(());
            }
            match read(&id) {
                Ok(bytes) => {
                    let size = bytes.len() as u64;
                    Next::then(Stage::new(move || {
                        open(fill, &id, bytes);
                        Next::done(())
                    }))
                    .holding(size)
                }
                Err(error) => {
                    tracing::warn!(asset = %id, %error, "stream could not open");
                    let _ = fill.open(Err(error));
                    Next::done(())
                }
            }
        });
        self.tasks
            .submit(Task::new(
                OWNER,
                TaskClass::High,
                format!("stream {asset}"),
                stage,
            ))
            .map_err(|error| io::Error::other(error.to_string()))?;
        Ok(StreamLoad::Feed(feed))
    }
}

/// Sets up a decoder on `bytes` and decodes the stream's first chunk into its feed (AUD-003); a failure is logged
/// and drops the play.
fn open(fill: StreamFill, asset: &str, bytes: Arc<[u8]>) {
    let source = StreamDecoder::new(bytes).map(|decoder| Box::new(decoder) as Box<dyn PcmSource>);
    if let Err(error) = fill.open(source) {
        tracing::warn!(%asset, %error, "stream could not open");
    }
}

/// Queues a managed stream's open on its entry's bytes as a `high` task (ENG-067): one stage that sets up the play's
/// decoder and decodes its first chunk, unless the play is gone by then.
fn submit_open(tasks: &TaskSender, fill: StreamFill, asset: String, bytes: Arc<[u8]>) -> io::Result<()> {
    let description = format!("stream {asset}");
    let stage = Stage::new(move || {
        // Its play was refused, stopped or replaced before the open.
        if !fill.is_abandoned() {
            open(fill, &asset, bytes);
        }
        Next::done(())
    });
    tasks
        .submit(Task::new(OWNER, TaskClass::High, description, stage))
        .map(drop)
        .map_err(|error| io::Error::other(error.to_string()))
}

/// Finishes a load once, with a failure if its stages end without a result.
struct Finish(LoadingClip);

impl Finish {
    fn done(&self, result: io::Result<Clip>, asset: &str) {
        if let Err(error) = &result {
            tracing::warn!(%asset, %error, "sound could not load");
        }
        self.0.finish(result);
    }
}

impl Drop for Finish {
    fn drop(&mut self) {
        if !self.0.is_finished() {
            self.0.finish(Err(io::Error::other(
                "internal: the sound load ended without a result",
            )));
        }
    }
}

#[cfg(test)]
mod tests;
