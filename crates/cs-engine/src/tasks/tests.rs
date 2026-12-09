//! TST-007 unit tests of the worker pool (ENG-042 to ENG-049). Most drive a pool with no threads through
//! `begin` and `end`, so that the test decides when each worker takes and ends a stage; the real-thread tests wait
//! on channels with timeouts and never sleep.

use std::sync::mpsc::TryRecvError;

use cs_platform::clock::ManualClock;

use super::*;
use crate::loading::{ApplyBudget, Loading, LoadingContext};

const OWNER: Owner = Owner("test");
/// How long a real-thread test waits for something that should happen at once.
const PATIENCE: Duration = Duration::from_secs(10);

fn manual(workers: usize) -> TaskPool {
    TaskPool::manual(
        workers,
        &PoolConfig::default(),
        COMPLETION_QUEUE_MAX,
        Arc::new(ManualClock::new()),
    )
}

/// A one-stage task named `name` that returns its name.
fn task(class: TaskClass, key: u64, name: &'static str) -> Task {
    Task::new(OWNER, class, name, Stage::new(move || Next::done(name))).key(key)
}

/// A two-stage task named `name` that returns its name.
fn two_stage(class: TaskClass, key: u64, name: &'static str) -> Task {
    let second = Stage::new(move || Next::done(name));
    Task::new(OWNER, class, name, Stage::new(move || Next::then(second))).key(key)
}

/// Runs stages one at a time until none may start, and lists the task of each stage in start order.
fn starts(pool: &TaskPool) -> Vec<String> {
    let mut order = Vec::new();
    while let Some(running) = pool.begin() {
        order.push(running.meta.description.to_string());
        pool.end(running).unwrap();
    }
    order
}

/// Drains the completion queue as F3 does, with each result's name.
fn drain(pool: &TaskPool) -> Vec<&'static str> {
    std::iter::from_fn(|| pool.try_next())
        .map(|completion| completion.into_result::<&'static str>().unwrap())
        .collect()
}

#[test]
fn eng_042_automatic_workers_are_logical_processors_less_two_clamped_to_2_to_8() {
    for (logical, workers) in [(1, 2), (2, 2), (4, 2), (5, 3), (6, 4), (10, 8), (64, 8)] {
        assert_eq!(worker_count(0, logical), workers, "{logical} logical processors");
    }
    assert_eq!(worker_count(3, 64), 3);
    assert_eq!(worker_count(64, 2), 64);
    let config = PoolConfig::new(5, 65_536, 512).unwrap();
    assert_eq!(config.worker_threads(1), 5);
    assert_eq!(PoolConfig::default().worker_threads(12), 8);
}

#[test]
fn eng_140_pool_keys_have_their_ranges() {
    let defaults = PoolConfig::default();
    assert_eq!(
        (
            defaults.workers(),
            defaults.task_queue_max(),
            defaults.inflight_mib()
        ),
        (0, 65_536, 512)
    );
    assert_eq!(PoolConfig::new(0, 65_536, 512), Ok(defaults));
    assert!(PoolConfig::new(64, 1_024, 64).is_ok());
    assert!(PoolConfig::new(0, 1_048_576, 8_192).is_ok());
    for (workers, queue, inflight, key) in [
        (65, 65_536, 512, "engine.workers"),
        (0, 1_023, 512, "engine.task_queue_max"),
        (0, 1_048_577, 512, "engine.task_queue_max"),
        (0, 65_536, 63, "engine.inflight_mib"),
        (0, 65_536, 8_193, "engine.inflight_mib"),
    ] {
        let error = PoolConfig::new(workers, queue, inflight).unwrap_err();
        assert_eq!(error.key, key);
        assert!(error.to_string().starts_with(key), "{error}");
    }
}

#[test]
fn eng_044_load_classes_map_to_task_classes() {
    use crate::loading::LoadingPhase;
    assert_eq!(
        TaskClass::from(LoadClass::Blocking(LoadingPhase::Zone)),
        TaskClass::Blocking
    );
    assert_eq!(TaskClass::from(LoadClass::High), TaskClass::High);
    assert_eq!(TaskClass::from(LoadClass::Normal), TaskClass::Normal);
    let names: Vec<_> = TaskClass::ALL.into_iter().map(TaskClass::name).collect();
    assert_eq!(names, ["blocking", "high", "normal", "low"]);
}

/// T-ENG-06: queued stages start in class, key and request order.
#[test]
fn t_eng_06_queued_stages_start_in_class_then_key_then_request_order() {
    use TaskClass::*;
    let pool = manual(2);
    for (class, key, name) in [
        (Low, 0, "low"),
        (Normal, 5, "normal-5-first"),
        (Normal, 1, "normal-1"),
        (Normal, 5, "normal-5-second"),
        (High, 9, "high-9"),
        (Blocking, 100, "blocking"),
        (High, 2, "high-2"),
    ] {
        pool.submit(task(class, key, name)).unwrap();
    }
    assert_eq!(
        starts(&pool),
        [
            "blocking",
            "high-2",
            "high-9",
            "normal-1",
            "normal-5-first",
            "normal-5-second",
            "low"
        ]
    );
    assert_eq!(
        drain(&pool),
        [
            "blocking",
            "high-2",
            "high-9",
            "normal-1",
            "normal-5-first",
            "normal-5-second",
            "low"
        ]
    );
}

/// ENG-043: each stage is a separate unit of scheduling. A task's later stage keeps its request order, and work of
/// a higher class submitted meanwhile goes first.
#[test]
fn eng_043_each_stage_is_scheduled_on_its_own_in_the_tasks_request_order() {
    let pool = manual(2);
    pool.submit(two_stage(TaskClass::Normal, 0, "a")).unwrap();
    pool.submit(task(TaskClass::Normal, 0, "b")).unwrap();
    let first = pool.begin().unwrap();
    assert_eq!(&*first.meta.description, "a");
    pool.submit(task(TaskClass::Blocking, 50, "urgent")).unwrap();
    pool.end(first).unwrap();
    assert_eq!(starts(&pool), ["urgent", "a", "b"]);
}

/// T-ENG-06: a re-keyed task moves.
#[test]
fn t_eng_06_a_rekeyed_task_moves() {
    let pool = manual(2);
    let far = pool.submit(task(TaskClass::Normal, 50, "far")).unwrap();
    pool.submit(task(TaskClass::Normal, 10, "near")).unwrap();
    let mid = pool.submit(task(TaskClass::Normal, 20, "mid")).unwrap();
    assert!(pool.rekey(far, 1));
    assert!(pool.rekey(mid, 60));
    assert_eq!(starts(&pool), ["far", "near", "mid"]);
    assert!(!pool.rekey(far, 0), "a finished task has no key");
}

/// ENG-044: a key set while a stage runs applies to the task's next stage.
#[test]
fn eng_044_a_task_rekeyed_while_running_takes_the_key_into_its_next_stage() {
    let pool = manual(2);
    let a = pool.submit(two_stage(TaskClass::Normal, 1, "a")).unwrap();
    pool.submit(task(TaskClass::Normal, 5, "b")).unwrap();
    let running = pool.begin().unwrap();
    assert!(pool.rekey(a, 9));
    pool.end(running).unwrap();
    assert_eq!(starts(&pool), ["b", "a"]);
}

/// T-ENG-06: a `high` task starts within one stage while all workers are busy with `normal` work, because at most
/// `engine.workers` − 1 workers run `normal` and `low` stages.
#[test]
fn t_eng_06_normal_work_leaves_a_worker_for_high_work() {
    let pool = manual(3);
    for (key, name) in [(0, "n0"), (1, "n1"), (2, "n2")] {
        pool.submit(task(TaskClass::Normal, key, name)).unwrap();
    }
    pool.submit(task(TaskClass::Low, 0, "low")).unwrap();
    let first = pool.begin().unwrap();
    let second = pool.begin().unwrap();
    assert!(
        pool.begin().is_none(),
        "the third worker stays free of normal and low work"
    );
    pool.submit(task(TaskClass::High, 7, "high")).unwrap();
    let high = pool.begin().unwrap();
    assert_eq!(&*high.meta.description, "high");
    assert!(pool.begin().is_none(), "every worker is busy");
    assert_eq!(pool.stats().busy, 3);
    pool.end(high).unwrap();
    pool.end(first).unwrap();
    pool.end(second).unwrap();
    assert_eq!(starts(&pool), ["n2", "low"]);
}

/// ENG-044 with one worker: `engine.workers` − 1 would be none, so the one worker still runs `normal` work.
#[test]
fn eng_044_a_single_worker_runs_normal_work() {
    let pool = manual(1);
    pool.submit(task(TaskClass::Low, 0, "low")).unwrap();
    pool.submit(task(TaskClass::Normal, 0, "normal")).unwrap();
    assert_eq!(starts(&pool), ["normal", "low"]);
}

/// ENG-045: a grouped task beyond its owner's cap stays queued; a started task's later stages are not held back.
#[test]
fn eng_045_a_load_beyond_its_groups_cap_stays_queued() {
    let pool = manual(8);
    pool.set_group_cap(OWNER, 7, Some(2));
    for (key, name) in [(0, "g0"), (1, "g1"), (2, "g2")] {
        pool.submit(two_stage(TaskClass::High, key, name).group(7))
            .unwrap();
    }
    pool.submit(task(TaskClass::High, 10, "free")).unwrap();
    let other = Task::new(
        Owner("other"),
        TaskClass::High,
        "other",
        Stage::new(|| Next::done("other")),
    )
    .key(11)
    .group(7);
    pool.submit(other).unwrap();

    let g0 = pool.begin().unwrap();
    let g1 = pool.begin().unwrap();
    let free = pool.begin().unwrap();
    let other = pool.begin().unwrap();
    assert_eq!(
        [&g0, &g1, &free, &other].map(|running| running.meta.description.to_string()),
        ["g0", "g1", "free", "other"]
    );
    assert!(pool.begin().is_none(), "g2 waits for a place in its group");
    for running in [free, other, g1] {
        pool.end(running).unwrap();
    }
    let g1 = pool.begin().unwrap();
    assert_eq!(
        &*g1.meta.description, "g1",
        "a started task's next stage is not capped"
    );
    assert!(pool.begin().is_none());
    pool.end(g1).unwrap();
    let g2 = pool.begin().unwrap();
    assert_eq!(&*g2.meta.description, "g2");
    pool.end(g2).unwrap();
    pool.set_group_cap(OWNER, 7, None);
    pool.end(g0).unwrap();
    assert_eq!(starts(&pool), ["g0", "g2"]);
}

/// T-ENG-06, ENG-046: a cancelled task that has not started is removed and never delivers.
#[test]
fn eng_046_a_cancelled_queued_task_is_removed() {
    let pool = manual(2);
    let doomed = pool.submit(task(TaskClass::High, 0, "doomed")).unwrap();
    pool.submit(task(TaskClass::High, 1, "kept")).unwrap();
    assert_eq!(pool.stats().queued, [0, 2, 0, 0]);
    assert!(pool.cancel(doomed));
    assert_eq!(pool.stats().queued, [0, 1, 0, 0]);
    assert!(!pool.cancel(doomed), "already gone");
    assert_eq!(starts(&pool), ["kept"]);
    assert_eq!(drain(&pool), ["kept"]);
}

/// T-ENG-06, ENG-046: a running task stops at its next stage boundary; its output is dropped and its in-flight bytes
/// are freed.
#[test]
fn eng_046_a_cancelled_running_task_stops_at_its_next_stage_boundary() {
    let pool = manual(2);
    let (ran, stages) = mpsc::channel();
    let third = {
        let ran = ran.clone();
        Stage::new(move || {
            ran.send(3).unwrap();
            Next::done(())
        })
    };
    let second = {
        let ran = ran.clone();
        Stage::new(move || {
            ran.send(2).unwrap();
            Next::then(third)
        })
    };
    let first = Stage::new(move || {
        ran.send(1).unwrap();
        Next::then(second).holding(1_000)
    });
    let id = pool
        .submit(Task::new(OWNER, TaskClass::Normal, "three stages", first))
        .unwrap();
    let running = pool.begin().unwrap();
    assert!(pool.cancel(id));
    pool.end(running).unwrap();
    assert_eq!(stages.try_iter().collect::<Vec<_>>(), [1]);
    assert!(pool.begin().is_none());
    assert!(pool.try_next().is_none());
    assert_eq!(pool.stats(), TaskStats::default());
}

/// T-ENG-06, ENG-046: a task cancelled after it finished but before F3 is not delivered either.
#[test]
fn eng_046_a_task_cancelled_after_finishing_is_not_delivered() {
    let pool = manual(2);
    let late = pool.submit(task(TaskClass::Normal, 0, "late")).unwrap();
    pool.submit(task(TaskClass::Normal, 1, "kept")).unwrap();
    starts(&pool);
    assert_eq!(pool.stats().results, 2);
    assert!(pool.cancel(late));
    assert_eq!(drain(&pool), ["kept"]);
    assert!(!pool.cancel(late));
}

/// T-ENG-06, ENG-047: over `engine.task_queue_max` waiting tasks a submission is refused at once with `queue_full`,
/// and refusals are counted. Tasks waiting between stages count; running ones do not.
#[test]
fn eng_047_the_queue_limit_refuses_and_counts() {
    let config = PoolConfig::new(0, 1_024, 512).unwrap();
    let pool = TaskPool::manual(2, &config, COMPLETION_QUEUE_MAX, Arc::new(ManualClock::new()));
    pool.submit(two_stage(TaskClass::High, 0, "staged")).unwrap();
    for _ in 1..1_024 {
        pool.submit(task(TaskClass::Normal, 0, "filler")).unwrap();
    }
    let refused = pool.submit(task(TaskClass::Blocking, 0, "refused")).unwrap_err();
    assert_eq!(refused, TaskError::QueueFull);
    assert_eq!(refused.reason(), "queue_full");
    assert_eq!(pool.stats().refusals, 1);
    assert_eq!(pool.stats().queued.iter().sum::<usize>(), 1_024);

    let running = pool.begin().unwrap();
    pool.submit(task(TaskClass::Normal, 0, "fits while one runs"))
        .unwrap();
    pool.end(running).unwrap();
    assert_eq!(
        pool.submit(task(TaskClass::Normal, 0, "between stages counts")),
        Err(TaskError::QueueFull)
    );
    assert_eq!(pool.stats().refusals, 2);
}

/// ENG-047: refusals are logged once per minute with a count; the frame thread's drain reports a count left over.
#[test]
fn eng_047_refusals_are_logged_once_per_minute_with_a_count() {
    let mut log = Refusals::default();
    let at = Duration::from_secs;
    assert_eq!(
        log.refuse(at(100)),
        Some(1),
        "the first refusal is logged at once"
    );
    assert_eq!(log.refuse(at(110)), None);
    assert_eq!(log.refuse(at(159)), None);
    assert_eq!(log.report(at(159)), None);
    assert_eq!(log.report(at(160)), Some(2));
    assert_eq!(log.report(at(500)), None, "nothing left to report");
    assert_eq!(log.refuse(at(500)), Some(1));
    assert_eq!(log.total, 4);

    let clock = Arc::new(ManualClock::new());
    let config = PoolConfig::new(0, 1_024, 512).unwrap();
    let pool = TaskPool::manual(1, &config, COMPLETION_QUEUE_MAX, clock.clone());
    for _ in 0..1_024 {
        pool.submit(task(TaskClass::Low, 0, "filler")).unwrap();
    }
    for _ in 0..3 {
        pool.submit(task(TaskClass::Low, 0, "refused")).unwrap_err();
    }
    assert_eq!(pool.shared.lock().refusals.unlogged, 2);
    assert!(pool.try_next().is_none());
    assert_eq!(pool.shared.lock().refusals.unlogged, 2, "within the minute");
    clock.advance(REFUSAL_LOG_INTERVAL);
    assert!(pool.try_next().is_none());
    assert_eq!(pool.shared.lock().refusals.unlogged, 0, "reported at F3");
}

/// T-ENG-06, ENG-047: in-flight bytes stay under `engine.inflight_mib`: above it no new read stage starts, other
/// stages still run, and the bytes waiting for F3 count until the frame thread drops the result.
#[test]
fn eng_047_in_flight_bytes_hold_back_read_stages() {
    let limit = 64 * MIB;
    let size = 40 * MIB;
    let config = PoolConfig::new(0, 1_024, 64).unwrap();
    let pool = TaskPool::manual(8, &config, COMPLETION_QUEUE_MAX, Arc::new(ManualClock::new()));
    let load = |class: TaskClass, name: &'static str, reserve: u64| {
        let parse = Stage::new(move || Next::done(name).holding(reserve));
        Task::new(
            OWNER,
            class,
            name,
            Stage::read(reserve, move || Next::then(parse).holding(reserve)),
        )
    };
    pool.submit(load(TaskClass::High, "a", size).key(0)).unwrap();
    pool.submit(load(TaskClass::High, "b", size).key(1)).unwrap();
    // A lower class, so that only the hold-back of later reads keeps it from overtaking b.
    pool.submit(load(TaskClass::Normal, "small", MIB)).unwrap();
    pool.submit(task(TaskClass::Low, 0, "not a read")).unwrap();
    let within = |pool: &TaskPool| {
        let bytes = pool.stats().inflight_bytes;
        assert!(bytes <= limit, "{bytes} in flight");
        bytes
    };

    let a = pool.begin().unwrap();
    assert_eq!(within(&pool), size, "a read counts its reserve from its start");
    let other = pool.begin().unwrap();
    assert_eq!(
        &*other.meta.description, "not a read",
        "b does not fit, and small may not overtake it"
    );
    assert!(pool.begin().is_none());
    pool.end(other).unwrap();
    pool.end(a).unwrap();
    assert_eq!(within(&pool), size, "the read's output waits for its next stage");
    let parse = pool.begin().unwrap();
    assert_eq!(&*parse.meta.description, "a");
    pool.end(parse).unwrap();
    assert_eq!(within(&pool), size, "the result waits for F3");
    assert!(pool.begin().is_none());

    let mut results: Vec<_> = std::iter::from_fn(|| pool.try_next()).collect();
    assert_eq!(results.len(), 2);
    assert!(pool.begin().is_none(), "taken but not yet dropped");
    let a = results.remove(1);
    assert_eq!(a.into_result::<&str>(), Ok("a"));
    assert_eq!(within(&pool), 0);
    assert_eq!(starts(&pool), ["b", "b", "small", "small"]);
    within(&pool);
}

/// ENG-047: a read larger than the limit still starts when nothing is in flight, so it cannot stall forever.
#[test]
fn eng_047_a_read_larger_than_the_limit_starts_when_nothing_is_in_flight() {
    let config = PoolConfig::new(0, 1_024, 64).unwrap();
    let pool = TaskPool::manual(2, &config, COMPLETION_QUEUE_MAX, Arc::new(ManualClock::new()));
    let huge = Task::new(
        OWNER,
        TaskClass::Normal,
        "huge",
        Stage::read(100 * MIB, || Next::done("huge")),
    );
    pool.submit(huge).unwrap();
    assert_eq!(starts(&pool), ["huge"]);
    assert_eq!(drain(&pool), ["huge"]);
}

/// ENG-047: the completion queue holds at most 4,096 results; a worker whose result does not fit waits for F3 to
/// make room, and nothing is lost.
#[test]
fn eng_047_the_completion_queue_holds_4096_results() {
    let pool = manual(2);
    for _ in 0..=COMPLETION_QUEUE_MAX {
        pool.submit(task(TaskClass::Normal, 0, "result")).unwrap();
    }
    for _ in 0..COMPLETION_QUEUE_MAX {
        let running = pool.begin().unwrap();
        pool.end(running).unwrap();
    }
    let running = pool.begin().unwrap();
    let waiting = pool.end(running).unwrap_err();
    assert_eq!(pool.stats().results, COMPLETION_QUEUE_MAX);
    let waiting = pool.retry(waiting).unwrap_err();
    assert!(pool.try_next().is_some());
    pool.retry(waiting).unwrap();
    assert_eq!(pool.stats().results, COMPLETION_QUEUE_MAX);
    assert_eq!(drain(&pool).len(), COMPLETION_QUEUE_MAX);
}

/// ENG-048: results are drained in completion order, `blocking` ones first.
#[test]
fn eng_048_blocking_results_are_drained_first_in_completion_order() {
    let pool = manual(4);
    pool.submit(task(TaskClass::Normal, 0, "n1")).unwrap();
    let n1 = pool.begin().unwrap();
    pool.submit(task(TaskClass::Blocking, 0, "b1")).unwrap();
    let b1 = pool.begin().unwrap();
    pool.end(n1).unwrap();
    pool.end(b1).unwrap();
    pool.submit(task(TaskClass::Low, 0, "n2")).unwrap();
    let n2 = pool.begin().unwrap();
    pool.submit(task(TaskClass::Blocking, 0, "b2")).unwrap();
    let b2 = pool.begin().unwrap();
    pool.end(n2).unwrap();
    pool.end(b2).unwrap();
    assert_eq!(drain(&pool), ["b1", "b2", "n1", "n2"]);
}

/// ENG-048: the loading context's F3 step drains the pool like any other completion source.
#[test]
fn eng_048_f3_applies_the_pools_results() {
    let pool = manual(2);
    pool.submit(task(TaskClass::Normal, 0, "first")).unwrap();
    pool.submit(task(TaskClass::Normal, 1, "second")).unwrap();
    starts(&pool);
    let mut loading = Loading::with_developer_checks(false);
    let mut applied = Vec::new();
    let budget = ApplyBudget {
        apply: PATIENCE,
        wait: PATIENCE,
    };
    loading.apply_completions(LoadingContext::Play, budget, &pool, |_, completion| {
        applied.push(completion.into_result::<&str>().unwrap());
    });
    assert_eq!(applied, ["first", "second"]);
}

/// T-ENG-06, ENG-049: a panicking stage yields an `internal` failure naming the task, its group place and in-flight
/// bytes are freed, and the worker keeps working.
#[test]
fn eng_049_a_panicking_task_yields_an_internal_failure_and_the_worker_continues() {
    let pool = manual(1);
    pool.set_group_cap(OWNER, 1, Some(1));
    let broken = Stage::new(|| -> Next { panic!("bad header") });
    let task_a = Task::new(
        OWNER,
        TaskClass::High,
        "texture synthetic/checker",
        Stage::new(move || Next::then(broken).holding(500)),
    )
    .group(1);
    pool.submit(task_a).unwrap();
    pool.submit(task(TaskClass::High, 1, "next").group(1)).unwrap();
    assert_eq!(
        starts(&pool),
        ["texture synthetic/checker", "texture synthetic/checker", "next"]
    );
    let failed = pool.try_next().unwrap();
    assert_eq!(failed.description(), "texture synthetic/checker");
    let error = failed.into_result::<&str>().unwrap_err();
    assert_eq!(error.reason(), "internal");
    let TaskError::Internal(message) = &error else {
        panic!("{error:?}");
    };
    assert!(message.contains("texture synthetic/checker"), "{message}");
    assert!(message.contains("bad header"), "{message}");
    assert_eq!(drain(&pool), ["next"]);
    assert_eq!(pool.stats(), TaskStats::default());
}

/// A result asked for as the wrong type is an `internal` failure, not a panic.
#[test]
fn eng_043_a_result_of_another_type_is_an_internal_failure() {
    let pool = manual(1);
    pool.submit(task(TaskClass::Normal, 0, "text")).unwrap();
    starts(&pool);
    let error = pool.try_next().unwrap().into_result::<u32>().unwrap_err();
    assert_eq!(error.reason(), "internal");
    assert!(error.to_string().contains("text"), "{error}");
}

// Real threads. Each waits on channels with timeouts; none sleeps.

fn threads(workers: usize, completion_max: usize) -> TaskPool {
    TaskPool::spawn(
        workers,
        &PoolConfig::default(),
        completion_max,
        Arc::new(SystemClock),
    )
    .unwrap()
}

/// ENG-040, ENG-042: `engine.workers` threads named `cs-worker-<n>` run the tasks.
#[test]
fn eng_042_workers_are_named_cs_worker_n_and_run_tasks() {
    let pool = TaskPool::start(&PoolConfig::new(3, 65_536, 512).unwrap()).unwrap();
    assert_eq!(pool.workers(), 3);
    for index in 0..12_u64 {
        let stage = Stage::new(|| Next::done(std::thread::current().name().map(str::to_owned)));
        pool.submit(Task::new(OWNER, TaskClass::Normal, "name", stage).key(index))
            .unwrap();
    }
    for _ in 0..12 {
        let name = pool
            .next_timeout(PATIENCE)
            .unwrap()
            .into_result::<Option<String>>()
            .unwrap()
            .unwrap();
        assert!(
            ["cs-worker-0", "cs-worker-1", "cs-worker-2"].contains(&name.as_str()),
            "{name}"
        );
    }
}

/// T-ENG-06 on threads: with both workers able to take `normal` work, a `high` task submitted while `normal` work
/// holds the only worker it may use runs on the other at once.
#[test]
fn t_eng_06_a_high_task_starts_while_normal_work_is_running() {
    let pool = threads(2, COMPLETION_QUEUE_MAX);
    let (started, starts) = mpsc::channel();
    let mut gates = Vec::new();
    for index in 0..2_u32 {
        let (gate, wait) = mpsc::channel::<()>();
        gates.push(gate);
        let started = started.clone();
        let stage = Stage::new(move || {
            started.send(index).unwrap();
            wait.recv_timeout(PATIENCE).unwrap();
            Next::done(index)
        });
        pool.submit(Task::new(OWNER, TaskClass::Normal, "held", stage).key(u64::from(index)))
            .unwrap();
    }
    assert_eq!(starts.recv_timeout(PATIENCE), Ok(0));
    pool.submit(Task::new(
        OWNER,
        TaskClass::High,
        "high",
        Stage::new(|| Next::done(99_u32)),
    ))
    .unwrap();
    let high = pool.next_timeout(PATIENCE).unwrap();
    assert_eq!(high.into_result::<u32>(), Ok(99));
    assert_eq!(
        starts.try_recv(),
        Err(TryRecvError::Empty),
        "one worker stays free of normal work"
    );
    for gate in &gates {
        gate.send(()).unwrap();
    }
    let mut rest: Vec<u32> = (0..2)
        .map(|_| pool.next_timeout(PATIENCE).unwrap().into_result().unwrap())
        .collect();
    rest.sort_unstable();
    assert_eq!(rest, [0, 1]);
}

/// ENG-049 on a thread: after a panic the one worker keeps running tasks.
#[test]
fn eng_049_a_worker_thread_survives_a_panicking_task() {
    let pool = threads(1, COMPLETION_QUEUE_MAX);
    let broken = Stage::new(|| -> Next { panic!("synthetic failure") });
    pool.submit(Task::new(OWNER, TaskClass::Normal, "broken", broken))
        .unwrap();
    pool.submit(task(TaskClass::Normal, 0, "after")).unwrap();
    let failed = pool.next_timeout(PATIENCE).unwrap();
    assert_eq!(failed.failure().map(TaskError::reason), Some("internal"));
    let after = pool.next_timeout(PATIENCE).unwrap();
    assert_eq!(after.into_result::<&str>(), Ok("after"));
}

/// ENG-047 on a thread: with the completion queue full, the worker holds its result and starts nothing else until
/// F3 makes room; every result arrives, in order.
#[test]
fn eng_047_a_full_completion_queue_holds_the_worker_and_loses_nothing() {
    let capacity = 4;
    let pool = threads(1, capacity);
    let (ran, runs) = mpsc::channel();
    for index in 0..10_u64 {
        let ran = ran.clone();
        let stage = Stage::new(move || {
            ran.send(index).unwrap();
            Next::done(index)
        });
        pool.submit(Task::new(OWNER, TaskClass::Normal, "counted", stage).key(index))
            .unwrap();
    }
    for index in 0..=4 {
        assert_eq!(runs.recv_timeout(PATIENCE), Ok(index));
    }
    assert_eq!(
        runs.try_recv(),
        Err(TryRecvError::Empty),
        "the worker waits with result 4"
    );
    assert_eq!(pool.stats().results, capacity);
    let mut results = Vec::new();
    while results.len() < 10 {
        let completion = pool.next_timeout(PATIENCE).unwrap();
        assert!(pool.stats().results <= capacity);
        results.push(completion.into_result::<u64>().unwrap());
    }
    assert_eq!(results, (0..10).collect::<Vec<_>>());
}

/// ENG-121, ENG-120: a sender reads the pool's figures as the pool does: queued per class, busy workers, results
/// waiting for F3, in-flight bytes and refusals. While another thread holds the pool's lock it gives none at once
/// instead of waiting, and once the pool has quit it gives none.
#[test]
fn eng_121_a_sender_reads_the_pools_figures_without_waiting_for_its_lock() {
    let config = PoolConfig::new(0, 1_024, 512).unwrap();
    let pool = TaskPool::manual(1, &config, COMPLETION_QUEUE_MAX, Arc::new(ManualClock::new()));
    let sender = pool.sender();
    assert_eq!(sender.try_stats(), Some(TaskStats::default()));
    let held = Stage::new(|| Next::done(()).holding(4_096));
    pool.submit(Task::new(OWNER, TaskClass::Blocking, "held", held))
        .unwrap();
    pool.submit(task(TaskClass::High, 0, "high")).unwrap();
    pool.submit(task(TaskClass::Normal, 0, "normal")).unwrap();
    for key in 0..1_021 {
        pool.submit(task(TaskClass::Low, key, "low")).unwrap();
    }
    assert_eq!(
        sender.submit(task(TaskClass::Low, 0, "refused")),
        Err(TaskError::QueueFull)
    );
    // The held task finishes with its bytes waiting for F3; the high one is running.
    let first = pool.begin().unwrap();
    pool.end(first).unwrap();
    let running = pool.begin().unwrap();
    let expected = TaskStats {
        queued: [0, 0, 1, 1_021],
        busy: 1,
        results: 1,
        inflight_bytes: 4_096,
        refusals: 1,
    };
    assert_eq!(pool.stats(), expected);
    assert_eq!(sender.try_stats(), Some(expected));

    let lock = pool.shared.lock();
    assert_eq!(sender.try_stats(), None, "a held lock gives no figures");
    drop(lock);
    assert_eq!(sender.try_stats(), Some(expected));
    drop(running);
    drop(pool);
    assert_eq!(sender.try_stats(), None);
}

/// ENG-042, ENG-047: a detached task, whose stages hand their output over themselves (a texture or mesh cache's job),
/// runs as any other but delivers no completion: its result never waits for F3, so it never fills the completion
/// queue; the other tasks' results are delivered as before, and the detached task is forgotten once done.
#[test]
fn eng_042_a_detached_task_runs_and_delivers_no_completion() {
    let pool = manual(2);
    let (ran, done) = mpsc::channel();
    let detached = pool
        .submit(
            Task::new(
                OWNER,
                TaskClass::High,
                "detached",
                Stage::new(move || {
                    ran.send("ran").unwrap();
                    Next::done("detached")
                }),
            )
            .detached(),
        )
        .unwrap();
    pool.submit(task(TaskClass::Normal, 0, "delivered")).unwrap();
    assert_eq!(starts(&pool), ["detached", "delivered"]);
    assert_eq!(done.try_recv(), Ok("ran"));
    assert_eq!(pool.stats().results, 1);
    assert_eq!(drain(&pool), ["delivered"]);
    assert!(!pool.cancel(detached), "forgotten once done");
}
