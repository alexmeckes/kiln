//! Shared deterministic work proof. Execution policy is deliberately absent from
//! the recorded authoritative state, so native workers and Wasm fallback agree.
use engine_core::{Engine, EngineBuilder, EngineWorld, InputState, jobs::*};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const OWNER: &str = "aa000000-0000-4000-8000-000000000001";
#[derive(Clone, Serialize, Deserialize)]
pub struct Capture {
    rounds: u32,
    seed: u32,
    fail: bool,
    iterations: u32,
}
struct Digest;
impl RuntimeJob for Digest {
    type Input = Capture;
    type Progress = Vec<u32>;
    type Output = Vec<u32>;
    fn validate_input(i: &Capture) -> Result<(), String> {
        if i.rounds == 0 || i.rounds > 8 || i.iterations == 0 || i.iterations > 1_000_000 {
            return Err("round bounds".into());
        }
        Ok(())
    }
    fn validate_progress(i: &Capture, p: &Vec<u32>) -> Result<(), String> {
        if p.len() > i.rounds as usize {
            return Err("progress bounds".into());
        }
        for (index, value) in p.iter().enumerate() {
            if *value != digest(i.seed, index as u32, i.iterations) {
                return Err("digest mismatch".into());
            }
        }
        Ok(())
    }
    fn validate_output(i: &Capture, p: &Vec<u32>, o: &Vec<u32>) -> Result<(), String> {
        if p.len() != i.rounds as usize || p != o {
            return Err("output mismatch".into());
        }
        Ok(())
    }
    fn step(i: &Capture, p: &Vec<u32>) -> Result<JobStep<Vec<u32>, Vec<u32>>, String> {
        if i.fail {
            return Err("deliberate captured failure".into());
        }
        let mut next = p.clone();
        next.push(digest(i.seed, p.len() as u32, i.iterations));
        if next.len() == i.rounds as usize {
            Ok(JobStep::Complete {
                output: next.clone(),
                progress: next,
            })
        } else {
            Ok(JobStep::Continue(next))
        }
    }
}
fn digest(seed: u32, index: u32, iterations: u32) -> u32 {
    let mut value = seed.wrapping_add(index);
    for _ in 0..iterations {
        value = value.wrapping_mul(1664525).wrapping_add(1013904223) ^ value.rotate_left(13);
    }
    value
}
fn scene() -> Scene {
    let mut s = engine_legacy::sample_scene();
    s.id = "aa000000-0000-4000-8000-000000000000".into();
    let entity = EntityDef {
        label: "Captured work owner".into(),
        parent: None,
        components: BTreeMap::new(),
    };
    s.entities.clear();
    s.entities.insert(OWNER.into(), entity);
    s
}
fn builder(parallel: bool) -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.add_plugin(RuntimeJobsPlugin {
        limits: JobLimits {
            work_units_per_tick: 7,
            ..Default::default()
        },
    })?;
    b.register_parallel_job::<Digest>(
        "fixture.parallel_digest@1",
        json!({"version":1,"max_rounds":8,"unit":"bounded_integer_digest","max_iterations":1_000_000}),
    )?;
    configure(&mut b, parallel)?;
    Ok(b)
}
fn configure(b: &mut EngineBuilder, parallel: bool) -> Result<(), String> {
    b.set_job_worker_limit(if parallel { 4 } else { 1 })?;
    Ok(())
}
fn edit(
    e: &mut Engine,
    f: impl FnOnce(&mut EngineWorld) -> Result<(), String>,
) -> Result<(), String> {
    *e = e.edited_candidate(f)?;
    Ok(())
}
fn submit(e: &mut Engine, rounds: u32, seed: u32, fail: bool) -> Result<JobHandle<Digest>, String> {
    let mut handle = None;
    edit(e, |w| {
        handle = Some(w.submit_job::<Digest>(
            &w.entity_lifetime(OWNER).unwrap(),
            Capture {
                rounds,
                seed,
                fail,
                iterations: 2048,
            },
            vec![],
            JobOptions::default(),
        )?);
        Ok(())
    })?;
    Ok(handle.unwrap())
}
fn state(e: &Engine) -> Result<Value, String> {
    Ok(json!({"checkpoint":e.checkpoint()?,"snapshot":e.snapshot()?}))
}
fn checkpoint_probe(e: &Engine) -> Result<(), String> {
    let cp = e.checkpoint()?;
    let mut serial = builder(false)?.restore_checkpoint(scene(), cp.clone())?;
    let mut parallel = builder(true)?.restore_checkpoint(scene(), cp)?;
    assert_eq!(state(&serial)?, state(&parallel)?);
    for _ in 0..5 {
        serial.step(InputState::default())?;
        parallel.step(InputState::default())?;
        assert_eq!(state(&serial)?, state(&parallel)?);
    }
    Ok(())
}
fn replay(parallel: bool) -> Result<Value, String> {
    let mut e = builder(parallel)?.build(scene(), 7)?;
    let mut handles = vec![];
    for seed in 0..8 {
        handles.push(submit(&mut e, 2 + seed % 3, seed, false)?);
    }
    let mut tape = vec![];
    for tick in 0..9 {
        if tick == 1 {
            checkpoint_probe(&e)?;
            edit(&mut e, |w| {
                assert!(w.cancel_job(&handles[0])?);
                let previous = handles[1].clone();
                handles[1] = w.replace_job(
                    &previous,
                    Capture {
                        rounds: 2,
                        seed: 99,
                        fail: false,
                        iterations: 2048,
                    },
                    vec![],
                    JobOptions {
                        input_revision: 1,
                        ..Default::default()
                    },
                )?;
                assert!(w.job_observation(&previous)?.is_none());
                Ok(())
            })?;
        }
        if tick == 4 {
            checkpoint_probe(&e)?;
        }
        e.step(InputState::default())?;
        tape.push(state(&e)?);
    }
    assert!(matches!(
        e.world().job_observation(&handles[0])?.unwrap().status,
        JobStatus::Cancelled {
            reason: JobCancellation::Explicit
        }
    ));
    for handle in &handles[1..] {
        assert!(matches!(
            e.world().job_observation(handle)?.unwrap().status,
            JobStatus::Completed { .. }
        ));
    }
    let expired = submit(&mut e, 1, 42, false)?;
    e.step(InputState::default())?;
    checkpoint_probe(&e)?;
    edit(&mut e, |w| w.despawn(OWNER).map(|_| ()))?;
    e.step(InputState::default())?;
    assert!(matches!(
        e.world().job_observation(&expired)?.unwrap().status,
        JobStatus::Cancelled {
            reason: JobCancellation::OwnerExpired
        }
    ));
    tape.push(state(&e)?);
    Ok(json!({"tape":tape}))
}
fn failure(parallel: bool) -> Result<Value, String> {
    let mut e = builder(parallel)?.build(scene(), 7)?;
    let good = submit(&mut e, 1, 1, false)?;
    let bad = submit(&mut e, 2, 2, true)?;
    let before = e.world().resource_json(RUNTIME_JOBS)?;
    let error = e.step(InputState::default()).unwrap_err();
    assert!(error.contains("deliberate captured failure"));
    assert_eq!(before, e.world().resource_json(RUNTIME_JOBS)?);
    for handle in [good, bad] {
        assert!(matches!(
            e.world().job_observation(&handle)?.unwrap().status,
            JobStatus::Running { work_units: 0, .. }
        ));
    }
    Ok(json!({"queue":before,"no_partial_publication":true}))
}
pub fn run() -> Result<Value, String> {
    let serial = replay(false)?;
    assert_eq!(serial, replay(true)?);
    let failure = failure(false)?;
    assert_eq!(failure, self::failure(true)?);
    Ok(
        json!({"passed":true,"tape":serial["tape"],"failure":failure,"serial_parallel_exact":true,"restored_running_and_pending":true}),
    )
}

/// Measures complete admitted boundaries, including typed validation, queue
/// cloning and scoped-worker overhead. Setup and final snapshot stay untimed.
#[cfg(not(target_arch = "wasm32"))]
#[cfg_attr(test, allow(dead_code))]
pub fn benchmark() -> Result<Value, String> {
    use std::time::Instant;
    let mut workloads = vec![];
    for iterations in [128, 500_000] {
        let mut serial_ms = vec![];
        let mut parallel_ms = vec![];
        for sample in 0..6 {
            let mut results = vec![];
            // Alternate order to reduce consistent warm-cache/order bias.
            for parallel in if sample % 2 == 0 {
                [false, true]
            } else {
                [true, false]
            } {
                let mut e = builder(parallel)?.build(scene(), 7)?;
                edit(&mut e, |w| {
                    let owner = w.entity_lifetime(OWNER).unwrap();
                    for seed in 0..16 {
                        w.submit_job::<Digest>(
                            &owner,
                            Capture {
                                rounds: 4,
                                seed,
                                fail: false,
                                iterations,
                            },
                            vec![],
                            JobOptions::default(),
                        )?;
                    }
                    Ok(())
                })?;
                let start = Instant::now();
                // 64 units at quota seven, then the final publication boundary.
                for _ in 0..11 {
                    e.step(InputState::default())?;
                }
                let elapsed = start.elapsed().as_secs_f64() * 1000.;
                results.push(state(&e)?);
                // First sample warms code and allocator paths, and is discarded.
                if sample > 0 {
                    if parallel {
                        parallel_ms.push(elapsed);
                    } else {
                        serial_ms.push(elapsed);
                    }
                }
            }
            assert_eq!(results[0], results[1]);
        }
        let median = |values: &Vec<f64>| {
            let mut sorted = values.clone();
            sorted.sort_by(f64::total_cmp);
            sorted[sorted.len() / 2]
        };
        let serial_median = median(&serial_ms);
        let parallel_median = median(&parallel_ms);
        workloads.push(json!({"iterations_per_unit":iterations,"jobs":16,"rounds_per_job":4,"quota":7,"measured_boundaries":11,"samples":5,"serial_ms":serial_ms,"parallel_ms":parallel_ms,"serial_median_ms":serial_median,"parallel_median_ms":parallel_median,"serial_over_parallel":serial_median/parallel_median}));
    }
    Ok(
        json!({"passed":true,"scope":"Native CPU full-boundary timing; one warmup, alternating order, five samples; no GPU or browser timing claim. Small jobs may be slower with workers.","worker_limit":4,"exact_results":true,"workloads":workloads}),
    )
}
