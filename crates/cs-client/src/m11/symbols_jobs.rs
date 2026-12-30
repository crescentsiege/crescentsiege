//! ENG-041, ENG-042: the symbol cache folder (CSC-080) and the registration source files (CSC-083) are read, decoded,
//! encoded and written by serial jobs on the client's pool, so the frame thread never touches them. One queue keeps
//! every folder operation in the order the frame thread asked for it: a lookup queued after a store sees the stored
//! file, and a trim never races a write. Results come back through the queue's own channel, which the clan step reads
//! each frame.

use std::{
    path::{Path, PathBuf},
    sync::mpsc,
};

use cs_engine::tasks::{CompletionSource as _, Owner, PoolConfig, Serial, TaskClass, TaskPool, TaskSender};

use super::cache::{Cache, Pixels};

/// The owner of the symbol jobs (ENG-043); they are `normal` work (ENG-044).
const OWNER: Owner = Owner("clan symbols");

/// CSC-083 (Q-2586): the registration source file named `file` in `folder`. The name is matched without regard to
/// case, an exact match first: the file of exactly that name, else a file whose name equals it once both are
/// lowercased. Of several such files the first in byte order of their names is taken (`SYMBOL.png` before
/// `Symbol.png`), so the choice never depends on the order the folder lists them in. Names that are not UTF-8 never
/// match without the exact name.
pub(super) fn source_file(folder: &Path, file: &str) -> Option<PathBuf> {
    let exact = folder.join(file);
    if exact.is_file() {
        return Some(exact);
    }
    let wanted = file.to_lowercase();
    std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            (name.to_lowercase() == wanted && entry.path().is_file()).then_some(name)
        })
        .min()
        .map(|name| folder.join(name))
}

/// What a job hands back to the frame thread.
#[derive(Debug)]
pub(super) enum Done {
    /// A cache lookup: the file's pixels, or `None` when it was missing or bad (and is now deleted).
    Found {
        ticket: u64,
        clan: u32,
        pixels: Option<Pixels>,
    },
    /// A registration source file, decoded and normalised, or `None` when it could not be read.
    Read { ticket: u64, pixels: Option<Pixels> },
}

/// The jobs' own state: the open cache folder, if any, and the way back to the frame thread.
#[derive(Debug)]
struct Disk {
    cache: Option<Cache>,
    done: mpsc::Sender<Done>,
    /// The threads that ran jobs, for the tests that check where the I/O happens.
    #[cfg(test)]
    threads: Vec<String>,
}

impl Disk {
    fn ran(&mut self) {
        #[cfg(test)]
        self.threads
            .push(std::thread::current().name().unwrap_or_default().to_owned());
    }
}

#[derive(Debug)]
pub(super) struct Jobs {
    serial: Serial<Disk>,
    done: mpsc::Receiver<Done>,
    /// A pool of the jobs' own, for a host that has none to share; dropped last.
    own_pool: Option<TaskPool>,
}

impl Jobs {
    /// A queue whose jobs wait until [`Self::attach`] names a pool.
    pub fn new() -> Self {
        let (done, results) = mpsc::channel();
        let disk = Disk {
            cache: None,
            done,
            #[cfg(test)]
            threads: Vec::new(),
        };
        Self {
            serial: Serial::new(OWNER, TaskClass::Normal, "clan symbol files", disk),
            done: results,
            own_pool: None,
        }
    }

    /// Runs the jobs on `tasks`' pool, or, for a host without one, on a one-worker pool of their own (as the settings
    /// store does). Jobs queued before run then.
    pub fn attach(&mut self, tasks: Option<TaskSender>) {
        if self.serial.sender().is_some() {
            return;
        }
        let tasks = tasks.or_else(|| {
            let config = PoolConfig::new(
                1,
                PoolConfig::default().task_queue_max(),
                PoolConfig::default().inflight_mib(),
            )
            .ok()?;
            match TaskPool::start(&config) {
                Ok(pool) => Some(self.own_pool.insert(pool).sender()),
                Err(error) => {
                    tracing::warn!(%error, "clan symbol files have no pool to run on");
                    None
                }
            }
        });
        if let Some(tasks) = tasks {
            self.serial.attach(tasks);
        }
    }

    /// Opens `<realm cache>/symbols/<world>` and trims the realm's symbols to `max` files.
    pub fn open(&self, realm: &Path, world: u16, max: usize) {
        let realm = realm.to_owned();
        self.serial.push(move |disk: &mut Disk| {
            disk.ran();
            disk.cache = Some(Cache::new(&realm, world, max));
        });
    }

    /// Closes the cache folder: later lookups miss and stores are dropped.
    pub fn close(&self) {
        self.serial.push(|disk: &mut Disk| disk.cache = None);
    }

    /// Looks a clan's version up; [`Done::Found`] answers with `ticket`.
    pub fn look_up(&self, ticket: u64, clan: u32, version: u16, size: [u8; 2]) {
        self.serial.push(move |disk: &mut Disk| {
            disk.ran();
            let pixels = disk
                .cache
                .as_ref()
                .and_then(|cache| cache.load(clan, version, size));
            let _ = disk.done.send(Done::Found { ticket, clan, pixels });
        });
    }

    /// Stores a clan's version, deleting its other versions and trimming the folder.
    pub fn store(&self, clan: u32, version: u16, pixels: Pixels) {
        self.serial.push(move |disk: &mut Disk| {
            disk.ran();
            if let Some(cache) = &disk.cache
                && let Err(error) = cache.store(clan, version, &pixels)
            {
                tracing::warn!(%error, clan, "could not cache clan symbol");
            }
        });
    }

    /// Deletes every cached version of a clan (a clear).
    pub fn remove(&self, clan: u32) {
        self.serial.push(move |disk: &mut Disk| {
            disk.ran();
            if let Some(cache) = &disk.cache {
                cache.remove_versions(clan, None);
            }
        });
    }

    /// Makes the registration source folder, so a player finds it before any file is there (CSC-083, Q-2586).
    pub fn make_folder(&self, folder: PathBuf) {
        self.serial.push(move |disk: &mut Disk| {
            disk.ran();
            if let Err(error) = std::fs::create_dir_all(&folder) {
                tracing::warn!(%error, "could not make the clan symbol folder");
            }
        });
    }

    /// Reads and decodes the registration source file `file` of `folder` (found by [`source_file`]), normalising it
    /// when asked; [`Done::Read`] answers with `ticket`.
    pub fn read(&self, ticket: u64, folder: PathBuf, file: String, size: [u8; 2], normalise: bool) {
        self.serial.push(move |disk: &mut Disk| {
            disk.ran();
            let mut pixels = source_file(&folder, &file).and_then(|path| Pixels::read(&path, None, size));
            if normalise && let Some(pixels) = &mut pixels {
                pixels.normalise();
            }
            let _ = disk.done.send(Done::Read { ticket, pixels });
        });
    }

    /// The results that have come back since the last call, oldest first. A pool of the jobs' own has its completion
    /// queue emptied here, as a host's F3 would (ENG-047).
    pub fn results(&self) -> Vec<Done> {
        if let Some(pool) = &self.own_pool {
            while let Some(completion) = pool.try_next() {
                if let Some(failure) = completion.failure() {
                    tracing::warn!(task = completion.description(), %failure, "clan symbol task failed");
                }
            }
        }
        self.done.try_iter().collect()
    }

    /// Blocks until every job queued before has run, for tests that drive frames; a frame never waits for the jobs.
    /// An unattached queue has nothing running to wait for.
    pub fn wait(&self) {
        if self.serial.sender().is_none() {
            return;
        }
        let (sender, ran) = mpsc::channel();
        self.serial.push(move |_: &mut Disk| {
            let _ = sender.send(());
        });
        let _ = ran.recv_timeout(std::time::Duration::from_secs(30));
    }

    /// Tests: runs the waiting jobs of an unattached queue on the calling thread, standing in for the pool.
    #[cfg(test)]
    pub fn run_here(&self) {
        assert!(
            self.serial.run_unattached(),
            "the symbol jobs are attached to a pool"
        );
    }

    /// Tests: the names of the threads that ran jobs, once every job queued before has run.
    #[cfg(test)]
    pub fn threads(&self) -> Vec<String> {
        let (sender, names) = mpsc::channel();
        self.serial.push(move |disk: &mut Disk| {
            let _ = sender.send(disk.threads.clone());
        });
        if self.serial.sender().is_none() {
            self.run_here();
        }
        names
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the symbol jobs ran")
    }
}
