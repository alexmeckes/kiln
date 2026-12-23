//! Native unit-test-only staging attribution. The allocator and spans are inert
//! unless this thread explicitly enters `measured`; no instrumentation ships.
use super::*;
use crate::atomic_commands::{AtomicCommandBatch, AtomicCommandsPlugin};
use crate::change_tracking::ChangeTrackingPlugin;
use crate::deferred_commands::{DeferredCommandsPlugin, DeferredOutcome};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::Instant;

#[derive(Clone, Copy)]
pub(crate) enum Phase {
    SceneEncoding,
    ModelValidation,
    WorldSetup,
    EntityDecoding,
    HierarchySetup,
    Preparation,
    Commit,
    ReferenceValidation,
    ReplacementComparison,
}
const PHASES: usize = 9;
const PHASE_NAMES: [&str; PHASES] = [
    "scene_encoding",
    "model_validation",
    "world_default_resource_setup",
    "entity_decoding",
    "hierarchy_setup",
    "prepare_entity_batch_inclusive",
    "commit_inclusive",
    "candidate_reference_validation",
    "replacement_comparison",
];
#[derive(Clone, Copy, Default, Serialize)]
struct Counts {
    allocation_calls: u64,
    requested_allocation_bytes: u64,
    reallocation_calls: u64,
    deallocation_calls: u64,
}
impl Counts {
    const ZERO: Self = Self {
        allocation_calls: 0,
        requested_allocation_bytes: 0,
        reallocation_calls: 0,
        deallocation_calls: 0,
    };
    fn since(self, before: Self) -> Self {
        Self {
            allocation_calls: self.allocation_calls - before.allocation_calls,
            requested_allocation_bytes: self.requested_allocation_bytes
                - before.requested_allocation_bytes,
            reallocation_calls: self.reallocation_calls - before.reallocation_calls,
            deallocation_calls: self.deallocation_calls - before.deallocation_calls,
        }
    }
    fn add(&mut self, other: Self) {
        self.allocation_calls += other.allocation_calls;
        self.requested_allocation_bytes += other.requested_allocation_bytes;
        self.reallocation_calls += other.reallocation_calls;
        self.deallocation_calls += other.deallocation_calls;
    }
}
#[derive(Clone, Copy, Serialize)]
struct PhaseMetric {
    calls: u64,
    elapsed_ns: u64,
    #[serde(flatten)]
    allocations: Counts,
}
impl PhaseMetric {
    const ZERO: Self = Self {
        calls: 0,
        elapsed_ns: 0,
        allocations: Counts::ZERO,
    };
}
thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
    // Monotonic per-thread totals are never reset. Each interval takes deltas.
    static TOTALS: Cell<Counts> = const { Cell::new(Counts::ZERO) };
    static STAGES: Cell<[PhaseMetric; PHASES]> = const { Cell::new([PhaseMetric::ZERO; PHASES]) };
}
struct CountingAllocator;
#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;
fn record_allocation(bytes: usize, reallocated: bool) {
    let _ = ACTIVE.try_with(|active| {
        if active.get() {
            let _ = TOTALS.try_with(|totals| {
                let mut count = totals.get();
                count.allocation_calls += 1;
                count.requested_allocation_bytes += bytes as u64;
                count.reallocation_calls += u64::from(reallocated);
                totals.set(count);
            });
        }
    });
}
// SAFETY: Every operation delegates unchanged pointers/layouts to the system
// allocator. Counting uses const-initialized thread-local Cells without allocating.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            record_allocation(layout.size(), false);
        }
        pointer
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc_zeroed(layout) };
        if !pointer.is_null() {
            record_allocation(layout.size(), false);
        }
        pointer
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let result = unsafe { System.realloc(pointer, layout, new_size) };
        if !result.is_null() {
            record_allocation(new_size, true);
        }
        result
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        let _ = ACTIVE.try_with(|active| {
            if active.get() {
                let _ = TOTALS.try_with(|totals| {
                    let mut count = totals.get();
                    count.deallocation_calls += 1;
                    totals.set(count);
                });
            }
        });
        unsafe { System.dealloc(pointer, layout) };
    }
}
pub(crate) struct Span {
    phase: usize,
    start: Instant,
    before: Counts,
}
pub(crate) fn enter(phase: Phase) -> Option<Span> {
    if !ACTIVE.with(Cell::get) {
        return None;
    }
    Some(Span {
        phase: phase as usize,
        start: Instant::now(),
        before: TOTALS.with(Cell::get),
    })
}

/// Measure exact allocation calls and requested bytes on the current thread during `f`.
pub(crate) fn count_thread_allocs<R>(f: impl FnOnce() -> R) -> (R, u64, u64) {
    let was_active = ACTIVE.with(|active| active.replace(true));
    let before = TOTALS.with(Cell::get);
    let result = f();
    let delta = TOTALS.with(Cell::get).since(before);
    ACTIVE.with(|active| active.set(was_active));
    (
        result,
        delta.allocation_calls,
        delta.requested_allocation_bytes,
    )
}
impl Drop for Span {
    fn drop(&mut self) {
        let elapsed = self.start.elapsed().as_nanos() as u64;
        let allocations = TOTALS.with(Cell::get).since(self.before);
        STAGES.with(|stages| {
            let mut all = stages.get();
            let metric = &mut all[self.phase];
            metric.calls += 1;
            metric.elapsed_ns += elapsed;
            metric.allocations.add(allocations);
            stages.set(all);
        });
    }
}
struct ActiveGuard;
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        ACTIVE.with(|active| active.set(false));
    }
}
#[derive(Serialize)]
struct Measurement {
    elapsed_ns: u64,
    #[serde(flatten)]
    allocations: Counts,
    phases: BTreeMap<&'static str, PhaseMetric>,
}
fn measured<T>(work: impl FnOnce() -> T) -> (T, Measurement) {
    assert!(!ACTIVE.with(Cell::get), "Nested benchmark measurement");
    STAGES.with(|stages| stages.set([PhaseMetric::ZERO; PHASES]));
    let before = TOTALS.with(Cell::get);
    let start = Instant::now();
    ACTIVE.with(|active| active.set(true));
    let active = ActiveGuard;
    let result = work();
    drop(active);
    let elapsed_ns = start.elapsed().as_nanos() as u64;
    let allocations = TOTALS.with(Cell::get).since(before);
    let stages = STAGES.with(Cell::get);
    let phases = PHASE_NAMES.into_iter().zip(stages).collect();
    (
        result,
        Measurement {
            elapsed_ns,
            allocations,
            phases,
        },
    )
}

const VALUE: &str = "fixture.staging_value@1";
#[derive(Component, Clone, Serialize, Deserialize)]
struct BenchValue {
    value: u32,
}
fn id(index: usize) -> String {
    format!("ac0c0000-0000-4000-8000-{index:012x}")
}
fn definition(index: usize, value: u32) -> EntityDef {
    let parent = (index % 8 != 1).then(|| id(index - (index - 1) % 8));
    let transform = Transform {
        translation: [(index % 17) as f32, (index / 17) as f32, 0.],
        ..Transform::default()
    };
    EntityDef {
        label: format!("Staging entity {index}"),
        parent,
        components: BTreeMap::from([
            (engine_model::TRANSFORM.into(), json!(transform)),
            (VALUE.into(), json!(BenchValue { value })),
        ]),
    }
}
fn scene(count: usize, edits: usize) -> Scene {
    Scene {
        schema_version: 1,
        id: "ac0c0000-0000-4000-8000-000000000000".into(),
        label: "Atomic staging phase benchmark".into(),
        entities: (1..=count)
            .map(|index| (id(index), definition(index, u32::from(index <= edits))))
            .collect(),
    }
}
fn builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder
        .add_plugin(ChangeTrackingPlugin::with_capacity(4096))
        .unwrap();
    builder.add_plugin(DeferredCommandsPlugin).unwrap();
    builder.add_plugin(AtomicCommandsPlugin).unwrap();
    builder
        .register_component::<BenchValue>(VALUE, json!({}), |_| Ok(()))
        .unwrap();
    builder.enable_atomic_component::<BenchValue>().unwrap();
    builder
}
#[derive(Clone, Copy)]
enum Mode {
    WholeEntity,
    Component,
}
impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::WholeEntity => "whole_entity",
            Self::Component => "typed_component",
        }
    }
}
fn capture(world: &EngineWorld, mode: Mode, edits: usize) -> Result<AtomicCommandBatch, String> {
    let mut batch = AtomicCommandBatch::default();
    for index in 1..=edits {
        match mode {
            Mode::WholeEntity => {
                batch
                    .entities
                    .replace
                    .insert(id(index), definition(index, 1));
            }
            Mode::Component => {
                let target = world.entity_lifetime(&id(index)).ok_or("Missing target")?;
                let observation = world.observe_atomic_component::<BenchValue>(&target)?;
                batch.replace_component(world, &observation, BenchValue { value: 1 })?;
            }
        }
    }
    Ok(batch)
}
#[derive(Serialize)]
struct Sample {
    capture: Measurement,
    admission: Measurement,
    complete_step: Measurement,
    checkpoint_sha256: String,
    pending_save_continuation_verified: bool,
}
fn sample(
    base: &Engine,
    initial: &Checkpoint,
    count: usize,
    edits: usize,
    mode: Mode,
    check_restore: bool,
) -> Result<(Sample, Checkpoint), String> {
    // World reconstruction, initial validation and input setup are outside timers.
    let mut engine = base.restored_candidate(initial.clone())?;
    let owner = engine
        .world
        .entity_lifetime(&id(1))
        .ok_or("Missing owner")?;
    let (batch, capture) = measured(|| capture(&engine.world, mode, edits));
    let batch = batch?;
    let (ticket, admission) = measured(|| engine.world.defer_atomic_batch(&owner, batch));
    let ticket = ticket?;
    let pending = if check_restore {
        Some(engine.checkpoint()?)
    } else {
        None
    };
    let input = InputState::default();
    let (result, complete_step) = measured(|| engine.step(input));
    result?;
    if engine
        .world
        .deferred_receipt(ticket)
        .map(|receipt| &receipt.outcome)
        != Some(&DeferredOutcome::Applied)
    {
        return Err("Timed batch did not apply".into());
    }
    if engine.world.scene()? != scene(count, edits) {
        return Err("Timed batch missed edits or changed unrelated fields".into());
    }
    let checkpoint = engine.checkpoint()?;
    let checkpoint_sha256 = canonical_hash(&checkpoint)?;
    if let Some(pending) = pending {
        let mut resumed = base.restored_candidate(pending)?;
        resumed.step(InputState::default())?;
        if resumed.checkpoint()? != checkpoint {
            return Err("Pending save failed first-boundary continuation".into());
        }
        for continuation_tick in 1..=3 {
            engine.step(InputState::default())?;
            resumed.step(InputState::default())?;
            if engine.checkpoint()? != resumed.checkpoint()? {
                return Err(format!(
                    "Pending save failed continuation tick {continuation_tick}"
                ));
            }
        }
    }
    Ok((
        Sample {
            capture,
            admission,
            complete_step,
            checkpoint_sha256,
            pending_save_continuation_verified: check_restore,
        },
        checkpoint,
    ))
}
#[derive(Serialize)]
struct Pair {
    round: usize,
    first_arm: &'static str,
    whole_entity: Sample,
    typed_component: Sample,
    complete_checkpoint_equal: bool,
}
#[derive(Serialize)]
struct Trial {
    entities: usize,
    edited_entities: usize,
    trial: usize,
    samples: Vec<Pair>,
}
fn benchmark() -> Result<Value, String> {
    const WARMUPS: usize = 2;
    const TRIALS: usize = 3;
    const SAMPLES: usize = 2;
    let mut trials = vec![];
    for count in [32, 256, 1024, engine_model::MAX_ENTITIES] {
        let base = builder().build(scene(count, 0), 53)?;
        let initial = base.checkpoint()?;
        for edits in [1, 8, 32] {
            for _ in 0..WARMUPS {
                sample(&base, &initial, count, edits, Mode::WholeEntity, false)?;
                sample(&base, &initial, count, edits, Mode::Component, false)?;
            }
            for trial in 0..TRIALS {
                let mut samples = vec![];
                for round in 0..SAMPLES {
                    let component_first = (trial + round) % 2 != 0;
                    let restore = trial == 0 && round == 0;
                    let (whole, component) = if component_first {
                        let component =
                            sample(&base, &initial, count, edits, Mode::Component, restore)?;
                        let whole =
                            sample(&base, &initial, count, edits, Mode::WholeEntity, restore)?;
                        (whole, component)
                    } else {
                        let whole =
                            sample(&base, &initial, count, edits, Mode::WholeEntity, restore)?;
                        let component =
                            sample(&base, &initial, count, edits, Mode::Component, restore)?;
                        (whole, component)
                    };
                    if whole.1 != component.1 {
                        return Err(format!(
                            "Full checkpoints differ: entities={count}, edits={edits}, trial={trial}, round={round}"
                        ));
                    }
                    samples.push(Pair {
                        round,
                        first_arm: if component_first {
                            Mode::Component.name()
                        } else {
                            Mode::WholeEntity.name()
                        },
                        whole_entity: whole.0,
                        typed_component: component.0,
                        complete_checkpoint_equal: true,
                    });
                }
                trials.push(Trial {
                    entities: count,
                    edited_entities: edits,
                    trial,
                    samples,
                });
            }
        }
    }
    Ok(
        json!({"passed":true,"format":1,"warmup_pairs_per_cell":WARMUPS,"trials_per_cell":TRIALS,"samples_per_trial":SAMPLES,"entity_counts":[32,256,1024,engine_model::MAX_ENTITIES],"edit_counts":[1,8,32],"trials":trials,
        "methodology":{
            "fixture":"Same catalog and initial checkpoint; Transform + scalar on every entity, shallow groups of eight, change tracking enabled, same fixed seed. Only scalar replacements; no spawn/despawn or physical backend.",
            "timers":"Actual typed/whole capture, actual defer_atomic_batch admission, actual complete Engine::step. World reconstruction, setup/input, checkpointing, hashes, expected-scene and restoration oracles are outside timers.",
            "phases":"Durations/counters are inclusive within each named span. prepare_entity_batch includes its disjoint child stages; never sum it with children. World/default-resource setup, entity decoding and initial hierarchy rebuild are separate leaf spans. Candidate reference validation and canonical replacement comparison are separate leaf spans. Scene encoding and model validation also include ordinary final-step world validation. Commit includes relationship preflight, old ECS disposal, hierarchy detach/attach and journal/presentation invalidation.",
            "allocations":"Native system allocator; const thread-local counters active only on the measuring thread. Successful alloc/alloc_zeroed/realloc calls and their full requested sizes; realloc calls also reported separately. Not live/peak/resident bytes. Monotonic totals and deltas support inclusive parents without resetting children; measurement bookkeeping/report allocations excluded. Instrumentation has nonzero overhead and is identical before/after.",
            "oracle":"Every measured pair compares complete final checkpoints and records their canonical SHA256; complete expected scene checked per arm. First measured pair per cell additionally restores pending work, matches its first result, then compares three subsequent ticks. No callbacks or validation logic are duplicated for timing.",
            "limits":"Ignored native cfg(test) only. Requires explicit output file; default full matrix is two warmup pairs and three alternating-order trials of two measured pairs per cell. No shipping instrumentation, public API, feature or wall-time gameplay budget."
        }}),
    )
}
#[test]
#[ignore = "explicit release-only staging benchmark; requires ENGINE_STAGING_BENCH_OUTPUT"]
#[allow(clippy::assertions_on_constants)] // Runtime guard permits ordinary debug test builds.
fn atomic_staging_matrix() {
    assert!(!cfg!(debug_assertions), "Run this benchmark with --release");
    let output = std::env::var_os("ENGINE_STAGING_BENCH_OUTPUT")
        .expect("Set ENGINE_STAGING_BENCH_OUTPUT to a new report path");
    let report = benchmark().expect("Atomic staging benchmark or oracle failed");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)
        .expect("Report path must not already exist and its parent must exist");
    serde_json::to_writer(file, &report).expect("Write staging benchmark report");
}
