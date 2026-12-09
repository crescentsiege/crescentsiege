//! Asset-ID-keyed resource sharing and upload scheduling (REN-003).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Weak};

pub use cs_pack_core::AssetId;

/// Current live entries in a streaming cache.
#[derive(Debug, Default, Clone, Copy)]
pub struct CacheCounts {
    pub loading: usize,
    pub ready: usize,
    pub failed: usize,
}

/// Shared resources of one type on one device. The cache holds weak references, so the last
/// user handle releases the resource even if the cache has yet to remove its key.
#[derive(Debug)]
pub struct ResourceCache<T> {
    entries: HashMap<AssetId, Weak<T>>,
}

impl<T> Default for ResourceCache<T> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }
}

impl<T> ResourceCache<T> {
    pub fn get(&self, id: &AssetId) -> Option<Arc<T>> {
        self.entries.get(id).and_then(Weak::upgrade)
    }

    /// Shares the existing live resource, or creates it on demand. A failed creation can be retried.
    pub fn get_or_try_insert_with<E>(
        &mut self,
        id: AssetId,
        create: impl FnOnce() -> Result<T, E>,
    ) -> Result<Arc<T>, E> {
        if let Some(resource) = self.get(&id) {
            return Ok(resource);
        }
        let resource = Arc::new(create()?);
        self.entries.insert(id, Arc::downgrade(&resource));
        Ok(resource)
    }

    /// Stops sharing `id`'s resource: its users keep it, and the next request makes a new one (ENG-085: a file deleted
    /// from a folder package).
    pub fn forget(&mut self, id: &AssetId) {
        self.entries.remove(id);
    }

    /// Every resource that still has a user.
    pub fn live(&self) -> impl Iterator<Item = Arc<T>> + '_ {
        self.entries.values().filter_map(Weak::upgrade)
    }

    /// Reclaims keys of resources whose last user has gone.
    pub fn prune(&mut self) {
        self.entries.retain(|_, resource| resource.strong_count() > 0);
    }
}

/// A queued upload must fit an empty frame. Split larger jobs before enqueueing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("upload size {bytes} bytes is outside 1..={budget} for this queue")]
pub struct UploadSizeError {
    pub bytes: usize,
    pub budget: usize,
}

#[derive(Debug)]
pub struct UploadQueue<T> {
    budget: usize,
    pending: VecDeque<(usize, T)>,
}

impl<T> Default for UploadQueue<T> {
    fn default() -> Self {
        Self::new(crate::settings::DEFAULT_UPLOAD_BUDGET)
    }
}

impl<T> UploadQueue<T> {
    pub fn new(budget: usize) -> Self {
        Self {
            budget,
            pending: VecDeque::new(),
        }
    }

    pub fn enqueue(&mut self, bytes: usize, upload: T) -> Result<(), UploadSizeError> {
        if bytes == 0 || bytes > self.budget {
            return Err(UploadSizeError {
                bytes,
                budget: self.budget,
            });
        }
        self.pending.push_back((bytes, upload));
        Ok(())
    }

    /// Number of queued jobs.
    pub fn len(&self) -> usize {
        self.pending.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Total byte cost of the queued jobs.
    pub fn queued_bytes(&self) -> usize {
        self.pending.iter().map(|(bytes, _)| *bytes).sum()
    }

    pub fn budget(&self) -> usize {
        self.budget
    }

    /// Drains a FIFO batch before recording a frame. Call once per rendered frame.
    /// Each job's byte count includes its full upload cost. On failure the attempted job is
    /// consumed, and unattempted jobs remain queued for the next frame.
    ///
    /// Every queued job fits an empty frame (see [`Self::enqueue`]), so each call with a
    /// non-empty queue consumes at least one job: a queue of `n` jobs drains in at most `n`
    /// frames and the budget can never stall it (TEX-014).
    pub fn upload_frame<E>(&mut self, upload: impl FnMut(T) -> Result<(), E>) -> Result<usize, E> {
        self.upload_within(&mut UploadBudget::new(self.budget), upload)
    }

    /// As [`Self::upload_frame`], drawing from `frame`, the frame's one upload budget that every cache and F3's loop
    /// share (REN-003, ENG-048). The budget is checked before each job: a job that does not fit what the frame has
    /// left waits for the next frame, unless it is the frame's first, which is written whole (Q-1650). The queue's
    /// own budget only caps the size of one job, so a loading context's larger budget may write more. Returns the
    /// bytes of the jobs taken.
    pub fn upload_within<E>(
        &mut self,
        frame: &mut UploadBudget,
        mut upload: impl FnMut(T) -> Result<(), E>,
    ) -> Result<usize, E> {
        let mut spent = 0_usize;
        while let Some(&(bytes, _)) = self.pending.front() {
            if !frame.admits(bytes) {
                break;
            }
            if let Some((bytes, job)) = self.pending.pop_front() {
                frame.spend(bytes);
                spent += bytes;
                upload(job)?;
            }
        }
        Ok(spent)
    }
}

/// One frame's GPU upload budget (REN-003, ENG-048): REN-003's per-frame budget in play, `engine.upload_loading_mib`
/// in a loading context. The host makes one at the start of each frame and every upload of that frame draws from it
/// (F3's apply loop, the UI texture cache, the world's texture and mesh caches), so together they stay within one
/// budget (Q-1650). Each upload job is checked before it is written and is written whole or waits; the frame's first
/// job, taken while nothing has been spent, goes even when it alone exceeds the budget, so uploads always progress.
/// It also counts what the frame wrote outside the budget, so that [`Self::uploaded`] is the frame's one upload
/// total (ENG-121, Q-1653).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UploadBudget {
    budget: usize,
    spent: usize,
    outside: usize,
}

impl UploadBudget {
    /// A frame's budget of `budget` bytes, nothing spent yet.
    pub const fn new(budget: usize) -> Self {
        Self {
            budget,
            spent: 0,
            outside: 0,
        }
    }

    /// The frame's budget in bytes.
    pub fn budget(&self) -> usize {
        self.budget
    }

    /// Bytes the frame's jobs have taken so far; above the budget only by the frame's first job.
    pub fn spent(&self) -> usize {
        self.spent
    }

    /// Bytes the frame may still take.
    pub fn left(&self) -> usize {
        self.budget.saturating_sub(self.spent)
    }

    /// Whether a job of `bytes` may go now: it fits what is left, or it is the frame's first job.
    pub fn admits(&self, bytes: usize) -> bool {
        self.spent == 0 || bytes <= self.left()
    }

    /// Counts a job of `bytes` that was admitted ([`Self::admits`]).
    pub fn spend(&mut self, bytes: usize) {
        self.spent = self.spent.saturating_add(bytes);
    }

    /// Counts `bytes` the frame wrote outside the budget: a blocking load's uploads, which a cache writes with its
    /// own budget until the asset is resident ([`UploadQueue::upload_frame`]). They do not change what the frame may
    /// still take, only [`Self::uploaded`].
    pub fn count_outside(&mut self, bytes: usize) {
        self.outside = self.outside.saturating_add(bytes);
    }

    /// Every byte the frame uploaded: what its jobs took from the budget and what it wrote outside it (ENG-121, the
    /// statistics' upload bytes this frame, Q-1653).
    pub fn uploaded(&self) -> usize {
        self.spent.saturating_add(self.outside)
    }
}

/// A texture or mesh cache's load work for one asset: reading its bytes, then transcoding a texture's levels or
/// decoding a mesh's buffers, ending with the result sent to the cache that made it (ENG-042, ENG-060). A cache whose
/// host schedules its loads hands the job over (the cache's ledger, [`Scheduled`]), and the host runs it on its own
/// worker pool (ENG-040); a cache whose host does not runs it on worker threads of its own. A job dropped without
/// being run (a held load released, a cancelled task, a pool that has quit) tells its cache so, as a failure of the
/// load it was, so that nothing waits for it.
pub struct LoadJob {
    /// The work: given `true` it runs, given `false` it tells the cache that it was dropped unrun.
    work: Option<Box<dyn FnOnce(bool) + Send>>,
}

impl LoadJob {
    pub(crate) fn new(work: impl FnOnce(bool) + Send + 'static) -> Self {
        Self {
            work: Some(Box::new(work)),
        }
    }

    /// Runs the job on the calling thread, a worker's. A panic inside it is caught and reported to the cache as the
    /// load's failure.
    pub fn run(mut self) {
        if let Some(work) = self.work.take() {
            work(true);
        }
    }

    /// Drops the job without telling its cache: for a cache that fails the load itself.
    pub(crate) fn forget(mut self) {
        self.work = None;
    }
}

impl Drop for LoadJob {
    fn drop(&mut self) {
        if let Some(work) = self.work.take() {
            work(false);
        }
    }
}

impl std::fmt::Debug for LoadJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadJob")
            .field("pending", &self.work.is_some())
            .finish()
    }
}

/// What a cache's ledger did with the load of a new entry ([`LoadJob`]).
#[derive(Debug)]
pub enum Scheduled {
    /// The host took the job: it runs it on its worker pool when its scheduling allows (ENG-044, ENG-065), or drops
    /// it, which tells the cache.
    Taken,
    /// The request has no entry: the host refused it (ENG-065's `limit`). The cache fails the load without running
    /// the job; the handles read failed.
    Refused(LoadJob),
    /// The host does not schedule loads: the cache runs the job on its own workers.
    Own(LoadJob),
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn ren_003_users_share_a_handle_and_last_release_frees_it() {
        #[derive(Debug)]
        struct Resource<'a>(&'a Cell<u32>);
        impl Drop for Resource<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        let drops = Cell::new(0);
        let id: AssetId = "textures/test".parse().unwrap();
        let mut cache = ResourceCache::default();
        let a = cache
            .get_or_try_insert_with(id.clone(), || Ok::<_, ()>(Resource(&drops)))
            .unwrap();
        let b = cache.get_or_try_insert_with(id.clone(), || Err(())).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        drop(a);
        assert_eq!(drops.get(), 0);
        drop(b);
        assert_eq!(drops.get(), 1);
        assert!(cache.get(&id).is_none());
        cache.prune();
        assert!(cache.entries.is_empty());
        let c = cache
            .get_or_try_insert_with(id, || Ok::<_, ()>(Resource(&drops)))
            .unwrap();
        drop(c);
        assert_eq!(drops.get(), 2);
    }

    #[test]
    fn eng_057_a_failed_load_keeps_no_entry_and_the_next_request_retries() {
        let id: AssetId = "textures/retry".parse().unwrap();
        let mut cache = ResourceCache::<u32>::default();
        let attempts = Cell::new(0);
        let load = |cache: &mut ResourceCache<u32>, fail: bool| {
            cache.get_or_try_insert_with(id.clone(), || {
                attempts.set(attempts.get() + 1);
                if fail {
                    Err("truncated")
                } else {
                    Ok(attempts.get())
                }
            })
        };
        assert_eq!(load(&mut cache, true).unwrap_err(), "truncated");
        assert!(cache.get(&id).is_none());
        assert_eq!(cache.live().count(), 0);
        assert_eq!(load(&mut cache, true).unwrap_err(), "truncated");
        let ready = load(&mut cache, false).unwrap();
        assert_eq!(*ready, 3, "each request after a failure loads again");
        assert!(Arc::ptr_eq(&ready, &load(&mut cache, true).unwrap()));
        assert_eq!(attempts.get(), 3);
    }

    #[test]
    fn ren_003_fake_uploads_stay_within_each_frame_budget() {
        let mut queue = UploadQueue::new(32);
        for bytes in [16, 16, 24, 9, 1, 32] {
            queue.enqueue(bytes, bytes).unwrap();
        }
        assert!(queue.enqueue(33, 33).is_err());
        assert!(queue.enqueue(0, 0).is_err());
        assert_eq!(queue.len(), 6);
        assert_eq!(queue.queued_bytes(), 98);
        for expected in [&[16, 16][..], &[24], &[9, 1], &[32], &[]] {
            let mut actual = Vec::new();
            let bytes = queue
                .upload_frame(|job| {
                    actual.push(job);
                    Ok::<_, ()>(())
                })
                .unwrap();
            assert_eq!(actual, expected);
            assert_eq!(bytes, actual.iter().sum::<usize>());
            assert!(bytes <= 32);
        }
    }

    /// Uploads one queue's jobs within `frame` and returns them.
    /// ENG-121, Q-1653: bytes written outside the budget (a blocking load's) count in the frame's upload total but
    /// not against what the frame may still take.
    #[test]
    fn eng_121_bytes_written_outside_the_budget_count_in_the_total_only() {
        let mut frame = UploadBudget::new(16);
        frame.spend(10);
        frame.count_outside(100);
        assert_eq!((frame.spent(), frame.left(), frame.uploaded()), (10, 6, 110));
        assert!(frame.admits(6));
        assert!(!frame.admits(7));
    }

    fn draw(queue: &mut UploadQueue<usize>, frame: &mut UploadBudget) -> Vec<usize> {
        let mut jobs = Vec::new();
        let spent = frame.spent();
        let bytes = queue
            .upload_within(frame, |job| {
                jobs.push(job);
                Ok::<_, ()>(())
            })
            .unwrap();
        assert_eq!(bytes, jobs.iter().sum::<usize>());
        assert_eq!(frame.spent(), spent + bytes);
        jobs
    }

    /// ENG-048: a loading context's frame budget may exceed the queue's budget, which caps only a job's size; a job
    /// that does not fit what is left waits, unless it is the frame's first upload, which always goes.
    #[test]
    fn eng_048_a_frame_limit_above_the_queue_budget_and_the_first_job_rule() {
        let mut queue = UploadQueue::new(32);
        for bytes in [32, 32, 32, 20] {
            queue.enqueue(bytes, bytes).unwrap();
        }
        // A loading frame of 80 bytes writes two whole 32-byte jobs, more than the queue's 32, and leaves the third.
        let mut frame = UploadBudget::new(80);
        assert_eq!(draw(&mut queue, &mut frame), [32, 32]);
        assert_eq!(draw(&mut queue, &mut frame), Vec::<usize>::new());
        // Below one job, the frame's first goes alone, whole; a later upload of the frame waits.
        let mut frame = UploadBudget::new(8);
        assert_eq!(draw(&mut queue, &mut frame), [32]);
        assert_eq!(draw(&mut queue, &mut frame), Vec::<usize>::new());
        assert_eq!(draw(&mut queue, &mut UploadBudget::new(0)), [20]);
        assert!(queue.is_empty());
    }

    /// ENG-048, REN-003 (Q-1650): two caches uploading in one frame draw from the frame's one budget, so together
    /// they stay within it; the second cache gets what the first left, checked before each of its jobs, and a job
    /// that does not fit waits whole for the next frame, which has the budget afresh.
    #[test]
    fn eng_048_two_caches_in_one_frame_share_one_upload_budget() {
        let mut ui = UploadQueue::new(32);
        let mut world = UploadQueue::new(32);
        for bytes in [24, 20] {
            ui.enqueue(bytes, bytes).unwrap();
        }
        for bytes in [8, 16, 4] {
            world.enqueue(bytes, bytes).unwrap();
        }
        let mut frame = UploadBudget::new(56);
        assert_eq!(draw(&mut ui, &mut frame), [24, 20]);
        // 12 bytes are left: the 8-byte job fits, the 16-byte one waits and the 4-byte one behind it with it.
        assert_eq!(draw(&mut world, &mut frame), [8]);
        assert_eq!((frame.spent(), frame.left()), (52, 4));
        let mut frame = UploadBudget::new(56);
        assert_eq!(draw(&mut world, &mut frame), [16, 4]);
        assert!(ui.is_empty() && world.is_empty());
    }

    /// ENG-048 (Q-1650): the frame's first job is written whole even when it alone exceeds the budget, once per
    /// frame across every cache: after it, the other caches' jobs of the frame wait, however small.
    #[test]
    fn eng_048_the_frames_first_job_goes_whole_once_across_the_caches() {
        let mut ui = UploadQueue::new(64);
        let mut world = UploadQueue::new(64);
        ui.enqueue(64, 64).unwrap();
        ui.enqueue(1, 1).unwrap();
        world.enqueue(1, 1).unwrap();
        let mut frame = UploadBudget::new(16);
        assert!(frame.admits(64));
        assert_eq!(draw(&mut ui, &mut frame), [64]);
        assert_eq!((frame.spent(), frame.left()), (64, 0));
        assert!(!frame.admits(1));
        assert_eq!(draw(&mut world, &mut frame), Vec::<usize>::new());
        assert_eq!(draw(&mut ui, &mut frame), Vec::<usize>::new());
        // The next frame's first job is the world's; the UI's job fits what is left.
        let mut frame = UploadBudget::new(16);
        assert_eq!(draw(&mut world, &mut frame), [1]);
        assert_eq!(draw(&mut ui, &mut frame), [1]);
    }

    #[test]
    fn ren_003_failed_upload_leaves_unattempted_jobs_in_order() {
        let mut queue = UploadQueue::new(32);
        queue.enqueue(8, "failed").unwrap();
        queue.enqueue(25, "next frame").unwrap();
        assert_eq!(queue.upload_frame(Err), Err("failed"));
        assert_eq!(
            queue.upload_frame(|job| {
                assert_eq!(job, "next frame");
                Ok::<_, ()>(())
            }),
            Ok(25)
        );
    }

    #[test]
    fn tex_014_every_frame_with_queued_jobs_makes_progress() {
        // Worst case for a FIFO budget: alternating jobs that never pair up within a frame.
        let budget = 100;
        let mut queue = UploadQueue::new(budget);
        let sizes: Vec<usize> = (0..200)
            .map(|i| if i % 2 == 0 { 100 } else { 1 + i % 99 })
            .collect();
        for &bytes in &sizes {
            queue.enqueue(bytes, bytes).unwrap();
        }
        let mut frames = 0;
        let mut drained = Vec::new();
        while !queue.is_empty() {
            let before = queue.len();
            let bytes = queue
                .upload_frame(|job| {
                    drained.push(job);
                    Ok::<_, ()>(())
                })
                .unwrap();
            assert!(queue.len() < before, "a frame with queued jobs uploaded nothing");
            assert!((1..=budget).contains(&bytes));
            frames += 1;
            assert!(frames <= sizes.len());
        }
        assert_eq!(drained, sizes);
        assert_eq!(queue.queued_bytes(), 0);
    }
}
