//! Callback counters are test-only evidence that restoration never computes work.
use engine_core::{Engine, EngineBuilder, InputState, jobs::*};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::{
    collections::BTreeMap,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

const OWNER: &str = "fa000000-0000-4000-8000-000000000001";
static TEST_LOCK: Mutex<()> = Mutex::new(());
static CALLS: AtomicUsize = AtomicUsize::new(0);
struct Count;
impl RuntimeJob for Count {
    type Input = u32;
    type Progress = u32;
    type Output = u32;
    fn validate_input(input: &u32) -> Result<(), String> {
        if (1..=6).contains(input) {
            Ok(())
        } else {
            Err("invalid count".into())
        }
    }
    fn validate_progress(input: &u32, progress: &u32) -> Result<(), String> {
        if progress <= input {
            Ok(())
        } else {
            Err("invalid progress".into())
        }
    }
    fn validate_output(input: &u32, progress: &u32, output: &u32) -> Result<(), String> {
        if input == progress && progress == output {
            Ok(())
        } else {
            Err("invalid output".into())
        }
    }
    fn step(input: &u32, progress: &u32) -> Result<JobStep<u32, u32>, String> {
        CALLS.fetch_add(1, Ordering::SeqCst);
        let next = progress + 1;
        Ok(if next == *input {
            JobStep::Complete {
                progress: next,
                output: next,
            }
        } else {
            JobStep::Continue(next)
        })
    }
}
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "fa000000-0000-4000-8000-000000000000".into(),
        label: "Parallel restore".into(),
        entities: BTreeMap::from([(
            OWNER.into(),
            EntityDef {
                label: "Owner".into(),
                parent: None,
                components: BTreeMap::new(),
            },
        )]),
    }
}
fn builder(workers: usize, quota: u32) -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.add_plugin(RuntimeJobsPlugin {
        limits: JobLimits {
            work_units_per_tick: quota,
            ..Default::default()
        },
    })
    .unwrap();
    b.set_job_worker_limit(workers).unwrap();
    b.register_parallel_job::<Count>("test.count@1", json!({"version":1}))
        .unwrap();
    b
}
fn queued(workers: usize, quota: u32, rounds: &[u32]) -> (Engine, Vec<JobHandle<Count>>) {
    let mut e = builder(workers, quota).build(scene(), 7).unwrap();
    let mut handles = Vec::new();
    e = e
        .edited_candidate(|world| {
            let owner = world.entity_lifetime(OWNER).unwrap();
            for rounds in rounds {
                handles.push(world.submit_job::<Count>(
                    &owner,
                    *rounds,
                    0,
                    JobOptions::default(),
                )?);
            }
            Ok(())
        })
        .unwrap();
    (e, handles)
}
#[test]
fn restore_never_steps_and_pending_owner_expiry_survives_restore() {
    let _guard = TEST_LOCK.lock().unwrap();
    let (mut original, handles) = queued(4, 2, &[1, 3]);
    original.step(InputState::default()).unwrap();
    assert!(matches!(
        original
            .world()
            .job_observation(&handles[0])
            .unwrap()
            .unwrap()
            .status,
        JobStatus::Pending { .. }
    ));
    assert!(matches!(
        original
            .world()
            .job_observation(&handles[1])
            .unwrap()
            .unwrap()
            .status,
        JobStatus::Running { .. }
    ));
    let cp = original.checkpoint().unwrap();
    let before = CALLS.load(Ordering::SeqCst);
    let mut restored = builder(1, 2)
        .restore_checkpoint(scene(), cp.clone())
        .unwrap();
    assert_eq!(CALLS.load(Ordering::SeqCst), before);
    assert_eq!(restored.checkpoint().unwrap(), cp);
    restored = restored
        .edited_candidate(|world| world.despawn(OWNER).map(|_| ()))
        .unwrap();
    let cp = restored.checkpoint().unwrap();
    let mut restored = builder(8, 2)
        .restore_checkpoint(scene(), cp.clone())
        .unwrap();
    assert_eq!(CALLS.load(Ordering::SeqCst), before);
    assert_eq!(restored.checkpoint().unwrap(), cp);
    restored.step(InputState::default()).unwrap();
    assert_eq!(CALLS.load(Ordering::SeqCst), before);
    for handle in handles {
        assert!(matches!(
            restored
                .world()
                .job_observation(&handle)
                .unwrap()
                .unwrap()
                .status,
            JobStatus::Cancelled {
                reason: JobCancellation::OwnerExpired
            }
        ));
    }
}
#[test]
fn mixed_completion_widths_match_every_serial_boundary() {
    let _guard = TEST_LOCK.lock().unwrap();
    // Several quotas force wrapping, repeated units, and partial final waves.
    for quota in [1, 3, 7, 17] {
        let (mut serial, _) = queued(1, quota, &[1, 6, 2, 5, 3, 4]);
        let cp = serial.checkpoint().unwrap();
        let mut alternatives: Vec<_> = [2, 3, 8]
            .into_iter()
            .map(|workers| {
                builder(workers, quota)
                    .restore_checkpoint(scene(), cp.clone())
                    .unwrap()
            })
            .collect();
        for _ in 0..23 {
            serial.step(InputState::default()).unwrap();
            for candidate in &mut alternatives {
                candidate.step(InputState::default()).unwrap();
                assert_eq!(
                    candidate.checkpoint().unwrap(),
                    serial.checkpoint().unwrap()
                );
                assert_eq!(candidate.snapshot().unwrap(), serial.snapshot().unwrap());
            }
        }
    }
}
