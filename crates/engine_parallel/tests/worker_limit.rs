//! `set_worker_limit` acts on the process-wide pool, so this test has a process of its own.
use engine_parallel::{set_worker_limit, worker_count};
use std::num::NonZeroUsize;

#[test]
fn the_limit_applies_before_the_pool_starts_and_is_refused_after() {
    let limit = |threads| NonZeroUsize::new(threads).unwrap();
    // Until the pool starts, the latest call wins.
    set_worker_limit(limit(3)).unwrap();
    set_worker_limit(limit(2)).unwrap();

    let cores = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
    assert_eq!(worker_count(), cores.min(2));

    let error = set_worker_limit(limit(4)).unwrap_err();
    assert!(
        error.contains("already started with a limit of 2"),
        "{error}"
    );
    assert_eq!(worker_count(), cores.min(2));
    // The factory of a game runs again after the start: its own limit is still in force.
    set_worker_limit(limit(2)).unwrap();
}
