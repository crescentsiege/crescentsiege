//! TST-007 unit tests of the outfit loading decisions: synthetic requests, channels and asset IDs, no GPU.

use std::{
    cell::Cell,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant},
};

use super::*;

const PATIENCE: Duration = Duration::from_secs(30);

fn pool(workers: u8) -> TaskPool {
    TaskPool::start(&PoolConfig::new(workers, 65_536, 512).unwrap()).unwrap()
}

fn thread_name() -> String {
    thread::current().name().unwrap_or_default().to_owned()
}

type Task = mpsc::SyncSender<Result<&'static str>>;

fn running(loads: &mut Loads<&'static str>, id: EntityId, revision: Revision) -> Task {
    let (send, task) = mpsc::sync_channel(1);
    loads.mark(id, revision);
    loads.start(id, revision, task, None);
    send
}

fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|&(slot, asset)| (slot.to_owned(), asset.to_owned()))
        .collect()
}

#[test]
fn ent_022_load_order_is_own_then_selection_then_nearest_each_frame() {
    let candidates = [
        (5, Vec3::new(9.0, 0.0, 0.0)),
        (1, Vec3::new(50.0, 0.0, 0.0)),
        (3, Vec3::new(2.0, 0.0, 0.0)),
        (7, Vec3::new(40.0, 0.0, 0.0)),
        (4, Vec3::new(-6.0, 0.0, 0.0)),
    ];
    let order = |eye| {
        let mut list = candidates.to_vec();
        load_order(&mut list, |&candidate| candidate, Some(1), Some(7), eye);
        list.into_iter().map(|(id, _)| id).collect::<Vec<_>>()
    };
    // The own entity and the selection come first however far they are.
    assert_eq!(order(Vec3::ZERO), [1, 7, 3, 4, 5]);
    // The rest follow the camera as it moves.
    assert_eq!(order(Vec3::new(10.0, 0.0, 0.0)), [1, 7, 5, 3, 4]);
    // With no own entity or selection, distance alone decides.
    let mut list = candidates.to_vec();
    load_order(&mut list, |&candidate| candidate, None, None, Vec3::ZERO);
    assert_eq!(
        list.iter().map(|&(id, _)| id).collect::<Vec<_>>(),
        [3, 4, 5, 7, 1]
    );
}

#[test]
fn ent_022_at_most_load_concurrency_loads_run_at_once() {
    let mut loads = Loads::default();
    assert_eq!(loads.slots(4, 0), 4);
    let _a = running(&mut loads, 1, Revision(1, 0));
    let _b = running(&mut loads, 2, Revision(1, 0));
    assert_eq!(loads.slots(4, 0), 2);
    // Characters built but still uploading count against the limit too.
    assert_eq!(loads.slots(4, 1), 1);
    assert_eq!(loads.slots(4, 2), 0);
    assert_eq!(loads.slots(1, 0), 0, "never below zero");
    assert_eq!(loads.slots(64, 0), 62);
    // A running load is not started twice.
    assert!(!loads.wants(1, Revision(1, 0)));
    assert!(
        !loads.wants(1, Revision(1, 1)),
        "a new revision waits for the running load"
    );
    assert!(loads.wants(3, Revision(1, 0)));
}

#[test]
fn ent_022_collecting_loads_never_waits_for_a_running_one() {
    let mut loads = Loads::default();
    let slow = running(&mut loads, 1, Revision(1, 0));
    let fast = running(&mut loads, 2, Revision(1, 0));
    let lost = running(&mut loads, 3, Revision(1, 0));
    assert!(
        loads.finished().is_empty(),
        "nothing finished, nothing waited for"
    );
    assert_eq!(loads.slots(4, 0), 1);

    fast.send(Ok("fast")).unwrap();
    drop(lost);
    let done = loads.finished();
    assert_eq!(done.len(), 2);
    assert!(matches!(done[0], (2, Revision(1, 0), Ok("fast"))));
    let (id, _, error) = &done[1];
    assert_eq!(*id, 3);
    assert_eq!(
        error.as_ref().unwrap_err().to_string(),
        "internal: the outfit load task ended without a result"
    );
    assert_eq!(loads.slots(4, 0), 3, "the slow load still holds its slot");

    slow.send(Ok("slow")).unwrap();
    let done = loads.finished();
    assert!(matches!(done[..], [(1, Revision(1, 0), Ok("slow"))]));
    assert_eq!(loads.slots(4, 0), 4);
}

#[test]
fn ent_022_assets_are_shared_by_asset_id() {
    let loaded = Cell::new(0);
    let load = |id: &String| {
        loaded.set(loaded.get() + 1);
        Ok(format!("mesh of {id}"))
    };
    let mut cache: HashMap<String, Arc<String>> = HashMap::new();
    let first = shared(&mut cache, &"parts/a".to_owned(), load).unwrap();
    let second = shared(&mut cache, &"parts/a".to_owned(), load).unwrap();
    let other = shared(&mut cache, &"parts/b".to_owned(), load).unwrap();
    assert!(Arc::ptr_eq(&first, &second), "two characters share one asset");
    assert!(!Arc::ptr_eq(&first, &other));
    assert_eq!(loaded.get(), 2);
    assert!(in_use(&first));

    // A failed load stores nothing, so the next character tries again.
    let failed = shared(&mut cache, &"parts/c".to_owned(), |_| {
        Err::<String, _>("bad".into())
    });
    assert!(failed.is_err());
    assert!(!cache.contains_key("parts/c"));

    // Character plans are cached by key in the same way, from loader threads.
    let plans = Mutex::new(BTreeMap::new());
    let plan = |key: &(&str, bool)| {
        loaded.set(loaded.get() + 1);
        Ok(Arc::new(key.0.to_owned()))
    };
    let a = cached(&plans, ("char/a", true), 1.0, plan).unwrap();
    let b = cached(&plans, ("char/a", true), 2.0, plan).unwrap();
    let c = cached(&plans, ("char/a", false), 2.0, plan).unwrap();
    assert!(Arc::ptr_eq(&a, &b));
    assert!(!Arc::ptr_eq(&a, &c));
    assert_eq!(loaded.get(), 4);
    assert_eq!(
        plans.lock().unwrap()[&("char/a", true)].0,
        2.0,
        "a hit stamps its use"
    );
}

#[test]
fn ent_025_requests_are_not_retried_until_dressed_again() {
    let mut loads = Loads::default();
    let task = running(&mut loads, 1, Revision(1, 0));
    let other = running(&mut loads, 2, Revision(1, 0));
    task.send(Err("missing descriptor".into())).unwrap();
    other.send(Ok("model")).unwrap();
    let done = loads.finished();
    assert!(done[0].2.is_err());
    assert!(
        matches!(done[1], (2, _, Ok("model"))),
        "the failure did not touch entity 2"
    );

    assert!(!loads.wants(1, Revision(1, 0)), "a failed load is not retried");
    assert!(
        loads.wants(1, Revision(1, 1)),
        "a new looks revision dresses it again"
    );
    assert!(loads.wants(1, Revision(2, 0)), "so does a respawn");
    assert!(!loads.wants(2, Revision(1, 0)));

    loads.retain_requests(|id| id != 1, |_| {});
    assert!(
        loads.wants(1, Revision(1, 0)),
        "a removed entity's request is forgotten"
    );
}

#[test]
fn ent_025_a_failed_piece_is_logged_once_per_asset_id_and_affects_no_other_entity() {
    let mut failures = BTreeSet::new();
    let attempts = Cell::new(0);
    let load = |asset: &str| {
        attempts.set(attempts.get() + 1);
        match asset {
            "parts/missing" => Err::<String, _>("missing".into()),
            asset => Ok(asset.to_owned()),
        }
    };
    // Two entities wear the missing part; each still tries it, the log keeps one entry.
    assert_eq!(load_live_piece("parts/missing", None, &mut failures, load), None);
    assert_eq!(load_live_piece("parts/missing", None, &mut failures, load), None);
    assert_eq!(attempts.get(), 2);
    assert_eq!(failures, BTreeSet::from(["parts/missing".to_owned()]));
    // Some parts failing leaves the rest of the outfit loading, with the slot's default piece.
    assert_eq!(
        load_live_piece("parts/missing", Some("parts/base"), &mut failures, load).as_deref(),
        Some("parts/base")
    );
    assert_eq!(
        load_live_piece("parts/ok", Some("parts/base"), &mut failures, load).as_deref(),
        Some("parts/ok")
    );
    assert_eq!(failures.len(), 1);

    // A built part whose textures fail validation is logged once too, then replaced.
    let mut logged = Vec::new();
    let defaults = map(&[("body", "parts/base")]);
    for _ in 0..2 {
        let mut parts = map(&[("body", "parts/bad")]);
        let changed = fall_back(
            &mut parts,
            &defaults,
            [("body", "parts/bad", Piece::Failed)],
            String::as_str,
            &mut failures,
            |asset| logged.push(asset.to_owned()),
        );
        assert!(changed);
        assert_eq!(parts, defaults);
    }
    assert_eq!(logged, ["parts/bad"]);
}

#[test]
fn ent_026_released_assets_stay_for_keep_assets_then_go() {
    let keep = 30.0;
    // An asset in use is stamped and stays, however long ago it was loaded.
    let mut last = 0.0;
    assert!(keep_cached(&mut last, true, 100.0, keep));
    assert_eq!(last, 100.0);
    // After its last user is removed it stays for `keep_assets` from that last use.
    assert!(keep_cached(&mut last, false, 129.9, keep));
    assert_eq!(last, 100.0, "an unused check does not stamp");
    assert!(!keep_cached(&mut last, false, 130.0, keep));
    // 0 releases at once.
    let mut last = 5.0;
    assert!(!keep_cached(&mut last, false, 5.0, 0.0));
}

#[test]
fn ent_026_an_entity_coming_back_within_keep_assets_does_not_reload() {
    let keep = 30.0;
    let loads = Cell::new(0);
    let load = |key: &&str| {
        loads.set(loads.get() + 1);
        Ok(Arc::new((*key).to_owned()))
    };
    let cache = Mutex::new(BTreeMap::new());
    let release = |now: f64| {
        cache
            .lock()
            .unwrap()
            .retain(|_, (last, asset): &mut (f64, Arc<String>)| keep_cached(last, in_use(asset), now, keep));
    };

    let user = cached(&cache, "char/a", 0.0, load).unwrap();
    release(50.0);
    assert_eq!(cache.lock().unwrap()[&"char/a"].0, 50.0, "in use at 50 s");
    drop(user); // the entity leaves range
    release(79.0);
    let user = cached(&cache, "char/a", 79.0, load).unwrap();
    assert_eq!(loads.get(), 1, "reused without reloading");
    drop(user);
    release(108.9);
    assert!(cache.lock().unwrap().contains_key(&"char/a"));
    release(109.0);
    assert!(
        cache.lock().unwrap().is_empty(),
        "released 30 s after its last use"
    );
    let _user = cached(&cache, "char/a", 110.0, load).unwrap();
    assert_eq!(loads.get(), 2);
}

#[test]
fn ent_092_pieces_not_ready_at_a_timed_swap_draw_the_slots_default() {
    let mut failures = BTreeSet::new();
    let defaults = map(&[
        ("body", "parts/body0"),
        ("legs", "parts/legs0"),
        ("hands", "parts/hands0"),
    ]);
    let mut parts = map(&[
        ("body", "parts/body1"),
        ("legs", "parts/legs1"),
        ("hands", "parts/hands1"),
        ("cape", "parts/cape1"),
        ("head", "parts/head1"),
    ]);
    let mut logged = Vec::new();
    let changed = fall_back(
        &mut parts,
        &defaults,
        [
            ("body", "parts/body1", Piece::Loading),
            ("legs", "parts/legs1", Piece::Failed),
            ("hands", "parts/hands1", Piece::Ready),
            ("cape", "parts/cape1", Piece::Loading),
            ("head", "parts/head1", Piece::Ready),
        ],
        String::as_str,
        &mut failures,
        |asset| logged.push(asset.to_owned()),
    );
    assert!(changed);
    assert_eq!(
        parts,
        map(&[
            ("body", "parts/body0"),
            ("legs", "parts/legs0"),
            ("hands", "parts/hands1"),
            ("head", "parts/head1"),
        ]),
        "late and failed pieces use the default; a slot with no default is not drawn"
    );
    assert_eq!(logged, ["parts/legs1"], "a late piece is not a failure");

    // The swap is due once, at the timeout, and only when an old model is drawn meanwhile.
    assert!(!timed_swap_due(4.9, 0.0, 5.0, false, true));
    assert!(timed_swap_due(5.0, 0.0, 5.0, false, true));
    assert!(!timed_swap_due(6.0, 0.0, 5.0, true, true));
    assert!(!timed_swap_due(6.0, 0.0, 5.0, false, false));
    assert!(timed_swap_due(0.0, 0.0, 0.0, false, true), "0 swaps at once");

    // Nothing ready to change: the outfit stays as it is.
    let before = parts.clone();
    let unchanged = fall_back(
        &mut parts,
        &defaults,
        [("body", "parts/body0", Piece::Ready)],
        String::as_str,
        &mut failures,
        |_| {},
    );
    assert!(!unchanged);
    assert_eq!(parts, before);
}

#[test]
fn ent_092_a_default_piece_that_also_failed_is_not_drawn() {
    #[derive(Debug, Clone, PartialEq)]
    struct Plug {
        asset: String,
        joint: u8,
    }
    let plug = |asset: &str, joint| Plug {
        asset: asset.to_owned(),
        joint,
    };
    let defaults = BTreeMap::from([("right".to_owned(), plug("plugs/fist", 4))]);
    let mut plugs = BTreeMap::from([("right".to_owned(), plug("plugs/sword", 4))]);
    let mut failures = BTreeSet::new();
    fn asset(plug: &Plug) -> &str {
        &plug.asset
    }

    // The worn plug failed: the hand's descriptor plug stands in, with its own entry.
    assert!(fall_back(
        &mut plugs,
        &defaults,
        [("right", "plugs/sword", Piece::Failed)],
        asset,
        &mut failures,
        |_| {},
    ));
    assert_eq!(plugs, defaults);
    // The default failed as well: nothing is drawn in that slot.
    assert!(fall_back(
        &mut plugs,
        &defaults,
        [("right", "plugs/fist", Piece::Failed)],
        asset,
        &mut failures,
        |_| {},
    ));
    assert!(plugs.is_empty());
    assert_eq!(failures.len(), 2);

    // At load time: the worn piece, then the default, then none.
    let mut tried = Vec::new();
    let piece = load_live_piece("parts/a", Some("parts/a0"), &mut BTreeSet::new(), |asset| {
        tried.push(asset.to_owned());
        Err::<(), _>("bad".into())
    });
    assert_eq!(piece, None);
    assert_eq!(tried, ["parts/a", "parts/a0"]);
    // A slot whose default is the worn piece tries it once.
    let mut tried = Vec::new();
    let piece = load_live_piece("parts/a0", Some("parts/a0"), &mut BTreeSet::new(), |asset| {
        tried.push(asset.to_owned());
        Err::<(), _>("bad".into())
    });
    assert_eq!(piece, None);
    assert_eq!(tried, ["parts/a0"]);
}

#[test]
fn itm_077_only_the_worn_items_part_takes_its_overlay() {
    let overlays = map(&[("upper", "wear.ktx2"), ("lower", "wear.ktx2")]);
    let parts = map(&[
        ("upper", "armour.glb"),
        ("lower", "trousers.glb"),
        ("face", "face.glb"),
    ]);
    assert_eq!(
        part_overlay(&overlays, &parts, "upper", "armour.glb"),
        Some("wear.ktx2")
    );
    // The slot's default loaded in place of a worn part that failed (ENT-092).
    assert_eq!(part_overlay(&overlays, &parts, "lower", "base_lower.glb"), None);
    assert_eq!(part_overlay(&overlays, &parts, "face", "face.glb"), None);
}

#[test]
fn itm_077_a_part_that_falls_back_at_a_timed_swap_loses_its_overlay() {
    let mut overlays = map(&[
        ("upper", "hard.ktx2"),
        ("lower", "soft.ktx2"),
        ("hands", "soft.ktx2"),
    ]);
    drop_fallen_overlays(
        &mut overlays,
        [
            ("upper", Piece::Ready),
            ("lower", Piece::Loading),
            ("hands", Piece::Failed),
            ("face", Piece::Failed),
        ],
    );
    assert_eq!(overlays, map(&[("upper", "hard.ktx2")]));
}

/// ENG-040, ENG-042: outfit loads run as tasks on `cs-worker-<n>` threads, on the host's pool when it has one and
/// on the scene's own small pool when it has none; no load starts a thread of its own.
#[test]
fn eng_042_outfit_loads_run_on_cs_worker_threads_with_or_without_a_host_pool() {
    let host = pool(2);
    for shared in [Some(host.sender()), None] {
        let hosted = shared.is_some();
        let mut tasks = OutfitTasks::new(shared);
        let (_, task) = tasks
            .submit("entity 1 outfit".into(), TaskClass::Normal, 0, 4, || {
                Ok(thread_name())
            })
            .unwrap();
        let name = task.recv_timeout(PATIENCE).unwrap().unwrap();
        assert!(name.starts_with("cs-worker-"), "{name}");
        assert_eq!(
            tasks.own.is_none(),
            hosted,
            "a scene starts its own pool only without a host pool"
        );
        assert_eq!(*tasks.ran_on.lock().unwrap(), [name]);
        if !hosted {
            // The own pool's completion queue is emptied by the scene, not by a host. The load sends its result
            // from inside its task, so its completion reaches the queue just after; wait for it before draining.
            let own = tasks.own.as_ref().unwrap();
            let deadline = std::time::Instant::now() + PATIENCE;
            while own.stats().results == 0 {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the load's completion never reached the queue"
                );
                std::thread::yield_now();
            }
            tasks.drain();
            assert_eq!(tasks.own.as_ref().unwrap().stats().results, 0);
        }
    }
}

/// ENG-045, ENG-067: the outfit loads form one group of the pool, capped at `entities.load_concurrency`; a load
/// beyond the cap stays queued however many workers are free, and the cap follows the setting.
#[test]
fn eng_045_outfit_loads_are_capped_at_load_concurrency_in_the_pool() {
    let host = pool(4);
    let mut tasks = OutfitTasks::new(Some(host.sender()));
    for concurrency in [2_u8, 1] {
        let running = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let loads: Vec<_> = (0..4)
            .map(|index| {
                let running = Arc::clone(&running);
                let peak = Arc::clone(&peak);
                tasks
                    .submit(
                        format!("entity {index} outfit"),
                        TaskClass::High,
                        index,
                        concurrency,
                        move || {
                            let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                            peak.fetch_max(now, Ordering::SeqCst);
                            thread::sleep(Duration::from_millis(150));
                            running.fetch_sub(1, Ordering::SeqCst);
                            Ok(())
                        },
                    )
                    .unwrap()
                    .1
            })
            .collect();
        for load in loads {
            load.recv_timeout(PATIENCE).unwrap().unwrap();
        }
        assert_eq!(peak.load(Ordering::SeqCst), usize::from(concurrency));
    }
}

/// ENG-049: a load that panics is a failure of its entity's load, and the worker goes on to run the next load.
#[test]
fn eng_049_a_panicking_outfit_load_fails_and_later_loads_still_run() {
    let host = pool(1);
    let mut tasks = OutfitTasks::new(Some(host.sender()));
    let mut loads = Loads::default();
    let revision = Revision(1, 0);
    let (panicking_id, panicking) = tasks
        .submit(
            "entity 1 outfit".into(),
            TaskClass::Normal,
            0,
            4,
            || -> Result<String> { panic!("synthetic outfit load panic") },
        )
        .unwrap();
    loads.mark(1, revision);
    loads.start(1, revision, panicking, Some(panicking_id));
    let (later_id, later) = tasks
        .submit("entity 2 outfit".into(), TaskClass::Normal, 1, 4, || {
            Ok(thread_name())
        })
        .unwrap();
    loads.mark(2, revision);
    loads.start(2, revision, later, Some(later_id));

    let deadline = Instant::now() + PATIENCE;
    let mut done = Vec::new();
    while done.len() < 2 {
        assert!(Instant::now() < deadline, "the loads did not finish");
        done.extend(loads.finished());
        thread::sleep(Duration::from_millis(1));
    }
    done.sort_by_key(|(id, _, _)| *id);
    let (_, _, failed) = &done[0];
    assert!(
        failed.as_ref().unwrap_err().to_string().starts_with("internal"),
        "{:?}",
        failed.as_ref().err()
    );
    let (_, _, ran) = &done[1];
    assert_eq!(ran.as_ref().unwrap(), "cs-worker-0", "the one worker went on");
    // The pool reports the panic as the task's internal failure, named by its description.
    let deadline = Instant::now() + PATIENCE;
    let failure = loop {
        if let Some(completion) = host.try_next()
            && let Some(failure) = completion.failure()
        {
            break failure.to_string();
        }
        assert!(Instant::now() < deadline, "no failure was delivered");
        thread::sleep(Duration::from_millis(1));
    };
    assert!(failure.contains("entity 1 outfit: panicked"), "{failure}");
}

/// ENG-046: an entity that leaves the store cancels its outfit load. A queued load never runs, and it stops counting
/// against `entities.load_concurrency` at once.
#[test]
fn eng_046_an_entity_that_leaves_the_store_cancels_its_queued_outfit_load() {
    let host = pool(1);
    let mut tasks = OutfitTasks::new(Some(host.sender()));
    let mut loads = Loads::default();
    let revision = Revision(1, 0);
    let (open, gate) = mpsc::channel::<()>();
    // Entity 1's load holds the one worker until the gate opens; entity 2's waits behind it.
    let (first, task) = tasks
        .submit("entity 1 outfit".into(), TaskClass::Normal, 0, 4, move || {
            gate.recv().map_err(|error| error.to_string())?;
            Ok("first")
        })
        .unwrap();
    loads.mark(1, revision);
    loads.start(1, revision, task, Some(first));
    let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = Arc::clone(&ran);
    let (second, task) = tasks
        .submit("entity 2 outfit".into(), TaskClass::Normal, 1, 4, move || {
            flag.store(true, Ordering::SeqCst);
            Ok("second")
        })
        .unwrap();
    loads.mark(2, revision);
    loads.start(2, revision, task, Some(second));
    assert_eq!(loads.slots(4, 0), 2);

    let mut cancelled = Vec::new();
    loads.retain_requests(|id| id != 2, |task| cancelled.push(tasks.cancel(task)));
    assert_eq!(cancelled, [true]);
    assert_eq!(loads.slots(4, 0), 3, "the cancelled load no longer counts");

    // A third load queued after entity 2's runs on the same worker only once everything before it has.
    let (_, third) = tasks
        .submit("entity 3 outfit".into(), TaskClass::Normal, 2, 4, || Ok("third"))
        .unwrap();
    open.send(()).unwrap();
    assert_eq!(third.recv_timeout(PATIENCE).unwrap().unwrap(), "third");
    let deadline = Instant::now() + PATIENCE;
    let mut done = Vec::new();
    while done.is_empty() {
        assert!(Instant::now() < deadline, "entity 1's load did not finish");
        done.extend(loads.finished());
        thread::sleep(Duration::from_millis(1));
    }
    assert!(matches!(done.as_slice(), [(1, _, Ok("first"))]));
    assert!(!ran.load(Ordering::SeqCst), "the cancelled load ran");
}
