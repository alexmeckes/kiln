//! Paired capture/admission/complete-step work; full-scene staging remains included.
#[path = "support/allocation_counter.rs"]
mod allocation_counter;
#[path = "support/atomic_components.rs"]
#[allow(dead_code)]
mod fixture;
use engine_core::{
    Engine, EntityBatch, InputState, Transform, atomic_commands::AtomicCommandBatch,
    canonical_hash, deferred_commands::DeferredOutcome,
};
use engine_model::Scene;
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Instant};
#[global_allocator]
static ALLOCATOR: allocation_counter::CountingAllocator = allocation_counter::CountingAllocator;
const ROUNDS: usize = 8;
const WARMUP: usize = 2;
const TOUCHED: usize = 32;
fn id(index: usize) -> String {
    format!("ac0b0000-0000-4000-8000-{index:012x}")
}
fn scene(count: usize) -> Scene {
    Scene {
        schema_version: 1,
        id: "ac0b0000-0000-4000-8000-000000000000".into(),
        label: "Atomic component paired benchmark".into(),
        entities: (1..=count)
            .map(|index| (id(index), fixture::entity(Some(30))))
            .collect(),
    }
}
fn measured<T>(work: impl FnOnce() -> T) -> (T, Value) {
    let start = Instant::now();
    let (result, calls, bytes) = allocation_counter::measure(work);
    (
        result,
        json!({"elapsed_ms":start.elapsed().as_secs_f64()*1000.,"allocation_calls":calls,"requested_allocation_bytes":bytes}),
    )
}
fn capture(
    world: &engine_core::EngineWorld,
    component: bool,
) -> Result<AtomicCommandBatch, String> {
    let mut batch = AtomicCommandBatch::default();
    if component {
        for index in 1..=TOUCHED {
            let target = world
                .entity_lifetime(&id(index))
                .ok_or("Missing benchmark component target")?;
            let observation = world.observe_atomic_component::<fixture::Health>(&target)?;
            batch.replace_component(world, &observation, fixture::Health { value: 20 })?;
        }
    } else {
        // Whole-definition construction is deliberately inside the capture timer.
        let replace = (1..=TOUCHED)
            .map(|index| {
                let key = id(index);
                // This closed fixture has exactly Transform + Health, a fixed
                // label and no parent. Preserve its current unrelated transform
                // without imposing an unnecessary complete-scene projection.
                let mut entity = fixture::entity(Some(20));
                entity.components.insert(
                    engine_model::TRANSFORM.into(),
                    json!(
                        world
                            .get::<Transform>(&key)
                            .ok_or("Missing benchmark transform")?
                    ),
                );
                Ok((key, entity))
            })
            .collect::<Result<BTreeMap<_, _>, String>>()?;
        batch = AtomicCommandBatch::new(EntityBatch {
            replace,
            ..Default::default()
        });
    }
    Ok(batch)
}
fn sample(base: &Engine, component: bool, count: usize) -> Result<(Value, Value, Value), String> {
    let mut measurements = None;
    let mut ticket = None;
    // Candidate cloning and zero-time reconciliation are outside timed intervals.
    let mut run = base.edited_candidate(|world| {
        let owner = world.entity_lifetime(&id(1)).unwrap();
        let (batch, capture) = measured(|| capture(world, component));
        let batch = batch?;
        let (admission, admit) = measured(|| world.defer_atomic_batch(&owner, batch));
        ticket = Some(admission?);
        measurements = Some((capture, admit));
        Ok(())
    })?;
    let (step_result, step) = measured(|| run.step(InputState::default()));
    step_result?;
    if !matches!(
        run.world()
            .deferred_receipt(ticket.unwrap())
            .map(|receipt| &receipt.outcome),
        Some(DeferredOutcome::Applied)
    ) {
        return Err("Benchmark command did not apply".into());
    }
    let expected = Scene {
        entities: (1..=count)
            .map(|index| {
                (
                    id(index),
                    fixture::entity(Some(if index <= TOUCHED { 20 } else { 30 })),
                )
            })
            .collect(),
        ..scene(count)
    };
    if run.world().scene()? != expected {
        return Err("Paired benchmark changed unrelated data or missed Health edits".into());
    }
    let (capture, admission) = measurements.unwrap();
    let domain = json!(run.world().scene()?);
    let checkpoint = json!(run.checkpoint()?);
    Ok((
        json!({"capture_build":capture,"admission_staging":admission,"complete_engine_step":step}),
        domain,
        checkpoint,
    ))
}
fn run() -> Result<Value, String> {
    let mut trials = Vec::new();
    for count in [32, 256] {
        // Both arms share the exact builder, registration and baseline checkpoint.
        let base = fixture::builder(false)?.build(scene(count), 47)?;
        for _ in 0..WARMUP {
            sample(&base, false, count)?;
            sample(&base, true, count)?;
        }
        for trial in 0..5 {
            eprintln!(
                "Atomic component benchmark entities {count}, trial {} / 5",
                trial + 1
            );
            let mut pairs = Vec::new();
            for round in 0..ROUNDS {
                let (whole, component) = if trial % 2 == 0 {
                    let whole = sample(&base, false, count)?;
                    let component = sample(&base, true, count)?;
                    (whole, component)
                } else {
                    let component = sample(&base, true, count)?;
                    let whole = sample(&base, false, count)?;
                    (whole, component)
                };
                if whole.1 != component.1 {
                    return Err("Paired final domain states differ".into());
                }
                pairs.push(json!({"round":round,"whole_entity":whole.0,"component_patch":component.0,"exact_domain_equivalent":true,"complete_checkpoint_equal":whole.2==component.2,"whole_checkpoint_sha256":canonical_hash(&whole.2)?,"component_checkpoint_sha256":canonical_hash(&component.2)?}));
            }
            trials.push(json!({"entities":count,"touched_entities":TOUCHED,"trial":trial,"first_arm":if trial%2==0 {"whole_entity"} else {"component_patch"},"samples":pairs}));
        }
    }
    Ok(
        json!({"passed":true,"warmup_pairs_per_size":WARMUP,"measured_pairs_per_trial":ROUNDS,"trials":trials,"scope":"Release native same-process five alternating-order trials. Both arms use the same catalog, baseline and successful final scene. Capture/build includes UUID construction and caller whole-definition construction (known two-component fixture, preserving current Transform) or typed component observations. Admission includes private candidate staging and queue insertion. Complete Engine::step includes flush staging, commit and ordinary validation/presentation. Allocator counters are cumulative calls/requested bytes inside each named timer, not resident memory; construction, cloning/reconciliation, oracle/hash checks and output are outside. Full-scene candidate staging remains in both paths; no touched-component proportionality, game FPS or speedup claim. Complete checkpoint equality is reported separately because operation journal metadata may differ."}),
    )
}
fn main() {
    println!("{}", run().unwrap());
}
