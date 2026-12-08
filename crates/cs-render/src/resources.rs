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
        self.upload_within(self.budget, upload)
    }

    /// As [`Self::upload_frame`], spending at most `limit` bytes (and never more than the budget): the part of a
    /// frame's budget that other queues have left (REN-003). Returns the bytes spent. A job larger than `limit`
    /// waits for a frame with more left, so a `limit` of 0 uploads nothing.
    pub fn upload_within<E>(
        &mut self,
        limit: usize,
        mut upload: impl FnMut(T) -> Result<(), E>,
    ) -> Result<usize, E> {
        let limit = limit.min(self.budget);
        let mut remaining = limit;
        while self.pending.front().is_some_and(|(bytes, _)| *bytes <= remaining) {
            if let Some((bytes, job)) = self.pending.pop_front() {
                remaining -= bytes;
                upload(job)?;
            }
        }
        Ok(limit - remaining)
    }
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
