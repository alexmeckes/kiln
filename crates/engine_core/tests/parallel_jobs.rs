//! Scheduling probes intentionally use test-only synchronization. Production jobs
//! must remain pure; these probes establish execution behavior, never game state.
#![cfg(not(target_arch = "wasm32"))]
use engine_core::{Engine, EngineBuilder, InputState, jobs::*};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::{
    collections::BTreeMap,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

const OWNER: &str = "fa000000-0000-4000-8000-000000000001";
static TEST_LOCK: Mutex<()> = Mutex::new(());
static STARTED: AtomicUsize = AtomicUsize::new(0);
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
static SECOND_DONE: AtomicBool = AtomicBool::new(false);
static SERIAL_CALLS: AtomicUsize = AtomicUsize::new(0);

fn wait_for(mut condition: impl FnMut() -> bool) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !condition() {
        if Instant::now() >= deadline {
            return Err("concurrency probe timed out".into());
        }
        std::thread::yield_now();
    }
    Ok(())
}
struct Probe;
impl RuntimeJob for Probe {
    type Input = u8;
    type Progress = u32;
    type Output = u32;
    fn validate_input(_: &u8) -> Result<(), String> {
        Ok(())
    }
    fn validate_progress(_: &u8, _: &u32) -> Result<(), String> {
        Ok(())
    }
    fn validate_output(_: &u8, _: &u32, _: &u32) -> Result<(), String> {
        Ok(())
    }
    fn step(mode: &u8, progress: &u32) -> Result<JobStep<u32, u32>, String> {
        match mode {
            0 => {
                ACTIVE.fetch_add(1, Ordering::SeqCst);
                STARTED.fetch_add(1, Ordering::SeqCst);
                let result = wait_for(|| STARTED.load(Ordering::SeqCst) >= 2);
                ACTIVE.fetch_sub(1, Ordering::SeqCst);
                result?;
            }
            1 => {
                wait_for(|| SECOND_DONE.load(Ordering::SeqCst))?;
                return Err("first selected failure".into());
            }
            2 => {
                SECOND_DONE.store(true, Ordering::SeqCst);
                return Err("second selected failure".into());
            }
            3 => panic!("intentional captured panic"),
            4 => {
                std::thread::sleep(Duration::from_millis(30));
                SECOND_DONE.store(true, Ordering::SeqCst);
            }
            _ => {}
        }
        Ok(JobStep::Complete {
            progress: progress + 1,
            output: progress + 1,
        })
    }
}
struct Serial;
impl RuntimeJob for Serial {
    type Input = ();
    type Progress = ();
    type Output = ();
    fn validate_input(_: &()) -> Result<(), String> {
        Ok(())
    }
    fn validate_progress(_: &(), _: &()) -> Result<(), String> {
        Ok(())
    }
    fn validate_output(_: &(), _: &(), _: &()) -> Result<(), String> {
        Ok(())
    }
    fn step(_: &(), _: &()) -> Result<JobStep<(), ()>, String> {
        if ACTIVE.load(Ordering::SeqCst) != 0 {
            return Err("legacy callback overlapped workers".into());
        }
        STARTED.store(0, Ordering::SeqCst);
        SERIAL_CALLS.fetch_add(1, Ordering::SeqCst);
        Ok(JobStep::Complete {
            progress: (),
            output: (),
        })
    }
}
fn builder(workers: usize) -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.add_plugin(RuntimeJobsPlugin::default()).unwrap();
    b.set_job_worker_limit(workers).unwrap();
    b.register_parallel_job::<Probe>("test.parallel@1", json!({"version":1}))
        .unwrap();
    b.register_job::<Serial>("test.serial@1", json!({"version":1}))
        .unwrap();
    b
}
fn engine() -> Engine {
    builder(2)
        .build(
            Scene {
                schema_version: 1,
                id: "fa000000-0000-4000-8000-000000000000".into(),
                label: "Parallel probes".into(),
                entities: BTreeMap::from([(
                    OWNER.into(),
                    EntityDef {
                        label: "Owner".into(),
                        parent: None,
                        components: BTreeMap::new(),
                    },
                )]),
            },
            7,
        )
        .unwrap()
}
fn submit(e: &mut Engine, modes: &[u8], serial_after: Option<usize>) {
    *e = e
        .edited_candidate(|world| {
            let owner = world.entity_lifetime(OWNER).unwrap();
            for (index, mode) in modes.iter().enumerate() {
                world.submit_job::<Probe>(&owner, *mode, 0, JobOptions::default())?;
                if serial_after == Some(index) {
                    world.submit_job::<Serial>(&owner, (), (), JobOptions::default())?;
                }
            }
            Ok(())
        })
        .unwrap();
}
fn reset() {
    STARTED.store(0, Ordering::SeqCst);
    ACTIVE.store(0, Ordering::SeqCst);
    SECOND_DONE.store(false, Ordering::SeqCst);
    SERIAL_CALLS.store(0, Ordering::SeqCst);
}
#[test]
fn native_workers_overlap_and_legacy_callbacks_form_a_barrier() {
    let _guard = TEST_LOCK.lock().unwrap();
    reset();
    let mut e = engine();
    submit(&mut e, &[0, 0, 0, 0], Some(1));
    e.step(InputState::default()).unwrap();
    assert_eq!(STARTED.load(Ordering::SeqCst), 2);
    assert_eq!(ACTIVE.load(Ordering::SeqCst), 0);
    assert_eq!(SERIAL_CALLS.load(Ordering::SeqCst), 1);
}
#[test]
fn failed_waves_join_every_worker_and_preserve_the_original_queue() {
    let _guard = TEST_LOCK.lock().unwrap();
    for modes in [[1, 2], [3, 4]] {
        reset();
        let mut e = engine();
        submit(&mut e, &modes, None);
        let before = e.world().resource_json(RUNTIME_JOBS).unwrap();
        let error = e.step(InputState::default()).unwrap_err();
        if modes[0] == 1 {
            assert!(error.contains("first selected failure"), "{error}");
            assert!(!error.contains("second selected failure"), "{error}");
        } else {
            assert!(error.contains("panicked"), "{error}");
        }
        assert!(
            SECOND_DONE.load(Ordering::SeqCst),
            "worker still running after boundary returned"
        );
        assert_eq!(e.world().resource_json(RUNTIME_JOBS).unwrap(), before);
        assert!(e.checkpoint().is_err());
        assert!(
            e.step(InputState::default())
                .unwrap_err()
                .contains("faulted")
        );
    }
}
#[test]
fn worker_limits_are_bounded_host_policy_and_parallel_opt_in_is_catalogued() {
    let mut missing = EngineBuilder::new();
    assert!(missing.set_job_worker_limit(2).is_err());
    let mut b = builder(1);
    let original = b.catalog();
    for invalid in [0, 9, usize::MAX] {
        assert!(b.set_job_worker_limit(invalid).is_err());
    }
    assert_eq!(b.catalog(), original);
    for valid in [1, 2, 8] {
        b.set_job_worker_limit(valid).unwrap();
        assert_eq!(b.catalog(), original);
    }
    assert_eq!(
        original["runtime_jobs"]["parallel_types"],
        json!(["test.parallel@1"])
    );
}
