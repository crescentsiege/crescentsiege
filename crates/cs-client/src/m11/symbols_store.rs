//! CSC-081 and CSC-082: share pixels across users and track requests by clan and version. The cache folder is read
//! and written by jobs (ENG-041): a lookup's answer arrives a frame or a few later, and only a miss adds the clan to
//! the request set.

use std::{collections::BTreeMap, path::Path};

use super::{
    cache::Pixels,
    jobs::{Done, Jobs},
};

const RETRIES: u8 = 5;
const RETRY_SECONDS: f64 = 30.0;

#[derive(Debug, Default)]
pub(super) struct Store {
    /// The symbol file jobs, once the host named the folders; they outlive world changes.
    jobs: Option<Jobs>,
    /// A cache folder is open for the current world.
    cached: bool,
    clans: BTreeMap<u32, Clan>,
    serial: u64,
    /// The ticket the next job that answers gets; it never restarts, so an answer to a job from before a reset or a
    /// newer advertisement matches nothing.
    tickets: u64,
    /// While set, requests wait for the lookups with lower tickets, so that a burst of advertisements is asked for in
    /// one `SymbolRequest`, as when lookups answered at once.
    barrier: Option<u64>,
    pub last_send: Option<f64>,
    previous_frame: Option<f64>,
}

#[derive(Debug, Default)]
struct Clan {
    advertised: u16,
    version: u16,
    none: bool,
    attempts: u8,
    sent: Option<f64>,
    pending: bool,
    /// The cache lookup in flight for `version`. Until it answers the clan is neither requested nor shown.
    lookup: Option<u64>,
    /// A draw site asked for the symbol while it was being looked up: a hit becomes resident.
    wanted: bool,
    loaded: Option<Resident>,
}

#[derive(Debug)]
struct Resident {
    id: String,
    generation: u64,
    pixels: Pixels,
    used: Option<f64>,
    loaded_at: f64,
}

impl Store {
    pub fn reset(&mut self) {
        if self.cached
            && let Some(jobs) = &self.jobs
        {
            jobs.close();
        }
        *self = Self {
            jobs: self.jobs.take(),
            serial: self.serial,
            tickets: self.tickets,
            ..Self::default()
        };
    }

    /// The jobs that read and write the symbol files.
    pub fn install_jobs(&mut self, jobs: Jobs) {
        self.jobs.get_or_insert(jobs);
    }

    pub fn jobs_mut(&mut self) -> Option<&mut Jobs> {
        self.jobs.as_mut()
    }

    pub fn jobs(&self) -> Option<&Jobs> {
        self.jobs.as_ref()
    }

    pub fn cleared(&self, clan: u32) -> bool {
        self.clans.get(&clan).is_some_and(|clan| clan.none)
    }

    /// Opens the world's cache folder; its trim runs as a job.
    pub fn set_cache(&mut self, realm: &Path, world: u16, max: usize) {
        if let Some(jobs) = &self.jobs {
            jobs.open(realm, world, max);
            self.cached = true;
        }
    }

    /// Queues a cache lookup; `None` without a cache folder.
    fn look_up(&mut self, id: u32, version: u16, size: [u8; 2]) -> Option<u64> {
        let jobs = self.jobs.as_ref().filter(|_| self.cached)?;
        let ticket = self.tickets;
        self.tickets += 1;
        jobs.look_up(ticket, id, version, size);
        Some(ticket)
    }

    /// Queues a read of the registration file `file` of `folder`; `None` without the jobs.
    pub fn read(
        &mut self,
        folder: std::path::PathBuf,
        file: String,
        size: [u8; 2],
        normalise: bool,
    ) -> Option<u64> {
        let jobs = self.jobs.as_ref()?;
        let ticket = self.tickets;
        self.tickets += 1;
        jobs.read(ticket, folder, file, size, normalise);
        Some(ticket)
    }

    /// Queues the making of the registration source folder (CSC-083, Q-2586); nothing without the jobs.
    pub fn make_folder(&self, folder: std::path::PathBuf) {
        if let Some(jobs) = &self.jobs {
            jobs.make_folder(folder);
        }
    }

    /// Tags and own clan updates can reopen a clan cleared by an authoritative reply.
    pub fn advertise(&mut self, id: u32, version: u16, live: bool, size: [u8; 2]) {
        if id == 0 || version == 0 {
            return;
        }
        if let Some(clan) = self.clans.get(&id) {
            if clan.none && !live {
                return;
            }
            if !clan.none && (clan.advertised == version || clan.version == version) {
                return;
            }
        }
        let lookup = self.look_up(id, version, size);
        self.clans.insert(
            id,
            Clan {
                advertised: version,
                version,
                pending: lookup.is_none(),
                lookup,
                ..Clan::default()
            },
        );
    }

    /// Applies the answers of the jobs that came back, and returns the registration reads among them.
    pub fn finish(&mut self, now: f64) -> Vec<(u64, Option<Pixels>)> {
        let Some(jobs) = &self.jobs else {
            return Vec::new();
        };
        let mut reads = Vec::new();
        for done in jobs.results() {
            match done {
                Done::Found {
                    ticket,
                    clan: id,
                    pixels,
                } => {
                    let Some(clan) = self.clans.get_mut(&id).filter(|clan| clan.lookup == Some(ticket))
                    else {
                        continue;
                    };
                    clan.lookup = None;
                    let wanted = std::mem::take(&mut clan.wanted);
                    match pixels {
                        None => clan.pending = true,
                        Some(pixels) if wanted => {
                            self.serial = self.serial.wrapping_add(1);
                            clan.loaded = Some(Resident {
                                id: crate::m11::symbols::texture_id(id),
                                generation: self.serial,
                                pixels,
                                used: None,
                                loaded_at: now,
                            });
                        }
                        Some(_) => {}
                    }
                }
                Done::Read { ticket, pixels } => reads.push((ticket, pixels)),
            }
        }
        reads
    }

    pub fn batch(&mut self, now: f64, reserved: Option<u32>) -> Vec<u32> {
        let barrier = *self.barrier.get_or_insert(self.tickets);
        if self
            .clans
            .values()
            .any(|clan| clan.lookup.is_some_and(|ticket| ticket < barrier))
        {
            return Vec::new();
        }
        self.barrier = None;
        self.clans
            .iter()
            .filter(|&(&id, clan)| {
                reserved != Some(id)
                    && clan.pending
                    && clan.attempts <= RETRIES
                    && clan.sent.is_none_or(|sent| now >= sent + RETRY_SECONDS)
            })
            .map(|(&id, _)| id)
            .take(32)
            .collect()
    }

    pub fn sent(&mut self, batch: &[u32], now: f64) {
        self.last_send = Some(now);
        for id in batch {
            if let Some(clan) = self.clans.get_mut(id) {
                clan.attempts += 1;
                clan.sent = Some(now);
            }
        }
    }

    pub fn receive(&mut self, id: u32, version: u16, pixels: Pixels, now: f64) {
        if id == 0 {
            return;
        }
        if self.cached
            && let Some(jobs) = &self.jobs
        {
            if version == 0 {
                jobs.remove(id);
            } else {
                jobs.store(id, version, pixels.clone());
            }
        }
        let clan = self.clans.entry(id).or_default();
        let was_used = clan.loaded.as_ref().and_then(|image| image.used);
        clan.version = version;
        clan.none = version == 0;
        clan.attempts = 0;
        clan.sent = None;
        clan.pending = false;
        clan.lookup = None;
        clan.wanted = false;
        clan.loaded = (version > 0).then(|| {
            self.serial = self.serial.wrapping_add(1);
            Resident {
                id: crate::m11::symbols::texture_id(id),
                generation: self.serial,
                pixels,
                used: was_used,
                loaded_at: now,
            }
        });
    }

    /// The symbol's texture once resident. A symbol not in memory is looked up in the cache folder by a job and shows
    /// from the frame its answer is applied; a miss requests it.
    pub fn texture(&mut self, id: u32, version: u16, size: [u8; 2], now: f64) -> Option<String> {
        if version == 0 {
            return None;
        }
        let clan = self.clans.get(&id)?;
        if clan.none {
            return None;
        }
        let missing = clan.loaded.is_none() && !clan.pending;
        if missing && clan.lookup.is_none() {
            let version = clan.version;
            let lookup = self.look_up(id, version, size);
            let clan = self.clans.get_mut(&id)?;
            clan.lookup = lookup;
            clan.pending = lookup.is_none();
        }
        let clan = self.clans.get_mut(&id)?;
        if missing {
            clan.wanted = true;
        }
        let image = clan.loaded.as_mut()?;
        image.used = Some(now);
        Some(image.id.clone())
    }

    pub fn expire(&mut self, now: f64, linger: f64) {
        let previous = self.previous_frame.replace(now).unwrap_or(now);
        for clan in self.clans.values_mut() {
            if clan.loaded.as_ref().is_some_and(|image| {
                image.used.is_none_or(|used| used < previous)
                    && now > image.used.unwrap_or(image.loaded_at) + linger
            }) {
                clan.loaded = None;
            }
        }
    }

    pub fn resident(&self) -> impl Iterator<Item = (&str, u64, &Pixels, bool)> {
        self.clans.values().filter_map(|clan| {
            let image = clan.loaded.as_ref()?;
            Some((
                image.id.as_str(),
                image.generation,
                &image.pixels,
                image.used.is_some(),
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs::{File, FileTimes},
        path::PathBuf,
        time::{Duration, SystemTime},
    };

    use cs_engine::tasks::{PoolConfig, TaskPool};

    use super::{super::cache::Cache, *};

    const SIZE: [u8; 2] = [8, 8];

    fn pixels(channel: u8) -> Pixels {
        Pixels {
            size: SIZE,
            rgba: [channel, 2, 3, 255].repeat(64),
        }
    }

    /// A store whose jobs wait until [`settle`] runs them, standing in for the pool.
    fn cached(dir: &Path, max: usize) -> Store {
        let mut store = Store::default();
        store.install_jobs(Jobs::new());
        store.set_cache(dir, 9, max);
        store
    }

    /// The pool's turn, then the clan step's drain.
    fn settle(store: &mut Store, now: f64) -> Vec<(u64, Option<Pixels>)> {
        store.jobs().unwrap().run_here();
        store.finish(now)
    }

    fn file(dir: &Path, clan: u32, version: u16) -> PathBuf {
        dir.join(format!("symbols/9/{clan}_{version}.png"))
    }

    /// Test set-up, on the test thread: a valid cached file whose last use is long ago.
    fn put(dir: &Path, clan: u32, version: u16, channel: u8) {
        Cache::new(dir, 9, 64)
            .store(clan, version, &pixels(channel))
            .unwrap();
        age(&file(dir, clan, version));
    }

    fn age(path: &Path) {
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(FileTimes::new().set_modified(SystemTime::UNIX_EPOCH))
            .unwrap();
    }

    fn used(path: &Path) -> bool {
        path.metadata().unwrap().modified().unwrap() > SystemTime::UNIX_EPOCH
    }

    /// ENG-041, CSC-080: opening a world's cache trims the folder in a job, not on the caller.
    #[test]
    fn eng_041_csc_080_opening_the_cache_trims_in_a_job() {
        let dir = tempfile::tempdir().unwrap();
        for clan in 1..=3 {
            put(dir.path(), clan, 1, 10);
        }
        let mut store = cached(dir.path(), 1);
        assert!((1..=3).all(|clan| file(dir.path(), clan, 1).exists()));
        settle(&mut store, 0.0);
        assert_eq!(
            (1..=3).filter(|&clan| file(dir.path(), clan, 1).exists()).count(),
            1
        );
    }

    /// ENG-041, CSC-080, CSC-081: an advertisement's lookup runs in a job; until it answers the clan is not requested,
    /// and a bad file and a missing one are each requested once, together.
    #[test]
    fn eng_041_csc_081_an_advertised_miss_is_looked_up_in_a_job_and_requested_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = cached(dir.path(), 8);
        settle(&mut store, 0.0);
        let bad = file(dir.path(), 5, 1);
        std::fs::create_dir_all(bad.parent().unwrap()).unwrap();
        std::fs::write(&bad, b"bad PNG").unwrap();
        store.advertise(5, 1, true, SIZE);
        store.advertise(6, 1, true, SIZE);
        assert!(bad.exists());
        assert!(store.batch(0.0, None).is_empty());
        settle(&mut store, 0.0);
        assert!(!bad.exists());
        let batch = store.batch(0.0, None);
        assert_eq!(batch, [5, 6]);
        store.sent(&batch, 0.0);
        assert!(store.batch(1.0, None).is_empty());
        store.advertise(5, 1, true, SIZE);
        settle(&mut store, 1.0);
        assert!(store.batch(2.0, None).is_empty());
    }

    /// ENG-041, CSC-081, CSC-082: a cached symbol is looked up and read in jobs, shows from the frame its answer is
    /// applied, and is never requested.
    #[test]
    fn eng_041_csc_082_a_cached_symbol_is_read_in_jobs_and_never_requested() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(dir.path(), 7, 3);
        put(dir.path(), 7, 3, 40);
        let mut store = cached(dir.path(), 8);
        store.advertise(7, 3, true, SIZE);
        assert!(!used(&path));
        assert!(store.batch(0.0, None).is_empty());
        settle(&mut store, 0.0);
        assert!(used(&path));
        assert!(store.batch(0.0, None).is_empty());
        age(&path);
        assert!(store.texture(7, 3, SIZE, 0.0).is_none());
        assert!(store.texture(7, 3, SIZE, 0.0).is_none());
        assert!(!used(&path));
        assert_eq!(store.resident().count(), 0);
        settle(&mut store, 0.1);
        assert!(used(&path));
        assert_eq!(
            store.texture(7, 3, SIZE, 0.1),
            Some(crate::m11::symbols::texture_id(7))
        );
        assert_eq!(store.resident().next().unwrap().2.rgba, pixels(40).rgba);
        assert!(store.batch(100.0, None).is_empty());
    }

    /// ENG-041, CSC-080, CSC-081: received symbols are written, and a clear deletes them, in jobs.
    #[test]
    fn eng_041_csc_080_received_symbols_are_written_and_cleared_in_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(dir.path(), 4, 2);
        let mut store = cached(dir.path(), 8);
        store.receive(4, 2, pixels(30), 0.0);
        assert!(!path.exists());
        settle(&mut store, 0.0);
        assert!(path.exists());
        store.receive(4, 0, pixels(0), 1.0);
        assert!(path.exists());
        settle(&mut store, 1.0);
        assert!(!path.exists());
    }

    /// ENG-041, CSC-080: a lookup queued in the same frame as a store, after it, sees the stored symbol.
    #[test]
    fn eng_041_csc_080_a_lookup_after_a_store_sees_the_stored_symbol() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = cached(dir.path(), 8);
        store.receive(4, 2, pixels(30), 0.0);
        store.expire(100.0, 1.0);
        assert_eq!(store.resident().count(), 0);
        assert!(store.texture(4, 2, SIZE, 100.0).is_none());
        settle(&mut store, 100.0);
        assert!(store.texture(4, 2, SIZE, 100.0).is_some());
        assert_eq!(store.resident().next().unwrap().2.rgba, pixels(30).rgba);
        assert!(store.batch(100.0, None).is_empty());
    }

    /// CSC-081: a request waits for the lookups queued before it, so one advertisement burst is one request.
    #[test]
    fn eng_041_csc_081_a_request_waits_for_the_lookups_queued_before_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = cached(dir.path(), 8);
        store.advertise(1, 1, true, SIZE);
        settle(&mut store, 0.0);
        store.advertise(2, 1, true, SIZE);
        assert!(store.batch(0.0, None).is_empty());
        store.advertise(3, 1, true, SIZE);
        settle(&mut store, 0.0);
        assert_eq!(store.batch(0.0, None), [1, 2, 3]);
    }

    /// ENG-041, ENG-042: on the pool, every symbol file job runs on a `cs-worker-<n>` thread, one at a time and in
    /// order, so a load queued after a store sees it.
    #[test]
    fn eng_041_symbol_file_jobs_run_on_cs_worker_threads_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.png");
        put(dir.path(), 8, 1, 50);
        std::fs::copy(file(dir.path(), 8, 1), &source).unwrap();
        let pool = TaskPool::start(&PoolConfig::new(4, 65_536, 512).unwrap()).unwrap();
        let mut store = Store::default();
        let mut jobs = Jobs::new();
        jobs.attach(Some(pool.sender()));
        store.install_jobs(jobs);
        store.set_cache(dir.path(), 9, 8);
        store.advertise(8, 1, true, SIZE);
        store.receive(4, 2, pixels(30), 0.0);
        store.expire(100.0, 1.0);
        assert!(store.texture(4, 2, SIZE, 100.0).is_none());
        let ticket = store
            .read(dir.path().to_owned(), "source.png".into(), SIZE, false)
            .unwrap();
        let mut reads = Vec::new();
        for _ in 0..3_000 {
            reads.extend(store.finish(100.0));
            if !reads.is_empty() && store.texture(4, 2, SIZE, 100.0).is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(store.resident().next().unwrap().2.rgba, pixels(30).rgba);
        let [(read, Some(image))] = reads.as_slice() else {
            panic!("{reads:?}")
        };
        assert_eq!((*read, &image.rgba), (ticket, &pixels(50).rgba));
        assert!(store.batch(100.0, None).is_empty());
        let threads = store.jobs().unwrap().threads();
        assert_eq!(threads.len(), 5);
        let current = std::thread::current().name().map(str::to_owned);
        for name in threads {
            assert!(name.starts_with("cs-worker-"), "{name}");
            assert_ne!(Some(name), current);
        }
    }

    // T-CSC-07: all draw sites renew the same image until the last user leaves.
    #[test]
    fn t_csc_07_shared_residency_and_clear() {
        let [w, h] = [8, 8];
        let mut store = Store::default();
        store.advertise(7, 1, true, [w, h]);
        let image = |channel| Pixels {
            size: [w, h],
            rgba: [channel, 2, 3, 255].repeat(64),
        };
        store.receive(7, 1, image(10), 1.0);
        let first = store.texture(7, 1, [w, h], 1.0).unwrap();
        let second = store.texture(7, 1, [w, h], 2.0).unwrap();
        assert_eq!(first, second);
        assert_eq!(store.resident().count(), 1);
        store.expire(4.0, 3.0);
        assert_eq!(store.resident().count(), 1);
        store.expire(5.1, 3.0);
        assert_eq!(store.resident().count(), 0);
        store.receive(7, 2, image(20), 6.0);
        assert_eq!(store.texture(7, 1, [w, h], 6.0).unwrap(), first);
        assert_eq!(store.resident().next().unwrap().2.rgba[0], 20);
        store.receive(7, 0, image(0), 7.0);
        store.advertise(7, 1, false, [w, h]);
        assert!(store.batch(7.0, None).is_empty());
        assert!(store.texture(7, 1, [w, h], 7.0).is_none());
        store.advertise(7, 1, true, [w, h]);
        assert_eq!(store.batch(7.0, None), [7]);
    }
}
