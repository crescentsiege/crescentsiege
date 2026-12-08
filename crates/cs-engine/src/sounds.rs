//! Sounds read and decoded as tasks of the worker pool (ENG-041, ENG-042, ENG-068, AUD-003).
//!
//! The frame thread asks for a clip and gets it at once when it is decoded, or the load that will give it: a `high`
//! task (ENG-044, ENG-067: a sound asked to play) with a read stage and a decode stage (ENG-043). The mixer plays a
//! loading clip as soon as it is ready if that is within `engine.sound_late_max` of the request, and drops and
//! counts it otherwise ([`Mixer::play_load`](cs_audio::mixer::Mixer::play_load)). Decoded clips stay cached for the
//! provider's lifetime (AUD-003).
//!
//! A provider given the client's asset manager ([`PooledSounds::managed`]) requests its clips there instead: each is
//! an entry of kind `sound` (ENG-050, ENG-060) whose read and decode stages run on the pool, and which becomes ready
//! at F3 ([`AssetManager::apply`]); the provider holds its handle for its own lifetime.
//!
//! A stream (music, ambience and weather loops) is a feed: its open is a `high` task (ENG-067: opening and refills)
//! with a read stage and a stage that sets up the decoder and decodes the first chunk, and each refill that keeps it
//! [`STREAM_AHEAD`](cs_audio::mixer::STREAM_AHEAD) ahead of playback is another `high` task. The mixer returns the
//! stream's voice ID at once and starts it when the first chunk is decoded
//! ([`Mixer::play_feed`](cs_audio::mixer::Mixer::play_feed)); rendering it only copies decoded samples.

use std::{collections::HashMap, io, sync::Arc};

use cs_audio::{
    PcmSource, SoundBuffer,
    decode::{StreamDecoder, decode},
    game::events::SoundAssets,
    mixer::{Clip, ClipLoad, LoadingClip, Refill, StreamFeed, StreamLoad, StreamRefill},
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
    Reader::new(cs_formats::audio::MAX_FILE_BYTES as u64, |_, bytes| {
        let sound = decode(Arc::from(bytes)).map_err(|error| error.to_string())?;
        let charge = std::mem::size_of_val(sound.samples()) as u64;
        let value = Clip::new(Arc::new(sound)).map_err(|error| error.to_string())?;
        Ok(Prepared { value, charge })
    })
}

/// A clip requested through the asset manager, and what the mixer was given for it.
struct ManagedClip {
    handle: Handle<Clip>,
    load: ClipLoad,
}

/// The clips of a provider with the asset manager.
struct Managed {
    assets: AssetManager,
    reader: Reader<Clip>,
    clips: HashMap<String, ManagedClip>,
}

impl Managed {
    /// The clip from the manager's entry for `asset` (ENG-050): a ready entry's clip, or a loading clip that its
    /// F3 finishes. A failed entry is reported once and its handle dropped, so that the entry is released and a
    /// later request loads again (ENG-057).
    fn clip(&mut self, asset: &str) -> io::Result<ClipLoad> {
        if let Some(held) = self.clips.get_mut(asset) {
            match held.handle.state() {
                AssetState::Ready => {
                    if let Some(clip) = held.handle.get() {
                        held.load = ClipLoad::Ready((*clip).clone());
                    }
                    return Ok(held.load.clone());
                }
                AssetState::Failed => {
                    let failure = held.handle.failure().cloned();
                    self.clips.remove(asset);
                    return Err(io::Error::other(failure.map_or_else(
                        || format!("{asset} failed"),
                        |failure| failure.to_string(),
                    )));
                }
                AssetState::Queued | AssetState::Loading => return Ok(held.load.clone()),
            }
        }
        let id: AssetId = asset
            .parse()
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, format!("{asset}: {error}")))?;
        // ENG-067: a sound asked to play is `high`.
        let handle = self
            .assets
            .request(Request::new(id, AssetKind::Sound, TaskClass::High), &self.reader);
        let load = match (handle.state(), handle.get()) {
            (AssetState::Failed, _) => {
                let failure = handle.failure().map(ToString::to_string).unwrap_or_default();
                return Err(io::Error::other(failure));
            }
            (_, Some(clip)) => ClipLoad::Ready((*clip).clone()),
            _ => {
                let loading = LoadingClip::new();
                let finish = loading.clone();
                handle.on_finish(move |result| {
                    finish.finish(result.map(|clip| (*clip).clone()).map_err(io::Error::other));
                });
                ClipLoad::Loading(loading)
            }
        };
        self.clips.insert(
            asset.to_owned(),
            ManagedClip {
                handle,
                load: load.clone(),
            },
        );
        Ok(load)
    }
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

    /// Requests clips through `assets` from now on (ENG-050), as entries of kind `sound`; streams still open and
    /// refill as pool tasks of their own.
    pub fn managed(mut self, assets: AssetManager) -> Self {
        self.managed = Some(Managed {
            assets,
            reader: sound_reader(),
            clips: HashMap::new(),
        });
        self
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
    /// drops the play.
    fn stream(&mut self, asset: &str, looping: bool) -> io::Result<StreamLoad> {
        let tasks = self.tasks.clone();
        let name: Arc<str> = Arc::from(asset);
        let refill: Refill = Arc::new(move |work: StreamRefill| {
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
        });
        let (feed, fill) = StreamFeed::new(looping, refill);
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
                        let source =
                            StreamDecoder::new(bytes).map(|decoder| Box::new(decoder) as Box<dyn PcmSource>);
                        if let Err(error) = fill.open(source) {
                            tracing::warn!(asset = %id, %error, "stream could not open");
                        }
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
