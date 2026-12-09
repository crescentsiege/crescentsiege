//! Bounded loading waits and ordered progress (ENG-070 to ENG-073, GST-153).

use std::{
    collections::{BTreeMap, btree_map::Entry},
    panic::Location,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use cs_render::resources::UploadBudget;

use crate::{sets::LoadClass, tasks::CompletionSource};

macro_rules! phases {
    ($($phase:ident => $name:literal),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
        pub enum LoadingPhase { $($phase),+ }

        impl LoadingPhase {
            pub const ALL: &'static [Self] = &[$(Self::$phase),+];

            pub fn name(self) -> &'static str {
                match self { $(Self::$phase => $name),+ }
            }

            pub fn named(name: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|phase| phase.name() == name)
            }
        }
    };
}

phases! {
    Start => "start",
    Effects => "effects",
    Zone => "zone",
    TerrainAlloc => "terrain_alloc",
    TerrainPatches => "terrain_patches",
    Grass => "grass",
    TerrainTiles => "terrain_tiles",
    TerrainLightmap => "terrain_lightmap",
    Water => "water",
    ColourMap => "colour_map",
    Objects => "objects",
    ObjectEffects => "object_effects",
    Characters => "characters",
    WorldData => "world_data",
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadingContext {
    Startup,
    ZoneEntry,
    SelectBlack,
    CaptureSetup,
    ViewerOpen,
    Play,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadState {
    Queued,
    Loading,
    Ready,
    Failed,
}

impl LoadState {
    fn done(self) -> bool {
        matches!(self, Self::Ready | Self::Failed)
    }
}

#[derive(Debug, Clone, Copy)]
struct Request {
    class: LoadClass,
    size: u64,
    state: LoadState,
}

/// F3's limits for one frame (ENG-048, ENG-070).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApplyBudget {
    /// Time that applying results may spend: `engine.apply_ms` in play, `engine.apply_loading_ms` in a loading
    /// context (ENG-048). The frame's first result is applied even when it alone exceeds it.
    pub apply: Duration,
    /// How long a loading context may wait for `blocking` requests, counted from the start of F3:
    /// `engine.loading_wait_ms` (ENG-070). Play never waits.
    pub wait: Duration,
}

/// What F3's results upload to the GPU (ENG-048, Q-1650): the frame's one upload budget, which F3's loop shares with
/// every cache, and the result taken from the completion source whose upload did not fit it. A completion source
/// cannot take a result back, so F3 holds that one result here; the next frame applies it first, before taking
/// another, so completion order is kept.
#[derive(Debug)]
pub struct ResultUploads<'a, T, F> {
    /// The frame's upload budget: REN-003's in play, `engine.upload_loading_mib` in a loading context.
    pub frame: &'a mut UploadBudget,
    /// The result held for the next frame, if any; it stays with the caller between frames.
    pub held: &'a mut Option<T>,
    /// Bytes a result will upload when applied; 0 for a result with no GPU upload.
    pub bytes: F,
}

/// Tracks a load's requests, including dependencies discovered by completion handlers.
#[derive(Debug)]
pub struct Loading {
    requests: BTreeMap<u64, Request>,
    reported: BTreeMap<LoadingPhase, f64>,
    pending_uploads: usize,
    developer_checks: bool,
}

impl Loading {
    pub const DEFAULT_WAIT: Duration = Duration::from_millis(30);
    /// `engine.upload_loading_mib`'s default, 256 MiB, in bytes (ENG-048, ENG-140).
    pub const DEFAULT_UPLOAD_LOADING: usize = 256 * 1024 * 1024;

    pub fn new() -> Self {
        Self::with_developer_checks(cfg!(debug_assertions))
    }

    pub fn with_developer_checks(developer_checks: bool) -> Self {
        Self {
            requests: BTreeMap::new(),
            reported: BTreeMap::new(),
            pending_uploads: 0,
            developer_checks,
        }
    }

    /// A repeated request ID counts once. Dependencies use their own IDs and manifest sizes.
    pub fn request(&mut self, id: u64, class: LoadClass, size: u64) -> bool {
        let Entry::Vacant(entry) = self.requests.entry(id) else {
            return false;
        };
        entry.insert(Request {
            class,
            size,
            state: LoadState::Queued,
        });
        true
    }

    pub fn set_state(&mut self, id: u64, state: LoadState) -> bool {
        if let Some(request) = self.requests.get_mut(&id)
            && !request.state.done()
            && state != LoadState::Queued
        {
            request.state = state;
            return true;
        }
        false
    }

    pub fn set_pending_uploads(&mut self, count: usize) {
        self.pending_uploads = count;
    }

    pub fn blocking_done(&self) -> bool {
        self.requests
            .values()
            .all(|r| !matches!(r.class, LoadClass::Blocking(_)) || r.state.done())
    }

    pub fn all_loaded(&self) -> bool {
        self.pending_uploads == 0 && self.requests.values().all(|r| r.state.done())
    }

    pub fn phase_done(&self, phase: LoadingPhase) -> bool {
        self.requests
            .values()
            .all(|r| r.class != LoadClass::Blocking(phase) || r.state.done())
    }

    pub fn fraction(&mut self, phase: LoadingPhase) -> f64 {
        let (done, total) = self
            .requests
            .values()
            .filter(|r| r.class == LoadClass::Blocking(phase))
            .fold((0_u128, 0_u128), |(done, total), r| {
                let size = u128::from(r.size);
                (done + if r.state.done() { size } else { 0 }, total + size)
            });
        let fraction = if total == 0 {
            f64::from(self.phase_done(phase))
        } else {
            done as f64 / total as f64
        };
        let reported = self.reported.entry(phase).or_default();
        *reported = reported.max(fraction);
        *reported
    }

    /// Drains completions at F3 for results that upload nothing to the GPU: as [`Self::apply_completions_within`]
    /// with no upload budget to check.
    #[track_caller]
    pub fn apply_completions<C: CompletionSource + ?Sized>(
        &mut self,
        context: LoadingContext,
        budget: ApplyBudget,
        completions: &C,
        apply: impl FnMut(&mut Self, C::Item),
    ) {
        let uploads = ResultUploads {
            frame: &mut UploadBudget::new(usize::MAX),
            held: &mut None,
            bytes: |_: &C::Item| 0,
        };
        self.apply_completions_within(context, budget, completions, uploads, apply);
    }

    /// Drains completions at F3: a channel, or the worker pool's completion queue (ENG-047). Results are applied
    /// whole, in completion order, until the time spent applying them reaches `budget.apply` or the frame's upload
    /// budget (`uploads.frame`) cannot take the next one (ENG-048); in a loading context it then waits for the
    /// `blocking` requests until `budget.wait` has passed since F3 began (ENG-070), applying what arrives while both
    /// budgets last. The time budget is checked after each result, so the result that crosses it is applied. The
    /// upload budget is checked before each result, from what `uploads.bytes` says it will upload: a result that
    /// does not fit what the frame has left is held (`uploads.held`) and F3 stops, except the frame's first upload,
    /// which is applied whole (Q-1650). A held result is applied first at the next F3. The callback can enqueue
    /// dependencies before the next check.
    #[track_caller]
    pub fn apply_completions_within<C: CompletionSource + ?Sized>(
        &mut self,
        context: LoadingContext,
        budget: ApplyBudget,
        completions: &C,
        uploads: ResultUploads<'_, C::Item, impl Fn(&C::Item) -> usize>,
        mut apply: impl FnMut(&mut Self, C::Item),
    ) {
        let start = Instant::now();
        let mut spent = Duration::ZERO;
        let ResultUploads { frame, held, bytes } = uploads;
        let first = held.take();
        // Applies one result if the frame's upload budget takes it, else holds it; false once F3 must stop.
        let mut apply_within = |load: &mut Self, value: C::Item| {
            let upload = bytes(&value);
            if !frame.admits(upload) {
                *held = Some(value);
                return false;
            }
            frame.spend(upload);
            let applying = Instant::now();
            apply(load, value);
            spent = spent.saturating_add(applying.elapsed());
            spent < budget.apply
        };
        if let Some(value) = first
            && !apply_within(self, value)
        {
            return;
        }
        while let Some(value) = completions.try_next() {
            if !apply_within(self, value) {
                return;
            }
        }
        if context != LoadingContext::Play {
            self.wait_for(
                context,
                budget.wait.saturating_sub(start.elapsed()),
                completions,
                false,
                apply_within,
            );
        }
    }

    /// Waits in bounded slices during capture or viewer setup. A caller can continue pumping
    /// frames between slices while upload work finishes.
    #[track_caller]
    pub fn wait_all<C: CompletionSource + ?Sized>(
        &mut self,
        context: LoadingContext,
        budget: Duration,
        completions: &C,
        mut apply: impl FnMut(&mut Self, C::Item),
    ) {
        self.wait_for(context, budget, completions, true, |load, value| {
            apply(load, value);
            true
        });
    }

    #[track_caller]
    fn wait_for<C: CompletionSource + ?Sized>(
        &mut self,
        context: LoadingContext,
        budget: Duration,
        completions: &C,
        all: bool,
        mut apply: impl FnMut(&mut Self, C::Item) -> bool,
    ) {
        if context == LoadingContext::Play {
            invalid_wait(Location::caller(), self.developer_checks);
            return;
        }
        let start = Instant::now();
        let done = |load: &Self| {
            if all {
                load.all_loaded()
            } else {
                load.blocking_done()
            }
        };
        while !done(self) {
            let remaining = budget.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                break;
            }
            let Some(value) = completions.next_timeout(remaining) else {
                break;
            };
            if !apply(self, value) {
                break;
            }
        }
    }
}

impl Default for Loading {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(clippy::panic)] // ENG-071 requires an assertion for a programmer-requested wait in play.
fn invalid_wait(caller: &'static Location<'static>, developer_checks: bool) {
    assert!(!developer_checks, "loading wait requested in play at {caller}");
    static WARNED: OnceLock<Mutex<Vec<&'static Location<'static>>>> = OnceLock::new();
    let mut warned = WARNED
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !warned.contains(&caller) {
        warned.push(caller);
        tracing::warn!(%caller, "loading wait requested in play");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    /// One budget for applying and for the loading wait.
    fn both(budget: Duration) -> ApplyBudget {
        ApplyBudget {
            apply: budget,
            wait: budget,
        }
    }

    #[test] // ENG-071: a wait in play fails an assertion with developer checks; otherwise it returns at once.
    fn eng_071_wait_in_play_asserts_with_developer_checks_and_otherwise_returns_at_once() {
        let (sender, completions) = mpsc::channel::<u64>();
        let mut loading = Loading::with_developer_checks(false);
        loading.request(1, LoadClass::Blocking(LoadingPhase::Zone), 1);
        assert!(sender.send(1).is_ok());
        for _ in 0..2 {
            loading.wait_all(
                LoadingContext::Play,
                Duration::from_secs(60),
                &completions,
                |_, _| {
                    panic!("a wait in play must not consume completions");
                },
            );
        }
        assert!(!loading.blocking_done());
        assert_eq!(completions.try_recv().ok(), Some(1));

        let failed = std::panic::catch_unwind(|| {
            let (_sender, completions) = mpsc::channel::<u64>();
            let mut loading = Loading::with_developer_checks(true);
            loading.wait_all(LoadingContext::Play, Duration::ZERO, &completions, |_, _| {});
        });
        assert!(failed.is_err());
    }

    #[test]
    fn eng_070_f3_applies_ready_work_and_returns_when_budget_runs_out() -> Result<(), mpsc::SendError<u64>> {
        let (sender, completions) = mpsc::channel();
        let mut loading = Loading::with_developer_checks(true);
        let class = LoadClass::Blocking(LoadingPhase::Zone);
        loading.request(1, class, 1);
        loading.request(2, class, 1);
        sender.send(1)?;
        sender.send(2)?;

        let apply = |loading: &mut Loading, id| {
            assert!(loading.set_state(id, LoadState::Ready));
        };
        loading.apply_completions(LoadingContext::Play, both(Duration::ZERO), &completions, apply);
        assert!(!loading.blocking_done());
        loading.apply_completions(
            LoadingContext::ZoneEntry,
            both(Duration::ZERO),
            &completions,
            apply,
        );
        assert!(loading.blocking_done());

        loading.request(3, class, 1);
        // Play with an empty completion queue must not enter the loading wait.
        loading.apply_completions(LoadingContext::Play, both(Duration::ZERO), &completions, apply);
        assert!(!loading.blocking_done());
        Ok(())
    }

    #[test]
    fn eng_048_f3_applies_whole_results_in_completion_order_and_always_the_first()
    -> Result<(), mpsc::SendError<u64>> {
        let (sender, completions) = mpsc::channel();
        let mut loading = Loading::with_developer_checks(true);
        for id in [3, 1, 2] {
            loading.request(id, LoadClass::Normal, 1);
            sender.send(id)?;
        }
        // A spent budget still applies the frame's first result; the rest wait for later frames.
        let mut applied = Vec::new();
        for frame in 0..3 {
            loading.apply_completions(
                LoadingContext::Play,
                both(Duration::ZERO),
                &completions,
                |load, id| {
                    assert!(load.set_state(id, LoadState::Ready));
                    applied.push((frame, id));
                },
            );
        }
        assert_eq!(applied, [(0, 3), (1, 1), (2, 2)]);
        assert!(loading.all_loaded());

        // Within budget, everything queued is applied in one frame, still in completion order.
        for id in [6, 4, 5] {
            loading.request(id, LoadClass::Normal, 1);
            sender.send(id)?;
        }
        let mut order = Vec::new();
        loading.apply_completions(
            LoadingContext::Play,
            both(Duration::from_secs(60)),
            &completions,
            |load, id| {
                load.set_state(id, LoadState::Ready);
                order.push(id);
            },
        );
        assert_eq!(order, [6, 4, 5]);
        Ok(())
    }

    /// ENG-048, ENG-070, ENG-140: F3's apply budget (`engine.apply_ms`, `engine.apply_loading_ms`) is apart from
    /// the loading wait (`engine.loading_wait_ms`): a large apply budget applies everything queued with no wait, a
    /// spent one ends a loading context's wait at once and leaves later results for the next frame, and the wait
    /// alone bounds how long F3 waits for `blocking` requests.
    #[test]
    fn eng_048_070_140_the_apply_budget_is_apart_from_the_loading_wait() -> Result<(), mpsc::SendError<u64>> {
        let (sender, completions) = mpsc::channel();
        let mut loading = Loading::with_developer_checks(true);
        fn apply(applied: &mut Vec<u64>) -> impl FnMut(&mut Loading, u64) + '_ {
            move |load, id| {
                assert!(load.set_state(id, LoadState::Ready));
                applied.push(id);
            }
        }
        let long = Duration::from_secs(60);
        let mut applied = Vec::new();
        for id in 1..=3 {
            loading.request(id, LoadClass::Normal, 1);
            sender.send(id)?;
        }
        let budget = ApplyBudget {
            apply: long,
            wait: Duration::ZERO,
        };
        loading.apply_completions(LoadingContext::Play, budget, &completions, apply(&mut applied));
        assert_eq!(applied, [1, 2, 3]);

        // A `blocking` request that never finishes. With the apply budget spent by the first result that arrives
        // during the wait, F3 returns at once; the second result waits for the next frame.
        loading.request(4, LoadClass::Blocking(LoadingPhase::Zone), 1);
        for id in [5, 6] {
            loading.request(id, LoadClass::Normal, 1);
        }
        let late = sender.clone();
        let arrivals = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            late.send(5).and_then(|()| late.send(6))
        });
        let wait = Duration::from_secs(5);
        let budget = ApplyBudget {
            apply: Duration::ZERO,
            wait,
        };
        let start = Instant::now();
        applied.clear();
        loading.apply_completions(
            LoadingContext::ZoneEntry,
            budget,
            &completions,
            apply(&mut applied),
        );
        assert!(start.elapsed() < wait, "waited {:?}", start.elapsed());
        assert_eq!(applied, [5]);
        assert!(arrivals.join().is_ok_and(|sent| sent.is_ok()));
        assert_eq!(completions.try_recv(), Ok(6));

        // With apply time to spare, the wait for `blocking` requests ends when the loading wait has passed.
        let wait = Duration::from_millis(20);
        let start = Instant::now();
        let budget = ApplyBudget { apply: long, wait };
        loading.apply_completions(LoadingContext::ZoneEntry, budget, &completions, |_, _| {});
        let waited = start.elapsed();
        assert!(
            waited >= wait && waited < Duration::from_secs(5),
            "waited {waited:?}"
        );
        assert!(!loading.blocking_done());
        Ok(())
    }

    /// One F3 over `completions` with `frame` as the frame's upload budget: returns the results applied.
    fn f3_within(
        loading: &mut Loading,
        context: LoadingContext,
        completions: &mpsc::Receiver<u64>,
        frame: &mut UploadBudget,
        held: &mut Option<u64>,
        bytes: impl Fn(&u64) -> usize,
    ) -> Vec<u64> {
        let budget = ApplyBudget {
            apply: Duration::from_secs(60),
            wait: Duration::ZERO,
        };
        let mut applied = Vec::new();
        let uploads = ResultUploads { frame, held, bytes };
        loading.apply_completions_within(context, budget, completions, uploads, |load, id| {
            load.set_state(id, LoadState::Ready);
            applied.push(id);
        });
        applied
    }

    /// ENG-048 (Q-1650): F3 checks the frame's upload budget before each result. A result whose upload does not fit
    /// what the frame has left is not applied: F3 holds it and stops, and the next frame applies it first, in
    /// completion order, with the budget afresh. Results that upload nothing cost nothing. What F3 leaves, the
    /// frame's caches share.
    #[test]
    fn eng_048_f3_checks_the_upload_budget_before_each_result_and_holds_one_that_does_not_fit()
    -> Result<(), mpsc::SendError<u64>> {
        let (sender, completions) = mpsc::channel();
        let mut loading = Loading::with_developer_checks(true);
        // Result `id` uploads `id` bytes; 0 is a result with no GPU upload.
        for id in [40, 0, 41, 30, 42, 0] {
            loading.request(id, LoadClass::Normal, 1);
            sender.send(id)?;
        }
        let bytes = |id: &u64| usize::try_from(*id).unwrap_or(usize::MAX);
        let mut held = None;
        let mut frame = UploadBudget::new(100);
        let context = LoadingContext::ZoneEntry;
        let applied = f3_within(&mut loading, context, &completions, &mut frame, &mut held, bytes);
        // 30 bytes would take the frame to 111: it waits, held, and nothing after it is taken.
        assert_eq!((applied, frame.spent(), held), (vec![40, 0, 41], 81, Some(30)));
        // The frame's caches draw what F3 left: 19 bytes.
        let mut cache = cs_render::resources::UploadQueue::new(32);
        for job in [16, 8] {
            assert!(cache.enqueue(job, job).is_ok());
        }
        assert_eq!(cache.upload_within(&mut frame, |_| Ok::<_, ()>(())), Ok(16));
        assert_eq!((frame.spent(), cache.len()), (97, 1));

        let mut frame = UploadBudget::new(100);
        let applied = f3_within(&mut loading, context, &completions, &mut frame, &mut held, bytes);
        assert_eq!((applied, frame.spent(), held), (vec![30, 42, 0], 72, None));
        let mut frame = UploadBudget::new(100);
        let applied = f3_within(&mut loading, context, &completions, &mut frame, &mut held, bytes);
        assert_eq!((applied, frame.spent(), held), (vec![], 0, None));
        assert!(loading.all_loaded());
        Ok(())
    }

    /// ENG-048 (Q-1650): the frame's first upload is applied whole even when it alone exceeds the upload budget, in
    /// play as in a loading context, and only once per frame across F3 and the caches: the next result waits, and
    /// in a frame whose budget something else already drew from, an oversized result waits too.
    #[test]
    fn eng_048_the_first_result_is_applied_even_when_it_alone_exceeds_the_upload_budget()
    -> Result<(), mpsc::SendError<u64>> {
        let (sender, completions) = mpsc::channel();
        let mut loading = Loading::with_developer_checks(true);
        for id in [1, 2, 3, 4] {
            loading.request(id, LoadClass::Normal, 1);
            sender.send(id)?;
        }
        let mut held = None;
        let mut applied = Vec::new();
        // Every result uploads 1,000 bytes; a budget of 0 is used up before the first, which goes all the same.
        for (context, budget) in [
            (LoadingContext::Play, 64),
            (LoadingContext::Startup, 0),
            (LoadingContext::Play, 64),
        ] {
            let mut frame = UploadBudget::new(budget);
            let frame_applied = f3_within(&mut loading, context, &completions, &mut frame, &mut held, |_| {
                1_000
            });
            assert_eq!(frame.spent(), 1_000, "{context:?}");
            applied.extend(frame_applied.into_iter().map(|id| (context, id)));
        }
        assert_eq!(
            applied,
            [
                (LoadingContext::Play, 1),
                (LoadingContext::Startup, 2),
                (LoadingContext::Play, 3)
            ]
        );
        assert_eq!(held, Some(4));
        // A frame whose first job was a cache's: the held result no longer goes over the budget.
        let mut frame = UploadBudget::new(64);
        frame.spend(1);
        let frame_applied = f3_within(
            &mut loading,
            LoadingContext::Play,
            &completions,
            &mut frame,
            &mut held,
            |_| 1_000,
        );
        assert_eq!((frame_applied, frame.spent(), held), (vec![], 1, Some(4)));
        Ok(())
    }

    /// T-ENG-07 (ENG-048): a burst of 500 ready textures is applied over several frames, in completion order. In
    /// each frame the results applied before the last one took less than `engine.apply_ms` (the result that crosses
    /// it is applied), and F3 and a texture cache together upload no more than the frame's one budget, except a frame
    /// whose first job alone is larger: that job, larger than the budget, is still applied, whole and alone.
    #[test]
    fn t_eng_07_a_burst_of_500_ready_textures_is_applied_over_frames_within_both_budgets()
    -> Result<(), mpsc::SendError<u64>> {
        const TEXTURES: u64 = 500;
        const OVERSIZED: u64 = 250;
        const KIB: usize = 1024;
        let budget = ApplyBudget {
            apply: Duration::from_millis(2),
            wait: Duration::ZERO,
        };
        let frame_budget = 1024 * KIB;
        // Texture `id` uploads 40 to 280 KiB; one of them is three times the frame's budget.
        let bytes = |id: &u64| {
            if *id == OVERSIZED {
                3 * frame_budget
            } else {
                (usize::try_from(*id % 7).unwrap_or_default() + 1) * 40 * KIB
            }
        };
        // Applying a texture spends about 0.5 ms of the frame thread, so the 2 ms budget ends a frame after a few.
        let work = Duration::from_micros(500);

        let (sender, completions) = mpsc::channel();
        let mut loading = Loading::with_developer_checks(true);
        for id in 0..TEXTURES {
            loading.request(id, LoadClass::Normal, 1);
            sender.send(id)?;
        }
        let mut held = None;
        let mut applied = Vec::new();
        let mut frames = 0;
        let mut oversized_frame = None;
        while !loading.all_loaded() {
            assert!(frames < 10 * TEXTURES, "the burst never finished");
            frames += 1;
            let mut frame = UploadBudget::new(frame_budget);
            // What this frame applied: each result's upload and the frame-thread time it took.
            let mut this_frame: Vec<(u64, usize, Duration)> = Vec::new();
            let uploads = ResultUploads {
                frame: &mut frame,
                held: &mut held,
                bytes,
            };
            loading.apply_completions_within(
                LoadingContext::Play,
                budget,
                &completions,
                uploads,
                |load, id| {
                    let start = Instant::now();
                    while start.elapsed() < work {
                        std::hint::spin_loop();
                    }
                    assert!(load.set_state(id, LoadState::Ready));
                    this_frame.push((id, bytes(&id), start.elapsed()));
                },
            );
            // A texture cache's own uploads share the frame's budget with F3: it takes what F3 left.
            let mut cache = cs_render::resources::UploadQueue::new(frame_budget);
            assert!(cache.enqueue(64 * KIB, ()).is_ok());
            let cache_bytes = cache.upload_within(&mut frame, |()| Ok::<_, ()>(()));
            assert!(cache_bytes.is_ok());

            assert!(!this_frame.is_empty(), "frame {frames} applied nothing");
            let before_last: Duration = this_frame[..this_frame.len() - 1]
                .iter()
                .map(|&(_, _, spent)| spent)
                .sum();
            assert!(
                before_last < budget.apply,
                "frame {frames} spent {before_last:?} before its last result"
            );
            let f3_bytes: usize = this_frame.iter().map(|&(_, upload, _)| upload).sum();
            if this_frame[0].1 > frame_budget {
                assert_eq!(
                    this_frame.len(),
                    1,
                    "frame {frames}: an oversized first job goes alone"
                );
                assert_eq!(
                    frame.spent(),
                    this_frame[0].1,
                    "frame {frames}: and the cache waits"
                );
                oversized_frame = Some(frames);
            } else {
                assert!(
                    frame.spent() <= frame_budget,
                    "frame {frames} uploaded {} of {frame_budget}",
                    frame.spent()
                );
                assert!(f3_bytes <= frame_budget);
            }
            applied.extend(this_frame.iter().map(|&(id, _, _)| id));
        }
        assert_eq!(applied, (0..TEXTURES).collect::<Vec<_>>(), "completion order");
        assert!(oversized_frame.is_some(), "the oversized texture was applied");
        // 70 MiB of uploads at 1 MiB a frame, and 50 ms of applying at 2 ms a frame: several frames, not one.
        assert!(frames >= 25, "{frames} frames");
        Ok(())
    }

    #[test]
    fn eng_072_progress_weights_finished_bytes_and_never_recedes() {
        let phase = LoadingPhase::Zone;
        let class = LoadClass::Blocking(phase);
        let mut loading = Loading::new();
        assert!(loading.request(1, class, 3));
        assert!(loading.request(2, class, 1));
        assert!(!loading.request(1, class, 100));
        loading.request(3, LoadClass::Blocking(LoadingPhase::Effects), 100);
        loading.request(4, LoadClass::High, 100);
        assert_eq!(loading.fraction(phase), 0.0);
        loading.set_state(1, LoadState::Ready);
        assert_eq!(loading.fraction(phase), 0.75);

        loading.request(5, class, 12); // Dependency discovered while applying a result.
        loading.set_state(2, LoadState::Failed);
        assert_eq!(loading.fraction(phase), 0.75);
        assert!(!loading.phase_done(phase));
        loading.set_state(5, LoadState::Ready);
        assert_eq!(loading.fraction(phase), 1.0);
        assert!(loading.phase_done(phase));
        assert!(!loading.blocking_done());
    }

    #[test]
    fn eng_073_all_loaded_includes_every_class_and_pending_uploads() -> Result<(), mpsc::SendError<u64>> {
        let (sender, completions) = mpsc::channel();
        let mut loading = Loading::new();
        loading.request(1, LoadClass::Blocking(LoadingPhase::Zone), 1);
        loading.request(2, LoadClass::Normal, 1);
        loading.request(3, LoadClass::High, 1);
        loading.set_state(1, LoadState::Failed);
        loading.set_state(2, LoadState::Ready);
        loading.set_pending_uploads(1);
        assert!(loading.blocking_done());
        assert!(!loading.all_loaded());

        sender.send(3)?;
        loading.wait_all(
            LoadingContext::CaptureSetup,
            Duration::ZERO,
            &completions,
            |_, _| unreachable!("a zero budget cannot wait"),
        );
        assert_eq!(completions.try_recv(), Ok(3));
        assert!(loading.set_state(3, LoadState::Loading));
        assert!(!loading.all_loaded());
        sender.send(3)?;
        sender.send(4)?;
        sender.send(5)?;
        drop(sender);
        loading.wait_all(
            LoadingContext::CaptureSetup,
            Duration::from_secs(1),
            &completions,
            |load, id| {
                if id == 3 {
                    assert!(load.set_state(id, LoadState::Failed));
                    assert!(!load.all_loaded());
                } else {
                    assert_eq!(id, 4);
                    load.set_pending_uploads(0);
                }
            },
        );
        assert!(loading.all_loaded());
        assert_eq!(completions.try_recv(), Ok(5));
        Ok(())
    }
}
